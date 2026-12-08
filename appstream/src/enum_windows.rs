//! F3 窗口枚举的采集层。
//!
//! 纯逻辑部分（`RawWindow` → `CandidateWindow` 转换、`WindowId` 生成、去重/排序）不依赖 Win32，
//! 可离线 TDD；真正的 `EnumWindows` 调用隔离在 `#[cfg(all(windows, feature="wgc-real"))]` 的
//! `win` 子模块，与 WGC 采集共用 feature 与工具链（stable 1.85+）。

use kvm_mapping::{Rect, WindowId, WindowInfo};

use crate::filter::CandidateWindow;

/// Win32 枚举出的原始窗口数据（未过滤）。所有字段都可由系统 API 直接取得。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawWindow {
    /// 窗口句柄（HWND 的数值表示，仅在本机有效，不作为跨机协议 ID）。
    pub hwnd: u64,
    pub title: String,
    pub pid: u32,
    pub exe: String,
    pub rect: Rect,
    pub dpi: u32,
    pub visible: bool,
    pub minimized: bool,
    pub secure_desktop: bool,
    /// z 序序号（EnumWindows 返回顺序，越小越靠前/上层）。
    pub z: u32,
    /// owner 句柄（0 = 无 owner），供 F10 窗口树合成。
    pub owner: u64,
    /// 是否 popup（WS_POPUP 样式），供 F10 判定。
    pub popup: bool,
    /// WS_EX_TOOLWINDOW：工具窗，通常没有任务栏按钮（托盘弹出窗、浮层挂件）。
    pub tool_window: bool,
    /// WS_EX_APPWINDOW：强制出现在任务栏。与 tool_window 同时出现时以它为准。
    pub app_window: bool,
    /// DWM cloaked：UWP 挂起窗口 / 其他虚拟桌面的窗口，用户看不见。
    pub cloaked: bool,
}

/// 稳定 WindowId：由 HWND 值生成，保证同一窗口跨枚举轮次 ID 不变。
/// 注意 HWND 仅在 A 机本机有意义——协议只传 WindowId，不传 HWND。
pub fn window_id_from_hwnd(hwnd: u64) -> WindowId {
    WindowId(hwnd)
}

/// 原始窗口 → 候选窗口（过滤前置）。只做字段映射，不做过滤（过滤归 filter_windows）。
pub fn to_candidate(raw: &RawWindow) -> CandidateWindow {
    CandidateWindow {
        info: WindowInfo {
            id: window_id_from_hwnd(raw.hwnd),
            title: raw.title.clone(),
            pid: raw.pid,
            rect: raw.rect,
            dpi: raw.dpi,
        },
        exe: raw.exe.clone(),
        visible: raw.visible,
        minimized: raw.minimized,
        secure_desktop: raw.secure_desktop,
        tool_window: raw.tool_window,
        app_window: raw.app_window,
        cloaked: raw.cloaked,
        owned: raw.owner != 0,
    }
}

/// 枚举结果去重：同一 HWND 保留第一条（EnumWindows 本不重复，防回调重入）。
/// 保持输入顺序稳定（z 序语义）。
pub fn dedupe_by_hwnd(windows: Vec<RawWindow>) -> Vec<RawWindow> {
    let mut seen = std::collections::HashSet::new();
    windows
        .into_iter()
        .filter(|w| seen.insert(w.hwnd))
        .collect()
}

/// 丢弃无标题窗口（V1：无标题的隐藏工具窗不进面板）。
pub fn drop_untitled(windows: Vec<RawWindow>) -> Vec<RawWindow> {
    windows
        .into_iter()
        .filter(|w| !w.title.trim().is_empty())
        .collect()
}

/// 完整流水线：原始窗口 → 去重 → 去无标题 → 转候选 → 四级过滤 + 白名单。
/// 枚举端拿到 Win32 原始数据后调用此函数，输出即可直接放进 `AppWindows` 消息。
pub fn build_window_list(
    raw: Vec<RawWindow>,
    whitelist: &crate::filter::PublishedWhitelist,
) -> Vec<WindowInfo> {
    let cleaned = drop_untitled(dedupe_by_hwnd(raw));
    let candidates: Vec<CandidateWindow> = cleaned.iter().map(to_candidate).collect();
    crate::filter::filter_windows(candidates, whitelist)
}

/// 进程可执行路径的 basename（与 filter::basename_lower 同口径，供枚举端展示用）。
pub fn exe_basename(path: &str) -> String {
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(hwnd: u64, title: &str) -> RawWindow {
        RawWindow {
            hwnd,
            title: title.into(),
            pid: 100,
            exe: r"C:\App\test.exe".into(),
            rect: Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            dpi: 96,
            visible: true,
            minimized: false,
            secure_desktop: false,
            z: 0,
            owner: 0,
            popup: false,
            tool_window: false,
            app_window: false,
            cloaked: false,
        }
    }

    #[test]
    fn window_id_is_stable_across_rounds() {
        assert_eq!(window_id_from_hwnd(42), window_id_from_hwnd(42));
        assert_ne!(window_id_from_hwnd(42), window_id_from_hwnd(43));
    }

    #[test]
    fn to_candidate_maps_all_fields() {
        let c = to_candidate(&raw(7, "记事本"));
        assert_eq!(c.info.id, WindowId(7));
        assert_eq!(c.info.title, "记事本");
        assert_eq!(c.info.pid, 100);
        assert_eq!(c.info.rect.w, 800);
        assert_eq!(c.info.dpi, 96);
        assert_eq!(c.exe, r"C:\App\test.exe");
        assert!(c.visible && !c.minimized && !c.secure_desktop);
    }

    #[test]
    fn dedupe_keeps_first_and_preserves_order() {
        let out = dedupe_by_hwnd(vec![raw(1, "a"), raw(2, "b"), raw(1, "dup"), raw(3, "c")]);
        assert_eq!(
            out.iter().map(|w| w.hwnd).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(out[0].title, "a"); // 保留第一条
    }

    #[test]
    fn drop_untitled_trims_whitespace() {
        let out = drop_untitled(vec![raw(1, "a"), raw(2, "   "), raw(3, "")]);
        assert_eq!(out.iter().map(|w| w.hwnd).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn build_window_list_runs_full_pipeline() {
        use crate::filter::PublishedWhitelist;
        let mut a = raw(1, "记事本");
        a.exe = r"C:\Windows\System32\notepad.exe".into();
        let mut sys = raw(2, "搜索");
        sys.exe = r"C:\Windows\System32\SearchHost.exe".into(); // 系统进程应被过滤
        let mut untitled = raw(3, "   "); // 无标题应被丢弃
        untitled.exe = r"C:\App\x.exe".into();
        let dup = raw(1, "duplicate"); // 重复 HWND 应去重

        let list = build_window_list(vec![a, sys, untitled, dup], &PublishedWhitelist::default());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "记事本");
        assert_eq!(list[0].id, WindowId(1));
    }

    #[test]
    fn build_window_list_honors_whitelist() {
        use crate::filter::PublishedWhitelist;
        let mut a = raw(1, "Word");
        a.exe = r"C:\Office\WINWORD.EXE".into();
        let mut b = raw(2, "Excel");
        b.exe = r"C:\Office\EXCEL.EXE".into();

        let wl = PublishedWhitelist {
            exes: vec![r"C:\Office\WINWORD.EXE".into()],
        };
        let list = build_window_list(vec![a, b], &wl);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Word");
    }

    #[test]
    fn exe_basename_handles_windows_paths() {
        assert_eq!(
            exe_basename(r"C:\Program Files\Office\WINWORD.EXE"),
            "WINWORD.EXE"
        );
        assert_eq!(exe_basename("notepad.exe"), "notepad.exe");
    }
}
