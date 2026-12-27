//! G6 崩溃自动重启定时器测试（RED → GREEN）。
//! 注入时钟 Instant，测试全程零 sleep、零真实进程。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::AppConfig;
use kvm_launcher::orchestrator::{build_launch_plan, Component, LaunchPlan, ProcessSpec};
use kvm_launcher::supervisor::{ProcessSpawner, RunState, Supervisor};
use kvm_launcher::watchdog::{backoff_for, TickOutcome, UpdateGuard, Watchdog, WatchdogConfig};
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
        Ok(FakeHandle {
            component: spec.component,
            alive: flag,
        })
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
    assert_eq!(
        backoff_for(10, &cfg),
        Duration::from_secs(8),
        "不得超过上限"
    );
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
        TickOutcome::Restarted {
            component: Component::Deskflow,
            attempt: 1
        }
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
    assert!(matches!(
        wd.tick_at(&mut sup, &plan(), t0),
        TickOutcome::Restarted { .. }
    ));
    let spawned_after_first = sup.spawner().spawned.len();

    // 1 秒后再次崩溃：仍在 2 秒退避窗内，只能等待
    crash_latest(&mut sup, Component::Deskflow);
    let outcome = wd.tick_at(&mut sup, &plan(), t0 + Duration::from_secs(1));
    assert!(
        matches!(outcome, TickOutcome::Waiting { .. }),
        "退避期内不得重启"
    );
    assert_eq!(sup.spawner().spawned.len(), spawned_after_first);
}

#[test]
fn waiting_then_backoff_elapsed_restarts_instead_of_noop() {
    let mut sup = running_supervisor();
    let mut wd = Watchdog::new(fast_config());
    let t0 = Instant::now();

    crash_latest(&mut sup, Component::Deskflow);
    assert!(matches!(
        wd.tick_at(&mut sup, &plan(), t0),
        TickOutcome::Restarted { attempt: 1, .. }
    ));

    // 退避窗内再次崩溃 → Waiting，且此时 supervisor 因 check_health 处于 Failed。
    crash_latest(&mut sup, Component::Deskflow);
    assert!(matches!(
        wd.tick_at(&mut sup, &plan(), t0 + Duration::from_secs(1)),
        TickOutcome::Waiting { .. }
    ));

    // 关键回归：Waiting 不得让看门狗永久停摆。退避到点后必须重启。
    let outcome = wd.tick_at(&mut sup, &plan(), t0 + Duration::from_secs(4));
    assert_eq!(
        outcome,
        TickOutcome::Restarted {
            component: Component::Deskflow,
            attempt: 2
        },
        "Waiting 之后退避到点必须重启，而不是 Noop"
    );
    assert_eq!(sup.state(), &RunState::Running);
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
        TickOutcome::Restarted {
            component: Component::Deskflow,
            attempt: 2
        }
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
            TickOutcome::Restarted {
                component: Component::Bridge,
                attempt
            }
        );
        t += Duration::from_secs(10); // 越过退避窗
    }

    crash_latest(&mut sup, Component::Bridge);
    assert_eq!(
        wd.tick_at(&mut sup, &plan(), t + Duration::from_secs(10)),
        TickOutcome::GaveUp {
            component: Component::Bridge
        }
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
        TickOutcome::Restarted {
            component: Component::Deskflow,
            attempt: 1
        }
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

    assert_eq!(
        wd.tick_at(&mut sup, &plan(), Instant::now()),
        TickOutcome::Noop
    );
    assert_eq!(
        sup.spawner().spawned.len(),
        spawned,
        "用户主动停止后不得被定时器拉起"
    );
    assert_eq!(sup.state(), &RunState::Idle);
}

#[test]
fn degraded_supervisor_returns_degraded_not_noop() {
    let mut sup = running_supervisor();
    sup.mark_failed("座位表写入失败");
    let mut wd = Watchdog::new(fast_config());
    let spawned = sup.spawner().spawned.len();

    assert_eq!(
        wd.tick_at(&mut sup, &plan(), Instant::now()),
        TickOutcome::Degraded {
            reason: "座位表写入失败".into()
        }
    );
    assert_eq!(sup.spawner().spawned.len(), spawned, "退化态不得被自动拉起");
    assert!(!sup.is_supervising());
}

#[test]
fn crashed_component_keeps_supervisor_supervising() {
    let mut sup = running_supervisor();
    crash_latest(&mut sup, Component::Bridge);
    assert!(!sup.check_health().is_empty());

    // 组件崩了但监管链仍在：Failed 是可恢复的 Crashed，不是 Degraded。
    assert!(sup.is_crash_failure());
    assert!(sup.is_supervising());
    assert!(matches!(sup.state(), RunState::Failed(_)));

    sup.mark_failed("启动前置失败");
    assert!(!sup.is_crash_failure());
    assert!(!sup.is_supervising());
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
    let fake = FakeSpawner {
        missing: vec![Component::Rustdesk],
        ..Default::default()
    };
    let mut sup = Supervisor::new(fake);
    sup.start(&plan()).unwrap();
    let mut wd = Watchdog::new(fast_config());

    // 文件仍缺：tick 不补拉，也不计入崩溃重启次数。
    assert_eq!(
        wd.tick_at(&mut sup, &plan(), Instant::now()),
        TickOutcome::Noop
    );
    assert_eq!(wd.status().attempts, 0);

    // 文件补齐：下个 tick 自动补拉，返回 Recovered 而非 Restarted。
    sup.spawner_mut().missing.clear();
    assert_eq!(
        wd.tick_at(&mut sup, &plan(), Instant::now()),
        TickOutcome::Recovered {
            components: vec![Component::Rustdesk]
        }
    );
    assert_eq!(sup.running_components().len(), 3);
    assert_eq!(wd.status().attempts, 0, "补拉不是崩溃重启，不占退避次数");
}

#[test]
fn tick_restart_outcome_is_serializable() {
    let text = serde_json::to_string(&TickOutcome::Recovered {
        components: vec![Component::Bridge],
    })
    .unwrap();
    assert!(text.contains("Recovered"));
}

// ---- 更新标志 RAII ----

#[test]
fn update_guard_resets_flag_on_scope_exit() {
    let flag = Arc::new(std::sync::Mutex::new(false));
    let setter_flag = flag.clone();
    {
        let _guard = UpdateGuard::new(move |v| {
            if let Ok(mut f) = setter_flag.lock() {
                *f = v;
            }
        });
        assert!(*flag.lock().unwrap(), "构造时应抢占标志");
        // guard 不持有 runtime 锁，回调外可再次加锁读取。
        assert!(*flag.lock().unwrap());
    }
    assert!(!*flag.lock().unwrap(), "离开作用域必须复位标志");
}

#[test]
fn update_guard_resets_flag_on_panic() {
    let flag = Arc::new(AtomicBool::new(false));
    let setter_flag = flag.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = UpdateGuard::new(move |v| setter_flag.store(v, Ordering::SeqCst));
        assert!(flag.load(Ordering::SeqCst));
        panic!("模拟更新过程中失败");
    }));

    assert!(result.is_err());
    assert!(
        !flag.load(Ordering::SeqCst),
        "panic 展开时也必须复位 updating，否则 watchdog 永久停摆"
    );
}
