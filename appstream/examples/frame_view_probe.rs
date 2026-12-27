//! F7 验收工具：连 bridge 的渲染下行端口，收若干帧，把最新一帧存成 JPEG。
//!
//! 用途：真机验证「采集 → bridge 准入 → 下行 → 渲染端降采样+JPEG」整条链路
//! 输出的确实是画面（存盘后用图片查看器/人工核验），而不是一堆自洽但空洞的数字。
//!
//! 用法：
//!   cargo run -p kvm-appstream --example frame_view_probe -- [host:port] [帧数] [输出.jpg]
//! 默认：127.0.0.1:38119、5 帧、out/f7-preview.jpg

use kvm_appstream::{FrameView, RenderConfig};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let addr = args
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:38119".to_string());
    let want: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
    let out_path = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| "out/f7-preview.jpg".to_string());

    let (host, port) = addr
        .rsplit_once(':')
        .and_then(|(h, p)| p.parse::<u16>().ok().map(|p| (h.to_string(), p)))
        .expect("地址需形如 host:port");

    let cfg = RenderConfig {
        host,
        port,
        max_width: 1280,
        jpeg_quality: 70,
        auth_token: std::env::var("LONGREL_AUTH_TOKEN").unwrap_or_default(),
    };
    let view = Arc::new(FrameView::new(cfg));
    if let Err(e) = view.connect() {
        eprintln!("probe: 启动失败：{}", e);
        std::process::exit(2);
    }
    println!("probe: 连接 {}，等待 {} 帧……", addr, want);

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut got = 0u64;
    let mut last_seq = 0u64;
    let mut saved: Option<(u64, u32, u32, usize)> = None;
    let mut first_ts: Option<Instant> = None;

    while got < want && Instant::now() < deadline {
        match view.next(last_seq, Duration::from_secs(2)) {
            Some(frame) => {
                got += 1;
                last_seq = frame.seq;
                if first_ts.is_none() {
                    first_ts = Some(Instant::now());
                }
                println!(
                    "probe: 第 {} 帧 seq={} {}×{} JPEG {} KB",
                    got,
                    frame.seq,
                    frame.width,
                    frame.height,
                    frame.jpeg.len() / 1024
                );
                if let Some(dir) = std::path::Path::new(&out_path).parent() {
                    if !dir.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                }
                if let Err(e) = std::fs::write(&out_path, &frame.jpeg) {
                    eprintln!("probe: 写 {} 失败：{}", out_path, e);
                } else {
                    saved = Some((frame.seq, frame.width, frame.height, frame.jpeg.len()));
                }
            }
            None => {
                if view.stats().received == 0 {
                    eprintln!(
                        "probe: 还没有帧（connected={} 连接失败 {} 次）",
                        view.stats().connected,
                        view.stats().connect_failures
                    );
                }
            }
        }
    }

    let stats = view.stats();
    view.request_stop();
    println!(
        "probe: 收帧 {} / 收到 {} / 编码 {} / 拒绝 {} / 覆盖旧帧 {} / 连接失败 {}",
        got,
        stats.received,
        stats.encoded,
        stats.rejected,
        stats.dropped_stale,
        stats.connect_failures
    );
    if let (Some((seq, w, h, bytes)), Some(t0)) = (saved, first_ts) {
        let secs = t0.elapsed().as_secs_f64().max(0.001);
        println!(
            "probe: 已保存 {}（seq={} {}×{} {} KB，约 {:.2} fps）",
            out_path,
            seq,
            w,
            h,
            bytes / 1024,
            got as f64 / secs
        );
    } else {
        eprintln!("probe: 30 秒内没有可用帧，未产生输出文件（不写空图冒充成功）");
        std::process::exit(1);
    }
}
