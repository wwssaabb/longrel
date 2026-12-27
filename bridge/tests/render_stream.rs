//! F7 端到端：控制通道 attach → 上行帧通道推帧 → bridge 准入 → 下行渲染通道收帧。
//!
//! 这是「B 端能看到画面」的链路验收（不含像素解码，那在 `frame_view` 里单测）：
//! 真正走三条 TCP（38117 控制 / 38118 上行 / 38119 下行），不靠单测冒充。
//! 关键断言是**非挂载窗口的帧不会出现在下行通道** —— 渲染端不该看到来源不明的画面。
//!
//! 编译了 `local-capture` 时本文件整体不参与：这些用例靠假 HWND 挂载，而真实采集
//! 编译进来后 attach 会去采那个假窗口，必然 fail-closed 回 app_error（F17 的正确行为）。
//! 也就是说这是**已知覆盖缺口**：特性构建下缺少可注入的假采集源，线上行为仍由
//! 默认部署构建的这三条用例守住。

#![cfg(not(feature = "local-capture"))]

use kvm_appstream::{
    send_frame, FrameEndpoint, FrameHeader, FrameRead, FrameReader, PayloadCodec, WindowId,
};
use kvm_bridge::{serve_configured, NoopInjector, ServeOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

struct Bridge {
    ctl: SocketAddr,
    frame_port: u16,
    render_port: u16,
}

fn start_bridge() -> Bridge {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ctl = listener.local_addr().unwrap();
    let (frame_tx, frame_rx) = mpsc::channel();
    let (render_tx, render_rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = serve_configured(
            listener,
            None,
            NoopInjector,
            None,
            ServeOptions {
                // 端口 0：系统分配，避免并行测试抢固定端口。
                frame_endpoint: Some(FrameEndpoint {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port: 0,
                }),
                frame_port_tx: Some(frame_tx),
                render_endpoint: Some(FrameEndpoint {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port: 0,
                }),
                render_port_tx: Some(render_tx),
                ..ServeOptions::default()
            },
        );
    });
    let frame_port = frame_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("上行端口应回传");
    let render_port = render_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("下行端口应回传");
    Bridge {
        ctl,
        frame_port,
        render_port,
    }
}

fn stats(ctl: SocketAddr) -> serde_json::Value {
    let stream = TcpStream::connect(ctl).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .unwrap();
    {
        let mut w = &stream;
        writeln!(w, r#"{{"type":"app_stats","seq":1}}"#).unwrap();
        w.flush().unwrap();
    }
    let mut reader = BufReader::new(stream);
    loop {
        let mut buf = String::new();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(buf.trim()) {
                    if v["type"] == "app_stats" {
                        return v;
                    }
                }
            }
            Err(_) => break,
        }
    }
    panic!("应回 app_stats");
}

fn attach(ctl: SocketAddr, window: u64, seq: u64) -> Vec<serde_json::Value> {
    let stream = TcpStream::connect(ctl).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .unwrap();
    {
        let mut w = &stream;
        writeln!(
            w,
            r#"{{"type":"app_attach","window_id":{},"seq":{}}}"#,
            window, seq
        )
        .unwrap();
        w.flush().unwrap();
    }
    let mut out = Vec::new();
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
            Err(_) => break,
        }
    }
    out
}

fn push_frame(port: u16, window: u64, seq: u64) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let payload = seq.to_be_bytes();
    let header = FrameHeader {
        window_id: WindowId(window),
        seq,
        cw: 4,
        ch: 1,
        dpi: 96,
        payload_len: payload.len() as u32,
        codec: PayloadCodec::Bgra8,
    };
    send_frame(&mut stream, &header, &payload).unwrap();
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn wait_subscribers(ctl: SocketAddr, n: u64) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let s = stats(ctl);
        if s["render"]["subscribers"].as_u64() == Some(n) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "等待渲染端订阅超时，最后状态: {}",
            s
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn attached_window_frames_reach_render_client_but_other_windows_do_not() {
    let b = start_bridge();

    // 0) 下行通道启动即可观测。
    let s0 = stats(b.ctl);
    assert_eq!(s0["render"]["status"], "ready");
    assert_eq!(s0["render"]["port"].as_u64(), Some(b.render_port as u64));
    assert_eq!(s0["render"]["subscribers"].as_u64(), Some(0));

    // 1) 渲染端连上并登记为订阅者。
    let render_stream = TcpStream::connect(("127.0.0.1", b.render_port)).unwrap();
    render_stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    wait_subscribers(b.ctl, 1);

    // 2) 挂载目标窗口。
    let out = attach(b.ctl, 42, 1);
    assert!(
        out.iter().any(|v| v["type"] == "app_ack"),
        "帧通道可用时 attach 应成功，实际: {:?}",
        out
    );

    // 3) 挂载窗口的帧必须原样到达渲染端。
    push_frame(b.frame_port, 42, 1);
    let mut reader = FrameReader::new(render_stream.try_clone().unwrap());
    match reader.read_frame().unwrap() {
        FrameRead::Frame(h, payload) => {
            assert_eq!(h.window_id, WindowId(42));
            assert_eq!(h.seq, 1);
            assert_eq!(payload, 1u64.to_be_bytes().to_vec());
        }
        FrameRead::Eof => panic!("渲染端不应 EOF"),
    }

    // 4) 非挂载窗口的帧被 bridge 丢掉，渲染端读不到任何东西。
    push_frame(b.frame_port, 7, 2);
    let s = {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let s = stats(b.ctl);
            if s["frame"]["dropped"].as_u64() == Some(1) {
                break s;
            }
            assert!(Instant::now() < deadline, "等待丢弃计数超时: {}", s);
            thread::sleep(Duration::from_millis(20));
        }
    };
    assert_eq!(s["frame"]["mounted"].as_u64(), Some(42));
    assert_eq!(
        s["render"]["published"].as_u64(),
        Some(1),
        "只有准入帧才进下行广播"
    );
    assert_eq!(s["render"]["delivered"].as_u64(), Some(1));

    // 读超时即证明下行没有多推（写端没发，读端拿不到帧）。
    match reader.read_frame() {
        Err(_) | Ok(FrameRead::Eof) => {}
        Ok(FrameRead::Frame(h, _)) => {
            panic!("非挂载窗口的帧不得出现在下行通道，收到 seq={}", h.seq)
        }
    }
}

#[test]
fn render_channel_disabled_does_not_block_mounting() {
    // 下行关闭只影响"B 端能不能看"，不影响 A 机挂载与采集。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ctl = listener.local_addr().unwrap();
    let (frame_tx, frame_rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = serve_configured(
            listener,
            None,
            NoopInjector,
            None,
            ServeOptions {
                frame_endpoint: Some(FrameEndpoint {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port: 0,
                }),
                frame_port_tx: Some(frame_tx),
                render_endpoint: None,
                render_port_tx: None,
                ..ServeOptions::default()
            },
        );
    });
    let _frame_port = frame_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    let out = attach(ctl, 42, 1);
    assert!(
        out.iter().any(|v| v["type"] == "app_ack"),
        "下行关闭不得导致挂载被拒，实际: {:?}",
        out
    );
    let s = stats(ctl);
    assert_eq!(s["render"]["status"], "disabled");
    assert_eq!(s["render"]["port"], serde_json::Value::Null);
    assert_eq!(s["render"]["subscribers"].as_u64(), Some(0));
}

#[test]
fn frames_without_any_render_client_are_counted_not_errored() {
    // 没有渲染端时采集端照常推：published 记数、delivered 为 0。
    let b = start_bridge();
    attach(b.ctl, 42, 1);
    for seq in 1..=3u64 {
        push_frame(b.frame_port, 42, seq);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let s = stats(b.ctl);
        if s["render"]["published"].as_u64() == Some(3) {
            assert_eq!(s["render"]["delivered"].as_u64(), Some(0));
            assert_eq!(s["render"]["subscribers"].as_u64(), Some(0));
            return;
        }
        assert!(Instant::now() < deadline, "等待 published 计数超时: {}", s);
        thread::sleep(Duration::from_millis(20));
    }
}
