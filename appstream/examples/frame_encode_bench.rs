//! 渲染端编码耗时基准：把一帧真实 BGRA 反复走「降采样 + JPEG 编码」，报均值。
//!
//! 用途：判断画面帧率低是编码拖的、还是传输/前端拖的。只用落盘的转储帧，
//! 不连端口、不碰产品进程。
//!
//! 用法：`frame_encode_bench <dump.bgra> [轮数]`

use kvm_appstream::frame_view::{downscale_bgra, encode_jpeg};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = match args.get(1) {
        Some(p) => p.clone(),
        None => {
            eprintln!("用法：frame_encode_bench <dump.bgra> [轮数]");
            std::process::exit(2);
        }
    };
    let rounds: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(30);

    let dims = std::fs::read_to_string(format!("{}.txt", path))
        .unwrap_or_default()
        .trim()
        .to_string();
    let (w, h) = match dims.split_once('x') {
        Some((a, b)) => match (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
            (Ok(a), Ok(b)) => (a, b),
            _ => {
                eprintln!("宽高文件解析失败：{:?}", dims);
                std::process::exit(1);
            }
        },
        None => {
            eprintln!("宽高文件格式应为 WxH，实际 {:?}", dims);
            std::process::exit(1);
        }
    };
    let src = match std::fs::read(&path) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("读取 {} 失败：{}", path, e);
            std::process::exit(1);
        }
    };
    if src.len() != w as usize * h as usize * 4 {
        eprintln!(
            "像素长度不自洽：{}×{} 应为 {} 字节，实际 {}",
            w,
            h,
            w as usize * h as usize * 4,
            src.len()
        );
        std::process::exit(1);
    }

    const MAX_WIDTH: u32 = 1280;
    const QUALITY: u8 = 70;

    // 预热：首轮包含内存分配与 encoder 初始化，不计入统计。
    let scaled = downscale_bgra(&src, w, h, MAX_WIDTH).expect("降采样失败");
    let _ = encode_jpeg(&scaled.rgb, scaled.width, scaled.height, QUALITY).expect("编码失败");

    let mut downs = Vec::with_capacity(rounds);
    let mut encs = Vec::with_capacity(rounds);
    let mut bytes = 0usize;
    for _ in 0..rounds {
        let t0 = Instant::now();
        let s = downscale_bgra(&src, w, h, MAX_WIDTH).expect("降采样失败");
        let t1 = Instant::now();
        let jpg = encode_jpeg(&s.rgb, s.width, s.height, QUALITY).expect("编码失败");
        let t2 = Instant::now();
        downs.push(t1.duration_since(t0).as_secs_f64() * 1000.0);
        encs.push(t2.duration_since(t1).as_secs_f64() * 1000.0);
        bytes = jpg.len();
    }

    let stat = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let sum: f64 = v.iter().sum();
        let n = v.len();
        (sum / n as f64, v[0], v[n / 2], v[n - 1])
    };
    let (d_avg, d_min, d_p50, d_max) = stat(&mut downs);
    let (e_avg, e_min, e_p50, e_max) = stat(&mut encs);
    let total = d_avg + e_avg;

    println!(
        "源 {}×{}（{:.1} MB）→ 输出 {}×{} JPEG {} 字节",
        w,
        h,
        src.len() as f64 / 1048576.0,
        scaled.width,
        scaled.height,
        bytes
    );
    println!(
        "降采样 平均 {:.2} ms（最小 {:.2} / 中位 {:.2} / 最大 {:.2}）",
        d_avg, d_min, d_p50, d_max
    );
    println!(
        "JPEG  平均 {:.2} ms（最小 {:.2} / 中位 {:.2} / 最大 {:.2}）",
        e_avg, e_min, e_p50, e_max
    );
    println!(
        "合计  平均 {:.2} ms → 单线程理论上限 {:.1} fps",
        total,
        1000.0 / total
    );
}
