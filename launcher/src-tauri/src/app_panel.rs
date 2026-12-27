//! 阶段 F：应用映射面板数据层（launcher 侧，纯逻辑，不依赖 Tauri）。
//!
//! 纪律：
//! - 复用 `kvm-appstream` 的 `PanelState`（挂载唯一性 / PID 消歧 / 跨端提示），不另起状态机；
//! - 对端清单来自 `AppConfig.seats`（D13 座位表），不伪造设备；
//! - **fail-closed**：没收到真实 `app_windows` 前，窗口列表为空且给出明确提示，
//!   不把"未接入"伪装成"没有窗口"，也不让挂载按钮假装成功；
//! - UI 文案 key 来自 `ui/STATES.md`，本模块只返回 key，不硬编码中文。

use kvm_appstream::{sort_peers, PanelState, PeerSummary, WindowId, WindowInfo};
use serde::Serialize;
use serde_json::Value;

use crate::config::AppConfig;

/// 面板窗口 label（与 `app-panel.html` 对应）。
pub const PANEL_WINDOW_LABEL: &str = "app-panel";

/// 对端选择器视图（STATES.md §2.1：编号 · 名字 · 地址 · 状态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerView {
    pub seat: u8,
    pub name: String,
    pub address: String,
    pub connected: bool,
    /// 设备 GUID（STATES.md 决策②：不显示给用户，仅用于匹配挂载归属）。
    pub device_id: String,
}

/// 窗口列表行（STATES.md §2.2：标题 + PID 消歧副行 + 挂载态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WindowRow {
    pub id: u64,
    pub title: String,
    pub pid: u32,
    pub label: String,
    pub mounted: bool,
}

/// 面板整体视图，Tauri 命令直接返回给前端渲染。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PanelView {
    pub selected_seat: u8,
    pub peers: Vec<PeerView>,
    pub windows: Vec<WindowRow>,
    pub mounted: Option<u64>,
    /// 挂载属于别的对端时的 device_id（只提示，不自动切，决策④）。
    pub switch_hint: Option<String>,
    /// 列表状态：ready = 已收到真实清单；unavailable = 采集端未接入。
    pub list_state: &'static str,
    /// UI 文案 key（STATES.md）；无提示时为 None。
    pub notice_key: Option<String>,
    /// 设置 › 常规 › 取消挂载前先确认（STATES.md §2.6）。
    pub confirm_before_unmount: bool,
}

/// 本机设备 ID：座位表里 seat 0 的自生成 GUID；无座位表时给出稳定占位，
/// 不生成随机 GUID 冒充真实设备（G7 D13 纪律）。
pub fn local_device_id(config: &AppConfig) -> String {
    config
        .seats
        .iter()
        .find(|s| s.seat == 0)
        .map(|s| s.device_id.clone())
        .unwrap_or_else(|| "local-device-unbound".to_string())
}

/// 座位表 → 对端选择器数据。seat 0 固定为本机；其余按编号排序。
/// 地址第一版只有一个 `peer_address`，所有远端座位共用（多地址留后续扩展）。
pub fn peers_from_config(config: &AppConfig) -> Vec<PeerSummary> {
    let mut peers = vec![PeerSummary {
        seat: 0,
        name: "这台电脑".to_string(),
        address: "127.0.0.1".to_string(),
        connected: true,
    }];
    for seat in &config.seats {
        if seat.seat == 0 {
            continue;
        }
        peers.push(PeerSummary {
            seat: seat.seat,
            name: seat.name.clone(),
            address: config.peer_address.clone(),
            connected: seat.connected,
        });
    }
    sort_peers(peers)
}

/// bridge 回包分类。只认当前 seq，避免串包把旧清单灌进面板。
#[derive(Debug, Clone, PartialEq)]
pub enum AppReply {
    Windows(Vec<WindowInfo>),
    Ack,
    Error(String),
    /// seq 不匹配或无关消息：忽略，零副作用。
    Ignored,
}

/// 解析一行 JSON 回包。解析失败 = Error，绝不静默当 Ack。
pub fn parse_app_reply(value: &Value, seq: u64) -> AppReply {
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    let reply_seq = value.get("seq").and_then(Value::as_u64);
    match kind {
        "app_windows" if reply_seq == Some(seq) => {
            let windows = value
                .get("windows")
                .and_then(Value::as_array)
                .and_then(|a| {
                    serde_json::from_value::<Vec<WindowInfo>>(Value::Array(a.clone())).ok()
                });
            match windows {
                Some(w) => AppReply::Windows(w),
                None => AppReply::Error("invalid_window_list".to_string()),
            }
        }
        "app_error" => AppReply::Error(
            value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown_error")
                .to_string(),
        ),
        "app_ack" | "ack" if reply_seq == Some(seq) => AppReply::Ack,
        _ => AppReply::Ignored,
    }
}

/// 面板运行时（纯数据）。放在 launcher 的独立 Mutex 中，不与看门狗共用锁。
#[derive(Debug)]
pub struct AppPanel {
    state: PanelState,
    seq: u64,
    /// 当前清单归属的对端设备 ID；None = 尚未收到真实清单。
    list_device_id: Option<String>,
}

impl AppPanel {
    pub fn new(local_device_id: String) -> Self {
        Self {
            state: PanelState::new(local_device_id),
            seq: 0,
            list_device_id: None,
        }
    }

    /// 每条请求递增 seq（0 保留为"未分配"，与 bridge 的 seq>0 纪律一致）。
    pub fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    pub fn selected_seat(&self) -> u8 {
        self.state.selected_seat
    }

    pub fn has_real_list(&self) -> bool {
        self.list_device_id.is_some()
    }

    /// 切换对端：先清清单再等新对端的 app_windows，防止把 A 的窗口显示在 B 名下。
    pub fn select_peer(&mut self, seat: u8) {
        self.state.select_peer(seat, Vec::new());
        self.list_device_id = None;
    }

    /// 应用真实清单（只有 parse_app_reply 判定为 Windows 时才调用）。
    pub fn apply_windows(&mut self, device_id: String, windows: Vec<WindowInfo>) {
        self.state.select_peer(self.state.selected_seat, windows);
        self.list_device_id = Some(device_id);
    }

    /// 挂载到当前清单归属的对端。没有真实清单时拒绝（fail-closed），
    /// 或试图挂载到别的对端时也拒绝（不自动切，决策④）。
    pub fn mount(&mut self, window_id: WindowId) -> bool {
        match &self.list_device_id {
            None => false,
            Some(dev) => self.state.mount(dev.clone(), window_id).is_some(),
        }
    }

    /// 取消挂载。返回 false 表示本来就没挂载。
    pub fn unmount(&mut self) -> bool {
        self.state.unmount()
    }

    /// 生成前端视图。
    pub fn view(&self, config: &AppConfig) -> PanelView {
        let peers = peers_from_config(config);
        let labels = self.state.labels();
        let mounted_id = self.state.mounted.as_ref().map(|b| b.window_id.0);
        let windows = self
            .state
            .windows
            .iter()
            .zip(labels)
            .map(|(w, label)| WindowRow {
                id: w.id.0,
                title: w.title.clone(),
                pid: w.pid,
                label,
                mounted: mounted_id == Some(w.id.0),
            })
            .collect();
        let (list_state, notice_key) = if self.has_real_list() {
            ("ready", None)
        } else {
            ("unavailable", Some("AppListNoProvider".to_string()))
        };
        PanelView {
            selected_seat: self.state.selected_seat,
            peers: peers
                .iter()
                .map(|p| PeerView {
                    seat: p.seat,
                    name: p.name.clone(),
                    address: p.address.clone(),
                    connected: p.connected,
                    // device_id 只做归属匹配，不显示；本机取 PanelState 的自生成 GUID。
                    device_id: if p.seat == 0 {
                        self.state.local_device_id.clone()
                    } else {
                        config
                            .seats
                            .iter()
                            .find(|s| s.seat == p.seat)
                            .map(|s| s.device_id.clone())
                            .unwrap_or_default()
                    },
                })
                .collect(),
            windows,
            mounted: mounted_id,
            switch_hint: self.state.switch_hint().map(|s| s.to_string()),
            list_state,
            notice_key,
            confirm_before_unmount: !config.no_unmount_confirm,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use super::*;
    use kvm_appstream::Rect;

    fn config() -> AppConfig {
        let mut c = AppConfig::default();
        c.peer_address = "192.168.1.20".to_string();
        c.seats = vec![
            crate::config::SeatEntry {
                seat: 0,
                device_id: "guid-local".to_string(),
                name: "这台电脑".to_string(),
                connected: true,
            },
            crate::config::SeatEntry {
                seat: 1,
                device_id: "guid-a".to_string(),
                name: "办公台式".to_string(),
                connected: true,
            },
            crate::config::SeatEntry {
                seat: 2,
                device_id: "guid-b".to_string(),
                name: "书房笔记本".to_string(),
                connected: false,
            },
        ];
        c
    }

    fn win(id: u64, title: &str, pid: u32) -> WindowInfo {
        WindowInfo {
            id: WindowId(id),
            title: title.to_string(),
            pid,
            rect: Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            dpi: 96,
        }
    }

    #[test]
    fn local_device_id_uses_seat_zero_guid() {
        assert_eq!(local_device_id(&config()), "guid-local");
        assert_eq!(
            local_device_id(&AppConfig::default()),
            "local-device-unbound"
        );
    }

    #[test]
    fn peers_are_sorted_and_carry_real_status() {
        let peers = peers_from_config(&config());
        assert_eq!(
            peers.iter().map(|p| p.seat).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(peers[1].name, "办公台式");
        assert_eq!(peers[1].address, "192.168.1.20");
        assert!(!peers[2].connected);
    }

    #[test]
    fn panel_starts_unavailable_and_refuses_mount() {
        let c = config();
        let mut p = AppPanel::new(local_device_id(&c));
        assert_eq!(p.view(&c).list_state, "unavailable");
        assert!(!p.mount(WindowId(42)));
        assert!(p.view(&c).mounted.is_none());
    }

    #[test]
    fn real_window_list_enables_mount_and_pid_labels() {
        let c = config();
        let mut p = AppPanel::new(local_device_id(&c));
        p.select_peer(1);
        p.apply_windows(
            "guid-a".to_string(),
            vec![win(1, "无标题", 111), win(2, "无标题", 222)],
        );
        let view = p.view(&c);
        assert_eq!(view.list_state, "ready");
        assert_eq!(view.windows[0].label, "无标题 (PID 111)");
        assert_eq!(view.windows[1].label, "无标题 (PID 222)");
        assert!(p.mount(WindowId(2)));
        let view = p.view(&c);
        assert_eq!(view.mounted, Some(2));
        assert!(view.windows[1].mounted);
        assert!(!view.windows[0].mounted);
        assert!(p.unmount());
        assert!(!p.unmount());
    }

    #[test]
    fn switching_peer_clears_stale_windows() {
        let c = config();
        let mut p = AppPanel::new(local_device_id(&c));
        p.apply_windows("guid-a".to_string(), vec![win(1, "A 的窗口", 1)]);
        p.select_peer(2);
        let view = p.view(&c);
        assert!(view.windows.is_empty());
        assert_eq!(view.list_state, "unavailable");
    }

    #[test]
    fn replies_only_apply_matching_seq() {
        let v = serde_json::json!({"type":"app_windows","seq":7,"windows":[win(1,"w",1)]});
        assert_eq!(
            parse_app_reply(&v, 7),
            AppReply::Windows(vec![win(1, "w", 1)])
        );
        assert_eq!(parse_app_reply(&v, 8), AppReply::Ignored);
        let e = serde_json::json!({"type":"app_error","reason":"no_window_provider","seq":7});
        assert_eq!(
            parse_app_reply(&e, 7),
            AppReply::Error("no_window_provider".to_string())
        );
        let ack = serde_json::json!({"type":"app_ack","seq":7});
        assert_eq!(parse_app_reply(&ack, 7), AppReply::Ack);
        assert_eq!(
            parse_app_reply(&serde_json::json!({}), 7),
            AppReply::Ignored
        );
    }

    #[test]
    fn seq_starts_at_one_and_never_reuses() {
        let mut p = AppPanel::new("local".to_string());
        assert_eq!(p.next_seq(), 1);
        assert_eq!(p.next_seq(), 2);
    }
}
