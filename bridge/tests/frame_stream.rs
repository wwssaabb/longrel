//! F6 端到端：控制通道 attach → 帧通道推帧 → 准入计数 → detach 后丢弃。
//!
//! 这是「帧通道接到 bridge attach 流程」的验收：不是单测冒充，真正走两条 TCP。
//! 帧源（WGC 编码）仍未接入，所以这里手工构造帧；帧汇也未接入，因此用
//! `app_stats` 的 accepted/dropped 计数证明准入判定确实生效。

use kvm_appstream::transport::PayloadCodec;
use kvm_appstream::{send_frame, FrameEndpoint, FrameHeader, WindowId};
use kvm_bridge::{serve_configured, NoopInjector, ServeOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn start_bridge() -> (std::net::SocketAddr, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = serve_configured(
            listener,
            None,
            NoopInjector,
            None,
            ServeOptions {
                // 端口 0：由系统分配，避免并行测试抢固定端口。
                frame_endpoint: Some(FrameEndpoint {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port: 0,
                }),
                frame_port_tx: Some(tx),
                // F7 下行在 F6 用例里不需要：本文件只验证上行准入。
                render_endpoint: None,
                render_port_tx: None,
                ..ServeOptions::default()
            },
        );
    });
    let frame_port = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("帧通道应在启动时回传实际端口");
    (addr, frame_port)
}

fn send_and_read(addr: std::net::SocketAddr, line: &str) -> Vec<serde_json::Value> {
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .unwrap();
    let mut out = Vec::new();
    {
        let mut writer = &stream;
        writeln!(writer, "{}", line).unwrap();
        writer.flush().unwrap();
    }
    let mut reader = BufReader::new(stream);
    loop {
        let mut buf = String::new();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(buf.trim()) {
                    out.push(v);
                }
            }
            Err(_) => break, // read timeout
        }
    }
    out
}

fn stats(addr: std::net::SocketAddr) -> serde_json::Value {
    send_and_read(addr, r#"{"type":"app_stats","seq":1}"#)
        .into_iter()
        .find(|v| v["type"] == "app_stats")
        .expect("应回 app_stats")
}

fn wait_for_counts(addr: std::net::SocketAddr, accepted: u64, dropped: u64) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let s = stats(addr);
        let frame = &s["frame"];
        if frame["accepted"].as_u64() == Some(accepted)
            && frame["dropped"].as_u64() == Some(dropped)
        {
            return s;
        }
        assert!(Instant::now() < deadline, "等待帧计数超时，最后状态: {}", s);
        thread::sleep(Duration::from_millis(30));
    }
}

fn push_frame(port: u16, window: u64, seq: u64) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let payload = seq.to_be_bytes();
    let header = FrameHeader {
        window_id: WindowId(window),
        seq,
        cw: 1920,
        ch: 1080,
        dpi: 96,
        payload_len: payload.len() as u32,
        codec: PayloadCodec::Bgra8,
    };
    send_frame(&mut stream, &header, &payload).unwrap();
    // 关闭连接触发服务端 EOF，确保帧已被读取而非留在缓冲。
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

// 这两条测试用假 HWND（42）验证“attach 后帧才被接受”的线上行为。
// 编译了 local-capture 时，attach 会真的去采这个窗口，必然失败并 fail-closed 回
// app_error（这是 F17 的正确行为，见 tests/local_capture 与 lib 单测），
// 所以它们只在“无真实采集”的部署构建（默认构建）下有意义。
#[cfg(not(feature = "local-capture"))]
#[test]
fn attach_over_control_channel_gates_frames_on_frame_channel() {
    let (addr, frame_port) = start_bridge();

    // 0) 启动即可观测：帧通道 ready 且端口与实际绑定一致。
    let s0 = stats(addr);
    assert_eq!(s0["frame"]["status"], "ready");
    assert_eq!(s0["frame"]["port"].as_u64(), Some(frame_port as u64));
    assert_eq!(s0["frame"]["mounted"], serde_json::Value::Null);

    // 1) 未挂载时推帧：一律丢弃（不渲染来源不明的画面）。
    push_frame(frame_port, 42, 1);
    let s = wait_for_counts(addr, 0, 1);
    assert_eq!(s["frame"]["mounted"], serde_json::Value::Null);

    // 2) 控制通道 attach 后，目标窗口的帧被接受。
    let out = send_and_read(addr, r#"{"type":"app_attach","window_id":42,"seq":1}"#);
    assert!(
        out.iter().any(|v| v["type"] == "app_ack" && v["seq"] == 1),
        "帧通道可用时 attach 应回 app_ack，实际: {:?}",
        out
    );
    assert_eq!(stats(addr)["frame"]["mounted"].as_u64(), Some(42));

    push_frame(frame_port, 42, 2);
    push_frame(frame_port, 42, 3);
    // 3) 非挂载窗口的帧被丢弃。
    push_frame(frame_port, 7, 4);
    let s = wait_for_counts(addr, 2, 2);
    assert_eq!(s["frame"]["mounted"].as_u64(), Some(42));

    // 4) detach 后同一窗口的帧不再被接受。
    let out = send_and_read(addr, r#"{"type":"app_detach","window_id":42,"seq":2}"#);
    assert!(
        out.iter().any(|v| v["type"] == "app_ack" && v["seq"] == 2),
        "detach 应回 app_ack，实际: {:?}",
        out
    );
    assert_eq!(stats(addr)["frame"]["mounted"], serde_json::Value::Null);

    push_frame(frame_port, 42, 5);
    let s = wait_for_counts(addr, 2, 3);
    assert_eq!(s["frame"]["mounted"], serde_json::Value::Null);
}

#[test]
fn attach_without_frame_channel_fails_closed() {
    // 旧入口（不启帧通道）：不能挂上却回 ack，必须明确拒绝。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = serve_configured(listener, None, NoopInjector, None, ServeOptions::default());
    });

    let out = send_and_read(addr, r#"{"type":"app_attach","window_id":42,"seq":1}"#);
    assert!(
        out.iter()
            .any(|v| v["type"] == "app_error" && v["reason"] == "frame_channel_disabled"),
        "未启帧通道时 attach 应 fail-closed，实际: {:?}",
        out
    );
    let s = stats(addr);
    assert_eq!(s["frame"]["status"], "disabled");
    assert_eq!(
        s["frame"]["mounted"],
        serde_json::Value::Null,
        "拒绝后不得留下挂载状态"
    );
}

#[cfg(not(feature = "local-capture"))]
#[test]
fn app_stats_does_not_advance_protocol_seq_watermark() {
    let (addr, frame_port) = start_bridge();
    // app_stats 是只读诊断：不推进 seq，因此后续 seq=1 的 attach 仍然有效。
    let _ = stats(addr);
    let _ = stats(addr);
    let out = send_and_read(addr, r#"{"type":"app_attach","window_id":42,"seq":1}"#);
    assert!(
        out.iter().any(|v| v["type"] == "app_ack"),
        "app_stats 不得吞掉协议 seq，实际: {:?}",
        out
    );
    push_frame(frame_port, 42, 1);
    wait_for_counts(addr, 1, 0);
}
