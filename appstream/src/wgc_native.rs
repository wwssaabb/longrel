//! WGC WinRT interop 薄壳（F4/F10 真采集，阶段性骨架）。
//!
//! ⚠️ 仅在 `#[cfg(all(windows, feature = "wgc-real"))]` 下编译；默认构建不依赖 windows crate。
//! 必须用 stable 工具链（1.100+）编译本 feature——workspace 自研 crate 默认 1.84，
//! windows 0.62 传递依赖含 edition2024，故分段工具链（与 launcher 一致）。
//!
//! 已按 windows 0.62.2 源码核实并可编译验证的 API：
//! - `D3D11CreateDevice` + `D3D11_CREATE_DEVICE_BGRA_SUPPORT`（Win32）
//! - `Direct3D11CaptureFramePool::CreateFreeThreaded`（Graphics/Capture）
//! - `GraphicsCaptureSession::StartCapture`
//!
//! **未解决（如实标注，fail-closed）**：
//! 1. `IGraphicsCaptureItemInterop` 的获取：windows 0.62.2 公开 API 未重导出
//!    `RoGetActivationFactory`；C++/WinRT 的 `get_activation_factory<>()` 无等价公开入口。
//! 2. Win32 `ID3D11Device` → WinRT `IDirect3DDevice` 转换：需
//!    `CreateDirect3D11DeviceFromDXGIDevice` 链式 interop，且跨适配器黑屏（§4.5）
//!    需真机选对 LUID。
//! 两项均不得冒充可用，入口返回 E_NOTIMPL；真机接入时须解决后替换。

#![cfg(all(windows, feature = "wgc-real"))]

use windows::Graphics::SizeInt32;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureSession};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::core::{HRESULT, Result as WinResult};

use crate::capture::CaptureConfig;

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

/// Win32 ID3D11Device → WinRT IDirect3DDevice —— **当前未实现，fail-closed**。
/// 真机接入须用 CreateDirect3D11DeviceFromDXGIDevice 链式转换（见模块头说明 2）。
pub fn to_winrt_device(_device: &ID3D11Device) -> WinResult<IDirect3DDevice> {
    Err(windows::core::Error::from(HRESULT(-2147467263))) // E_NOTIMPL
}

/// 从 HWND 创建 WGC capture item —— **当前未实现，fail-closed**。
/// 见模块头说明 1：缺 interop activation factory 公开入口。
pub fn capture_item_for_window(
    _hwnd: u64,
) -> WinResult<windows::Graphics::Capture::GraphicsCaptureItem> {
    Err(windows::core::Error::from(HRESULT(-2147467263))) // E_NOTIMPL
}

/// 建立帧池 + 会话（不启动）。item/device 由调用方提供，绕过未解决的两个 interop 入口。
pub fn build_frame_pool_and_session(
    item: &windows::Graphics::Capture::GraphicsCaptureItem,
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
    fn wgc_feature_compiles_and_unresolved_interops_fail_closed() {
        // 证明本模块在 wgc-real feature 下确实编译进来，两个缺口 fail-closed。
        let cfg = crate::capture::CaptureConfig {
            width: 800, height: 600, monitor_hz: 60, config_fps_cap: 30, buffer_seconds: 2,
        };
        assert!(cfg.valid());
        assert!(capture_item_for_window(1).is_err(), "interop 缺口必须 fail-closed");
        let _ = create_capture_device as fn() -> WinResult<ID3D11Device>;
        let _ = build_frame_pool_and_session
            as fn(&windows::Graphics::Capture::GraphicsCaptureItem, &IDirect3DDevice, &CaptureConfig)
                -> WinResult<(Direct3D11CaptureFramePool, GraphicsCaptureSession)>;
    }
}
