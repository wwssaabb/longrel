//! G7：把 UI 热键翻译成 deskflow-core 能读的 QSettings INI。
//! RED → GREEN：先断言真实格式（internalConfig/hotkeys 数组 + switchToNextComputer action）。

use kvm_launcher::deskflow_config::{
    parse_hotkey, render_hotkey_ini, write_hotkey_config, ACTION_SWITCH_TO_NEXT,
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
fn rendered_ini_uses_qsettings_array_shape() {
    let mut hk = BTreeMap::new();
    hk.insert("switch".to_string(), "Ctrl+Alt+Scroll".to_string());
    hk.insert("seat_1".to_string(), "Ctrl+Alt+1".to_string());

    let rendered = render_hotkey_ini(&hk).unwrap();
    let text = rendered.text;

    assert!(text.contains("[internalConfig]"));
    assert!(text.contains("hotkeys\\size=2"));
    assert!(text.contains("hotkeys\\1\\keys\\size=3"));
    assert!(text.contains("hotkeys\\1\\keys\\3\\key=16777254")); // ScrollLock
    assert!(text.contains("hotkeys\\1\\actions\\size=1"));
    assert!(text.contains(&format!(
        "hotkeys\\1\\actions\\1\\type={ACTION_SWITCH_TO_NEXT}"
    )));
    // D9 hook 挂在 switchToNextComputerAction::perform，必须用该 action
    assert!(text.contains("hotkeys\\2\\actions\\1\\type=5"));
    assert!(rendered.warnings.is_empty());
    assert_eq!(rendered.count, 2);
}

#[test]
fn render_skips_unknown_with_warning_instead_of_failing_all() {
    let mut hk = BTreeMap::new();
    hk.insert("switch".to_string(), "Ctrl+Alt+Scroll".to_string());
    hk.insert("seat_1".to_string(), "Ctrl+Alt+未知键".to_string());

    let rendered = render_hotkey_ini(&hk).unwrap();
    assert_eq!(rendered.count, 1);
    assert_eq!(rendered.warnings.len(), 1);
    assert!(rendered.warnings[0].contains("seat_1"));
}

#[test]
fn render_fails_when_switch_hotkey_missing() {
    let mut hk = BTreeMap::new();
    hk.insert("seat_1".to_string(), "Ctrl+Alt+1".to_string());
    assert!(render_hotkey_ini(&hk).is_err());
}

#[test]
fn write_hotkey_config_is_atomic_and_idempotent() {
    let dir = std::env::temp_dir().join(format!(
        "longrel-g7-ini-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("longrel.conf");
    let mut hk = BTreeMap::new();
    hk.insert("switch".to_string(), "Ctrl+Alt+Scroll".to_string());

    let text = render_hotkey_ini(&hk).unwrap().text;
    write_hotkey_config(&path, &text).unwrap();
    write_hotkey_config(&path, &text).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

    let _ = std::fs::remove_dir_all(&dir);
}
