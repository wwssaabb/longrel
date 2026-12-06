//! 阶段 F：生产侧 Win32 真窗口枚举 provider（feature `app-windows`）。
//!
//! 仅在 `#[cfg(all(windows, feature = "app-windows"))]` 下编译——默认 1.84 工具链
//! 不含 windows 0.101，不编译本模块；生产构建（stable + --features app-windows）
//! 才把 `EnumWindows` 真枚举注入 bridge。
//!
//! 复用 `window_provider::FilteringWindowProvider` 把 appstream 的枚举函数接到
//! 四级过滤流水线：`EnumWindows` → `build_window_list` → `WindowInfo`。

use std::sync::Arc;

use kvm_appstream::enum_windows_win::enumerate_top_level_windows;

use crate::app_router::WindowListProvider;
use crate::window_provider::FilteringWindowProvider;

/// 构造生产窗口清单 provider：Win32 真枚举 + 默认白名单（V1 全量，系统进程过滤仍生效）。
///
/// 白名单文件（F18 published.json）当前由 appstream 纯逻辑管理，运行时加载尚未接线；
/// 第一版按设计「空列表 = V1 全量」运行，不误伤可见窗口。
pub fn production_window_provider() -> Arc<dyn WindowListProvider> {
    Arc::new(FilteringWindowProvider::new(enumerate_top_level_windows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_is_constructible_and_lists_without_panic() {
        // 真机 GUI 会话下会枚举到窗口；无GUI/测试会话返回空清单也算合法（不伪造）。
        // 这里只验证接线本身不 panic、类型正确——真机枚举验收在实机列表里单独标记。
        let p = production_window_provider();
        let _ = p.list_windows();
    }
}
