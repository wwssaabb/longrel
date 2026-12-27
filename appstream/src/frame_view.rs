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
    /// P1-1：跨机配对码（空 = 不鉴权；仅非回环主机才发送握手）。
    pub auth_token: String,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: RENDER_PORT,
            max_width: 1280,
            jpeg_quality: 70,
            auth_token: String::new(),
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

/// N-4：画质档位（launcher AppConfig.image_quality：smooth/balanced/crisp）
/// → 渲染端编码配置。与采集端档位参数一致，避免"采集端编小了、渲染端还想放大"。
/// 非法值 fail-closed 报错，不静默回退（调用方是配置入口，必须显式知道错了）。
pub fn render_config_for_image_quality(quality: &str) -> Result<RenderConfig, String> {
    let tier = quality.trim().to_ascii_lowercase();
    let (max_width, jpeg_quality) = match tier.as_str() {
        "smooth" => (960u32, 55u8),
        "crisp" => (1920, 85),
        "balanced" => (1280, 70),
        other => {
            return Err(format!(
                "画质档位非法：{other}（只接受 smooth / balanced / crisp）"
            ))
        }
    };
    Ok(RenderConfig {
        max_width,
        jpeg_quality,
        ..RenderConfig::default()
    })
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
    /// 最近一帧写入槽位的本机单调时刻；没有帧时为 None。
    /// 供状态接口/面板算「画面有多旧」（毫秒），不依赖两端时钟同步。
    pub last_ingest: Option<Instant>,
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
    let mut rgb = Vec::new();
    let (w, h) = downscale_bgra_into(src, width, height, max_width, &mut rgb)?;
    Ok(ScaledRgb {
        width: w,
        height: h,
        rgb,
    })
}

/// 同 `downscale_bgra`，但把 RGB 写进调用方缓冲（清空后复用容量），返回 (宽, 高)。
///
/// 2026-12-20：1280×900 的 RGB 缓冲约 3.4 MB，旧实现每帧新分配一次，
/// 30fps 就是每秒 100 MB 级的分配/释放抖动；采集端编码线程持有缓冲循环复用。
pub fn downscale_bgra_into(
    src: &[u8],
    width: u32,
    height: u32,
    max_width: u32,
    rgb: &mut Vec<u8>,
) -> Result<(u32, u32), String> {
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
    rgb.clear();
    rgb.reserve(out_w as usize * out_h as usize * 3);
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
    Ok((out_w, out_h))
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
    // P2-10：热路径只用两个标量；直接走标量版，不让调用方为每帧克隆整份配置。
    to_render_frame_with(header, payload, cfg.max_width, cfg.jpeg_quality)
}

/// 管线核心（只收编码所需标量，热路径用）。
fn to_render_frame_with(
    header: &FrameHeader,
    payload: &[u8],
    max_width: u32,
    jpeg_quality: u8,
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
            let scaled = downscale_bgra(payload, header.cw, header.ch, max_width)?;
            let jpeg = encode_jpeg(&scaled.rgb, scaled.width, scaled.height, jpeg_quality)?;
            Ok(RenderFrame {
                seq: header.seq,
                width: scaled.width,
                height: scaled.height,
                jpeg,
            })
        }
        PayloadCodec::Jpeg => {
            validate_jpeg_payload(header, payload)?;
            Ok(RenderFrame {
                seq: header.seq,
                width: header.cw,
                height: header.ch,
                jpeg: payload.to_vec(),
            })
        }
    }
}

/// P2-10：接管 payload 所有权的管线——JPEG 透传直接移动 `Vec`，不再 `to_vec()`
/// 复制一份（收帧线程手里的缓冲本来就是独占的）。
fn to_render_frame_owned(
    header: &FrameHeader,
    payload: Vec<u8>,
    max_width: u32,
    jpeg_quality: u8,
) -> Result<RenderFrame, String> {
    if header.payload_len as usize != payload.len() {
        return Err(format!(
            "帧头 payload_len={} 与实际 {} 不一致",
            header.payload_len,
            payload.len()
        ));
    }
    match header.codec {
        PayloadCodec::Bgra8 => to_render_frame_with(header, &payload, max_width, jpeg_quality),
        PayloadCodec::Jpeg => {
            validate_jpeg_payload(header, &payload)?;
            Ok(RenderFrame {
                seq: header.seq,
                width: header.cw,
                height: header.ch,
                jpeg: payload,
            })
        }
    }
}

/// 采集端已编码帧的 fail-closed 校验（尺寸非零、非空、带 SOI）。
fn validate_jpeg_payload(header: &FrameHeader, payload: &[u8]) -> Result<(), String> {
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
    Ok(())
}

/// 最新帧槽 + 统计。UI 侧通过 `next` 拉取，收帧侧通过 `ingest` 写入。
pub struct FrameView {
    inner: Arc<Inner>,
    stop: Arc<AtomicBool>,
    /// P1-12：收帧线程句柄守卫。重复 `connect` 不再并行起两个接收线程。
    receiver: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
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
            receiver: Arc::new(Mutex::new(None)),
        }
    }

    /// 收一帧（供连接线程与测试调用）。失败只计数，不 panic。
    pub fn ingest(&self, header: &FrameHeader, payload: &[u8]) {
        ingest_into(&self.inner, header, payload);
    }

    /// P2-10：收一帧并接管 payload 的所有权（收帧线程走这条，JPEG 透传零拷贝）。
    pub fn ingest_owned(&self, header: &FrameHeader, payload: Vec<u8>) {
        ingest_into_owned(&self.inner, header, payload);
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

    /// 最近一帧入槽至今的毫秒数（没有帧时为 None）。本机单调时钟，不涉及跨机对时。
    pub fn latest_age_ms(&self) -> Option<u64> {
        self.stats()
            .last_ingest
            .map(|t| t.elapsed().as_millis() as u64)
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

    /// N-12：热更新渲染配置（窗口 resize 后重建编码配置）。
    ///
    /// 收帧线程每轮循环开头都会重新取配置，因此改动对下一帧即生效，
    /// 不需要重启连接（重启会黑一下、丢 seq）。
    pub fn set_config(&self, cfg: RenderConfig) -> Result<(), String> {
        cfg.validate()?;
        *self.inner.cfg.lock().unwrap() = cfg;
        Ok(())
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
    /// P1-12：幂等守卫——已在连接中（收帧线程还活着）直接拒绝，
    /// 避免重复 connect 并行跑两个接收线程、抢同一个最新帧槽。
    /// 上一轮线程已自然结束（断线重连耗尽/stop）时允许重新连接。
    pub fn connect(self: &Arc<Self>) -> Result<(), String> {
        self.config().validate()?;
        {
            let mut guard = self.receiver.lock().unwrap();
            if let Some(handle) = guard.as_ref() {
                if !handle.is_finished() {
                    return Err("渲染端已在连接中，拒绝重复 connect".to_string());
                }
            }
            *guard = None;
        }
        let inner = Arc::clone(&self.inner);
        let stop = Arc::clone(&self.stop);
        stop.store(false, Ordering::SeqCst);
        let handle = std::thread::spawn(move || run_receiver(inner, stop));
        *self.receiver.lock().unwrap() = Some(handle);
        Ok(())
    }
}

impl Drop for FrameView {
    fn drop(&mut self) {
        self.request_stop();
    }
}

/// P2-10：收帧热路径只读编码所需标量，不 clone 整个 `RenderConfig`（含 String）。
fn current_encode_params(inner: &Inner) -> (u32, u8) {
    let cfg = inner.cfg.lock().unwrap();
    (cfg.max_width, cfg.jpeg_quality)
}

/// 收帧的实作（不依赖 `FrameView` 的生命周期，收帧线程直接用）。
fn ingest_into(inner: &Inner, header: &FrameHeader, payload: &[u8]) {
    let (max_width, jpeg_quality) = current_encode_params(inner);
    let rendered = to_render_frame_with(header, payload, max_width, jpeg_quality);
    commit_render_frame(inner, header, rendered);
}

/// 接管 payload 所有权的收帧路径（零拷贝 JPEG 透传）。
fn ingest_into_owned(inner: &Inner, header: &FrameHeader, payload: Vec<u8>) {
    let (max_width, jpeg_quality) = current_encode_params(inner);
    let rendered = to_render_frame_owned(header, payload, max_width, jpeg_quality);
    commit_render_frame(inner, header, rendered);
}

fn commit_render_frame(inner: &Inner, header: &FrameHeader, rendered: Result<RenderFrame, String>) {
    inner.stats.lock().unwrap().received += 1;
    match rendered {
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
            stats.last_ingest = Some(Instant::now());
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
        let mut stream = match TcpStream::connect(&addr) {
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
        // P1-1：非回环对端且配置了配对码时先完成鉴权握手，再进入收帧。
        let trimmed_token = cfg.auth_token.trim().to_string();
        if !trimmed_token.is_empty() && !crate::auth::is_loopback_host(&cfg.host) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let ok = match crate::auth::client_handshake(&mut stream, &trimmed_token) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("frame_view: 与 {} 配对鉴权失败：{}", addr, e);
                    false
                }
            };
            if !ok {
                let mut stats = inner.stats.lock().unwrap();
                stats.connect_failures += 1;
                stats.connected = false;
                drop(stats);
                eprintln!(
                    "frame_view: 对端 {} 拒绝配对码（请检查设置页配对码是否与被控端一致）",
                    addr
                );
                sleep_unless_stopped(&stop, Duration::from_secs(1));
                continue;
            }
        }
        inner.stats.lock().unwrap().connected = true;
        println!("frame_view: 已连接渲染下行 {}", addr);
        // 读超时用于周期性检查 stop 标志：阻塞读无法被外部打断。
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_nodelay(true);
        // P1-11：句柄耗尽等 clone 失败必须优雅失败（计数 + 重试），
        // 不能 expect panic——panic 会让"已连接"变成假象，线程直接消失。
        let mut reader = match stream.try_clone() {
            Ok(s) => FrameReader::new(s),
            Err(e) => {
                eprintln!(
                    "frame_view: clone 下行流失败：{}（句柄可能耗尽，1s 后重试）",
                    e
                );
                inner.stats.lock().unwrap().connected = false;
                inner.stats.lock().unwrap().connect_failures += 1;
                sleep_unless_stopped(&stop, Duration::from_secs(1));
                continue;
            }
        };
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            match reader.read_frame() {
                Ok(FrameRead::Frame(header, payload)) => {
                    // P2-10：移动 payload 进槽位，JPEG 透传不再多拷一份。
                    ingest_into_owned(&inner, &header, payload);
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
    fn downscale_into_reuses_buffer_capacity() {
        let src = solid_bgra(128, 64, bgra_pixel(1, 2, 3));
        let mut buf = Vec::new();
        let (w, h) = downscale_bgra_into(&src, 128, 64, 64, &mut buf).unwrap();
        assert_eq!((w, h), (64, 32));
        assert_eq!(buf.len(), 64 * 32 * 3);
        let cap = buf.capacity();
        let (w2, h2) = downscale_bgra_into(&src, 128, 64, 64, &mut buf).unwrap();
        assert_eq!((w2, h2), (64, 32));
        assert_eq!(buf.capacity(), cap, "第二次写入必须复用容量，不重新分配");
        assert_eq!(buf.len(), 64 * 32 * 3, "必须先清空再写，不能越积越长");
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
        assert_eq!((frame.width, frame.height), (1000, 500));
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
    fn latest_age_tracks_last_ingest() {
        let view = FrameView::new(RenderConfig::default());
        assert!(view.latest_age_ms().is_none(), "还没收到帧时年龄为 None");
        let payload = solid_bgra(4, 4, bgra_pixel(1, 2, 3));
        view.ingest(&header(1, 4, 4, payload.len()), &payload);
        assert!(view.stats().last_ingest.is_some());
        assert!(view.latest_age_ms().is_some());
    }

    #[test]
    fn ingest_owned_passes_jpeg_through_and_tracks_passthrough() {
        // P2-10：收帧线程路径（ingest_owned）对 JPEG 零拷贝透传，统计口径一致。
        let view = FrameView::new(RenderConfig::default());
        let raw = vec![0xFFu8, 0xD8, 0x11, 0x22, 0xFF, 0xD9];
        let h = jpeg_header(8, 1280, 720, raw.len());
        view.ingest_owned(&h, raw.clone());
        let got = view.next(0, Duration::from_millis(0)).expect("应有最新帧");
        assert_eq!(got.seq, 8);
        assert_eq!(got.jpeg, raw);
        assert_eq!(view.stats().received, 1);
        assert_eq!(view.stats().passthrough, 1);
        assert_eq!(view.stats().rejected, 0);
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
