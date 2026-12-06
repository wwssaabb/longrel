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

use windows::core::{HRESULT, HSTRING, Interface, Result as WinResult};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::RoGetActivationFactory;

use crate::capture::CaptureConfig;

/// WGC capture item 的 WinRT runtime class 全名（RoGetActivationFactory 的 activatableclassid）。
pub const CAPTURE_ITEM_ACTIVATION_CLASS: &str = "Windows.Graphics.Capture.GraphicsCaptureItem";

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
    unsafe {
        interop.CreateForWindow::<GraphicsCaptureItem>(HWND(hwnd as *mut core::ffi::c_void))
    }
}

/// 建立帧池 + 会话（不启动）。item/device 由调用方提供。
pub fn build_frame_pool_and_session(
    item: &GraphicsCaptureItem,
    device: &IDirect3DDevice,
    config: &CaptureConfig,
) -> WinResult<(Direct3D11CaptureFramePool, GraphicsCaptureSession)> {
    let size = SizeInt32 { Width: config.width as i32, Height: config.height as i32 };
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        config.pool_capacity() as i32,
        size,
    )?;
    let session = pool.CreateCaptureSession(item)?;
    Ok((pool, session))
}

/// 启动采集（调用方需先挂 FrameArrived 回调）。
pub fn start_capture(session: &GraphicsCaptureSession) -> WinResult<()> {
    session.StartCapture()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_class_id_matches_winrt_runtime_name() {
        // 常量必须与 windows 0.101 RuntimeName for GraphicsCaptureItem 一致（防手误）。
        assert_eq!(CAPTURE_ITEM_ACTIVATION_CLASS, "Windows.Graphics.Capture.GraphicsCaptureItem");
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
            as fn(&GraphicsCaptureItem, &IDirect3DDevice, &CaptureConfig)
                -> WinResult<(Direct3D11CaptureFramePool, GraphicsCaptureSession)>;
        let _ = start_capture as fn(&GraphicsCaptureSession) -> WinResult<()>;
    }
}
