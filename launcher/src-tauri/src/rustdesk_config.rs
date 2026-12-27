//! 被控端 RustDesk 直连配置：在启动 RustDesk 进程之前，幂等写入
//! `direct-server='Y'` 与 `direct-access-port='21118'` 到 RustDesk2.toml。
//!
//! 背景（2026-12-08 实测推翻 C17 旧结论）：
//! - RustDesk 的 `direct_server()` 在 `rendezvous_mediator.rs` 里通过
//!   `Config::get_option(OPTION_DIRECT_SERVER)` 读取开关；
//! - `Config::get_option` 读的是**进程启动时一次性加载的内存缓存 CONFIG2**，不是实时读文件；
//! - 所以"进程已启动后再改 toml"无效（这正是 C17 的误判来源），
//!   但"进程启动前写好 + 用 `--server` 模式启动"实测 21118 稳定监听
//!   （本机验证日志：`Direct server listening on: Some(Ok([::]:21118))`）。
//!
//! 纪律：纯逻辑、不依赖 Tauri；只改两个目标 key，保留用户其余配置与注释；
//! 写入走临时文件 + rename 原子替换，避免 RustDesk 读到半截文件。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 直连端口，与 orchestrator/防火墙/MSI 的 21118 保持一致。
pub const DIRECT_PORT: &str = "21118";

/// RustDesk 配置文件路径：`%APPDATA%\RustDesk\config\RustDesk2.toml`。
/// 非 Windows 回退到 `~/.config/RustDesk/RustDesk2.toml`，便于测试与跨平台阅读。
pub fn rustdesk_config_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata)
                .join("RustDesk")
                .join("config")
                .join("RustDesk2.toml");
        }
    }
    dirs_fallback()
        .join(".config")
        .join("RustDesk")
        .join("RustDesk2.toml")
}

fn dirs_fallback() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 需要写入 `[options]` 段的目标键（有序）。
const DIRECT_KEYS: [(&str, &str); 3] = [
    ("direct-server", "Y"),
    ("direct-access-port", DIRECT_PORT),
    ("stop-service", "N"),
];

/// 把 RustDesk2.toml 改写为"直连开启"状态（纯文本变换，便于单测）。
///
/// 一次遍历同时处理所有目标键，避免"多次调用互相把上次追加的键当成新行"的干扰。
/// 只做逐行文本替换，不引 serde/toml 依赖：RustDesk2.toml 结构固定，
/// 逐行处理能完整保留用户原有的注释、空行与其他键的顺序。
/// 幂等：值已是目标值时不产生变更（返回 false）。
pub fn render_direct_toml(text: &str) -> (String, bool) {
    let mut changed = false;
    let mut in_options = false;
    // 记录每个目标键是否已在 [options] 段内出现；段结束时补齐未出现的。
    let mut seen = [false; DIRECT_KEYS.len()];
    let mut out: Vec<String> = Vec::with_capacity(text.lines().count() + 6);

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            // 离开 [options] 前，把段内尚未出现的目标键补齐。
            if in_options {
                for (idx, (key, val)) in DIRECT_KEYS.iter().enumerate() {
                    if !seen[idx] {
                        out.push(format!("{} = '{}'", key, val));
                        seen[idx] = true;
                        changed = true;
                    }
                }
            }
            in_options = trimmed == "[options]";
            out.push(line.to_string());
            continue;
        }

        let mut replaced = false;
        if in_options {
            if let Some(eq) = trimmed.find('=') {
                let k = trimmed[..eq].trim();
                for (idx, (key, val)) in DIRECT_KEYS.iter().enumerate() {
                    if k == *key {
                        let target = format!("{} = '{}'", key, val);
                        if trimmed[eq + 1..].trim() != format!("'{}'", val) {
                            changed = true;
                        }
                        out.push(target);
                        seen[idx] = true;
                        replaced = true;
                        break;
                    }
                }
            }
        }
        if !replaced {
            out.push(line.to_string());
        }
    }

    // 文件以 [options] 段结尾：补齐段内未出现的键。
    if in_options {
        for (idx, (key, val)) in DIRECT_KEYS.iter().enumerate() {
            if !seen[idx] {
                out.push(format!("{} = '{}'", key, val));
                seen[idx] = true;
                changed = true;
            }
        }
    }

    // 文件里根本没有 [options] 段：追加段头与全部目标键。
    if !in_options && seen.iter().all(|s| !s) && !text.contains("[options]") {
        if !out.is_empty() && !out.last().map(|l| l.is_empty()).unwrap_or(false) {
            out.push(String::new());
        }
        out.push("[options]".to_string());
        for (key, val) in DIRECT_KEYS.iter() {
            out.push(format!("{} = '{}'", key, val));
        }
        changed = true;
    }

    let mut result = out.join("\n");
    if text.ends_with('\n') {
        result.push('\n');
    }
    (result, changed)
}

/// 原子写入：临时文件 + rename，避免 RustDesk 启动瞬间读到半截配置。
fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("无父目录：{}", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("创建目录 {} 失败：{}", parent.display(), e))?;
    let tmp = path.with_extension("toml.longrel-tmp");
    std::fs::write(&tmp, content)
        .map_err(|e| format!("写入临时配置 {} 失败：{}", tmp.display(), e))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("替换配置 {} 失败：{}", path.display(), e))?;
    Ok(())
}

/// 确保被控端直连配置就位。
///
/// 返回 (配置文件路径, 是否发生变更)。文件不存在时视为空配置新建
/// （正常 MSI 安装下 RustDesk 已生成该文件，这里只是兜底）。
pub fn ensure_direct_access(path: &Path) -> Result<(PathBuf, bool), String> {
    let original = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("读取 {} 失败：{}", path.display(), e)),
    };
    let (rendered, changed) = render_direct_toml(&original);
    if changed {
        atomic_write(path, &rendered)?;
    }
    Ok((path.to_path_buf(), changed))
}

/// 便捷入口：对默认路径执行 ensure_direct_access。
pub fn ensure_direct_access_default() -> Result<(PathBuf, bool), String> {
    ensure_direct_access(&rustdesk_config_path())
}

/// 已配置检查（不写盘）：供诊断/UI 显示真实状态。
pub fn is_direct_access_configured(text: &str) -> bool {
    let options: BTreeMap<&str, &str> = text
        .lines()
        .filter_map(|l| {
            let t = l.trim();
            t.find('=')
                .map(|eq| (t[..eq].trim(), t[eq + 1..].trim().trim_matches('\'')))
        })
        .collect();
    options.get("direct-server") == Some(&"Y")
        && options.get("direct-access-port") == Some(&DIRECT_PORT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_adds_both_keys_when_options_section_exists() {
        let src = "rendezvous_server = 'x'\n\n[options]\nkey = 'abc'\n";
        let (out, changed) = render_direct_toml(src);
        assert!(changed);
        assert!(out.contains("direct-server = 'Y'"));
        assert!(out.contains("direct-access-port = '21118'"));
        assert!(out.contains("key = 'abc'"));
        assert!(out.contains("[options]"));
    }

    #[test]
    fn render_is_idempotent_when_already_configured() {
        let src =
            "[options]\ndirect-server = 'Y'\ndirect-access-port = '21118'\nstop-service = 'N'\n";
        let (out, changed) = render_direct_toml(src);
        assert!(!changed);
        assert_eq!(out, src);
    }

    #[test]
    fn render_updates_wrong_values() {
        let src = "[options]\ndirect-server = 'N'\ndirect-access-port = '9999'\nkeep = 'yes'\n";
        let (out, changed) = render_direct_toml(src);
        assert!(changed);
        assert!(out.contains("direct-server = 'Y'"));
        assert!(out.contains("direct-access-port = '21118'"));
        assert!(out.contains("keep = 'yes'"));
    }

    #[test]
    fn render_appends_options_section_when_missing() {
        let src = "serial = 0\n";
        let (out, changed) = render_direct_toml(src);
        assert!(changed);
        assert!(out.contains("[options]"));
        assert!(is_direct_access_configured(&out));
    }

    #[test]
    fn append_keys_at_end_of_options_section() {
        let src = "[options]\nkey = 'v'\n";
        let (out, _) = render_direct_toml(src);
        assert!(out.contains("key = 'v'\ndirect-server = 'Y'\ndirect-access-port = '21118'"));
    }

    #[test]
    fn is_direct_access_configured_detects_partial_config() {
        assert!(!is_direct_access_configured(
            "[options]\ndirect-server = 'Y'\n"
        ));
        assert!(is_direct_access_configured(
            "[options]\ndirect-server = 'Y'\ndirect-access-port = '21118'\n"
        ));
    }
}
