use kvm_handoff::{Handoff, HandoffEvent, Key, Owner, Seat, SeatTable};
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

pub mod seats;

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
}

/// 运行桥接服务端，阻塞接受连接（无座位表，兼容旧调用方）。
pub fn serve(listener: TcpListener) -> std::io::Result<()> {
    serve_inner(listener, None)
}

/// G7：带座位表启动。`seat_limit` 同时约束 Handoff 与 SeatTable。
pub fn serve_with_seats(listener: TcpListener, bootstrap: &SeatBootstrap) -> std::io::Result<()> {
    let limit = bootstrap.seat_limit.max(2);
    let mut table = SeatTable::with_limit(limit);
    let snapshots: Vec<_> = bootstrap.seats.iter().cloned().map(Into::into).collect();
    table.restore(&snapshots);
    serve_inner(listener, Some(table))
}

fn serve_inner(listener: TcpListener, seat_table: Option<SeatTable>) -> std::io::Result<()> {
    let limit = seat_table
        .as_ref()
        .map(|t| t.limit())
        .unwrap_or(kvm_handoff::DEFAULT_SEAT_LIMIT);
    let state = Arc::new(Mutex::new(BridgeState {
        handoff: Handoff::with_seat_limit(limit),
        last_seq: 0,
        seat_table,
    }));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                if let Err(e) = handle_client(stream, Arc::clone(&state)) {
                    eprintln!("bridge: 连接处理失败: {}", e);
                }
            }
            Err(e) => eprintln!("bridge: accept 失败: {}", e),
        }
    }
    Ok(())
}

fn handle_client(stream: TcpStream, state: Arc<Mutex<BridgeState>>) -> std::io::Result<()> {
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
        let message: Message = match serde_json::from_str(line.trim()) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("bridge: 忽略非法 JSON ({}): {}", e, line.trim());
                continue;
            }
        };

        // 在锁内一次性完成状态变更与响应构造，锁外写 socket，避免持有锁阻塞其他连接。
        let responses: Vec<serde_json::Value> = {
            let mut st = state.lock().unwrap();
            let duplicate = message.seq == 0 || message.seq <= st.last_seq;
            if !duplicate {
                st.last_seq = message.seq;
            }

            let mut responses = Vec::new();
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
            responses
        };

        for value in responses {
            writeln!(writer, "{}", value)?;
        }
        writeln!(writer, "{}", json!({"type": "ack", "seq": message.seq}))?;
        writer.flush()?;
    }
    Ok(())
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
