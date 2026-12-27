//! 阶段 F：bridge 侧窗口清单 provider 的通用适配层（纯逻辑，1.84 可编译）。
//!
//! 背景：appstream 的 Win32 真枚举在 `wgc-real` feature 下（需 stable 1.85+），
//! 而 bridge 默认工具链是 1.84。本模块把「枚举原始窗口 → 四级过滤 → WindowInfo」
//! 的流水线抽象为可注入闭包，默认工具链即可用 mock 数据做 TDD；
//! 生产侧由 `native_provider`（feature `app-windows`）注入真 `EnumWindows`。

use std::sync::Arc;

use kvm_appstream::{build_window_list, PublishedWhitelist, RawWindow, WindowInfo};

use crate::app_router::WindowListProvider;

/// 原始窗口枚举函数类型：返回 `Vec<RawWindow>`，保持 EnumWindows 的 z 序。
pub type RawWindowEnumerator = dyn Fn() -> Vec<RawWindow> + Send + Sync;

/// 通用窗口清单 provider：把枚举闭包 + 白名单接到 appstream 的过滤流水线。
///
/// - 枚举闭包由宿主注入：测试用 mock，生产用 Win32 `enumerate_top_level_windows`。
/// - 白名单为空时退化为 V1 全量（系统进程过滤仍生效），符合 F18 设计。
/// - 枚举抛错/返回空清单是「真实结果」，不伪造窗口；与「未注入 provider」的
///   fail-closed（app_error no_window_provider）语义不同。
pub struct FilteringWindowProvider {
    enumerate: Arc<RawWindowEnumerator>,
    whitelist: PublishedWhitelist,
}

impl FilteringWindowProvider {
    pub fn new<F>(enumerate: F) -> Self
    where
        F: Fn() -> Vec<RawWindow> + Send + Sync + 'static,
    {
        Self::with_whitelist(enumerate, PublishedWhitelist::default())
    }

    pub fn with_whitelist<F>(enumerate: F, whitelist: PublishedWhitelist) -> Self
    where
        F: Fn() -> Vec<RawWindow> + Send + Sync + 'static,
    {
        Self {
            enumerate: Arc::new(enumerate),
            whitelist,
        }
    }

    /// 从 published.json 文本构造。非法 JSON 返回 `Err`（fail-closed，P2-37）——
    /// 调用方必须显式处理损坏，不静默降级成空白名单（空名单 = 全量放行）。
    pub fn from_whitelist_json<F>(enumerate: F, json: &str) -> Result<Self, String>
    where
        F: Fn() -> Vec<RawWindow> + Send + Sync + 'static,
    {
        Ok(Self::with_whitelist(
            enumerate,
            PublishedWhitelist::parse(json)?,
        ))
    }
}

impl WindowListProvider for FilteringWindowProvider {
    fn list_windows(&self) -> Vec<WindowInfo> {
        let raw = (self.enumerate)();
        build_window_list(raw, &self.whitelist)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_appstream::{Rect, WindowId};

    fn raw(hwnd: u64, title: &str, exe: &str) -> RawWindow {
        RawWindow {
            hwnd,
            title: title.into(),
            pid: 100 + hwnd as u32,
            exe: exe.into(),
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
            z: hwnd as u32,
            owner: 0,
            popup: false,
            tool_window: false,
            app_window: false,
            cloaked: false,
        }
    }

    #[test]
    fn provider_runs_full_filter_pipeline_on_enumerated_raw_windows() {
        let provider = FilteringWindowProvider::new(|| {
            vec![
                raw(1, "记事本", r"C:\Windows\System32\notepad.exe"),
                raw(2, "搜索", r"C:\Windows\System32\SearchHost.exe"), // 系统进程
                raw(3, "   ", r"C:\App\x.exe"),                        // 无标题
            ]
        });
        let list = provider.list_windows();
        assert_eq!(list.len(), 1, "应只保留记事本，实际: {:?}", list);
        assert_eq!(list[0].title, "记事本");
        assert_eq!(list[0].id, WindowId(1));
    }

    #[test]
    fn provider_honors_whitelist_from_json() {
        let provider = FilteringWindowProvider::from_whitelist_json(
            || {
                vec![
                    raw(1, "Word", r"C:\Office\WINWORD.EXE"),
                    raw(2, "Excel", r"C:\Office\EXCEL.EXE"),
                ]
            },
            r#"{"exes":["c:\\office\\winword.exe"]}"#,
        )
        .expect("合法白名单 JSON 必须能构造 provider");
        let list = provider.list_windows();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Word");
    }

    #[test]
    fn corrupt_whitelist_json_is_rejected_not_silently_opened() {
        // P2-37：损坏的白名单必须报错（fail-closed），不能静默降级成全量放行。
        let err = FilteringWindowProvider::from_whitelist_json(Vec::new, "{not json")
            .err()
            .expect("损坏的白名单必须返回 Err");
        assert!(err.contains("白名单损坏"), "实际错误：{}", err);
    }

    #[test]
    fn provider_returns_empty_for_empty_enumeration_not_error() {
        // 空清单是真实枚举结果：与「未注入 provider」的 app_error 语义不同。
        let provider = FilteringWindowProvider::new(Vec::new);
        assert!(provider.list_windows().is_empty());
    }

    #[test]
    fn provider_re_enumerates_on_each_call() {
        // 每次 list_windows 都重新枚举，刷新才有意义（不能缓存首轮清单）。
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let provider = FilteringWindowProvider::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
            vec![raw(1, "A", "a.exe")]
        });
        assert_eq!(provider.list_windows().len(), 1);
        assert_eq!(provider.list_windows().len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
