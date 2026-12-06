//! A 机发布白名单管理（F18，纯逻辑部分）。
//!
//! `published.json` 列出允许映射到 B 的 exe 路径。空列表 = V1 全量（不破坏第一版）。
//! 设计 docs/APP-MAPPING-DESIGN.md §2.4 V2：A 机托盘勾选窗口 → 写白名单 → B 面板只显示已发布项。
//! 文件 IO 留运行时薄壳，这里只做集合操作与序列化。

use crate::filter::PublishedWhitelist;

/// 比较两个 Windows 路径是否等价：忽略大小写/首尾空白/斜杠方向。
fn normalize(path: &str) -> String {
    path.trim().replace('/', "\\").to_ascii_lowercase()
}

/// 发布一个 exe（幂等）。返回是否发生变化。
pub fn publish(list: &mut PublishedWhitelist, exe: &str) -> bool {
    let exe = normalize(exe);
    if list.exes.iter().any(|p| normalize(p) == exe) {
        return false;
    }
    list.exes.push(exe);
    true
}

/// 取消发布（幂等）。返回是否发生变化。
pub fn unpublish(list: &mut PublishedWhitelist, exe: &str) -> bool {
    let exe = normalize(exe);
    let before = list.exes.len();
    list.exes.retain(|p| normalize(p) != exe);
    list.exes.len() != before
}

/// 批量替换白名单（对应 `app_published` 消息）。去重并保持顺序。
pub fn replace(list: &mut PublishedWhitelist, exes: &[String]) {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for exe in exes {
        let n = normalize(exe);
        if seen.insert(n.clone()) {
            out.push(n);
        }
    }
    list.exes = out;
}

/// 序列化为 published.json 文本（稳定排序，便于 diff 与人工核对）。
pub fn to_json(list: &PublishedWhitelist) -> String {
    let mut exes = list.exes.clone();
    exes.sort();
    serde_json::to_string_pretty(&PublishedWhitelist { exes }).unwrap_or_else(|_| "{\"exes\":[]}".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_is_idempotent_and_case_insensitive() {
        let mut list = PublishedWhitelist::default();
        assert!(publish(&mut list, r"C:\Program Files\App.exe"));
        assert!(!publish(&mut list, r"c:\program files\APP.EXE"));
        assert_eq!(list.exes.len(), 1);
    }

    #[test]
    fn unpublish_removes_matching_entry() {
        let mut list = PublishedWhitelist {
            exes: vec![r"c:\a.exe".into(), r"c:\b.exe".into()],
        };
        assert!(unpublish(&mut list, r"C:\A.EXE"));
        assert_eq!(list.exes, vec![r"c:\b.exe"]);
        assert!(!unpublish(&mut list, r"C:\missing.exe"));
    }

    #[test]
    fn replace_deduplicates_and_normalizes() {
        let mut list = PublishedWhitelist::default();
        replace(
            &mut list,
            &[
                r"C:\A.exe".into(),
                r"c:\a.EXE".into(),
                "C:/b.exe".into(),
            ],
        );
        assert_eq!(list.exes, vec![r"c:\a.exe", r"c:\b.exe"]);
    }

    #[test]
    fn serialized_json_is_stable() {
        let mut list = PublishedWhitelist::default();
        publish(&mut list, r"C:\b.exe");
        publish(&mut list, r"C:\a.exe");
        let json = to_json(&list);
        let expected = r#"{
  "exes": [
    "c:\\a.exe",
    "c:\\b.exe"
  ]
}"#;
        assert_eq!(json, expected);
        // 回环：PublishedWhitelist::parse 能读回；to_json 会排序，期望值是排序后的顺序
        let back = PublishedWhitelist::parse(&json);
        assert_eq!(back.exes, vec![r"c:\a.exe", r"c:\b.exe"]);
    }

    #[test]
    fn empty_list_degrades_to_full_visibility() {
        let list = PublishedWhitelist::default();
        assert!(list.exes.is_empty());
        // filter::PublishedWhitelist::accepts 在空列表时返回 true（已由 filter 测试覆盖）
        assert_eq!(to_json(&list), "{\n  \"exes\": []\n}");
    }
}
