//! 真机验证：看门狗强杀进程后自动拉起（用户 10:31 要求的"强杀真机验证"）。
//!
//! 用真实 `SystemSpawner` + 真实系统进程 `ping.exe -t`（无窗口、不占业务端口），
//! 强杀后驱动 watchdog，断言进程被重新拉起、PID 变化。
//! 该测试默认 `#[ignore]`，只在开发机手动跑：
//!   cargo test -p kvm-launcher --test watchdog_live -- --ignored --nocapture
//! 不进常规 CI，避免依赖系统进程与计时。

#![cfg(windows)]
#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::AppConfig;
use kvm_launcher::orchestrator::{build_launch_plan, Component, LaunchPlan};
use kvm_launcher::supervisor::{Supervisor, SystemSpawner};
use kvm_launcher::watchdog::{TickOutcome, Watchdog, WatchdogConfig};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn live_plan() -> LaunchPlan {
    // 用真实 bridge 路径占位，但进程体替换为系统 ping —— 只为验证进程监督，
    // 不碰 38117/38118/38119 业务端口，也不弹 GUI。
    let mut c = AppConfig::default();
    c.role = "controlled".into();
    let mut plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
    // 只有一个组件：ping 进程，桥接组件槽位仅作标识。
    plan.processes.truncate(1);
    plan.processes[0].program = PathBuf::from("C:\\Windows\\System32\\ping.exe");
    plan.processes[0].args = vec!["-t".into(), "127.0.0.1".into()];
    plan
}

#[test]
#[ignore = "真机验证：强杀系统进程 + 看门狗拉起，手动运行"]
fn watchdog_restarts_killed_real_process() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let plan = live_plan();
    let mut sup = Supervisor::new(SystemSpawner);
    sup.start(&plan).expect("启动 ping 进程失败");
    assert_eq!(sup.running_components(), vec![Component::Bridge]);

    // 找到刚起的 ping.exe（按命令行 -t 127.0.0.1 精确匹配，避免误杀其他 ping）。
    let find_ping = || -> Vec<u32> {
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "Get-CimInstance Win32_Process -Filter \"name='ping.exe'\" | Where-Object { $_.CommandLine -like '*-t 127.0.0.1*' } | ForEach-Object { $_.ProcessId }",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok();
        match out {
            Some(o) => String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|s| s.trim().parse().ok())
                .collect(),
            None => vec![],
        }
    };

    let before = find_ping();
    assert!(!before.is_empty(), "启动后应能找到 ping 进程");
    let victim = before[0];

    // 强杀该进程。
    let killed = std::process::Command::new("taskkill")
        .args(["/PID", &victim.to_string(), "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(killed, "强杀 ping 进程失败");

    // 等进程真正退出，再驱动看门狗。
    std::thread::sleep(Duration::from_millis(300));

    let cfg = WatchdogConfig {
        base_backoff: Duration::ZERO, // 真机验证不等退避
        max_backoff: Duration::ZERO,
        max_attempts: 3,
        stable_window: Duration::from_secs(60),
    };
    let mut wd = Watchdog::new(cfg);
    let outcome = wd.tick_at(&mut sup, &plan, Instant::now());
    assert!(
        matches!(
            outcome,
            TickOutcome::Restarted {
                component: Component::Bridge,
                ..
            }
        ),
        "强杀后看门狗必须自动重启：{:?}",
        outcome
    );
    assert_eq!(sup.state(), &kvm_launcher::supervisor::RunState::Running);

    let after = find_ping();
    assert!(!after.is_empty(), "重启后应有新的 ping 进程");
    assert!(!after.contains(&victim), "新进程 PID 应不同于被杀的 PID");

    // 清理：停掉 supervisor 管理的进程（watchdog 重启的那个）。
    let _ = sup.stop();
    // 兜底清掉可能残留的 ping。
    for pid in find_ping() {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[test]
#[ignore = "辅助：确认 live_plan 不碰业务端口"]
fn live_plan_uses_only_one_component() {
    let plan = live_plan();
    assert_eq!(plan.processes.len(), 1);
    assert!(plan.processes[0]
        .program
        .to_string_lossy()
        .contains("ping.exe"));
}
