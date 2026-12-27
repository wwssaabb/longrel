#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::{get_password, load_config, save_config, set_password, AppConfig};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_config_path() -> std::path::PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir()
        .join(format!("longrel-config-test-{}-{}", std::process::id(), n))
        .join("config.json")
}

fn cleanup(path: &std::path::Path) {
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn save_then_load_round_trip() {
    let path = temp_config_path();
    let mut c = AppConfig::default();
    c.role = "controlled".into();
    c.seat_limit = 5;
    c.autostart = false;
    save_config(&path, &c).unwrap();
    let loaded = load_config(&path);
    assert_eq!(loaded.role, "controlled");
    assert_eq!(loaded.seat_limit, 5);
    assert!(!loaded.autostart);
    cleanup(&path);
}

#[test]
fn load_missing_file_returns_default() {
    let path = temp_config_path();
    let c = load_config(&path);
    assert_eq!(c.role, "controller");
    assert_eq!(c.seat_limit, 3);
}

#[test]
fn load_corrupt_file_returns_default() {
    let path = temp_config_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ bad json").unwrap();
    let c = load_config(&path);
    assert_eq!(c.role, "controller");
    cleanup(&path);
}

#[test]
fn save_creates_parent_directory() {
    let path = temp_config_path();
    assert!(!path.parent().unwrap().exists());
    save_config(&path, &AppConfig::default()).unwrap();
    assert!(path.parent().unwrap().exists());
    assert!(path.exists());
    cleanup(&path);
}

#[test]
fn password_is_encrypted_on_disk() {
    let path = temp_config_path();
    let mut c = AppConfig::default();
    set_password(&mut c, "SuperSecret-Password-123").unwrap();
    save_config(&path, &c).unwrap();
    let disk = std::fs::read_to_string(&path).unwrap();
    assert!(!disk.contains("SuperSecret-Password-123"));
    assert!(disk.contains("passwordEncrypted"));
    let loaded = load_config(&path);
    assert_eq!(
        get_password(&loaded).unwrap(),
        Some("SuperSecret-Password-123".into())
    );
    cleanup(&path);
}

#[test]
fn no_password_returns_none() {
    let c = AppConfig::default();
    assert_eq!(get_password(&c).unwrap(), None);
}

/// 老配置文件里没有 mapping_only 字段，必须当成 false（不能解析失败、也不能默认开）。
#[test]
fn legacy_config_without_mapping_only_defaults_to_false() {
    let json = r#"{
        "role": "controller",
        "peer_address": "192.168.1.20",
        "seat_limit": 3,
        "hotkeys": {},
        "autostart": true,
        "start_minimized": true,
        "no_unmount_confirm": true,
        "seats": [],
        "passwordEncrypted": null,
        "components": {},
        "schema_version": 1
    }"#;
    let config = kvm_launcher::config::config_from_json(json).expect("老配置必须能解析");
    assert!(!config.mapping_only, "缺字段时不应悄悄打开仅画面通道");
}

#[test]
fn mapping_only_survives_round_trip() {
    let mut config = kvm_launcher::config::AppConfig::default();
    config.mapping_only = true;
    let json = kvm_launcher::config::config_to_json(&config).unwrap();
    let back = kvm_launcher::config::config_from_json(&json).unwrap();
    assert!(back.mapping_only);
}
