use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

fn read_until_ack(stream: TcpStream, ack_seq: u64) -> Vec<serde_json::Value> {
    let mut reader = BufReader::new(stream);
    let mut lines = Vec::new();
    for _ in 0..16 {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                    let is_ack = value.get("type").and_then(|v| v.as_str()) == Some("ack")
                        && value.get("seq").and_then(|v| v.as_u64()) == Some(ack_seq);
                    lines.push(value);
                    if is_ack {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    lines
}

#[test]
fn switch_returns_ack_and_state() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = kvm_bridge::serve(listener);
    });

    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream.set_nodelay(true).unwrap();

    writeln!(stream, r#"{{"type":"hello","role":"controller","seq":0}}"#).unwrap();
    writeln!(stream, r#"{{"type":"switch","to":"remote","seq":1}}"#).unwrap();
    stream.flush().unwrap();

    let lines = read_until_ack(stream, 1);
    assert!(
        lines
            .iter()
            .any(|v| v.get("type").and_then(|t| t.as_str()) == Some("ack")
                && v.get("seq").and_then(|s| s.as_u64()) == Some(1)),
        "缺少 ack: {:?}",
        lines
    );
    assert!(
        lines
            .iter()
            .any(|v| v.get("type").and_then(|t| t.as_str()) == Some("state")
                && v.get("owner").and_then(|o| o.as_str()) == Some("remote")),
        "缺少 state(remote): {:?}",
        lines
    );
}

#[test]
fn half_open_control_connection_does_not_block_next_client() {
    // P0-6 另一半：控制口 accept 循环不能卡在"连上不发数据"的连接上。
    // 旧实现串行 handle_client + 无限 read_line，第二条连接的 switch 永远收不到；
    // 新实现每连接独立线程 + 读超时，第二条连接必须正常拿到 ack/state。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = kvm_bridge::serve(listener);
    });

    // 半开连接：连上后既不发数据，也不关闭。
    let _idle = TcpStream::connect(addr).unwrap();

    let mut live = TcpStream::connect(addr).unwrap();
    live.set_read_timeout(Some(Duration::from_millis(1200)))
        .unwrap();
    writeln!(live, r#"{{"type":"switch","to":"remote","seq":1}}"#).unwrap();
    live.flush().unwrap();
    let lines = read_until_ack(live, 1);
    assert!(
        lines
            .iter()
            .any(|v| v.get("type").and_then(|t| t.as_str()) == Some("ack")
                && v.get("seq").and_then(|s| s.as_u64()) == Some(1)),
        "半开连接不得阻塞控制口后续客户端，实际: {:?}",
        lines
    );
}

#[test]
fn duplicate_seq_is_acked_without_state_change() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = kvm_bridge::serve(listener);
    });

    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream.set_nodelay(true).unwrap();

    writeln!(stream, r#"{{"type":"switch","to":"remote","seq":7}}"#).unwrap();
    stream.flush().unwrap();
    let first = read_until_ack(stream.try_clone().unwrap(), 7);
    assert!(
        first
            .iter()
            .any(|v| v.get("type").and_then(|t| t.as_str()) == Some("state")
                && v.get("owner").and_then(|o| o.as_str()) == Some("remote")),
        "首次 switch 应切到 remote: {:?}",
        first
    );

    // 用同一连接重发 seq=7（模拟 ack 丢失后的 200ms 重发）
    writeln!(stream, r#"{{"type":"switch","to":"remote","seq":7}}"#).unwrap();
    stream.flush().unwrap();
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply).unwrap();
    let value: serde_json::Value = serde_json::from_str(reply.trim()).unwrap();
    assert_eq!(value.get("type").and_then(|v| v.as_str()), Some("ack"));
    assert_eq!(value.get("seq").and_then(|v| v.as_u64()), Some(7));

    // 重复包不应再收到 state（owner 不应被切回 local）
    stream_check_no_state(&mut reader);
}

fn stream_check_no_state(reader: &mut BufReader<TcpStream>) {
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => {} // 无后续消息，符合预期
        Ok(_) => panic!("重复 seq 不应产生额外消息，实际收到: {}", line.trim()),
    }
}

// D10 冒烟暴露：D9 hook 每条消息新建 TCP 连接。以下两个用例复现真实行为。

#[test]
fn duplicate_seq_across_connections_is_acked_without_state_change() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = kvm_bridge::serve(listener);
    });

    // 第一次连接：switch seq=5
    let mut first = TcpStream::connect(addr).unwrap();
    first
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    writeln!(first, r#"{{"type":"switch","to":"remote","seq":5}}"#).unwrap();
    first.flush().unwrap();
    let first_lines = read_until_ack(first, 5);
    assert!(
        first_lines
            .iter()
            .any(|v| v.get("type").and_then(|t| t.as_str()) == Some("state")),
        "首次 switch 应产生 state: {:?}",
        first_lines
    );

    // 第二次连接重发 seq=5（模拟 D9 hook 重发）
    let mut second = TcpStream::connect(addr).unwrap();
    second
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    writeln!(second, r#"{{"type":"switch","to":"remote","seq":5}}"#).unwrap();
    second.flush().unwrap();
    let duplicate_lines = read_until_ack(second, 5);
    assert!(
        !duplicate_lines
            .iter()
            .any(|v| v.get("type").and_then(|t| t.as_str()) == Some("state")),
        "跨连接重复 seq 不应再产生 state: {:?}",
        duplicate_lines
    );
}

#[test]
fn keyup_before_switch_releases_modifier_on_remote() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = kvm_bridge::serve(listener);
    });

    // D9 hook 顺序：keyup ctrl(seq=1) → switch remote(seq=2)，各占一条新连接
    let mut keyup_stream = TcpStream::connect(addr).unwrap();
    keyup_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    writeln!(keyup_stream, r#"{{"type":"keyup","key":"ctrl","seq":1}}"#).unwrap();
    keyup_stream.flush().unwrap();
    let _ = read_until_ack(keyup_stream, 1);

    let mut switch_stream = TcpStream::connect(addr).unwrap();
    switch_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    writeln!(
        switch_stream,
        r#"{{"type":"switch","to":"remote","seq":2}}"#
    )
    .unwrap();
    switch_stream.flush().unwrap();
    let lines = read_until_ack(switch_stream, 2);

    assert!(
        lines
            .iter()
            .any(|v| v.get("type").and_then(|t| t.as_str()) == Some("keyup")
                && v.get("key").and_then(|k| k.as_str()) == Some("ctrl")),
        "switch 应回送 keyup(ctrl) 以释放远端残留修饰键: {:?}",
        lines
    );
}
