use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

fn spawn_bridge() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || kvm_bridge::serve(listener).unwrap());
    port
}

/// 发一批 JSON 行，读到对端关闭，返回所有响应行。
fn talk(port: u16, messages: &[Value]) -> Vec<Value> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    for m in messages {
        writeln!(stream, "{}", m).unwrap();
    }
    stream.flush().unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut out = Vec::new();
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        out.push(serde_json::from_str(line.trim()).unwrap());
    }
    out
}

fn state_of(responses: &[Value]) -> Value {
    responses
        .iter()
        .find(|v| v["type"] == "state")
        .expect("缺少 state 响应")
        .clone()
}

#[test]
fn switch_to_carries_seat_in_state() {
    let port = spawn_bridge();
    let responses = talk(
        port,
        &[
            json!({"type": "hello", "seq": 1}),
            json!({"type": "switch_to", "seat": 2, "seq": 2}),
        ],
    );
    let state = state_of(&responses);
    assert_eq!(state["owner"], "remote");
    assert_eq!(state["seat"], 2);
    assert_eq!(state["seq"], 2);
}

#[test]
fn switch_to_seat_zero_returns_local() {
    let port = spawn_bridge();
    let responses = talk(port, &[json!({"type": "switch_to", "seat": 1, "seq": 1})]);
    assert_eq!(state_of(&responses)["seat"], 1);
    let responses = talk(
        port,
        &[
            json!({"type": "hello", "seq": 2}),
            json!({"type": "switch_to", "seat": 0, "seq": 3}),
        ],
    );
    let state = state_of(&responses);
    assert_eq!(state["owner"], "local");
    assert_eq!(state["seat"], 0);
}

#[test]
fn legacy_switch_still_flips_and_reports_seat() {
    let port = spawn_bridge();
    let responses = talk(
        port,
        &[
            json!({"type": "hello", "seq": 1}),
            json!({"type": "switch", "seq": 2}),
        ],
    );
    let state = state_of(&responses);
    assert_eq!(state["owner"], "remote");
    assert_eq!(state["seat"], 1);
}

#[test]
fn switch_to_across_connections_is_idempotent() {
    let port = spawn_bridge();
    let first = talk(
        port,
        &[
            json!({"type": "hello", "seq": 1}),
            json!({"type": "switch_to", "seat": 1, "seq": 7}),
        ],
    );
    assert_eq!(state_of(&first)["seat"], 1);
    let retry = talk(
        port,
        &[
            json!({"type": "hello", "seq": 8}),
            json!({"type": "switch_to", "seat": 2, "seq": 7}),
        ],
    );
    assert!(!retry.iter().any(|v| v["type"] == "state"));
    assert!(retry.iter().any(|v| v["type"] == "ack" && v["seq"] == 7));
}

#[test]
fn out_of_range_seat_is_ignored() {
    let port = spawn_bridge();
    let responses = talk(
        port,
        &[
            json!({"type": "hello", "seq": 1}),
            json!({"type": "switch_to", "seat": 9, "seq": 2}),
        ],
    );
    assert!(!responses.iter().any(|v| v["type"] == "state"));
    assert!(responses
        .iter()
        .any(|v| v["type"] == "ack" && v["seq"] == 2));
}

#[test]
fn keyup_then_switch_to_releases_modifiers() {
    let port = spawn_bridge();
    let responses = talk(
        port,
        &[
            json!({"type": "hello", "seq": 1}),
            json!({"type": "keyup", "key": "ctrl", "seq": 2}),
            json!({"type": "switch_to", "seat": 2, "seq": 3}),
        ],
    );
    assert!(responses
        .iter()
        .any(|v| v["type"] == "keyup" && v["key"] == "ctrl"));
    assert_eq!(state_of(&responses)["seat"], 2);
}
