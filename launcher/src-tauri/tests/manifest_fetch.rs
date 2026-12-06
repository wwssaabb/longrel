//! G8 扩展：组件清单自动拉取的纯逻辑测试（RED → GREEN）。
//! 覆盖：URL 构造、清单字节校验（占位符/缺字段 fail-closed）、
//! 新鲜度判断（防降级覆盖）、原子落盘。

use kvm_launcher::component_updater::{
    ComponentEntry, ComponentManifest, ComponentSource, MANIFEST_SCHEMA_VERSION,
};
use kvm_launcher::manifest_fetch::{
    manifest_url, save_manifest_atomic, should_replace, validate_manifest_bytes,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn sample_manifest(release: &str, commit: &str) -> ComponentManifest {
    let mut comps = BTreeMap::new();
    comps.insert(
        "deskflow".to_string(),
        ComponentEntry {
            version: "1.27.0".to_string(),
            asset: Some("deskflow-core.exe".to_string()),
            sha256: Some("a".repeat(64)),
            source: Some(ComponentSource {
                repo: "https://github.com/deskflow/deskflow".to_string(),
                commit: commit.to_string(),
                patch: Some("vendor/deskflow/patches/handoff_hook.patch".to_string()),
                license: Some("GPL-2.0-only".to_string()),
            }),
            ..Default::default()
        },
    );
    ComponentManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        release: release.to_string(),
        components: comps,
        notices: Vec::new(),
    }
}

#[test]
fn url_points_to_latest_manifest() {
    assert_eq!(
        manifest_url(),
        "https://github.com/wwssaabb/longrel/releases/latest/download/component-manifest.json"
    );
}

#[test]
fn validates_good_manifest() {
    let m = sample_manifest("0.1.1", "554230c8fd885af8b54f1ba54bbce61f4be2f5c0");
    let text = kvm_launcher::component_updater::serialize_manifest(&m).unwrap();
    assert!(validate_manifest_bytes(&text).is_ok());
}

#[test]
fn rejects_placeholder_commit() {
    let m = sample_manifest("0.1.1", "PLACEHOLDER_FILL_ACTUAL_COMMIT");
    let text = kvm_launcher::component_updater::serialize_manifest(&m).unwrap();
    let err = validate_manifest_bytes(&text).unwrap_err();
    assert!(err.contains("commit") || err.contains("校验失败"), "{}", err);
}

#[test]
fn rejects_missing_release() {
    let m = sample_manifest("", "554230c8fd885af8b54f1ba54bbce61f4be2f5c0");
    let text = kvm_launcher::component_updater::serialize_manifest(&m).unwrap();
    assert!(validate_manifest_bytes(&text).is_err());
}

#[test]
fn rejects_malformed_json() {
    assert!(validate_manifest_bytes("not json").is_err());
}

#[test]
fn replace_when_no_local() {
    let remote = sample_manifest("0.1.1", "abc123");
    assert_eq!(should_replace(None, &remote, false), Ok(true));
}

#[test]
fn replace_when_remote_newer() {
    let local = sample_manifest("0.1.0", "abc123");
    let remote = sample_manifest("0.1.1", "def456");
    assert_eq!(should_replace(Some(&local), &remote, false), Ok(true));
}

#[test]
fn no_replace_when_equal_without_force() {
    let local = sample_manifest("0.1.1", "abc123");
    let remote = sample_manifest("0.1.1", "def456");
    assert_eq!(should_replace(Some(&local), &remote, false), Ok(false));
}

#[test]
fn force_replaces_when_equal() {
    let local = sample_manifest("0.1.1", "abc123");
    let remote = sample_manifest("0.1.1", "def456");
    assert_eq!(should_replace(Some(&local), &remote, true), Ok(true));
}

#[test]
fn rejects_downgrade() {
    let local = sample_manifest("0.2.0", "abc123");
    let remote = sample_manifest("0.1.1", "def456");
    let err = should_replace(Some(&local), &remote, false).unwrap_err();
    assert!(err.contains("降级"), "{}", err);
}

#[test]
fn force_cannot_bypass_downgrade_guard() {
    let local = sample_manifest("0.2.0", "abc123");
    let remote = sample_manifest("0.1.1", "def456");
    assert!(should_replace(Some(&local), &remote, true).is_err());
}

#[test]
fn atomic_save_roundtrip() {
    let dir = PathBuf::from(std::env::temp_dir()).join("longrel-manifest-fetch-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("component-manifest.json");
    let m = sample_manifest("0.1.1", "554230c8fd885af8b54f1ba54bbce61f4be2f5c0");
    let text = kvm_launcher::component_updater::serialize_manifest(&m).unwrap();
    save_manifest_atomic(&path, &text).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(!dir.join("component-manifest.json.part").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn atomic_save_rejects_invalid_text() {
    let dir = PathBuf::from(std::env::temp_dir()).join("longrel-manifest-fetch-bad");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("component-manifest.json");
    assert!(save_manifest_atomic(&path, "not json").is_err());
    assert!(!path.exists(), "无效清单不得落盘");
    std::fs::remove_dir_all(&dir).ok();
}
