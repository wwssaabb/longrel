//! F5 帧源验收工具：对指定窗口启动 WGC 采集，把帧推到本机帧通道（127.0.0.1:38118）。
//!
//! 用法（需 stable 工具链 + wgc-real feature）：
//!   cargo +stable run -p kvm-appstream --features wgc-real --example wgc_publish -- <hwnd> [秒数]
//!
//! 前置：本机已运行 `kvm-bridge`（帧通道监听 38118），且已对该 hwnd 发过 `app_attach`，
//! 否则 bridge 会把帧判为未挂载并计入 dropped。
//!
//! 退出码：0 = 正常收尾；2 = 参数错误；3 = 采集/发布启动失败。

use std::time::Duration;

use kvm_appstream::capture::CaptureConfig;
use kvm_appstream::frame_endpoint::FrameEndpoint;
use kvm_appstream::frame_publisher::EncodeConfig;
use kvm_appstream::wgc_publisher;

fn usage() -> ! {
    eprintln!(
        "用法: wgc_publish <hwnd十进制> [秒数]\n\
         例:   wgc_publish 132456 3"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let hwnd: u64 = match args[0].parse() {
        Ok(v) => v,
        Err(_) => {
            eprintln!("hwnd 需为十进制整数：{}", args[0]);
            std::process::exit(2);
        }
    };
    let seconds: u64 = match args.get(1) {
        Some(s) => s.parse().unwrap_or_else(|_| {
            eprintln!("秒数需为整数：{}", s);
            std::process::exit(2);
        }),
        None => 3,
    };

    // 宽高由 wgc_publisher 用 DWM 实测覆盖，这里只给帧率上限与缓冲秒数。
    let cfg = CaptureConfig {
        width: 1,
        height: 1,
        monitor_hz: 60,
        config_fps_cap: 30,
        buffer_seconds: 2,
    };

    let publisher = match wgc_publisher::start(
        hwnd,
        cfg,
        FrameEndpoint::loopback(),
        EncodeConfig::default(),
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("启动采集失败: {}", e);
            std::process::exit(3);
        }
    };
    let (w, h) = publisher.size();
    println!(
        "采集已启动: hwnd={} 尺寸={}x{} dpi={} → {}",
        publisher.window_id(),
        w,
        h,
        publisher.dpi(),
        FrameEndpoint::loopback()
    );

    std::thread::sleep(Duration::from_secs(seconds));

    let (queue_full, capture_errors) = publisher.capture_drops();
    println!(
        "采集端丢弃: 队列满={} 采集错误={}",
        queue_full, capture_errors
    );
    if let Some(err) = publisher.first_capture_error() {
        println!("首个采集错误: {}", err);
    }

    match publisher.stop() {
        Some(Ok(stats)) => {
            println!(
                "发布结果: sent={} bytes={} dropped_stale={} dropped_rate={} dropped_codec={}",
                stats.sent,
                stats.bytes,
                stats.dropped_stale,
                stats.dropped_rate,
                stats.dropped_codec
            );
        }
        Some(Err(e)) => {
            eprintln!("发布失败: {}", e);
            std::process::exit(3);
        }
        None => {
            eprintln!("发布线程未回报结果（可能提前阻塞）");
            std::process::exit(3);
        }
    }
}
