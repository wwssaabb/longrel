//! 应用映射窗口清单探针：直接把“枚举 → 过滤”的最终结果打出来，用于核对
//! 面板上到底该列出哪些窗口。
//!
//! 用途：面板“刷新”看到的东西是这条流水线的输出，排查“为什么托盘/小组件也列出来”
//! 时，先在终端把原始字段和过滤结论都看一遍，比盯着 UI 猜快得多。
//!
//! 用法（需要真实枚举能力，故带上 `app-windows` 特性）：
//!   cargo +stable run -p kvm-appstream --features wgc-real --example window_list_probe
//!
//! 输出每个候选窗口的关键判定位：可见/最小化/工具窗/强制任务栏/隐身/有 owner/尺寸，
//! 末尾给出过滤后清单。

#[cfg(all(windows, feature = "wgc-real"))]
fn main() {
    use kvm_appstream::enum_windows::{build_window_list, to_candidate, RawWindow};
    use kvm_appstream::filter::PublishedWhitelist;

    let raw: Vec<RawWindow> = kvm_appstream::enum_windows_win::enumerate_top_level_windows();
    println!("枚举到 {} 个顶层可见窗口\n", raw.len());

    let kept = build_window_list(raw.clone(), &PublishedWhitelist::default());
    let kept_ids: std::collections::HashSet<u64> = kept.iter().map(|w| w.id.0).collect();

    println!(
        "{:<10} {:<6} {:>11} {:<5} {:<6} {:<5} {:<5} {:<6} {:<7} {}",
        "hwnd", "pid", "尺寸", "可见", "最小化", "工具", "任务栏", "隐身", "有owner", "标题"
    );
    for w in &raw {
        let c = to_candidate(w);
        let mark = if kept_ids.contains(&c.info.id.0) {
            "✔"
        } else {
            "·"
        };
        println!(
            "{} {:<9} {:<6} {:>11} {:<5} {:<6} {:<5} {:<5} {:<6} {:<7} {}",
            mark,
            w.hwnd,
            w.pid,
            format!("{}×{}", w.rect.w, w.rect.h),
            if c.visible { "是" } else { "否" },
            if c.minimized { "是" } else { "否" },
            if c.tool_window { "是" } else { "否" },
            if c.app_window { "是" } else { "否" },
            if c.cloaked { "是" } else { "否" },
            if c.owned { "是" } else { "否" },
            truncate(&w.title, 40)
        );
    }

    println!("\n过滤后清单（面板应只显示这些）：{} 个", kept.len());
    for w in &kept {
        println!(
            "  id={} pid={} {}×{} {}",
            w.id.0, w.pid, w.rect.w, w.rect.h, w.title
        );
    }
}

#[cfg(all(windows, feature = "wgc-real"))]
fn truncate(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    format!("{}…", chars[..max].iter().collect::<String>())
}

#[cfg(not(all(windows, feature = "wgc-real")))]
fn main() {
    eprintln!("window_list_probe 需要真实枚举：cargo +stable run -p kvm-appstream --features wgc-real --example window_list_probe");
    std::process::exit(2);
}
