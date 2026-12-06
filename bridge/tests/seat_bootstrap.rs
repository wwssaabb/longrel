//! G7：座位表从配置注入 bridge。
//! RED → GREEN：启动时加载座位表后，switch_to 必须遵守绑定关系，
//! state 响应回显座位表，便于 UI/远端核对。

use kvm_bridge::seats::{load_seats, parse_argv, SeatBootstrap, SeatRow};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

fn bootstrap() -> SeatBootstrap {
    SeatBootstrap {
        seat_limit: 3,
        seats: vec![SeatRow {
            seat: 2,
            device_id: "dev-0000000000002-0000".into(),
            name: "客厅主机".into(),
            connected: true,
        }],
    }
}

#[test]
fn parse_argv_reads_seats_and_limit() {
    let parsed = parse_argv(&["--seats", "C:\\data\\seats.json", "--seat-limit", "4"]).unwrap();
    assert_eq!(parsed.seats_path.as_deref(), Some("C:\\data\\seats.json"));
    assert_eq!(parsed.seat_limit, Some(4));
}

#[test]
fn parse_argv_rejects_unknown_flag() {
    assert!(parse_argv(&["--unknown"]).is_err());
    assert!(parse_argv(&["--seats"]).is_err());
}

#[test]
fn load_seats_roundtrip() {
    let dir = std::env::temp_dir().join(format!("longrel-g7-seats-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("seats.json");
    let expected = bootstrap();
    std::fs::write(&path, serde_json::to_string(&expected).unwrap()).unwrap();

    let loaded = load_seats(&path).unwrap();
    assert_eq!(loaded.seat_limit, 3);
    assert_eq!(loaded.seats.len(), 1);
    assert_eq!(loaded.seats[0].device_id, expected.seats[0].device_id);

    let _ = std::fs::remove_dir_all(&dir);
}

fn spawn_with_bootstrap(b: SeatBootstrap) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || kvm_bridge::serve_with_seats(listener, &b).unwrap());
    port
}

fn talk(port: u16, messages: &[Value]) -> Vec<Value> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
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
        if !line.trim().is_empty() {
            out.push(serde_json::from_str(line.trim()).unwrap());
        }
    }
    out
}

#[test]
fn unbound_seat_is_rejected_when_table_loaded() {
    let port = spawn_with_bootstrap(bootstrap());
    let responses = talk(
        port,
        &[json!({"type": "switch_to", "seat": 1, "seq": 2})],
    );
    assert!(!responses.iter().any(|v| v["type"] == "state"));
    assert!(responses.iter().any(|v| v["type"] == "ack" && v["seq"] == 2));
}

#[test]
fn bound_seat_switches_and_state_exposes_seat_table() {
    let port = spawn_with_bootstrap(bootstrap());
    let responses = talk(
        port,
        &[json!({"type": "switch_to", "seat": 2, "seq": 3})],
    );
    let state = responses
        .iter()
        .find(|v| v["type"] == "state")
        .expect("缺少 state 响应");
    assert_eq!(state["seat"], 2);
    assert_eq!(state["seat_limit"], 3);
    assert_eq!(state["seats"].as_array().unwrap().len(), 1);
    assert_eq!(state["seats"][0]["name"], "客厅主机");
}
