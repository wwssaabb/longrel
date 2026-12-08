//! G6 崩溃自动重启定时器：纯逻辑层，时钟注入便于测试，不依赖 Tauri。
//!
//! 设计要点：
//! - 只在监管链仍有效时检查健康：Running，或组件崩溃等待自动恢复的 Failed。
//!   用户主动 stop、启动/前置阶段失败不会被"复活"，但会回显 Degraded 与崩溃区分。
//! - 第一次崩溃立即重启；之后按指数退避（base → 2× → 4× … 封顶），避免抖动风暴。
//! - 稳定运行超过 `stable_window` 后计数清零，长期运行不会因偶发崩溃误判为"反复崩溃"。
//! - 达到 `max_attempts` 后进入 `disabled`，只能由 `reset()`（用户重新点启动）解除。

use crate::orchestrator::{Component, LaunchPlan};
use crate::supervisor::{ProcessSpawner, RunState, Supervisor};
use serde::Serialize;
use std::time::Duration;

/// 定时器参数。生产用默认值；测试用短退避 + 注入时钟，全程零 sleep。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogConfig {
    pub base_backoff: Duration,
    pub max_backoff: Duration,
    pub max_attempts: u32,
    pub stable_window: Duration,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            base_backoff: Duration::from_secs(2),
            max_backoff: Duration::from_secs(30),
            max_attempts: 5,
            stable_window: Duration::from_secs(60),
        }
    }
}

/// 第 attempt 次重启前需要等待的退避时长。attempt=0 表示首次，不等待。
pub fn backoff_for(attempt: u32, config: &WatchdogConfig) -> Duration {
    if attempt == 0 {
        return Duration::ZERO;
    }
    let mut d = config.base_backoff;
    for _ in 1..attempt {
        d = d.checked_mul(2).unwrap_or(config.max_backoff);
        if d >= config.max_backoff {
            return config.max_backoff;
        }
    }
    d.min(config.max_backoff)
}

/// 一次 tick 的结果，供日志与 UI 状态展示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum TickOutcome {
    /// 一切正常或不应干预的状态（用户主动停止 / 放弃后）。
    Noop,
    /// supervisor 自身异常（启动/前置阶段失败等非崩溃 Failed），看门狗不干预。
    /// 与组件崩溃（Crashed，监管链仍有效、可自动重启）严格区分。
    Degraded { reason: String },
    /// 已自动重启。
    Restarted { component: Component, attempt: u32 },
    /// 处于退避窗口，等待下一次 tick；未重启。
    Waiting {
        component: Component,
        remaining: Duration,
    },
    /// 连续重启次数达上限，停止自动干预，等用户处理。
    GaveUp { component: Component },
    /// 重启命令本身失败。
    Failed { reason: String },
    /// 补拉了启动时因缺文件被跳过的组件（文件已就位）。
    /// 不计入崩溃重启次数——这是恢复，不是反复崩溃。
    Recovered { components: Vec<Component> },
}

/// 回显给 UI 的看门狗状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WatchdogStatus {
    pub attempts: u32,
    pub max_attempts: u32,
    pub disabled: bool,
    pub since_last_restart_secs: Option<u64>,
    pub next_backoff_secs: u64,
}

/// 崩溃自动重启器。持有一个连续失败计数，不持有进程句柄。
#[derive(Debug, Clone)]
pub struct Watchdog {
    config: WatchdogConfig,
    attempts: u32,
    last_restart: Option<std::time::Instant>,
    disabled: bool,
}

impl Watchdog {
    pub fn new(config: WatchdogConfig) -> Self {
        Self {
            config,
            attempts: 0,
            last_restart: None,
            disabled: false,
        }
    }

    pub fn status(&self) -> WatchdogStatus {
        let now = std::time::Instant::now();
        WatchdogStatus {
            attempts: self.attempts,
            max_attempts: self.config.max_attempts,
            disabled: self.disabled,
            since_last_restart_secs: self
                .last_restart
                .map(|t| now.saturating_duration_since(t).as_secs()),
            next_backoff_secs: backoff_for(self.attempts + 1, &self.config).as_secs(),
        }
    }

    /// 用户重新点启动 / 停止时清空计数与放弃状态。
    pub fn reset(&mut self) {
        self.attempts = 0;
        self.last_restart = None;
        self.disabled = false;
    }

    /// 生产入口：以当前时刻执行一次健康检查与必要的重启。
    pub fn tick<S: ProcessSpawner>(
        &mut self,
        sup: &mut Supervisor<S>,
        plan: &LaunchPlan,
    ) -> TickOutcome {
        self.tick_at(sup, plan, std::time::Instant::now())
    }

    /// 测试入口：注入时钟，零 sleep。
    pub fn tick_at<S: ProcessSpawner>(
        &mut self,
        sup: &mut Supervisor<S>,
        plan: &LaunchPlan,
        now: std::time::Instant,
    ) -> TickOutcome {
        // 用户主动停止：定时器一律不干预。
        if *sup.state() == RunState::Idle {
            return TickOutcome::Noop;
        }
        // 关键区分：check_health 会把"组件崩溃"记成 Failed，但监管链还在，
        // 退避等待期间也必须继续 tick；只有启动/前置阶段失败才是 Degraded 终态。
        // 若把二者都当成 Noop，Waiting 一次后看门狗将永久停摆。
        if !sup.is_supervising() {
            let reason = match sup.state() {
                RunState::Failed(reason) => reason.clone(),
                other => format!("{:?}", other),
            };
            return TickOutcome::Degraded { reason };
        }

        // 先补拉缺文件的组件：文件就位后无需用户重启 launcher。
        // 补拉不计入 attempts（那是崩溃退避计数），但若本 tick 有补拉，
        // 顺带处理可能的崩溃，避免同一 tick 漏掉。
        let recovered = sup.recover_deferred(plan);

        let crashed = sup.check_health();
        if crashed.is_empty() {
            // 外部已把崩溃组件拉起 / 崩溃态自然消失：恢复 Running，
            // 避免 UI 永远停在"崩溃"而 watchdog 又不再重启。
            sup.clear_crash_failure();
        }
        if !recovered.is_empty() && crashed.is_empty() {
            return TickOutcome::Recovered {
                components: recovered,
            };
        }
        if crashed.is_empty() {
            // 稳定运行够久，说明上次的崩溃是偶发，清零连续计数。
            if let Some(last) = self.last_restart {
                if now.saturating_duration_since(last) >= self.config.stable_window {
                    self.attempts = 0;
                    self.last_restart = None;
                }
            }
            return TickOutcome::Noop;
        }

        let component = crashed[0];
        if self.disabled {
            return TickOutcome::Noop;
        }
        if self.attempts >= self.config.max_attempts {
            self.disabled = true;
            return TickOutcome::GaveUp { component };
        }

        let needed = backoff_for(self.attempts + 1, &self.config);
        if let Some(last) = self.last_restart {
            let elapsed = now.saturating_duration_since(last);
            if elapsed < needed {
                return TickOutcome::Waiting {
                    component,
                    remaining: needed - elapsed,
                };
            }
        }

        match sup.restart(&crashed, plan) {
            Ok(()) => {
                self.attempts += 1;
                self.last_restart = Some(now);
                TickOutcome::Restarted {
                    component,
                    attempt: self.attempts,
                }
            }
            Err(reason) => TickOutcome::Failed { reason },
        }
    }
}

/// 协同更新标志 RAII：构造时置 true，离开作用域（包括 panic 展开）时置 false。
///
/// 回调只负责一次 bool 写入，不持有长生命周期的锁。main.rs 推荐在持锁块之前
/// 创建，回调内部再短暂锁 runtime，避免与更新流程里的 runtime 锁重入：
///
/// ```ignore
/// let _guard = UpdateGuard::new({
///     let runtime = state.runtime.clone();
///     move |v| { if let Ok(mut rt) = runtime.lock() { rt.updating = v; } }
/// });
/// ```
#[derive(Debug)]
pub struct UpdateGuard<F: FnMut(bool)> {
    set: F,
}

impl<F: FnMut(bool)> UpdateGuard<F> {
    /// 抢占标志并挂接自动复位。
    pub fn new(mut set: F) -> Self {
        set(true);
        Self { set }
    }

    /// 调用方已在锁内置位，只挂接 Drop 复位（注意置位与构造之间不能 panic）。
    pub fn armed(set: F) -> Self {
        Self { set }
    }
}

impl<F: FnMut(bool)> Drop for UpdateGuard<F> {
    fn drop(&mut self) {
        // 复位失败不得掩盖原始错误；unwind 中二次 panic 会直接 abort 进程。
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.set)(false)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_sane() {
        let c = WatchdogConfig::default();
        assert_eq!(c.base_backoff, Duration::from_secs(2));
        assert_eq!(c.max_attempts, 5);
        assert!(c.max_backoff >= c.base_backoff);
        assert!(c.stable_window > c.max_backoff);
    }
}
