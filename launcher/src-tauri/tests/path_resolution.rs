//! G9 联调：MSI 安装后 RustDesk 不在启动器根目录的路径解析测试（RED → GREEN）。
//! 全程用临时目录伪造安装布局，不真起进程、不写注册表。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::AppConfig;
use kvm_launcher::orchestrator::{
    build_launch_plan_with_rustdesk, parse_reg_value, resolve_rustdesk_path, Component,
};
use std::path::PathBuf;

fn sandbox(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("longrel-g9-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fake_rustdesk(dir: &PathBuf) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let exe = dir.join("rustdesk.exe");
    std::fs::write(&exe, b"fake").unwrap();
    exe
}

fn controlled_config() -> AppConfig {
    let mut c = AppConfig::default();
    c.role = "controlled".into();
    c
}

// ---- 注册表输出解析（纯函数）----

#[test]
fn parse_reg_value_reads_reg_sz_with_spaces_in_path() {
    let output = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\RustDesk\r\n    InstallLocation    REG_SZ    C:\\Program Files\\RustDesk\\\r\n";
    assert_eq!(
        parse_reg_value(output).as_deref(),
        Some(r"C:\Program Files\RustDesk\")
    );
}

#[test]
fn parse_reg_value_reads_expandable_string() {
    let output = "    InstallLocation    REG_EXPAND_SZ    D:\\Tools\\RustDesk\r\n";
    assert_eq!(
        parse_reg_value(output).as_deref(),
        Some(r"D:\Tools\RustDesk")
    );
}

#[test]
fn parse_reg_value_ignores_noise_and_missing_value() {
    assert_eq!(
        parse_reg_value("ERROR: The system was unable to find the specified registry key."),
        None
    );
    assert_eq!(
        parse_reg_value("    DisplayName    REG_SZ    RustDesk"),
        None
    );
    assert_eq!(parse_reg_value(""), None);
}

// ---- 路径发现 ----

#[test]
fn resolve_prefers_install_root_when_rustdesk_is_there() {
    let root = sandbox("root");
    let root_exe = fake_rustdesk(&root);
    let system = sandbox("system-root");
    let _system_exe = fake_rustdesk(&system);

    assert_eq!(resolve_rustdesk_path(&root, &[system]), root_exe);
}

#[test]
fn resolve_finds_system_rustdesk_in_msi_layout() {
    // MSI 布局：安装根目录只有 launcher/bridge/deskflow，没有 rustdesk.exe
    let install_dir = sandbox("msi-install");
    std::fs::write(install_dir.join("kvm-launcher.exe"), b"fake").unwrap();
    // RustDesk 由 Burn 静默装到系统位置
    let system_dir = sandbox("msi-system");
    let system_exe = fake_rustdesk(&system_dir);

    assert_eq!(
        resolve_rustdesk_path(&install_dir, &[sandbox("empty-one"), system_dir]),
        system_exe
    );
}

#[test]
fn resolve_skips_candidate_without_exe() {
    let root = sandbox("skip-root");
    let root_exe = fake_rustdesk(&root);
    let decoy = sandbox("decoy"); // 目录存在但没有 rustdesk.exe

    assert_eq!(resolve_rustdesk_path(&root, &[decoy]), root_exe);
}

#[test]
fn resolve_falls_back_to_root_when_nothing_found() {
    let root = sandbox("fallback");
    let expected = root.join("rustdesk.exe");

    assert_eq!(resolve_rustdesk_path(&root, &[]), expected);
}

// ---- 计划生成 ----

#[test]
fn msi_layout_plan_points_to_system_rustdesk() {
    let install_dir = sandbox("plan-install");
    let system_dir = sandbox("plan-system");
    let system_exe = fake_rustdesk(&system_dir);
    let rustdesk_path = resolve_rustdesk_path(&install_dir, &[system_dir]);

    let plan = build_launch_plan_with_rustdesk(&controlled_config(), install_dir, rustdesk_path);

    let rustdesk = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Rustdesk)
        .unwrap();
    assert_eq!(rustdesk.program, system_exe);
    assert!(plan.ready);
    assert!(
        !plan.warnings.iter().any(|w| w.contains("未找到 RustDesk")),
        "找到系统路径后不应再提示缺失"
    );
}

#[test]
fn missing_rustdesk_warns_but_does_not_block_plan() {
    let install_dir = sandbox("plan-missing");
    let rustdesk_path = resolve_rustdesk_path(&install_dir, &[]);
    let plan = build_launch_plan_with_rustdesk(&controlled_config(), install_dir, rustdesk_path);

    assert!(plan.ready, "缺 RustDesk 不阻塞 dry-run 预览");
    assert!(
        plan.warnings.iter().any(|w| w.contains("未找到 RustDesk")),
        "必须给用户明确提示，而不是等 spawn 才报系统找不到文件"
    );
}

#[test]
fn controller_rustdesk_gui_args_survive_path_override() {
    let install_dir = sandbox("args-install");
    let system_dir = sandbox("args-system");
    let rustdesk_path = fake_rustdesk(&system_dir);
    let mut config = AppConfig::default();
    config.role = "controller".into();
    config.peer_address = "192.168.0.48".into();

    let plan = build_launch_plan_with_rustdesk(&config, install_dir, rustdesk_path.clone());
    let rustdesk = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Rustdesk)
        .unwrap();

    // 控制端自动连接对端，路径覆盖不影响 --connect 参数。
    assert_eq!(rustdesk.args, vec!["--connect", "192.168.0.48:21118"]);
    assert_eq!(rustdesk.program, rustdesk_path);
}
