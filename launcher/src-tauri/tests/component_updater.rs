//! G8 多组件协同更新：版本清单、升级/回滚计划、配置迁移、哈希校验、冲突与合规自检。
//! RED → GREEN：文件操作用临时目录，测试结束清理，不触碰真实安装。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::component_updater::*;
use kvm_launcher::config::{save_config, AppConfig};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("longrel-g8-{}-{}-{}", tag, std::process::id(), n));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn manifest_text() -> &'static str {
    r#"{
        "schema_version": 1,
        "release": "0.2.0",
        "components": {
            "launcher": { "version": "0.2.0", "asset": "Longrel_0.2.0_x64.msi.zip",
                          "sha256": "1111111111111111111111111111111111111111111111111111111111111111" },
            "rustdesk": { "version": "1.5.3", "auto_update": false,
                          "source": { "repo": "https://github.com/rustdesk/rustdesk", "commit": "cafebabe",
                                      "license": "AGPL-3.0-only" } },
            "deskflow": { "version": "1.27.0-g8", "asset": "deskflow-core.exe",
                          "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                          "source": { "repo": "https://github.com/deskflow/deskflow", "commit": "deadbeef",
                                      "patch": "vendor/deskflow/patches/handoff_hook.patch", "license": "GPL-2.0-only" } },
            "bridge": { "version": "0.2.0", "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" },
            "handoff": { "version": "0.2.0", "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc" }
        },
        "notices": ["README.md", "CHECKLIST.md"]
    }"#
}

fn versions(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn parse_manifest_reads_components_and_rejects_invalid() {
    let m = parse_manifest(manifest_text()).unwrap();
    assert_eq!(m.release, "0.2.0");
    assert_eq!(m.components.len(), 5);
    assert_eq!(m.components[COMPONENT_RUSTDESK].version, "1.5.3");
    assert!(m.components[COMPONENT_DESKFLOW].sha256.is_some());
    assert!(parse_manifest("not json").is_err());
    assert!(parse_manifest("{\"release\":\"0.2.0\",\"components\":{}}").is_err());
    assert!(parse_manifest("{\"components\":{\"bridge\":{\"version\":\"\"}}}").is_err());
    let round = serialize_manifest(&m).unwrap();
    assert_eq!(parse_manifest(&round).unwrap(), m);
}

#[test]
fn plan_upgrades_components_and_skips_unchanged() {
    let m = parse_manifest(manifest_text()).unwrap();
    let current = versions(&[
        (COMPONENT_LAUNCHER, "0.1.0"),
        (COMPONENT_RUSTDESK, "1.5.3"),
        (COMPONENT_DESKFLOW, "1.27.0"),
        (COMPONENT_BRIDGE, "0.1.0"),
        (COMPONENT_HANDOFF, "0.2.0"),
    ]);
    let plan = build_update_plan(&current, &m, false);
    assert!(plan.ready, "{:?}", plan.blockers);
    let mut names: Vec<&str> = plan.actions.iter().map(|a| a.component.as_str()).collect();
    names.sort(); // BTreeMap 遍历为字典序，排序后与期望顺序无关
    assert_eq!(
        names,
        vec![COMPONENT_BRIDGE, COMPONENT_DESKFLOW, COMPONENT_LAUNCHER]
    );
    assert!(plan.skipped.is_empty());
}

#[test]
fn rustdesk_locked_version_is_not_auto_upgraded() {
    let m = parse_manifest(manifest_text()).unwrap();
    let current = versions(&[(COMPONENT_RUSTDESK, "1.5.2")]);
    let plan = build_update_plan(&current, &m, true);
    assert!(plan
        .actions
        .iter()
        .all(|a| a.component != COMPONENT_RUSTDESK));
    assert_eq!(plan.skipped.len(), 1);
    assert_eq!(plan.skipped[0].component, COMPONENT_RUSTDESK);
    assert!(plan.skipped[0].reason.contains("锁定"));
}

#[test]
fn rustdesk_version_mismatch_or_missing_c15_verification_blocks() {
    let mut m = parse_manifest(manifest_text()).unwrap();
    m.components.get_mut(COMPONENT_RUSTDESK).unwrap().version = "1.5.4".into();
    m.components
        .get_mut(COMPONENT_RUSTDESK)
        .unwrap()
        .auto_update = true;
    let current = versions(&[(COMPONENT_RUSTDESK, "1.5.2")]);
    let plan = build_update_plan(&current, &m, true);
    assert!(!plan.ready);
    assert!(plan.blockers.iter().any(|b| b.contains("锁定版本")));

    // 版本合法且开启 auto_update，但缺 C15 验证 → 仍 blocker
    let mut m2 = parse_manifest(manifest_text()).unwrap();
    m2.components
        .get_mut(COMPONENT_RUSTDESK)
        .unwrap()
        .auto_update = true;
    let plan2 = build_update_plan(&current, &m2, false);
    assert!(!plan2.ready);
    assert!(plan2.blockers.iter().any(|b| b.contains("C15")));

    // C15 通过 → 允许升级
    let plan3 = build_update_plan(&current, &m2, true);
    assert!(plan3.ready, "{:?}", plan3.blockers);
    assert!(plan3
        .actions
        .iter()
        .any(|a| a.component == COMPONENT_RUSTDESK));
}

#[test]
fn plan_rejects_downgrade_and_unverified_deskflow() {
    let m = parse_manifest(manifest_text()).unwrap();
    let current = versions(&[(COMPONENT_BRIDGE, "0.3.0")]);
    let plan = build_update_plan(&current, &m, false);
    assert!(plan.actions.iter().all(|a| a.component != COMPONENT_BRIDGE));
    assert!(plan
        .skipped
        .iter()
        .any(|s| s.component == COMPONENT_BRIDGE && s.reason.contains("降级")));

    let mut m2 = parse_manifest(manifest_text()).unwrap();
    m2.components.get_mut(COMPONENT_DESKFLOW).unwrap().sha256 = None;
    let plan2 = build_update_plan(&BTreeMap::new(), &m2, false);
    assert!(!plan2.ready);
    assert!(plan2.blockers.iter().any(|b| b.contains("SHA-256")));
}

#[test]
fn rollback_plan_allows_downgrade() {
    let backup = parse_manifest(manifest_text()).unwrap();
    let current = versions(&[
        (COMPONENT_BRIDGE, "0.3.0"),
        (COMPONENT_DESKFLOW, "1.27.0-g8"),
    ]);
    let plan = build_rollback_plan(&current, &backup);
    assert!(plan.ready);
    assert_eq!(plan.actions.len(), 1);
    assert_eq!(plan.actions[0].component, COMPONENT_BRIDGE);
    assert_eq!(plan.actions[0].kind, ActionKind::Rollback);
}

#[test]
fn process_order_is_shutdown_reverse_then_restart_forward() {
    assert_eq!(shutdown_order(), vec!["rustdesk", "deskflow", "bridge"]);
    assert_eq!(restart_order(), vec!["bridge", "deskflow", "rustdesk"]);
}

#[test]
fn sha256_verify_rejects_tampered_file() {
    let dir = temp_dir("hash");
    let f = dir.join("deskflow-core.exe");
    std::fs::write(&f, b"patched-binary").unwrap();
    let hash = sha256_file(&f).unwrap();
    assert_eq!(hash.len(), 64);
    assert!(check_file_hash(&f, &hash).is_ok());
    assert!(check_file_hash(&f, &hash.to_uppercase()).is_ok());
    std::fs::write(&f, b"tampered-binary").unwrap();
    assert!(check_file_hash(&f, &hash).is_err());
    assert!(sha256_file(&dir.join("missing")).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replace_binary_keeps_old_and_restores_on_failure() {
    let dir = temp_dir("replace");
    let source = dir.join("new.exe");
    let dest = dir.join("deskflow-core.exe");
    let source_hash = {
        std::fs::write(&source, b"new-binary").unwrap();
        sha256_file(&source).unwrap()
    };
    std::fs::write(&dest, b"old-binary").unwrap();

    replace_binary(&source, &dest, Some(&source_hash)).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"new-binary");
    let backup = backup_binary_path(&dest);
    assert_eq!(std::fs::read(&backup).unwrap(), b"old-binary");

    // 哈希不匹配 → 拒绝替换，现场不变
    std::fs::write(&source, b"evil-binary").unwrap();
    assert!(replace_binary(&source, &dest, Some(&source_hash)).is_err());
    assert_eq!(std::fs::read(&dest).unwrap(), b"new-binary");

    restore_binary(&backup, &dest).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"old-binary");
    assert!(restore_binary(&dir.join("none.old"), &dest).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_backup_and_restore_preserve_user_data() {
    let dir = temp_dir("config");
    let cfg_path = dir.join("config.json");
    let mut cfg = AppConfig::default();
    cfg.peer_address = "192.168.1.9".into();
    cfg.hotkeys.insert("seat_3".into(), "Ctrl+Alt+3".into());
    save_config(&cfg_path, &cfg).unwrap();

    let backup_dir = dir.join("backups");
    let backup = backup_config(&cfg_path, &backup_dir, "0.1.0", 1700000000).unwrap();
    assert!(backup.to_string_lossy().contains("0.1.0"));
    assert_eq!(list_backups(&backup_dir).unwrap().len(), 1);

    // 模拟升级写入新配置，再从备份回滚
    cfg.peer_address = "".into();
    save_config(&cfg_path, &cfg).unwrap();
    restore_config(&backup, &cfg_path).unwrap();
    let restored: AppConfig =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(restored.peer_address, "192.168.1.9");
    assert_eq!(restored.hotkeys.get("seat_3").unwrap(), "Ctrl+Alt+3");

    assert!(backup_file_name("0.1.0/../../evil", 1).starts_with("config.0.1.0_.._.._evil."));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn migrate_config_keeps_every_user_field() {
    let mut current = AppConfig::default();
    current.role = "controlled".into();
    current.peer_address = "10.0.0.5".into();
    current.seat_limit = 8;
    current.hotkeys.insert("seat_7".into(), "Ctrl+Alt+7".into());
    current.autostart = false;
    current.start_minimized = false;
    current.no_unmount_confirm = false;
    current.password = Some("dpapi-blob".into());
    current.seats.push(kvm_launcher::config::SeatEntry {
        seat: 1,
        device_id: "dev-1".into(),
        name: "PC-1".into(),
        connected: true,
    });
    current
        .components
        .insert(COMPONENT_BRIDGE.into(), "0.1.0".into());

    let mut incoming = AppConfig::default(); // 新版本默认值，字段全为默认
    incoming
        .components
        .insert(COMPONENT_BRIDGE.into(), "0.2.0".into());
    incoming.schema_version = 2;

    let migrated = migrate_config(&current, &incoming);
    assert_eq!(migrated.role, "controlled");
    assert_eq!(migrated.peer_address, "10.0.0.5");
    assert_eq!(migrated.seat_limit, 8);
    assert_eq!(migrated.hotkeys.get("seat_7").unwrap(), "Ctrl+Alt+7");
    assert!(!migrated.autostart);
    assert!(!migrated.start_minimized);
    assert!(!migrated.no_unmount_confirm);
    assert_eq!(migrated.password.as_deref(), Some("dpapi-blob"));
    assert_eq!(migrated.seats.len(), 1);
    assert_eq!(migrated.components[COMPONENT_BRIDGE], "0.2.0");
    assert_eq!(migrated.schema_version, 2);
}

#[test]
fn detect_unmanaged_rustdesk_flags_official_install_only() {
    let dir = temp_dir("conflict");
    let official = dir.join("Official");
    let managed = dir.join("Managed");
    std::fs::create_dir_all(&official).unwrap();
    std::fs::create_dir_all(&managed).unwrap();
    std::fs::write(official.join("rustdesk.exe"), b"x").unwrap();
    std::fs::write(managed.join("rustdesk.exe"), b"x").unwrap();

    let conflicts = detect_unmanaged_rustdesk(
        &[official.clone(), managed.clone(), dir.join("Empty")],
        std::slice::from_ref(&managed),
    );
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].path, official);
    assert!(conflicts[0].reason.contains("官方版"));

    // 大小写差异也应视为同一受管目录（Windows 不区分大小写）
    let lower = PathBuf::from(managed.to_string_lossy().to_lowercase());
    assert!(detect_unmanaged_rustdesk(std::slice::from_ref(&managed), &[lower]).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn notices_self_check_reports_missing_files_and_source_info() {
    let dir = temp_dir("notices");
    let missing = missing_notices(&dir).unwrap();
    assert_eq!(missing.len(), REQUIRED_NOTICES.len());
    std::fs::write(dir.join("README.md"), b"x").unwrap();
    assert!(!missing_notices(&dir)
        .unwrap()
        .contains(&"README.md".to_string()));
    assert!(missing_notices(&dir.join("nope")).is_err());

    let m = parse_manifest(manifest_text()).unwrap();
    assert!(missing_source_info(&m).is_empty());
    let mut m2 = m.clone();
    m2.components.get_mut(COMPONENT_DESKFLOW).unwrap().source = None;
    assert!(missing_source_info(&m2)
        .iter()
        .any(|s| s.contains(COMPONENT_DESKFLOW)));
    let mut m3 = m.clone();
    m3.components
        .get_mut(COMPONENT_RUSTDESK)
        .unwrap()
        .source
        .as_mut()
        .unwrap()
        .commit
        .clear();
    assert!(missing_source_info(&m3)
        .iter()
        .any(|s| s.contains("commit")));
    // 占位符 commit / sha256 视同缺失，防止带模板清单发版
    let mut m4 = m.clone();
    m4.components
        .get_mut(COMPONENT_RUSTDESK)
        .unwrap()
        .source
        .as_mut()
        .unwrap()
        .commit = "PLACEHOLDER_FILL_ACTUAL_COMMIT".into();
    assert!(missing_source_info(&m4)
        .iter()
        .any(|s| s.contains("commit")));
    let mut m5 = m.clone();
    m5.components.get_mut(COMPONENT_DESKFLOW).unwrap().sha256 =
        Some("PLACEHOLDER_FILL_ACTUAL_SHA256".into());
    assert!(missing_source_info(&m5)
        .iter()
        .any(|s| s.contains("sha256")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plan_blocks_component_missing_sha256_without_reinstall_action() {
    let mut m = parse_manifest(manifest_text()).unwrap();
    // 构造缺 sha256 的 bridge 组件（当前版本更低，本应产生 Upgrade 动作）
    m.components.get_mut(COMPONENT_BRIDGE).unwrap().sha256 = None;
    let current = versions(&[(COMPONENT_BRIDGE, "0.1.0")]);
    let plan = build_update_plan(&current, &m, false);

    assert!(!plan.ready, "缺 sha256 必须为 blocker");
    assert!(
        plan.blockers
            .iter()
            .any(|b| b.contains(COMPONENT_BRIDGE) && b.contains("SHA-256")),
        "blocker 应指明组件与原因：{:?}",
        plan.blockers
    );
    assert!(
        plan.actions.iter().all(|a| a.component != COMPONENT_BRIDGE),
        "缺 sha256 的组件不得产生任何替换动作"
    );
    assert!(plan.warnings.is_empty(), "缺 sha256 不再只是 warning");
}

#[test]
fn current_versions_reads_manifest_map_from_config() {
    let mut cfg = AppConfig::default();
    cfg.components
        .insert(COMPONENT_RUSTDESK.into(), "1.5.3".into());
    let v = current_versions(&cfg);
    assert_eq!(v.get(COMPONENT_RUSTDESK).unwrap(), "1.5.3");
    assert!(!v.contains_key(COMPONENT_BRIDGE));
}
