//! F7 渲染端：收帧 → 降采样 → BGRA→RGB → JPEG → 最新帧槽（纯逻辑 + 一个连接线程）。
//!
//! 为什么在渲染端压缩，而不是把原始 BGRA 丢给 UI：
//! 2560×1392 的 BGRA 单帧 ≈ 14 MB，60 fps 就是 840 MB/s；即便当前直通编码只有
//! 约 5 fps，也要 70 MB/s，跨机（尤其 WiFi）根本推不动，canvas 每帧重建 ImageData
//! 也扛不住。这里降到 1280 宽再 JPEG(q70) 后约 100 KB/帧，代价是"看得清"而不是
//! "像素级无损"——远程应用场景看的是界面文字与布局，不是原图。
//!
//! 纪律：
//! - 尺寸/长度不自洽的帧直接拒绝（fail-closed），不猜 stride、不猜格式；
//! - 只保留最新一帧：UI 拉取慢时旧帧被覆盖并计数，不排队（延迟优先）；
//! - 同一 seq 不重复投递：`next(after_seq)` 只在有新帧时返回。

use std::io;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::frame_channel::{FrameRead, FrameReader};
use crate::frame_endpoint::RENDER_PORT;
use crate::transport::{FrameHeader, PayloadCodec};

/// 渲染端配置。默认值面向"看得清 + 推得动"：1280 宽、JPEG 质量 70。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderConfig {
    pub host: String,
    pub port: u16,
    /// 输出最大宽度（像素）。源更窄时不放大。
    pub max_width: u32,
    /// JPEG 质量（1–100）。低于 30 文字会糊，高于 85 体积涨得快。
    pub jpeg_quality: u8,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: RENDER_PORT,
            max_width: 1280,
            jpeg_quality: 70,
        }
    }
}

impl RenderConfig {
    /// 配置自检：端口非 0、质量在 1–100、宽度非 0。非法配置不静默纠正。
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty() {
            return Err("渲染端主机不能为空".to_string());
        }
        if self.port == 0 {
            return Err("渲染端端口不得为 0".to_string());
        }
        if self.max_width == 0 {
            return Err("渲染端最大宽度不得为 0".to_string());
        }
        if self.jpeg_quality == 0 || self.jpeg_quality > 100 {
            return Err(format!("JPEG 质量必须在 1–100，实际 {}", self.jpeg_quality));
        }
        Ok(())
    }
}

/// 一帧可直接交给 UI 的画面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// 渲染端统计（诊断面板用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// 收到的帧数（含被覆盖的）。
    pub received: u64,
    /// 成功编码并放进槽位的帧数（只有 BGRA 帧会走编码）。
    pub encoded: u64,
    /// 采集端已编好、原样透传的帧数（编码搬到采集端后的常态）。
    pub passthrough: u64,
    /// 编码失败（尺寸不自洽等）的帧数。
    pub rejected: u64,
    /// 因槽位已有未取走的帧而被覆盖的数量。
    pub dropped_stale: u64,
    /// 连接尝试失败次数（断线重连计数）。
    pub connect_failures: u64,
    pub connected: bool,
}

/// 降采样结果：紧凑 RGB（JPEG 输入）+ 实际尺寸。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaledRgb {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// BGRA8 → 紧凑 RGB8，并最近邻降采样到不超过 `max_width`。
///
/// 只做最近邻：远程应用是"看清界面"，双线性会糊文字且慢一倍。源比目标窄时不放大
/// （放大只会浪费带宽并让文字发虚）。
pub fn downscale_bgra(
    src: &[u8],
    width: u32,
    height: u32,
    max_width: u32,
) -> Result<ScaledRgb, String> {
    if width == 0 || height == 0 {
        return Err(format!("帧尺寸非法：{}×{}", width, height));
    }
    if max_width == 0 {
        return Err("目标宽度不得为 0".to_string());
    }
    let expected = width as usize * height as usize * 4;
    if src.len() != expected {
        return Err(format!(
            "BGRA 长度不自洽：{}×{} 需要 {} 字节，实际 {}",
            width,
            height,
            expected,
            src.len()
        ));
    }
    let out_w = width.min(max_width);
    // 按比例缩放高度，至少 1 像素；四舍五入避免窄条被压成 0。
    let out_h = if out_w == width {
        height
    } else {
        ((height as u64 * out_w as u64 + (width as u64 / 2)) / width as u64).max(1) as u32
    };
    let mut rgb = Vec::with_capacity(out_w as usize * out_h as usize * 3);
    for y in 0..out_h {
        let sy = if out_h == height {
            y
        } else {
            (y as u64 * height as u64 / out_h as u64) as u32
        };
        let row = sy as usize * width as usize * 4;
        for x in 0..out_w {
            let sx = if out_w == width {
                x
            } else {
                (x as u64 * width as u64 / out_w as u64) as u32
            };
            let i = row + sx as usize * 4;
            // BGRA → RGB
            rgb.push(src[i + 2]);
            rgb.push(src[i + 1]);
            rgb.push(src[i]);
        }
    }
    Ok(ScaledRgb {
        width: out_w,
        height: out_h,
        rgb,
    })
}

/// 被映射窗口高亮框的颜色（0x00RRGGBB），共享给采集线程。
///
/// 无障碍用途：色弱/色盲用户可以选一个醒目色，让"当前映射了哪个窗口"一眼可见。
/// 用 `AtomicU32` 而不是配置快照，是为了改色后下一帧就生效——重启采集会黑屏，
/// 而且用户正盯着画面，不能让他等。0 表示不画框。
pub type BorderColor = Arc<AtomicU32>;

/// 解析 `#rrggbb` 为 0x00RRGGBB。无效输入返回 `None`（fail-closed：不画框，
/// 而不是画一个猜出来的颜色）。
pub fn parse_border_color(hex: &str) -> Option<u32> {
    let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

/// 在紧凑 RGB 帧四周画一圈高亮框（就地修改）。
///
/// 画在编码**之前**，所以框随画面一起编进 JPEG、传到对端——这是用户看到的框，
/// 不是本地 UI 叠加层。`thickness` 按编码后的像素计，JPEG 有损会吃掉细线，
/// 所以默认取 4px 这种"压缩后仍醒目"的宽度。
pub fn draw_border_rgb(rgb: &mut [u8], width: u32, height: u32, color: u32, thickness: u32) {
    if color == 0 || width == 0 || height == 0 {
        return;
    }
    let w = width as usize;
    let h = height as usize;
    if rgb.len() < w * h * 3 {
        return;
    }
    // 再小也留 1 像素原画面：否则极小窗口（如 4x4）会被框涂满，
    // 用户看到的就不是"窗口被框住"而是"整屏一个色块"。
    let max_thickness = (w.saturating_sub(1) / 2).min(h.saturating_sub(1) / 2);
    let thickness = (thickness as usize).min(max_thickness);
    if thickness == 0 {
        return;
    }
    let r = ((color >> 16) & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = (color & 0xFF) as u8;
    for y in 0..h {
        let in_band = y < thickness || y >= h - thickness;
        for x in 0..w {
            if in_band || x < thickness || x >= w - thickness {
                let i = (y * w + x) * 3;
                rgb[i] = r;
                rgb[i + 1] = g;
                rgb[i + 2] = b;
            }
        }
    }
}

/// RGB 缓冲 → JPEG 字节。
pub fn encode_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err(format!("编码尺寸非法：{}×{}", width, height));
    }
    if rgb.len() != width as usize * height as usize * 3 {
        return Err(format!(
            "RGB 长度不自洽：{}×{} 需要 {} 字节，实际 {}",
            width,
            height,
            width as usize * height as usize * 3,
            rgb.len()
        ));
    }
    if quality == 0 || quality > 100 {
        return Err(format!("JPEG 质量非法：{}", quality));
    }
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder
        .encode(
            rgb,
            width as u16,
            height as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .map_err(|e| format!("JPEG 编码失败：{}", e))?;
    Ok(out)
}

/// 整条管线：帧头 + payload → 可显示的一帧。
///
/// 两种 payload：
/// - `PayloadCodec::Bgra8`：老路径，本端降采样 + JPEG 编码（对端未升级时用）
/// - `PayloadCodec::Jpeg`：采集端已经编好，直接透传。此时 `cw/ch` 就是编码后的
///   像素尺寸，再按 `cw*ch*4` 校验长度会把好帧当坏帧扔掉。
pub fn to_render_frame(
    header: &FrameHeader,
    payload: &[u8],
    cfg: &RenderConfig,
) -> Result<RenderFrame, String> {
    if header.payload_len as usize != payload.len() {
        return Err(format!(
            "帧头 payload_len={} 与实际 {} 不一致",
            header.payload_len,
            payload.len()
        ));
    }
    match header.codec {
        PayloadCodec::Bgra8 => {
            let scaled = downscale_bgra(payload, header.cw, header.ch, cfg.max_width)?;
            let jpeg = encode_jpeg(&scaled.rgb, scaled.width, scaled.height, cfg.jpeg_quality)?;
            Ok(RenderFrame {
                seq: header.seq,
                width: scaled.width,
                height: scaled.height,
                jpeg,
            })
        }
        PayloadCodec::Jpeg => {
            if header.cw == 0 || header.ch == 0 {
                return Err(format!("JPEG 帧尺寸非法：{}×{}", header.cw, header.ch));
            }
            if payload.is_empty() {
                return Err("JPEG 帧 payload 为空".to_string());
            }
            // JPEG 至少要有 SOI(FFD8) 两个字节，否则是坏帧——直接透传会把
            // 「能解出图」的错误推到前端，排查时更难定位。
            if payload.len() < 2 || payload[0] != 0xFF || payload[1] != 0xD8 {
                return Err(format!(
                    "声称是 JPEG 但缺少 SOI 标记（前两字节 {:02X?}）",
                    &payload[..payload.len().min(2)]
                ));
            }
            Ok(RenderFrame {
                seq: header.seq,
                width: header.cw,
                height: header.ch,
                jpeg: payload.to_vec(),
            })
        }
    }
}

/// 最新帧槽 + 统计。UI 侧通过 `next` 拉取，收帧侧通过 `ingest` 写入。
pub struct FrameView {
    inner: Arc<Inner>,
    stop: Arc<AtomicBool>,
}

struct Inner {
    cfg: Mutex<RenderConfig>,
    latest: Mutex<Option<RenderFrame>>,
    cv: Condvar,
    stats: Mutex<RenderStats>,
}

impl FrameView {
    pub fn new(cfg: RenderConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg: Mutex::new(cfg),
                latest: Mutex::new(None),
                cv: Condvar::new(),
                stats: Mutex::new(RenderStats::default()),
            }),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 收一帧（供连接线程与测试调用）。失败只计数，不 panic。
    pub fn ingest(&self, header: &FrameHeader, payload: &[u8]) {
        ingest_into(&self.inner, header, payload);
    }

    /// 等待"比 `after_seq` 更新的帧"，最多等 `timeout`。
    ///
    /// 返回 None 表示超时（UI 可以继续等，这不算错误）。
    pub fn next(&self, after_seq: u64, timeout: Duration) -> Option<RenderFrame> {
        let deadline = Instant::now() + timeout;
        let mut latest = self.inner.latest.lock().unwrap();
        loop {
            if let Some(frame) = latest.as_ref() {
                if frame.seq > after_seq {
                    return Some(frame.clone());
                }
            }
            if self.stop.load(Ordering::SeqCst) {
                return None;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = self.inner.cv.wait_timeout(latest, deadline - now).unwrap();
            latest = guard;
        }
    }

    pub fn stats(&self) -> RenderStats {
        *self.inner.stats.lock().unwrap()
    }

    /// 最近一帧的像素尺寸（宽, 高）。没有帧时返回 None。
    /// 供面板顶栏显示分辨率用——面板不再渲染画面，也要能报出画面多大。
    pub fn latest_size(&self) -> Option<(u32, u32)> {
        self.inner
            .latest
            .lock()
            .unwrap()
            .as_ref()
            .map(|f| (f.width, f.height))
    }

    pub fn config(&self) -> RenderConfig {
        self.inner.cfg.lock().unwrap().clone()
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.inner.cv.notify_all();
    }

    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// 连接渲染下行通道并开始收帧（后台线程，断线自动重连）。
    ///
    /// 返回前先做配置自检：配置非法直接 Err，不启动一个注定失败的线程。
    pub fn connect(self: &Arc<Self>) -> Result<(), String> {
        self.config().validate()?;
        let inner = Arc::clone(&self.inner);
        let stop = Arc::clone(&self.stop);
        stop.store(false, Ordering::SeqCst);
        std::thread::spawn(move || run_receiver(inner, stop));
        Ok(())
    }
}

impl Drop for FrameView {
    fn drop(&mut self) {
        self.request_stop();
    }
}

/// 收帧的实作（不依赖 `FrameView` 的生命周期，收帧线程直接用）。
fn ingest_into(inner: &Inner, header: &FrameHeader, payload: &[u8]) {
    let cfg = inner.cfg.lock().unwrap().clone();
    inner.stats.lock().unwrap().received += 1;
    match to_render_frame(header, payload, &cfg) {
        Ok(frame) => {
            let mut latest = inner.latest.lock().unwrap();
            let mut stats = inner.stats.lock().unwrap();
            if latest.is_some() {
                stats.dropped_stale += 1;
            }
            if header.codec == PayloadCodec::Jpeg {
                stats.passthrough += 1;
            } else {
                stats.encoded += 1;
            }
            *latest = Some(frame);
            drop(stats);
            drop(latest);
            inner.cv.notify_all();
        }
        Err(e) => {
            eprintln!("frame_view: 拒绝帧 seq={}：{}", header.seq, e);
            inner.stats.lock().unwrap().rejected += 1;
        }
    }
}

fn run_receiver(inner: Arc<Inner>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        let cfg = inner.cfg.lock().unwrap().clone();
        let addr = format!("{}:{}", cfg.host, cfg.port);
        let stream = match TcpStream::connect(&addr) {
            Ok(s) => s,
            Err(e) => {
                {
                    let mut stats = inner.stats.lock().unwrap();
                    stats.connect_failures += 1;
                    stats.connected = false;
                }
                eprintln!("frame_view: 连接 {} 失败：{}（1s 后重试）", addr, e);
                sleep_unless_stopped(&stop, Duration::from_secs(1));
                continue;
            }
        };
        inner.stats.lock().unwrap().connected = true;
        println!("frame_view: 已连接渲染下行 {}", addr);
        // 读超时用于周期性检查 stop 标志：阻塞读无法被外部打断。
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_nodelay(true);
        let mut reader = FrameReader::new(stream.try_clone().expect("clone 流失败"));
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            match reader.read_frame() {
                Ok(FrameRead::Frame(header, payload)) => {
                    ingest_into(&inner, &header, &payload);
                }
                Ok(FrameRead::Eof) => {
                    eprintln!("frame_view: 下行连接被对端关闭");
                    break;
                }
                Err(e) if is_timeout(&e) => continue,
                Err(e) => {
                    eprintln!("frame_view: 下行读失败：{}", e);
                    break;
                }
            }
        }
        inner.stats.lock().unwrap().connected = false;
        if !stop.load(Ordering::SeqCst) {
            sleep_unless_stopped(&stop, Duration::from_millis(500));
        }
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

fn sleep_unless_stopped(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_mapping::WindowId;

    fn bgra_pixel(b: u8, g: u8, r: u8) -> [u8; 4] {
        [b, g, r, 255]
    }

    fn solid_bgra(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        px.iter()
            .copied()
            .cycle()
            .take(w as usize * h as usize * 4)
            .collect()
    }

    fn header(seq: u64, cw: u32, ch: u32, len: usize) -> FrameHeader {
        FrameHeader {
            window_id: WindowId(42),
            seq,
            cw,
            ch,
            dpi: 96,
            payload_len: len as u32,
            codec: PayloadCodec::Bgra8,
        }
    }

    fn jpeg_header(seq: u64, cw: u32, ch: u32, len: usize) -> FrameHeader {
        FrameHeader {
            codec: PayloadCodec::Jpeg,
            ..header(seq, cw, ch, len)
        }
    }

    /// 采集端已编码的帧必须**原样透传**：字节一个都不能变。
    /// 这里用一段带 SOI/EOI 的假 JPEG 字节，只要能证明"没被重编码"就够
    /// （真 JPEG 的解码由前端负责，本层不碰像素）。
    #[test]
    fn jpeg_payload_is_passed_through_untouched() {
        let raw = [0xFFu8, 0xD8, 0x01, 0x02, 0x03, 0xFF, 0xD9];
        let h = jpeg_header(5, 1280, 720, raw.len());
        let cfg = RenderConfig::default();
        let frame = to_render_frame(&h, &raw, &cfg).expect("JPEG 帧应被接受");

        assert_eq!(frame.seq, 5);
        assert_eq!(frame.width, 1280, "尺寸取帧头，不能按像素重算");
        assert_eq!(frame.height, 720);
        assert_eq!(frame.jpeg, raw.to_vec(), "透传不得改动任何字节");
    }

    #[test]
    fn jpeg_payload_without_soi_is_rejected() {
        // 声称 JPEG 但开头不是 FFD8：透传到前端只会得到"图片解码失败"，更难查。
        let bogus = [0x00u8, 0x11, 0x22, 0x33];
        let h = jpeg_header(6, 1280, 720, bogus.len());
        let err = to_render_frame(&h, &bogus, &RenderConfig::default()).unwrap_err();
        assert!(err.contains("SOI"), "错误要指认缺的是什么：{}", err);
    }

    /// 反过来的错配也要拒绝：头写 BGRA、实际塞 JPEG，长度校验必须挡住。
    #[test]
    fn bgra_header_with_short_payload_is_rejected() {
        let jpeg = [0xFFu8, 0xD8, 0x00, 0x00];
        let h = header(7, 1280, 720, jpeg.len());
        assert!(to_render_frame(&h, &jpeg, &RenderConfig::default()).is_err());
    }

    #[test]
    fn downscale_converts_bgra_to_rgb_in_order() {
        // 2×1 图：像素0 纯蓝、像素1 纯红。BGRA 顺序错位会立刻暴露。
        let mut src = Vec::new();
        src.extend_from_slice(&bgra_pixel(255, 0, 0));
        src.extend_from_slice(&bgra_pixel(0, 0, 255));
        let out = downscale_bgra(&src, 2, 1, 8).unwrap();
        assert_eq!(out.width, 2);
        assert_eq!(out.height, 1);
        assert_eq!(out.rgb, vec![0, 0, 255, 255, 0, 0], "必须是 RGB 顺序");
    }

    #[test]
    fn downscale_respects_max_width_and_keeps_aspect() {
        let src = solid_bgra(1000, 500, bgra_pixel(1, 2, 3));
        let out = downscale_bgra(&src, 1000, 500, 200).unwrap();
        assert_eq!(out.width, 200);
        assert_eq!(out.height, 100, "4:2 比例必须保持");
        assert_eq!(out.rgb.len(), 200 * 100 * 3);
    }

    #[test]
    fn downscale_does_not_upscale_narrow_source() {
        let src = solid_bgra(100, 50, bgra_pixel(9, 9, 9));
        let out = downscale_bgra(&src, 100, 50, 1280).unwrap();
        assert_eq!((out.width, out.height), (100, 50), "源更窄时不得放大");
    }

    #[test]
    fn downscale_rejects_inconsistent_length() {
        let src = solid_bgra(10, 10, bgra_pixel(0, 0, 0));
        let e = downscale_bgra(&src[..100], 10, 10, 100).unwrap_err();
        assert!(e.contains("长度不自洽"), "实际错误：{}", e);
        assert!(downscale_bgra(&[], 0, 10, 100).is_err());
        assert!(downscale_bgra(&src, 10, 10, 0).is_err());
    }

    #[test]
    fn encode_jpeg_emits_soi_marker() {
        let rgb = vec![128u8; 32 * 32 * 3];
        let jpeg = encode_jpeg(&rgb, 32, 32, 70).unwrap();
        assert!(jpeg.len() > 100, "JPEG 不应是空壳");
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "JPEG 必须含 SOI 标记");
        assert_eq!(
            &jpeg[jpeg.len() - 2..],
            &[0xFF, 0xD9],
            "JPEG 必须含 EOI 标记"
        );
    }

    #[test]
    fn encode_jpeg_rejects_bad_inputs() {
        assert!(encode_jpeg(&[0; 10], 32, 32, 70).is_err());
        assert!(encode_jpeg(&[0; 32 * 32 * 3], 0, 32, 70).is_err());
        assert!(encode_jpeg(&[0; 32 * 32 * 3], 32, 32, 0).is_err());
        assert!(encode_jpeg(&[0; 32 * 32 * 3], 32, 32, 101).is_err());
    }

    #[test]
    fn pipeline_produces_scaled_frame_with_seq() {
        let cfg = RenderConfig::default();
        let payload = solid_bgra(1000, 500, bgra_pixel(10, 20, 30));
        let h = header(7, 1000, 500, payload.len());
        let frame = to_render_frame(&h, &payload, &cfg).unwrap();
        assert_eq!(frame.seq, 7);
        assert_eq!((frame.width, frame.height), (1280.min(1000), 500));
        assert!(!frame.jpeg.is_empty());
    }

    #[test]
    fn pipeline_rejects_header_payload_mismatch() {
        let cfg = RenderConfig::default();
        let payload = solid_bgra(4, 4, bgra_pixel(0, 0, 0));
        let mut h = header(1, 4, 4, payload.len());
        h.payload_len += 1;
        assert!(to_render_frame(&h, &payload, &cfg).is_err());
    }

    #[test]
    fn view_keeps_only_latest_frame_and_counts_overwrite() {
        let view = FrameView::new(RenderConfig::default());
        let payload = solid_bgra(64, 64, bgra_pixel(1, 2, 3));
        view.ingest(&header(1, 64, 64, payload.len()), &payload);
        view.ingest(&header(2, 64, 64, payload.len()), &payload);
        let got = view.next(0, Duration::from_millis(0)).expect("应有最新帧");
        assert_eq!(got.seq, 2, "槽位只保最新一帧");
        assert_eq!(view.stats().received, 2);
        assert_eq!(view.stats().dropped_stale, 1);
    }

    #[test]
    fn next_does_not_redeliver_same_seq() {
        let view = FrameView::new(RenderConfig::default());
        let payload = solid_bgra(64, 64, bgra_pixel(1, 2, 3));
        view.ingest(&header(5, 64, 64, payload.len()), &payload);
        assert!(view.next(0, Duration::from_millis(0)).is_some());
        assert!(
            view.next(5, Duration::from_millis(0)).is_none(),
            "同一 seq 不得重复投递"
        );
    }

    #[test]
    fn ingest_rejects_malformed_but_keeps_running() {
        let view = FrameView::new(RenderConfig::default());
        // 帧头声明的尺寸与实际 payload 不符。
        view.ingest(&header(1, 1000, 1000, 16), &[0u8; 16]);
        assert_eq!(view.stats().rejected, 1);
        assert_eq!(view.stats().encoded, 0);
        // 后续好帧照常进槽位（坏帧不污染管线）。
        let good = solid_bgra(8, 8, bgra_pixel(0, 0, 0));
        view.ingest(&header(2, 8, 8, good.len()), &good);
        assert_eq!(view.next(0, Duration::from_millis(0)).unwrap().seq, 2);
    }

    #[test]
    fn config_validation_fails_closed() {
        let mut cfg = RenderConfig::default();
        assert!(cfg.validate().is_ok());
        cfg.port = 0;
        assert!(cfg.validate().is_err());
        cfg = RenderConfig::default();
        cfg.max_width = 0;
        assert!(cfg.validate().is_err());
        cfg = RenderConfig::default();
        cfg.jpeg_quality = 0;
        assert!(cfg.validate().is_err());
        cfg.jpeg_quality = 101;
        assert!(cfg.validate().is_err());
        cfg = RenderConfig::default();
        cfg.host = "  ".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn default_config_points_at_render_port() {
        let cfg = RenderConfig::default();
        assert_eq!(cfg.port, 38119);
        assert_ne!(cfg.port, 38118, "渲染端连的是下行端口，不是上行");
        assert_eq!(cfg.max_width, 1280);
    }

    // --- 高亮框（无障碍：色弱用户自选醒目色）---

    #[test]
    fn parse_border_color_accepts_six_digit_hex_only() {
        assert_eq!(parse_border_color("#ff5500"), Some(0xFF5500));
        assert_eq!(parse_border_color("ff5500"), Some(0xFF5500));
        assert_eq!(parse_border_color("  #00FF88  "), Some(0x00FF88));
        for bad in [
            "",
            "#fff",
            "red",
            "#12345g",
            "#1234567",
            "#ff5500;background:x",
        ] {
            assert_eq!(
                parse_border_color(bad),
                None,
                "非法颜色必须 fail-closed: {}",
                bad
            );
        }
    }

    #[test]
    fn border_color_parse_fails_closed_on_malformed_input() {
        // 改色来自设置页字符串，不能让带脚本/换行的输入蒙混成合法颜色。
        assert_eq!(parse_border_color("#00ffFF"), Some(0x00FFFF));
        assert_eq!(parse_border_color("#ABCDEF"), Some(0xABCDEF));
        for bad in [
            "#ff5500\n#000000",
            "#ff5500;background:x",
            "0xff5500",
            "#１２３４５６",
            "##abcdef",
        ] {
            assert_eq!(
                parse_border_color(bad),
                None,
                "非法颜色必须 fail-closed: {}",
                bad
            );
        }
    }

    #[test]
    fn border_draws_only_on_four_edges() {
        let (w, h) = (10u32, 8u32);
        let mut rgb = vec![200u8; (w * h * 3) as usize];
        draw_border_rgb(&mut rgb, w, h, 0xFF0000, 1);
        let px = |x: usize, y: usize| {
            let i = (y * w as usize + x) * 3;
            [rgb[i], rgb[i + 1], rgb[i + 2]]
        };
        assert_eq!(px(0, 0), [255, 0, 0], "左上角要画到");
        assert_eq!(px(9, 7), [255, 0, 0], "右下角要画到");
        assert_eq!(px(5, 0), [255, 0, 0], "上边要画到");
        assert_eq!(px(0, 4), [255, 0, 0], "左边要画到");
        assert_eq!(px(5, 4), [200, 200, 200], "中间不能碰");
    }

    #[test]
    fn border_zero_means_no_border() {
        let (w, h) = (10u32, 8u32);
        let mut rgb = vec![200u8; (w * h * 3) as usize];
        draw_border_rgb(&mut rgb, w, h, 0, 4);
        assert!(rgb.iter().all(|&v| v == 200), "颜色为 0 时一像素都不能改");
    }

    #[test]
    fn border_thickness_never_exceeds_half_frame() {
        let (w, h) = (4u32, 4u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        // 超大 thickness 不能越界、也不能把整帧涂满（中间至少留 1 像素）。
        draw_border_rgb(&mut rgb, w, h, 0x00FF00, 100);
        let i = ((2 * w as usize) + 2) * 3;
        assert_eq!(&rgb[i..i + 3], &[0, 0, 0], "中心应保留原画面");
    }
}
