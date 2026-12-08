//! 离线采集诊断：不经 bridge、不占 38117/38118/38119，也不打扰正在运行的会话。
//!
//! 做两件事，用来把画面异常钉死在**采集端**还是**渲染端**：
//! 1. 让 `wgc_publisher` 采指定窗口，靠 `LONGREL_DUMP_BGRA` 落原始 BGRA（可多帧）；
//! 2. 把这一帧喂给 `downscale_bgra` + `encode_jpeg`（与线上同一条渲染管线），存成 JPEG。
//!
//! 两张图对照：原始首帧若已歪 ⇒ 采出来就坏了；只有 JPEG 歪 ⇒ 降采样/编码的锅。
//!
//! 用法（需要真实采集能力）：
//!   cargo +stable run -p kvm-appstream --features wgc-real --example wgc_dump_probe -- <HWND> [前缀] [目标端口] [帧数]
//!
//! - 不给目标端口：自建临时端口，纯离线，产物 `<前缀>.png.ppm` 与 `<前缀>-render.jpg`
//! - 给目标端口（如 38118）：把帧推给真实 bridge，走完整 hub/下行链路

#[cfg(all(windows, feature = "wgc-real"))]
fn main() {
    imp::run();
}

#[cfg(not(all(windows, feature = "wgc-real")))]
fn main() {
    eprintln!("此工具需要真实采集能力：--features wgc-real（且仅 Windows 可用）");
    std::process::exit(2);
}

#[cfg(all(windows, feature = "wgc-real"))]
mod imp {
    use std::io::Read;
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    use kvm_appstream::capture::CaptureConfig;
    use kvm_appstream::frame_publisher::EncodeConfig;
    use kvm_appstream::frame_view::{downscale_bgra, encode_jpeg};
    use kvm_appstream::{wgc_publisher, FrameEndpoint};

    pub fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let hwnd: u64 = match args.first().and_then(|s| s.parse().ok()) {
            Some(v) if v != 0 => v,
            _ => {
                eprintln!("用法：wgc_dump_probe.exe <HWND> [输出前缀] [目标端口] [帧数]");
                std::process::exit(2);
            }
        };
        let prefix = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "out/wgc-dump".to_string());
        // 0 视为「不指定」，方便 `hwnd prefix 0 12` 这种写法走离线分支。
        let target: Option<u16> = args
            .get(2)
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|p| *p != 0);
        let count: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1).max(1);
        let dump_path = format!("{}.bgra", prefix);

        // 给了目标端口就直接推真实 bridge，把「bridge → hub → 下行」这一段也覆盖进来；
        // 不给就自建临时端口，只做离线采集诊断（不碰任何产品端口）。
        let endpoint = match target {
            Some(p) => {
                println!("推流目标：127.0.0.1:{}（真实 bridge 上行口）", p);
                FrameEndpoint::loopback_port(p)
            }
            None => {
                // publisher 需要一个端点才愿意跑；给它临时回环端口，我们接住并丢弃编码字节。
                let listener = match TcpListener::bind("127.0.0.1:0") {
                    Ok(l) => l,
                    Err(e) => {
                        eprintln!("临时端口绑定失败：{}", e);
                        std::process::exit(1);
                    }
                };
                let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
                std::thread::spawn(move || {
                    if let Ok((mut s, _)) = listener.accept() {
                        let mut buf = [0u8; 64 * 1024];
                        while let Ok(n) = s.read(&mut buf) {
                            if n == 0 {
                                break;
                            }
                        }
                    }
                });
                FrameEndpoint::loopback_port(port)
            }
        };

        std::env::set_var("LONGREL_DUMP_BGRA", &dump_path);
        std::env::set_var("LONGREL_DUMP_BGRA_COUNT", count.to_string());
        let cfg = CaptureConfig {
            width: 1,
            height: 1,
            monitor_hz: 60,
            config_fps_cap: 30,
            buffer_seconds: 2,
        };

        let publisher = match wgc_publisher::start(hwnd, cfg, endpoint, EncodeConfig::default()) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("采集启动失败：{}", e);
                std::process::exit(1);
            }
        };
        let (w, h) = publisher.size();
        println!(
            "采集已启动：窗口 {} 实测 {}×{}，推送 {}，最多落 {} 帧",
            hwnd,
            w,
            h,
            endpoint.socket_addr(),
            count
        );

        // WGC 只在内容变化时出帧，所以这里等「帧数落齐」而不是等固定时间。
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let got = (0..count)
                .filter(|n| {
                    let p = if *n == 0 {
                        dump_path.clone()
                    } else {
                        format!("{}.{}", dump_path, n)
                    };
                    std::path::Path::new(&p)
                        .metadata()
                        .map(|m| m.len() > 0)
                        .unwrap_or(false)
                })
                .count();
            if got >= count {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let outcome = publisher.stop();
        match outcome {
            Some(Ok(s)) => println!(
                "采集收尾：发出 {} 帧 / {} 字节，限速丢 {}、积压丢 {}",
                s.sent, s.bytes, s.dropped_rate, s.dropped_stale
            ),
            Some(Err(e)) => println!("采集收尾失败：{}", e),
            None => println!("采集收尾：无统计（worker 未回报）"),
        }

        let files: Vec<String> = (0..count)
            .map(|n| {
                if n == 0 {
                    dump_path.clone()
                } else {
                    format!("{}.{}", dump_path, n)
                }
            })
            .filter(|p| {
                std::path::Path::new(p)
                    .metadata()
                    .map(|m| m.len() > 0)
                    .unwrap_or(false)
            })
            .collect();
        if files.is_empty() {
            eprintln!("15 秒内没有采到帧（窗口可能已最小化或停止重绘），未产出文件");
            std::process::exit(1);
        }

        // dump 的伴随文件是「<像素路径>.txt」，即 `xxx.bgra.txt`。
        let meta = std::fs::read_to_string(format!("{}.txt", dump_path)).unwrap_or_default();
        let mut it = meta.trim().split('x');
        let fw: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let fh: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let expected = fw as usize * fh as usize * 4;

        for path in &files {
            let bgra = match std::fs::read(path) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("读取 {} 失败：{}", path, e);
                    continue;
                }
            };
            println!(
                "{}：{}×{} 需要 {} 字节，实际 {}{}",
                path,
                fw,
                fh,
                expected,
                bgra.len(),
                if bgra.len() == expected {
                    "（自洽）"
                } else {
                    "（长度不自洽，本身就坏了）"
                }
            );
            if bgra.len() != expected || expected == 0 {
                continue;
            }
            // 原始像素存 PPM：无压缩、无编码器参与，肉眼一看就知道采集端对不对。
            let ppm = format!("{}.png.ppm", path);
            write_ppm(&ppm, &bgra, fw, fh);
            // 同一帧走线上渲染管线（1280 宽 / q70）。
            match downscale_bgra(&bgra, fw, fh, 1280) {
                Ok(scaled) => match encode_jpeg(&scaled.rgb, scaled.width, scaled.height, 70) {
                    Ok(jpeg) => {
                        let jpg = format!("{}-render.jpg", path);
                        let _ = std::fs::write(&jpg, &jpeg);
                        println!(
                            "  → {}×{} {} 字节 {}",
                            scaled.width,
                            scaled.height,
                            jpeg.len(),
                            jpg
                        );
                    }
                    Err(e) => eprintln!("  JPEG 编码失败：{}", e),
                },
                Err(e) => eprintln!("  降采样失败：{}", e),
            }
        }
    }

    /// BGRA → 二进制 PPM（P6，RGB）。PPM 没有任何压缩/有损环节，
    /// 用来看「采集端第一手像素」是否已经歪了。
    fn write_ppm(path: &str, bgra: &[u8], w: u32, h: u32) {
        let mut out = Vec::with_capacity(bgra.len() / 4 * 3 + 32);
        out.extend_from_slice(format!("P6\n{} {}\n255\n", w, h).as_bytes());
        for px in bgra.chunks_exact(4) {
            out.push(px[2]);
            out.push(px[1]);
            out.push(px[0]);
        }
        if let Err(e) = std::fs::write(path, &out) {
            eprintln!("  PPM 写入失败：{}", e);
        }
    }
}
