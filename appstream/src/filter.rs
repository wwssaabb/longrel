//! 窗口清单过滤规则（docs/APP-MAPPING-DESIGN.md §2.4 V1 四级过滤）。
//!
//! 纯逻辑：不依赖 Win32，便于 TDD。枚举端采集候选窗口后交给本模块过滤，
//! 通过后才转成 `WindowInfo` 发往控制端面板。

use kvm_mapping::WindowInfo;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 枚举阶段的候选窗口：携带过滤所需的元数据，这些数据不进入协议。
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateWindow {
    pub info: WindowInfo,
    /// 宿主进程的可执行文件名（仅 basename 参与系统进程过滤）。
    pub exe: String,
    /// 顶层且可见。
    pub visible: bool,
    /// 最小化窗口不列入（WGC 抓不到，见设计 §4.3）。
    pub minimized: bool,
    /// UAC / 安全桌面窗口，WGC 抓不到。
    pub secure_desktop: bool,
    /// WS_EX_TOOLWINDOW：工具窗/托盘浮层，一般没有任务栏按钮。
    pub tool_window: bool,
    /// WS_EX_APPWINDOW：强制有任务栏按钮，压过 tool_window。
    pub app_window: bool,
    /// DWM cloaked：UWP 挂起或不在当前虚拟桌面，用户看不到。
    pub cloaked: bool,
    /// 有 owner 窗口 = 附属窗（对话框、子面板），按“有窗口的应用”口径不单列。
    pub owned: bool,
}

/// 面板只列“有窗口的应用”，因此可交互窗口的最小尺寸阈值。
///
/// 托盘态窗口（实测 191×40）、桌面小组件（实测 42×294）、桌面吉祥物（实测 126×126）
/// 都低于这个门槛；正常应用窗口远大于它，误伤风险低。
pub const MIN_MAPPABLE_WIDTH: u32 = 160;
pub const MIN_MAPPABLE_HEIGHT: u32 = 120;

/// 默认排除的系统进程（basename，小写比较）。
/// 来自设计 §2.4 过滤规则第 2 条，按 C14/D9 实测补充常见宿主。
///
/// 注意这里**不排 explorer.exe**：真机上文件夹窗口（标题形如「文档 - 文件资源管理器」）
/// 是用户正经要映射的对象，而桌面本体（`Program Manager`）已经被 WS_EX_TOOLWINDOW
/// 规则排掉了，不需要靠进程名连带误伤。
pub const DEFAULT_SYSTEM_EXCLUDES: &[&str] = &[
    "dwm.exe",
    "svchost.exe",
    "csrss.exe",
    "searchhost.exe",
    "sihost.exe",
    "startmenuexperiencehost.exe",
    "shellapplicationmanager.exe",
    "winlogon.exe",
    "lsass.exe",
    "services.exe",
    "fontdrvhost.exe",
];

/// 本产品自身的进程：把启动器窗口列进“可映射应用”没有意义（自己映射自己）。
pub const PRODUCT_SELF_EXCLUDES: &[&str] = &["kvm-launcher.exe", "kvm-bridge.exe"];

/// 发布白名单文件格式（A 机 `published.json`）。列表为空时退化为 V1 全量。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PublishedWhitelist {
    #[serde(default)]
    pub exes: Vec<String>,
}

impl PublishedWhitelist {
    /// 解析白名单。非法 JSON / 字段类型不符一律返回 `Err`（fail-closed，P2-37）。
    ///
    /// 旧实现 `unwrap_or_default()` 把损坏文件静默降级为空白名单，而空白名单在
    /// `accepts` 里等于「全量放行」——损坏即对所有窗口敞开，与全仓 fail-closed
    /// 纪律相反。合法的显式空列表（`{"exes":[]}`）仍按 V1 语义退化为全量。
    pub fn parse(s: &str) -> Result<Self, String> {
        serde_json::from_str::<Self>(s).map_err(|e| format!("published 白名单损坏：{}", e))
    }

    fn accepts(&self, exe: &str) -> bool {
        if self.exes.is_empty() {
            return true;
        }
        self.exes.iter().any(|p| paths_equal(p, exe))
    }
}

/// Windows 路径比较：忽略大小写与首尾空白。第一版不做 8.3 短名/符号链接归一。
fn paths_equal(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn basename_lower(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_ascii_lowercase()
}

/// 对候选窗口执行过滤，输出可发送到控制端的窗口清单。
/// 顺序稳定（保持枚举顺序），同名窗口由 UI 层用 `(PID n)` 消歧。
///
/// 口径是**“有任务栏按钮的应用窗口”**，不追求列出所有可见窗口：
/// 用户要的是“在系统底部栏上的应用”，所以托盘态、桌面小组件、吉祥物、
/// 对话框/子面板一律不列。
pub fn filter_windows(
    candidates: Vec<CandidateWindow>,
    whitelist: &PublishedWhitelist,
) -> Vec<WindowInfo> {
    candidates
        .into_iter()
        .filter(|c| {
            if !c.visible || c.minimized || c.secure_desktop {
                return false;
            }
            // 看不见的窗口：UWP 挂起、别的虚拟桌面上的窗口
            if c.cloaked {
                return false;
            }
            // 工具窗没有任务栏按钮；WS_EX_APPWINDOW 显式要求上任务栏时例外
            if c.tool_window && !c.app_window {
                return false;
            }
            // 有 owner 的是附属窗（对话框/子面板），不单列
            if c.owned {
                return false;
            }
            // 尺寸门槛：托盘态、小组件、吉祥物都在这之下
            if c.info.rect.w < MIN_MAPPABLE_WIDTH || c.info.rect.h < MIN_MAPPABLE_HEIGHT {
                return false;
            }
            let name = basename_lower(&c.exe);
            if DEFAULT_SYSTEM_EXCLUDES.iter().any(|x| *x == name) {
                return false;
            }
            if PRODUCT_SELF_EXCLUDES.iter().any(|x| *x == name) {
                return false;
            }
            whitelist.accepts(&c.exe)
        })
        .map(|c| c.info)
        .collect()
}

/// 面板消歧标签：同名窗口附加 PID。UI 文案唯一来源见 ui/STATES.md §2.1。
pub fn display_label(info: &WindowInfo, duplicate_title: bool) -> String {
    if duplicate_title {
        format!("{} (PID {})", info.title, info.pid)
    } else {
        info.title.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_mapping::{Rect, WindowId};

    fn candidate(title: &str, pid: u32, exe: &str) -> CandidateWindow {
        CandidateWindow {
            info: WindowInfo {
                id: WindowId(pid as u64),
                title: title.into(),
                pid,
                rect: Rect {
                    x: 0,
                    y: 0,
                    w: 800,
                    h: 600,
                },
                dpi: 96,
            },
            exe: exe.into(),
            visible: true,
            minimized: false,
            secure_desktop: false,
            tool_window: false,
            app_window: false,
            cloaked: false,
            owned: false,
        }
    }

    #[test]
    fn filters_system_processes() {
        // 桌面本体（Program Manager）由 tool_window 规则排掉，不靠 exe 名连带误伤
        let mut desktop = candidate("Program Manager", 1, r"C:\Windows\explorer.exe");
        desktop.tool_window = true;
        let list = vec![
            desktop,
            candidate("文档 - 文件资源管理器", 4, r"C:\Windows\explorer.exe"),
            candidate("记事本", 2, r"C:\Windows\System32\notepad.exe"),
            candidate("搜索", 3, r"C:\Windows\System32\SearchHost.exe"),
        ];
        let out = filter_windows(list, &PublishedWhitelist::default());
        assert_eq!(out.len(), 2, "文件夹窗口是正经应用，搜索宿主不是");
        assert_eq!(out[0].title, "文档 - 文件资源管理器");
        assert_eq!(out[1].title, "记事本");
    }

    #[test]
    fn filters_own_product_windows() {
        let list = vec![
            candidate("Longrel", 1, r"C:\Longrel\kvm-launcher.exe"),
            candidate("应用映射", 2, r"C:\Longrel\kvm-launcher.exe"),
            candidate("记事本", 3, r"C:\Windows\System32\notepad.exe"),
        ];
        let out = filter_windows(list, &PublishedWhitelist::default());
        assert_eq!(out.len(), 1, "自己映射自己没意义");
        assert_eq!(out[0].title, "记事本");
    }

    #[test]
    fn filters_hidden_minimized_and_secure() {
        let mut hidden = candidate("隐藏", 1, "app.exe");
        hidden.visible = false;
        let mut min = candidate("最小化", 2, "app.exe");
        min.minimized = true;
        let mut secure = candidate("UAC", 3, "app.exe");
        secure.secure_desktop = true;
        let ok = candidate("正常", 4, "app.exe");
        let out = filter_windows(
            vec![hidden, min, secure, ok],
            &PublishedWhitelist::default(),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "正常");
    }

    #[test]
    fn whitelist_restricts_windows_and_is_case_insensitive() {
        let list = vec![
            candidate("Word", 1, r"C:\Program Files\Office\WINWORD.EXE"),
            candidate("记事本", 2, r"C:\Windows\System32\notepad.exe"),
        ];
        let wl = PublishedWhitelist {
            exes: vec![r"c:\program files\office\winword.exe".into()],
        };
        let out = filter_windows(list, &wl);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "Word");
    }

    #[test]
    fn empty_whitelist_degrades_to_full_list_but_corrupt_json_is_rejected() {
        let list = vec![candidate("A", 1, "a.exe"), candidate("B", 2, "b.exe")];
        let out = filter_windows(list.clone(), &PublishedWhitelist::default());
        assert_eq!(out.len(), 2);
        // P2-37：显式空列表合法（V1 全量）；但**损坏**的 JSON 必须报错，
        // 不能静默降级成空白名单从而放行所有窗口。
        let parse_err = PublishedWhitelist::parse("{bad json").unwrap_err();
        assert!(parse_err.contains("白名单损坏"), "实际错误：{}", parse_err);
        assert!(PublishedWhitelist::parse(r#"{"exes": 123}"#).is_err());
        assert!(PublishedWhitelist::parse("").is_err());
        let ok = PublishedWhitelist::parse(r#"{"exes": []}"#).expect("显式空列表是合法配置");
        assert_eq!(filter_windows(list, &ok).len(), 2);
    }

    #[test]
    fn display_label_disambiguates_duplicate_titles() {
        let info = candidate("无标题", 1234, "chrome.exe").info;
        assert_eq!(display_label(&info, false), "无标题");
        assert_eq!(display_label(&info, true), "无标题 (PID 1234)");
    }
}

#[cfg(test)]
mod taskbar_only {
    use super::*;
    use kvm_mapping::{Rect, WindowId};

    /// 真机清单里出现过的窗口形状：尺寸按实测填，便于回归“是不是又混进来了”。
    fn cand(title: &str, w: u32, h: u32) -> CandidateWindow {
        CandidateWindow {
            info: WindowInfo {
                id: WindowId(w as u64 * 1000 + h as u64),
                title: title.into(),
                pid: 1000,
                rect: Rect { x: 0, y: 0, w, h },
                dpi: 96,
            },
            exe: r"C:/App/demo.exe".into(),
            visible: true,
            minimized: false,
            secure_desktop: false,
            tool_window: false,
            app_window: false,
            cloaked: false,
            owned: false,
        }
    }

    #[test]
    fn keeps_real_application_window() {
        let list = vec![cand("WorkBuddy", 2560, 1392)];
        let out = filter_windows(list, &PublishedWhitelist::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "WorkBuddy");
    }

    #[test]
    fn drops_tray_widget_and_mascot_by_size() {
        // 实测：托盘态 191×40、桌面小组件 42×294、桌面吉祥物 126×126、隐藏窗口 0×0
        let list = vec![
            cand("小火箭托盘态", 191, 40),
            cand("腾讯电脑管家-桌面小组件", 42, 294),
            cand("ASUSMascot", 126, 126),
            cand("安装", 0, 0),
            cand("设置", 2560, 1552),
        ];
        let out = filter_windows(list, &PublishedWhitelist::default());
        assert_eq!(out.len(), 1, "只该剩下正经窗口");
        assert_eq!(out[0].title, "设置");
    }

    #[test]
    fn drops_tool_window_unless_explicitly_on_taskbar() {
        let mut tray_popup = cand("托盘弹出窗", 400, 500);
        tray_popup.tool_window = true;
        let mut forced = cand("强制上任务栏", 400, 500);
        forced.tool_window = true;
        forced.app_window = true; // WS_EX_APPWINDOW 压过 WS_EX_TOOLWINDOW

        let out = filter_windows(vec![tray_popup, forced], &PublishedWhitelist::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "强制上任务栏");
    }

    #[test]
    fn drops_owned_and_cloaked_windows() {
        let mut dialog = cand("连接错误", 700, 400);
        dialog.owned = true; // RustDesk 那种附属对话框
        let mut suspended = cand("挂起的 UWP", 900, 600);
        suspended.cloaked = true;

        let out = filter_windows(vec![dialog, suspended], &PublishedWhitelist::default());
        assert!(out.is_empty(), "附属窗和隐身窗都不该列");
    }
}
