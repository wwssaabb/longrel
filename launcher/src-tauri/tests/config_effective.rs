//! G3 配置生效闭环测试：UI 保存的 config.json → 加载 → 编排计划 → 监督器实际启动参数。
//! 这是"看配置生效没"的验收测试——证明 G2 的配置确实驱动 G3 的进程编排。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::{load_config, save_config, AppConfig};
use kvm_launcher::orchestrator::{build_launch_plan, Component};
use kvm_launcher::supervisor::{ProcessSpawner, RunState, Supervisor};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_config_path() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir()
        .join(format!("longrel-g3-test-{}-{}", std::process::id(), n))
        .join("config.json")
}

#[derive(Default)]
struct RecordingSpawner {
    spawned: Vec<(Component, Vec<String>)>,
}

impl ProcessSpawner for RecordingSpawner {
    type Handle = ();
    /// 本测试只关心参数透传，占位路径一律视为「文件就位」。
    fn exists(&self, _spec: &kvm_launcher::orchestrator::ProcessSpec) -> bool {
        true
    }
    fn spawn(&mut self, spec: &kvm_launcher::orchestrator::ProcessSpec) -> Result<(), String> {
        self.spawned.push((spec.component, spec.args.clone()));
        Ok(())
    }
    fn terminate(&mut self, _h: &mut ()) -> Result<(), String> {
        Ok(())
    }
    fn is_alive(&self, _h: &()) -> bool {
        true
    }
}

/// 模拟 UI 保存配置 → 重启启动器加载 → 构建计划 → 启动进程。
#[test]
fn saved_config_drives_real_process_arguments() {
    let path = temp_config_path();
    let mut saved = AppConfig::default();
    saved.role = "controller".into();
    saved.peer_address = "192.168.1.77".into();
    saved.hotkeys.insert("switch".into(), "Ctrl+Shift+B".into());
    saved.seat_limit = 3;
    save_config(&path, &saved).unwrap();

    // 模拟重启：从磁盘重新加载
    let loaded = load_config(&path);
    assert_eq!(loaded.role, "controller");
    assert_eq!(loaded.peer_address, "192.168.1.77");
    assert_eq!(loaded.hotkeys["switch"], "Ctrl+Shift+B");

    let plan = build_launch_plan(&loaded, PathBuf::from("C:\\Longrel"));
    assert!(plan.ready);

    let mut sup = Supervisor::new(RecordingSpawner::default());
    sup.start(&plan).unwrap();
    assert_eq!(sup.state(), &RunState::Running);

    // 断言"配置生效"落在真实进程参数上
    let spawner = sup.spawner();
    let deskflow_args = spawner
        .spawned
        .iter()
        .find(|(c, _)| *c == Component::Deskflow)
        .unwrap()
        .1
        .clone();
    assert_eq!(deskflow_args, vec!["client", "192.168.1.77"]);
    let rustdesk_args = spawner
        .spawned
        .iter()
        .find(|(c, _)| *c == Component::Rustdesk)
        .unwrap()
        .1
        .clone();
    // 控制端自动连接对端（配置里的 peer_address），无需用户在 RustDesk 界面手输地址。
    assert_eq!(rustdesk_args, vec!["--connect", "192.168.1.77:21118"]);

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// 被控端角色切换后，同一份配置落盘再加载，进程参数随之改变。
#[test]
fn role_switch_takes_effect_after_reload() {
    let path = temp_config_path();
    let mut saved = AppConfig::default();
    saved.role = "controlled".into();
    saved.peer_address = "10.0.0.9".into(); // 被控端应忽略
    save_config(&path, &saved).unwrap();

    let loaded = load_config(&path);
    let plan = build_launch_plan(&loaded, PathBuf::from("C:\\Longrel"));
    let mut sup = Supervisor::new(RecordingSpawner::default());
    sup.start(&plan).unwrap();

    let spawner = sup.spawner();
    let deskflow_args = spawner
        .spawned
        .iter()
        .find(|(c, _)| *c == Component::Deskflow)
        .unwrap()
        .1
        .clone();
    assert_eq!(deskflow_args, vec!["server"]);
    let rustdesk_args = spawner
        .spawned
        .iter()
        .find(|(c, _)| *c == Component::Rustdesk)
        .unwrap()
        .1
        .clone();
    // 被控端改为 --server 无窗口监听；直连配置在启动前由 prepare_runtime_files 写入。
    assert_eq!(rustdesk_args, vec!["--server"]);

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// 缺对端地址时，配置虽保存成功但计划拒绝启动——防止用户盲点启动。
#[test]
fn blocked_config_saves_but_refuses_to_start() {
    let path = temp_config_path();
    let mut saved = AppConfig::default();
    saved.role = "controller".into();
    saved.peer_address.clear();
    save_config(&path, &saved).unwrap();

    let loaded = load_config(&path);
    let plan = build_launch_plan(&loaded, PathBuf::from("C:\\Longrel"));
    assert!(!plan.ready);

    let mut sup = Supervisor::new(RecordingSpawner::default());
    assert!(sup.start(&plan).is_err());
    assert!(sup.spawner().spawned.is_empty());

    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
