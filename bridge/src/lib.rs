use kvm_appstream::{
    evaluate_attach, is_blocked, serve_frames_gated_with_auth, serve_render_channel_with_auth,
    FrameEndpoint, FrameHeader, FrameHub, IntegrityLevel, PermissionDecision, ProtocolEffect,
    UiHint, WindowId, WindowPermission,
};
use kvm_handoff::{Handoff, HandoffEvent, Owner, Seat, SeatTable};
use serde::Deserialize;
use serde_json::{json, Value};

use app_router::AppRouter;
use frame_session::{FrameAdmission, FrameSession};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub mod app_router;
pub mod frame_session;
pub mod injector;
pub mod input_executor;
pub mod local_capture_policy;
#[cfg(all(windows, feature = "app-windows"))]
pub mod native_provider;
pub mod seats;
pub mod window_provider;

// F17：本机采集。关掉 feature 时用同 API 的占位实现，调用点只有一份写法。
#[cfg(all(windows, feature = "local-capture"))]
pub mod local_capture;
#[cfg(not(all(windows, feature = "local-capture")))]
#[path = "local_capture_off.rs"]
pub mod local_capture;
#[cfg(windows)]
pub use injector::Win32Injector;
pub use injector::{KeyInjector, NoopInjector, RecordingInjector};
pub use kvm_handoff::Key;

use seats::SeatBootstrap;

/// 历史默认控制口地址，仅为兼容外部引用保留。
/// `main` 不再直接用它，而是经 `FrameEndpoint::control_loopback()` 取默认端点。
pub const LISTEN_ADDR: &str = "127.0.0.1:38117";

/// 控制口单条连接最长等待时间。半开连接超时后只结束该连接线程，
/// accept 循环继续接收后续客户端（P0-6）。
const CONTROL_READ_TIMEOUT: Duration = Duration::from_secs(3);

/// 控制口单条写入的最长等待时间。对端不读回包时（如只写不读的输入长连接）
/// 不能让处理线程永久阻塞在写系统调用上。
const CONTROL_WRITE_TIMEOUT: Duration = Duration::from_secs(3);

/// 帧通道状态：只有 `Ready` 才允许挂载（没有帧通道却回 ack 等于假装能用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameChannelStatus {
    /// 未启用帧通道（旧入口默认）。
    Disabled,
    /// 已监听，端口为实际绑定值（端口 0 时由系统分配）。
    Ready { port: u16 },
    /// 显式要求启用但绑定失败——挂载 fail-closed。
    BindFailed(String),
}

impl FrameChannelStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Ready { .. } => "ready",
            Self::BindFailed(_) => "bind_failed",
        }
    }

    pub fn port(&self) -> Option<u16> {
        match self {
            Self::Ready { port } => Some(*port),
            _ => None,
        }
    }

    /// 挂载前置条件：必须有可用帧通道，否则给出明确拒绝原因。
    pub fn ensure_ready(&self) -> Result<u16, String> {
        match self {
            Self::Ready { port } => Ok(*port),
            Self::Disabled => Err("frame_channel_disabled".to_string()),
            Self::BindFailed(e) => Err(format!("frame_channel_bind_failed: {}", e)),
        }
    }
}

/// 启动选项。默认不启用帧通道，保持既有入口（含全部旧测试）行为不变。
#[derive(Clone, Default)]
pub struct ServeOptions {
    /// 帧通道端点；`None` = 不启动（仅控制通道）。
    pub frame_endpoint: Option<FrameEndpoint>,
    /// 绑定成功后回传实际端口（端点端口为 0 时由系统分配，供测试/诊断使用）。
    pub frame_port_tx: Option<std::sync::mpsc::Sender<u16>>,
    /// F7：渲染端下行端点（38119）；`None` = 不启动下行，B 端看不到画面。
    pub render_endpoint: Option<FrameEndpoint>,
    /// 下行端口回传（同上，测试用）。
    pub render_port_tx: Option<std::sync::mpsc::Sender<u16>>,
    /// P1-2：attach 权限提供者（宿主侧注入真枚举；`None` = 普通 Medium 放行）。
    pub attach_permissions: Option<Arc<dyn Fn(WindowId) -> WindowPermission + Send + Sync>>,
    /// 跨机鉴权令牌标记位（内部字段，用于 peer 鉴权；空表示不要求）。
    pub auth_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Message {
    #[serde(rename = "type")]
    kind: String,
    seq: u64,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    seat: Option<Seat>,
}

/// 跨连接共享的桥接状态。
///
/// D9 hook 每条消息新建一条 TCP 连接，因此 Handoff 与 last_seq 必须存在于
/// serve 级别；若放在 handle_client 内，seq 去重与 owner 翻转会在每条消息
/// 被重置（D10 冒烟暴露的缺陷）。
struct BridgeState {
    handoff: Handoff,
    last_seq: u64,
    /// G7：Some = 已注入座位表，`switch_to` 必须命中已绑定座位。
    /// None 保持 D11–D13 旧行为（仅按 seat_limit 校验），兼容未接配置的老客户端。
    seat_table: Option<SeatTable>,
    /// F3：应用映射路由。独立 seq 水位，不推进 KVM 的 last_seq（G1 零回归）。
    /// P0-7：AppRouter 独立 Arc，route 在 BridgeState 大锁之外执行；
    /// 慢速 EnumWindows 不阻塞热键/座位表等共享状态访问。
    app_router: Arc<AppRouter>,
    /// F6：帧会话注册表。帧通道线程与本状态共享同一个实例（独立锁，
    /// 避免 60fps 的帧准入和按键消息抢同一把锁）。
    frame: Arc<Mutex<FrameSession>>,
    /// F6：帧通道状态。挂载前先看这里，没有可用通道就拒绝挂载。
    frame_status: FrameChannelStatus,
    /// F7：准入后的帧在这里分发给各渲染端（B 机）。
    hub: FrameHub,
    /// F7：下行通道状态（诊断用，不参与挂载前置检查）。
    render_status: FrameChannelStatus,
    /// F17：本机采集槽位。挂载成功就起采集，取消挂载就停。
    local_capture: Arc<local_capture::LocalCapture>,
    /// F8/F9：输入注入执行器。独立锁——鼠标移动是高频事件，查 Win32 几何 +
    /// SendInput 不能持有 BridgeState 大锁，否则会阻塞帧准入与 KVM 消息。
    input_executor: Arc<Mutex<input_executor::InputExecutor>>,
    /// P1-2：attach 权限提供者（宿主侧注入真枚举）。
    attach_permissions: Option<std::sync::Arc<dyn Fn(WindowId) -> WindowPermission + Send + Sync>>,
    /// N-8：最近一次 app_input 被真正转发（ForwardInput）的时刻。
    /// `status` 查询据此判断被控端是否"正在被操作"。
    last_app_input: Option<std::time::Instant>,
}

/// 运行桥接服务端，阻塞接受连接（无座位表，兼容旧调用方）。
/// 注入器为 Noop：旧调用方（含既有测试）不触发物理按键释放。
pub fn serve(listener: TcpListener) -> std::io::Result<()> {
    serve_with_injector(listener, NoopInjector)
}

/// G7：带座位表启动。`seat_limit` 同时约束 Handoff 与 SeatTable。
/// 注入器为 Noop，保持既有行为。
pub fn serve_with_seats(listener: TcpListener, bootstrap: &SeatBootstrap) -> std::io::Result<()> {
    serve_with_seats_and_injector(listener, bootstrap, NoopInjector)
}

/// D10 阻塞 2：带自定义注入器启动。生产路径传 `Win32Injector`，
/// 测试传 `RecordingInjector`，让 keyup 事件真正有消费方执行物理释放。
pub fn serve_with_injector<I: KeyInjector + 'static>(
    listener: TcpListener,
    injector: I,
) -> std::io::Result<()> {
    serve_inner(
        listener,
        FrameEndpoint::control_loopback(),
        None,
        Arc::new(injector),
        None,
        ServeOptions::default(),
    )
}

/// F3：带窗口清单提供者启动（A 机采集端）。app_list 消息将返回真实窗口清单。
/// 其余行为与 `serve_with_injector` 一致（KVM 零回归）。
pub fn serve_with_app_provider<I: KeyInjector + 'static>(
    listener: TcpListener,
    injector: I,
    provider: Arc<dyn app_router::WindowListProvider>,
) -> std::io::Result<()> {
    serve_inner(
        listener,
        FrameEndpoint::control_loopback(),
        None,
        Arc::new(injector),
        Some(provider),
        ServeOptions::default(),
    )
}

/// G7 + D10：带座位表和自定义注入器启动。
pub fn serve_with_seats_and_injector<I: KeyInjector + 'static>(
    listener: TcpListener,
    bootstrap: &SeatBootstrap,
    injector: I,
) -> std::io::Result<()> {
    serve_configured(
        listener,
        Some(bootstrap),
        injector,
        None,
        ServeOptions::default(),
    )
}

/// 阶段 F 生产入口：座位表 + 窗口清单提供者同时注入。
///
/// A 机采集端启动桥接时走这条：座位表约束 `switch_to`，`app_list` 返回真枚举清单。
/// KVM 消息仍走主 seq 水位，app_* 走独立水位（G1 零回归）。
pub fn serve_with_seats_and_app_provider<I: KeyInjector + 'static>(
    listener: TcpListener,
    bootstrap: &SeatBootstrap,
    injector: I,
    provider: Arc<dyn app_router::WindowListProvider>,
) -> std::io::Result<()> {
    serve_configured(
        listener,
        Some(bootstrap),
        injector,
        Some(provider),
        ServeOptions::default(),
    )
}

/// 全参数入口（生产 `main` 走这条）：控制口准入策略、座位表、provider、帧通道全部可配。
///
/// 帧通道绑定失败**不影响控制通道**（KVM 与 app_list 照常工作），但会让
/// `app_attach` 回 `app_error`——挂载不能"看起来成功但没有画面"。
pub fn serve_configured_with_control<I: KeyInjector + 'static>(
    listener: TcpListener,
    control_endpoint: FrameEndpoint,
    bootstrap: Option<&SeatBootstrap>,
    injector: I,
    window_provider: Option<Arc<dyn app_router::WindowListProvider>>,
    options: ServeOptions,
) -> std::io::Result<()> {
    let seat_table = bootstrap.map(|b| {
        let limit = b.seat_limit.max(2);
        let mut table = SeatTable::with_limit(limit);
        let snapshots: Vec<_> = b.seats.iter().cloned().map(Into::into).collect();
        table.restore(&snapshots);
        table
    });
    serve_inner(
        listener,
        control_endpoint,
        seat_table,
        Arc::new(injector),
        window_provider,
        options,
    )
}

/// 兼容旧调用方：控制口按默认回环策略准入（仅同机）。
/// `bridge/tests` 仍以旧签名启动桥接，生产路径请用 `serve_configured_with_control`。
pub fn serve_configured<I: KeyInjector + 'static>(
    listener: TcpListener,
    bootstrap: Option<&SeatBootstrap>,
    injector: I,
    window_provider: Option<Arc<dyn app_router::WindowListProvider>>,
    options: ServeOptions,
) -> std::io::Result<()> {
    serve_configured_with_control(
        listener,
        FrameEndpoint::control_loopback(),
        bootstrap,
        injector,
        window_provider,
        options,
    )
}

fn serve_inner(
    listener: TcpListener,
    control_endpoint: FrameEndpoint,
    seat_table: Option<SeatTable>,
    injector: Arc<dyn KeyInjector>,
    window_provider: Option<Arc<dyn app_router::WindowListProvider>>,
    options: ServeOptions,
) -> std::io::Result<()> {
    let limit = seat_table
        .as_ref()
        .map(|t| t.limit())
        .unwrap_or(kvm_handoff::DEFAULT_SEAT_LIMIT);
    let frame = Arc::new(Mutex::new(FrameSession::new()));
    // F7：上行（采集端→bridge）准入后进 hub，由 hub 分发给所有下行渲染端。
    let hub = FrameHub::new();
    let frame_status = start_frame_channel(&options, &frame, &hub);
    if let (Some(tx), FrameChannelStatus::Ready { port }) =
        (options.frame_port_tx.as_ref(), &frame_status)
    {
        let _ = tx.send(*port);
    }
    let render_status = start_render_channel(&options, &hub);
    if let (Some(tx), FrameChannelStatus::Ready { port }) =
        (options.render_port_tx.as_ref(), &render_status)
    {
        let _ = tx.send(*port);
    }
    // F17：本机采集要连**自己实际绑定的**端口（可能是系统分配），所以放在
    // 帧通道启动之后构造。帧通道没起来 ⇒ None，采集不可用（不假装能采）。
    let uplink = match &frame_status {
        FrameChannelStatus::Ready { port } => Some(FrameEndpoint::loopback_port(*port)),
        _ => None,
    };
    let local_capture = Arc::new(local_capture::LocalCapture::new(uplink));
    // P1-1：跨机配对码。仅非回环对端需要握手；回环（同机 launcher/hook/采集/
    // 健康自检与全部既有测试）豁免，保持原有行为零回归。
    let control_auth: Option<String> = options
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    let state = Arc::new(Mutex::new(BridgeState {
        handoff: Handoff::with_seat_limit(limit),
        last_seq: 0,
        seat_table,
        app_router: Arc::new(match window_provider {
            Some(p) => AppRouter::new().with_window_provider(p),
            None => AppRouter::new(),
        }),
        frame,
        frame_status,
        hub,
        render_status,
        local_capture,
        input_executor: Arc::new(Mutex::new(input_executor::default_executor())),
        // P1-2：生产入口通过 ServeOptions 注入真枚举权限提供者；
        // None（测试/非 Windows）保持按普通 Medium 窗口放行的兼容行为，
        // 但 evaluate_attach 仍真实执行。
        attach_permissions: options.attach_permissions.clone(),
        last_app_input: None,
    }));
    if control_endpoint.binds_lan() {
        if control_auth.is_some() {
            eprintln!(
                "bridge: 控制口绑 {} 并启用配对码鉴权（非回环对端须先通过 auth 握手）",
                control_endpoint
            );
        } else {
            eprintln!(
                "bridge: 警告：控制口绑 {} 且未配置配对码，仅限受信网络（对端准入：本机/私网地址）",
                control_endpoint
            );
        }
    }
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                // P1-1：先过端点准入闸门（本机/私网），再由 handle_client 对非回环
                // 对端执行配对码握手；peer_addr 失败按 fail-closed 处理，绝不"先连上再说"。
                let peer = match stream.peer_addr() {
                    Ok(addr) => addr.ip(),
                    Err(e) => {
                        eprintln!("bridge: 控制口对端地址读取失败，拒绝连接: {}", e);
                        continue;
                    }
                };
                if !control_peer_allowed(control_endpoint, peer) {
                    eprintln!("bridge: 拒绝未授权对端 {}", peer);
                    continue;
                }
                // P0-6：控制口同样不能串行卡在半开连接上。每条连接独立线程 +
                // 读超时；超时只结束该连接线程，accept 循环立刻回到 incoming。
                if let Err(e) = stream.set_read_timeout(Some(CONTROL_READ_TIMEOUT)) {
                    eprintln!("bridge: 控制口连接 {} 设置读超时失败: {}", peer, e);
                    continue;
                }
                // 写超时：对端不读回包时不让处理线程永久阻塞在写调用上。
                if let Err(e) = stream.set_write_timeout(Some(CONTROL_WRITE_TIMEOUT)) {
                    eprintln!("bridge: 控制口连接 {} 设置写超时失败: {}", peer, e);
                    continue;
                }
                let state = Arc::clone(&state);
                let injector = Arc::clone(&injector);
                // 回环对端豁免握手；跨机对端必须带配对码。
                let conn_auth = if peer.is_loopback() {
                    None
                } else {
                    control_auth.clone()
                };
                std::thread::spawn(move || {
                    if let Err(e) = handle_client(stream, state, injector, conn_auth) {
                        // 半开连接读超时是预期路径，不刷错误日志。
                        if e.kind() != io::ErrorKind::WouldBlock
                            && e.kind() != io::ErrorKind::TimedOut
                        {
                            eprintln!("bridge: 连接 {} 处理失败: {}", peer, e);
                        }
                    }
                });
            }
            Err(e) => eprintln!("bridge: accept 失败: {}", e),
        }
    }
    Ok(())
}

/// 控制口准入闸门：纯逻辑，复用 `FrameEndpoint::allows_peer`，不另造规则。
fn control_peer_allowed(control_endpoint: FrameEndpoint, peer: IpAddr) -> bool {
    control_endpoint.allows_peer(peer)
}

/// P1-1：控制口首条 `auth` 消息校验（纯逻辑，便于单测）。
/// 只接受 `{"type":"auth","token":"..."}`；其它类型/非法 JSON 一律 fail-closed。
fn control_auth_ok(expected: &str, line: &str) -> bool {
    match serde_json::from_str::<Value>(line.trim()) {
        Ok(v) if v.get("type").and_then(Value::as_str) == Some("auth") => {
            let got = v.get("token").and_then(Value::as_str).unwrap_or("");
            kvm_appstream::auth::tokens_match(expected, got)
        }
        _ => false,
    }
}

/// 启动帧通道（可选），返回状态。
///
/// 只在这里绑定端口：绑定失败明确记录并降级为 `BindFailed`，由挂载前置检查拒绝，
/// 不静默"假装帧通道可用"。
fn start_frame_channel(
    options: &ServeOptions,
    frame: &Arc<Mutex<FrameSession>>,
    hub: &FrameHub,
) -> FrameChannelStatus {
    let endpoint = match options.frame_endpoint {
        Some(ep) => ep,
        None => return FrameChannelStatus::Disabled,
    };
    let bound = match TcpListener::bind(endpoint.socket_addr()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "bridge: 帧通道绑定 {} 失败：{}（挂载将 fail-closed）",
                endpoint, e
            );
            return FrameChannelStatus::BindFailed(e.to_string());
        }
    };
    let port = bound
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(endpoint.port);
    let frame_auth = options
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    if endpoint.binds_lan() {
        if frame_auth.is_some() {
            eprintln!(
                "bridge: 帧通道绑 {} 并启用配对码鉴权（非回环对端须先通过握手）",
                endpoint
            );
        } else {
            eprintln!(
                "bridge: 警告：帧通道绑 {} 且未配置配对码，仅限受信网络（对端准入：本机/私网地址）",
                endpoint
            );
        }
    }
    println!("bridge: 帧通道监听 {}（端口 {}）", endpoint, port);

    // 帧通道线程独立：大帧读阻塞不得影响控制通道的按键消息。
    let session = Arc::clone(frame);
    let hub = hub.clone();
    std::thread::spawn(move || {
        // P0-5：handler 要在每条连接线程间共享，必须取得 session/hub 的所有权。
        let handler = move |h: FrameHeader, payload: Vec<u8>| {
            match session.lock().unwrap().admit(h.window_id) {
                FrameAdmission::Accept => {
                    // F7：放行后交给 hub 广播给渲染端。没有渲染端时 hub 只记计数，
                    // 采集端不会因为"没人看"而报错。
                    let report = hub.publish(h.clone(), payload);
                    if h.seq <= 1 || h.seq.is_multiple_of(120) {
                        eprintln!(
                            "bridge: 帧 window={:?} seq={} {}B -> 渲染端 {}（丢旧 {}）",
                            h.window_id,
                            h.seq,
                            h.payload_len,
                            report.delivered,
                            report.dropped_stale
                        );
                    }
                }
                FrameAdmission::Drop(reason) => {
                    if h.seq <= 1 || h.seq.is_multiple_of(60) {
                        eprintln!(
                            "bridge: 丢弃帧（{}）window={:?} seq={}",
                            reason, h.window_id, h.seq
                        );
                    }
                }
            }
        };
        if let Err(e) = serve_frames_gated_with_auth(
            bound,
            move |ip| endpoint.allows_peer(ip),
            frame_auth,
            handler,
        ) {
            eprintln!("bridge: 帧通道退出: {}", e);
        }
    });
    FrameChannelStatus::Ready { port }
}

/// F7：启动渲染端下行通道（可选），返回状态。
///
/// 下行不可用**不阻止挂载**：挂载与采集是 A 机内部的事，B 端连不上只是"看不到"，
/// 与"挂载假成功"不是一类问题。这里如实记状态供 `app_stats` 诊断。
fn start_render_channel(options: &ServeOptions, hub: &FrameHub) -> FrameChannelStatus {
    let endpoint = match options.render_endpoint {
        Some(ep) => ep,
        None => return FrameChannelStatus::Disabled,
    };
    let bound = match TcpListener::bind(endpoint.socket_addr()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "bridge: 渲染下行绑定 {} 失败：{}（B 端将看不到画面）",
                endpoint, e
            );
            return FrameChannelStatus::BindFailed(e.to_string());
        }
    };
    let port = bound
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(endpoint.port);
    let render_auth = options
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    if endpoint.binds_lan() {
        if render_auth.is_some() {
            eprintln!(
                "bridge: 渲染下行绑 {} 并启用配对码鉴权（非回环对端须先通过握手）",
                endpoint
            );
        } else {
            eprintln!(
                "bridge: 警告：渲染下行绑 {} 且未配置配对码，仅限受信网络（对端准入：本机/私网地址）",
                endpoint
            );
        }
    }
    println!("bridge: 渲染下行监听 {}（端口 {}）", endpoint, port);
    let hub = hub.clone();
    std::thread::spawn(move || {
        if let Err(e) = serve_render_channel_with_auth(
            bound,
            move |ip| endpoint.allows_peer(ip),
            render_auth,
            hub,
        ) {
            eprintln!("bridge: 渲染下行退出: {}", e);
        }
    });
    FrameChannelStatus::Ready { port }
}

fn handle_client(
    stream: TcpStream,
    state: Arc<Mutex<BridgeState>>,
    injector: Arc<dyn KeyInjector>,
    auth_token: Option<String>,
) -> std::io::Result<()> {
    // 键鼠事件是小包，Nagle 会引入约 40ms 延迟（见 docs/ipc-protocol.md）
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    // P1-1：跨机控制口先做 JSON `auth` 握手；失败或首条不是 auth 一律断开。
    // 回环对端（auth_token=None）跳过，保持既有协议与测试零回归。
    if let Some(expected) = auth_token.as_deref() {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        let seq = serde_json::from_str::<Value>(line.trim())
            .ok()
            .and_then(|v| v.get("seq").and_then(Value::as_u64))
            .unwrap_or(0);
        let ok = if n > 0 {
            control_auth_ok(expected, &line)
        } else {
            false
        };
        let reply = if ok {
            json!({"type": "auth_ok", "seq": seq})
        } else {
            json!({"type": "auth_fail", "seq": seq, "reason": "auth_failed"})
        };
        let _ = writeln!(writer, "{}", reply);
        let _ = writer.flush();
        if !ok {
            eprintln!("bridge: 控制口配对码校验失败，已断开");
            return Ok(());
        }
    }
    // F6：帧会话注册表独立取一份 Arc，effect 落地时不必再抢 BridgeState 的锁。
    let frame = Arc::clone(&state.lock().unwrap().frame);
    // F8/F9：输入注入执行器同样独立取一份，高频注入不抢大锁。
    let input_executor = Arc::clone(&state.lock().unwrap().input_executor);
    // P1-2：attach 权限提供者独立取一份。
    let attach_permissions = state.lock().unwrap().attach_permissions.clone();

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        // F3：app_* 消息走独立路由，不解析为 BridgeMessage、不推进 KVM seq 水位。
        // 先探测 type 前缀，非法 JSON 仍按原逻辑忽略（兼容 KVM 消息处理）。
        if let Ok(probe) = serde_json::from_str::<Value>(line.trim()) {
            if let Some(kind) = probe.get("type").and_then(Value::as_str) {
                if kind == "status" {
                    // N-8：被控端状态查询（只读，不推进任何 seq 水位）。
                    // 供 launcher 轮询，在本机被挂载窗口/正在被操作时给出提示。
                    let seq = probe.get("seq").and_then(Value::as_u64).unwrap_or(0);
                    let reply = {
                        let st = state.lock().unwrap();
                        let mounted = st.frame.lock().unwrap().mounted().map(|WindowId(id)| id);
                        let last_input_age_secs = st.last_app_input.map(|t| t.elapsed().as_secs());
                        let connected_seats = st
                            .seat_table
                            .as_ref()
                            .map(|t| t.connected_count())
                            .unwrap_or(0);
                        json!({
                            "type": "status_reply",
                            "seq": seq,
                            "app_mounted": mounted,
                            "last_input_age_secs": last_input_age_secs,
                            "connected_seats": connected_seats,
                        })
                    };
                    let _ = writeln!(writer, "{}", reply);
                    let _ = writer.flush();
                    continue;
                }
                if kind == "app_stats" {
                    // bridge 级诊断（F15 验收/排障）：只读，不推进协议 seq 水位。
                    let seq = probe.get("seq").and_then(Value::as_u64).unwrap_or(0);
                    let stats = {
                        let st = state.lock().unwrap();
                        let (accepted, dropped) = st.frame.lock().unwrap().stats();
                        let mounted = st.frame.lock().unwrap().mounted();
                        let hub = st.hub.stats();
                        json!({
                            "type": "app_stats",
                            "seq": seq,
                            "frame": {
                                "status": st.frame_status.label(),
                                "port": st.frame_status.port(),
                                "mounted": mounted.map(|WindowId(id)| id),
                                "accepted": accepted,
                                "dropped": dropped,
                            },
                            "render": {
                                "status": st.render_status.label(),
                                "port": st.render_status.port(),
                                "subscribers": hub.subscribers,
                                "published": hub.published,
                                "delivered": hub.taken,
                                "dropped_stale": hub.dropped_stale,
                            },
                            // F17：本机采集状态。`window` 有值 = 采集线程正在跑。
                            "capture": {
                                "available": st.local_capture.available(),
                                "window": st.local_capture.window().map(|WindowId(id)| id),
                            },
                        })
                    };
                    let _ = writeln!(writer, "{}", stats);
                    let _ = writer.flush();
                    continue;
                }
                if AppRouter::is_app_message(kind) {
                    // F6 前置：没有可用帧通道就拒绝挂载。
                    // "挂上却看不到画面"却回 ack 是最坏的假成功，必须 fail-closed。
                    if kind == "app_attach" {
                        let refusal = {
                            let st = state.lock().unwrap();
                            st.frame_status.ensure_ready().err()
                        };
                        if let Some(reason) = refusal {
                            let seq = probe.get("seq").and_then(Value::as_u64).unwrap_or(0);
                            let _ = writeln!(
                                writer,
                                "{}",
                                json!({"type": "app_error", "reason": reason, "seq": seq})
                            );
                            let _ = writeln!(writer, "{}", json!({"type": "ack", "seq": seq}));
                            let _ = writer.flush();
                            continue;
                        }
                        // P1-2：attach 前置权限检查（安全桌面/UIPI 策略），
                        // 不通过直接拒绝，不进 AppRouter（避免先挂载再回滚）。
                        if let Err(reason) =
                            attachment_permitted(&probe, attach_permissions.as_ref())
                        {
                            let seq = probe.get("seq").and_then(Value::as_u64).unwrap_or(0);
                            eprintln!("bridge: attach 被权限策略拒绝：{}", reason);
                            let _ = writeln!(
                                writer,
                                "{}",
                                json!({"type": "app_error", "reason": reason, "seq": seq})
                            );
                            let _ = writeln!(writer, "{}", json!({"type": "ack", "seq": seq}));
                            let _ = writer.flush();
                            continue;
                        }
                    }
                    // 只在大锁内取 Arc，随后立即释放锁再 route：app_list 的
                    // 慢枚举不能持 BridgeState 锁，否则热键切换/app_stats 被冻结。
                    let app_router = Arc::clone(&state.lock().unwrap().app_router);
                    let app_out = app_router.route(&probe);
                    let seq = probe.get("seq").and_then(Value::as_u64).unwrap_or(0);
                    // 本机采集槽位也取一份 Arc（上面已取过帧会话，不重复取）。
                    let capture = Arc::clone(&state.lock().unwrap().local_capture);
                    // F6/F17：effect 必须先落地、**再**回 ack。
                    // 顺序反过来的话，采集起不来也已经 ack 了，控制端会以为挂上了、
                    // 却永远黑屏——那是最坏的假成功。
                    // 改色失败与挂载失败分开：改色不需要回滚挂载，
                    // 借用 refusal 会在 detach(WindowId(0)) 时误伤状态。
                    // (window, 拒绝原因, 是否已在本机登记挂载需撤销)
                    let mut refusal: Option<(WindowId, String, bool)> = None;
                    for effect in &app_out.effects {
                        match effect {
                            ProtocolEffect::Attach(window) => {
                                // P2-17：FrameSession 登记失败（invalid_window_id /
                                // another_window_mounted）必须回 app_error，不能打条日志
                                // 就照常 ack——控制端会以为挂上了却永远没有画面。
                                match frame.lock().unwrap().attach(*window) {
                                    Ok(()) => {
                                        // 只有编译了本机采集才真起采集；默认构建跳过，
                                        // 保持 F7 之前"外部采集端推帧"的行为不变。
                                        if capture.available() {
                                            if let Err(e) = capture.begin(*window) {
                                                refusal = Some((*window, e, true));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        eprintln!(
                                            "bridge: 登记挂载失败（{}）window={:?}",
                                            e, window
                                        );
                                        if refusal.is_none() {
                                            refusal = Some((*window, e.to_string(), false));
                                        }
                                    }
                                }
                            }
                            ProtocolEffect::Detach(window) => {
                                if let Err(e) = frame.lock().unwrap().detach(*window) {
                                    eprintln!("bridge: 注销挂载失败（{}）window={:?}", e, window);
                                }
                                if capture.end(*window).is_some() {
                                    eprintln!("bridge: 已停止本机采集 window={:?}", window);
                                }
                                // 窗口卸载：撤销映射期间抬高的被控窗口层级，
                                // 再清掉残留按键，避免下次挂载时重复 down。
                                input_executor.lock().unwrap().release_focus();
                            }
                            ProtocolEffect::ForwardInput(_window) => {
                                // P1-5：KVM 热键切整屏会把同一份会话置为 RemoteFull，
                                // 此时 `ProtocolSession::handle` 的 `should_forward` 返回
                                // false、不会产出 ForwardInput effect —— app 输入自然被丢弃，
                                // 与 KVM 热键路径不会双路注入（单一会话状态，无双水位/双状态机）。
                                //
                                // F8/F9：真正把输入打到被控端窗口。输入是高频事件，
                                // 失败只记日志、不回错误包（否则会塞满回包通道），
                                // 也不回滚挂载。解析失败说明格式不对，fail-closed 跳过。
                                //
                                // P2-6：文本只解析一次（上面的 from_str::<Value>）；
                                // 这里直接从 `&probe` 反序列化 AppInput（零拷贝借用），
                                // 不再 probe.clone() + from_value 深拷贝整棵树。
                                match <kvm_appstream::AppInput as serde::Deserialize>::deserialize(
                                    &probe,
                                ) {
                                    Ok(input) => {
                                        if let Err(e) =
                                            input_executor.lock().unwrap().inject(&input)
                                        {
                                            eprintln!("bridge: 输入注入失败：{}", e);
                                        }
                                        // N-8：记录最近一次成功转发的输入时刻（不持锁做注入）。
                                        if let Ok(mut st) = state.lock() {
                                            st.last_app_input = Some(std::time::Instant::now());
                                        }
                                    }
                                    Err(_) => {
                                        eprintln!("bridge: 输入消息格式非法，已跳过");
                                    }
                                }
                            }
                            ProtocolEffect::FocusEnter(window) => {
                                // 焦点进入：先激活被控端目标窗口，再清掉残留按键。
                                // 不激活时首次点击常被 Windows 当作"点醒窗口"吞掉，
                                // 用户感知就是"映射应用点击失效"。
                                input_executor.lock().unwrap().focus_window(window.0);
                            }
                            ProtocolEffect::FocusLeave => {
                                // 主控端映射窗口失焦：被控端目标窗口不必继续盖在其他程序上，
                                // 否则会影响对端本机操作；同时清残留按键。
                                input_executor.lock().unwrap().release_focus();
                            }
                            other => {
                                eprintln!("bridge: app effect (未接入): {:?}", other)
                            }
                        }
                    }
                    let responses = match refusal {
                        Some((window, reason, mounted_here)) => {
                            // P2-18：协议会话在 route 时已记为 mounted=Some(window)；
                            // 宿主执行 Attach 失败后必须回滚，否则重发 app_attach 走
                            // "已挂载 → Accepted" 分支不再产出 Attach effect，重试永远黑屏。
                            app_router.rollback_attach(window);
                            if mounted_here {
                                // 采集失败：撤回刚登记的挂载，否则帧通道继续放行、
                                // 控制端却永远等不到画面。
                                let _ = frame.lock().unwrap().detach(window);
                                input_executor.lock().unwrap().release_focus();
                            }
                            eprintln!("bridge: 挂载失败 window={:?}：{}", window, reason);
                            vec![json!({"type": "app_error", "reason": reason, "seq": seq})]
                        }
                        None => app_out.responses.clone(),
                    };
                    // 回包尽力而为（D59 纪律）：写失败不中断读取循环。
                    // P2-16：逐条尝试写 + ack（app_input 除外）+ flush，不能用 `&&` 短路——
                    // 第一条失败就跳过后续响应/ack/flush 等于放弃"尽力"。
                    let mut write_ok = true;
                    for value in &responses {
                        if writeln!(writer, "{}", value).is_err() {
                            write_ok = false;
                        }
                    }
                    // 高频 app_input 不回 ack：launcher 的输入长连接只写不读，
                    // 每条 input 都回 ack 会慢慢填满客户端接收缓冲，最终把
                    // bridge 的写调用堵死（CONTROL_WRITE_TIMEOUT 后断开）。
                    // 输入是"最新状态覆盖"语义，不需要确认；错误响应照常写。
                    if kind != "app_input"
                        && writeln!(writer, "{}", json!({"type": "ack", "seq": seq})).is_err()
                    {
                        write_ok = false;
                    }
                    if writer.flush().is_err() {
                        write_ok = false;
                    }
                    if !write_ok {
                        eprintln!("bridge: app_* 回包写入失败，继续处理后续消息");
                    }
                    continue;
                }
            }
        }

        let message: Message = match serde_json::from_str(line.trim()) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("bridge: 忽略非法 JSON ({}): {}", e, line.trim());
                continue;
            }
        };

        // 在锁内一次性完成状态变更与响应构造，锁外写 socket + 执行物理注入，
        // 避免持有锁阻塞其他连接或做系统调用。
        let (responses, injections): (Vec<serde_json::Value>, Vec<Key>) = {
            let mut st = state.lock().unwrap();
            let duplicate = message.seq == 0 || message.seq <= st.last_seq;
            if !duplicate {
                st.last_seq = message.seq;
            }

            let mut responses = Vec::new();
            let mut injections = Vec::new();
            match message.kind.as_str() {
                "hello" => {
                    // 新控制会话握手。Deskflow hook 每次进程启动先发 hello(seq=0)，
                    // 其内部 seq 计数器同时从 1 重新开始；不重置水位的话，重启后的
                    // keyup/switch 会全部被当作重复消息静默丢弃（热键切换永久失效）。
                    // 只在 seq==0 时重置：带递增 seq 的 hello 属于同一会话，不重置。
                    if message.seq == 0 {
                        st.last_seq = 0;
                        st.app_router.reset_kvm_seq();
                    }
                }
                "keyup" => {
                    // D9 hook 在 switch 前发送 keyup(ctrl)，表示"切换后需释放该键"。
                    // handoff 在 switch 时统一生成注入事件，故先标记修饰键。
                    if !duplicate {
                        if let Some(key) = message.key.as_deref() {
                            mark_modifier(&mut st.handoff, key);
                        }
                    }
                }
                "switch" => {
                    if !duplicate {
                        // P1-4：switch 可带 seat 字段——尊重它并校验范围（0..seat_limit），
                        // 越界回错误；缺省回退旧二值翻转（本机 ↔ 座位 1）。
                        // P1-8：显式 seat 与 switch_to 同样要求目标座位已绑定且在线
                        // （旧 hook 的二值翻转不在此列，保持兼容）。
                        let explicit_seat = message.seat.is_some();
                        let target = match message.seat {
                            Some(seat) => seat,
                            None => legacy_flip_target(st.handoff.seat()),
                        };
                        if usize::from(target) >= st.handoff.seat_limit() {
                            responses.push(json!({
                                "type": "error",
                                "reason": "seat_out_of_range",
                                "seat": target,
                                "seq": message.seq,
                            }));
                        } else if explicit_seat && !seat_usable(st.seat_table.as_ref(), target) {
                            responses.push(json!({
                                "type": "error",
                                "reason": "seat_offline",
                                "seat": target,
                                "seq": message.seq,
                            }));
                            eprintln!("bridge: 拒绝切换到离线/未绑定座位 {}", target);
                        } else {
                            for event in st.handoff.on_switch_to_with_modifiers(message.seq, target)
                            {
                                record_injection(&event, &mut injections);
                                responses.push(event_to_json(event, message.seq));
                            }
                            responses.push(state_json(
                                &st.handoff,
                                message.seq,
                                st.seat_table.as_ref(),
                            ));
                            // P1-5：KVM 热键同时驱动 appstream 会话（同一份 ProtocolSession：
                            // 切整屏 → RemoteFull → app 输入被 should_forward 拒绝）。
                            if let ProtocolEffect::SwitchFull(s) =
                                st.app_router.handle_kvm_switch(message.seq, target)
                            {
                                eprintln!("bridge: KVM 切到整屏座位 {}（app 输入已暂停）", s);
                            }
                        }
                    }
                }
                "switch_to" => {
                    // D12：定向切换。缺 seat 视为非法，仅回 ack，不改变状态。
                    if !duplicate {
                        if let Some(seat) = message.seat {
                            // P1-4：统一座位校验（0..seat_limit），越界回错误。
                            let in_range = usize::from(seat) < st.handoff.seat_limit();
                            // G7 + P1-8：注入座位表后，目标座位必须已绑定**且在线**
                            // （seat 0 = 本机除外）；离线座位拒绝切换并回明确错误。
                            let bound = in_range && seat_usable(st.seat_table.as_ref(), seat);
                            if !in_range {
                                responses.push(json!({
                                    "type": "error",
                                    "reason": "seat_out_of_range",
                                    "seat": seat,
                                    "seq": message.seq,
                                }));
                            } else if !bound {
                                responses.push(json!({
                                    "type": "error",
                                    "reason": "seat_offline",
                                    "seat": seat,
                                    "seq": message.seq,
                                }));
                                eprintln!("bridge: 拒绝切换到离线/未绑定座位 {}", seat);
                            } else {
                                for event in
                                    st.handoff.on_switch_to_with_modifiers(message.seq, seat)
                                {
                                    record_injection(&event, &mut injections);
                                    responses.push(event_to_json(event, message.seq));
                                }
                                if st.handoff.seat() == seat {
                                    responses.push(state_json(
                                        &st.handoff,
                                        message.seq,
                                        st.seat_table.as_ref(),
                                    ));
                                }
                                // P1-5：KVM 定向切换也驱动 appstream 会话。
                                if let ProtocolEffect::SwitchFull(s) =
                                    st.app_router.handle_kvm_switch(message.seq, seat)
                                {
                                    eprintln!("bridge: KVM 切到整屏座位 {}（app 输入已暂停）", s);
                                }
                            }
                        }
                    }
                }
                "clipboard" => {
                    if !duplicate {
                        if let Some(owner) = message.owner.as_deref() {
                            st.handoff.on_clipboard_changed(parse_owner(owner));
                        }
                    }
                }
                "ack" => {
                    // 对端确认，无需动作
                }
                other => {
                    eprintln!("bridge: 忽略未知消息类型: {}", other);
                }
            }
            (responses, injections)
        };

        // D59 根因修复：回包是尽力而为（best-effort）。真实 D9 hook 在一条连接里
        // 发完 hello/keyup/switch 后即刻 close、从不读响应；对端关闭后写 ack 会返回
        // BrokenPipe/WSAECONNABORTED。若在此用 `?` 提前返回，同一连接内核缓冲区里
        // 尚未 read_line 的 keyup/switch 就被丢弃，残留修饰键无法释放（真机 Ctrl 粘键）。
        // 写入失败只记录、不中断读取循环；物理注入不依赖 socket，必须照常执行。
        // P2-16：同样逐条尽力写（不短路），ack 必写、flush 必执行。
        let mut write_ok = true;
        for value in &responses {
            if writeln!(writer, "{}", value).is_err() {
                write_ok = false;
            }
        }
        if writeln!(writer, "{}", json!({"type": "ack", "seq": message.seq})).is_err() {
            write_ok = false;
        }
        if writer.flush().is_err() {
            write_ok = false;
        }
        if !write_ok {
            eprintln!("bridge: 回包写入失败（对端可能已关闭），继续处理后续消息与物理注入");
        }

        // D10 阻塞 2：锁外执行物理修饰键释放。放在回包之后，避免 SendInput
        // 阻塞 socket 响应；注入失败由 injector 内部吞掉，不影响状态机。
        for key in injections {
            injector.inject_key_up(key);
        }
    }
    Ok(())
}

/// 从 handoff 事件中提取需要物理释放的修饰键（在 event 被 event_to_json 消费前调用）。
fn record_injection(event: &HandoffEvent, injections: &mut Vec<Key>) {
    if let HandoffEvent::InjectKeyUp(key) = event {
        injections.push(*key);
    }
}

/// P1-4：旧二值翻转目标（本机 ↔ 座位 1）。仅用于不带 seat 字段的旧客户端。
fn legacy_flip_target(seat: Seat) -> Seat {
    if seat == 0 {
        1
    } else {
        0
    }
}

/// P1-8：目标座位是否可切。座位 0（本机）永远可切；注入了座位表时，
/// 其余座位必须已绑定且在线；未注入座位表（旧客户端/测试）只按范围校验。
fn seat_usable(table: Option<&SeatTable>, seat: Seat) -> bool {
    match table {
        None => true,
        Some(table) => {
            seat == 0
                || table
                    .device_at(seat)
                    .is_some_and(|(_, connected)| connected)
        }
    }
}

/// P1-2：attach 前置权限检查（安全桌面/UIPI 策略）。`Deny` → Err(reason)，
/// 调用方回 app_error 并拒绝挂载。未注入权限提供者时按普通 Medium 窗口放行
/// （零回归），但 `evaluate_attach` 仍真实执行。
fn attachment_permitted(
    probe: &Value,
    permissions: Option<&std::sync::Arc<dyn Fn(WindowId) -> WindowPermission + Send + Sync>>,
) -> Result<(), String> {
    let window_id = probe
        .get("window_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| "attach_missing_window_id".to_string())?;
    let target = match permissions {
        Some(get) => get(WindowId(window_id)),
        None => WindowPermission {
            integrity: IntegrityLevel::Medium,
            secure_desktop: false,
            cross_process: false,
        },
    };
    match evaluate_attach(target, IntegrityLevel::Medium, false) {
        decision if is_blocked(decision) => Err(deny_reason(decision)),
        _ => Ok(()),
    }
}

/// P1-2：把 `Deny` 决策翻译成可读拒绝原因（回给客户端的 app_error.reason）。
fn deny_reason(decision: PermissionDecision) -> String {
    match decision {
        PermissionDecision::Deny(UiHint::SwitchToFullDesktop) => {
            "attach_denied: secure_desktop".to_string()
        }
        PermissionDecision::Deny(UiHint::AdminNeedsHostLaunch) => {
            "attach_denied: admin_required".to_string()
        }
        PermissionDecision::Deny(UiHint::WindowOutOfScope) => {
            "attach_denied: cross_process".to_string()
        }
        _ => "attach_denied".to_string(),
    }
}

/// 把 keyup 消息标记到 handoff 的修饰键状态，供 switch 时统一释放。
fn mark_modifier(handoff: &mut Handoff, key: &str) {
    match key {
        "ctrl" => handoff.modifiers.ctrl = true,
        "alt" => handoff.modifiers.alt = true,
        "shift" => handoff.modifiers.shift = true,
        "win" => handoff.modifiers.win = true,
        _ => {}
    }
}

fn event_to_json(event: HandoffEvent, seq: u64) -> serde_json::Value {
    match event {
        HandoffEvent::InjectKeyUp(key) => json!({
            "type": "keyup",
            "key": key_name(key),
            "seq": seq,
        }),
        HandoffEvent::ReleaseMouseButtons => json!({
            "type": "mouse_release", "seq": seq,
        }),
        HandoffEvent::RestoreFocus => json!({
            "type": "focus", "seq": seq,
        }),
    }
}

/// state 响应同时带 owner（旧客户端兼容）与 seat（多机直达）。
/// G7：注入座位表后额外回显 seat_limit / seats，供 UI 与远端核对绑定。
fn state_json(handoff: &Handoff, seq: u64, table: Option<&SeatTable>) -> serde_json::Value {
    let mut body = json!({
        "type": "state",
        "owner": owner_name(handoff.owner),
        "seat": handoff.seat(),
        "seq": seq,
    });
    if let Some(table) = table {
        body["seat_limit"] = json!(table.limit());
        body["seats"] = json!(table
            .export()
            .iter()
            .map(|s| json!({
                "seat": s.seat,
                "device_id": s.device_id,
                "name": s.name,
                "connected": s.connected,
            }))
            .collect::<Vec<_>>());
    }
    body
}

fn owner_name(owner: Owner) -> &'static str {
    match owner {
        Owner::Local => "local",
        Owner::Remote => "remote",
    }
}

fn parse_owner(s: &str) -> Owner {
    match s {
        "remote" => Owner::Remote,
        _ => Owner::Local,
    }
}

fn key_name(key: Key) -> &'static str {
    match key {
        Key::Ctrl => "ctrl",
        Key::Alt => "alt",
        Key::Shift => "shift",
        Key::Win => "win",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_gate_reuses_shared_peer_policy() {
        let loopback = FrameEndpoint::control_loopback();
        assert!(control_peer_allowed(loopback, "127.0.0.1".parse().unwrap()));
        assert!(!control_peer_allowed(
            loopback,
            "192.168.0.6".parse().unwrap()
        ));

        let lan = FrameEndpoint::control_lan();
        assert!(control_peer_allowed(lan, "127.0.0.1".parse().unwrap()));
        assert!(control_peer_allowed(lan, "192.168.0.6".parse().unwrap()));
        assert!(!control_peer_allowed(lan, "8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn control_auth_accepts_only_matching_auth_message() {
        assert!(control_auth_ok(
            "abcdef123456",
            r#"{"type":"auth","seq":0,"token":"abcdef123456"}"#
        ));
        assert!(!control_auth_ok(
            "abcdef123456",
            r#"{"type":"auth","seq":0,"token":"wrong-token"}"#
        ));
        assert!(
            !control_auth_ok("abcdef123456", r#"{"type":"app_list","seq":1}"#),
            "非 auth 消息不能绕过鉴权"
        );
        assert!(!control_auth_ok("abcdef123456", "not-json"));
        assert!(!control_auth_ok(
            "abcdef123456",
            r#"{"type":"auth","token":123}"#
        ));
    }
}
