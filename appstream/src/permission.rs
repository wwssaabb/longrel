//! F13 权限与 UAC 判定（docs/APP-MAPPING-DESIGN.md §4.5 / F13）。
//!
//! ⚠️ 设计纠偏（见 docs/F-APP-MAPPING-IMPLEMENTATION.md）：
//! 1. 设计稿 F13 写「目标 IL 低于当前进程则拒绝」，方向写反了。Windows UIPI 规则是
//!    **低完整性进程不能写入高完整性进程**，风险场景是「目标 IL 高于当前进程」。
//! 2. 设计稿假设「管理员窗口无法注入」，但 C17-04 真实双机实测：普通权限进程可向
//!    High IL 记事本注入成功（优于预期）。故 IL 不足**默认只警告不硬拒**，
//!    严格模式（strict_admin_gate）才拒绝。
//! 3. 安全桌面（UAC 弹窗 / 锁屏）WGC 抓不到，C17-05 确认为已知限制 → 硬拒绝。
//!
//! 本模块只返回决策与 UI 文案 key，不执行 Win32。文案译文见 `ui/STATES.md`，
//! 代码里不硬编码中文提示。
//!
//! 状态（2026-12-28）：已接入生产路径——`bridge::attachment_permitted` 在
//! `app_attach` 前调用 `evaluate_attach`；权限数据由 `bridge` 的
//! `native_provider::production_attach_permissions`（Win32 真枚举）经
//! `ServeOptions.attach_permissions` 注入。

use serde::{Deserialize, Serialize};

/// Windows 完整性级别（UIPI 比较用，顺序即高低）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum IntegrityLevel {
    Untrusted,
    Low,
    Medium,
    MediumPlus,
    High,
    System,
    Protected,
}

/// 目标窗口的权限相关属性（枚举端采集，纯数据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPermission {
    pub integrity: IntegrityLevel,
    /// 安全桌面（UAC 弹窗 / 锁屏）：WGC 抓不到，硬拒绝。
    pub secure_desktop: bool,
    /// 跨进程弹窗（如系统文件对话框由 explorer 宿主）：第一版不支持，提示。
    pub cross_process: bool,
}

/// UI 文案 key。译文唯一来源 `ui/STATES.md` §2.5，代码不硬编码中文。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiHint {
    /// 安全桌面：提示切 RemoteFull。
    SwitchToFullDesktop,
    /// 目标需管理员权限：提示在 A 机启动后再挂载。
    AdminNeedsHostLaunch,
    /// 跨进程弹窗不在映射范围。
    WindowOutOfScope,
}

/// attach 决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionDecision {
    /// 允许挂载。
    Allow,
    /// 允许但需在 B 端显示提示（如管理员窗口）。
    WarnButAllow(UiHint),
    /// 拒绝挂载（安全桌面 / 严格模式权限不足）。
    Deny(UiHint),
}

/// 判定 attach 是否允许。
/// `strict_admin_gate` 默认 false（尊重 C17-04 实测）；true 时 IL 不足改硬拒绝。
pub fn evaluate_attach(
    target: WindowPermission,
    current: IntegrityLevel,
    strict_admin_gate: bool,
) -> PermissionDecision {
    // 优先级：安全桌面（抓不到） > 跨进程（不支持） > IL 不足（可能可注入）。
    if target.secure_desktop {
        return PermissionDecision::Deny(UiHint::SwitchToFullDesktop);
    }
    if target.cross_process {
        return PermissionDecision::Deny(UiHint::WindowOutOfScope);
    }
    // 纠偏：只有目标 IL **高于** 当前进程才有 UIPI 风险（低→高被拦，高→低放行）。
    if target.integrity > current {
        return if strict_admin_gate {
            PermissionDecision::Deny(UiHint::AdminNeedsHostLaunch)
        } else {
            // C17-04 实测普通权限可向 High IL 注入成功，默认只警告不硬拒。
            PermissionDecision::WarnButAllow(UiHint::AdminNeedsHostLaunch)
        };
    }
    PermissionDecision::Allow
}

/// 决策是否需要阻止采集（供 arbiter / 运行时快速门控）。
pub fn is_blocked(decision: PermissionDecision) -> bool {
    matches!(decision, PermissionDecision::Deny(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn medium() -> WindowPermission {
        WindowPermission {
            integrity: IntegrityLevel::Medium,
            secure_desktop: false,
            cross_process: false,
        }
    }

    #[test]
    fn normal_same_integrity_is_allowed() {
        assert_eq!(
            evaluate_attach(medium(), IntegrityLevel::Medium, false),
            PermissionDecision::Allow
        );
    }

    #[test]
    fn lower_integrity_target_is_allowed_not_denied() {
        // 纠偏①：设计稿写「低于当前进程则拒绝」是错的。低 IL 目标不构成 UIPI 风险。
        let target = WindowPermission {
            integrity: IntegrityLevel::Low,
            ..medium()
        };
        assert_eq!(
            evaluate_attach(target, IntegrityLevel::Medium, false),
            PermissionDecision::Allow
        );
    }

    #[test]
    fn higher_integrity_warns_but_allows_by_default() {
        // 纠偏②：C17-04 实测普通权限可向 High IL 窗口注入，默认不硬拒。
        let target = WindowPermission {
            integrity: IntegrityLevel::High,
            ..medium()
        };
        assert_eq!(
            evaluate_attach(target, IntegrityLevel::Medium, false),
            PermissionDecision::WarnButAllow(UiHint::AdminNeedsHostLaunch)
        );
    }

    #[test]
    fn strict_mode_denies_higher_integrity() {
        let target = WindowPermission {
            integrity: IntegrityLevel::High,
            ..medium()
        };
        assert_eq!(
            evaluate_attach(target, IntegrityLevel::Medium, true),
            PermissionDecision::Deny(UiHint::AdminNeedsHostLaunch)
        );
    }

    #[test]
    fn secure_desktop_is_always_denied() {
        // 纠偏③：UAC 弹窗 / 锁屏 WGC 抓不到（C17-05），与 IL 无关，硬拒绝。
        let target = WindowPermission {
            secure_desktop: true,
            ..medium()
        };
        assert_eq!(
            evaluate_attach(target, IntegrityLevel::High, false),
            PermissionDecision::Deny(UiHint::SwitchToFullDesktop)
        );
        assert_eq!(
            evaluate_attach(target, IntegrityLevel::High, true),
            PermissionDecision::Deny(UiHint::SwitchToFullDesktop)
        );
    }

    #[test]
    fn cross_process_popup_is_denied_with_scope_hint() {
        let target = WindowPermission {
            cross_process: true,
            ..medium()
        };
        assert_eq!(
            evaluate_attach(target, IntegrityLevel::Medium, false),
            PermissionDecision::Deny(UiHint::WindowOutOfScope)
        );
    }

    #[test]
    fn security_precedence_secure_desktop_over_cross_process() {
        let target = WindowPermission {
            secure_desktop: true,
            cross_process: true,
            ..medium()
        };
        assert_eq!(
            evaluate_attach(target, IntegrityLevel::Medium, false),
            PermissionDecision::Deny(UiHint::SwitchToFullDesktop)
        );
    }

    #[test]
    fn is_blocked_only_for_deny() {
        assert!(!is_blocked(PermissionDecision::Allow));
        assert!(!is_blocked(PermissionDecision::WarnButAllow(
            UiHint::AdminNeedsHostLaunch
        )));
        assert!(is_blocked(PermissionDecision::Deny(
            UiHint::SwitchToFullDesktop
        )));
    }
}
