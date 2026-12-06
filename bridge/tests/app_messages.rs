//! 应用映射消息经 bridge TCP 通道的端到端路由测试（F3 剩余）。
//!
//! 纪律：app_* 消息走独立 AppRouter，不推进 KVM 的 seq 水位、不触发物理注入；
//! 非法 app_* 消息回 app_error 而非断开连接（G1 KVM 零回归）。

use kvm_bridge::serve_with_injector;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

fn start_server() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = serve_with_injector(listener, kvm_bridge::NoopInjector);
    });
    addr
}

fn send_and_read(addr: std::net::SocketAddr, line: &str) -> Vec<serde_json::Value> {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
    writeln!(stream, "{}", line).unwrap();
    stream.flush().unwrap();
    let mut reader = BufReader::new(stream);
    let mut out = Vec::new();
    // 非阻塞式读取：服务端回 1~2 行（app_ack/app_error + 通用 ack），
    // 读超时即停，避免 RED 阶段死等第二行。
    loop {
        let mut buf = String::new();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(buf.trim()) {
                    out.push(v);
                }
            }
            Err(_) => break, // timeout
        }
    }
    out
}

#[test]
fn app_list_routes_to_app_ack_without_kvm_side_effect() {
    let addr = start_server();
    let out = send_and_read(addr, r#"{"type":"app_list","seq":1}"#);
    assert!(
        out.iter().any(|v| v["type"] == "app_ack"),
        "app_list 应回 app_ack，实际: {:?}", out
    );
    assert!(
        out.iter().any(|v| v["type"] == "ack"),
        "bridge 通用 ack 仍应回，实际: {:?}", out
    );
}

#[test]
fn app_input_requires_focus_returns_app_error() {
    let addr = start_server();
    // 新连接（新 session）：直接发 input，未挂载 → app_error
    let out = send_and_read(addr, r#"{"type":"app_input","window_id":7,"nx":0.5,"ny":0.5,"buttons":1,"keys":[],"seq":1}"#);
    assert!(
        out.iter().any(|v| v["type"] == "app_error"),
        "未挂载时 app_input 应回 app_error，实际: {:?}", out
    );
}

#[test]
fn app_message_does_not_advance_kvm_seq_watermark() {
    // 场景：先发 app_list(seq=100)，再发 switch(seq=50)。
    // 如果 app 消息推进了 KVM 水位，switch(50) 会被当成重复而丢弃。
    let addr = start_server();

    // 复用同一 server：用两个连接（D9 hook 每消息一条连接，跨连接共享 BridgeState）
    let out1 = send_and_read(addr, r#"{"type":"app_list","seq":100}"#);
    assert!(out1.iter().any(|v| v["type"] == "app_ack"));
    let out2 = send_and_read(addr, r#"{"type":"switch","seq":50}"#);
    assert!(
        out2.iter().any(|v| v["type"] == "state"),
        "app 消息不得推进 KVM seq 水位，switch(50) 应正常产生 state，实际: {:?}", out2
    );
}

#[test]
fn malformed_app_message_does_not_break_connection() {
    let addr = start_server();
    let out = send_and_read(addr, r#"{"type":"app_attach"}"#);
    assert!(
        out.iter().any(|v| v["type"] == "app_error"),
        "非法 app 消息应回 error 而非断连，实际: {:?}", out
    );
}
