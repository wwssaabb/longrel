//! 输入链路与三态仲裁（F8/F9，纯逻辑部分）。
//!
//! 输入流（设计 §2.2）：B 映射窗口客户区归一化坐标 → `window_to_host` →
//! A 屏幕物理像素 → `to_sendinput` → SendInput 的 0..=65535 绝对坐标。
//!
//! 仲裁（设计 §4.6）：KVM 热键优先级最高；RemoteFull 下 appstream 输入一律丢弃；
//! RemoteApp 是 Local 的子态，焦点离开映射窗口即退回 Local。

use kvm_mapping::{to_sendinput, window_to_host, AppInput, Normalized, Rect, WindowId, WindowInfo};
use serde::{Deserialize, Serialize};

use crate::SessionMode;

/// 把 B 端输入事件转成 A 机 SendInput 坐标。
/// `bounds` 为 A 机虚拟桌面物理像素边界（来自显示拓扑）。
/// 窗口被 detach / 坐标非法时返回 None（调用方丢弃该事件）。
pub fn input_to_sendinput(info: &WindowInfo, bounds: Rect, input: &AppInput) -> Option<Normalized> {
    if input.window_id != info.id {
        return None;
    }
    let (sx, sy) = window_to_host(info, input.nx, input.ny);
    Some(to_sendinput(bounds, sx, sy))
}

/// 三态仲裁器。仅做状态决策，不执行 Win32 注入（由调用方按事件执行）。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionArbiter {
    pub mode: SessionMode,
    /// 当前挂载的窗口；RemoteApp 态下 Some。
    pub mounted: Option<WindowId>,
    /// KVM 整屏座位（RemoteFull 时 >0）。
    full_seat: u8,
    /// 焦点事件（app_focus）的独立 seq 水位（P1-6：不得与 KVM 热键水位共用）。
    focus_seq: u64,
    /// KVM 热键（switch/switch_to）的独立 seq 水位。
    kvm_seq: u64,
}

impl Default for SessionArbiter {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionArbiter {
    pub fn new() -> Self {
        Self {
            mode: SessionMode::Local,
            mounted: None,
            full_seat: 0,
            focus_seq: 0,
            kvm_seq: 0,
        }
    }

    /// 焦点进入映射窗口 → RemoteApp（仅当不在 RemoteFull）。
    /// 返回是否发生状态变化。seq 去重保护重发的焦点事件。
    ///
    /// P1-7：拒绝路径零副作用——所有"返回 false"的分支（重复 seq、RemoteFull、
    /// 幂等重发）都不写任何状态，状态只在真正发生迁移时写。
    pub fn focus_enter(&mut self, seq: u64, window_id: WindowId) -> bool {
        if seq <= self.focus_seq || self.mode == SessionMode::RemoteFull {
            return false;
        }
        // 幂等重发：已是 RemoteApp 且挂载同一窗口 → 无状态变化，零副作用。
        if self.mode == SessionMode::RemoteApp && self.mounted == Some(window_id) {
            return false;
        }
        self.focus_seq = seq;
        self.mounted = Some(window_id);
        self.mode = SessionMode::RemoteApp;
        true
    }

    /// 焦点离开映射窗口 → Local（仅当当前在 RemoteApp）。
    pub fn focus_leave(&mut self, seq: u64) -> bool {
        if seq <= self.focus_seq || self.mode != SessionMode::RemoteApp {
            return false;
        }
        self.focus_seq = seq;
        self.mounted = None;
        self.mode = SessionMode::Local;
        true
    }

    /// KVM 热键切到整屏 → RemoteFull，暂停 appstream 输入。
    /// `seat` 为 KVM 目标座位（0 = 回本机）。
    pub fn kvm_switch(&mut self, seq: u64, seat: u8) -> bool {
        if seq <= self.kvm_seq {
            return false;
        }
        self.kvm_seq = seq;
        if seat == 0 {
            self.mode = SessionMode::Local;
            self.full_seat = 0;
        } else {
            self.mode = SessionMode::RemoteFull;
            self.full_seat = seat;
        }
        true
    }

    pub fn full_seat(&self) -> u8 {
        self.full_seat
    }

    /// 新的控制会话（Deskflow hook 重启会从 seq=1 重新计数）到来时重置 KVM 水位。
    /// 焦点事件水位不受影响：两条通道互不干扰。
    pub fn reset_kvm_seq(&mut self) {
        self.kvm_seq = 0;
    }

    /// 输入门控：RemoteFull 下丢弃 appstream 输入，避免双路注入。
    pub fn accepts_app_input(&self) -> bool {
        matches!(self.mode, SessionMode::RemoteApp) && self.mounted.is_some()
    }

    /// 判断一条输入事件是否应转发给 A。
    pub fn should_forward(&self, input: &AppInput) -> bool {
        self.accepts_app_input() && self.mounted == Some(input.window_id)
    }
}

/// 存档/传输用的会话状态快照（供 UI 与诊断）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub mode: String,
    pub mounted_window: Option<u64>,
    pub full_seat: u8,
}

impl From<&SessionArbiter> for SessionSnapshot {
    fn from(a: &SessionArbiter) -> Self {
        let mode = match a.mode {
            SessionMode::Local => "local",
            SessionMode::RemoteFull => "remote_full",
            SessionMode::RemoteApp => "remote_app",
        };
        Self {
            mode: mode.into(),
            mounted_window: a.mounted.map(|w| w.0),
            full_seat: a.full_seat,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> WindowInfo {
        WindowInfo {
            id: WindowId(7),
            title: "notepad".into(),
            pid: 1,
            rect: Rect {
                x: 100,
                y: 200,
                w: 800,
                h: 600,
            },
            dpi: 96,
        }
    }

    fn input(seq: u64) -> AppInput {
        AppInput {
            window_id: WindowId(7),
            nx: 0.5,
            ny: 0.5,
            buttons: 0,
            keys: vec![],
            seq,
        }
    }

    #[test]
    fn input_maps_to_virtual_desktop_sendinput() {
        let bounds = Rect {
            x: 0,
            y: 0,
            w: 2000,
            h: 1000,
        };
        let n = input_to_sendinput(&info(), bounds, &input(1)).unwrap();
        // 窗口中心 (500,500) → 2000x1000 虚拟桌面归一化约为 (16383, 32767)
        assert_eq!(n.x, ((500 * 65535 + 999) / 1999) as u16);
        assert_eq!(n.y, ((500 * 65535 + 499) / 999) as u16);
    }

    #[test]
    fn input_rejects_wrong_window() {
        let bounds = Rect {
            x: 0,
            y: 0,
            w: 2000,
            h: 1000,
        };
        let mut bad = input(1);
        bad.window_id = WindowId(99);
        assert_eq!(input_to_sendinput(&info(), bounds, &bad), None);
    }

    #[test]
    fn focus_switch_drives_remote_app() {
        let mut a = SessionArbiter::new();
        assert_eq!(a.mode, SessionMode::Local);
        assert!(a.focus_enter(1, WindowId(7)));
        assert_eq!(a.mode, SessionMode::RemoteApp);
        assert!(a.accepts_app_input());
        assert!(a.focus_leave(2));
        assert_eq!(a.mode, SessionMode::Local);
        assert!(!a.accepts_app_input());
    }

    #[test]
    fn remote_full_drops_app_input() {
        let mut a = SessionArbiter::new();
        a.focus_enter(1, WindowId(7));
        assert!(a.should_forward(&input(0)));
        // KVM 热键切整屏：丢 appstream 输入
        assert!(a.kvm_switch(2, 1));
        assert_eq!(a.mode, SessionMode::RemoteFull);
        assert!(!a.should_forward(&input(0)));
        // 焦点进入事件在 RemoteFull 下不生效
        assert!(!a.focus_enter(3, WindowId(7)));
        assert_eq!(a.mode, SessionMode::RemoteFull);
    }

    #[test]
    fn kvm_back_to_local_clears_full_seat() {
        let mut a = SessionArbiter::new();
        a.kvm_switch(1, 2);
        assert_eq!(a.full_seat(), 2);
        a.kvm_switch(2, 0);
        assert_eq!(a.mode, SessionMode::Local);
        assert_eq!(a.full_seat(), 0);
    }

    #[test]
    fn duplicate_seq_is_ignored() {
        let mut a = SessionArbiter::new();
        assert!(a.focus_enter(5, WindowId(7)));
        assert!(!a.focus_enter(5, WindowId(8)));
        assert_eq!(a.mounted, Some(WindowId(7)));
    }

    #[test]
    fn kvm_switch_watermark_is_isolated_from_focus_events() {
        // P1-6：KVM 热键 seq=100/101 不得让之后 seq=5 的焦点事件被判过期。
        let mut a = SessionArbiter::new();
        assert!(a.kvm_switch(100, 1));
        assert_eq!(a.mode, SessionMode::RemoteFull);
        assert!(a.kvm_switch(101, 0));
        assert!(a.focus_enter(5, WindowId(7)), "焦点水位必须独立于 KVM 水位");
        assert_eq!(a.mode, SessionMode::RemoteApp);
        // 反向同理：焦点 seq=50 不得阻塞 KVM switch seq=10。
        let mut b = SessionArbiter::new();
        assert!(b.focus_enter(50, WindowId(7)));
        assert!(b.kvm_switch(10, 2));
        assert_eq!(b.mode, SessionMode::RemoteFull);
    }

    #[test]
    fn reset_kvm_seq_allows_new_controller_session_to_start_from_one() {
        let mut a = SessionArbiter::new();
        assert!(a.kvm_switch(50, 1));
        assert!(!a.kvm_switch(1, 0), "旧会话的 seq 回绕应先被拒绝");
        a.reset_kvm_seq();
        assert!(a.kvm_switch(1, 0), "重置后新会话必须能重新从 1 开始");
        assert_eq!(a.mode, SessionMode::Local);
    }

    #[test]
    fn snapshot_reflects_state() {
        let mut a = SessionArbiter::new();
        a.focus_enter(1, WindowId(7));
        let s = SessionSnapshot::from(&a);
        assert_eq!(s.mode, "remote_app");
        assert_eq!(s.mounted_window, Some(7));
    }
}
