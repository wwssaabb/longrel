//! G7：把 UI 热键翻译成 deskflow-core 1.27 真正能读的两份配置。
//! 实测依据：vendor/deskflow/src/lib/server/Config.cpp 的 `section: options` 文本格式，
//! 以及 lib/common/Settings.cpp::serverConfigFile() 的 externalConfigFile 跳转。

use kvm_launcher::deskflow_config::{
    parse_hotkey, render_hotkey_config, render_settings_ini, write_config,
};
use std::collections::BTreeMap;

#[test]
fn parse_hotkey_maps_control_alt_scroll() {
    let keys = parse_hotkey("Ctrl+Alt+Scroll").unwrap();
    // Qt::ControlModifier / AltModifier / Key_ScrollLock
    assert_eq!(keys, vec![0x04000000, 0x08000000, 0x01000026]);
}

#[test]
fn parse_hotkey_maps_digit_and_shift() {
    assert_eq!(
        parse_hotkey("Shift+Ctrl+1").unwrap(),
        vec![0x02000000, 0x04000000, 0x31]
    );
}

#[test]
fn parse_hotkey_rejects_unknown_key() {
    assert!(parse_hotkey("Ctrl+Alt+F42").is_err());
    assert!(parse_hotkey("").is_err());
}

#[test]
fn rendered_config_uses_deskflow_native_section() {
    let mut hk = BTreeMap::new();
    hk.insert("switch".to_string(), "Ctrl+Alt+Scroll".to_string());
    hk.insert("seat_1".to_string(), "Ctrl+Alt+1".to_string());

    let rendered = render_hotkey_config(&hk).unwrap();
    let text = rendered.text;

    assert!(text.starts_with("section: options\n"));
    assert!(text.ends_with("end\n\n"));
    assert!(text.contains("keystroke(Control+Alt+ScrollLock) = switchToNextScreen"));
    assert!(text.contains("keystroke(Control+Alt+1) = switchToNextScreen"));
    // D9 hook 挂在 SwitchToNextComputerAction::perform，必须用这个动作名
    assert!(!text.contains("[internalConfig]"));
    assert!(rendered.warnings.is_empty());
    assert_eq!(rendered.count, 2);
}

#[test]
fn render_skips_unknown_with_warning_instead_of_failing_all() {
    let mut hk = BTreeMap::new();
    hk.insert("switch".to_string(), "Ctrl+Alt+Scroll".to_string());
    hk.insert("seat_1".to_string(), "Ctrl+Alt+未知键".to_string());

    let rendered = render_hotkey_config(&hk).unwrap();
    assert_eq!(rendered.count, 1);
    assert_eq!(rendered.warnings.len(), 1);
    assert!(rendered.warnings[0].contains("seat_1"));
}

#[test]
fn render_falls_back_to_default_switch_when_missing() {
    let mut hk = BTreeMap::new();
    hk.insert("seat_1".to_string(), "Ctrl+Alt+1".to_string());
    let rendered = render_hotkey_config(&hk).unwrap();
    // 渲染文本是 deskflow 原生格式（Control+Alt+ScrollLock）
    assert!(rendered
        .text
        .contains("keystroke(Control+Alt+ScrollLock) = switchToNextScreen"));
}

#[test]
fn render_still_fails_on_garbage_switch_value() {
    // 回退只覆盖"缺失"，垃圾值仍必须 fail-closed，不静默用默认。
    let mut hk = BTreeMap::new();
    hk.insert("switch".to_string(), "banana".to_string());
    assert!(render_hotkey_config(&hk).is_err());
}

#[test]
fn settings_ini_points_to_separate_server_config() {
    let text = render_settings_ini(std::path::Path::new(
        "C:\\Users\\long\\AppData\\Roaming\\Longrel\\deskflow\\server.conf",
    ));
    assert!(text.contains("[server]\n"));
    assert!(text.contains("externalConfig=true\n"));
    assert!(text
        .contains("externalConfigFile=C:/Users/long/AppData/Roaming/Longrel/deskflow/server.conf"));
}

#[test]
fn write_config_is_atomic_and_idempotent() {
    let dir = std::env::temp_dir().join(format!("longrel-g7-conf-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("server.conf");
    let mut hk = BTreeMap::new();
    hk.insert("switch".to_string(), "Ctrl+Alt+Scroll".to_string());

    let text = render_hotkey_config(&hk).unwrap().text;
    write_config(&path, &text).unwrap();
    write_config(&path, &text).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

    let _ = std::fs::remove_dir_all(&dir);
}
