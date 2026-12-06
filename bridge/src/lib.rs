use kvm_handoff::{Handoff, HandoffEvent, Owner, Seat, SeatTable};
use serde::Deserialize;
use serde_json::{Value, json};

use app_router::AppRouter;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

pub mod app_router;
pub mod injector;
pub mod seats;
pub mod window_provider;
#[cfg(all(windows, feature = "app-windows"))]
pub mod native_provider;

pub use injector::{KeyInjector, NoopInjector, RecordingInjector};
#[cfg(windows)]
pub use injector::Win32Injector;
pub use kvm_handoff::Key;

use seats::SeatBootstrap;

pub const LISTEN_ADDR: &str = "127.0.0.1:38117";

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
    app_router: AppRouter,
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
    serve_inner(listener, None, Arc::new(injector), None)
}

/// F3：带窗口清单提供者启动（A 机采集端）。app_list 消息将返回真实窗口清单。
/// 其余行为与 `serve_with_injector` 一致（KVM 零回归）。
pub fn serve_with_app_provider<I: KeyInjector + 'static>(
    listener: TcpListener,
    injector: I,
    provider: Arc<dyn app_router::WindowListProvider>,
) -> std::io::Result<()> {
    serve_inner(listener, None, Arc::new(injector), Some(provider))
}

/// G7 + D10：带座位表和自定义注入器启动。
pub fn serve_with_seats_and_injector<I: KeyInjector + 'static>(
    listener: TcpListener,
    bootstrap: &SeatBootstrap,
    injector: I,
) -> std::io::Result<()> {
    let limit = bootstrap.seat_limit.max(2);
    let mut table = SeatTable::with_limit(limit);
    let snapshots: Vec<_> = bootstrap.seats.iter().cloned().map(Into::into).collect();
    table.restore(&snapshots);
    serve_inner(listener, Some(table), Arc::new(injector), None)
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
    let limit = bootstrap.seat_limit.max(2);
    let mut table = SeatTable::with_limit(limit);
    let snapshots: Vec<_> = bootstrap.seats.iter().cloned().map(Into::into).collect();
    table.restore(&snapshots);
    serve_inner(listener, Some(table), Arc::new(injector), Some(provider))
}

fn serve_inner(
    listener: TcpListener,
    seat_table: Option<SeatTable>,
    injector: Arc<dyn KeyInjector>,
    window_provider: Option<Arc<dyn app_router::WindowListProvider>>,
) -> std::io::Result<()> {
    let limit = seat_table
        .as_ref()
        .map(|t| t.limit())
        .unwrap_or(kvm_handoff::DEFAULT_SEAT_LIMIT);
    let state = Arc::new(Mutex::new(BridgeState {
        handoff: Handoff::with_seat_limit(limit),
        last_seq: 0,
        seat_table,
        app_router: match window_provider {
            Some(p) => AppRouter::new().with_window_provider(p),
            None => AppRouter::new(),
        },
    }));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                if let Err(e) = handle_client(stream, Arc::clone(&state), Arc::clone(&injector)) {
                    eprintln!("bridge: 连接处理失败: {}", e);
                }
            }
            Err(e) => eprintln!("bridge: accept 失败: {}", e),
        }
    }
    Ok(())
}

fn handle_client(
    stream: TcpStream,
    state: Arc<Mutex<BridgeState>>,
    injector: Arc<dyn KeyInjector>,
) -> std::io::Result<()> {
    // 键鼠事件是小包，Nagle 会引入约 40ms 延迟（见 docs/ipc-protocol.md）
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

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
                if AppRouter::is_app_message(kind) {
                    let app_out = {
                        let mut st = state.lock().unwrap();
                        st.app_router.route(&probe)
                    };
                    // 回包尽力而为（D59 纪律）：写失败不中断读取循环。
                    let write_ok = app_out.responses.iter().all(|v| writeln!(writer, "{}", v).is_ok())
                        && writeln!(writer, "{}", json!({"type": "ack", "seq": probe.get("seq").and_then(Value::as_u64).unwrap_or(0)})).is_ok()
                        && writer.flush().is_ok();
                    if !write_ok {
                        eprintln!("bridge: app_* 回包写入失败，继续处理后续消息");
                    }
                    // effect 当前只记录日志：采集端（WGC）尚未接入，真机前不得假装已执行。
                    for effect in &app_out.effects {
                        eprintln!("bridge: app effect (未接入采集端): {:?}", effect);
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
                    // 仅握手，回 ack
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
                        for event in st.handoff.on_switch_with_modifiers(message.seq) {
                            record_injection(&event, &mut injections);
                            responses.push(event_to_json(event, message.seq));
                        }
                        responses.push(state_json(&st.handoff, message.seq, st.seat_table.as_ref()));
                    }
                }
                "switch_to" => {
                    // D12：定向切换。缺 seat 视为非法，仅回 ack，不改变状态。
                    // G7：注入座位表后，目标座位必须已绑定设备（seat 0 = 本机除外）。
                    if !duplicate {
                        if let Some(seat) = message.seat {
                            let bound = match st.seat_table.as_ref() {
                                None => true, // 旧行为：只按 seat_limit 校验
                                Some(table) => seat == 0 || table.device_at(seat).is_some(),
                            };
                            if bound {
                                for event in st.handoff.on_switch_to_with_modifiers(message.seq, seat) {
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
        let write_ok = responses.iter().all(|value| writeln!(writer, "{}", value).is_ok())
            && writeln!(writer, "{}", json!({"type": "ack", "seq": message.seq})).is_ok()
            && writer.flush().is_ok();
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
        body["seats"] = json!(
            table
                .export()
                .iter()
                .map(|s| json!({
                    "seat": s.seat,
                    "device_id": s.device_id,
                    "name": s.name,
                    "connected": s.connected,
                }))
                .collect::<Vec<_>>()
        );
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
