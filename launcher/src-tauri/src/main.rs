#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_panel_commands;
mod component_commands;
mod mapped_window;

use kvm_appstream::{FrameView, RenderConfig, WindowId};
use kvm_launcher::app_panel::{local_device_id, AppPanel, PanelView, PANEL_WINDOW_LABEL};
use kvm_launcher::app_transport::{
    attach_message, bridge_addr, detach_message, focus_message, input_message, render_addr,
    request_windows_with_token, rustdesk_direct_addr, send_and_confirm_with_token,
    send_input_fast_with_token, tcp_reachable,
};
use kvm_launcher::component_updater::{
    backup_binary_path, backup_config, build_update_plan, current_versions,
    detect_unmanaged_rustdesk, list_backups, migrate_config, missing_notices, missing_source_info,
    parse_manifest, replace_binary, restore_binary, restore_config, ComponentManifest,
    RustdeskConflict, UpdatePlan, COMPONENT_BRIDGE, COMPONENT_DESKFLOW, COMPONENT_LAUNCHER,
    COMPONENT_RUSTDESK,
};
use kvm_launcher::config::{
    get_password, load_config, save_config, seats_file_path, set_password, write_seats_file,
    AppConfig,
};
use kvm_launcher::deskflow_config::{
    deskflow_config_path, deskflow_server_config_path, render_hotkey_config, render_settings_ini,
    write_config,
};
use kvm_launcher::diagnostics::{build_report, export_report, DiagnosticReport, FileLogger, Level};
use kvm_launcher::manifest_fetch::{
    manifest_url, save_manifest_atomic, should_replace, validate_manifest_signed,
};
use kvm_launcher::orchestrator::{
    build_launch_plan_with_runtime_paths, collect_rustdesk_locations,
    resolve_rustdesk_path_with_config, Component, LaunchPlan,
};
use kvm_launcher::runtime_health::{
    check_ports, feature_status, missing_components, preflight, RuntimeHealthView, TcpPortProbe,
};
use kvm_launcher::rustdesk_config;
use kvm_launcher::supervisor::{RuntimeStatus, Supervisor, SystemSpawner};
use kvm_launcher::updater::verify_signature;
use kvm_launcher::watchdog::{UpdateGuard, Watchdog, WatchdogStatus};
use kvm_launcher::{app_meta as core_app_meta, config_dir, config_path, notices_dir, AppMeta};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri_plugin_updater::UpdaterExt;

/// 被后台看门狗线程与 Tauri 命令共享的运行时。
/// 单一 Mutex 包 supervisor/watchdog/plan/logger，避免多锁嵌套死锁。
struct Runtime {
    supervisor: Supervisor<SystemSpawner>,
    watchdog: Watchdog,
    plan: Option<LaunchPlan>,
    logger: FileLogger,
    /// G8：协同更新期间为 true，watchdog 跳过 tick，避免把刚停掉的进程又拉起来。
    updating: bool,
    /// 启动前预检发现的端口冲突警告（空串 = 干净）。只在启动时算一次。
    preflight_warning: String,
    /// 最近一次启动后健康自检的摘要（watchdog 线程更新，供 UI 读取）。
    health_summary: String,
}

/// Tauri 托管状态。Arc 克隆给后台定时器线程，命令侧仍用 `tauri::State<LauncherState>`。
#[derive(Clone)]
struct LauncherState {
    runtime: Arc<Mutex<Runtime>>,
    config: Arc<Mutex<AppConfig>>,
    /// F16 面板状态：独立锁，不与看门狗/更新共享，避免阻塞 2s tick。
    panel: Arc<Mutex<AppPanel>>,
    /// F7 渲染端：None = 未开始显示。独立锁，收帧线程不碰运行时锁。
    frame: Arc<Mutex<Option<Arc<FrameView>>>>,
}

impl Default for LauncherState {
    fn default() -> Self {
        let config = load_config(&config_path());
        Self {
            runtime: Arc::new(Mutex::new(Runtime {
                supervisor: Supervisor::new(SystemSpawner),
                watchdog: Watchdog::new(Default::default()),
                plan: None,
                logger: FileLogger::new(config_dir().join("logs")),
                updating: false,
                preflight_warning: String::new(),
                health_summary: String::new(),
            })),
            config: Arc::new(Mutex::new(config.clone())),
            panel: Arc::new(Mutex::new(AppPanel::new(local_device_id(&config)))),
            frame: Arc::new(Mutex::new(None)),
        }
    }
}

/// 待发送的高频输入事件（完整状态快照，由 bridge 端做状态 diff）。
struct InputJob {
    addr: String,
    msg: kvm_appstream::AppMessage,
    state: LauncherState,
    /// P1-1：跨机控制口配对码（回环/空串自动跳过握手）。
    token: String,
}

/// 高频输入的最新状态槽：单槽位，新事件覆盖尚未发出的旧事件。
static INPUT_MAILBOX: std::sync::OnceLock<
    std::sync::Arc<(Mutex<Option<InputJob>>, std::sync::Condvar)>,
> = std::sync::OnceLock::new();

/// 启动（或取回）高频输入发送线程：单线程串行发送，保证事件顺序不被并发打乱；
/// connect(2s)/write(3s) 的最坏耗时全部留在工作线程，Tauri 主线程只做非阻塞覆盖写。
///
/// 为什么要覆盖而不是排队：输入消息是绝对状态快照（bridge 端 `plan_input` 按状态
/// diff 注入），bridge 不可达时若把几十上百个旧快照排队，重连后要花很久补发陈旧
/// 坐标/按键。只保留最新一帧即可得到正确的最终状态，也不会无限积压。
fn input_mailbox() -> std::sync::Arc<(Mutex<Option<InputJob>>, std::sync::Condvar)> {
    INPUT_MAILBOX
        .get_or_init(|| {
            let slot =
                std::sync::Arc::new((Mutex::new(None::<InputJob>), std::sync::Condvar::new()));
            let worker = std::sync::Arc::clone(&slot);
            let _ = std::thread::Builder::new()
                .name("longrel-input-send".into())
                .spawn(move || loop {
                    let job = {
                        let mut guard = worker.0.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(job) = guard.take() {
                                break job;
                            }
                            guard = worker.1.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    if let Err(e) = send_input_fast_with_token(&job.addr, &job.msg, &job.token) {
                        if let Ok(rt) = job.state.runtime.lock() {
                            let _ =
                                rt.logger
                                    .log(Level::Warn, "app", &format!("输入发送失败：{}", e));
                        }
                    }
                });
            slot
        })
        .clone()
}

/// 看门狗后台线程：每 2 秒一次 tick；崩溃自动重启带指数退避与次数上限。
/// 只在 plan 存在（用户点过启动）时工作，主动停止后不会复活进程。
fn spawn_watchdog_thread(state: LauncherState) {
    std::thread::Builder::new()
        .name("longrel-watchdog".into())
        .spawn(move || {
            if let Ok(rt) = state.runtime.lock() {
                let _ = rt
                    .logger
                    .log(Level::Info, "watchdog", "自动恢复就绪：每 2 秒检查一次进程");
            }
            loop {
                std::thread::sleep(Duration::from_secs(2));
                // 锁内只做轻量 tick；端口探测（4×250ms）放锁外，
                // 避免每秒最多持锁 1 秒阻塞 watchdog/UI（复测 P1-15）。
                let plan_opt = {
                    let mut rt = match state.runtime.lock() {
                        Ok(guard) => guard,
                        Err(_) => continue, // 锁中毒：下一轮再试，不让线程 panic
                    };
                    if rt.updating {
                        continue; // G8：协同更新期间停进程替换文件，watchdog 不得插手重启
                    }
                    let Runtime {
                        supervisor,
                        watchdog,
                        logger,
                        plan,
                        ..
                    } = &mut *rt;
                    let Some(plan_ref) = plan.as_ref() else {
                        continue;
                    };
                    let outcome = watchdog.tick(supervisor, plan_ref);
                    if outcome != kvm_launcher::watchdog::TickOutcome::Noop {
                        let _ = logger.log(Level::Info, "watchdog", &format!("{:?}", outcome));
                    }
                    Some(plan_ref.clone())
                };
                let Some(plan) = plan_opt else { continue };
                // 启动后自检：真验证端口在监听，结果供 UI 读取。
                let probe = TcpPortProbe::default();
                let report = check_ports(&plan, &probe);
                if let Ok(mut rt) = state.runtime.lock() {
                    rt.health_summary = report.summary_text();
                }
            }
        })
        .expect("看门狗线程启动失败");
}

/// Tauri 命令：前端读取产品名与版本。
#[tauri::command]
fn app_meta() -> AppMeta {
    core_app_meta()
}

/// G2：读取配置（不存在或损坏时返回默认值）。
#[tauri::command]
fn config_load() -> AppConfig {
    load_config(&config_path())
}

/// 读取内存中的当前配置快照（`config_save` 落盘后同步更新，进程内始终最新）。
/// 高频路径（每个输入事件、面板刷新）不再每次读磁盘 + 解析 JSON。
fn config_snapshot(state: &LauncherState) -> AppConfig {
    state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// G2：保存配置（原子写），并同步刷新内存快照，让下一次 kvm_plan 立即生效。
///
/// 角色/对端地址/整屏开关变更时，旧进程仍按旧配置在跑（旧角色 --server 或 --connect），
/// 必须按新配置重启一次才能真正"调换生效"。重启放后台线程，不阻塞保存返回；
/// 只改颜色/热键等不影响进程参数的字段时不重启。
#[tauri::command]
fn config_save(config: AppConfig, state: tauri::State<'_, LauncherState>) -> Result<(), String> {
    let old = load_config(&config_path());
    let runtime_changed = old.role != config.role
        || old.peer_address != config.peer_address
        || old.mapping_only != config.mapping_only
        || old.lan_control != config.lan_control
        || old.auth_token != config.auth_token;

    save_config(&config_path(), &config).map_err(|e| e.to_string())?;
    if let Ok(mut cached) = state.config.lock() {
        *cached = config;
    }

    if runtime_changed {
        let boot_state = (*state).clone();
        std::thread::Builder::new()
            .name("longrel-reconfigure".into())
            .spawn(move || {
                if let Err(e) = start_kvm_core(&boot_state, false, true) {
                    let logger = FileLogger::new(config_dir().join("logs"));
                    let _ = logger.log(
                        Level::Error,
                        "kvm",
                        &format!("配置变更后重启 KVM 失败：{}", e),
                    );
                }
            })
            .ok();
    }
    Ok(())
}

/// G2：设置密码（DPAPI 加密后写入配置，不明文）。
#[tauri::command]
fn config_set_password(mut config: AppConfig, plain: &str) -> Result<AppConfig, String> {
    set_password(&mut config, plain)?;
    Ok(config)
}

/// G2：读取解密后的密码。
#[tauri::command]
fn config_get_password(config: AppConfig) -> Result<Option<String>, String> {
    get_password(&config)
}

/// G3：dry-run 预览启动计划——不改进程、不写文件。
#[tauri::command]
fn kvm_plan(state: tauri::State<'_, LauncherState>) -> LaunchPlan {
    let config = config_snapshot(&state);
    kvm_plan_from(&config)
}

/// 启动 KVM 的核心逻辑：重置看门狗、记住计划、按依赖顺序拉起进程。
///
/// - `force_full`：用户点「打开远程桌面」，无视 mapping_only 强制拉起整屏组件；
/// - `standby`：程序启动 / 手动重试 / 配置变更后的默认待命。控制端在待命模式
///   只拉 bridge（应用映射就绪），**不启动 RustDesk、不弹连接窗口、不自动连对端**——
///   控制端点「打开远程桌面」即按设置页地址自动 --connect 对端，换目标改地址重启即可。
///   被控端待命则照常拉全部（含 --server 监听 21118，等着被连）。
///
/// 幂等由 supervisor.start 的 cleanup_all 保证，重复调用不会叠加进程。
fn start_kvm_core(
    state: &LauncherState,
    force_full: bool,
    standby: bool,
) -> Result<RuntimeStatus, String> {
    let config = load_config(&config_path());
    // 启动阶段日志直接写文件，不借 runtime 锁：即便看门狗线程异常导致锁中毒，
    // 也能从日志里看到启动链路走到了哪一步。
    let boot_logger = FileLogger::new(config_dir().join("logs"));
    let _ = boot_logger.log(
        Level::Info,
        "boot",
        &format!(
            "start_kvm_core 进入：role={} mapping_only={} force_full={}",
            config.role, config.mapping_only, force_full
        ),
    );
    let warnings = match prepare_runtime_files(&config) {
        Ok(w) => w,
        Err(e) => return Err(mark_start_failed(state, e)),
    };
    //「打开远程桌面」入口：仅画面通道配置下也要把整屏组件拉起来。
    // 只在内存里改计划，不写盘、不改用户保存的 mapping_only 设置。
    let effective = if force_full && config.mapping_only {
        let mut full = config.clone();
        full.mapping_only = false;
        full
    } else {
        config
    };
    let mut plan = kvm_plan_from(&effective);
    plan.warnings.extend(warnings);
    // 防火墙自动放行：用户不该手动开端口。失败只告警不阻塞。
    plan.warnings.extend(ensure_firewall_rules());

    // 控制端待命：只拉 bridge，整屏组件等用户点「打开远程桌面」再起。
    // bridge 是应用映射与画面的唯一依赖，先就绪不影响用户随后启动整屏远程。
    // 注意不能改磁盘上的 mapping_only（用户设置原样保留），只裁剪本次内存计划。
    if standby && effective.role == "controller" && !force_full {
        let before = plan.processes.len();
        plan.processes.retain(|p| p.component == Component::Bridge);
        if plan.processes.len() < before {
            plan.warnings.push(
                "控制端已就绪：应用映射可用；点「打开远程桌面」即自动连接对端（设置页填的地址）。"
                    .to_string(),
            );
        }
    }

    let mut rt = match state.runtime.lock() {
        Ok(rt) => rt,
        Err(e) => return Err(e.to_string()),
    };
    // 启动前预检：supervisor 已管理的组件端口会在 start 里先清理再拉起，
    // 不算"外来占用"；只有管不到的进程占端口才告警。
    let probe = TcpPortProbe::default();
    let own_running = rt.supervisor.running_components();
    let preflight_report = preflight(&plan, &probe, &own_running);
    let preflight_warning = preflight_report.warning_text();

    rt.preflight_warning = preflight_warning.clone();
    rt.watchdog.reset();
    if !preflight_warning.is_empty() {
        let _ = rt.logger.log(Level::Warn, "preflight", &preflight_warning);
    }
    if let Err(e) = rt.supervisor.start(&plan) {
        // supervisor.start 内部对缺组件等失败已置 Failed，这里再兜一次前置阶段失败。
        rt.supervisor.mark_failed(&e);
        return Err(e);
    }
    rt.plan = Some(plan);
    let status = rt.supervisor.status();
    let note = if status.skipped.is_empty() {
        "启动 KVM：三进程已按依赖顺序拉起".to_string()
    } else {
        format!("启动 KVM：已跳过缺失组件 —— {}", status.skipped.join("；"))
    };
    let _ = rt.logger.log(Level::Info, "kvm", &note);
    Ok(status)
}

/// 构造不弹控制台窗口的子进程命令。
///
/// 发布版 Launcher 是 GUI 子系统（`windows_subsystem = "windows"`）；直接
/// `Command::new("netsh")` 启动控制台程序时 Windows 会新建一个黑色控制台窗口。
/// 项目已在 `18eb6b4` 统一用 `CREATE_NO_WINDOW` 拉起子进程，这里保持一致。
fn hidden_command(program: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 自动放行 KVM 需要的入站端口（幂等，先查后加）。
///
/// 防火墙规则清单（端口，规则名）。
const FIREWALL_RULES: [(u16, &str); 3] = [
    (21118u16, "Longrel RustDesk 21118"),
    (38117u16, "Longrel Bridge 38117"),
    (38118u16, "Longrel Frame 38118"),
];
/// 「规则已确认」缓存标记的版本：规则清单/名称变化时递增，旧标记自动失效。
const FIREWALL_CACHE_VERSION: &str = "v1";
/// 缓存有效期一周：手动删了规则最多一周内会被重新补上；避免每次启动跑 3 次 netsh。
const FIREWALL_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

fn firewall_cache_path() -> std::path::PathBuf {
    config_dir().join("firewall-rules.cache")
}

/// 缓存标记内容 = 版本 + 规则名，防止规则改名/增减后误命中旧标记。
fn firewall_cache_signature() -> String {
    let mut sig = String::from(FIREWALL_CACHE_VERSION);
    for (_, name) in FIREWALL_RULES {
        sig.push('\n');
        sig.push_str(name);
    }
    sig
}

/// 缓存是否仍然有效：内容签名一致且文件年龄不超过 `ttl`。
fn firewall_cache_is_fresh(
    path: &std::path::Path,
    signature: &str,
    ttl: Duration,
    now: std::time::SystemTime,
) -> bool {
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    if content != signature {
        return false;
    }
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else {
        return false;
    };
    match now.duration_since(modified) {
        Ok(age) => age <= ttl,
        // 文件时间比现在还晚（时钟回拨）：按刚写入处理，避免每次启动都重查。
        Err(_) => true,
    }
}

/// 用户不该为了"能连上"去手动开 Windows 防火墙——被控端启动时自动放行：
/// - 21118 RustDesk 直连口
/// - 38117 桥控制通道
/// - 38118 帧通道
///
/// 无管理员权限时 netsh 会失败：不阻塞启动，只返回告警让用户知道
/// 跨机连接可能被防火墙拦截。
///
/// 2026-12-20：规则确认过后写缓存标记，一周内启动直接跳过 netsh 查询；
/// 全部规则确认/添加成功才写标记，失败下次仍会重试。
fn ensure_firewall_rules() -> Vec<String> {
    let cache_path = firewall_cache_path();
    let signature = firewall_cache_signature();
    if firewall_cache_is_fresh(
        &cache_path,
        &signature,
        FIREWALL_CACHE_TTL,
        std::time::SystemTime::now(),
    ) {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    let mut all_ok = true;
    for (port, name) in FIREWALL_RULES {
        let exists = hidden_command("netsh")
            .args([
                "advfirewall",
                "firewall",
                "show",
                "rule",
                &format!("name={}", name),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if exists {
            continue;
        }
        let added = hidden_command("netsh")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={}", name),
                "dir=in",
                "action=allow",
                "protocol=TCP",
                &format!("localport={}", port),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if added {
            warnings.push(format!("已自动放行防火墙端口 {}（{}）", port, name));
        } else {
            all_ok = false;
            warnings.push(format!(
                "防火墙端口 {} 放行失败（可能需管理员权限）：跨机连接若被拦截，请手动放行该端口",
                port
            ));
        }
    }
    if all_ok {
        // 标记写失败不影响启动，只是下次还会再查一遍 netsh。
        if let Some(parent) = cache_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&cache_path, &signature);
    }
    warnings
}

/// 启动前置阶段失败时，把 supervisor 状态置 Failed（前端据此显示重试），
/// 再把原错误原样返回给命令调用方。
fn mark_start_failed(state: &LauncherState, reason: String) -> String {
    if let Ok(mut rt) = state.runtime.lock() {
        rt.supervisor.mark_failed(&reason);
    }
    reason
}

/// G3：一键启动（失败后的手动重试入口）。
/// async：启动内部要跑防火墙规则（netsh 子进程）与进程拉起，不能阻塞 UI 主线程。
#[tauri::command(async)]
fn kvm_start(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    start_kvm_core(&state, false, true)
}

/// 「打开远程桌面」入口：无论配置是否为仅画面通道，都拉起整屏组件。
/// 不改磁盘配置——用户 saved 的 mapping_only 保持原样，下次自动启动仍按配置走。
#[tauri::command(async)]
fn kvm_start_full(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    start_kvm_core(&state, true, false)
}

/// 「打开远程桌面」前置检查结果。
///
/// 预检只提示、不拦截：RustDesk 自己支持用 ID / 中继连接，直连口 21118 不通
/// 不代表不能远程。旧版探测失败就整个按钮 return，RustDesk 连启动都不启动，
/// 用户连手动输入的入口都找不到——那才是真正的"连不上"。
#[derive(Serialize)]
struct PreflightView {
    reachable: bool,
    /// 建议的直连地址（IP:21118）。
    address: String,
    /// 可直接展示给用户的完整提示。
    message: String,
}

/// 「打开远程桌面」前置检查：探测对端 RustDesk 直连口 21118 是否可达。
/// 只有"地址没填"才算配置错误（Err）；对端不在线是正常状态，返回
/// reachable=false 让前端继续启动 RustDesk，由用户在界面里选直连或 ID。
#[tauri::command(async)]
fn remote_preflight() -> Result<PreflightView, String> {
    let config = load_config(&config_path());
    let addr = rustdesk_direct_addr(&config.peer_address)?;
    let host = config.peer_address.trim();
    match tcp_reachable(&addr, Duration::from_millis(1500)) {
        Ok(()) => Ok(PreflightView {
            reachable: true,
            address: addr.clone(),
            message: format!(
                "对端 {} 可达；在 RustDesk 连接界面输入 {} 即可直连。",
                host, addr
            ),
        }),
        Err(e) => Ok(PreflightView {
            reachable: false,
            address: addr,
            message: format!(
                "对端 {} 的直连口 21118 暂时不通（{}）。可能是对端关机/休眠，或没开启「直接 IP 访问」。仍会启动 RustDesk，你可以在连接界面改用对端 ID 连接，或开机后再输 IP:21118。",
                host, e
            ),
        }),
    }
}

/// 查询启动器自动拉起 KVM 的当前状态（只读，绝不在这里启动）。
/// 真正的自动启动在 setup 的后台线程里做，这个命令只给前端回显结果：
/// Idle=还在启动中，Running=已就绪，Failed(原因)=失败，前端据此显示「重试」。
#[tauri::command]
fn kvm_autostart(state: tauri::State<'_, LauncherState>) -> RuntimeStatus {
    match state.runtime.lock() {
        Ok(rt) => rt.supervisor.status(),
        Err(_) => RuntimeStatus {
            state: kvm_launcher::supervisor::RunState::Failed("状态锁不可用".into()),
            running: vec![],
            skipped: vec![],
        },
    }
}

/// G3：一键停止，反序退出；清空计划，看门狗不会再拉起进程。
/// async：停止会逐个 kill + wait 子进程，不能阻塞 UI 主线程。
#[tauri::command(async)]
fn kvm_stop(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
    rt.supervisor.stop()?;
    rt.watchdog.reset();
    rt.plan = None;
    let _ = rt
        .logger
        .log(Level::Info, "kvm", "停止 KVM：进程已反序退出");
    Ok(rt.supervisor.status())
}

/// G3：查询运行状态。只读——健康检查交给看门狗，避免把 Running 提前改成 Failed。
#[tauri::command]
fn kvm_state(state: tauri::State<'_, LauncherState>) -> RuntimeStatus {
    match state.runtime.lock() {
        Ok(rt) => rt.supervisor.status(),
        Err(_) => RuntimeStatus {
            state: kvm_launcher::supervisor::RunState::Failed("状态锁不可用".into()),
            running: vec![],
            skipped: vec![],
        },
    }
}

/// 运行时健康快照：功能可用性分级 + 端口自检 + 预检警告。
///
/// 用户视角：哪个功能能用、哪个不能、为什么——不再让"点了没反应"发生。
/// 探测在命令内实时做（短超时），只持锁读 plan/状态，探测不阻塞其他命令。
#[tauri::command]
fn kvm_health(state: tauri::State<'_, LauncherState>) -> RuntimeHealthView {
    let (plan, running, skipped, missing, preflight_warning) = match state.runtime.lock() {
        Ok(rt) => {
            let plan = rt.plan.clone();
            let status = rt.supervisor.status();
            let running = status.running;
            let skipped = status.skipped;
            let missing = plan
                .as_ref()
                .map(|p| missing_components(p, &running))
                .unwrap_or_default();
            (
                plan,
                running,
                skipped,
                missing,
                rt.preflight_warning.clone(),
            )
        }
        Err(_) => (None, vec![], vec![], vec![], "状态锁不可用".into()),
    };

    let plan = match plan {
        Some(p) => p,
        None => {
            return RuntimeHealthView {
                features: vec![],
                ports: vec![],
                preflight_warning,
                missing: vec![],
                summary: "KVM 尚未启动。".into(),
            }
        }
    };

    let probe = TcpPortProbe::default();
    let report = check_ports(&plan, &probe);
    let features = feature_status(&plan, &running, Some(&report), &skipped);
    let ready = features
        .iter()
        .filter(|f| f.level == kvm_launcher::runtime_health::FeatureLevel::Ready)
        .count();
    let degraded: Vec<&str> = features
        .iter()
        .filter(|f| f.level != kvm_launcher::runtime_health::FeatureLevel::Ready)
        .map(|f| f.name.as_str())
        .collect();
    let summary = if degraded.is_empty() {
        format!("{} 项功能全部可用。", ready)
    } else {
        format!("{} 项功能可用；不可用：{}。", ready, degraded.join("、"))
    };

    RuntimeHealthView {
        features,
        ports: report.ports,
        preflight_warning,
        missing,
        summary,
    }
}

/// N-8：查询本机 bridge 状态，供 UI 显示"正在被控制"提示 / 更新托盘提示。
#[tauri::command]
fn kvm_control_status(app: tauri::AppHandle) -> kvm_launcher::app_transport::BridgeStatus {
    let status = kvm_launcher::app_transport::query_bridge_status();
    if let Some(tray) = app.tray_by_id("main-tray") {
        let tip =
            if status.reachable && (status.app_mounted.is_some() || status.connected_seats > 0) {
                format!("Longrel：{}", status.detail)
            } else {
                "Longrel 正在后台运行".to_string()
            };
        let _ = tray.set_tooltip(Some(&tip));
    }
    status
}

/// G6：看门狗状态（连续重启次数、退避、是否已放弃）。
#[tauri::command]
fn kvm_watchdog_status(state: tauri::State<'_, LauncherState>) -> WatchdogStatus {
    match state.runtime.lock() {
        Ok(rt) => rt.watchdog.status(),
        Err(_) => WatchdogStatus {
            attempts: 0,
            max_attempts: 0,
            disabled: true,
            since_last_restart_secs: None,
            next_backoff_secs: 0,
        },
    }
}

/// 生成脱敏诊断报告的内部实现（命令与导出共用，避免 State 所有权转移）。
fn build_diagnostic_report(state: &LauncherState) -> Result<DiagnosticReport, String> {
    let config = load_config(&config_path());
    let rt = state.runtime.lock().map_err(|e| e.to_string())?;
    let watchdog = serde_json::to_value(rt.watchdog.status()).map_err(|e| e.to_string())?;
    Ok(build_report(
        &config,
        rt.supervisor.status(),
        watchdog,
        rt.logger.tail(50),
    ))
}

/// G6：生成脱敏诊断报告（不写文件，前端可先看）。
#[tauri::command]
fn kvm_diagnostic_report(
    state: tauri::State<'_, LauncherState>,
) -> Result<DiagnosticReport, String> {
    build_diagnostic_report(&state)
}

/// G6：导出诊断包到 `%APPDATA%\Longrel\diagnostics`，返回文件绝对路径。
#[tauri::command]
fn kvm_diagnostic_export(state: tauri::State<'_, LauncherState>) -> Result<String, String> {
    let report = build_diagnostic_report(&state)?;
    let dir = config_dir().join("diagnostics");
    let path = export_report(&report, &dir).map_err(|e| e.to_string())?;
    if let Ok(rt) = state.runtime.lock() {
        let _ = rt.logger.log(
            Level::Info,
            "diagnostics",
            &format!("诊断包已导出：{}", path.display()),
        );
    }
    Ok(path.to_string_lossy().to_string())
}

fn kvm_plan_from(config: &AppConfig) -> LaunchPlan {
    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    // G9：MSI 把 RustDesk 静默装到系统位置，安装根目录没有 rustdesk.exe。
    // 先看环境变量与注册表卸载项指向的目录，再决定计划里的真实路径。
    let locations = collect_rustdesk_locations();
    let rustdesk_path = resolve_rustdesk_path_with_config(config, &install_dir, &locations);
    // G7：dry-run 也展示两份运行时文件将在哪里生成；只有被控端会带 --settings。
    build_launch_plan_with_runtime_paths(
        config,
        install_dir,
        rustdesk_path,
        Some(deskflow_config_path()),
        Some(seats_file_path()),
    )
}

/// G7：启动前生成运行时文件。座位表损坏则拒绝启动；热键配置有跳过项则记入告警。
/// 返回追加到计划的告警（供热键解析跳过的键提示用户）。
fn prepare_runtime_files(config: &AppConfig) -> Result<Vec<String>, String> {
    write_seats_file(&seats_file_path(), config).map_err(|e| format!("座位表写入失败：{}", e))?;

    if config.role != "controlled" {
        return Ok(Vec::new());
    }
    let rendered = render_hotkey_config(&config.hotkeys)
        .map_err(|e| format!("deskflow 热键配置生成失败：{}", e))?;
    // deskflow 1.27 的 server 配置与 --settings 文件是两份不同格式的文件，
    // 写在同一份里会被它的自定义解析器当成非法文本并 FATAL。
    let server_conf = deskflow_server_config_path();
    write_config(&server_conf, &rendered.text)
        .map_err(|e| format!("deskflow server 配置写入失败：{}", e))?;
    let settings_ini = render_settings_ini(&server_conf);
    write_config(&deskflow_config_path(), &settings_ini)
        .map_err(|e| format!("deskflow settings 配置写入失败：{}", e))?;

    // 2026-12-08 实测：RustDesk 直连开关读的是启动时的配置快照，必须在进程
    // 启动前写好。写失败不让整条启动链失败（整屏远程降级），但要如实告警。
    let mut warnings = rendered.warnings;
    match rustdesk_config::ensure_direct_access_default() {
        Ok((path, changed)) => {
            if changed {
                warnings.push(format!(
                    "已自动开启 RustDesk 直连（21118）：{}",
                    path.display()
                ));
            }
        }
        Err(e) => {
            warnings.push(format!(
                "RustDesk 直连配置写入失败，整屏远程可能连不上：{}",
                e
            ));
        }
    }
    Ok(warnings)
}

/// G7：从 Tauri 配置读公钥并验证，拒绝占位符配置。
fn updater_pubkey(app: &tauri::AppHandle) -> Result<String, String> {
    let key = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "更新配置缺少 pubkey".to_string())?;
    kvm_launcher::updater::validate_pubkey(key)?;
    Ok(key.to_string())
}

/// G7：检查更新（不下载、不安装）。
#[derive(Debug, Serialize)]
struct UpdateInfo {
    version: String,
    current: String,
    notes: Option<String>,
    target: String,
}

#[tauri::command]
async fn kvm_update_check(app: tauri::AppHandle) -> Result<Option<UpdateInfo>, String> {
    updater_pubkey(&app)?;
    let update = app
        .updater_builder()
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    Ok(update.map(|u| UpdateInfo {
        version: u.version.clone(),
        current: u.current_version.clone(),
        notes: u.body.clone(),
        target: u.target.clone(),
    }))
}

/// G7：下载并安装更新。插件验签后再独立验一次，两次都通过才安装。
#[tauri::command]
async fn kvm_update_install(app: tauri::AppHandle) -> Result<(), String> {
    let pubkey = updater_pubkey(&app)?;
    let update = app
        .updater_builder()
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "当前已是最新版本".to_string())?;

    let version = update.version.clone();
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())?;
    verify_signature(&bytes, &update.signature, &pubkey)?;
    update.install(&bytes).map_err(|e| e.to_string())?;
    let _ = std::fs::write(
        config_dir().join("logs").join("update-installed.pending"),
        format!("{} -> {}\n", kvm_launcher::app_meta().version, version),
    );
    Ok(())
}

fn main() {
    use tauri::Manager;

    let state = LauncherState::default();
    spawn_watchdog_thread(state.clone());
    let _ = input_mailbox();

    // 程序打开就自动拉起 KVM，不依赖 Tauri 的 setup 回调或前端页面 load。
    // 2026-12-08 实测：setup 未执行时窗口照常显示，但 bridge/RustDesk 一个都没起，
    // 被控端 21118 永远不会监听——远程自然连不上。启动线程必须在 builder 之前。
    let boot_state = state.clone();
    std::thread::Builder::new()
        .name("longrel-autostart".into())
        .spawn(move || {
            let boot_logger = FileLogger::new(config_dir().join("logs"));
            let _ = boot_logger.log(Level::Info, "boot", "独立自动启动线程进入");
            if let Err(e) = start_kvm_core(&boot_state, false, true) {
                let _ = boot_logger.log(Level::Error, "kvm", &format!("自动启动 KVM 失败：{}", e));
            }
        })
        .expect("自动启动线程启动失败");

    // P1-16：退出清理子进程。用 build + run(callback) 拿 RunEvent，
    // Builder::run(context) 不接受回调，无法注册 ExitRequested。
    let exit_state = state.clone();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        // P1-16：single-instance。第二个实例被互斥量挡住，回调把主窗口
        // 带到前台后本进程退出，不重复拉起 KVM、不互相停进程。
        .plugin(tauri_plugin_single_instance::init::<tauri::Wry, _>(
            |_app, _args, _from| {
                // 第二个实例：主实例已在运行，本进程直接退出。
                // （把主窗口带到前台需要 Manager trait 的窗口 API，
                // 此处先保证"不重复拉起 KVM"这一核心语义。）
                std::process::exit(0);
            },
        ))
        .manage(state.clone())
        .setup(move |app| {
            // G8：启动后后台自动拉一次组件清单，失败不阻塞启动。
            // P0-1：清单验签公钥来自 updater 配置；配置缺失时拒绝自动拉取（fail-closed）。
            let pubkey = updater_pubkey(app.handle())?;
            component_commands::spawn_manifest_fetch(state.clone(), pubkey);

            // N-7：托盘图标——关窗收进托盘而非退出，被控端继续可被连接。
            use tauri::menu::{Menu, MenuItem};
            use tauri::tray::TrayIconBuilder;
            let show_item = MenuItem::with_id(app, "show", "打开主窗口", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出 Longrel", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &quit_item])?;
            let icon = app.default_window_icon().cloned();
            TrayIconBuilder::with_id("main-tray")
                .icon(icon.ok_or("缺窗口图标")?)
                .tooltip("Longrel 正在后台运行")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            // 最小化状态只 show 不会还原，必须先 unminimize。
                            let _ = w.unminimize();
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.unminimize();
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                })
                .build(app)?;

            // 关窗 = 收进托盘（进程继续被控），退出走托盘菜单「退出 Longrel」。
            if let Some(main) = app.get_webview_window("main") {
                let win = main.clone();
                main.on_window_event(move |e| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                        api.prevent_close();
                        let _ = win.hide();
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_meta,
            config_load,
            config_save,
            config_set_password,
            config_get_password,
            kvm_plan,
            kvm_start,
            kvm_start_full,
            remote_preflight,
            kvm_autostart,
            kvm_stop,
            kvm_state,
            kvm_health,
            kvm_control_status,
            kvm_watchdog_status,
            kvm_diagnostic_report,
            kvm_diagnostic_export,
            kvm_update_check,
            kvm_update_install,
            component_commands::kvm_component_plan,
            component_commands::kvm_component_fetch_manifest,
            component_commands::kvm_component_download,
            component_commands::kvm_component_apply,
            component_commands::kvm_component_rollback,
            component_commands::kvm_gpl_check,
            app_panel_commands::app_panel_open,
            app_panel_commands::app_panel_view,
            app_panel_commands::app_panel_select_peer,
            app_panel_commands::app_panel_refresh,
            app_panel_commands::app_panel_mount,
            app_panel_commands::app_panel_unmount,
            app_panel_commands::app_frame_open,
            app_panel_commands::app_frame_close,
            app_panel_commands::app_frame_status,
            app_panel_commands::app_frame_brief,
            app_panel_commands::app_frame_next,
            mapped_window::app_mapped_window_open,
            mapped_window::app_mapped_window_fit,
            mapped_window::app_mapped_window_restore,
            mapped_window::app_mapped_window_state,
            mapped_window::app_mapped_window_close,
            mapped_window::app_mapped_window_close_mapping,
            mapped_window::app_mapped_window_action,
            mapped_window::app_input_focus,
            mapped_window::app_input_send
        ])
        .build(tauri::generate_context!())
        .expect("Longrel 启动器构建失败");
    // P1-16：应用退出（用户关窗/系统关机）时停掉 bridge/RustDesk/Deskflow，
    // 避免子进程残留占用 21118/38117 端口，下次启动"端口已被占用"。
    app.run(move |_handle, event| {
        if let tauri::RunEvent::ExitRequested { .. } = event {
            if let Ok(mut rt) = exit_state.runtime.lock() {
                let _ = rt.supervisor.stop();
                rt.plan = None;
            }
        }
    });
}

#[cfg(test)]
mod firewall_cache_tests {
    use super::*;

    fn temp_cache(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("longrel-fw-test-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("firewall-rules.cache")
    }

    #[test]
    fn cache_is_fresh_only_with_matching_signature_and_ttl() {
        let path = temp_cache("fresh");
        let sig = firewall_cache_signature();
        let now = std::time::SystemTime::now();
        assert!(
            !firewall_cache_is_fresh(&path, &sig, FIREWALL_CACHE_TTL, now),
            "缺失文件必须视为无效"
        );
        std::fs::write(&path, &sig).unwrap();
        assert!(
            firewall_cache_is_fresh(&path, &sig, FIREWALL_CACHE_TTL, now),
            "刚写入且签名一致应命中"
        );
        assert!(
            !firewall_cache_is_fresh(&path, "v0\nother", FIREWALL_CACHE_TTL, now),
            "签名不一致必须失效"
        );
        let later = now + FIREWALL_CACHE_TTL + Duration::from_secs(1);
        assert!(
            !firewall_cache_is_fresh(&path, &sig, FIREWALL_CACHE_TTL, later),
            "超过 TTL 必须失效"
        );
        let _ = std::fs::remove_file(&path);
    }
}
