//! G6 崩溃自动重启定时器测试（RED → GREEN）。
//! 注入时钟 Instant，测试全程零 sleep、零真实进程。

use kvm_launcher::config::AppConfig;
use kvm_launcher::orchestrator::{build_launch_plan, Component, LaunchPlan, ProcessSpec};
use kvm_launcher::supervisor::{ProcessSpawner, RunState, Supervisor};
use kvm_launcher::watchdog::{backoff_for, TickOutcome, Watchdog, WatchdogConfig};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
#[allow(dead_code)] // component 仅用于诊断打印，测试逻辑不读
struct FakeHandle {
    component: Component,
    alive: Arc<AtomicBool>,
}

#[derive(Default)]
struct FakeSpawner {
    alive: Vec<(Component, Arc<AtomicBool>)>,
    spawned: Vec<Component>,
    /// 模拟缺文件的组件（默认空 = 全部就位）。
    missing: Vec<Component>,
}

impl ProcessSpawner for FakeSpawner {
    type Handle = FakeHandle;

    /// 测试计划用的是不存在的占位路径，这里按 missing 列表判定。
    fn exists(&self, spec: &ProcessSpec) -> bool {
        !self.missing.contains(&spec.component)
    }

    fn spawn(&mut self, spec: &ProcessSpec) -> Result<Self::Handle, String> {
        self.spawned.push(spec.component);
        let flag = Arc::new(AtomicBool::new(true));
        self.alive.push((spec.component, flag.clone()));
        Ok(FakeHandle { component: spec.component, alive: flag })
    }

    fn terminate(&mut self, handle: &mut Self::Handle) -> Result<(), String> {
        handle.alive.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn is_alive(&self, handle: &Self::Handle) -> bool {
        handle.alive.load(Ordering::SeqCst)
    }
}

fn plan() -> LaunchPlan {
    let mut c = AppConfig::default();
    c.role = "controlled".into();
    build_launch_plan(&c, PathBuf::from("C:\\Longrel"))
}

fn running_supervisor() -> Supervisor<FakeSpawner> {
    let mut sup = Supervisor::new(FakeSpawner::default());
    sup.start(&plan()).unwrap();
    sup
}

fn crash_latest(sup: &mut Supervisor<FakeSpawner>, component: Component) {
    let flag = sup
        .spawner()
        .alive
        .iter()
        .rev()
        .find(|(c, _)| *c == component)
        .unwrap()
        .1
        .clone();
    flag.store(false, Ordering::SeqCst);
}

fn fast_config() -> WatchdogConfig {
    WatchdogConfig {
        base_backoff: Duration::from_secs(2),
        max_backoff: Duration::from_secs(8),
        max_attempts: 3,
        stable_window: Duration::from_secs(60),
    }
}

// ---- 退避计算（纯函数）----

#[test]
fn backoff_doubles_and_caps() {
    let cfg = fast_config();
    assert_eq!(backoff_for(1, &cfg), Duration::from_secs(2));
    assert_eq!(backoff_for(2, &cfg), Duration::from_secs(4));
    assert_eq!(backoff_for(3, &cfg), Duration::from_secs(8));
    assert_eq!(backoff_for(10, &cfg), Duration::from_secs(8), "不得超过上限");
    assert_eq!(backoff_for(0, &cfg), Duration::ZERO);
}

// ---- 基本 tick ----

#[test]
fn healthy_tick_is_noop() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let t = Instant::now();
    assert_eq!(wd.tick_at(&mut sup, &plan(), t), TickOutcome::Noop);
    assert_eq!(sup.state(), &RunState::Running);
    assert_eq!(wd.status().attempts, 0);
}

#[test]
fn first_crash_restarts_immediately() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let t = Instant::now();
    crash_latest(&mut sup, Component::Deskflow);

    assert_eq!(
        wd.tick_at(&mut sup, &plan(), t),
        TickOutcome::Restarted { component: Component::Deskflow, attempt: 1 }
    );
    assert_eq!(sup.state(), &RunState::Running);
    assert_eq!(wd.status().attempts, 1);
}

#[test]
fn second_crash_before_backoff_waits_without_restarting() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let t0 = Instant::now();

    crash_latest(&mut sup, Component::Deskflow);
    assert!(matches!(wd.tick_at(&mut sup, &plan(), t0), TickOutcome::Restarted { .. }));
    let spawned_after_first = sup.spawner().spawned.len();

    // 1 秒后再次崩溃：仍在 2 秒退避窗内，只能等待
    crash_latest(&mut sup, Component::Deskflow);
    let outcome = wd.tick_at(&mut sup, &plan(), t0 + Duration::from_secs(1));
    assert!(matches!(outcome, TickOutcome::Waiting { .. }), "退避期内不得重启");
    assert_eq!(sup.spawner().spawned.len(), spawned_after_first);
}

#[test]
fn crash_after_backoff_restarts_again() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let t0 = Instant::now();

    crash_latest(&mut sup, Component::Deskflow);
    let _ = wd.tick_at(&mut sup, &plan(), t0);

    crash_latest(&mut sup, Component::Deskflow);
    // attempt=2 的退避是 base×2 = 4 秒
    let outcome = wd.tick_at(&mut sup, &plan(), t0 + Duration::from_secs(4));
    assert_eq!(
        outcome,
        TickOutcome::Restarted { component: Component::Deskflow, attempt: 2 }
    );
}

// ---- 放弃与恢复 ----

#[test]
fn gives_up_after_max_attempts() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let mut t = Instant::now();

    for attempt in 1..=3 {
        crash_latest(&mut sup, Component::Bridge);
        assert_eq!(
            wd.tick_at(&mut sup, &plan(), t),
            TickOutcome::Restarted { component: Component::Bridge, attempt }
        );
        t += Duration::from_secs(10); // 越过退避窗
    }

    crash_latest(&mut sup, Component::Bridge);
    assert_eq!(
        wd.tick_at(&mut sup, &plan(), t + Duration::from_secs(10)),
        TickOutcome::GaveUp { component: Component::Bridge }
    );
    assert!(wd.status().disabled);
}

#[test]
fn stable_window_resets_attempt_counter() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let t0 = Instant::now();

    crash_latest(&mut sup, Component::Deskflow);
    let _ = wd.tick_at(&mut sup, &plan(), t0);
    assert_eq!(wd.status().attempts, 1);

    // 稳定运行超过稳定窗口后，一次健康 tick 清零计数
    let healthy_t = t0 + Duration::from_secs(61);
    assert_eq!(wd.tick_at(&mut sup, &plan(), healthy_t), TickOutcome::Noop);
    assert_eq!(wd.status().attempts, 0);

    crash_latest(&mut sup, Component::Deskflow);
    assert_eq!(
        wd.tick_at(&mut sup, &plan(), healthy_t + Duration::from_secs(1)),
        TickOutcome::Restarted { component: Component::Deskflow, attempt: 1 }
    );
}

#[test]
fn reset_clears_disabled_state() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let mut t = Instant::now();
    for _ in 0..3 {
        crash_latest(&mut sup, Component::Bridge);
        let _ = wd.tick_at(&mut sup, &plan(), t);
        t += Duration::from_secs(10);
    }
    crash_latest(&mut sup, Component::Bridge);
    let _ = wd.tick_at(&mut sup, &plan(), t + Duration::from_secs(10));
    assert!(wd.status().disabled);

    wd.reset();
    assert!(!wd.status().disabled);
    assert_eq!(wd.status().attempts, 0);
}

#[test]
fn idle_or_failed_state_is_never_auto_restarted() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    sup.stop().unwrap();
    let spawned = sup.spawner().spawned.len();

    assert_eq!(wd.tick_at(&mut sup, &plan(), Instant::now()), TickOutcome::Noop);
    assert_eq!(sup.spawner().spawned.len(), spawned, "用户主动停止后不得被定时器拉起");
    assert_eq!(sup.state(), &RunState::Idle);
}

#[test]
fn multi_component_crash_restarts_all_in_one_tick() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    crash_latest(&mut sup, Component::Bridge);
    crash_latest(&mut sup, Component::Deskflow);

    let outcome = wd.tick_at(&mut sup, &plan(), Instant::now());
    assert!(matches!(outcome, TickOutcome::Restarted { .. }));
    assert_eq!(sup.running_components().len(), 3);
    assert_eq!(sup.state(), &RunState::Running);
}

#[test]
fn watchdog_status_is_serializable() {
    let wd = Watchdog::new(fast_config());
    let text = serde_json::to_string(&wd.status()).unwrap();
    assert!(text.contains("attempts"));
    assert!(text.contains("max_attempts"));
    assert!(text.contains("disabled"));
}

#[test]
fn tick_recovers_deferred_component_when_file_arrives() {
    let fake = FakeSpawner { missing: vec![Component::Rustdesk], ..Default::default() };
    let mut sup = Supervisor::new(fake);
    sup.start(&plan()).unwrap();
    let mut wd = Watchdog::new(fast_config());

    // 文件仍缺：tick 不补拉，也不计入崩溃重启次数。
    assert_eq!(wd.tick_at(&mut sup, &plan(), Instant::now()), TickOutcome::Noop);
    assert_eq!(wd.status().attempts, 0);

    // 文件补齐：下个 tick 自动补拉，返回 Recovered 而非 Restarted。
    sup.spawner_mut().missing.clear();
    assert_eq!(
        wd.tick_at(&mut sup, &plan(), Instant::now()),
        TickOutcome::Recovered { components: vec![Component::Rustdesk] }
    );
    assert_eq!(sup.running_components().len(), 3);
    assert_eq!(wd.status().attempts, 0, "补拉不是崩溃重启，不占退避次数");
}

#[test]
fn tick_restart_outcome_is_serializable() {
    let text = serde_json::to_string(&TickOutcome::Recovered { components: vec![Component::Bridge] }).unwrap();
    assert!(text.contains("Recovered"));
}
