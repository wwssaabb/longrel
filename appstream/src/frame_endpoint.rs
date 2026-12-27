//! F6 帧通道的端口约定与绑定策略（纯逻辑，1.84 可编译）。
//!
//! 控制通道（JSON-lines）固定 `127.0.0.1:38117`，帧数据走**独立端口 38118**，
//! 避免大帧阻塞按键消息（见 docs/APP-MAPPING-DESIGN.md §1.2）。
//!
//! 安全默认：只绑回环。帧通道**当前没有鉴权**，绑到 `0.0.0.0` 等于把 A 机画面
//! 推给同网段任意主机，因此 LAN 必须显式开启（`--frame-lan`），且对端只准入
//! 本机/私网地址——公网来源一律拒绝（fail-closed），不做"先连上再说"。

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// 帧通道默认端口（TCP）。控制通道是 38117，两者必须不同。
pub const FRAME_PORT: u16 = 38118;

/// F7 渲染端下行端口（TCP）：bridge → 渲染端（B 机）。三个端口互不复用。
///
/// 为什么不让采集端直接连渲染端：bridge 是唯一知道"当前挂载哪个窗口"的一侧，
/// 由它做窗口准入与广播，能保证渲染端只看挂载窗口，也不会因采集端在 A 机内网
/// 而让 B 机摸不到。
pub const RENDER_PORT: u16 = 38119;

/// 控制通道端口（TCP，JSON-lines）：控制端 ↔ 被控端 bridge。三个端口互不复用。
/// 跨机时控制口也要绑 LAN 才能被对端连上；默认仍回环（安全侧）。
pub const CONTROL_PORT: u16 = 38117;

/// 绑定模式：默认回环，LAN 需显式开启。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameBindMode {
    /// 仅本机：同机联调与单机自动验收用，跨机不可达。
    Loopback,
    /// 绑 `0.0.0.0`：接受局域网对端。配置配对码后非回环对端须先握手
    /// （P1-1），否则仅靠私网准入闸门，限受信网络。
    Lan,
}

impl FrameBindMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Loopback => "loopback",
            Self::Lan => "lan",
        }
    }
}

/// 帧通道监听端点。
///
/// `port == 0` 表示由系统分配（仅测试使用；CLI `parse` 明确拒绝 0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameEndpoint {
    pub ip: IpAddr,
    pub port: u16,
}

impl FrameEndpoint {
    /// 默认端点：`127.0.0.1:38118`。
    pub fn loopback() -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: FRAME_PORT,
        }
    }

    /// LAN 端点：`0.0.0.0:38118`。
    pub fn lan() -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: FRAME_PORT,
        }
    }

    /// 回环端点但指定端口：本机采集端要连 bridge **自己**实际绑定的端口
    /// （端口可能是系统分配的，不能写死 38118）。
    pub fn loopback_port(port: u16) -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
        }
    }

    /// F7 渲染端默认端点：`127.0.0.1:38119`。
    pub fn render_loopback() -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: RENDER_PORT,
        }
    }

    /// F7 渲染端 LAN 端点：`0.0.0.0:38119`（B 机要连必须绑 LAN）。
    pub fn render_lan() -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: RENDER_PORT,
        }
    }

    /// 控制口回环端点：`127.0.0.1:38117`（默认）。
    pub fn control_loopback() -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: CONTROL_PORT,
        }
    }

    /// 控制口 LAN 端点：`0.0.0.0:38117`（被控端要让控制端跨机连入必须绑 LAN）。
    /// 绑 LAN 后必须配合 `allows_peer` 私网准入闸门；配置配对码后非回环对端
    /// 还须通过控制口 `auth` 握手（P1-1）。
    pub fn control_lan() -> Self {
        Self {
            ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: CONTROL_PORT,
        }
    }

    pub fn for_mode(mode: FrameBindMode) -> Self {
        match mode {
            FrameBindMode::Loopback => Self::loopback(),
            FrameBindMode::Lan => Self::lan(),
        }
    }

    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.ip, self.port)
    }

    /// 是否绑到了非回环地址（暴露到网络）。
    pub fn binds_lan(&self) -> bool {
        !self.ip.is_loopback()
    }

    /// 对端准入：回环绑定只认同机；非回环绑定只认同机 + 私网/链路本地。
    /// 公网来源（如 8.8.8.8）一律拒绝，不做鉴权缺失下的裸奔。
    pub fn allows_peer(&self, peer: IpAddr) -> bool {
        if peer.is_loopback() {
            return true;
        }
        self.binds_lan() && is_private_peer(peer)
    }

    /// 解析 `host:port`（主机必须是 IP 字面量，不做 DNS——避免解析歧义与悬挂）。
    /// 端口 0、缺端口、DNS 名、非法端口一律 Err。
    pub fn parse(text: &str) -> Result<Self, String> {
        let (host, port_text) = text
            .rsplit_once(':')
            .ok_or_else(|| format!("帧通道地址需形如 host:port，实际：{}", text))?;
        let ip: IpAddr = host
            .parse()
            .map_err(|_| format!("帧通道主机需 IP 字面量（不支持 DNS）：{}", host))?;
        let port: u16 = port_text
            .parse()
            .map_err(|_| format!("帧通道端口非法：{}", port_text))?;
        if port == 0 {
            return Err("帧通道端口不得为 0".to_string());
        }
        Ok(Self { ip, port })
    }
}

impl std::fmt::Display for FrameEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.ip, self.port)
    }
}

/// 私网 / 链路本地对端（IPv4 10/8、172.16/12、192.168/16、169.254/16；IPv6 ULA、link-local）。
fn is_private_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            (seg[0] & 0xfe00) == 0xfc00 || (seg[0] & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    #[test]
    fn loopback_port_overrides_only_the_port() {
        let ep = FrameEndpoint::loopback_port(45678);
        assert_eq!(
            ep.socket_addr(),
            "127.0.0.1:45678".parse::<SocketAddr>().unwrap()
        );
        assert!(!ep.binds_lan(), "本机采集只能连回环，不得顺带绑 LAN");
        assert_eq!(
            FrameEndpoint::loopback_port(0).port,
            0,
            "系统分配端口必须可表达"
        );
    }

    #[test]
    fn default_port_is_38118_and_differs_from_control_channel() {
        assert_eq!(FRAME_PORT, 38118);
        assert_ne!(FRAME_PORT, 38117, "帧通道不得复用控制通道端口");
        assert_eq!(RENDER_PORT, 38119);
        assert_ne!(RENDER_PORT, FRAME_PORT, "上行与下行不得同端口");
        assert_ne!(RENDER_PORT, 38117);
        assert_eq!(
            FrameEndpoint::loopback().socket_addr(),
            "127.0.0.1:38118".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            FrameEndpoint::lan().socket_addr(),
            "0.0.0.0:38118".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            FrameEndpoint::render_loopback().socket_addr(),
            "127.0.0.1:38119".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            FrameEndpoint::render_lan().socket_addr(),
            "0.0.0.0:38119".parse::<SocketAddr>().unwrap()
        );
        assert!(!FrameEndpoint::loopback().binds_lan());
        assert!(FrameEndpoint::lan().binds_lan());
        assert!(!FrameEndpoint::render_loopback().binds_lan());
        assert!(FrameEndpoint::render_lan().binds_lan());
    }

    #[test]
    fn control_endpoint_uses_38117_and_reuses_peer_admission() {
        assert_eq!(CONTROL_PORT, 38117);
        assert_eq!(
            FrameEndpoint::control_loopback().socket_addr(),
            "127.0.0.1:38117".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            FrameEndpoint::control_lan().socket_addr(),
            "0.0.0.0:38117".parse::<SocketAddr>().unwrap()
        );
        assert!(!FrameEndpoint::control_loopback().binds_lan());
        assert!(FrameEndpoint::control_lan().binds_lan());
        // 控制口无鉴权：回环只认同机，LAN 认私网、拒公网——与帧通道同一闸门。
        assert!(!FrameEndpoint::control_loopback().allows_peer("192.168.0.6".parse().unwrap()));
        assert!(FrameEndpoint::control_lan().allows_peer("192.168.0.6".parse().unwrap()));
        assert!(!FrameEndpoint::control_lan().allows_peer("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn loopback_binding_only_admits_loopback_peers() {
        let ep = FrameEndpoint::loopback();
        assert!(ep.allows_peer(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(ep.allows_peer(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!ep.allows_peer("192.168.1.10".parse().unwrap()));
        assert!(!ep.allows_peer("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn lan_binding_admits_private_but_rejects_public_peers() {
        let ep = FrameEndpoint::lan();
        assert!(ep.allows_peer("10.1.2.3".parse().unwrap()));
        assert!(ep.allows_peer("172.16.5.5".parse().unwrap()));
        assert!(ep.allows_peer("172.31.255.254".parse().unwrap()));
        assert!(ep.allows_peer("192.168.0.7".parse().unwrap()));
        assert!(ep.allows_peer("169.254.1.1".parse().unwrap()));
        assert!(ep.allows_peer("127.0.0.1".parse().unwrap()));
        // 公网 / 非私网地址一律拒绝：通道无鉴权，不能裸奔到公网。
        assert!(!ep.allows_peer("8.8.8.8".parse().unwrap()));
        assert!(!ep.allows_peer("172.32.0.1".parse().unwrap()));
        assert!(!ep.allows_peer("11.0.0.1".parse().unwrap()));
    }

    #[test]
    fn parse_accepts_host_port_literal() {
        let ep = FrameEndpoint::parse("192.168.1.5:39000").unwrap();
        assert_eq!(ep.ip, "192.168.1.5".parse::<IpAddr>().unwrap());
        assert_eq!(ep.port, 39000);
        assert_eq!(
            FrameEndpoint::parse("0.0.0.0:38118").unwrap(),
            FrameEndpoint::lan()
        );
        assert_eq!(
            FrameEndpoint::parse("127.0.0.1:38118").unwrap(),
            FrameEndpoint::loopback()
        );
    }

    #[test]
    fn parse_fails_closed_on_bad_input() {
        assert!(
            FrameEndpoint::parse("127.0.0.1:0").is_err(),
            "端口 0 必须拒绝"
        );
        assert!(FrameEndpoint::parse("127.0.0.1").is_err(), "缺端口必须拒绝");
        assert!(
            FrameEndpoint::parse("example.com:38118").is_err(),
            "DNS 名必须拒绝"
        );
        assert!(
            FrameEndpoint::parse("127.0.0.1:99999").is_err(),
            "越界端口必须拒绝"
        );
        assert!(FrameEndpoint::parse("").is_err());
    }

    #[test]
    fn for_mode_maps_to_expected_endpoints() {
        assert_eq!(
            FrameEndpoint::for_mode(FrameBindMode::Loopback),
            FrameEndpoint::loopback()
        );
        assert_eq!(
            FrameEndpoint::for_mode(FrameBindMode::Lan),
            FrameEndpoint::lan()
        );
        assert_eq!(FrameBindMode::Loopback.label(), "loopback");
        assert_eq!(FrameBindMode::Lan.label(), "lan");
    }
}
