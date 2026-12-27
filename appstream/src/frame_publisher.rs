//! 帧源发布端（F5 编码 + F6 通道的上游）。
//!
//! 职责单一：把 `FramePixels` 编码成线上 payload，经 TCP 推到 bridge 的帧通道
//! （默认 `127.0.0.1:38118`）。采集侧（WGC）只负责把像素塞进 channel，本模块
//! 不碰 Win32，因此默认 1.84 工具链可完整 TDD。
//!
//! 纪律：
//! - `seq` 从 1 单调递增，只在**成功写出**后推进；编码失败不占号。
//! - 编码结果超过 `MAX_FRAME_BYTES` 一律拒绝（帧头 payload_len 是 u32，且对端
//!   会按此分配内存，超限等于给对端送 OOM）。
//! - 发布循环**丢旧保新**：队列积压时只发最新一帧，绝不把陈旧帧按顺序慢慢补发
//!   （实时画面优先于完整性，与 `FrameQueue` 的丢弃策略一致）。
//! - `Sender` 全部 drop 即视为采集结束，循环正常退出而不是报错。
//!
//! ⚠️ 当前唯一编码器是 `RawBgraCodec`（未压缩直通）。它只用于把链路跑通：
//! 1080p 一帧 8.29 MB，30fps ≈ 249 MB/s，仅本机回环或千兆 LAN 低帧率可用。
//! F5 的 NVENC/QSV 硬编码是同一 `FrameCodec` 接口下的另一个实现，不需要改调用方。

use std::io;
use std::net::TcpStream;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kvm_mapping::WindowId;

use crate::frame::FramePixels;
use crate::frame_channel::send_frame;
use crate::frame_endpoint::FrameEndpoint;
use crate::transport::{FrameHeader, PayloadCodec, MAX_FRAME_BYTES};

/// 编码失败原因。`TooLarge` 与 `InvalidFrame` 都是调用方不可恢复的帧级错误（丢弃该帧），
/// 与 IO 错误区分开——IO 错可能整条连接都废了，帧级错只影响这一帧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    /// 尺寸/像素长度不自洽（`bgra.len() != width*height*4`）。
    InvalidFrame,
    /// 编码结果超过线上单帧上限。
    TooLarge { encoded: usize, limit: usize },
}

/// 编码结果：payload + **实际入帧画面的尺寸** + 编码方式。
///
/// 尺寸必须由编码器给出，不能沿用源尺寸：`JpegCodec` 会先降采样再编码，
/// 帧头若仍写源宽高，渲染端就会按错误尺寸上画布（画面被拉伸/裁切）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub payload: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub codec: PayloadCodec,
}

/// 帧编码器。实现方自行决定是否保留内部状态（如硬编码器的 GOP 计数）。
pub trait FrameCodec {
    /// 编码器标识，用于日志与诊断回包。
    fn name(&self) -> &'static str;

    /// 把一帧编成线上 payload。宽高/DPI 由帧头另外携带，payload 只需承载像素数据。
    fn encode(&mut self, frame: &FramePixels) -> Result<EncodedFrame, CodecError>;

    /// N-13：自适应码率的降质入口。默认 no-op（直通编码器没有质量概念）。
    /// 发布循环按 AIMD 调整质量后调用；有损编码器（JPEG）覆写并 clamp。
    fn set_quality(&mut self, _quality: u8) {}
}

/// 未压缩 BGRA8 直通。
///
/// 帧头已带 `cw/ch`，故 payload 就是紧凑 BGRA 字节本身，无额外封装。
/// 这是链路验证用的最小实现，**不是** F5 的最终编码方案。
pub struct RawBgraCodec;

impl FrameCodec for RawBgraCodec {
    fn name(&self) -> &'static str {
        "raw-bgra8"
    }

    fn encode(&mut self, frame: &FramePixels) -> Result<EncodedFrame, CodecError> {
        let expected = (frame.width as usize)
            .checked_mul(frame.height as usize)
            .and_then(|v| v.checked_mul(4))
            .ok_or(CodecError::InvalidFrame)?;
        if frame.bgra.len() != expected {
            return Err(CodecError::InvalidFrame);
        }
        let limit = MAX_FRAME_BYTES as usize;
        if frame.bgra.len() > limit {
            return Err(CodecError::TooLarge {
                encoded: frame.bgra.len(),
                limit,
            });
        }
        Ok(EncodedFrame {
            payload: frame.bgra.clone(),
            width: frame.width,
            height: frame.height,
            codec: PayloadCodec::Bgra8,
        })
    }
}

/// 采集端就编好 JPEG（降采样到 `max_width` 后再编）。
///
/// 把编码放在采集端的收益（2026-12-07 实测）：
/// - 线上单帧从 5.26 MB（1446×910 BGRA）降到约 60 KB，跨机才可能上 30fps；
/// - 编码一次、多端复用，渲染端只做透传，不再每端各编一遍；
/// - 这是「同一对端同时看多个应用」的前置条件——多路各自的原始像素不可能都推。
///
/// 代价：渲染端无法再改目标尺寸/质量（参数在采集端）。所以 `max_width` / `quality`
/// 由发布配置给出，默认与渲染端一致（1280 / q70），行为对用户不可见。
pub struct JpegCodec {
    max_width: u32,
    quality: u8,
    /// 高亮框颜色（共享原子，改色即时生效）；None = 不画框。
    border: Option<crate::frame_view::BorderColor>,
    /// 缩放后的 RGB 缓冲：跨帧复用容量，避免每帧分配数 MB（见 downscale_bgra_into）。
    rgb: Vec<u8>,
}

/// 与渲染端默认值保持一致，避免"采集端编小了、渲染端还想放大"的无意义损失。
pub const DEFAULT_ENCODE_MAX_WIDTH: u32 = 1280;
pub const DEFAULT_JPEG_QUALITY: u8 = 70;

impl JpegCodec {
    pub fn new(max_width: u32, quality: u8) -> Self {
        Self {
            max_width: max_width.max(1),
            quality: quality.clamp(1, 100),
            border: None,
            rgb: Vec::new(),
        }
    }

    /// 带共享边框色的编码器。颜色随 `AtomicU32` 变化，下一帧就画新色。
    pub fn with_border(
        max_width: u32,
        quality: u8,
        border: crate::frame_view::BorderColor,
    ) -> Self {
        Self {
            max_width: max_width.max(1),
            quality: quality.clamp(1, 100),
            border: Some(border),
            rgb: Vec::new(),
        }
    }
}

impl Default for JpegCodec {
    fn default() -> Self {
        Self::new(DEFAULT_ENCODE_MAX_WIDTH, DEFAULT_JPEG_QUALITY)
    }
}

/// 采集端编码参数。集中成一个结构体，避免 `start()` 再多两个位置参数
/// （两个 u32/u8 挨在一起，调换顺序编译器不会报错，但会把画面编成噪点）。
#[derive(Clone)]
pub struct EncodeConfig {
    /// 编码前降采样的目标最大宽度；源更窄时不放大。
    pub max_width: u32,
    /// JPEG 质量（1–100）。
    pub quality: u8,
    /// 高亮框颜色（共享原子，改色即时生效）；None = 不画框。
    /// 用 Arc 而非 Copy 的 u32：设置页改色时 bridge 只更新这个原子，
    /// 不必重启采集（重启会黑屏，且丢失当前 seq）。
    pub border: Option<crate::frame_view::BorderColor>,
}

impl Default for EncodeConfig {
    fn default() -> Self {
        Self {
            max_width: DEFAULT_ENCODE_MAX_WIDTH,
            quality: DEFAULT_JPEG_QUALITY,
            border: None,
        }
    }
}

impl FrameCodec for JpegCodec {
    fn name(&self) -> &'static str {
        "jpeg"
    }

    /// N-13：自适应码率入口。质量被 clamp 在 [1,100]，由 AIMD 控制器保证
    /// 语义区间 [40,90]，这里只做最后一道合法性守卫。
    fn set_quality(&mut self, quality: u8) {
        self.quality = quality.clamp(1, 100);
    }

    fn encode(&mut self, frame: &FramePixels) -> Result<EncodedFrame, CodecError> {
        let (out_w, out_h) = crate::frame_view::downscale_bgra_into(
            &frame.bgra,
            frame.width,
            frame.height,
            self.max_width,
            &mut self.rgb,
        )
        .map_err(|_| CodecError::InvalidFrame)?;
        // 高亮框画在 JPEG 编码之前：随画面传到对端，且改色下一帧生效。
        // 4px 是 JPEG(q70) 压缩后仍醒目的宽度（1-2px 会被压成一条虚线）。
        if let Some(border) = &self.border {
            let color = border.load(std::sync::atomic::Ordering::Relaxed);
            crate::frame_view::draw_border_rgb(&mut self.rgb, out_w, out_h, color, 4);
        }
        let jpeg = crate::frame_view::encode_jpeg(&self.rgb, out_w, out_h, self.quality)
            .map_err(|_| CodecError::InvalidFrame)?;
        let limit = MAX_FRAME_BYTES as usize;
        if jpeg.len() > limit {
            return Err(CodecError::TooLarge {
                encoded: jpeg.len(),
                limit,
            });
        }
        Ok(EncodedFrame {
            payload: jpeg,
            width: out_w,
            height: out_h,
            codec: PayloadCodec::Jpeg,
        })
    }
}

/// 发布错误。区分"这一帧不要了"和"连接坏了"。
#[derive(Debug)]
pub enum PublishError {
    /// 帧级错误，丢弃该帧后可以继续发下一帧。
    Codec(CodecError),
    /// 网络/套接字错误，通常需要重建连接。
    Io(io::Error),
}

impl std::fmt::Display for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PublishError::Codec(e) => write!(f, "编码失败: {:?}", e),
            PublishError::Io(e) => write!(f, "发送失败: {}", e),
        }
    }
}

/// 发布统计（用于日志、诊断与验收核对）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublisherStats {
    /// 成功写出的帧数。
    pub sent: u64,
    /// 因限速间隔未到而主动丢弃的帧数。
    ///
    /// 2026-12-07 起限速改成「等到节拍再发」，不再丢帧，因此这个计数恒为 0；
    /// 字段保留是为了诊断输出与验收脚本的字段名稳定。
    pub dropped_rate: u64,
    /// 因队列积压被更新的帧顶掉的帧数（丢旧保新）。
    pub dropped_stale: u64,
    /// 因编码失败被丢弃的帧数。
    pub dropped_codec: u64,
    /// 成功写出的 payload 总字节数（不含 36B 帧头）。
    pub bytes: u64,
    /// 成功发出帧的编码耗时累计（毫秒）。
    pub encode_ms: u64,
    /// 单帧编码耗时峰值（毫秒）。
    pub encode_ms_max: u64,
    /// 成功发出帧的写出耗时累计（毫秒）。
    pub send_ms: u64,
}

/// 帧发布器：一条 TCP 连接 + 单调 seq。
pub struct FramePublisher {
    stream: TcpStream,
    seq: u64,
    stats: PublisherStats,
}

impl FramePublisher {
    /// 连接帧通道。`connect_timeout` 同时用于建连与写超时（写阻塞会拖死采集线程）。
    pub fn connect(endpoint: FrameEndpoint, connect_timeout: Duration) -> io::Result<Self> {
        // `FrameEndpoint::lan()` 的 ip 是 0.0.0.0（那是**监听**语义）。作为客户端去连
        // 0.0.0.0 行为依平台而定，这里显式折回本机，避免"明明同机却连不上"。
        let target = if endpoint.ip.is_unspecified() {
            std::net::SocketAddr::new(
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                endpoint.port,
            )
        } else {
            endpoint.socket_addr()
        };
        let mut stream = TcpStream::connect_timeout(&target, connect_timeout)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(connect_timeout))?;
        // P1-1：非回环目标且设置了 LONGREL_AUTH_TOKEN 时先完成帧通道鉴权握手。
        // 回环（本机采集）豁免，不改变既有行为。
        if !target.ip().is_loopback() {
            if let Ok(token) = std::env::var("LONGREL_AUTH_TOKEN") {
                let token = token.trim().to_string();
                if !token.is_empty() {
                    stream.set_read_timeout(Some(connect_timeout))?;
                    let ok = crate::auth::client_handshake(&mut stream, &token)?;
                    let _ = stream.set_read_timeout(None);
                    if !ok {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "帧通道鉴权失败：配对码不匹配",
                        ));
                    }
                }
            }
        }
        Ok(Self {
            stream,
            seq: 0,
            stats: PublisherStats::default(),
        })
    }

    /// 当前已用到的最新 seq（0 表示还没发过）。
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// P1-13：重连后恢复 seq。对端看到的 seq 必须跨连接连续，
    /// 否则渲染端会把重连后的帧当成"跳号"而弃用。
    pub fn restore_seq(&mut self, seq: u64) {
        self.seq = seq;
    }

    /// P1-13：重连后继承旧连接的累计统计（sent/bytes/丢弃计数不归零）。
    pub fn restore_stats(&mut self, stats: PublisherStats) {
        self.stats = stats;
    }

    pub fn stats(&self) -> PublisherStats {
        self.stats
    }

    fn record_dropped_stale(&mut self) {
        self.stats.dropped_stale += 1;
    }

    /// 编码并发送一帧。
    ///
    /// 编码失败返回 `Codec`，**不占用 seq**；写出失败返回 `Io`，同样不推进 seq
    /// （对端看到的 seq 始终连续）。
    pub fn publish(
        &mut self,
        window_id: WindowId,
        dpi: u32,
        frame: &FramePixels,
        codec: &mut dyn FrameCodec,
    ) -> Result<(), PublishError> {
        let encoded = match codec.encode(frame) {
            Ok(p) => p,
            Err(e) => {
                self.stats.dropped_codec += 1;
                return Err(PublishError::Codec(e));
            }
        };
        self.send_encoded(window_id, dpi, encoded)
    }

    /// 发送**已编码好**的帧。N-11 起编码由发布循环的独立编码线程完成，
    /// 发布循环只负责组头 + 写出；本入口供其直接使用编码结果。
    fn send_encoded(
        &mut self,
        window_id: WindowId,
        dpi: u32,
        encoded: EncodedFrame,
    ) -> Result<(), PublishError> {
        // 编码器已保证不超过 MAX_FRAME_BYTES（32 MiB），u32 一定装得下。
        let seq = self.seq + 1;
        let header = FrameHeader {
            window_id,
            seq,
            // 用编码后的尺寸：JpegCodec 会降采样，写源尺寸会让对端画布错位。
            cw: encoded.width,
            ch: encoded.height,
            dpi,
            payload_len: encoded.payload.len() as u32,
            codec: encoded.codec,
        };
        match send_frame(&mut self.stream, &header, &encoded.payload) {
            Ok(()) => {
                self.seq = seq;
                self.stats.sent += 1;
                self.stats.bytes += encoded.payload.len() as u64;
                Ok(())
            }
            Err(e) => Err(PublishError::Io(e)),
        }
    }

    /// N-13：编码失败计数（编码线程回报 Err 时由发布循环调用）。
    pub fn record_dropped_codec(&mut self) {
        self.stats.dropped_codec += 1;
    }

    /// 记录一帧成功发出时的编码/写出耗时（毫秒）。
    fn record_timing(&mut self, encode_ms: u64, send_ms: u64) {
        self.stats.encode_ms += encode_ms;
        self.stats.encode_ms_max = self.stats.encode_ms_max.max(encode_ms);
        self.stats.send_ms += send_ms;
    }
}

/// 发布循环配置。
#[derive(Debug, Clone, Copy)]
pub struct PublishConfig {
    pub endpoint: FrameEndpoint,
    pub window_id: WindowId,
    /// 目标窗口的 DPI（帧头字段；由采集侧按 `GetDpiForWindow` 实测传入）。
    pub dpi: u32,
    /// 最小帧间隔。`None` = 不限速（回环测试）；生产按显示器刷新率折算。
    pub min_interval: Option<Duration>,
}

/// P1-13：发布遇到 Io 错误时的最大重连次数。指数退避后仍未恢复，
/// 降级为显式错误状态上抛（不再静默继续，也不再永久黑屏）。
const MAX_IO_RECONNECTS: u32 = 5;
/// 重连退避基数：300ms → 300/600/1200/2400/4800ms，总等待约 9.3s。
const RECONNECT_BACKOFF_BASE: Duration = Duration::from_millis(300);

/// N-13：AIMD 自适应码率参数。降质比掉帧体验好（模糊能忍、卡顿不能忍）。
/// 连续 N 帧发送耗时超过 X ms → quality -5；连续 M 帧稳定 → quality +2。
const AIMD_SLOW_MS: u64 = 100;
const AIMD_SLOW_STREAK: u32 = 3;
const AIMD_STABLE_STREAK: u32 = 10;
const AIMD_QUALITY_MIN: u8 = 40;

/// N-13：AIMD 调整一步。返回调整后的质量。
/// `ceiling` 是用户画质档位对应的质量上限：稳定时只能回升到档位本身，
/// 绝不能把 smooth(55)/balanced(70) 悄悄抬到 90 覆盖用户选择。
fn aimd_adjust(quality: &mut i16, delta: i16, ceiling: u8) -> u8 {
    let hi = ceiling.max(AIMD_QUALITY_MIN) as i16;
    *quality = (*quality + delta).clamp(AIMD_QUALITY_MIN as i16, hi);
    *quality as u8
}

/// 编码线程回报结果的最长等待时间。编码线程用 catch_unwind 兜底，
/// 正常不会走到超时；超时返回 Err 而不是永久挂起。
const ENCODE_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// N-4：AIMD 起始质量对齐画质档位（smooth 55 / balanced 70 / crisp 85），
/// 与采集端 encode_config 的档位参数同源（环境变量 LONGREL_IMAGE_QUALITY）。
fn initial_quality_from_tier() -> u8 {
    let tier = ["LONGREL_IMAGE_QUALITY", "LONGRELK_IMAGE_QUALITY"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "balanced".to_string());
    match tier.trim().to_ascii_lowercase().as_str() {
        "smooth" => 55,
        "crisp" => 85,
        _ => DEFAULT_JPEG_QUALITY,
    }
}

/// N-11：编码线程与发布循环之间的任务（帧 / 停止哨兵）。
enum EncoderJob {
    Frame(FramePixels),
    Stop,
}

/// 编码任务通道（发布循环 → 编码线程）。
type JobPipe = Arc<(Mutex<Option<EncoderJob>>, Condvar)>;

/// 编码结果 + 本次编码耗时（毫秒）。
type EncodedResult = (Result<EncodedFrame, ()>, u64);

/// 编码结果通道（编码线程 → 发布循环）。
type ResultPipe = Arc<(Mutex<Option<EncodedResult>>, Condvar)>;

/// N-11：发布循环退出时通知编码线程收尾（任何 return 路径都经 Drop 触发）。
struct EncoderStopper {
    job: JobPipe,
}

impl Drop for EncoderStopper {
    fn drop(&mut self) {
        *self.job.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(EncoderJob::Stop);
        self.job.1.notify_all();
    }
}

/// 等待编码线程交出结果（带超时；锁中毒也继续取，不让 panic 连带挂死发布线程）。
fn wait_encoded(
    result_pipe: &(Mutex<Option<EncodedResult>>, Condvar),
) -> io::Result<EncodedResult> {
    let deadline = Instant::now() + ENCODE_WAIT_TIMEOUT;
    let mut guard = result_pipe.0.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(result) = guard.take() {
            return Ok(result);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "编码线程 30 秒内没有返回结果（画面发布已停止）",
            ));
        }
        let (next, _) = result_pipe
            .1
            .wait_timeout(guard, deadline - now)
            .unwrap_or_else(|e| e.into_inner());
        guard = next;
    }
}

/// 从 channel 取帧并发布，直到发送端全部 drop。
///
/// 返回 `Ok(stats)` 表示正常收尾；建连失败返回 `Err`。
///
/// P1-13：发布遇到 `PublishError::Io` 不再直接放弃——做有限次重连
/// （指数退避，上限 `MAX_IO_RECONNECTS` 次），重连成功后 seq 连续恢复、
/// 继续发布；全部失败才降级为显式错误状态上抛。网络抖一次不再永久黑屏。
///
/// N-11：编码在独立线程完成，并与"等下一拍"的节拍等待**重叠**：
/// 取到最新帧后立刻交给编码线程，再等 `min_interval` 到点；等待期间编码线程
/// 完成这一帧，同时继续把新到的帧收进 `pending`（下一拍发送）。这样编码耗时
/// 不再叠加在帧间隔之上（33ms + 10ms ⇒ 23fps 的问题），也不会像旧写法那样
/// 用固定 `sleep` 让编码空等。编码结果等待有 30 秒超时、编码线程 panic 由
/// `catch_unwind` 兜底，不会因为编码异常让发布线程永久挂起。
///
/// N-13：简单 AIMD——按发送耗时与 Io 频率调整编码质量，下限 40，上限为
/// **用户画质档位**（smooth 55 / balanced 70 / crisp 85）。网络差时降质而不是
/// 干丢帧（模糊能忍、卡顿不能忍），网络恢复时只回升到档位本身，不覆盖用户选择。
///
/// 每轮的处理顺序是**先丢旧保新、再对上节拍**：
/// 1. 阻塞取到一帧后，把队列里剩余帧全部吸干，只保留最新一帧（被顶掉的计入
///    `dropped_stale`）——实时画面只关心"现在长什么样"。
/// 2. 离上一帧发出还不到 `min_interval` 时**等到点再发**，而不是把这一帧丢掉；
///    等待期间新到的帧进入 `pending`，下一拍再处理。
pub fn publish_frames<C: FrameCodec + Send + 'static>(
    cfg: PublishConfig,
    rx: Receiver<FramePixels>,
    codec: C,
) -> io::Result<PublisherStats> {
    let mut publisher = FramePublisher::connect(cfg.endpoint, Duration::from_secs(3))?;
    let mut last_sent: Option<Instant> = None;
    // 采集/限速的真实分布只在发布端看得见，量「帧率低」时靠这条日志定位：
    // 默认每 10 秒打一行（子进程 stdout/stderr 由启动器落盘到 logs/<exe>.log），
    // LONGREL_PUB_STATS=1 时改为每 2 秒一行，便于现场调参。
    let stats_log = std::env::var_os("LONGREL_PUB_STATS").is_some();
    let report_interval = if stats_log {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(10)
    };
    let mut last_report = Instant::now();
    let mut recv_total: u64 = 0;
    // 上个报告点的累计值：用于算区间帧率与区间平均编码/写出耗时。
    let mut report_sent: u64 = 0;
    let mut report_encode_ms: u64 = 0;
    let mut report_send_ms: u64 = 0;
    let mut report_recv: u64 = 0;

    // N-4/N-13：AIMD 起始质量对齐画质档位（见 initial_quality_from_tier）。
    let initial_quality = initial_quality_from_tier();

    // N-11：编码任务槽（发布循环每拍只提交一帧，并等它的结果再进入下一拍）。
    let job_pipe: JobPipe = Arc::new((Mutex::new(None), Condvar::new()));
    let result_pipe: ResultPipe = Arc::new((Mutex::new(None), Condvar::new()));
    // N-13：AIMD 质量通道。编码线程每帧编前读取；发布循环只写这一个 cell。
    let quality_cell: Arc<Mutex<u8>> = Arc::new(Mutex::new(initial_quality));
    let encoder_jobs = Arc::clone(&job_pipe);
    let encoder_results = Arc::clone(&result_pipe);
    let encoder_quality = Arc::clone(&quality_cell);
    thread::spawn(move || {
        let mut codec = codec;
        loop {
            // 取待编码任务（Stop 哨兵 ⇒ 收尾退出）。锁中毒时继续取，避免连带挂死。
            let job = {
                let mut g = encoder_jobs.0.lock().unwrap_or_else(|e| e.into_inner());
                while g.is_none() {
                    g = encoder_jobs.1.wait(g).unwrap_or_else(|e| e.into_inner());
                }
                g.take().expect("循环条件保证有任务")
            };
            let frame = match job {
                EncoderJob::Frame(f) => f,
                EncoderJob::Stop => break,
            };
            // N-13：编前应用最新质量（降质对下一帧即生效）。
            let quality = *encoder_quality.lock().unwrap_or_else(|e| e.into_inner());
            codec.set_quality(quality);
            // 编码器 panic 不能带走发布线程：捕获后按"本帧编码失败"回报。
            let encode_start = Instant::now();
            let res =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| codec.encode(&frame)))
                    .unwrap_or_else(|_| {
                        eprintln!("[pub] 编码线程 panic，已丢弃当前帧并继续");
                        Err(CodecError::InvalidFrame)
                    })
                    .map_err(|_| ());
            let encode_ms = encode_start.elapsed().as_millis() as u64;
            *encoder_results.0.lock().unwrap_or_else(|e| e.into_inner()) = Some((res, encode_ms));
            encoder_results.1.notify_all();
        }
    });
    let _encoder_stopper = EncoderStopper {
        job: Arc::clone(&job_pipe),
    };

    // N-13：AIMD 状态。ceiling = 用户档位质量：稳定时最多回升到这里。
    let mut quality: i16 = initial_quality as i16;
    let quality_ceiling = initial_quality;
    let mut slow_streak: u32 = 0;
    let mut stable_streak: u32 = 0;
    // 等待节拍期间收到的最新帧，留到下一拍处理。
    let mut pending: Option<FramePixels> = None;

    loop {
        // 采集端全部 drop 且没有待处理帧 ⇒ 正常收尾。
        let mut latest = match pending.take() {
            Some(f) => f,
            None => match rx.recv() {
                Ok(f) => f,
                Err(_) => break,
            },
        };
        recv_total += 1;

        // 丢旧保新：把积压清空，只留最后一帧。
        let mut sender_gone = false;
        loop {
            match rx.try_recv() {
                Ok(f) => {
                    latest = f;
                    publisher.record_dropped_stale();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    sender_gone = true;
                    break;
                }
            }
        }

        // N-11：立刻交给编码线程，让它与下面的节拍等待并行；不等编码结果。
        *job_pipe.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(EncoderJob::Frame(latest));
        job_pipe.1.notify_one();

        // 对上节拍：等到下一拍再发，而不是把刚取到的这一帧丢掉。
        // 等待期间继续收帧进 pending（下一拍发），编码线程同时在工作。
        if let (Some(interval), Some(prev)) = (cfg.min_interval, last_sent) {
            let deadline = prev + interval;
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                match rx.recv_timeout(deadline - now) {
                    Ok(f) => {
                        recv_total += 1;
                        if pending.is_some() {
                            publisher.record_dropped_stale();
                        }
                        pending = Some(f);
                        while let Ok(newer) = rx.try_recv() {
                            publisher.record_dropped_stale();
                            pending = Some(newer);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        sender_gone = true;
                        break;
                    }
                }
            }
        }

        // 等这一帧的编码结果（编码与节拍等待重叠；带超时，panic 已兜底）。
        let (encoded, encode_ms) = wait_encoded(&result_pipe)?;
        // 节拍以「这一拍开始发送的时刻」为准：从发送完成再算间隔，会把写出耗时
        // 叠进间隔里（33ms 间隔 + 10ms 写 ⇒ 实际只有 23 fps）。
        let send_start = Instant::now();
        match encoded {
            Ok(encoded) => match publisher.send_encoded(cfg.window_id, cfg.dpi, encoded) {
                Ok(()) => {
                    last_sent = Some(send_start);
                    let send_ms = send_start.elapsed().as_millis() as u64;
                    publisher.record_timing(encode_ms, send_ms);
                    // N-13：发送耗时稳定 → 缓慢升质；连续慢拍 → 降质。
                    let dt_ms = send_ms;
                    if dt_ms > AIMD_SLOW_MS {
                        slow_streak += 1;
                        stable_streak = 0;
                        if slow_streak >= AIMD_SLOW_STREAK {
                            let q = aimd_adjust(&mut quality, -5, quality_ceiling);
                            *quality_cell.lock().unwrap_or_else(|e| e.into_inner()) = q;
                            slow_streak = 0;
                        }
                    } else {
                        stable_streak += 1;
                        slow_streak = 0;
                        if stable_streak >= AIMD_STABLE_STREAK {
                            let q = aimd_adjust(&mut quality, 2, quality_ceiling);
                            *quality_cell.lock().unwrap_or_else(|e| e.into_inner()) = q;
                            stable_streak = 0;
                        }
                    }
                }
                // P1-13：连接坏了 → 有限次重连（指数退避），上限后显式报错。
                Err(PublishError::Io(e)) => {
                    // N-13：Io 频率也降质（网络差先模糊，别黑屏）。
                    let q = aimd_adjust(&mut quality, -5, quality_ceiling);
                    *quality_cell.lock().unwrap_or_else(|e| e.into_inner()) = q;
                    let mut reconnected = false;
                    for attempt in 0..MAX_IO_RECONNECTS {
                        let delay = (RECONNECT_BACKOFF_BASE * 2u32.saturating_pow(attempt))
                            .min(Duration::from_secs(8));
                        thread::sleep(delay);
                        match FramePublisher::connect(cfg.endpoint, Duration::from_secs(3)) {
                            Ok(mut p) => {
                                // seq 跨连接连续，渲染端不会把重连后的帧当跳号；
                                // 统计也必须继承，否则诊断/日志里的已发帧数归零失真。
                                p.restore_seq(publisher.seq());
                                p.restore_stats(publisher.stats());
                                publisher = p;
                                reconnected = true;
                                eprintln!(
                                    "[pub] 帧通道断开，第 {}/{} 次重连成功（已发 {} 帧）",
                                    attempt + 1,
                                    MAX_IO_RECONNECTS,
                                    publisher.stats().sent
                                );
                                break;
                            }
                            Err(_) => {
                                // 对端仍未起来：继续退避重试。
                            }
                        }
                    }
                    if !reconnected {
                        return Err(io::Error::new(
                            e.kind(),
                            format!(
                                "帧通道发送失败（已发 {} 帧，重连 {} 次仍失败）：{}",
                                publisher.stats().sent,
                                MAX_IO_RECONNECTS,
                                e
                            ),
                        ));
                    }
                }
                // send_encoded 只做写出，不会产生 Codec 错误；穷尽性占位。
                Err(PublishError::Codec(_)) => {}
            },
            // 这一帧编码不合格：丢弃即可，连接仍然有效。
            Err(()) => publisher.record_dropped_codec(),
        }

        if sender_gone {
            break;
        }

        let elapsed = last_report.elapsed();
        if elapsed >= report_interval {
            let s = publisher.stats();
            let sent_delta = s.sent.saturating_sub(report_sent);
            let encode_delta = s.encode_ms.saturating_sub(report_encode_ms);
            let send_delta = s.send_ms.saturating_sub(report_send_ms);
            let recv_delta = recv_total.saturating_sub(report_recv);
            eprintln!(
                "[pub] 收帧 {:.1}/s 发出={} 限速丢={} 积压丢={} 编码丢={} 均帧={}KB 质量={} 编码均={:.1}ms 编码峰={}ms 发送均={:.1}ms",
                recv_delta as f64 / elapsed.as_secs_f64(),
                s.sent,
                s.dropped_rate,
                s.dropped_stale,
                s.dropped_codec,
                s.bytes.checked_div(s.sent).unwrap_or(0) / 1024,
                *quality_cell.lock().unwrap_or_else(|e| e.into_inner()),
                encode_delta as f64 / sent_delta.max(1) as f64,
                s.encode_ms_max,
                send_delta as f64 / sent_delta.max(1) as f64,
            );
            last_report = Instant::now();
            report_sent = s.sent;
            report_encode_ms = s.encode_ms;
            report_send_ms = s.send_ms;
            report_recv = recv_total;
        }
    }
    Ok(publisher.stats())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_channel::serve_connection;
    use std::net::TcpListener;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread;

    type GotFrames = Arc<Mutex<Vec<(FrameHeader, Vec<u8>)>>>;

    /// 测试用：把 listener 的实际地址包成端点（端口由系统分配，不能用默认 38118）。
    fn endpoint_of(addr: std::net::SocketAddr) -> FrameEndpoint {
        FrameEndpoint {
            ip: addr.ip(),
            port: addr.port(),
        }
    }

    fn frame(w: u32, h: u32) -> FramePixels {
        FramePixels::new(w, h, vec![0xAB; (w as usize) * (h as usize) * 4]).unwrap()
    }

    #[test]
    fn raw_codec_name_and_passthrough() {
        let mut codec = RawBgraCodec;
        assert_eq!(codec.name(), "raw-bgra8");
        let f = frame(4, 2);
        let out = codec.encode(&f).unwrap();
        assert_eq!(out.payload, f.bgra, "直通编码器必须原样输出像素");
        assert_eq!(out.payload.len(), 4 * 2 * 4);
        assert_eq!(out.width, 4);
        assert_eq!(out.height, 2);
        assert_eq!(out.codec, PayloadCodec::Bgra8, "直通帧必须标记为 BGRA");
    }

    #[test]
    fn raw_codec_rejects_length_mismatch() {
        let mut codec = RawBgraCodec;
        // 绕过 FramePixels::new 的自校验，构造长度不自洽的帧。
        let bad = FramePixels {
            width: 4,
            height: 4,
            bgra: vec![0; 8],
        };
        assert_eq!(codec.encode(&bad), Err(CodecError::InvalidFrame));
    }

    #[test]
    fn raw_codec_rejects_frame_over_wire_limit() {
        let mut codec = RawBgraCodec;
        // 2880x3000x4 ≈ 34.5 MB > 32 MiB 上限。
        let f = frame(2880, 3000);
        assert!(f.byte_len() > MAX_FRAME_BYTES as usize);
        assert!(matches!(codec.encode(&f), Err(CodecError::TooLarge { .. })));
    }

    #[test]
    fn seq_starts_at_one_and_increments_only_on_success() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut n = 0u32;
            let mut handler = |_h: FrameHeader, _p: Vec<u8>| n += 1;
            serve_connection(stream, &mut handler).unwrap();
            n
        });

        let mut pubr = FramePublisher::connect(endpoint_of(addr), Duration::from_secs(2)).unwrap();
        assert_eq!(pubr.seq(), 0);
        let mut codec = RawBgraCodec;
        pubr.publish(WindowId(42), 96, &frame(2, 2), &mut codec)
            .unwrap();
        assert_eq!(pubr.seq(), 1);
        pubr.publish(WindowId(42), 96, &frame(2, 2), &mut codec)
            .unwrap();
        assert_eq!(pubr.seq(), 2);
        assert_eq!(pubr.stats().sent, 2);
        assert_eq!(pubr.stats().bytes, (2 * 2 * 4) * 2);
        drop(pubr);
        assert_eq!(server.join().unwrap(), 2);
    }

    #[test]
    fn published_frames_are_readable_by_frame_reader() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let got: GotFrames = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&got);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut handler = |h: FrameHeader, p: Vec<u8>| sink.lock().unwrap().push((h, p));
            serve_connection(stream, &mut handler).unwrap();
        });

        let mut pubr = FramePublisher::connect(endpoint_of(addr), Duration::from_secs(2)).unwrap();
        let mut codec = RawBgraCodec;
        let f = frame(3, 2);
        pubr.publish(WindowId(7), 96, &f, &mut codec).unwrap();
        drop(pubr);
        server.join().unwrap();

        let g = got.lock().unwrap();
        assert_eq!(g.len(), 1);
        let (h, p) = &g[0];
        assert_eq!(h.window_id, WindowId(7));
        assert_eq!(h.seq, 1);
        assert_eq!(h.cw, 3);
        assert_eq!(h.ch, 2);
        assert_eq!(p, &f.bgra, "对端解出的 payload 必须与原始像素逐字节一致");
    }

    #[test]
    fn codec_failure_does_not_advance_seq() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut n = 0u32;
            let mut handler = |_h: FrameHeader, _p: Vec<u8>| n += 1;
            serve_connection(stream, &mut handler).unwrap();
            n
        });

        let mut pubr = FramePublisher::connect(endpoint_of(addr), Duration::from_secs(2)).unwrap();
        let mut codec = RawBgraCodec;
        let bad = FramePixels {
            width: 4,
            height: 4,
            bgra: vec![0; 8],
        };
        assert!(matches!(
            pubr.publish(WindowId(1), 96, &bad, &mut codec),
            Err(PublishError::Codec(CodecError::InvalidFrame))
        ));
        assert_eq!(pubr.seq(), 0, "编码失败不得占 seq");
        assert_eq!(pubr.stats().dropped_codec, 1);
        // 坏帧之后仍能正常发好帧。
        pubr.publish(WindowId(1), 96, &frame(2, 2), &mut codec)
            .unwrap();
        assert_eq!(pubr.seq(), 1);
        drop(pubr);
        assert_eq!(server.join().unwrap(), 1);
    }

    #[test]
    fn connect_to_closed_port_fails() {
        // 绑定后立刻释放，确保端口无人监听。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        assert!(FramePublisher::connect(endpoint_of(addr), Duration::from_millis(500)).is_err());
    }

    #[test]
    fn publish_frames_stops_when_sender_dropped() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut n = 0u32;
            let mut handler = |_h: FrameHeader, _p: Vec<u8>| n += 1;
            serve_connection(stream, &mut handler).unwrap();
            n
        });

        let (tx, rx): (Sender<FramePixels>, Receiver<FramePixels>) = channel();
        let cfg = PublishConfig {
            endpoint: endpoint_of(addr),
            window_id: WindowId(9),
            dpi: 96,
            min_interval: None,
        };
        let worker = thread::spawn(move || publish_frames(cfg, rx, RawBgraCodec).unwrap());

        for _ in 0..3 {
            tx.send(frame(2, 2)).unwrap();
            // 逐帧投递（WGC 的真实节奏）：给 worker 取走的时间，
            // 避免"丢旧保新"把 3 帧合并成 1 帧——本用例验的是正常收尾。
            thread::sleep(Duration::from_millis(30));
        }
        drop(tx); // 采集端结束
        let stats = worker.join().unwrap();
        assert_eq!(stats.sent, 3, "发送端 drop 前投递的帧都应发出");
        assert_eq!(stats.dropped_stale, 0, "逐帧投递不应产生积压丢弃");
        assert_eq!(server.join().unwrap(), 3);
    }

    #[test]
    fn publish_frames_keeps_latest_when_backlogged() {
        // 一次投递 10 帧再放开：丢旧保新后只应发最新一帧附近，绝不补发全部。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let received: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut handler = |_h: FrameHeader, p: Vec<u8>| sink.lock().unwrap().push(p);
            serve_connection(stream, &mut handler).unwrap();
        });

        let (tx, rx): (Sender<FramePixels>, Receiver<FramePixels>) = channel();
        // 先把帧灌进队列（接收端还没开始取）。
        for i in 0..10u8 {
            tx.send(FramePixels::new(1, 1, vec![i; 4]).unwrap())
                .unwrap();
        }
        let cfg = PublishConfig {
            endpoint: endpoint_of(addr),
            window_id: WindowId(3),
            dpi: 96,
            min_interval: None,
        };
        let worker = thread::spawn(move || publish_frames(cfg, rx, RawBgraCodec).unwrap());
        // 给循环时间把积压清空成"只发最新"。
        thread::sleep(Duration::from_millis(120));
        drop(tx);
        let stats = worker.join().unwrap();
        server.join().unwrap();

        let got = received.lock().unwrap();
        assert!(
            got.len() < 10,
            "积压时不得逐帧补发，实际发出 {} 帧",
            got.len()
        );
        assert_eq!(
            stats.dropped_stale,
            10 - got.len() as u64,
            "被顶掉的帧要计入 dropped_stale"
        );
        assert_eq!(
            got.last().unwrap().as_slice(),
            &[9u8; 4],
            "最后发出的必须是队列里最新的一帧"
        );
    }

    #[test]
    fn rate_limit_paces_instead_of_dropping() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut n = 0u32;
            let mut handler = |_h: FrameHeader, _p: Vec<u8>| n += 1;
            serve_connection(stream, &mut handler).unwrap();
            n
        });

        let (tx, rx): (Sender<FramePixels>, Receiver<FramePixels>) = channel();
        let cfg = PublishConfig {
            endpoint: endpoint_of(addr),
            window_id: WindowId(5),
            dpi: 96,
            // 200ms 一拍：源持续 30ms 一帧，500ms 内应发 3 拍（0 / 200 / 400），
            // 而不是「丢到够间隔为止」——旧实现在 55fps 源上会被量化成 1/3 速率。
            min_interval: Some(Duration::from_millis(200)),
        };
        let worker = thread::spawn(move || publish_frames(cfg, rx, RawBgraCodec).unwrap());
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(500) {
            tx.send(frame(1, 1)).unwrap();
            thread::sleep(Duration::from_millis(30));
        }
        drop(tx);
        let stats = worker.join().unwrap();
        assert!(stats.sent >= 2, "按节拍至少要有两拍，实际 {}", stats.sent);
        assert!(stats.sent <= 4, "不能超过节拍数，实际 {}", stats.sent);
        assert_eq!(stats.dropped_rate, 0, "限速不再丢帧，只对节拍");
        assert!(stats.dropped_stale > 0, "睡眠期间积压的帧要被顶掉");
        assert_eq!(server.join().unwrap(), stats.sent as u32);
    }

    #[test]
    fn jpeg_codec_downscales_and_marks_codec() {
        let mut codec = JpegCodec::new(64, 70);
        let src = frame(128, 64);
        let out = codec.encode(&src).unwrap();
        assert_eq!(
            out.codec,
            PayloadCodec::Jpeg,
            "必须如实标记，否则渲染端会按 cw*ch*4 校验一个几十 KB 的 payload"
        );
        assert_eq!((out.width, out.height), (64, 32), "降采样后的尺寸要进帧头");
        assert_eq!(
            &out.payload[..2],
            &[0xFF, 0xD8],
            "payload 必须是 JPEG 字节流"
        );
        assert!(
            out.payload.len() < src.bgra.len(),
            "JPEG 必须显著小于原始像素"
        );
    }

    #[test]
    fn aimd_respects_tier_ceiling_and_floor() {
        // smooth 档位 ceiling=55：稳定时只能停在 55，不能悄悄升到 90。
        let mut q = 55i16;
        for _ in 0..20 {
            assert_eq!(aimd_adjust(&mut q, 2, 55), 55);
        }
        // 降质可以低于档位，但不低于 40。
        assert_eq!(aimd_adjust(&mut q, -5, 55), 50);
        assert_eq!(aimd_adjust(&mut q, -5, 55), 45);
        assert_eq!(aimd_adjust(&mut q, -5, 55), 40);
        assert_eq!(aimd_adjust(&mut q, -5, 55), 40);
        // balanced / crisp 同样以档位为上限，且能回升到档位。
        let mut q = 60i16;
        assert_eq!(aimd_adjust(&mut q, 2, 70), 62);
        for _ in 0..10 {
            aimd_adjust(&mut q, 2, 70);
        }
        assert_eq!(q, 70);
    }

    #[test]
    fn jpeg_codec_never_upscales() {
        // 源比目标窄：不放大（放大只会让文字发虚、白涨带宽）。
        let mut codec = JpegCodec::new(1920, 70);
        let out = codec.encode(&frame(64, 32)).unwrap();
        assert_eq!((out.width, out.height), (64, 32));
    }

    #[test]
    fn jpeg_codec_reuses_rgb_buffer_and_output_is_identical() {
        let mut codec = JpegCodec::new(64, 70);
        let src = frame(128, 64);
        let first = codec.encode(&src).unwrap();
        let capacity_after_first = codec.rgb.capacity();
        assert_eq!(codec.rgb.len(), 64 * 32 * 3);
        let second = codec.encode(&src).unwrap();
        assert_eq!(
            codec.rgb.capacity(),
            capacity_after_first,
            "第二帧必须复用已有 RGB 缓冲容量，不再重新分配"
        );
        assert_eq!(first.payload, second.payload, "复用缓冲不能改变编码结果");
        assert_eq!(
            codec.rgb.len(),
            64 * 32 * 3,
            "每帧先清空再写，缓冲不能越积越长"
        );
    }

    /// 线上形状：帧头必须是编码后的尺寸 + JPEG 编码标记。
    /// 这两项任何一项写错，渲染端要么把好帧当坏帧丢掉，要么按错尺寸上画布。
    #[test]
    fn published_frame_carries_jpeg_codec_and_scaled_dims() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let got: GotFrames = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&got);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut handler = |h: FrameHeader, p: Vec<u8>| sink.lock().unwrap().push((h, p));
            serve_connection(stream, &mut handler).unwrap();
        });

        let mut pubr = FramePublisher::connect(endpoint_of(addr), Duration::from_secs(2)).unwrap();
        let mut codec = JpegCodec::new(64, 70);
        pubr.publish(WindowId(3), 96, &frame(128, 64), &mut codec)
            .unwrap();
        drop(pubr);
        server.join().unwrap();

        let frames = got.lock().unwrap();
        assert_eq!(frames.len(), 1);
        let (header, payload) = &frames[0];
        assert_eq!(header.codec, PayloadCodec::Jpeg);
        assert_eq!((header.cw, header.ch), (64, 32), "帧头必须写编码后的尺寸");
        assert_eq!(header.payload_len as usize, payload.len());
        assert_eq!(&payload[..2], &[0xFF, 0xD8]);
    }
}
