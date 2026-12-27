//! 阶段 F：launcher → bridge 的 app_* JSON-lines 传输薄壳。
//!
//! 与 D10 hook 共用 `127.0.0.1:38117` 的协议格式（一行一个 JSON 对象），
//! 但 app_* 走独立 seq 水位、不推进 KVM 消息。本模块只做 IO：
//! 请求构造与响应判定复用 `app_panel::parse_app_reply`。
//!
//! **诚实边界**：跨机 appstream 数据通道（F5/F7）尚未实现；控制端直连对端
//! 38117 端口在多数网络下不可达。本模块把失败如实返回 Err，不伪造空清单。

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use kvm_appstream::{AppInput, AppMessage, WindowId, WindowInfo};

use crate::app_panel::{parse_app_reply, AppReply};

/// 与 bridge 一致的连接超时（秒），避免 UI 卡死。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(3);
/// 一次响应最多读多少行，防止对端刷屏导致死循环。
const MAX_RESPONSE_LINES: usize = 32;

/// N-2：把原始 errno 翻译成人话 + 下一步动作（目标用户是不懂技术的普通用户）。
/// 原始错误仍由调用方记日志，不进 UI。
fn humanize_io_error(addr: &str, e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::ConnectionRefused => format!(
            "连不上 {addr}：对端电脑没在运行 Longrel，或者防火墙挡了。先去对端点一次「启动」。"
        ),
        ErrorKind::TimedOut => {
            format!("连不上 {addr}：对端没有回应。确认两台电脑在同一个 Wi-Fi/局域网。")
        }
        ErrorKind::AddrNotAvailable | ErrorKind::InvalidInput => {
            format!("连不上 {addr}：填的地址不对，检查设置页的「另一台电脑的地址」。")
        }
        _ => format!("连不上 {addr}：{}", e),
    }
}

fn connect(addr: &str) -> Result<TcpStream, String> {
    let sockaddr = addr
        .to_socket_addrs()
        .map_err(|e| format!("地址 {} 无法解析：{}", addr, e))?
        .next()
        .ok_or_else(|| format!("地址 {} 没有可用 socket", addr))?;
    let stream = TcpStream::connect_timeout(&sockaddr, CONNECT_TIMEOUT)
        .map_err(|e| humanize_io_error(addr, &e))?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    Ok(stream)
}

/// 从 `host:port` 取出主机部分（IPv6 方括号也剥掉），用于判断是否回环。
fn host_of(addr: &str) -> &str {
    let addr = addr.trim();
    if let Some(rest) = addr.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match addr.rsplit_once(':') {
        Some((h, _)) if !h.contains(':') => h,
        _ => addr,
    }
}

/// P1-1：控制口配对码握手。空配对码或回环目标直接放行（bridge 对回环豁免）；
/// 非回环目标先发 `{"type":"auth","token":...}`，服务端回 `auth_ok` 才算连上。
fn control_handshake(stream: &mut TcpStream, addr: &str, token: &str) -> Result<(), String> {
    let token = token.trim();
    if token.is_empty() || kvm_appstream::auth::is_loopback_host(host_of(addr)) {
        return Ok(());
    }
    send_control_auth(stream, token)
}

/// P1-1：实际发送 `auth` 消息并校验 `auth_ok` 应答（不在本函数内判断是否豁免）。
fn send_control_auth(stream: &mut TcpStream, token: &str) -> Result<(), String> {
    let line = serde_json::json!({"type": "auth", "seq": 0, "token": token}).to_string();
    stream
        .write_all(format!("{}\n", line).as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| format!("发送配对码失败：{}", e))?;
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut reply = String::new();
    reader
        .read_line(&mut reply)
        .map_err(|e| format!("等待配对码校验结果失败：{}", e))?;
    let v: serde_json::Value =
        serde_json::from_str(reply.trim()).map_err(|e| format!("配对码校验应答格式错误：{}", e))?;
    if v.get("type").and_then(|t| t.as_str()) == Some("auth_ok") {
        Ok(())
    } else {
        Err("配对码不匹配或对端未配置配对码，请在两端设置里填同一个配对码".to_string())
    }
}

fn send_line(stream: &mut TcpStream, msg: &AppMessage) -> Result<(), String> {
    let line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    stream
        .write_all(format!("{}\n", line).as_bytes())
        .map_err(|e| format!("发送请求失败：{}", e))?;
    stream.flush().map_err(|e| format!("刷新请求失败：{}", e))
}

/// 逐行读回包，直到命中目标 seq 的结果；无关行（含 KVM ack）跳过。
///
/// `skip_ack` 为真时连目标 seq 的 ack 也跳过——`app_list` 的正常应答是
/// 「先 app_ack 再 app_windows」两行，若在 ack 处就返回，真正的窗口清单会被丢掉，
/// 还会被误报成"采集端未接入"。
fn read_until(stream: &mut TcpStream, seq: u64, skip_ack: bool) -> Result<AppReply, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    for _ in 0..MAX_RESPONSE_LINES {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("读取回包失败：{}", e))?;
        if n == 0 {
            break;
        }
        let value: serde_json::Value = match serde_json::from_str(line.trim()) {
            Ok(v) => v,
            Err(_) => continue, // 非法行直接跳过，不改状态
        };
        match parse_app_reply(&value, seq) {
            AppReply::Ignored => continue,
            AppReply::Ack if skip_ack => continue,
            other => return Ok(other),
        }
    }
    Err(format!(
        "对端 {} 秒内没有回应 seq={}，请确认对端在运行且在同一网络",
        IO_TIMEOUT.as_secs(),
        seq
    ))
}

/// 请求窗口清单。成功返回真实清单；失败一律 Err（fail-closed）。
pub fn request_windows(addr: &str, seq: u64) -> Result<Vec<WindowInfo>, String> {
    request_windows_with_token(addr, seq, "")
}

/// P1-1：带配对码的窗口清单请求。回环地址/空配对码行为与旧入口一致。
pub fn request_windows_with_token(
    addr: &str,
    seq: u64,
    token: &str,
) -> Result<Vec<WindowInfo>, String> {
    let mut stream = connect(addr)?;
    control_handshake(&mut stream, addr, token)?;
    send_line(&mut stream, &AppMessage::AppList { seq })?;
    // 跳过 app_ack，等真正的 app_windows / app_error
    match read_until(&mut stream, seq, true)? {
        AppReply::Windows(w) => Ok(w),
        AppReply::Error(reason) => Err(format!("对端拒绝列出窗口：{}", reason)),
        AppReply::Ack => Err("对端只回了确认，没有窗口清单（采集端未接入）".to_string()),
        AppReply::Ignored => unreachable!("read_until 不返回 Ignored"),
    }
}

/// 通用「发一条 app_* 并等确认」。用于 attach/detach/focus。
pub fn send_and_confirm(addr: &str, msg: AppMessage) -> Result<(), String> {
    send_and_confirm_with_token(addr, msg, "")
}

/// P1-1：带配对码的确认消息发送。
pub fn send_and_confirm_with_token(addr: &str, msg: AppMessage, token: &str) -> Result<(), String> {
    let seq = msg.seq();
    let mut stream = connect(addr)?;
    control_handshake(&mut stream, addr, token)?;
    send_line(&mut stream, &msg)?;
    // attach/detach/focus 的正常应答就是 ack，这里必须收下
    match read_until(&mut stream, seq, false)? {
        AppReply::Ack | AppReply::Windows(_) => Ok(()),
        AppReply::Error(reason) => Err(format!("对端拒绝：{}", reason)),
        AppReply::Ignored => unreachable!("read_until 不返回 Ignored"),
    }
}

/// 构造 attach 消息（供命令层调用，避免上层手写协议字段）。
pub fn attach_message(window_id: WindowId, seq: u64) -> AppMessage {
    AppMessage::AppAttach { window_id, seq }
}

/// 构造 detach 消息。
pub fn detach_message(window_id: WindowId, seq: u64) -> AppMessage {
    AppMessage::AppDetach { window_id, seq }
}

/// 构造焦点消息。独立应用窗口获得/失去焦点时发，驱动被控端 arbiter 进/出 RemoteApp。
/// `focused=true` 是输入能被转发的前置条件（arbiter.should_forward 要求 RemoteApp 态）。
pub fn focus_message(window_id: WindowId, focused: bool, seq: u64) -> AppMessage {
    AppMessage::AppFocus {
        window_id,
        focused,
        seq,
    }
}

/// 构造输入消息。nx/ny 为窗口客户区归一化坐标 [0,1]，
/// buttons 为鼠标键位掩码，keys 为当前按下的键码（滚轮用 WHEEL_UP/DOWN 保留码）。
pub fn input_message(
    window_id: WindowId,
    nx: f64,
    ny: f64,
    buttons: u32,
    keys: Vec<u32>,
    seq: u64,
) -> AppMessage {
    AppMessage::AppInput(AppInput {
        window_id,
        nx,
        ny,
        buttons,
        keys,
        seq,
    })
}

/// 复用中的输入长连接。
struct InputConn {
    addr: String,
    stream: TcpStream,
    /// 后台排空线程观测到对端关闭/读失败后置 true，下次发送直接重建。
    dead: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// P1-1：建连时使用的配对码；配置变更后需重建连接重新握手。
    token: String,
}

/// 后台排空输入连接上的回包（ack / app_error）。
///
/// bridge 对每条消息都会回 ack（输入被拒时还会回 app_error）；输入长连接只写不读，
/// 若不排空，未读字节会慢慢填满本端接收缓冲，最终把 bridge 的写调用堵住、连接被迫
/// 断开（表现为输入周期性卡顿）。用一条只读线程排空，写路径保持零等待。
/// 读超时（3s）只是用来周期性醒来检查，不代表连接已死。
fn spawn_input_drain(
    reader: Option<TcpStream>,
    dead: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let Some(mut reader) = reader else {
        dead.store(true, std::sync::atomic::Ordering::Relaxed);
        return;
    };
    let _ = std::thread::Builder::new()
        .name("longrel-input-drain".into())
        .spawn(move || {
            use std::io::{ErrorKind, Read};
            let mut buf = [0u8; 512];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        continue
                    }
                    Err(_) => break,
                }
            }
            dead.store(true, std::sync::atomic::Ordering::Relaxed);
        });
}

/// 高频输入发送：写一行即返回，不等 ack。
///
/// 为什么不复用 send_and_confirm：鼠标移动每秒几十次，每次等 ack 会把输入延迟
/// 堆到几十毫秒；输入是"最新状态覆盖"语义，丢一帧无妨。
/// P2-7：同地址复用一条长连接（断链/写失败/地址变更时自动重建），
/// 不再每个输入事件新建 TCP（connect 本身就有开销和 TIME_WAIT 堆积）。
/// 每条新连接配一个后台排空线程读取服务端回包，避免接收缓冲积压把对端写阻塞。
pub fn send_input_fast(addr: &str, msg: &AppMessage) -> Result<(), String> {
    send_input_fast_with_token(addr, msg, "")
}

/// P1-1：带配对码的高频输入发送（回环地址/空配对码跳过握手）。
pub fn send_input_fast_with_token(addr: &str, msg: &AppMessage, token: &str) -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};
    static INPUT_CONN: OnceLock<Mutex<Option<InputConn>>> = OnceLock::new();
    let cell = INPUT_CONN.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().map_err(|_| "输入连接锁中毒".to_string())?;
    let token = token.trim().to_string();
    if let Some(conn) = guard.as_mut() {
        let alive = !conn.dead.load(std::sync::atomic::Ordering::Relaxed);
        if conn.addr == addr
            && conn.token == token
            && alive
            && send_line(&mut conn.stream, msg).is_ok()
        {
            return Ok(());
        }
    }
    // 无连接 / 地址变了 / 连接已死 / 写失败：丢弃旧连接，重建
    *guard = None;
    let mut stream = connect(addr)?;
    control_handshake(&mut stream, addr, &token)?;
    send_line(&mut stream, msg)?;
    let dead = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    spawn_input_drain(stream.try_clone().ok(), std::sync::Arc::clone(&dead));
    *guard = Some(InputConn {
        addr: addr.to_string(),
        stream,
        dead,
        token,
    });
    Ok(())
}

/// 整屏远程（RustDesk 直连 IP）使用的固定端口。
/// 注意：只输 IP 时 RustDesk 会走 21116 默认服务端口并失败，
/// 必须带 :21118 才能直连到被控端。
pub const RUSTDESK_DIRECT_PORT: u16 = 21118;

/// 拼出 RustDesk 直连地址 `IP:21118`。
pub fn rustdesk_direct_addr(peer_address: &str) -> Result<String, String> {
    let host = peer_address.trim();
    if host.is_empty() {
        return Err("还没有填另一台电脑的地址，先到首次设置里填好".to_string());
    }
    Ok(format!("{}:{}", host, RUSTDESK_DIRECT_PORT))
}

/// 远程连接前置检查：TCP 能不能连到对端 RustDesk 直连口。
/// 只做连接探测，不改任何状态；失败信息要能直接给用户看。
pub fn tcp_reachable(addr: &str, timeout: Duration) -> Result<(), String> {
    let sockaddr = addr
        .to_socket_addrs()
        .map_err(|e| format!("地址 {} 无法解析：{}", addr, e))?
        .next()
        .ok_or_else(|| format!("地址 {} 没有可用 socket", addr))?;
    TcpStream::connect_timeout(&sockaddr, timeout)
        .map(|_| ())
        .map_err(|e| format!("连不上 {}：{}", addr, e))
}

/// 由配置里的对端地址拼 bridge 端口。地址为空时 fail-closed。
pub fn bridge_addr(peer_address: &str) -> Result<String, String> {
    let host = peer_address.trim();
    if host.is_empty() {
        return Err("还没有填另一台电脑的地址，先到首次设置里填好".to_string());
    }
    Ok(format!("{}:38117", host))
}

/// F7：由对端地址拼渲染下行端口（38119），拆成 (host, port) 供渲染端配置。
///
/// 与 `bridge_addr` 共用同一个 host，端口固定为下行口——渲染端连错到 38118 会把
/// 自己当成采集源，方向相反，必须从一开始就分开。
pub fn render_addr(peer_address: &str) -> Result<(String, u16), String> {
    let host = peer_address.trim();
    if host.is_empty() {
        return Err("还没有填另一台电脑的地址，先到首次设置里填好".to_string());
    }
    if host.contains(':') {
        // 对端地址应为纯主机名/IP；带端口会让"哪个端口是控制口"变得含混。
        return Err(format!("对端地址只填 IP 或主机名，不要带端口：{}", host));
    }
    Ok((host.to_string(), kvm_appstream::RENDER_PORT))
}

/// 本机 bridge 控制口（回环）。
pub const LOCAL_BRIDGE_CONTROL: &str = "127.0.0.1:38117";

/// N-8：被控端运行状态快照（launcher 轮询本机 bridge 的 `status` 用）。
#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct BridgeStatus {
    /// bridge 是否可达；false 时其余字段无意义。
    pub reachable: bool,
    /// 当前被控制端挂载的窗口（HWND 数值）；None = 没有窗口级控制。
    pub app_mounted: Option<u64>,
    /// 距最近一次转发输入过了多少秒；None = 本次 bridge 启动后还没收到过有效输入。
    pub last_input_age_secs: Option<u64>,
    /// 已连接的其它座位数量。
    pub connected_seats: usize,
    /// 是否"正在被操作"：有窗口被挂载且 30 秒内收到过有效输入。
    pub controlling: bool,
    /// 给人看的一句话（UI 横幅/托盘提示直接使用）。
    pub detail: String,
}

/// 解析 bridge 的 `status_reply`；字段缺失按保守值处理。独立函数便于单测。
pub fn parse_status_reply(v: &serde_json::Value) -> Option<BridgeStatus> {
    if v.get("type").and_then(|t| t.as_str()) != Some("status_reply") {
        return None;
    }
    let app_mounted = v.get("app_mounted").and_then(|x| x.as_u64());
    let last_input_age_secs = v.get("last_input_age_secs").and_then(|x| x.as_u64());
    let connected_seats = v
        .get("connected_seats")
        .and_then(|x| x.as_u64())
        .unwrap_or(0) as usize;
    let controlling = app_mounted.is_some() && last_input_age_secs.is_some_and(|s| s <= 30);
    let detail = match (app_mounted, last_input_age_secs) {
        (Some(w), Some(age)) if age <= 30 => {
            format!(
                "这台电脑正在被远程操作（窗口 {}，最近输入 {} 秒前）",
                w, age
            )
        }
        (Some(w), Some(age)) => {
            format!("控制端已挂载本机窗口 {}，最近输入 {} 秒前", w, age)
        }
        (Some(w), None) => format!("控制端已挂载本机窗口 {}，尚无输入", w),
        (None, _) if connected_seats > 0 => {
            format!("有 {} 台设备连接到本机（未挂载窗口）", connected_seats)
        }
        (None, _) => "未被远程控制".to_string(),
    };
    Some(BridgeStatus {
        reachable: true,
        app_mounted,
        last_input_age_secs,
        connected_seats,
        controlling,
        detail,
    })
}

/// N-8：查询本机 bridge 状态。短超时，失败返回 `reachable=false`（不弹错、不阻塞 UI）。
pub fn query_bridge_status() -> BridgeStatus {
    const TIMEOUT: Duration = Duration::from_millis(400);
    let fail = |reason: &str| BridgeStatus {
        detail: reason.to_string(),
        ..BridgeStatus::default()
    };
    let sockaddr: std::net::SocketAddr = match LOCAL_BRIDGE_CONTROL.parse() {
        Ok(a) => a,
        Err(_) => return fail("状态查询地址非法"),
    };
    let mut stream = match TcpStream::connect_timeout(&sockaddr, TIMEOUT) {
        Ok(s) => s,
        Err(_) => return fail("本机 bridge 未运行"),
    };
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let _ = stream.set_write_timeout(Some(TIMEOUT));
    let _ = stream.set_nodelay(true);
    if stream
        .write_all(b"{\"type\":\"status\",\"seq\":0}\n")
        .and_then(|_| stream.flush())
        .is_err()
    {
        return fail("状态查询发送失败");
    }
    let mut reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(_) => return fail("状态查询连接复制失败"),
    };
    for _ in 0..4 {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                    if let Some(status) = parse_status_reply(&v) {
                        return status;
                    }
                }
            }
            Err(_) => break,
        }
    }
    fail("bridge 未返回状态")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn parses_status_reply_controlling_and_idle() {
        let controlling = serde_json::json!({
            "type": "status_reply", "seq": 0, "app_mounted": 4242,
            "last_input_age_secs": 3, "connected_seats": 1
        });
        let s = parse_status_reply(&controlling).unwrap();
        assert!(s.controlling);
        assert_eq!(s.app_mounted, Some(4242));
        assert!(s.detail.contains("正在被远程操作"));

        let idle = serde_json::json!({
            "type": "status_reply", "seq": 0, "app_mounted": null,
            "last_input_age_secs": null, "connected_seats": 0
        });
        let s = parse_status_reply(&idle).unwrap();
        assert!(!s.controlling);
        assert_eq!(s.app_mounted, None);
        assert_eq!(s.detail, "未被远程控制");

        let mounted_stale = serde_json::json!({
            "type": "status_reply", "seq": 0, "app_mounted": 7,
            "last_input_age_secs": 120, "connected_seats": 0
        });
        let s = parse_status_reply(&mounted_stale).unwrap();
        assert!(!s.controlling);
        assert!(s.detail.contains("已挂载"));

        assert!(parse_status_reply(&serde_json::json!({"type": "ack"})).is_none());
    }

    fn spawn_fake_bridge(reply: serde_json::Value) -> (String, thread::JoinHandle<()>) {
        spawn_fake_bridge_lines(vec![reply])
    }

    /// 一次回多行（bridge 对 app_list 的真实应答是 app_ack + app_windows 两行）。
    fn spawn_fake_bridge_lines(
        replies: Vec<serde_json::Value>,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() > 0 {
                    for reply in &replies {
                        writeln!(stream, "{}", reply).unwrap();
                    }
                }
            }
        });
        (addr, handle)
    }

    #[test]
    fn request_windows_reads_real_reply() {
        let w = serde_json::json!({
            "type": "app_windows", "seq": 3,
            "windows": [{"id": 42, "title": "记事本", "pid": 7,
                         "rect": {"x":0,"y":0,"w":800,"h":600}, "dpi": 96}]
        });
        let (addr, handle) = spawn_fake_bridge(w);
        let windows = request_windows(&addr, 3).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].title, "记事本");
        handle.join().unwrap();
    }

    #[test]
    fn request_windows_skips_leading_ack() {
        // 真机回归：bridge 先回 app_ack 再回 app_windows；只读第一行会把清单丢掉，
        // 并误报成“采集端未接入”。
        let (addr, handle) = spawn_fake_bridge_lines(vec![
            serde_json::json!({ "type": "app_ack", "seq": 8 }),
            serde_json::json!({
                "type": "app_windows", "seq": 8,
                "windows": [
                    {"id": 11, "title": "记事本", "pid": 7,
                     "rect": {"x":0,"y":0,"w":800,"h":600}, "dpi": 96},
                    {"id": 12, "title": "计算器", "pid": 8,
                     "rect": {"x":10,"y":20,"w":420,"h":300}, "dpi": 96}
                ]
            }),
        ]);
        let windows = request_windows(&addr, 8).expect("不能因为先到的 ack 就报未接入");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[1].title, "计算器");
        handle.join().unwrap();
    }

    #[test]
    fn request_windows_fails_closed_on_error_reply() {
        let (addr, handle) = spawn_fake_bridge(serde_json::json!({
            "type": "app_error", "reason": "no_window_provider", "seq": 5
        }));
        let err = request_windows(&addr, 5).unwrap_err();
        assert!(err.contains("no_window_provider"), "{}", err);
        handle.join().unwrap();
    }

    #[test]
    fn rustdesk_direct_addr_uses_21118_and_rejects_empty_host() {
        assert_eq!(
            rustdesk_direct_addr(" 192.168.0.6 ").unwrap(),
            "192.168.0.6:21118"
        );
        assert!(rustdesk_direct_addr("").is_err());
    }

    #[test]
    fn tcp_reachable_detects_live_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        assert!(tcp_reachable(&addr, Duration::from_millis(300)).is_ok());
    }

    #[test]
    fn bridge_addr_is_fail_closed_on_empty_host() {
        assert!(bridge_addr("").is_err());
        assert_eq!(bridge_addr(" 192.168.1.20 ").unwrap(), "192.168.1.20:38117");
    }

    #[test]
    fn render_addr_uses_downstream_port_and_rejects_port_suffix() {
        assert_eq!(
            render_addr(" 192.168.1.20 ").unwrap(),
            ("192.168.1.20".to_string(), 38119),
            "渲染端必须连下行口 38119"
        );
        assert!(render_addr("").is_err());
        assert!(render_addr("192.168.1.20:38117").is_err(), "带端口必须拒绝");
    }

    #[test]
    fn message_builders_carry_seq_and_window_id() {
        let msg = attach_message(WindowId(9), 4);
        assert_eq!(msg.seq(), 4);
        assert_eq!(serde_json::to_value(&msg).unwrap()["window_id"], 9);
        let msg = detach_message(WindowId(9), 5);
        assert_eq!(msg.seq(), 5);
    }

    #[test]
    fn focus_message_carries_focused_flag() {
        let msg = focus_message(WindowId(7), true, 8);
        let v = serde_json::to_value(&msg).unwrap();
        assert_eq!(v["type"], "app_focus");
        assert_eq!(v["focused"], true);
        assert_eq!(v["window_id"], 7);
        assert_eq!(v["seq"], 8);
        assert_eq!(focus_message(WindowId(7), false, 9).seq(), 9);
    }

    #[test]
    fn input_message_serializes_in_flat_shape_bridge_expects() {
        // bridge 侧用 serde_json::from_value::<AppInput>(整条消息) 解析，
        // 所以 nx/ny/buttons/keys 必须与 type 平级，不能嵌在子对象里。
        let msg = input_message(WindowId(42), 0.25, 0.75, 1, vec![65], 11);
        let v = serde_json::to_value(&msg).unwrap();
        assert_eq!(v["type"], "app_input");
        assert_eq!(v["window_id"], 42);
        assert_eq!(v["nx"], 0.25);
        assert_eq!(v["ny"], 0.75);
        assert_eq!(v["buttons"], 1);
        assert_eq!(v["keys"][0], 65);
        assert_eq!(v["seq"], 11);
        // 反序列化成 AppInput 必须成功——这正是 bridge 的解析路径。
        let back: kvm_appstream::AppInput = serde_json::from_value(v).unwrap();
        assert_eq!(back.window_id, WindowId(42));
        assert!((back.nx - 0.25).abs() < 1e-9);
        assert_eq!(back.buttons, 1);
    }

    #[test]
    fn host_of_strips_port_and_ipv6_brackets() {
        assert_eq!(host_of("192.168.0.6:38117"), "192.168.0.6");
        assert_eq!(host_of("127.0.0.1:38117"), "127.0.0.1");
        assert_eq!(host_of("localhost:38117"), "localhost");
        assert_eq!(host_of("[::1]:38117"), "::1");
    }

    #[test]
    fn control_handshake_sends_auth_and_accepts_auth_ok() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(v["type"], "auth");
            assert_eq!(v["token"], "tok-123456");
            writeln!(s, "{{\"type\":\"auth_ok\",\"seq\":0}}").unwrap();
        });
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        send_control_auth(&mut stream, "tok-123456").unwrap();
        server.join().unwrap();
    }

    #[test]
    fn control_handshake_rejects_auth_fail_and_wrong_reply() {
        for reply in ["{\"type\":\"auth_fail\",\"seq\":0}", "garbage"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let _ = writeln!(s, "{}", reply);
            });
            let mut stream = TcpStream::connect(addr).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            assert!(send_control_auth(&mut stream, "tok-123456").is_err());
            server.join().unwrap();
        }
    }

    #[test]
    fn control_handshake_skips_loopback_so_first_line_is_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(v["type"], "app_list", "回环连接不应插入 auth 握手");
        });
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let addr_str = addr.to_string();
        control_handshake(&mut stream, &addr_str, "tok-123456").unwrap();
        send_line(&mut stream, &AppMessage::AppList { seq: 1 }).unwrap();
        server.join().unwrap();
    }
}
