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
    stream
        .set_read_timeout(Some(Duration::from_millis(1500)))
        .unwrap();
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

fn start_server_with_provider() -> std::net::SocketAddr {
    use kvm_appstream::{Rect, WindowId, WindowInfo};
    use kvm_bridge::app_router::FnWindowListProvider;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let provider = FnWindowListProvider(|| {
        vec![WindowInfo {
            id: WindowId(42),
            title: "记事本".into(),
            pid: 7,
            rect: Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            dpi: 96,
        }]
    });
    thread::spawn(move || {
        let _ = kvm_bridge::serve_with_app_provider(
            listener,
            kvm_bridge::NoopInjector,
            std::sync::Arc::new(provider),
        );
    });
    addr
}

#[test]
fn app_list_with_provider_returns_real_windows_over_tcp() {
    let addr = start_server_with_provider();
    let out = send_and_read(addr, r#"{"type":"app_list","seq":9}"#);
    assert!(
        out.iter()
            .any(|v| v["type"] == "app_windows" && v["windows"][0]["id"] == 42),
        "带 provider 时 app_list 应回真实窗口清单，实际: {:?}",
        out
    );
}

#[test]
fn app_list_without_provider_fails_closed_without_kvm_side_effect() {
    let addr = start_server();
    let out = send_and_read(addr, r#"{"type":"app_list","seq":1}"#);
    // A 机未接采集端：明确报 no_window_provider，不返回空清单冒充"没有窗口"。
    assert!(
        out.iter()
            .any(|v| v["type"] == "app_error" && v["reason"] == "no_window_provider"),
        "未接 provider 时 app_list 应 fail-closed，实际: {:?}",
        out
    );
    assert!(
        out.iter().any(|v| v["type"] == "ack"),
        "bridge 通用 ack 仍应回，实际: {:?}",
        out
    );
}

#[test]
fn app_input_requires_focus_returns_app_error() {
    let addr = start_server();
    // 新连接（新 session）：直接发 input，未挂载 → app_error
    let out = send_and_read(
        addr,
        r#"{"type":"app_input","window_id":7,"nx":0.5,"ny":0.5,"buttons":1,"keys":[],"seq":1}"#,
    );
    assert!(
        out.iter().any(|v| v["type"] == "app_error"),
        "未挂载时 app_input 应回 app_error，实际: {:?}",
        out
    );
}

#[test]
fn app_message_does_not_advance_kvm_seq_watermark() {
    // 场景：先发 app_list(seq=100)，再发 switch(seq=50)。
    // 如果 app 消息推进了 KVM 水位，switch(50) 会被当成重复而丢弃。
    let addr = start_server();

    // 复用同一 server：用两个连接（D9 hook 每消息一条连接，跨连接共享 BridgeState）
    let out1 = send_and_read(addr, r#"{"type":"app_list","seq":100}"#);
    // 无 provider 时回 app_error，但协议 seq 水位仍被消费（app_list 本身合法）。
    assert!(out1
        .iter()
        .any(|v| v["type"] == "app_error" || v["type"] == "app_ack"));
    let out2 = send_and_read(addr, r#"{"type":"switch","seq":50}"#);
    assert!(
        out2.iter().any(|v| v["type"] == "state"),
        "app 消息不得推进 KVM seq 水位，switch(50) 应正常产生 state，实际: {:?}",
        out2
    );
}

#[test]
fn seats_and_app_provider_compose_without_kvm_regression() {
    // 生产路径组合：座位表 + 窗口 provider 必须同时生效。
    // app_list 返回真实清单；switch_to 仍受座位表约束（G7 零回归）。
    use kvm_appstream::{Rect, WindowId, WindowInfo};
    use kvm_bridge::app_router::FnWindowListProvider;
    use kvm_bridge::seats::{SeatBootstrap, SeatRow};
    use kvm_bridge::serve_with_seats_and_app_provider;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let bootstrap = SeatBootstrap {
        seat_limit: 2,
        seats: vec![SeatRow {
            seat: 1,
            device_id: "dev-b".into(),
            name: "B".into(),
            connected: true,
        }],
    };
    let provider = FnWindowListProvider(|| {
        vec![WindowInfo {
            id: WindowId(77),
            title: "真实窗口".into(),
            pid: 9,
            rect: Rect {
                x: 0,
                y: 0,
                w: 640,
                h: 480,
            },
            dpi: 96,
        }]
    });
    thread::spawn(move || {
        let _ = serve_with_seats_and_app_provider(
            listener,
            &bootstrap,
            kvm_bridge::NoopInjector,
            std::sync::Arc::new(provider),
        );
    });

    let out = send_and_read(addr, r#"{"type":"app_list","seq":11}"#);
    assert!(
        out.iter()
            .any(|v| v["type"] == "app_windows" && v["windows"][0]["id"] == 77),
        "座位表 + provider 组合下 app_list 应回真实清单，实际: {:?}",
        out
    );

    // KVM 零回归：switch_to 到已绑定座位应产生 state（座位表生效）。
    let out2 = send_and_read(addr, r#"{"type":"switch_to","seat":1,"seq":12}"#);
    assert!(
        out2.iter().any(|v| v["type"] == "state"),
        "组合入口下 switch_to 应正常产生 state，实际: {:?}",
        out2
    );
}

#[test]
fn malformed_app_message_does_not_break_connection() {
    let addr = start_server();
    let out = send_and_read(addr, r#"{"type":"app_attach"}"#);
    assert!(
        out.iter().any(|v| v["type"] == "app_error"),
        "非法 app 消息应回 error 而非断连，实际: {:?}",
        out
    );
}
