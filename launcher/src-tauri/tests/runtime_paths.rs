//! G7：座位表喂 bridge、热键 INI 喂 deskflow-core。
//! RED → GREEN：验证编排把两份运行时文件路径写进真实进程参数。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::{AppConfig, SeatEntry};
use kvm_launcher::orchestrator::{build_launch_plan_with_runtime_paths, Component};
use std::path::PathBuf;

fn config() -> AppConfig {
    let mut c = AppConfig::default();
    c.seats = vec![
        SeatEntry {
            seat: 1,
            device_id: "dev-0000000000001-0000".into(),
            name: "卧室主机".into(),
            connected: true,
        },
        SeatEntry {
            seat: 2,
            device_id: "dev-0000000000002-0000".into(),
            name: "客厅主机".into(),
            connected: false,
        },
    ];
    c
}

#[test]
fn bridge_gets_seats_file_argument() {
    let seats = PathBuf::from("C:\\ProgramData\\Longrel\\seats.json");
    let plan = build_launch_plan_with_runtime_paths(
        &config(),
        PathBuf::from("C:\\Program Files\\Longrel"),
        PathBuf::from("C:\\Program Files\\RustDesk\\rustdesk.exe"),
        None,
        Some(seats.clone()),
    );
    let bridge = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Bridge)
        .unwrap();
    assert_eq!(bridge.args, vec!["--seats", seats.to_str().unwrap()]);
}

#[test]
fn deskflow_server_gets_config_argument() {
    let ini = PathBuf::from("C:\\ProgramData\\Longrel\\deskflow\\longrel.conf");
    let mut controlled = config();
    controlled.role = "controlled".into();
    let plan = build_launch_plan_with_runtime_paths(
        &controlled,
        PathBuf::from("C:\\Program Files\\Longrel"),
        PathBuf::from("C:\\Program Files\\RustDesk\\rustdesk.exe"),
        Some(ini.clone()),
        None,
    );
    let deskflow = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Deskflow)
        .unwrap();
    assert_eq!(
        deskflow.args,
        vec!["server", "--settings", ini.to_str().unwrap()]
    );
}

#[test]
fn deskflow_client_does_not_get_server_config() {
    let ini = PathBuf::from("C:\\ProgramData\\Longrel\\deskflow\\longrel.conf");
    let plan = build_launch_plan_with_runtime_paths(
        &config(),
        PathBuf::from("C:\\Program Files\\Longrel"),
        PathBuf::from("C:\\Program Files\\RustDesk\\rustdesk.exe"),
        Some(ini),
        None,
    );
    let deskflow = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Deskflow)
        .unwrap();
    assert_eq!(deskflow.args, vec!["client", ""]);
}

#[test]
fn runtime_paths_are_optional_for_backward_compat() {
    let plan = build_launch_plan_with_runtime_paths(
        &config(),
        PathBuf::from("C:\\Longrel"),
        PathBuf::from("C:\\Longrel\\rustdesk.exe"),
        None,
        None,
    );
    let bridge = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Bridge)
        .unwrap();
    assert!(bridge.args.is_empty());
}
