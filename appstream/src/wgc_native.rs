//! WGC WinRT interop 薄壳（F4/F10 真采集）。
//!
//! ⚠️ 仅在 `#[cfg(all(windows, feature = "wgc-real"))]` 下编译；默认构建不依赖 windows crate。
//! 需 stable 工具链（windows 0.101 rust-version 1.85）；自研 crate 默认 1.84 靠 optional feature 隔离。
//!
//! API 路径按 windows 0.101.0 源码逐项核实：
//! - `D3D11CreateDevice` + BGRA support（Win32）
//! - `RoGetActivationFactory` + `IGraphicsCaptureItemInterop::CreateForWindow`（WinRT 激活）
//! - `CreateDirect3D11DeviceFromDXGIDevice` + `IInspectable::cast::<IDirect3DDevice>()`（device 转换）
//! - `Direct3D11CaptureFramePool::CreateFreeThreaded` + `GraphicsCaptureSession::StartCapture`
//!
//! 激活 class id `"Windows.Graphics.Capture.GraphicsCaptureItem"` 依据：
//! - windows 0.101 源码 `RuntimeName for GraphicsCaptureItem` 常量
//! - C++/WinRT 官方 sample `get_activation_factory<GraphicsCaptureItem, IGraphicsCaptureItemInterop>`
//! - Microsoft WindowsAppSDK discussion #4193（runtime class 以全名传给 RoGetActivationFactory）
//!
//! 真机仍未验收：本模块只保证类型/调用链编译正确，WGC 抓帧需在 GUI 会话现场确认。

#![cfg(all(windows, feature = "wgc-real"))]

use std::sync::mpsc::{Sender, SyncSender};
use std::sync::{Arc, Mutex};

use windows::core::{Interface, Result as WinResult, HRESULT, HSTRING};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::{IDirect3DDevice, IDirect3DSurface};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_B8G8R8X8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::RoGetActivationFactory;

use crate::capture::CaptureConfig;
use crate::frame::{extract_bgra_rows, FramePixels};

/// WGC capture item 的 WinRT runtime class 全名（RoGetActivationFactory 的 activatableclassid）。
pub const CAPTURE_ITEM_ACTIVATION_CLASS: &str = "Windows.Graphics.Capture.GraphicsCaptureItem";

/// WGC 会话最小更新间隔（100ns 单位）：1ms。
///
/// Windows 11 24H2 起 WGC 会话默认 `MinUpdateInterval=16ms`：距上一帧不足 16ms
/// 的合成帧会被系统丢掉。165Hz 屏下一次 vsync 是 6.06ms，16ms 后的第一拍是
/// 18.18ms（3 个刷新周期），于是 60fps 源只剩 55fps——本机实测正是 54~55fps。
/// 把它降到 1ms 后，60fps 源能稳定 60fps，165fps 源也不会被系统量化。
/// 老系统没有 IGraphicsCaptureSession5 接口时 Set 会失败，按"不支持"忽略即可。
pub const MIN_UPDATE_INTERVAL_100NS: i64 = 10_000;

/// COM（MTA）初始化守卫。
///
/// **真机踩过的坑**：未初始化 COM 时 `RoGetActivationFactory` 直接返回
/// `CO_E_NOTINITIALIZED (0x800401F0)`，报错信息是"尚未调用 CoInitialize"。
/// 纯逻辑测试覆盖不到（不走 WinRT），只有真机采集才会暴露。
///
/// `Direct3D11CaptureFramePool::CreateFreeThreaded` 面向 MTA，故选 `COINIT_MULTITHREADED`。
/// Guard 在 Drop 时配对 `CoUninitialize`；**须与创建线程同线程释放**
/// （COM 的初始化计数是线程局部的），这是本 guard 的使用前提。
pub struct ComMtaGuard {
    initialized: bool,
}

impl ComMtaGuard {
    pub fn new() -> WinResult<Self> {
        // 已初始化过时返回 S_FALSE，windows-rs 的 HRESULT::ok() 视为成功——
        // 此时依然要 CoUninitialize 抵消这次引用计数，所以照样标记为已初始化。
        unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
            .ok()?
        };
        Ok(Self { initialized: true })
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// 创建支持 BGRA 的 D3D11 device（WGC 帧池要求 BGRA support）。
/// 跨显卡场景须按目标窗口所在适配器创建（§4.5），本入口仅默认适配器。
pub fn create_capture_device() -> WinResult<ID3D11Device> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.ok_or_else(|| windows::core::Error::from(HRESULT(-2147467259))) // E_FAIL
}

/// Win32 ID3D11Device → WinRT IDirect3DDevice（WGC frame pool 要求后者）。
/// 链路：ID3D11Device → IDXGIDevice（COM cast）→ IInspectable（CreateDirect3D11DeviceFromDXGIDevice）
///       → IDirect3DDevice（WinRT cast）。跨适配器黑屏风险见 §4.5，需真机选对 LUID。
pub fn to_winrt_device(device: &ID3D11Device) -> WinResult<IDirect3DDevice> {
    let dxgi: IDXGIDevice = device.cast()?;
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
    inspectable.cast::<IDirect3DDevice>()
}

/// 从 HWND 创建 WGC capture item。
/// 空 HWND 直接拒绝（不触发 WinRT）；其余走 activation factory → interop → CreateForWindow。
pub fn capture_item_for_window(hwnd: u64) -> WinResult<GraphicsCaptureItem> {
    if hwnd == 0 {
        return Err(windows::core::Error::from(HRESULT(-2147024809))); // E_INVALIDARG
    }
    let interop: IGraphicsCaptureItemInterop =
        unsafe { RoGetActivationFactory(&HSTRING::from(CAPTURE_ITEM_ACTIVATION_CLASS))? };
    // windows 0.101 的 HWND 内部为 *mut c_void（0.62 是 isize），升级后按新版构造。
    unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(HWND(hwnd as *mut core::ffi::c_void)) }
}

/// 建立帧池 + 会话（不启动）。item/device 由调用方提供。
pub fn build_frame_pool_and_session(
    item: &GraphicsCaptureItem,
    device: &IDirect3DDevice,
    config: &CaptureConfig,
) -> WinResult<(Direct3D11CaptureFramePool, GraphicsCaptureSession)> {
    let size = SizeInt32 {
        Width: config.width as i32,
        Height: config.height as i32,
    };
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        config.pool_capacity() as i32,
        size,
    )?;
    let session = pool.CreateCaptureSession(item)?;
    // WGC 默认会在被采集窗口外围画一圈黄色边框（系统隐私提示）。用户要的是
    // 自己选色的高亮框，两套框会打架——必须关掉系统框，由我们自己画。
    // 注意：无 graphicsCapture capability 的普通 Win32 进程上，系统可能忽略该
    // 设置；那种情况下 SetIsBorderRequired 仍返回 Ok，需要真机看框是否消失。
    let _ = session.SetIsBorderRequired(false);
    // 24H2+ 默认 16ms 最小更新间隔会把高刷屏上的帧率量化成 55fps；
    // 老系统没有这个接口会返回 Err，忽略即可（行为与修改前一致）。
    let _ = session.SetMinUpdateInterval(TimeSpan {
        duration: MIN_UPDATE_INTERVAL_100NS,
    });
    Ok((pool, session))
}

/// 启动采集（调用方需先挂 FrameArrived 回调）。
pub fn start_capture(session: &GraphicsCaptureSession) -> WinResult<()> {
    session.StartCapture()
}

/// 帧事件回调句柄：持有注册 token，Drop 时自动去注册（防 session 关闭后回调野指针）。
pub struct FrameArrivedRegistration {
    pool: Direct3D11CaptureFramePool,
    token: i64,
}

impl Drop for FrameArrivedRegistration {
    fn drop(&mut self) {
        // best-effort：去注册失败不 panic（遵 D59 回包纪律）。
        if let Err(e) = self.pool.RemoveFrameArrived(self.token) {
            eprintln!("wgc: RemoveFrameArrived failed: {:?}", e);
        }
    }
}

/// 帧投递目标（FrameArrived 回调线程的出口）。
///
/// 实现方自行决定拥塞策略：无限队列会按 8 MB/帧（1080p BGRA）无界堆积，
/// 所以生产路径应当用 `SyncSender` 的有界队列变体——满了就丢帧，
/// 绝不在帧池回调线程里阻塞（画面实时性优先于完整性）。
pub trait FrameSink: Send + Sync + 'static {
    fn deliver(&self, frame: WinResult<FramePixels>);
}

impl FrameSink for Sender<WinResult<FramePixels>> {
    fn deliver(&self, frame: WinResult<FramePixels>) {
        let _ = self.send(frame);
    }
}

impl FrameSink for SyncSender<WinResult<FramePixels>> {
    fn deliver(&self, frame: WinResult<FramePixels>) {
        // 有界队列满 ⇒ 丢这一帧。丢帧由 `FrameQueue`/发布端统计体现。
        let _ = self.try_send(frame);
    }
}

/// 注册 FrameArrived 回调。回调内 TryGetNextFrame → staging texture 读取 → 紧凑 BGRA 像素
/// 通过 `sink` 送出。队列满时的丢弃策略由 sink 实现决定。
///
/// 注意：`CreateFreeThreaded` 的回调在帧池内部线程触发，闭包必须 Send + Sync + 'static；
/// 这里捕获的 device/context/texture 都是 windows-rs 的 COM 包装（Send + Sync）。
pub fn register_frame_arrived<S: FrameSink>(
    pool: &Direct3D11CaptureFramePool,
    device: &ID3D11Device,
    sink: S,
) -> WinResult<FrameArrivedRegistration> {
    let device_clone = device.clone();
    let pool_clone = pool.clone();
    // staging 纹理与 immediate context 一次创建、按尺寸复用。
    // 之前每帧新建 2MB 纹理，回调线程被 D3D11 创建开销拖到 ~54fps，
    // 即便显示器是 165Hz 也拿不到高刷帧流。
    let reader = Arc::new(FrameReader::new(device_clone.clone())?);
    let handler = TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
        move |_sender, _args| {
            // 每帧必须在回调内 TryGetNextFrame（WGC 帧池队列语义）。
            let frame = match pool_clone.TryGetNextFrame() {
                Ok(f) => f,
                Err(e) => {
                    sink.deliver(Err(e));
                    return Ok(());
                }
            };
            match reader.read(&frame) {
                Ok(pixels) => sink.deliver(Ok(pixels)),
                Err(e) => sink.deliver(Err(e)),
            }
            Ok(())
        },
    );
    let token = pool.FrameArrived(&handler)?;
    Ok(FrameArrivedRegistration {
        pool: pool.clone(),
        token,
    })
}

/// 只接受 8bit/4 字节像素格式（BGRA8 / RGBA8 / BGRX8，含 sRGB）。
/// 其余格式（如 10bit、float）需另行转换，本版 fail-closed。
pub fn is_supported_pixel_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            | DXGI_FORMAT_B8G8R8X8_UNORM
            | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB
            | DXGI_FORMAT_R8G8B8A8_UNORM
            | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
    )
}

/// 按 (宽, 高, 格式) 复用的 staging 纹理。窗口改尺寸时重建一次。
struct StagingEntry {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    texture: ID3D11Texture2D,
}

/// WGC 帧读取器：device/context 与 staging 纹理一次创建、逐帧复用。
///
/// 为什么要复用：旧实现每帧 `CreateTexture2D`（几百 KB~几 MB）+ `GetImmediateContext`，
/// 回调线程被 D3D11 创建开销拖到 ~54fps，即便显示器 165Hz、目标 165fps 也拿不到高刷帧。
/// WGC 回调来自线程池、immediate context 本身非线程安全，所以用 Mutex 串行化。
pub struct FrameReader {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Mutex<Option<StagingEntry>>,
    /// `LONGREL_WGC_STATS=1` 时统计每帧读取耗时，用来区分"WGC 只给 55 帧"
    /// 与"回调处理太慢只来得及 55 帧"。
    stats: bool,
    timing: Mutex<(u64, u64)>,
}

impl FrameReader {
    /// 取 immediate context 失败时返回 `Err`（P1-10）：调用方（worker）据此
    /// 上报采集失败，而不是 panic——panic 会被bridge 记成"采集线程崩溃"，
    /// 随后 5 秒启动超时全是假故障。
    pub fn new(device: ID3D11Device) -> WinResult<Self> {
        let context = unsafe { device.GetImmediateContext()? };
        Ok(Self {
            device,
            context,
            staging: Mutex::new(None),
            stats: std::env::var_os("LONGREL_WGC_STATS").is_some(),
            timing: Mutex::new((0, 0)),
        })
    }

    /// 把一帧的 IDirect3DSurface 读成紧凑 BGRA8 像素。
    ///
    /// 链路：frame.Surface() → IDirect3DSurface → cast ID3D11Texture2D → staging copy
    ///       → Map(READ) → extract_bgra_rows（去 RowPitch padding）→ Unmap。
    pub fn read(&self, frame: &Direct3D11CaptureFrame) -> WinResult<FramePixels> {
        let started = if self.stats {
            Some(std::time::Instant::now())
        } else {
            None
        };
        let surface: IDirect3DSurface = frame.Surface()?;
        // 真机踩过的坑：不能把 WinRT 的 IDirect3DSurface 直接 `cast::<ID3D11Texture2D>()`
        // （实测返回 E_NOINTERFACE 0x80004002）。WGC 的 surface 要经 DXGI 接口访问器
        // 取出底层 D3D11 纹理——`IDirect3DDxgiInterfaceAccess::GetInterface` 才是官方路径。
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };

        // fail-closed①：空纹理 / 只接受 8bit/4 字节像素格式，否则 extract_bgra_rows 的 4 字节假设不成立。
        if desc.Width == 0 || desc.Height == 0 || !is_supported_pixel_format(desc.Format) {
            return Err(windows::core::Error::from(HRESULT(-2147467263))); // E_NOTIMPL
        }
        // fail-closed②：MSAA 源无法 CopyResource 到单采样 staging（需 ResolveSubresource，本版不做）。
        if desc.SampleDesc.Count > 1 {
            return Err(windows::core::Error::from(HRESULT(-2147467263))); // E_NOTIMPL
        }

        let mut guard = self
            .staging
            .lock()
            .map_err(|_| windows::core::Error::from(HRESULT(-2147467259)))?;
        let stale = guard
            .as_ref()
            .map(|e| e.width != desc.Width || e.height != desc.Height || e.format != desc.Format)
            .unwrap_or(true);
        if stale {
            // staging texture：单采样、CPU 可读、无 bind flag。
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut created = None;
            unsafe {
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut created))?
            };
            let created =
                created.ok_or_else(|| windows::core::Error::from(HRESULT(-2147467259)))?;
            *guard = Some(StagingEntry {
                width: desc.Width,
                height: desc.Height,
                format: desc.Format,
                texture: created,
            });
        }
        let staging = &guard.as_ref().unwrap().texture;
        unsafe { self.context.CopyResource(staging, &texture) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?
        };
        let result = (|| {
            if mapped.pData.is_null() {
                return Err(windows::core::Error::from(HRESULT(-2147467259)));
            }
            let row_pitch = mapped.RowPitch as usize;
            // 取 extract_bgra_rows 所需最小长度，不用 row_pitch*height（最后一行的 padding 未必分配）。
            let row_bytes = (desc.Width as usize)
                .checked_mul(4)
                .ok_or_else(|| windows::core::Error::from(HRESULT(-2147467288)))?;
            let len = row_pitch
                .checked_mul(desc.Height as usize - 1)
                .and_then(|v| v.checked_add(row_bytes))
                .ok_or_else(|| windows::core::Error::from(HRESULT(-2147467288)))?; // E_OUTOFMEMORY
            let src = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, len) };
            let bgra = extract_bgra_rows(src, row_pitch, desc.Width, desc.Height)
                .map_err(|_| windows::core::Error::from(HRESULT(-2147467259)))?;
            FramePixels::new(desc.Width, desc.Height, bgra)
                .map_err(|_| windows::core::Error::from(HRESULT(-2147467259)))
        })();
        unsafe { self.context.Unmap(staging, 0) }; // Map 后必须 Unmap，即使上面出错
        if let (Some(t0), Ok(mut stat)) = (started, self.timing.lock()) {
            stat.0 += 1;
            stat.1 += t0.elapsed().as_micros() as u64;
            if stat.0 >= 120 {
                eprintln!(
                    "[wgc] 读帧平均 {:.2}ms（{} 帧）",
                    stat.1 as f64 / stat.0 as f64 / 1000.0,
                    stat.0
                );
                *stat = (0, 0);
            }
        }
        result
    }
}

/// 一次性读取旧入口（仅供离线/测试调用；生产采集路径走 `FrameReader` 复用）。
pub fn read_frame_pixels(
    frame: &Direct3D11CaptureFrame,
    device: &ID3D11Device,
) -> WinResult<FramePixels> {
    FrameReader::new(device.clone())?.read(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_update_interval_is_one_millisecond_in_100ns_units() {
        assert_eq!(MIN_UPDATE_INTERVAL_100NS, 10_000, "1ms = 10000×100ns");
    }

    #[test]
    fn activation_class_id_matches_winrt_runtime_name() {
        // 常量必须与 windows 0.101 RuntimeName for GraphicsCaptureItem 一致（防手误）。
        assert_eq!(
            CAPTURE_ITEM_ACTIVATION_CLASS,
            "Windows.Graphics.Capture.GraphicsCaptureItem"
        );
    }

    #[test]
    fn null_hwnd_is_rejected_before_winrt_call() {
        // 空 HWND 在不调用 WinRT 的情况下被拒绝，纯逻辑可测且不依赖 GUI。
        assert!(capture_item_for_window(0).is_err());
    }

    #[test]
    fn wgc_interop_signatures_are_wired() {
        // 证明本模块在 wgc-real feature 下确实编译进来，且两个 interop 入口已接通。
        let _ = create_capture_device as fn() -> WinResult<ID3D11Device>;
        let _ = to_winrt_device as fn(&ID3D11Device) -> WinResult<IDirect3DDevice>;
        let _ = capture_item_for_window as fn(u64) -> WinResult<GraphicsCaptureItem>;
        let _ = build_frame_pool_and_session
            as fn(
                &GraphicsCaptureItem,
                &IDirect3DDevice,
                &CaptureConfig,
            ) -> WinResult<(Direct3D11CaptureFramePool, GraphicsCaptureSession)>;
        let _ = start_capture as fn(&GraphicsCaptureSession) -> WinResult<()>;
        let _ = register_frame_arrived::<Sender<WinResult<FramePixels>>>
            as fn(
                &Direct3D11CaptureFramePool,
                &ID3D11Device,
                Sender<WinResult<FramePixels>>,
            ) -> WinResult<FrameArrivedRegistration>;
        let _ = register_frame_arrived::<SyncSender<WinResult<FramePixels>>>
            as fn(
                &Direct3D11CaptureFramePool,
                &ID3D11Device,
                SyncSender<WinResult<FramePixels>>,
            ) -> WinResult<FrameArrivedRegistration>;
        let _ = read_frame_pixels
            as fn(&Direct3D11CaptureFrame, &ID3D11Device) -> WinResult<FramePixels>;
    }

    #[test]
    fn pixel_format_gate_accepts_8bit_bgra_rgba_bgrx() {
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            DXGI_FORMAT_B8G8R8X8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM_SRGB,
            DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        };
        for f in [
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            DXGI_FORMAT_B8G8R8X8_UNORM,
            DXGI_FORMAT_B8G8R8X8_UNORM_SRGB,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        ] {
            assert!(is_supported_pixel_format(f), "{:?} 应被接受", f);
        }
        // 非 8bit/4 字节格式必须 fail-closed。
        assert!(!is_supported_pixel_format(DXGI_FORMAT_R16G16B16A16_FLOAT));
        assert!(!is_supported_pixel_format(DXGI_FORMAT(0))); // DXGI_FORMAT_UNKNOWN
    }
}
