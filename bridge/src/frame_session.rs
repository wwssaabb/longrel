//! F6 运行时：attach 流程与帧通道的接线（纯逻辑，1.84 可编译）。
//!
//! `app_attach` 的 `ProtocolEffect::Attach` 落到本注册表；帧通道只接受**已挂载窗口**
//! 的帧。未挂载 / 已 detach / 非法 window_id 的帧一律丢弃并计数——不渲染来源不明的
//! 画面（fail-closed）。
//!
//! 与 `ProtocolSession` 的分工：状态机负责"协议上是否允许挂载"，本模块负责
//! "帧数据是否属于当前挂载"，两者都不互相替代。

use kvm_appstream::WindowId;

/// 单帧准入结论。`Drop` 带原因，供日志与诊断原样输出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameAdmission {
    Accept,
    Drop(&'static str),
}

/// 帧会话注册表（唯一挂载 + 计数）。
///
/// 与面板语义一致：同一时刻只挂一个窗口（切换由协议层明确 detach + attach）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FrameSession {
    mounted: Option<WindowId>,
    accepted: u64,
    dropped: u64,
}

impl FrameSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记挂载。已有其它窗口挂载时拒绝（不静默覆盖，避免帧串台）。
    /// `WindowId(0)` 视为非法（HWND 0 不是真实窗口）。
    pub fn attach(&mut self, window: WindowId) -> Result<(), &'static str> {
        if window.0 == 0 {
            return Err("invalid_window_id");
        }
        match self.mounted {
            Some(existing) if existing != window => Err("another_window_mounted"),
            _ => {
                self.mounted = Some(window);
                Ok(())
            }
        }
    }

    /// 注销挂载。只有当前挂载的窗口能 detach。
    pub fn detach(&mut self, window: WindowId) -> Result<(), &'static str> {
        if self.mounted != Some(window) {
            return Err("window_not_mounted");
        }
        self.mounted = None;
        Ok(())
    }

    pub fn mounted(&self) -> Option<WindowId> {
        self.mounted
    }

    /// 帧准入：只有当前挂载窗口的帧被接受，其余计数后丢弃。
    pub fn admit(&mut self, window: WindowId) -> FrameAdmission {
        if window.0 == 0 {
            self.dropped += 1;
            return FrameAdmission::Drop("invalid_window_id");
        }
        match self.mounted {
            Some(mounted) if mounted == window => {
                self.accepted += 1;
                FrameAdmission::Accept
            }
            _ => {
                self.dropped += 1;
                FrameAdmission::Drop("window_not_mounted")
            }
        }
    }

    /// (已接受, 已丢弃) 帧计数。
    pub fn stats(&self) -> (u64, u64) {
        (self.accepted, self.dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(id: u64) -> WindowId {
        WindowId(id)
    }

    #[test]
    fn frames_before_attach_are_dropped() {
        let mut s = FrameSession::new();
        assert_eq!(s.admit(w(42)), FrameAdmission::Drop("window_not_mounted"));
        assert_eq!(s.stats(), (0, 1));
        assert_eq!(s.mounted(), None);
    }

    #[test]
    fn attached_window_frames_are_accepted() {
        let mut s = FrameSession::new();
        assert_eq!(s.attach(w(42)), Ok(()));
        assert_eq!(s.admit(w(42)), FrameAdmission::Accept);
        assert_eq!(s.admit(w(42)), FrameAdmission::Accept);
        assert_eq!(s.stats(), (2, 0));
    }

    #[test]
    fn frames_from_other_window_are_dropped() {
        let mut s = FrameSession::new();
        s.attach(w(42)).unwrap();
        assert_eq!(s.admit(w(7)), FrameAdmission::Drop("window_not_mounted"));
        assert_eq!(s.stats(), (0, 1));
    }

    #[test]
    fn frames_after_detach_are_dropped() {
        let mut s = FrameSession::new();
        s.attach(w(42)).unwrap();
        assert_eq!(s.detach(w(42)), Ok(()));
        assert_eq!(s.admit(w(42)), FrameAdmission::Drop("window_not_mounted"));
        assert_eq!(s.mounted(), None);
    }

    #[test]
    fn attach_other_window_while_mounted_is_rejected_without_state_change() {
        let mut s = FrameSession::new();
        s.attach(w(42)).unwrap();
        assert_eq!(s.attach(w(7)), Err("another_window_mounted"));
        assert_eq!(s.mounted(), Some(w(42)), "拒绝时不得改动已有挂载");
        // 同一窗口重发 attach 是幂等的。
        assert_eq!(s.attach(w(42)), Ok(()));
    }

    #[test]
    fn detach_requires_current_window() {
        let mut s = FrameSession::new();
        assert_eq!(s.detach(w(42)), Err("window_not_mounted"));
        s.attach(w(42)).unwrap();
        assert_eq!(s.detach(w(7)), Err("window_not_mounted"));
        assert_eq!(s.mounted(), Some(w(42)));
    }

    #[test]
    fn zero_window_id_is_rejected_everywhere() {
        let mut s = FrameSession::new();
        assert_eq!(s.attach(w(0)), Err("invalid_window_id"));
        assert_eq!(s.admit(w(0)), FrameAdmission::Drop("invalid_window_id"));
        assert_eq!(s.mounted(), None);
    }
}
