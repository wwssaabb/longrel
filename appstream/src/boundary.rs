//! F11 边界状态机：最小化保持 / 独占全屏降级（docs/APP-MAPPING-DESIGN.md §4.3/§4.4）。
//!
//! `capture_policy.rs` 已有单次决策函数；本模块把多次事件串成状态机，保证：
//! - 重入幂等：连续 minimize 事件只发一次 SW_SHOWNOACTIVATE；
//! - 优先级：独占全屏 > 最小化，一旦 detach 不再处理恢复类事件；
//! - 无副作用：只输出 [`BoundaryEffect`]，Win32 调用由运行时执行。
//!
//! 状态（2026-12-28）：未接线，保留——对应最小化/全屏边界处理方向（生产调用数 0，仅测试覆盖），
//! 按 2026-12-28 决策保留资产，不按死代码删除。

use crate::capture_policy::{
    fullscreen_decision, minimize_action, FullscreenDecision, MinimizeAction,
};

/// 采集边界状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryState {
    /// 正常采集。
    Active,
    /// 目标最小化，已用 SW_SHOWNOACTIVATE + HWND_BOTTOM 保持 DWM 渲染。
    MinimizedHeld,
    /// 独占全屏，已 detach 并提示切 RemoteFull；终态直到显式 remount。
    DetachedForFullscreen,
}

/// 运行时应执行的副作用（纯数据，不含 Win32 调用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundaryEffect {
    /// 无需动作。
    None,
    /// 对目标窗口执行 SW_SHOWNOACTIVATE + HWND_BOTTOM。
    HoldMinimized(MinimizeAction),
    /// 目标恢复，撤销最小化保持（恢复原 z 序/可见性由运行时记录）。
    RestoreFromMinimized,
    /// detach 当前映射，提示切 RemoteFull（设计 §4.4）。
    DetachAndSuggestFull,
}

/// 边界状态机。每次 `on_event` 返回 (新状态, 需执行的副作用)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundaryMachine {
    pub state: BoundaryState,
}

impl Default for BoundaryMachine {
    fn default() -> Self {
        Self {
            state: BoundaryState::Active,
        }
    }
}

/// 观察到的目标窗口边界事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryEvent {
    /// 目标窗口最小化状态变化。
    Minimized(bool),
    /// 目标进入/退出独占全屏。
    ExclusiveFullscreen(bool),
    /// 用户显式重新挂载（detach 后回到 Active 的唯一入口）。
    Remounted,
}

impl BoundaryMachine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 处理一次边界事件。独占全屏优先级最高，detach 后其余事件一律忽略，
    /// 只有 `Remounted` 能回到 Active（防止重发消息反复启停采集）。
    pub fn on_event(&mut self, event: BoundaryEvent) -> (BoundaryState, BoundaryEffect) {
        if self.state == BoundaryState::DetachedForFullscreen && event != BoundaryEvent::Remounted {
            return (self.state, BoundaryEffect::None);
        }
        let (next, effect) = match event {
            BoundaryEvent::ExclusiveFullscreen(is_full) => match fullscreen_decision(is_full) {
                FullscreenDecision::DetachAndSuggestFull => (
                    BoundaryState::DetachedForFullscreen,
                    BoundaryEffect::DetachAndSuggestFull,
                ),
                FullscreenDecision::Continue => (self.state, BoundaryEffect::None),
            },
            BoundaryEvent::Minimized(is_min) => {
                match minimize_action(is_min) {
                    Some(action) if self.state != BoundaryState::MinimizedHeld => (
                        BoundaryState::MinimizedHeld,
                        BoundaryEffect::HoldMinimized(action),
                    ),
                    Some(_) => (self.state, BoundaryEffect::None), // 重入幂等
                    None if self.state == BoundaryState::MinimizedHeld => {
                        (BoundaryState::Active, BoundaryEffect::RestoreFromMinimized)
                    }
                    None => (self.state, BoundaryEffect::None),
                }
            }
            BoundaryEvent::Remounted => (BoundaryState::Active, BoundaryEffect::None),
        };
        self.state = next;
        (next, effect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimize_holds_then_restores() {
        let mut m = BoundaryMachine::new();
        assert_eq!(m.state, BoundaryState::Active);
        let (s, e) = m.on_event(BoundaryEvent::Minimized(true));
        assert_eq!(s, BoundaryState::MinimizedHeld);
        assert_eq!(
            e,
            BoundaryEffect::HoldMinimized(MinimizeAction {
                show_no_activate: true,
                move_to_bottom: true,
            })
        );
        let (s, e) = m.on_event(BoundaryEvent::Minimized(false));
        assert_eq!(s, BoundaryState::Active);
        assert_eq!(e, BoundaryEffect::RestoreFromMinimized);
    }

    #[test]
    fn repeated_minimize_is_idempotent() {
        let mut m = BoundaryMachine::new();
        m.on_event(BoundaryEvent::Minimized(true));
        let (s, e) = m.on_event(BoundaryEvent::Minimized(true));
        assert_eq!(s, BoundaryState::MinimizedHeld);
        assert_eq!(e, BoundaryEffect::None, "重发消息不得重复改 z 序");
    }

    #[test]
    fn exclusive_fullscreen_detaches_and_is_terminal() {
        let mut m = BoundaryMachine::new();
        let (s, e) = m.on_event(BoundaryEvent::ExclusiveFullscreen(true));
        assert_eq!(s, BoundaryState::DetachedForFullscreen);
        assert_eq!(e, BoundaryEffect::DetachAndSuggestFull);
        // detach 后最小化/恢复一律忽略，防止重发导致反复操作
        assert_eq!(
            m.on_event(BoundaryEvent::Minimized(true)).1,
            BoundaryEffect::None
        );
        assert_eq!(
            m.on_event(BoundaryEvent::ExclusiveFullscreen(false)).1,
            BoundaryEffect::None
        );
        assert_eq!(m.state, BoundaryState::DetachedForFullscreen);
    }

    #[test]
    fn fullscreen_from_minimized_state_wins() {
        let mut m = BoundaryMachine::new();
        m.on_event(BoundaryEvent::Minimized(true));
        let (s, e) = m.on_event(BoundaryEvent::ExclusiveFullscreen(true));
        assert_eq!(s, BoundaryState::DetachedForFullscreen);
        assert_eq!(e, BoundaryEffect::DetachAndSuggestFull);
    }

    #[test]
    fn remount_is_the_only_way_back_from_detached() {
        let mut m = BoundaryMachine::new();
        m.on_event(BoundaryEvent::ExclusiveFullscreen(true));
        let (s, e) = m.on_event(BoundaryEvent::Remounted);
        assert_eq!(s, BoundaryState::Active);
        assert_eq!(e, BoundaryEffect::None);
        // 回到 Active 后事件正常处理
        assert_eq!(
            m.on_event(BoundaryEvent::Minimized(true)).1,
            BoundaryEffect::HoldMinimized(MinimizeAction {
                show_no_activate: true,
                move_to_bottom: true,
            })
        );
    }

    #[test]
    fn exiting_fullscreen_without_detach_is_noop() {
        let mut m = BoundaryMachine::new();
        let (s, e) = m.on_event(BoundaryEvent::ExclusiveFullscreen(false));
        assert_eq!(s, BoundaryState::Active);
        assert_eq!(e, BoundaryEffect::None);
    }
}
