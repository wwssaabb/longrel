//! G6 日志与诊断：结构化日志落盘 + 脱敏诊断包导出。
//!
//! 硬性验收（docs/PRODUCT-DELIVERY.md §G6）：诊断包**不含密码明文，也不含
//! DPAPI blob**。实现方式是 `redact_config` 统一脱敏 + `sanitize_log_line`
//! 二次过滤，导出前不接触原始配置对象。
//!
//! 不引入日志 crate：只用 std，避免拉大 Tauri 构建依赖图。

use crate::config::AppConfig;
use crate::supervisor::RuntimeStatus;
use crate::AppMeta;
use serde::Serialize;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 日志级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn as_str(&self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

/// 单条结构化日志（序列化供 UI 展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogEntry {
    pub ts: String,
    pub level: Level,
    pub target: String,
    pub message: String,
}

impl LogEntry {
    pub fn render(&self) -> String {
        format!(
            "[{}][{}][{}] {}\n",
            self.ts,
            self.level.as_str(),
            self.target,
            self.message
        )
    }
}

/// Unix 秒 → UTC ISO8601。自实现 civil-from-days，避免引入 chrono。
pub fn format_timestamp(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let secs = epoch_secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year,
        month,
        day,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Howard Hinnant 的 civil_from_days 算法（公历，含闰年）。
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (
        year + if month <= 2 { 1 } else { 0 },
        month as u32,
        day as u32,
    )
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 文件日志器：`%APPDATA%\Longrel\logs\longrel.log`，超限轮转保留有限份数。
/// 所有方法不 panic：日志失败不应让启动器主流程崩溃。
#[derive(Debug, Clone)]
pub struct FileLogger {
    dir: PathBuf,
    max_bytes: u64,
    keep: u32,
}

impl FileLogger {
    pub fn new(dir: PathBuf) -> Self {
        Self::with_limits(dir, 1024 * 1024, 3)
    }

    pub fn with_limits(dir: PathBuf, max_bytes: u64, keep: u32) -> Self {
        Self {
            dir,
            max_bytes,
            keep,
        }
    }

    pub fn log_path(&self) -> PathBuf {
        self.dir.join("longrel.log")
    }

    /// 追加一条日志。轮转在写入前完成，当前文件不超过 max_bytes + 单行长度。
    /// P2-33：落盘前统一脱敏（password=/token=/密码= 等形态），纵深防御。
    pub fn log(&self, level: Level, target: &str, message: &str) -> std::io::Result<()> {
        let entry = LogEntry {
            ts: format_timestamp(now_secs()),
            level,
            target: target.to_string(),
            message: sanitize_log_line(message, None),
        };
        let line = entry.render();
        std::fs::create_dir_all(&self.dir)?;
        let path = self.log_path();
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() + line.len() as u64 > self.max_bytes {
                self.rotate()?;
            }
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        file.write_all(line.as_bytes())?;
        Ok(())
    }

    /// `longrel.log` → `longrel.log.1`，`.1` → `.2`，超出 keep 的最老文件删除。
    fn rotate(&self) -> std::io::Result<()> {
        let current = self.log_path();
        for i in (1..self.keep).rev() {
            let from = self.log_path().with_extension(format!("log.{}", i));
            let to = self.log_path().with_extension(format!("log.{}", i + 1));
            if from.exists() {
                let _ = std::fs::remove_file(&to);
                std::fs::rename(&from, &to)?;
            }
        }
        if self.keep > 1 {
            let first = self.log_path().with_extension("log.1");
            let _ = std::fs::remove_file(&first);
            std::fs::rename(&current, &first)?;
        } else {
            std::fs::remove_file(&current)?;
        }
        Ok(())
    }

    /// 读取最近 n 行（按时间正序返回）。
    pub fn tail(&self, n: usize) -> Vec<String> {
        match std::fs::read_to_string(self.log_path()) {
            Ok(content) => {
                let mut all: Vec<&str> = content.lines().collect();
                let start = all.len().saturating_sub(n);
                all.drain(start..).map(|s| s.to_string()).collect()
            }
            Err(_) => Vec::new(),
        }
    }
}

/// 配置脱敏：任何键名含 password/secret/token 的字段都替换为 `[REDACTED]`。
/// 保留对端地址、座位表等非敏感字段——排障需要它们。
pub fn redact_config(config: &AppConfig) -> Value {
    let mut value = serde_json::to_value(config).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        for (key, field) in obj.iter_mut() {
            let lower = key.to_ascii_lowercase();
            if lower.contains("password") || lower.contains("secret") || lower.contains("token") {
                *field = json!("[REDACTED]");
            }
        }
    }
    value
}

/// 日志行二次脱敏：抹掉已知 DPAPI blob 与 `password=xxx` / `密码=xxx` 形态。
/// 这是纵深防御——主纪律仍是"写日志时不传凭据"。
pub fn sanitize_log_line(line: &str, known_secret: Option<&str>) -> String {
    let mut out = line.to_string();
    if let Some(secret) = known_secret {
        if !secret.is_empty() {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    // 单次扫描：每处理一处就把游标推进到该 token 之后，避免替换内容再次命中 marker
    // 而形成死循环（曾在 lib 单测里踩到，60s+ 不返回）。
    for marker in ["password=", "Password=", "password:", "密码=", "token="] {
        if !out.contains(marker) {
            continue;
        }
        let mut rebuilt = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(pos) = rest.find(marker) {
            let value_start = pos + marker.len();
            rebuilt.push_str(&rest[..value_start]);
            rebuilt.push_str("[REDACTED]");
            let after = &rest[value_start..];
            let consumed = after
                .find(char::is_whitespace)
                .map(|i| if i == 0 { 1 } else { i })
                .unwrap_or(after.len());
            rest = &after[consumed..];
        }
        rebuilt.push_str(rest);
        out = rebuilt;
    }
    out
}

/// 系统信息（不采集用户名、机器名等个人标识）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SystemInfo {
    pub os: &'static str,
    pub arch: &'static str,
    pub executable: String,
}

/// 用户可一键导出的诊断报告。
#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticReport {
    pub app: AppMeta,
    pub generated_at: String,
    pub system: SystemInfo,
    pub config: Value,
    pub runtime: RuntimeStatus,
    pub watchdog: Value,
    pub recent_logs: Vec<String>,
    pub warnings: Vec<String>,
}

impl DiagnosticReport {
    /// 人可读文本（UI 直接展示）。
    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// 构建报告。`config` 只经 `redact_config` 进入报告，绝不直接序列化。
pub fn build_report(
    config: &AppConfig,
    runtime: RuntimeStatus,
    watchdog: Value,
    recent_logs: Vec<String>,
) -> DiagnosticReport {
    let log_secret = config.password.clone();
    let sanitized = recent_logs
        .into_iter()
        .map(|line| sanitize_log_line(&line, log_secret.as_deref()))
        .collect();
    DiagnosticReport {
        app: crate::app_meta(),
        generated_at: format_timestamp(now_secs()),
        system: SystemInfo {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            // P2-32：只保留文件名，不泄露完整安装路径（含用户名/磁盘结构）
            executable: std::env::current_exe()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                .unwrap_or_default(),
        },
        config: redact_config(config),
        runtime,
        watchdog,
        recent_logs: sanitized,
        warnings: vec![
            "诊断包已移除密码字段，请放心发送".to_string(),
            "若直连失败，需在 RustDesk GUI 手动打开「启用直接 IP 访问」".to_string(),
        ],
    }
}

/// 导出为 JSON 文件，返回绝对路径。同秒内多次导出自动加序号避免覆盖。
pub fn export_report(report: &DiagnosticReport, dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = report.generated_at.replace(['-', ':', 'Z'], "");
    let mut path = dir.join(format!("longrel-diagnostic-{}.json", stamp));
    let mut suffix = 1;
    while path.exists() {
        path = dir.join(format!("longrel-diagnostic-{}-{}.json", stamp, suffix));
        suffix += 1;
    }
    std::fs::write(&path, report.to_text())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_line_has_structured_prefix() {
        let entry = LogEntry {
            ts: "2026-01-01T00:00:00Z".into(),
            level: Level::Warn,
            target: "watchdog".into(),
            message: "crash".into(),
        };
        assert_eq!(
            entry.render(),
            "[2026-01-01T00:00:00Z][WARN][watchdog] crash\n"
        );
    }

    #[test]
    fn sanitize_log_line_masks_inline_password() {
        let line = "connect password=SuperSecret123! done";
        assert_eq!(
            sanitize_log_line(line, None),
            "connect password=[REDACTED] done"
        );
    }

    #[test]
    fn sanitize_log_line_masks_known_blob() {
        let line = "blob=QUFBQkJC end";
        assert_eq!(
            sanitize_log_line(line, Some("QUFBQkJC")),
            "blob=[REDACTED] end"
        );
    }
}
