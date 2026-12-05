use kvm_handoff::{Handoff, HandoffEvent, Key, Owner};
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

pub const LISTEN_ADDR: &str = "127.0.0.1:38117";

#[derive(Debug, Deserialize)]
struct Message {
    #[serde(rename = "type")]
    kind: String,
    seq: u64,
    #[serde(default)]
    owner: Option<String>,
}

/// 运行桥接服务端，阻塞接受连接。
pub fn serve(listener: TcpListener) -> std::io::Result<()> {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                if let Err(e) = handle_client(stream) {
                    eprintln!("bridge: 连接处理失败: {}", e);
                }
            }
            Err(e) => eprintln!("bridge: accept 失败: {}", e),
        }
    }
    Ok(())
}

fn handle_client(stream: TcpStream) -> std::io::Result<()> {
    // 键鼠事件是小包，Nagle 会引入约 40ms 延迟（见 docs/ipc-protocol.md）
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut handoff = Handoff::new();
    // 传输层 seq 去重：重复 seq 只回 ack，不执行动作（与 handoff::switch 幂等一致）
    let mut last_seq = 0u64;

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

        let duplicate = message.seq == 0 || message.seq <= last_seq;
        if !duplicate {
            last_seq = message.seq;
        }

        match message.kind.as_str() {
            "hello" => {
                // 仅握手，回 ack
            }
            "switch" => {
                if !duplicate {
                    for event in handoff.on_switch_with_modifiers(message.seq) {
                        let value = match event {
                            HandoffEvent::InjectKeyUp(key) => json!({
                                "type": "keyup",
                                "key": key_name(key),
                                "seq": message.seq,
                            }),
                            HandoffEvent::ReleaseMouseButtons => json!({
                                "type": "mouse_release", "seq": message.seq,
                            }),
                            HandoffEvent::RestoreFocus => json!({
                                "type": "focus", "seq": message.seq,
                            }),
                        };
                        writeln!(writer, "{}", value)?;
                    }
                    writeln!(
                        writer,
                        "{}",
                        json!({
                            "type": "state",
                            "owner": owner_name(handoff.owner),
                            "seq": message.seq,
                        })
                    )?;
                }
            }
            "clipboard" => {
                if !duplicate {
                    if let Some(owner) = message.owner.as_deref() {
                        handoff.on_clipboard_changed(parse_owner(owner));
                    }
                }
            }
            "keyup" | "ack" => {
                // keyup 由 handoff 在 switch 时统一生成；ack 无需动作
            }
            other => {
                eprintln!("bridge: 忽略未知消息类型: {}", other);
            }
        }

        writeln!(writer, "{}", json!({"type": "ack", "seq": message.seq}))?;
        writer.flush()?;
    }
    Ok(())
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
