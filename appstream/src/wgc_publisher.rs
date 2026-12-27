//! WGC 采集 → 帧通道发布的一体化接线（F5 帧源的运行时部分）。
//!
//! ⚠️ 仅在 `#[cfg(all(windows, feature = "wgc-real"))]` 下编译，需 stable 1.85+。
//!
//! 分工：
//! - `wgc_native`：WinRT/D3D11 裸调用（item / frame pool / 回调 / 纹理读取）；
//! - `frame_publisher`：编码 + TCP 推帧（纯逻辑，默认工具链可测）；
//! - 本模块只做**编排**：按 hwnd 取真实尺寸与 DPI → 建采集 → 起发布线程 → Drop 时收尾。
//!
//! 关键取舍：
//! - 帧池尺寸用 **DWM 视觉边界的实测宽高**，不用调用方猜的值（猜错会抓成裁剪画面）。
//! - 回调 → 发布走**有界队列**（容量 2）：采集比网络快时丢帧，而不是把 8 MB/帧
//!   的 BGRA 堆进内存把进程撑爆。
//! - 建连失败如实返回错误，不静默重试——bridge 没起就应当看得见。

#![cfg(all(windows, feature = "wgc-real"))]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::capture::CaptureConfig;
use crate::enum_windows_win::window_framing;
use crate::frame::FramePixels;
use crate::frame_endpoint::FrameEndpoint;
use crate::frame_publisher::{
    publish_frames, EncodeConfig, JpegCodec, PublishConfig, PublisherStats,
};
use crate::wgc_native::{
    build_frame_pool_and_session, capture_item_for_window, create_capture_device,
    register_frame_arrived, start_capture, to_winrt_device, ComMtaGuard, FrameArrivedRegistration,
    FrameSink,
};

/// 有界帧队列容量：`当前帧 + 一帧缓冲`。再多也只会被发布端"丢旧保新"，
/// 白白占内存，所以从源头就限死。
pub const FRAME_QUEUE_CAPACITY: usize = 2;

/// 发布线程的最终结局（供验收与排障读取）。
pub type PublisherOutcome = Result<PublisherStats, String>;

/// 把 WGC 回调的 `WinResult<FramePixels>` 桥接到纯逻辑发布器。
///
/// - 成功帧进有界队列；队列满即丢（采集快于网络时的正常丢弃）。
/// - 采集错误只计数、不投递——发布器不关心 WinRT 错误类型，错误计数单独暴露，
///   避免把 windows crate 类型渗进可离线测试的纯逻辑模块。
/// 帧池尺寸跟随器。
///
/// 为什么必须有：`Direct3D11CaptureFramePool` 的尺寸**在创建时就固定**，窗口尺寸
/// 变化后 WGC 不会自动跟上。实测（2026-12-07）：窗口从 1270×743 缩到 620×400、
/// 再放大到 1180×700，采集出来的帧尺寸始终是 1270×743，画面表现为「只有一部分
/// 是有效内容，其余是显存残影（光绘图集之类的脏数据）」。
/// 官方要求尺寸变化时调用 `Recreate`，否则行为未定义。
///
/// 这里在每帧回调里比对帧尺寸与池尺寸，不一致就重建池并继续。重建会丢掉
/// 池内未取走的帧（1–2 帧），比持续输出错乱画面划算得多。
struct ResizeCtl {
    pool: Direct3D11CaptureFramePool,
    device: IDirect3DDevice,
    capacity: i32,
    /// 当前池尺寸（Recreate 成功后更新）。
    size: Mutex<(i32, i32)>,
    /// 上一次"看到"的新尺寸：连续两次相同即认为用户停手了。
    pending: Mutex<Option<(i32, i32)>>,
    /// 上一次重建的时间，用于拖拽期间的限速。
    last_rebuild: Mutex<Instant>,
    /// 重建次数（诊断）。
    rebuilds: AtomicU64,
    /// 因拖拽被推迟的帧数（诊断）：这些帧不发送，画面保持上一帧。
    deferred: AtomicU64,
}

/// 拖拽改尺寸时的最小重建间隔。
///
/// 为什么要有冷却：一次 Recreate 会重新分配几张 W×H×4 的纹理，用户按住边框
/// 拖时每帧尺寸都在变，逐帧重建等于每 16ms 重分配十几 MB。
const RESIZE_COOLDOWN: Duration = Duration::from_millis(200);

/// 一帧与帧池尺寸比对的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeOutcome {
    /// 尺寸一致，这一帧可以直接发。
    Match,
    /// 刚重建过帧池，这一帧作废（池内旧纹理已失效）。
    Rebuilt,
    /// 尺寸仍在变（拖拽中），本帧丢弃、画面保持上一帧，稍后再重建。
    Deferred,
}

// SAFETY: `CreateFreeThreaded` 返回的帧池是 agile 对象（不绑 apartment），
// WinRT device 同样 agile；这里只对它做引用计数与 `Recreate`，
// 不跨 apartment 传递任何 apartment-bound 状态。WGC 的 FrameArrived 回调
// 本身就在自由线程池里跑，官方示例同样在回调内操作帧池。
unsafe impl Send for ResizeCtl {}
unsafe impl Sync for ResizeCtl {}

impl ResizeCtl {
    /// 尺寸变化则重建帧池。
    ///
    /// 判定顺序（改动前先读）：
    /// 1. 与池尺寸相差 ≤1px：直接放行，并清掉"待定尺寸"；
    /// 2. 本次尺寸与上次看到的一样 ⇒ 用户停手了，立即重建；
    /// 3. 否则可能是拖拽中：距上次重建 ≥ `RESIZE_COOLDOWN` 才重建，
    ///    不到冷却就丢掉这一帧（宁可画面顿一下，也不每 16ms 重分配纹理）。
    ///
    /// 这里**不能**用"连续重建 N 次就彻底放弃"的做法——2026-12-07 真机踩过：
    /// 拖边框时每帧尺寸都变，连续计数到 5 后永久拒绝重建，采集从此卡在旧尺寸、
    /// 不再出帧，用户看到的就是"画面冻住"。限速冷却没有这个死角。
    fn sync_size(&self, w: i32, h: i32) -> ResizeOutcome {
        if w <= 0 || h <= 0 {
            return ResizeOutcome::Deferred;
        }
        let mut cur = match self.size.lock() {
            Ok(g) => g,
            Err(_) => return ResizeOutcome::Match,
        };
        // 容忍 1px：DWM 边界与 WGC item 尺寸偶有 1px 差，不值得为它重建。
        if (cur.0 - w).abs() <= 1 && (cur.1 - h).abs() <= 1 {
            if let Ok(mut p) = self.pending.lock() {
                *p = None;
            }
            return ResizeOutcome::Match;
        }

        let stable = match self.pending.lock() {
            Ok(mut p) => {
                let same = *p == Some((w, h));
                *p = Some((w, h));
                same
            }
            Err(_) => false,
        };
        let cooled = match self.last_rebuild.lock() {
            Ok(t) => t.elapsed() >= RESIZE_COOLDOWN,
            Err(_) => true,
        };
        if !stable && !cooled {
            self.deferred.fetch_add(1, Ordering::Relaxed);
            return ResizeOutcome::Deferred;
        }

        // windows 0.101 的 Recreate 是 safe 方法，不需要 unsafe 块。
        let result = self.pool.Recreate(
            &self.device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            self.capacity,
            SizeInt32 {
                Width: w,
                Height: h,
            },
        );
        match result {
            Ok(()) => {
                *cur = (w, h);
                // 清掉待定尺寸：否则下一帧同尺寸会被判成"稳定"而再重建一次。
                if let Ok(mut p) = self.pending.lock() {
                    *p = None;
                }
                if let Ok(mut t) = self.last_rebuild.lock() {
                    *t = Instant::now();
                }
                self.rebuilds.fetch_add(1, Ordering::Relaxed);
                ResizeOutcome::Rebuilt
            }
            Err(_) => {
                self.deferred.fetch_add(1, Ordering::Relaxed);
                ResizeOutcome::Deferred
            }
        }
    }
}

struct PublisherSink {
    tx: SyncSender<FramePixels>,
    queue_full: Arc<AtomicU64>,
    capture_errors: Arc<AtomicU64>,
    /// 首个采集错误的文本。计数只能说明"有问题"，排障还需要哪一类错误。
    first_error: Arc<Mutex<Option<String>>>,
    /// 帧池尺寸跟随器（窗口被拖动/最大化后不重建就会输出错乱画面）。
    resize: Arc<ResizeCtl>,
    /// 目标窗口 HWND：帧尺寸不能用来判断窗口是否变化——WGC 的 frame surface
    /// 就是池里的纹理，永远等于池尺寸，所以必须直接问窗口。
    window: u64,
}

impl FrameSink for PublisherSink {
    fn deliver(&self, frame: windows::core::Result<FramePixels>) {
        match frame {
            Ok(pixels) => {
                // 先对齐帧池尺寸：池尺寸固定，窗口改了大小而池不重建时，
                // WGC 仍按旧池尺寸出帧——窗口变小则画面只占左上，其余是显存残影。
                // 帧尺寸本身恒等于池尺寸，所以这里问窗口，不靠 pixels 判断。
                if let Some((rect, _)) = window_framing(self.window) {
                    match self.resize.sync_size(rect.w as i32, rect.h as i32) {
                        // 重建后池内旧帧作废；拖拽中被推迟的帧同样不发。
                        // 两者都保持上一帧画面，等尺寸稳定后的新帧。
                        ResizeOutcome::Rebuilt | ResizeOutcome::Deferred => return,
                        ResizeOutcome::Match => {}
                    }
                }
                dump_frames(&pixels);
                if self.tx.try_send(pixels).is_err() {
                    self.queue_full.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(e) => {
                self.capture_errors.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut slot) = self.first_error.lock() {
                    if slot.is_none() {
                        *slot = Some(format!("{}", e));
                    }
                }
            }
        }
    }
}

/// 排障转储配置（P2-13）：环境变量只在首次用到时读一次并缓存。
/// 旧实现在每帧回调里 `env::var` + 分配 String（60–165fps 的稳定开销）。
fn dump_config() -> &'static Option<(String, u64)> {
    use std::sync::OnceLock;
    static CFG: OnceLock<Option<(String, u64)>> = OnceLock::new();
    CFG.get_or_init(|| {
        let path = std::env::var("LONGREL_DUMP_BGRA").ok()?;
        if path.trim().is_empty() {
            return None;
        }
        let count: u64 = std::env::var("LONGREL_DUMP_BGRA_COUNT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1)
            .max(1);
        Some((path, count))
    })
}

/// 排障用：把**采集到的原始 BGRA**落到文件，供离线核对
/// 「采集端出来的像素本身对不对」，从而把问题定位在采集还是渲染。
///
/// 只在设置了 `LONGREL_DUMP_BGRA=<路径>` 时动作：第一帧写 `<路径>`，
/// 后续帧写 `<路径>.<序号>`；`LONGREL_DUMP_BGRA_COUNT` 控制最多落几帧（默认 1）。
/// 为什么要多帧：首帧干净不代表后续帧干净——帧池纹理复用后若没被完整更新，
/// 会出现「前几帧正常、后面某些帧带残留」的形态，单帧采样看不出来。
/// 路径旁边的 `<路径>.txt` 写宽高。正常运行时零副作用（配置缓存后每帧只查一次静态）。
fn dump_frames(frame: &FramePixels) {
    use std::sync::atomic::AtomicU64;
    static DUMPED: AtomicU64 = AtomicU64::new(0);
    let Some((path, count)) = dump_config().as_ref() else {
        return;
    };
    let count = *count;
    let n = DUMPED.fetch_add(1, Ordering::SeqCst);
    if n >= count {
        return;
    }
    let target = if n == 0 {
        path.clone()
    } else {
        format!("{}.{}", path, n)
    };
    let _ = std::fs::write(
        format!("{}.txt", path),
        format!("{}x{}\n", frame.width, frame.height),
    );
    let _ = std::fs::write(&target, &frame.bgra);
}

/// 采集发布器句柄。Drop 时自动停采集、断开队列、回收发布线程。
///
/// `device` / `pool` 在本模块内没有读取点，但**必须持有**：帧池回调与纹理读取
/// 依赖它们的生命周期，提前释放会导致回调里拿到悬空 COM 对象。
#[allow(dead_code)]
pub struct CapturePublisher {
    device: ID3D11Device,
    pool: Direct3D11CaptureFramePool,
    registration: Option<FrameArrivedRegistration>,
    session: Option<GraphicsCaptureSession>,
    worker: Option<JoinHandle<()>>,
    outcome: Arc<Mutex<Option<PublisherOutcome>>>,
    /// 目标窗口与实测尺寸，便于日志核对。
    window_id: u64,
    size: (u32, u32),
    dpi: u32,
    /// 队列满被丢弃的帧数（采集快于网络）。
    queue_full: Arc<AtomicU64>,
    /// WGC 回调报错的次数（纹理读取/取帧失败）。
    capture_errors: Arc<AtomicU64>,
    /// 首个采集错误文本（排障用）。
    first_error: Arc<Mutex<Option<String>>>,
    /// COM(MTA) 初始化守卫。**声明在最后**，保证先释放所有 COM 对象再 CoUninitialize；
    /// 且必须与 `start()` 在同一个线程里 drop（COM 计数是线程局部的）。
    _com: ComMtaGuard,
}

impl CapturePublisher {
    pub fn window_id(&self) -> u64 {
        self.window_id
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    /// 采集端侧丢弃统计：(队列满丢弃, 采集回调错误)。
    pub fn capture_drops(&self) -> (u64, u64) {
        (
            self.queue_full.load(Ordering::Relaxed),
            self.capture_errors.load(Ordering::Relaxed),
        )
    }

    /// 首个采集错误文本（无错误时为 None）。
    pub fn first_capture_error(&self) -> Option<String> {
        self.first_error.lock().ok().and_then(|g| g.clone())
    }

    /// 显式收尾并取回发布统计（验收用）。等价于 drop，但能拿到数字。
    pub fn stop(mut self) -> Option<PublisherOutcome> {
        self.shutdown();
        self.outcome.lock().ok().and_then(|mut g| g.take())
    }

    fn shutdown(&mut self) {
        // 顺序要紧：先去注册（闭包释放 ⇒ 发送端 drop ⇒ 发布线程 recv 返回 Err），
        // 再停会话，最后 join——否则 join 会一直阻塞在 recv 上。
        if let Some(reg) = self.registration.take() {
            drop(reg);
        }
        if let Some(session) = self.session.take() {
            drop(session);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for CapturePublisher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 对 `window_id`（HWND）启动采集并推到 `endpoint`。
///
/// `cfg` 只提供帧率上限与缓冲秒数；宽高与 DPI 一律以窗口实测为准。
pub fn start(
    window_id: u64,
    cfg: CaptureConfig,
    endpoint: FrameEndpoint,
    encode: EncodeConfig,
) -> Result<CapturePublisher, String> {
    let (rect, dpi) =
        window_framing(window_id).ok_or_else(|| format!("窗口 {} 不存在或尺寸为 0", window_id))?;

    // WGC 的 WinRT 激活要求当前线程已初始化 COM；漏了会得到 0x800401F0。
    let com = ComMtaGuard::new().map_err(|e| format!("COM(MTA) 初始化失败: {}", e))?;

    let mut config = cfg;
    config.width = rect.w;
    config.height = rect.h;
    if !config.valid() {
        return Err(format!(
            "采集参数非法：{}x{} / {:?}",
            config.width, config.height, config
        ));
    }

    let device = create_capture_device().map_err(|e| format!("D3D11 device 创建失败: {}", e))?;
    let winrt_device =
        to_winrt_device(&device).map_err(|e| format!("WinRT device 转换失败: {}", e))?;
    let item =
        capture_item_for_window(window_id).map_err(|e| format!("创建 capture item 失败: {}", e))?;

    let (pool, session) = build_frame_pool_and_session(&item, &winrt_device, &config)
        .map_err(|e| format!("帧池/会话创建失败: {}", e))?;

    let (tx, rx) = sync_channel::<FramePixels>(FRAME_QUEUE_CAPACITY);
    let queue_full = Arc::new(AtomicU64::new(0));
    let capture_errors = Arc::new(AtomicU64::new(0));
    let first_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    // 帧池尺寸跟随：以创建时的实测宽高为初值，之后每帧比对并在变化时重建。
    let resize = Arc::new(ResizeCtl {
        pool: pool.clone(),
        device: winrt_device.clone(),
        capacity: config.pool_capacity() as i32,
        size: Mutex::new((config.width as i32, config.height as i32)),
        pending: Mutex::new(None),
        last_rebuild: Mutex::new(Instant::now()),
        rebuilds: AtomicU64::new(0),
        deferred: AtomicU64::new(0),
    });
    let sink = PublisherSink {
        tx,
        queue_full: Arc::clone(&queue_full),
        capture_errors: Arc::clone(&capture_errors),
        first_error: Arc::clone(&first_error),
        resize: Arc::clone(&resize),
        window: window_id,
    };
    let registration = register_frame_arrived(&pool, &device, sink)
        .map_err(|e| format!("FrameArrived 注册失败: {}", e))?;

    // 限速按实测 DPI 与显示器刷新率折算；`cfg` 里的 fps 已含配置上限。
    let interval = Duration::from_secs_f64(1.0 / config.fps() as f64);
    let publish_cfg = PublishConfig {
        endpoint,
        window_id: kvm_mapping::WindowId(window_id),
        dpi,
        min_interval: Some(interval),
    };

    let outcome: Arc<Mutex<Option<PublisherOutcome>>> = Arc::new(Mutex::new(None));
    let sink_outcome = Arc::clone(&outcome);
    let worker = thread::spawn(move || {
        let codec = match encode.border {
            Some(border) => JpegCodec::with_border(encode.max_width, encode.quality, border),
            None => JpegCodec::new(encode.max_width, encode.quality),
        };
        let result =
            publish_frames(publish_cfg, rx, codec).map_err(|e| format!("帧通道发布失败: {}", e));
        if let Ok(mut slot) = sink_outcome.lock() {
            *slot = Some(result);
        }
    });

    start_capture(&session).map_err(|e| format!("StartCapture 失败: {}", e))?;

    Ok(CapturePublisher {
        device,
        pool,
        registration: Some(registration),
        session: Some(session),
        worker: Some(worker),
        outcome,
        window_id,
        size: (rect.w, rect.h),
        dpi,
        queue_full,
        capture_errors,
        first_error,
        _com: com,
    })
}
