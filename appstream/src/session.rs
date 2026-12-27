//! 协议-状态映射表（F14/F15 收尾，纯逻辑）。
//!
//! `AppMessage`（12 种）到 `SessionArbiter` 三态 + 挂载窗口的**确定性**映射。
//! bridge 路由接入时只需按本表分发，避免各处 `match` 出不一致的状态迁移。
//!
//! 纪律：
//! - 每条消息返回 `ProtocolEffect`，不直接改状态（调用方按 effect 执行）；
//! - 非法组合（如未挂载就 app_input、重复 attach）fail-closed：返回 `Reject`，
//!   不产生任何状态变化；
//! - seq 去重双水位：app 通道用 `app_seq`，KVM 热键通道用 `kvm_seq`，
//!   互不推进（P1-6）。

use crate::arbiter::SessionArbiter;
use crate::protocol::AppMessage;
use crate::SessionMode;
use kvm_mapping::WindowId;

/// 协议消息触发的副作用（纯数据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolEffect {
    /// 接受，无额外动作（如 app_windows 更新面板）。
    Accepted,
    /// 拒绝：消息在当前会话状态非法（调用方可回错误/忽略）。
    Reject(String),
    /// 请求枚举窗口 → 回 app_windows。
    RequestWindowList,
    /// 挂载指定窗口 → 开始采集。
    Attach(WindowId),
    /// 停止采集并卸载。
    Detach(WindowId),
    /// 转发输入到当前挂载窗口。
    ForwardInput(WindowId),
    /// 焦点进入 → 切 RemoteApp。
    FocusEnter(WindowId),
    /// 焦点离开 → 回 Local。
    FocusLeave,
    /// KVM 热键切整屏 → 暂停 appstream 输入。
    SwitchFull(u8),
    /// 启动应用（F17）。
    Launch { exe: String, args: String },
    /// 更新发布白名单（F18）。
    Publish(Vec<String>),
}

/// 会话协议状态机：包住 `SessionArbiter`，把 AppMessage 翻译成 effect + 状态转移。
#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolSession {
    pub arbiter: SessionArbiter,
    /// app 通道（AppMessage）seq 水位：attach/detach 不经过 arbiter 的去重，
    /// 需在此统一。
    app_seq: u64,
    /// KVM 热键通道 seq 水位（`handle_kvm_switch`）。与 `app_seq` 独立——
    /// KVM `switch(seq=100)` 不得让 seq<=100 的 app_input 被判 stale
    /// （P1-6：两通道各自去重）。
    kvm_seq: u64,
}

impl Default for ProtocolSession {
    fn default() -> Self {
        Self::new()
    }
}

impl ProtocolSession {
    pub fn new() -> Self {
        Self {
            arbiter: SessionArbiter::new(),
            app_seq: 0,
            kvm_seq: 0,
        }
    }

    /// 处理一条协议消息。返回 effect；内部只在合法迁移时改 arbiter。
    pub fn handle(&mut self, msg: &AppMessage) -> ProtocolEffect {
        let seq = msg.seq();
        if seq <= self.app_seq {
            // 重连场景：新客户端会话总是从 seq=1 开始，而水位在桥接进程内跨连接
            // 共享（D9 hook 每条消息新建连接）。若不重置，第二次连接起
            // 所有消息都会被判 duplicate_or_stale_seq → 永远拿不到窗口列表。
            if seq == 1 {
                self.app_seq = 0;
            } else {
                return ProtocolEffect::Reject("duplicate_or_stale_seq".into());
            }
        }
        let effect = match msg {
            AppMessage::AppList { .. } => ProtocolEffect::RequestWindowList,
            AppMessage::AppWindows { .. }
            | AppMessage::AppAttached { .. }
            | AppMessage::AppFrameMeta(_)
            | AppMessage::AppLaunched { .. }
            | AppMessage::AppLaunchFailed { .. } => ProtocolEffect::Accepted,
            AppMessage::AppLaunch { exe, args, .. } => ProtocolEffect::Launch {
                exe: exe.clone(),
                args: args.clone(),
            },
            AppMessage::AppPublished { exes, .. } => ProtocolEffect::Publish(exes.clone()),
            // 改色不受挂载状态限制：设置页可能在挂载前改色，也要生效。
            AppMessage::AppAttach { window_id, .. } => {
                match self.arbiter.mounted {
                    Some(existing) if existing != *window_id => {
                        return ProtocolEffect::Reject("another_window_mounted".into());
                    }
                    Some(_) => ProtocolEffect::Accepted, // 重发 attach：已挂载，幂等
                    None => {
                        self.arbiter.mounted = Some(*window_id);
                        ProtocolEffect::Attach(*window_id)
                    }
                }
            }
            AppMessage::AppDetach { window_id, .. } => {
                if self.arbiter.mounted != Some(*window_id) {
                    return ProtocolEffect::Reject("window_not_mounted".into());
                }
                self.arbiter.mounted = None;
                if self.arbiter.mode == SessionMode::RemoteApp {
                    self.arbiter.mode = SessionMode::Local;
                }
                ProtocolEffect::Detach(*window_id)
            }
            AppMessage::AppFocus {
                window_id, focused, ..
            } => {
                if self.arbiter.mounted != Some(*window_id) {
                    return ProtocolEffect::Reject("window_not_mounted".into());
                }
                if *focused {
                    if self.arbiter.focus_enter(seq, *window_id) {
                        ProtocolEffect::FocusEnter(*window_id)
                    } else {
                        return ProtocolEffect::Reject("focus_enter_blocked".into());
                    }
                } else if self.arbiter.focus_leave(seq) {
                    ProtocolEffect::FocusLeave
                } else {
                    return ProtocolEffect::Reject("focus_leave_blocked".into());
                }
            }
            AppMessage::AppInput(input) => {
                if !self.arbiter.should_forward(input) {
                    return ProtocolEffect::Reject("input_not_forwardable".into());
                }
                ProtocolEffect::ForwardInput(input.window_id)
            }
        };
        // 只在被接受时推进水位；拒绝不推进，避免一次非法消息阻塞后续合法消息。
        self.app_seq = seq;
        effect
    }

    /// KVM 热键（非协议消息，来自 handoff）单独入口。
    ///
    /// P1-6：走独立的 `kvm_seq` 水位，与 app 通道的 `app_seq` 互不干扰。
    pub fn handle_kvm_switch(&mut self, seq: u64, seat: u8) -> ProtocolEffect {
        if seq <= self.kvm_seq {
            return ProtocolEffect::Reject("duplicate_or_stale_seq".into());
        }
        if self.arbiter.kvm_switch(seq, seat) {
            self.kvm_seq = seq;
            if seat == 0 {
                ProtocolEffect::Accepted
            } else {
                ProtocolEffect::SwitchFull(seat)
            }
        } else {
            ProtocolEffect::Reject("duplicate_or_stale_seq".into())
        }
    }

    /// 新的控制会话（Deskflow hook 重启，seq 从 1 重新计数）到来时重置 KVM 水位。
    /// 只清 KVM 通道，不动 app 通道水位与当前模式。
    pub fn reset_kvm_seq(&mut self) {
        self.kvm_seq = 0;
        self.arbiter.reset_kvm_seq();
    }

    /// P2-18：宿主执行 `ProtocolEffect::Attach` 失败时回滚挂载登记。
    ///
    /// 只在当前登记的正是该窗口时清（不误撤其它窗口的挂载）；返回是否真的回滚。
    /// 不回滚的话 `arbiter.mounted` 停留在失败窗口上，重发 `app_attach` 会走
    /// "已挂载 → Accepted" 分支而不再产出 `Attach` effect，重试永远黑屏。
    pub fn rollback_attach(&mut self, window: WindowId) -> bool {
        if self.arbiter.mounted != Some(window) {
            return false;
        }
        self.arbiter.mounted = None;
        if self.arbiter.mode == SessionMode::RemoteApp {
            self.arbiter.mode = SessionMode::Local;
        }
        true
    }

    /// 快照：当前模式 + 挂载窗口，供 UI 与诊断。
    pub fn snapshot(&self) -> (SessionMode, Option<WindowId>) {
        (self.arbiter.mode, self.arbiter.mounted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_mapping::{AppInput, FrameMeta, Rect, WindowInfo};

    fn attach(id: u64, seq: u64) -> AppMessage {
        AppMessage::AppAttach {
            window_id: WindowId(id),
            seq,
        }
    }
    fn focus(id: u64, focused: bool, seq: u64) -> AppMessage {
        AppMessage::AppFocus {
            window_id: WindowId(id),
            focused,
            seq,
        }
    }
    fn input(id: u64, seq: u64) -> AppMessage {
        AppMessage::AppInput(AppInput {
            window_id: WindowId(id),
            nx: 0.5,
            ny: 0.5,
            buttons: 1,
            keys: vec![],
            seq,
        })
    }

    #[test]
    fn list_and_windows_are_always_accepted() {
        let mut s = ProtocolSession::new();
        assert_eq!(
            s.handle(&AppMessage::AppList { seq: 1 }),
            ProtocolEffect::RequestWindowList
        );
        let windows = vec![WindowInfo {
            id: WindowId(1),
            title: "t".into(),
            pid: 1,
            rect: Rect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            },
            dpi: 96,
        }];
        assert_eq!(
            s.handle(&AppMessage::AppWindows { windows, seq: 2 }),
            ProtocolEffect::Accepted
        );
    }

    #[test]
    fn attach_sets_mounted_and_focus_enters_remote_app() {
        let mut s = ProtocolSession::new();
        assert_eq!(
            s.handle(&attach(42, 1)),
            ProtocolEffect::Attach(WindowId(42))
        );
        assert_eq!(s.snapshot().1, Some(WindowId(42)));
        assert_eq!(
            s.handle(&focus(42, true, 2)),
            ProtocolEffect::FocusEnter(WindowId(42))
        );
        assert_eq!(s.snapshot().0, SessionMode::RemoteApp);
    }

    #[test]
    fn attach_wrong_window_while_mounted_is_rejected() {
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 1));
        let before = s.snapshot();
        assert!(matches!(
            s.handle(&attach(99, 2)),
            ProtocolEffect::Reject(_)
        ));
        assert_eq!(s.snapshot(), before, "拒绝必须零副作用");
    }

    #[test]
    fn input_only_forwarded_when_remote_app_and_matching_window() {
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 1));
        // 未 focus 进入 → 非 RemoteApp → 拒绝
        assert!(matches!(s.handle(&input(42, 2)), ProtocolEffect::Reject(_)));
        s.handle(&focus(42, true, 3));
        assert_eq!(
            s.handle(&input(42, 4)),
            ProtocolEffect::ForwardInput(WindowId(42))
        );
        // 窗口不匹配 → 拒绝
        assert!(matches!(s.handle(&input(99, 5)), ProtocolEffect::Reject(_)));
    }

    #[test]
    fn input_dropped_in_remote_full() {
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 1));
        s.handle(&focus(42, true, 2));
        assert_eq!(s.handle_kvm_switch(3, 1), ProtocolEffect::SwitchFull(1));
        assert!(
            matches!(s.handle(&input(42, 4)), ProtocolEffect::Reject(_)),
            "KVM 整屏时硬丢弃 appstream 输入"
        );
        assert_eq!(s.handle_kvm_switch(5, 0), ProtocolEffect::Accepted);
    }

    #[test]
    fn focus_leave_clears_mounted_and_returns_local() {
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 1));
        s.handle(&focus(42, true, 2));
        assert_eq!(s.handle(&focus(42, false, 3)), ProtocolEffect::FocusLeave);
        assert_eq!(s.snapshot(), (SessionMode::Local, None));
    }

    #[test]
    fn detach_only_for_mounted_window() {
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 1));
        assert_eq!(
            s.handle(&AppMessage::AppDetach {
                window_id: WindowId(42),
                seq: 2
            }),
            ProtocolEffect::Detach(WindowId(42))
        );
        assert_eq!(s.snapshot().1, None);
        // 重复 detach → 拒绝
        assert!(matches!(
            s.handle(&AppMessage::AppDetach {
                window_id: WindowId(42),
                seq: 3
            }),
            ProtocolEffect::Reject(_)
        ));
    }

    #[test]
    fn all_ack_messages_accepted_without_state_change() {
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 1));
        let before = s.snapshot();
        assert_eq!(
            s.handle(&AppMessage::AppAttached {
                window_id: WindowId(42),
                seq: 2
            }),
            ProtocolEffect::Accepted
        );
        assert_eq!(
            s.handle(&AppMessage::AppFrameMeta(FrameMeta {
                window_id: WindowId(42),
                cw: 10,
                ch: 10,
                dpi: 96,
                seq: 3,
            })),
            ProtocolEffect::Accepted
        );
        assert_eq!(
            s.handle(&AppMessage::AppLaunched {
                window_id: WindowId(42),
                pid: 1,
                seq: 4
            }),
            ProtocolEffect::Accepted
        );
        assert_eq!(
            s.handle(&AppMessage::AppLaunchFailed {
                reason: "timeout".into(),
                seq: 5
            }),
            ProtocolEffect::Accepted
        );
        assert_eq!(s.snapshot(), before, "ack/通知类消息不得改会话状态");
    }

    #[test]
    fn launch_and_publish_effects_are_exposed() {
        let mut s = ProtocolSession::new();
        assert_eq!(
            s.handle(&AppMessage::AppLaunch {
                exe: "notepad.exe".into(),
                args: "".into(),
                seq: 1
            }),
            ProtocolEffect::Launch {
                exe: "notepad.exe".into(),
                args: "".into()
            }
        );
        assert_eq!(
            s.handle(&AppMessage::AppPublished {
                exes: vec!["a.exe".into()],
                seq: 2
            }),
            ProtocolEffect::Publish(vec!["a.exe".into()])
        );
    }

    #[test]
    fn stale_seq_is_rejected_without_side_effect() {
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 10));
        let before = s.snapshot();
        assert!(matches!(
            s.handle(&attach(42, 9)),
            ProtocolEffect::Reject(_)
        ));
        assert_eq!(s.snapshot(), before);
    }

    #[test]
    fn rollback_attach_clears_mounted_so_retry_reissues_effect() {
        // P2-18：attach 失败回滚后，重发同一窗口 app_attach 必须再次产出 Attach
        // effect；旧行为是 Accepted（不再挂载）→ 重试永远黑屏。
        let mut s = ProtocolSession::new();
        assert_eq!(
            s.handle(&attach(42, 1)),
            ProtocolEffect::Attach(WindowId(42))
        );
        assert!(s.rollback_attach(WindowId(42)));
        assert_eq!(s.snapshot(), (SessionMode::Local, None));
        assert_eq!(
            s.handle(&attach(42, 2)),
            ProtocolEffect::Attach(WindowId(42)),
            "回滚后重试必须重新产出 Attach effect"
        );
        // 回滚不属于当前挂载的窗口是 no-op，不能误撤别人的挂载。
        assert!(!s.rollback_attach(WindowId(99)));
        assert_eq!(s.snapshot().1, Some(WindowId(42)));
    }

    #[test]
    fn focus_for_unmounted_window_is_rejected() {
        let mut s = ProtocolSession::new();
        assert!(matches!(
            s.handle(&focus(99, true, 1)),
            ProtocolEffect::Reject(_)
        ));
        assert_eq!(s.snapshot(), (SessionMode::Local, None));
    }

    #[test]
    fn focus_enter_in_remote_full_is_rejected_not_false_reported() {
        // arbiter.focus_enter 在 RemoteFull 下返回 false；协议层必须如实 Reject，
        // 不能返回 FocusEnter 造成「effect 与状态不一致」。
        let mut s = ProtocolSession::new();
        s.handle(&attach(42, 1));
        s.handle_kvm_switch(2, 1); // → RemoteFull
        let before = s.snapshot();
        assert!(matches!(
            s.handle(&focus(42, true, 3)),
            ProtocolEffect::Reject(_)
        ));
        assert_eq!(s.snapshot(), before);
    }
}
