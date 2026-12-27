//! G3 进程编排测试（RED → GREEN）。
//! 覆盖：配置驱动启动计划、直连 toml 生成、防火墙命令、监督器启停与回滚。

use kvm_launcher::config::AppConfig;
use kvm_launcher::orchestrator::{
    build_firewall_plan, build_launch_plan, build_rustdesk_direct_toml, Component, DirectAccess,
    FirewallCommand, ProcessSpec,
};
use std::path::PathBuf;

fn sample_config() -> AppConfig {
    AppConfig::default()
}

// ---- 启动计划：配置驱动 ----

#[test]
fn launch_plan_starts_three_processes_in_dependency_order() {
    let plan = build_launch_plan(&sample_config(), PathBuf::from("C:\\Longrel"));
    let names: Vec<_> = plan.processes.iter().map(|p| p.component).collect();
    assert_eq!(
        names,
        vec![Component::Bridge, Component::Deskflow, Component::Rustdesk]
    );
}

#[test]
fn launch_plan_paths_come_from_install_dir() {
    let plan = build_launch_plan(&sample_config(), PathBuf::from("D:\\Apps\\Longrel"));
    assert_eq!(
        plan.processes[0].program,
        PathBuf::from("D:\\Apps\\Longrel\\kvm-bridge.exe")
    );
    assert_eq!(
        plan.processes[1].program,
        PathBuf::from("D:\\Apps\\Longrel\\deskflow-core.exe")
    );
    assert_eq!(
        plan.processes[2].program,
        PathBuf::from("D:\\Apps\\Longrel\\rustdesk.exe")
    );
}

#[test]
fn controlled_role_starts_deskflow_server_without_peer() {
    let mut c = sample_config();
    c.role = "controlled".into();
    let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    let deskflow = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Deskflow)
        .unwrap();
    assert_eq!(deskflow.args, vec!["server"]);
    let rustdesk = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Rustdesk)
        .unwrap();
    assert_eq!(
        rustdesk.args,
        vec!["--server"],
        "被控端无窗口监听，不主动 connect"
    );
}

#[test]
fn controller_role_auto_connects_to_peer() {
    let mut c = sample_config();
    c.role = "controller".into();
    c.peer_address = "192.168.0.48".into();
    let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    let rustdesk = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Rustdesk)
        .unwrap();
    // 控制端已知对端地址，直接 --connect；换目标只需改设置页后重启。
    assert_eq!(rustdesk.args, vec!["--connect", "192.168.0.48:21118"]);
    let deskflow = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Deskflow)
        .unwrap();
    assert_eq!(deskflow.args, vec!["client", "192.168.0.48"]);
}

#[test]
fn controller_without_peer_fails_plan_with_reason() {
    let mut c = sample_config();
    c.role = "controller".into();
    c.peer_address.clear();
    let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    assert!(!plan.ready, "控制端缺对端地址，计划不可执行");
    assert!(plan.blockers.iter().any(|b| b.contains("对端地址")));
}

#[test]
fn controlled_role_ignores_peer_field() {
    let mut c = sample_config();
    c.role = "controlled".into();
    c.peer_address = "10.0.0.1".into();
    let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    assert!(plan.ready);
    let rustdesk = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Rustdesk)
        .unwrap();
    assert_eq!(
        rustdesk.args,
        vec!["--server"],
        "被控端忽略 peer，只做无窗口监听"
    );
}

#[test]
fn seat_limit_travels_into_plan_for_bridge() {
    let mut c = sample_config();
    c.seat_limit = 5;
    let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    assert_eq!(plan.seat_limit, 5);
}

// ---- 直连配置：写 toml + C17 降级提示 ----

#[test]
fn direct_toml_contains_direct_server_yes() {
    let toml = build_rustdesk_direct_toml(DirectAccess::Enabled { port: 21118 });
    assert!(toml.contains("[options]"));
    assert!(toml.contains("direct-server='Y'"));
    assert!(toml.contains("direct-access-port='21118'"));
}

#[test]
fn direct_toml_disabled_is_empty() {
    let toml = build_rustdesk_direct_toml(DirectAccess::Disabled);
    assert!(toml.trim().is_empty());
}

#[test]
fn direct_access_is_now_automatic_no_manual_gui_hint() {
    let plan = build_launch_plan(&sample_config(), PathBuf::from("C:\\Longrel"));
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.contains("自动开启 RustDesk 直连")),
        "直连已自动化，警告须说明自动开启而非让用户手动点 GUI"
    );
    assert!(
        !plan
            .warnings
            .iter()
            .any(|w| w.contains("C17") || w.contains("必须在 RustDesk GUI")),
        "过时的「写 toml 不可靠、必须手动开 GUI」提示不能再出现"
    );
}

// ---- 防火墙命令：幂等 query + add ----

#[test]
fn firewall_plan_is_query_then_add() {
    let steps = build_firewall_plan(21118, "Longrel KVM 直连");
    assert_eq!(steps.len(), 2);
    match &steps[0] {
        FirewallCommand::Query { port, .. } => assert_eq!(*port, 21118),
        other => panic!("首步应为 query，实际 {:?}", other),
    }
    match &steps[1] {
        FirewallCommand::Add { port, rule, .. } => {
            assert_eq!(*port, 21118);
            assert!(rule.contains("Longrel"));
        }
        other => panic!("次步应为 add，实际 {:?}", other),
    }
}

#[test]
fn firewall_command_renders_netsh_text() {
    let steps = build_firewall_plan(21118, "Longrel KVM 直连");
    let rendered: Vec<String> = steps.iter().map(|s| s.render()).collect();
    assert!(rendered[0].contains("netsh advfirewall firewall show rule"));
    assert!(rendered[1].contains("netsh advfirewall firewall add rule"));
    assert!(rendered[1].contains("localport=21118"));
    assert!(rendered[1].contains("dir=in"));
    assert!(rendered[1].contains("action=allow"));
}

// ---- 计划对配置的消费：配置生效闭环（不落盘） ----

#[test]
fn plan_reflects_config_role_and_hotkeys() {
    let mut c = sample_config();
    c.role = "controlled".into();
    c.hotkeys.insert("switch".into(), "Ctrl+Shift+A".into());
    let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    assert_eq!(plan.role, "controlled");
    assert_eq!(plan.hotkeys.get("switch").unwrap(), "Ctrl+Shift+A");
}

// 编译期占位：确保 ProcessSpec 被导出（监督器测试在 supervisor.rs）
#[test]
fn process_spec_is_exported() {
    let spec = ProcessSpec {
        component: Component::Bridge,
        program: PathBuf::from("kvm-bridge.exe"),
        args: vec![],
        env: vec![],
    };
    assert_eq!(spec.component, Component::Bridge);
}

// 防止 LaunchPlan 未实现 Debug 时测试失败信息不可读
#[test]
fn launch_plan_is_debug_printable() {
    let plan = build_launch_plan(&sample_config(), PathBuf::from("C:\\Longrel"));
    let _ = format!("{:?}", plan);
}
