//! 本机采集的**关闭版**：未启用 `local-capture` feature 时用它占位。
//!
//! 存在的意义是让 `bridge/src/lib.rs` 里的调用点只有一份写法：默认（1.84 纯逻辑
//! 工具链、以及不抓画面的部署）编译这一版，`available()` 恒为 false，挂载流程
//! 与 F7 之前完全一致——不假装能采集，也不拦着挂载。
//!
//! 真正的实现见 `local_capture.rs`（需 stable + `--features local-capture`）。

use kvm_appstream::{FrameEndpoint, WindowId};

/// 占位槽位：永远"不可用"。
pub struct LocalCapture {
    _uplink: Option<FrameEndpoint>,
}

impl LocalCapture {
    pub fn new(uplink: Option<FrameEndpoint>) -> Self {
        Self { _uplink: uplink }
    }

    pub fn available(&self) -> bool {
        false
    }

    pub fn window(&self) -> Option<WindowId> {
        None
    }

    pub fn begin(&self, _window: WindowId) -> Result<(), String> {
        Err("本版本未编译本机采集（需 --features local-capture）".to_string())
    }

    pub fn end(&self, _window: WindowId) -> Option<WindowId> {
        None
    }

    pub fn shutdown(&self) {}

    /// 高亮框颜色：本版本不采集画面，收下即可（保持与真实现同签名）。
    pub fn set_border(&self, _hex: &str) -> Result<(), String> {
        Err("本版本未编译本机采集，无法设置画面高亮框".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认构建必须如实说自己不能采集，而不是让挂载流程误以为在采。
    #[test]
    fn default_build_reports_capture_unavailable() {
        let cap = LocalCapture::new(Some(FrameEndpoint::loopback()));
        assert!(!cap.available());
        assert!(cap.begin(WindowId(1)).is_err());
        assert_eq!(cap.end(WindowId(1)), None);
    }
}
