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
}

/// 默认排除的系统进程（basename，小写比较）。
/// 来自设计 §2.4 过滤规则第 2 条，按 C14/D9 实测补充常见宿主。
pub const DEFAULT_SYSTEM_EXCLUDES: &[&str] = &[
    "explorer.exe", "dwm.exe", "svchost.exe", "csrss.exe", "searchhost.exe",
    "sihost.exe", "startmenuexperiencehost.exe", "shellapplicationmanager.exe",
    "winlogon.exe", "lsass.exe", "services.exe", "fontdrvhost.exe",
];

/// 发布白名单文件格式（A 机 `published.json`）。列表为空时退化为 V1 全量。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PublishedWhitelist {
    #[serde(default)]
    pub exes: Vec<String>,
}

impl PublishedWhitelist {
    /// 解析白名单；非法 JSON 一律降级为空（fail-safe：不误伤可见窗口）。
    pub fn parse(s: &str) -> Self {
        serde_json::from_str(s).unwrap_or_default()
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

/// 对候选窗口执行四级过滤，输出可发送到控制端的窗口清单。
/// 顺序稳定（保持枚举顺序），同名窗口由 UI 层用 `(PID n)` 消歧。
pub fn filter_windows(candidates: Vec<CandidateWindow>, whitelist: &PublishedWhitelist) -> Vec<WindowInfo> {
    candidates
        .into_iter()
        .filter(|c| {
            if !c.visible || c.minimized || c.secure_desktop {
                return false;
            }
            let name = basename_lower(&c.exe);
            if DEFAULT_SYSTEM_EXCLUDES.iter().any(|x| *x == name) {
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
                rect: Rect { x: 0, y: 0, w: 800, h: 600 },
                dpi: 96,
            },
            exe: exe.into(),
            visible: true,
            minimized: false,
            secure_desktop: false,
        }
    }

    #[test]
    fn filters_system_processes() {
        let list = vec![
            candidate("桌面", 1, r"C:\Windows\explorer.exe"),
            candidate("记事本", 2, r"C:\Windows\System32\notepad.exe"),
            candidate("搜索", 3, r"C:\Windows\System32\SearchHost.exe"),
        ];
        let out = filter_windows(list, &PublishedWhitelist::default());
        assert_eq!(out.len(), 1);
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
        let out = filter_windows(vec![hidden, min, secure, ok], &PublishedWhitelist::default());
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
    fn empty_whitelist_degrades_to_full_list() {
        let list = vec![candidate("A", 1, "a.exe"), candidate("B", 2, "b.exe")];
        let out = filter_windows(list.clone(), &PublishedWhitelist::default());
        assert_eq!(out.len(), 2);
        let out2 = filter_windows(list, &PublishedWhitelist::parse("{bad json"));
        assert_eq!(out2.len(), 2);
    }

    #[test]
    fn display_label_disambiguates_duplicate_titles() {
        let info = candidate("无标题", 1234, "chrome.exe").info;
        assert_eq!(display_label(&info, false), "无标题");
        assert_eq!(display_label(&info, true), "无标题 (PID 1234)");
    }
}
