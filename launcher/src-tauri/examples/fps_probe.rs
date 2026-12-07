//! 端到端帧率探针：连本机 bridge，挂一个窗口，数 N 秒内真正收到多少帧。
//!
//! 为什么要有它：帧率是「采集 → 编码 → 上行 → bridge 准入 → 下行 → 渲染」整条链路的
//! 结果，只在采集端跑编码基准会漏掉传输与 IPC。用户报「帧率没优化」时，
//! 需要一条不依赖人手点击的实测口径。
//!
//! 用法（bridge 必须先起来）：
//!   cargo run -p kvm-launcher --example fps_probe -- [秒数] [窗口ID]
//! 默认：5 秒、自动挑第一个标题含 WorkBuddy 的窗口，找不到就取第一个。

use kvm_appstream::{FrameView, RenderConfig, WindowId};
use kvm_launcher::app_transport::{
    accent_message, attach_message, bridge_addr, detach_message, render_addr, request_windows,
    send_and_confirm,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let want: Option<u64> = std::env::args().nth(2).and_then(|s| s.parse().ok());

    let bridge = match bridge_addr("127.0.0.1") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("地址解析失败：{e}");
            std::process::exit(2);
        }
    };
    // seq 必须递增：bridge 对重放/过期的 seq 直接拒绝（duplicate_or_stale_seq），
    // 所以每次运行用毫秒时间戳当基准，而不是写死 1。
    let base = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1);
    let windows = match request_windows(&bridge, base) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("列窗口失败（bridge 没起来？）：{e}");
            std::process::exit(2);
        }
    };
    if windows.is_empty() {
        eprintln!("没有可映射的窗口");
        std::process::exit(2);
    }
    for w in &windows {
        println!("id={} pid={} title={:?}", w.id.0, w.pid, w.title);
    }
    let target = want.unwrap_or_else(|| {
        windows
            .iter()
            .find(|w| w.title.contains("WorkBuddy"))
            .or_else(|| windows.first())
            .map(|w| w.id.0)
            .unwrap()
    });
    println!("挂载 window_id={target}");
    if let Err(e) = send_and_confirm(&bridge, attach_message(WindowId(target), base + 1)) {
        eprintln!("挂载失败：{e}");
        std::process::exit(2);
    }
    // 可选参数 3：#rrggbb，验证「改色 → 画面框变色」整条链路。
    if let Some(hex) = std::env::args().nth(3) {
        if let Err(e) = send_and_confirm(&bridge, accent_message(&hex, base + 10)) {
            eprintln!("设置框色失败：{e}");
            std::process::exit(2);
        }
        println!("已设置画面框色：{hex}");
    }

    let (host, port) = match render_addr("127.0.0.1") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("渲染地址解析失败：{e}");
            std::process::exit(2);
        }
    };
    let view = Arc::new(FrameView::new(RenderConfig {
        host,
        port,
        max_width: 1280,
        jpeg_quality: 70,
    }));
    if let Err(e) = view.connect() {
        eprintln!("连接渲染下行失败：{e}");
        std::process::exit(2);
    }

    let started = Instant::now();
    let mut seq = 0u64;
    let mut frames = 0u64;
    let mut bytes = 0usize;
    // 可选参数 4：把最后一帧 JPEG 存盘，用来核验画面里的框颜色。
    let dump_path = std::env::args().nth(4);
    let mut last_jpeg: Option<Vec<u8>> = None;
    while started.elapsed() < Duration::from_secs(secs) {
        if let Some(f) = view.next(seq, Duration::from_millis(500)) {
            seq = f.seq;
            frames += 1;
            bytes += f.jpeg.len();
            if dump_path.is_some() {
                last_jpeg = Some(f.jpeg.clone());
            }
        }
    }
    if let (Some(path), Some(jpeg)) = (dump_path, last_jpeg) {
        match std::fs::write(&path, &jpeg) {
            Ok(()) => println!("已保存末帧：{path}（{} 字节）", jpeg.len()),
            Err(e) => eprintln!("保存末帧失败：{e}"),
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "收到 {frames} 帧 / {elapsed:.1}s → {:.1} fps，平均单帧 {} KB",
        frames as f64 / elapsed,
        bytes as f64 / frames.max(1) as f64 / 1024.0
    );

    // 收尾：取消挂载，别把窗口留在采集态
    let _ = send_and_confirm(&bridge, detach_message(WindowId(target), base + 2));
}
