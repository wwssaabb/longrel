//! G3 进程监督器测试（RED → GREEN）。
//! 用 FakeSpawner 注入，全程不真起进程，可在 CI 跑。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::AppConfig;
use kvm_launcher::orchestrator::{build_launch_plan, Component, LaunchPlan};
use kvm_launcher::supervisor::{ProcessSpawner, RunState, Supervisor};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
struct FakeHandle {
    component: Component,
    alive: Arc<AtomicBool>,
}

#[derive(Default)]
struct FakeSpawner {
    /// 记录 spawn 顺序（组件名）
    spawned: Vec<Component>,
    /// 记录 terminate 顺序（组件名）
    terminated: Vec<Component>,
    /// 让指定组件 spawn 失败
    fail_on: Option<Component>,
    /// 存活标志，测试可置 false 模拟崩溃
    alive: Vec<(Component, Arc<AtomicBool>)>,
    /// 模拟这些组件的 exe 文件不存在
    missing: Vec<Component>,
}

impl ProcessSpawner for FakeSpawner {
    type Handle = FakeHandle;

    fn exists(&self, spec: &kvm_launcher::orchestrator::ProcessSpec) -> bool {
        !self.missing.contains(&spec.component)
    }

    fn spawn(
        &mut self,
        spec: &kvm_launcher::orchestrator::ProcessSpec,
    ) -> Result<Self::Handle, String> {
        self.spawned.push(spec.component);
        if self.fail_on == Some(spec.component) {
            return Err(format!(
                "spawn {} failed (injected)",
                spec.component.exe_name()
            ));
        }
        let flag = Arc::new(AtomicBool::new(true));
        self.alive.push((spec.component, flag.clone()));
        Ok(FakeHandle {
            component: spec.component,
            alive: flag,
        })
    }

    fn terminate(&mut self, handle: &mut Self::Handle) -> Result<(), String> {
        self.terminated.push(handle.component);
        handle.alive.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn is_alive(&self, handle: &Self::Handle) -> bool {
        handle.alive.load(Ordering::SeqCst)
    }
}

fn controlled_plan() -> LaunchPlan {
    let mut c = AppConfig::default();
    c.role = "controlled".into();
    build_launch_plan(&c, PathBuf::from("C:\\Longrel"))
}

fn controller_plan() -> LaunchPlan {
    let mut c = AppConfig::default();
    c.role = "controller".into();
    c.peer_address = "192.168.0.48".into();
    build_launch_plan(&c, PathBuf::from("C:\\Longrel"))
}

// ---- 顺序启动 ----

#[test]
fn start_spawns_in_dependency_order() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    assert_eq!(
        sup.spawner().spawned,
        vec![Component::Bridge, Component::Deskflow, Component::Rustdesk]
    );
    assert_eq!(sup.state(), &RunState::Running);
}

#[test]
fn running_components_are_tracked() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    assert_eq!(
        sup.running_components(),
        vec![Component::Bridge, Component::Deskflow, Component::Rustdesk]
    );
}

// ---- 反序停止 ----

#[test]
fn stop_terminates_in_reverse_order() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    sup.stop().unwrap();
    assert_eq!(
        sup.spawner().terminated,
        vec![Component::Rustdesk, Component::Deskflow, Component::Bridge]
    );
    assert!(sup.running_components().is_empty());
    assert_eq!(sup.state(), &RunState::Idle);
}

#[test]
fn stop_when_idle_is_noop() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.stop().unwrap();
    assert!(sup.spawner().terminated.is_empty());
    assert_eq!(sup.state(), &RunState::Idle);
}

// ---- 失败回滚 ----

#[test]
fn spawn_failure_rolls_back_started_processes_in_reverse() {
    let mut fake = FakeSpawner::default();
    fake.fail_on = Some(Component::Rustdesk);
    let mut sup = Supervisor::new(fake);
    let err = sup.start(&controller_plan()).unwrap_err();
    assert!(err.contains("rustdesk.exe"));
    assert_eq!(
        sup.spawner().terminated,
        vec![Component::Deskflow, Component::Bridge],
        "最后一个失败时，已起的两个须反序清理，无残留"
    );
    assert!(sup.running_components().is_empty());
    assert!(matches!(sup.state(), RunState::Failed(_)));
}

#[test]
fn first_spawn_failure_has_nothing_to_rollback() {
    let mut fake = FakeSpawner::default();
    fake.fail_on = Some(Component::Bridge);
    let mut sup = Supervisor::new(fake);
    assert!(sup.start(&controlled_plan()).is_err());
    assert!(sup.spawner().terminated.is_empty());
}

// ---- 计划未就绪时拒绝启动 ----

#[test]
fn refuses_to_start_when_plan_blocked() {
    let mut c = AppConfig::default();
    c.role = "controller".into();
    c.peer_address.clear();
    let blocked = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    let mut sup = Supervisor::new(FakeSpawner::default());
    let err = sup.start(&blocked).unwrap_err();
    assert!(err.contains("对端地址"));
    assert!(
        sup.spawner().spawned.is_empty(),
        "未就绪计划不得启动任何进程"
    );
}

// ---- 崩溃检测与重启 ----

#[test]
fn detects_crashed_process() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    // 模拟 deskflow 崩溃
    let deskflow_flag = sup
        .spawner()
        .alive
        .iter()
        .find(|(c, _)| *c == Component::Deskflow)
        .unwrap()
        .1
        .clone();
    deskflow_flag.store(false, Ordering::SeqCst);

    assert_eq!(sup.check_health(), vec![Component::Deskflow]);
    assert_eq!(
        sup.state(),
        &RunState::Failed("deskflow-core.exe 崩溃".into())
    );
}

#[test]
fn restart_replaces_crashed_process_without_touching_healthy_ones() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    let deskflow_flag = sup
        .spawner()
        .alive
        .iter()
        .find(|(c, _)| *c == Component::Deskflow)
        .unwrap()
        .1
        .clone();
    deskflow_flag.store(false, Ordering::SeqCst);

    let crashed = sup.check_health();
    sup.restart(&crashed, &controlled_plan()).unwrap();

    let f = sup.spawner();
    // bridge 与 rustdesk 未被重复 spawn；deskflow 被清掉旧的再起新的
    assert_eq!(
        f.spawned,
        vec![
            Component::Bridge,
            Component::Deskflow,
            Component::Rustdesk,
            Component::Deskflow
        ]
    );
    assert_eq!(f.terminated, vec![Component::Deskflow]);
    assert_eq!(sup.state(), &RunState::Running);
    assert_eq!(
        sup.running_components(),
        vec![Component::Bridge, Component::Rustdesk, Component::Deskflow]
    );
}

#[test]
fn check_health_on_healthy_supervisor_keeps_running() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    assert!(sup.check_health().is_empty());
    assert_eq!(sup.state(), &RunState::Running);
}

// ---- 重启后再次停止不残留 ----

#[test]
fn stop_after_restart_terminates_every_live_handle() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    let flag = sup
        .spawner()
        .alive
        .iter()
        .find(|(c, _)| *c == Component::Bridge)
        .unwrap()
        .1
        .clone();
    flag.store(false, Ordering::SeqCst);
    let crashed = sup.check_health();
    sup.restart(&crashed, &controlled_plan()).unwrap();
    sup.stop().unwrap();

    let f = sup.spawner();
    assert_eq!(
        f.terminated
            .iter()
            .filter(|c| **c == Component::Bridge)
            .count(),
        2
    );
    assert!(sup.running_components().is_empty());
}

// ---- 缺组件时的降级：bridge 必需，其余可选 ----

#[test]
fn start_skips_missing_optional_components() {
    let fake = FakeSpawner {
        missing: vec![Component::Deskflow, Component::Rustdesk],
        ..Default::default()
    };
    let mut sup = Supervisor::new(fake);
    sup.start(&controlled_plan()).unwrap();

    // 只起了 bridge，缺失的两个不 spawn
    assert_eq!(sup.spawner().spawned, vec![Component::Bridge]);
    assert_eq!(sup.running_components(), vec![Component::Bridge]);
    assert_eq!(sup.state(), &RunState::Running);

    // 跳过原因如实回显给 UI，不能静默降级
    let status = sup.status();
    assert_eq!(status.skipped.len(), 2);
    assert!(status
        .skipped
        .iter()
        .any(|s| s.contains("deskflow-core.exe")));
    assert!(status.skipped.iter().any(|s| s.contains("rustdesk.exe")));
    assert!(status.skipped.iter().all(|s| s.contains("已跳过")));
}

#[test]
fn start_fails_closed_when_bridge_missing() {
    let fake = FakeSpawner {
        missing: vec![Component::Bridge],
        ..Default::default()
    };
    let mut sup = Supervisor::new(fake);
    let err = sup.start(&controlled_plan()).unwrap_err();

    assert!(
        err.contains("kvm-bridge.exe"),
        "错误要指名缺哪个文件：{}",
        err
    );
    assert!(err.contains("画面通道"), "要说清后果：{}", err);
    assert_eq!(sup.state(), &RunState::Failed(err));
    // 一个都不该起，不能半启动
    assert!(sup.spawner().spawned.is_empty());
}

#[test]
fn stop_clears_skipped_list() {
    let fake = FakeSpawner {
        missing: vec![Component::Rustdesk],
        ..Default::default()
    };
    let mut sup = Supervisor::new(fake);
    sup.start(&controlled_plan()).unwrap();
    assert_eq!(sup.status().skipped.len(), 1);

    sup.stop().unwrap();
    assert!(
        sup.status().skipped.is_empty(),
        "停止后不应残留上次的跳过信息"
    );
}

// ---- 看门狗补盲：缺文件组件就位后补拉 ----

#[test]
fn deferred_component_is_recorded_after_skip() {
    let fake = FakeSpawner {
        missing: vec![Component::Rustdesk],
        ..Default::default()
    };
    let mut sup = Supervisor::new(fake);
    sup.start(&controlled_plan()).unwrap();
    assert_eq!(sup.deferred_components(), &[Component::Rustdesk]);
}

#[test]
fn recover_deferred_pulls_up_component_once_file_arrives() {
    let mut sup = Supervisor::new(FakeSpawner {
        missing: vec![Component::Rustdesk],
        ..Default::default()
    });
    sup.start(&controlled_plan()).unwrap();
    assert_eq!(
        sup.running_components(),
        vec![Component::Bridge, Component::Deskflow]
    );

    // 文件仍缺：补拉为空，且保持 Running（降级不是崩溃）。
    assert_eq!(sup.deferred_components(), &[Component::Rustdesk]);
    assert!(sup.recover_deferred(&controlled_plan()).is_empty());

    // 模拟用户/组件更新把 rustdesk.exe 补装回来。
    sup.spawner_mut().missing.clear();
    let recovered = sup.recover_deferred(&controlled_plan());
    assert_eq!(recovered, vec![Component::Rustdesk], "文件就位后必须补拉");
    assert_eq!(
        sup.running_components(),
        vec![Component::Bridge, Component::Deskflow, Component::Rustdesk]
    );
    assert!(
        sup.deferred_components().is_empty(),
        "补拉成功后不再 deferred"
    );
    assert!(sup.status().skipped.is_empty(), "补拉后清掉旧的跳过文案");
    assert_eq!(sup.state(), &RunState::Running);
}

#[test]
fn recover_deferred_noops_when_nothing_deferred() {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&controlled_plan()).unwrap();
    assert!(sup.recover_deferred(&controlled_plan()).is_empty());
    assert!(sup.deferred_components().is_empty());
}
