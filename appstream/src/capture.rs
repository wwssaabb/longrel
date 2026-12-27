//! F4/F10 WGC 采集（Windows Graphics Capture）。
//!
//! 分层：
//! - 纯逻辑层（本文件前半）：采集会话状态机、帧池参数、错误分类——零 Win32 依赖，可离线 TDD。
//! - `#[cfg(windows)]` 薄壳（后半）：unsafe WinRT interop，按 windows 0.62.2 源码核实的签名实现。
//!
//! 前置：设计 §4.5 跨适配器黑屏 → 采集设备必须建在目标窗口所在适配器；
//! F12 纠偏 → appstream 独立进程声明 PerMonitorV2（不改 RustDesk vendor）。

use crate::capture_policy::{frame_pool_capacity, frame_rate_cap};

/// 采集会话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureState {
    /// 未开始。
    Idle,
    /// 已 attach，WGC 采集中。
    Capturing,
    /// 目标最小化，保持采集（SW_SHOWNOACTIVATE 已执行）。
    HeldMinimized,
    /// 已 detach。
    Stopped,
}

/// 采集参数（由显示拓扑与目标窗口计算）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureConfig {
    pub width: u32,
    pub height: u32,
    pub monitor_hz: u32,
    pub config_fps_cap: u32,
    pub buffer_seconds: u32,
}

impl CaptureConfig {
    /// 帧率上限（设计 §2.1：显示器刷新率，非应用渲染帧率）。
    pub fn fps(&self) -> u32 {
        frame_rate_cap(self.monitor_hz, self.config_fps_cap)
    }

    /// 帧池容量（固定抖动缓冲，见 `capture_policy::frame_pool_capacity`）。
    /// P2-36：不再用 `fps × buffer_seconds`（真实参数下恒被钳成上限）。
    pub fn pool_capacity(&self) -> u32 {
        frame_pool_capacity()
    }

    /// 参数合法性：尺寸非零、帧池容量 ≥ 2。
    pub fn valid(&self) -> bool {
        self.width > 0 && self.height > 0 && self.pool_capacity() >= 2
    }
}

/// WGC 失败分类（供 UI 与 fallback 决策）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureError {
    /// 目标窗口句柄无效 / 已销毁。
    InvalidWindow,
    /// 独占全屏：WGC 抓不到，应 detach 并提示切 RemoteFull（§4.4）。
    ExclusiveFullscreen,
    /// 目标最小化且未执行保持策略。
    MinimizedNoHold,
    /// 跨适配器 / DXGI 初始化失败（§4.5）。
    AdapterFailure,
    /// 其他 WinRT 错误。
    Other,
}

/// 采集会话状态机（纯逻辑；真正的 WinRT 调用由 `CaptureSession` 薄壳执行）。
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureSession {
    pub state: CaptureState,
    pub config: Option<CaptureConfig>,
}

impl Default for CaptureSession {
    fn default() -> Self {
        Self {
            state: CaptureState::Idle,
            config: None,
        }
    }
}

impl CaptureSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开始采集：配置非法 → 拒绝且零副作用。
    pub fn start(&mut self, config: CaptureConfig) -> Result<CaptureState, CaptureError> {
        if !config.valid() {
            return Err(CaptureError::Other);
        }
        if self.state == CaptureState::Capturing || self.state == CaptureState::HeldMinimized {
            return Err(CaptureError::Other);
        }
        self.config = Some(config);
        self.state = CaptureState::Capturing;
        Ok(self.state)
    }

    /// 目标进入独占全屏 → 失败并要求 detach。
    pub fn on_exclusive_fullscreen(&mut self) -> CaptureError {
        self.state = CaptureState::Stopped;
        self.config = None;
        CaptureError::ExclusiveFullscreen
    }

    /// 最小化保持 / 恢复（配合 F11 BoundaryMachine 的 effect）。
    pub fn on_minimized(&mut self, is_minimized: bool) -> Result<CaptureState, CaptureError> {
        if self.state == CaptureState::Idle || self.state == CaptureState::Stopped {
            return Err(CaptureError::Other);
        }
        if is_minimized {
            self.state = CaptureState::HeldMinimized;
        } else if self.state == CaptureState::HeldMinimized {
            self.state = CaptureState::Capturing;
        }
        Ok(self.state)
    }

    /// 停止采集。
    pub fn stop(&mut self) -> CaptureState {
        self.state = CaptureState::Stopped;
        self.config = None;
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_policy::MAX_FRAME_POOL_FRAMES;

    fn cfg() -> CaptureConfig {
        CaptureConfig {
            width: 1920,
            height: 1080,
            monitor_hz: 60,
            config_fps_cap: 30,
            buffer_seconds: 2,
        }
    }

    #[test]
    fn config_derives_fps_and_pool() {
        let c = cfg();
        assert_eq!(c.fps(), 30);
        // 帧池容量被钳在 MAX_FRAME_POOL_FRAMES：高刷屏按 fps×秒会触发 WGC E_INVALIDARG
        assert_eq!(c.pool_capacity(), 8);
        assert!(c.valid());
    }

    #[test]
    fn high_refresh_config_uses_detected_fps_without_enlarging_pool() {
        let c = CaptureConfig {
            width: 1280,
            height: 720,
            monitor_hz: 165,
            config_fps_cap: 240,
            buffer_seconds: 2,
        };
        assert_eq!(c.fps(), 165, "165Hz 屏不应被 60fps 天花板压住");
        assert_eq!(c.pool_capacity(), MAX_FRAME_POOL_FRAMES);
        assert!(c.valid());
    }

    #[test]
    fn invalid_config_rejected_without_side_effect() {
        let mut s = CaptureSession::new();
        let bad = CaptureConfig { width: 0, ..cfg() };
        assert_eq!(s.start(bad).err(), Some(CaptureError::Other));
        assert_eq!(s.state, CaptureState::Idle);
        assert!(s.config.is_none());
    }

    #[test]
    fn start_capturing_then_minimize_hold_and_restore() {
        let mut s = CaptureSession::new();
        assert_eq!(s.start(cfg()).unwrap(), CaptureState::Capturing);
        assert_eq!(s.on_minimized(true).unwrap(), CaptureState::HeldMinimized);
        assert_eq!(s.on_minimized(false).unwrap(), CaptureState::Capturing);
    }

    #[test]
    fn double_start_rejected() {
        let mut s = CaptureSession::new();
        s.start(cfg()).unwrap();
        assert_eq!(s.start(cfg()).err(), Some(CaptureError::Other));
    }

    #[test]
    fn exclusive_fullscreen_stops_and_clears_config() {
        let mut s = CaptureSession::new();
        s.start(cfg()).unwrap();
        assert_eq!(
            s.on_exclusive_fullscreen(),
            CaptureError::ExclusiveFullscreen
        );
        assert_eq!(s.state, CaptureState::Stopped);
        assert!(s.config.is_none());
        // 停止后最小化事件不再改状态
        assert_eq!(s.on_minimized(true).err(), Some(CaptureError::Other));
    }

    #[test]
    fn stop_is_idempotent() {
        let mut s = CaptureSession::new();
        s.start(cfg()).unwrap();
        assert_eq!(s.stop(), CaptureState::Stopped);
        assert_eq!(s.stop(), CaptureState::Stopped);
    }

    #[test]
    fn minimized_before_start_is_rejected() {
        let mut s = CaptureSession::new();
        assert_eq!(s.on_minimized(true).err(), Some(CaptureError::Other));
    }
}
