#![allow(clippy::field_reassign_with_default)]

use kvm_handoff::{Seat, SeatTable};
use kvm_launcher::config::{
    config_from_json, config_to_json, seats_from_config, seats_to_config, AppConfig, SeatEntry,
};

#[test]
fn default_config_matches_ui_keys() {
    let c = AppConfig::default();
    assert_eq!(c.role, "controller");
    assert_eq!(c.seat_limit, 3);
    assert!(c.autostart);
    assert!(c.start_minimized);
    assert!(c.no_unmount_confirm);
    assert!(c.hotkeys["switch"].contains("Alt"));
    assert!(c.password.is_none());
}

#[test]
fn config_json_round_trip() {
    let mut c = AppConfig::default();
    c.role = "controlled".into();
    c.autostart = false;
    c.seat_limit = 9;
    c.hotkeys.insert("seat_1".into(), "Ctrl+Alt+1".into());
    let json = config_to_json(&c).unwrap();
    let back = config_from_json(&json).unwrap();
    assert_eq!(back.role, "controlled");
    assert!(!back.autostart);
    assert_eq!(back.seat_limit, 9);
    assert_eq!(back.hotkeys["seat_1"], "Ctrl+Alt+1");
}

#[test]
fn config_from_corrupt_json_falls_back_to_default() {
    let back = config_from_json("{ not json").unwrap_or_default();
    assert_eq!(back.role, "controller");
}

#[test]
fn seat_table_round_trip_through_config() {
    let mut table = SeatTable::with_limit(3);
    table.register("guid-a", "客厅主机");
    table.register("guid-b", "书房笔记本");
    table.disconnect(1);

    let entries = seats_to_config(&table);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].seat, 1);
    assert!(!entries[0].connected);

    let mut restored = SeatTable::with_limit(3);
    seats_from_config(&entries, &mut restored);
    assert_eq!(restored.seat_of("guid-a"), Some(Seat::from(1)));
    assert_eq!(restored.device_at(1), Some(("客厅主机", false)));
    assert_eq!(restored.connected_count(), 1);
}

#[test]
fn seat_limit_from_config_is_applied() {
    let mut c = AppConfig::default();
    c.seat_limit = 9;
    let table = SeatTable::with_limit(c.seat_limit.min(u8::MAX as usize));
    assert_eq!(table.limit(), 9);
}

#[test]
fn password_field_is_named_encrypted() {
    let c = AppConfig::default();
    let json = config_to_json(&c).unwrap();
    assert!(json.contains("passwordEncrypted"));
    assert!(!json.contains("password\""));
}

#[test]
fn missing_optional_fields_use_defaults() {
    let json = r#"{"role":"controlled"}"#;
    let c = config_from_json(json).unwrap();
    assert_eq!(c.role, "controlled");
    assert_eq!(c.seat_limit, 3);
    assert!(c.autostart);
}

#[test]
fn seat_entry_serde_field_names() {
    let e = SeatEntry {
        seat: 2,
        device_id: "guid-x".into(),
        name: "书房".into(),
        connected: true,
    };
    let json = serde_json::to_value(&e).unwrap();
    assert_eq!(json["device_id"], "guid-x");
    assert_eq!(json["seat"], 2);
}
