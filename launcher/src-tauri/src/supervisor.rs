//! G3 进程监督器：按依赖顺序起停、失败回滚、崩溃检测与重启。
//!
//! 通过 `ProcessSpawner` trait 注入进程操作，测试用 FakeSpawner 无副作用；
//! 生产用 `SystemSpawner`（`std::process::Command`）。状态回显给启动器 UI。

use crate::orchestrator::{Component, LaunchPlan, ProcessSpec};
use serde::Serialize;

/// 进程操作抽象。真实实现与测试 fake 都实现它。
pub trait ProcessSpawner {
    /// 进程句柄（真实实现为 std::process::Child，测试为带存活标志的假句柄）。
    type Handle;

    fn spawn(&mut self, spec: &ProcessSpec) -> Result<Self::Handle, String>;
    fn terminate(&mut self, handle: &mut Self::Handle) -> Result<(), String>;
    fn is_alive(&self, handle: &Self::Handle) -> bool;

    /// 组件程序文件是否就位。默认查真实文件系统；测试替身覆写为 true，
    /// 否则用不存在路径的假计划会被整片跳过，测不到启动顺序。
    fn exists(&self, spec: &ProcessSpec) -> bool {
        spec.program.is_file()
    }
}

/// 运行状态机（回显给 UI）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum RunState {
    Idle,
    Running,
    Failed(String),
}

/// 回显给 UI 的运行时状态（可序列化）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeStatus {
    pub state: RunState,
    pub running: Vec<Component>,
    /// 因文件缺失被跳过的组件与原因。空 = 三进程齐备，没有降级。
    pub skipped: Vec<String>,
}

/// 受监督的进程实例：组件 + 句柄。
#[derive(Debug)]
struct Managed<S: ProcessSpawner> {
    component: Component,
    handle: S::Handle,
}

/// 进程监督器。
pub struct Supervisor<S: ProcessSpawner> {
    spawner: S,
    managed: Vec<Managed<S>>,
    state: RunState,
    /// 上次启动因文件缺失被跳过的组件（含原因），供 UI 如实回显。
    skipped: Vec<String>,
    /// 因缺文件被跳过的组件本体。看门狗每 tick 复查：文件一旦就位就补拉，
    /// 补上"启动时缺失 → 用户补装后必须重启 launcher 才能用"的盲区。
    deferred: Vec<Component>,
    /// 当前 Failed 是否由 check_health 检测到的组件崩溃造成。
    /// 崩溃是看门狗的正常工作态（组件死了但监管链还在），必须允许后续 tick
    /// 继续退避/重启；启动失败、前置阶段失败等退化态必须等用户处理。
    crash_failure: bool,
}

impl<S: ProcessSpawner> Supervisor<S> {
    pub fn new(spawner: S) -> Self {
        Self {
            spawner,
            managed: Vec::new(),
            state: RunState::Idle,
            skipped: Vec::new(),
            deferred: Vec::new(),
            crash_failure: false,
        }
    }

    /// 只读访问 spawner（测试断言用）。
    pub fn spawner(&self) -> &S {
        &self.spawner
    }

    /// 可变访问 spawner（测试注入"文件补装就位"等场景）。
    pub fn spawner_mut(&mut self) -> &mut S {
        &mut self.spawner
    }

    pub fn state(&self) -> &RunState {
        &self.state
    }

    /// 当前 Failed 是否来自组件崩溃（而非启动/前置阶段失败）。
    pub fn is_crash_failure(&self) -> bool {
        self.crash_failure
    }

    /// 监管链是否仍在：Running，或崩溃后等待看门狗退避重启。
    ///
    /// 用户主动 stop（Idle）与启动失败（非崩溃 Failed）都不在此列，
    /// 看门狗不能用同一个 Noop 把二者混为一谈。
    pub fn is_supervising(&self) -> bool {
        match &self.state {
            RunState::Running => true,
            RunState::Failed(_) => self.crash_failure,
            RunState::Idle => false,
        }
    }

    /// 崩溃已消失（例如被外部拉起）：把崩溃标记连同 Failed 一起恢复为 Running。
    /// 非崩溃的 Failed 不动，仍留给 UI 的「重试」入口处理。
    pub fn clear_crash_failure(&mut self) {
        if self.crash_failure {
            self.crash_failure = false;
            if matches!(self.state, RunState::Failed(_)) {
                self.state = RunState::Running;
            }
        }
    }

    pub fn running_components(&self) -> Vec<Component> {
        self.managed.iter().map(|m| m.component).collect()
    }

    /// 被推迟（缺文件）但计划里需要的组件，供健康视图展示"正在等什么"。
    pub fn deferred_components(&self) -> &[Component] {
        &self.deferred
    }

    /// 序列化快照，供 Tauri 命令回显。
    pub fn status(&self) -> RuntimeStatus {
        RuntimeStatus {
            state: self.state.clone(),
            running: self.running_components(),
            skipped: self.skipped.clone(),
        }
    }

    /// 按计划顺序启动。任一步失败则反序回滚已启动进程，状态置 Failed。
    ///
    /// `kvm-bridge.exe` 是应用映射与画面的唯一依赖，缺它必须整体失败（fail-closed）；
    /// `deskflow-core.exe` / `rustdesk.exe` 只服务整屏 KVM，缺文件时跳过继续并在
    /// `skipped` 里如实记下原因，避免「只想用应用映射」的用户被整条链路拦住。
    ///
    /// N-15：spawn 本身即返回（进程 GUI 初始化在各自进程里异步进行），这里保持
    /// 计划顺序串行 spawn——`ProcessSpawner::spawn(&mut self)` 的 trait 签名与
    /// "启动顺序可断言"的测试语义都不允许无同步地并行调用。就绪状态由看门狗的
    /// 端口健康检查（`runtime_health::check_ports`）逐步反映，而不是固定等待。
    pub fn start(&mut self, plan: &LaunchPlan) -> Result<(), String> {
        self.crash_failure = false;
        if !plan.ready {
            return Err(plan.blockers.join("；"));
        }
        // 先清理可能的残留（幂等：重复 start 不叠加进程）
        self.cleanup_all()?;
        self.skipped.clear();
        self.deferred.clear();

        for spec in &plan.processes {
            if !self.spawner.exists(spec) {
                if spec.component == Component::Bridge {
                    let reason = format!(
                        "{} 不存在，画面通道无法启动：{}",
                        spec.component.exe_name(),
                        spec.program.display()
                    );
                    self.state = RunState::Failed(reason.clone());
                    return Err(reason);
                }
                self.skipped.push(format!(
                    "{} 不存在（{}），已跳过：整屏 KVM 不可用，应用映射不受影响",
                    spec.component.exe_name(),
                    spec.program.display()
                ));
                // 记下组件本体：看门狗每 tick 复查，文件补上后自动拉起，
                // 用户装完组件不必手动重启 launcher。
                self.deferred.push(spec.component);
                continue;
            }
            match self.spawner.spawn(spec) {
                Ok(handle) => self.managed.push(Managed {
                    component: spec.component,
                    handle,
                }),
                Err(e) => {
                    let reason = format!("{} 启动失败：{}", spec.program.display(), e);
                    // 反序回滚，不让半启动状态残留
                    let _ = self.cleanup_all();
                    self.state = RunState::Failed(reason.clone());
                    return Err(reason);
                }
            }
        }
        self.state = RunState::Running;
        Ok(())
    }

    /// 把运行时标记为失败并带上原因。用于启动前置阶段（写座位表、生成计划）
    /// 就失败、还没走到 supervisor.start 的情况——UI 需要据此显示「重试」而不是
    /// 误判成 Idle/已启动。
    pub fn mark_failed(&mut self, reason: impl Into<String>) {
        self.crash_failure = false;
        self.state = RunState::Failed(reason.into());
    }

    /// 反序停止所有进程。
    pub fn stop(&mut self) -> Result<(), String> {
        self.cleanup_all()?;
        self.skipped.clear();
        self.deferred.clear();
        self.crash_failure = false;
        self.state = RunState::Idle;
        Ok(())
    }

    /// 补拉"启动时缺文件被跳过、现在文件已就位"的组件。
    ///
    /// 看门狗每 tick 调用：补上"用户补装组件后必须重启 launcher 才能用"的盲区。
    /// 返回本次真正补拉成功的组件列表（供日志/UI）；仍缺文件的保留在 deferred
    /// 等下一 tick，不误报为崩溃。
    pub fn recover_deferred(&mut self, plan: &LaunchPlan) -> Vec<Component> {
        let mut recovered = Vec::new();
        let mut still_pending = Vec::new();
        let deferred = std::mem::take(&mut self.deferred);
        for component in deferred {
            let spec = plan.processes.iter().find(|p| p.component == component);
            let ready = spec.map(|s| self.spawner.exists(s)).unwrap_or(false);
            if !ready {
                still_pending.push(component);
                continue;
            }
            let spec = spec.expect("ready 已在上面确认 spec 存在");
            match self.spawner.spawn(spec) {
                Ok(handle) => {
                    self.managed.push(Managed { component, handle });
                    recovered.push(component);
                }
                Err(_) => {
                    // spawn 失败（如端口占用）保留在 deferred，下一 tick 再试；
                    // 不置 Failed——这是降级重试，不是用户主动停止。
                    still_pending.push(component);
                }
            }
        }
        self.deferred = still_pending;
        // 补拉成功后，清掉对应的"已跳过"文案，避免 UI 一直显示旧降级信息。
        self.skipped
            .retain(|s| !recovered.iter().any(|c| s.contains(c.exe_name())));
        recovered
    }

    /// 检测崩溃：返回已死亡进程的组件列表，并置 Failed 状态。
    pub fn check_health(&mut self) -> Vec<Component> {
        let mut crashed = Vec::new();
        // 只标记存活标志，真正清理在 restart 里，避免借用冲突
        let dead: Vec<Component> = self
            .managed
            .iter()
            .filter(|m| !self.spawner.is_alive(&m.handle))
            .map(|m| m.component)
            .collect();
        for component in &dead {
            crashed.push(*component);
        }
        if let Some(first) = crashed.first() {
            // UI 如实显示组件崩溃；同时记录"这是可自动恢复的崩溃"，
            // 让看门狗在退避等待后仍能继续 tick（不能与启动失败同视为终态）。
            self.crash_failure = true;
            self.state = RunState::Failed(format!("{} 崩溃", first.exe_name()));
        }
        crashed
    }

    /// 重启指定组件：先 terminate 旧句柄，再按计划重新 spawn。
    pub fn restart(&mut self, components: &[Component], plan: &LaunchPlan) -> Result<(), String> {
        for c in components {
            if let Some(pos) = self.managed.iter().position(|m| m.component == *c) {
                let mut old = self.managed.remove(pos);
                let _ = self.spawner.terminate(&mut old.handle);
            }
            let spec = plan
                .processes
                .iter()
                .find(|p| p.component == *c)
                .ok_or_else(|| format!("计划中缺少组件 {:?}", c))?;
            let handle = self.spawner.spawn(spec)?;
            self.managed.push(Managed {
                component: *c,
                handle,
            });
        }
        self.crash_failure = false;
        self.state = RunState::Running;
        Ok(())
    }

    /// 反序清理所有已管理进程（内部复用）。
    fn cleanup_all(&mut self) -> Result<(), String> {
        let mut last_err = None;
        while let Some(mut m) = self.managed.pop() {
            if let Err(e) = self.spawner.terminate(&mut m.handle) {
                last_err = Some(e);
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// 子进程日志单文件上限：超过就在下次启动前轮转为 `.1`（只保留一份旧日志）。
const CHILD_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// 子进程日志路径：`<配置目录>/logs/<组件 exe 名>.log`，与启动器自身日志同目录。
fn child_log_path(name: &str) -> std::path::PathBuf {
    crate::config_dir()
        .join("logs")
        .join(format!("{}.log", name))
}

/// 打开子进程日志文件（追加写），过大时先轮转。返回 stdout/stderr 两个句柄。
/// 打不开返回 None：日志失败不能阻断组件启动。
fn prepare_child_log(path: &std::path::Path) -> Option<(std::fs::File, std::fs::File)> {
    use std::fs::OpenOptions;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > CHILD_LOG_MAX_BYTES {
            let rotated = path.with_extension("log.1");
            let _ = std::fs::remove_file(&rotated);
            let _ = std::fs::rename(path, &rotated);
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    let clone = file.try_clone().ok()?;
    Some((file, clone))
}

/// 真实进程 spawner：用 std::process::Command 起 exe。
/// 句柄用 Mutex<Child> 包装——Child::try_wait 需要 &mut，而 trait 的 is_alive 取 &self。
pub struct SystemSpawner;

impl ProcessSpawner for SystemSpawner {
    type Handle = std::sync::Mutex<std::process::Child>;

    fn spawn(&mut self, spec: &ProcessSpec) -> Result<Self::Handle, String> {
        let mut cmd = std::process::Command::new(&spec.program);
        cmd.args(&spec.args);
        // 计划层注入的环境变量（如 bridge 的 LONGREL_IMAGE_QUALITY 画质档位）。
        // 不在这里回读磁盘配置：spawn 只消费 ProcessSpec，行为可测试、无隐藏全局状态。
        for (key, value) in &spec.env {
            cmd.env(key, value);
        }
        // 2026-12-20：子进程 stdout/stderr 落盘。GUI 子系统下控制台组件
        // （bridge/deskflow）的输出本来完全不可见；重定向后排查直接看
        // <配置目录>/logs/<exe>.log（超 2MB 在下次启动时轮转为 .log.1）。
        if let Some((out, err)) = prepare_child_log(&child_log_path(spec.component.exe_name())) {
            cmd.stdout(std::process::Stdio::from(out));
            cmd.stderr(std::process::Stdio::from(err));
        }
        // 控制台子系统组件（kvm-bridge / deskflow-core）默认会弹黑色 cmd 窗口。
        // 用户不该看到一堆命令行窗口——统一用 CREATE_NO_WINDOW 隐藏。
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("无法启动 {}：{}", spec.program.display(), e))?;
        Ok(std::sync::Mutex::new(child))
    }

    fn terminate(&mut self, handle: &mut Self::Handle) -> Result<(), String> {
        // 已持有 &mut：直接 get_mut，无需再加锁。
        let child = handle
            .get_mut()
            .map_err(|_| "进程句柄锁已中毒".to_string())?;
        child.kill().map_err(|e| format!("终止进程失败：{}", e))?;
        // P1-17：kill 后必须 wait 回收进程对象。Windows 上 TerminateProcess
        // 不 wait 会让内核进程对象泄漏（句柄引用计数不归零），长期运行
        // launcher 会累积僵尸进程表项。wait 是幂等的（已退出立即返回）。
        let _ = child.wait();
        Ok(())
    }

    fn is_alive(&self, handle: &Self::Handle) -> bool {
        // try_wait 返回 Ok(None) 表示仍在运行；锁失败保守判定为已死。
        match handle.lock() {
            Ok(mut child) => matches!(child.try_wait(), Ok(None)),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_spawner_type_is_compileable() {
        let _ = SystemSpawner;
    }

    #[test]
    fn child_log_rotates_when_over_limit() {
        let dir =
            std::env::temp_dir().join(format!("longrel-supervisor-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kvm-bridge.log");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(CHILD_LOG_MAX_BYTES + 1).unwrap();
        drop(file);
        let handles = prepare_child_log(&path).expect("日志文件应可打开");
        assert!(path.is_file());
        let rotated = path.with_extension("log.1");
        assert!(rotated.is_file(), "超限日志应轮转为 .log.1");
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            0,
            "新日志从空文件开始"
        );
        assert_eq!(
            std::fs::metadata(&rotated).unwrap().len(),
            CHILD_LOG_MAX_BYTES + 1
        );
        drop(handles);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
