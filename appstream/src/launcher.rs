//! V3 快捷方式启动（F17，纯逻辑部分）。
//!
//! 设计 docs/APP-MAPPING-DESIGN.md §2.4：B 机 `.kvmapp` 清单 → app_launch →
//! A 机 CreateProcess + 轮询窗口 → app_launched / app_launch_failed。
//! 本模块只做与 Win32 无关的部分：清单解析、幂等状态机、主窗口选择、失败分类。
//! CreateProcess / EnumWindows / IShellLink 留 `#[cfg(windows)]` 薄壳。

use kvm_mapping::{WindowId, WindowInfo};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

/// `.kvmapp` 清单（JSON 纯文本，可手工编辑）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KvmApp {
    pub name: String,
    pub exe: String,
    #[serde(default)]
    pub args: String,
    /// B 机本地图标路径，不传输 A 机图标（设计 §2.4）。
    #[serde(default)]
    pub icon: String,
    #[serde(default = "default_window_match")]
    pub window_match: String,
}

fn default_window_match() -> String {
    "main".into()
}

/// 清单校验错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    EmptyName,
    EmptyExe,
    NotAbsolutePath,
    PathTraversal,
    InvalidWindowMatch,
    InvalidJson,
}

/// 解析并校验 `.kvmapp`。失败返回明确原因，供 CLI 提示。
pub fn parse_kvmapp(s: &str) -> Result<KvmApp, ManifestError> {
    let app: KvmApp = serde_json::from_str(s).map_err(|_| ManifestError::InvalidJson)?;
    if app.name.trim().is_empty() {
        return Err(ManifestError::EmptyName);
    }
    if app.exe.trim().is_empty() {
        return Err(ManifestError::EmptyExe);
    }
    // Windows 绝对路径：盘符开头（C:\...）或 UNC（\\host\...）。
    let exe = app.exe.trim();
    let absolute = (exe.len() >= 3
        && exe.as_bytes()[0].is_ascii_alphabetic()
        && exe.as_bytes()[1] == b':'
        && (exe.as_bytes()[2] == b'\\' || exe.as_bytes()[2] == b'/'))
        || exe.starts_with("\\\\");
    if !absolute {
        return Err(ManifestError::NotAbsolutePath);
    }
    if exe.split(['\\', '/']).any(|seg| seg == "..") {
        return Err(ManifestError::PathTraversal);
    }
    if app.window_match != "main" {
        return Err(ManifestError::InvalidWindowMatch);
    }
    Ok(app)
}

/// 启动失败原因（对应协议 `app_launch_failed.reason`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchFailure {
    NotFound,
    ElevationRequired,
    Timeout,
}

impl LaunchFailure {
    pub fn as_str(&self) -> &'static str {
        match self {
            LaunchFailure::NotFound => "not_found",
            LaunchFailure::ElevationRequired => "elevation_required",
            LaunchFailure::Timeout => "timeout",
        }
    }
}

/// CreateProcess 错误码 → 失败分类。740 = ERROR_ELEVATION_REQUIRED。
pub fn classify_create_error(code: u32) -> LaunchFailure {
    if code == 740 {
        LaunchFailure::ElevationRequired
    } else {
        LaunchFailure::NotFound
    }
}

/// 启动结果：成功拿到窗口，或失败原因。
#[derive(Debug, Clone, PartialEq)]
pub enum LaunchOutcome {
    Launched { window_id: WindowId, pid: u32 },
    Failed(LaunchFailure),
}

/// 启动幂等缓存上限（P2-35）：只保留最近这么多条 seq 结果。
/// 每次启动/重试都会新增一条 seq→结果，旧实现 HashMap 无上限、进程长跑会持续
/// 增长；64 条足够覆盖"重连后重放最近若干次启动"的窗口，超出时淘汰最老（最小 seq）。
pub const MAX_TRACKED_LAUNCHES: usize = 64;

/// 幂等缓存：seq → 结果。重发同一 seq 直接回缓存结果，**不再 CreateProcess**（设计 §2.4.1）。
///
/// P2-35：容量有界（`MAX_TRACKED_LAUNCHES`），写满后淘汰最老的 seq。
#[derive(Debug, Default)]
pub struct LaunchTracker {
    results: HashMap<u64, LaunchOutcome>,
    /// 最近一次成功启动的 PID，供轮询窗口时按 PID 过滤。
    last_pid: Option<u32>,
}

impl LaunchTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次启动结果。同一 seq 重复调用会被忽略（first-write-wins）。
    /// 缓存达到 `MAX_TRACKED_LAUNCHES` 时先淘汰 seq 最小（最老）的一条。
    pub fn record(&mut self, seq: u64, outcome: LaunchOutcome) -> bool {
        if self.results.contains_key(&seq) {
            return false;
        }
        if self.results.len() >= MAX_TRACKED_LAUNCHES {
            if let Some(oldest) = self.results.keys().copied().min() {
                self.results.remove(&oldest);
            }
        }
        if let LaunchOutcome::Launched { pid, .. } = &outcome {
            self.last_pid = Some(*pid);
        }
        self.results.insert(seq, outcome);
        true
    }

    /// 查询 seq 的结果。Some = 已处理过（含失败），调用方应直接回缓存；None = 新 seq，需执行启动。
    pub fn get(&self, seq: u64) -> Option<&LaunchOutcome> {
        self.results.get(&seq)
    }

    pub fn last_pid(&self) -> Option<u32> {
        self.last_pid
    }

    /// 已缓存条目数（诊断用）。
    pub fn len(&self) -> usize {
        self.results.len()
    }

    pub fn is_empty(&self) -> bool {
        self.results.is_empty()
    }
}

/// 默认启动窗口等待超时（设计 §2.4.2：5s）。
pub const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(5);

/// 主窗口选择：同 PID 的候选窗口中取面积最大的可见窗口（对应 `GetMainWindow`）。
/// 面积相等时取 title 字典序靠前的，保证确定性。
pub fn pick_main_window(candidates: &[WindowInfo], pid: u32) -> Option<WindowId> {
    candidates
        .iter()
        .filter(|w| w.pid == pid && w.rect.w > 0 && w.rect.h > 0)
        .max_by(|a, b| {
            let area_a = a.rect.w as u64 * a.rect.h as u64;
            let area_b = b.rect.w as u64 * b.rect.h as u64;
            area_a.cmp(&area_b).then_with(|| b.title.cmp(&a.title))
        })
        .map(|w| w.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_mapping::Rect;

    fn win(id: u64, pid: u32, w: u32, h: u32) -> WindowInfo {
        WindowInfo {
            id: WindowId(id),
            title: format!("w{}", id),
            pid,
            rect: Rect { x: 0, y: 0, w, h },
            dpi: 96,
        }
    }

    #[test]
    fn parses_valid_kvmapp() {
        let s = r#"{
            "name": "A 机的 Word",
            "exe": "C:\\Program Files\\Office\\WINWORD.EXE",
            "args": "/w",
            "icon": "C:\\Icons\\word.ico"
        }"#;
        let app = parse_kvmapp(s).unwrap();
        assert_eq!(app.name, "A 机的 Word");
        assert_eq!(app.exe, r"C:\Program Files\Office\WINWORD.EXE");
        assert_eq!(app.window_match, "main");
    }

    #[test]
    fn rejects_invalid_manifests() {
        assert_eq!(
            parse_kvmapp("{bad").unwrap_err(),
            ManifestError::InvalidJson
        );
        assert_eq!(
            parse_kvmapp(r#"{"name":"","exe":"C:\\a.exe"}"#).unwrap_err(),
            ManifestError::EmptyName
        );
        assert_eq!(
            parse_kvmapp(r#"{"name":"a","exe":"notepad.exe"}"#).unwrap_err(),
            ManifestError::NotAbsolutePath
        );
        assert_eq!(
            parse_kvmapp(r#"{"name":"a","exe":"C:\\a\\..\\b.exe"}"#).unwrap_err(),
            ManifestError::PathTraversal
        );
        assert_eq!(
            parse_kvmapp(r#"{"name":"a","exe":"C:\\a.exe","window_match":"other"}"#).unwrap_err(),
            ManifestError::InvalidWindowMatch
        );
    }

    #[test]
    fn accepts_unc_path() {
        let app = parse_kvmapp(r#"{"name":"a","exe":"\\\\host\\share\\app.exe"}"#).unwrap();
        assert!(app.exe.starts_with("\\\\"));
    }

    #[test]
    fn classifies_elevation_required() {
        assert_eq!(classify_create_error(740), LaunchFailure::ElevationRequired);
        assert_eq!(classify_create_error(2), LaunchFailure::NotFound);
        assert_eq!(LaunchFailure::Timeout.as_str(), "timeout");
    }

    #[test]
    fn duplicate_seq_returns_cached_result_without_relaunch() {
        let mut t = LaunchTracker::new();
        let outcome = LaunchOutcome::Launched {
            window_id: WindowId(42),
            pid: 1234,
        };
        assert!(t.record(7, outcome.clone()));
        // 重发同一 seq：不覆盖、不重复创建
        assert!(!t.record(7, LaunchOutcome::Failed(LaunchFailure::NotFound)));
        assert_eq!(t.get(7), Some(&outcome));
        assert_eq!(t.len(), 1);
        assert_eq!(t.last_pid(), Some(1234));
    }

    #[test]
    fn failed_launch_is_also_cached() {
        let mut t = LaunchTracker::new();
        t.record(9, LaunchOutcome::Failed(LaunchFailure::Timeout));
        assert_eq!(
            t.get(9),
            Some(&LaunchOutcome::Failed(LaunchFailure::Timeout))
        );
        assert_eq!(t.last_pid(), None);
    }

    #[test]
    fn cache_is_bounded_and_evicts_oldest_seq() {
        // P2-35：长跑/大量启动不能让缓存无限增长；超上限淘汰最老（最小 seq）。
        let mut t = LaunchTracker::new();
        let total = MAX_TRACKED_LAUNCHES as u64 + 10;
        for seq in 1..=total {
            assert!(t.record(
                seq,
                LaunchOutcome::Launched {
                    window_id: WindowId(seq),
                    pid: seq as u32,
                }
            ));
            assert!(
                t.len() <= MAX_TRACKED_LAUNCHES,
                "缓存不得超上限，实际 {}",
                t.len()
            );
        }
        assert_eq!(t.len(), MAX_TRACKED_LAUNCHES);
        assert_eq!(t.get(1), None, "最老的 seq 应被淘汰");
        assert_eq!(t.get(10), None, "前 10 条都应被淘汰");
        assert!(t.get(11).is_some(), "保留最近 MAX_TRACKED_LAUNCHES 条");
        assert!(t.get(total).is_some(), "最新一条必须在");
        // 最近一次成功启动的 PID 仍指向最新记录。
        assert_eq!(t.last_pid(), Some(total as u32));
    }

    #[test]
    fn picks_largest_window_for_pid() {
        let candidates = vec![
            win(1, 100, 800, 600),
            win(2, 200, 1920, 1080),
            win(3, 100, 1024, 768),
            win(4, 100, 0, 0), // 零尺寸排除
        ];
        assert_eq!(pick_main_window(&candidates, 100), Some(WindowId(3)));
        assert_eq!(pick_main_window(&candidates, 999), None);
    }

    #[test]
    fn launch_timeout_is_five_seconds() {
        assert_eq!(DEFAULT_LAUNCH_TIMEOUT, Duration::from_secs(5));
    }
}
