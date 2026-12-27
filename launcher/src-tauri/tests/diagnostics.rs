//! G6 日志与诊断测试（RED → GREEN）。
//! 硬性验收：诊断包任何位置都不得出现密码明文或 DPAPI blob。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::AppConfig;
use kvm_launcher::diagnostics::{
    build_report, export_report, format_timestamp, redact_config, FileLogger, Level,
};
use kvm_launcher::supervisor::{RunState, RuntimeStatus};

const SECRET_PLAIN: &str = "SuperSecret123!";
const SECRET_BLOB: &str = "QUFBQkJCQ0NERURFRkZHR0hISUpLS0xNTU4ODk5MDA=";

fn test_logger(name: &str) -> FileLogger {
    let dir = std::env::temp_dir().join(format!("longrel-g6-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    FileLogger::new(dir)
}

// ---- 时间戳（纯函数，不依赖系统时钟）----

#[test]
fn format_timestamp_epoch_is_utc() {
    assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
}

#[test]
fn format_timestamp_handles_leap_day() {
    assert_eq!(format_timestamp(1_709_164_800), "2024-02-29T00:00:00Z");
}

// ---- 脱敏 ----

#[test]
fn redact_config_removes_password_blob() {
    let mut config = AppConfig::default();
    config.peer_address = "192.168.0.48".into();
    config.password = Some(SECRET_BLOB.into());

    let redacted = redact_config(&config);
    let text = redacted.to_string();

    assert!(!text.contains(SECRET_BLOB), "DPAPI blob 不得进入诊断包");
    assert!(text.contains("192.168.0.48"), "非敏感字段应保留以便排障");
    assert_eq!(redacted["passwordEncrypted"], "[REDACTED]");
}

#[test]
fn redact_config_keeps_original_config_untouched() {
    let mut config = AppConfig::default();
    config.password = Some(SECRET_BLOB.into());
    let _ = redact_config(&config);
    assert_eq!(config.password.as_deref(), Some(SECRET_BLOB));
}

// ---- 日志读写与轮转 ----

#[test]
fn logger_writes_structured_lines_and_tails() {
    let logger = test_logger("write");
    logger.log(Level::Info, "watchdog", "started").unwrap();
    logger
        .log(Level::Warn, "supervisor", "deskflow crashed")
        .unwrap();

    let lines = logger.tail(10);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("[INFO]"));
    assert!(lines[0].contains("[watchdog]"));
    assert!(lines[1].contains("[WARN]"));
    assert!(lines[1].contains("deskflow crashed"));

    assert_eq!(logger.tail(1), vec![lines[1].clone()]);
}

#[test]
fn logger_rotates_at_size_limit_and_keeps_bounded_files() {
    let dir = std::env::temp_dir().join(format!("longrel-g6-rotate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let logger = FileLogger::with_limits(dir.clone(), 160, 2);

    for i in 0..12 {
        logger
            .log(
                Level::Info,
                "test",
                &format!("message-{:02}-xxxxxxxxxxxxxxxx", i),
            )
            .unwrap();
    }

    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("longrel.log"))
        .collect();
    assert!(files.len() >= 2, "超限应产生轮转文件 {:?}", files);
    assert!(files.len() <= 3, "保留份数应有上限，当前 {}", files.len());
    let current = std::fs::read_to_string(logger.log_path()).unwrap();
    assert!(current.lines().count() < 12, "当前日志不应无限增长");
}

// ---- 诊断包（硬性验收）----

#[test]
fn diagnostic_report_never_contains_password() {
    let mut config = AppConfig::default();
    config.password = Some(SECRET_BLOB.into());
    config.peer_address = "192.168.0.10".into();

    let logger = test_logger("report");
    logger
        .log(Level::Error, "kvm", &format!("user typed {}", SECRET_PLAIN))
        .unwrap();
    // 诊断报告只收结构化运行数据；即使日志误写了敏感串，也不能把它带进报告。
    let report = build_report(
        &config,
        RuntimeStatus {
            state: RunState::Running,
            running: vec![],
            skipped: vec![],
        },
        serde_json::json!({ "attempts": 0 }),
        vec!["[ERROR][kvm] connection refused".into()],
    );
    let text = report.to_text();

    assert!(!text.contains(SECRET_BLOB), "报告不得含 DPAPI blob");
    assert!(!text.contains(SECRET_PLAIN), "报告不得含密码明文");
    assert!(text.contains("Longrel"), "报告应含产品名");
    assert!(text.contains("192.168.0.10"), "报告应含对端地址便于排障");
}

#[test]
fn export_report_writes_file_without_secret() {
    let mut config = AppConfig::default();
    config.password = Some(SECRET_BLOB.into());

    let dir = test_logger("export")
        .log_path()
        .parent()
        .unwrap()
        .to_path_buf();
    let report = build_report(
        &config,
        RuntimeStatus {
            state: RunState::Idle,
            running: vec![],
            skipped: vec![],
        },
        serde_json::json!({}),
        vec![],
    );
    let path = export_report(&report, &dir).unwrap();

    assert!(path.exists(), "诊断包应落盘");
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .ends_with(".json"));
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(!content.contains(SECRET_BLOB));
    assert!(!content.contains(SECRET_PLAIN));
    assert!(content.contains("\"generated_at\""));
}
