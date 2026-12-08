#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use kvm_appstream::{FrameView, RenderConfig, WindowId};
use kvm_launcher::app_panel::{local_device_id, AppPanel, PanelView, PANEL_WINDOW_LABEL};
use kvm_launcher::app_transport::{
    attach_message, bridge_addr, detach_message, focus_message, input_message, render_addr,
    request_windows, rustdesk_direct_addr, send_and_confirm, send_input_fast, tcp_reachable,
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
    build_launch_plan_with_runtime_paths, collect_rustdesk_locations, resolve_rustdesk_path,
    Component, LaunchPlan,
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
                let mut rt = match state.runtime.lock() {
                    Ok(guard) => guard,
                    Err(_) => continue, // 锁中毒：下一轮再试，不让线程 panic
                };
                let plan = match rt.plan.clone() {
                    Some(p) => p,
                    None => continue,
                };
                // G8：协同更新期间停进程替换文件，watchdog 不得插手重启。
                if rt.updating {
                    continue;
                }
                // 显式解构，避免方法调用时对 rt 整体的重复可变借用
                let Runtime {
                    supervisor,
                    watchdog,
                    logger,
                    health_summary,
                    ..
                } = &mut *rt;
                let outcome = watchdog.tick(supervisor, &plan);
                if outcome != kvm_launcher::watchdog::TickOutcome::Noop {
                    let _ = logger.log(Level::Info, "watchdog", &format!("{:?}", outcome));
                }
                // 启动后自检：真验证端口在监听，结果供 UI 读取。
                // 探测用短超时（TcpPortProbe 250ms×端口数），在 2s tick 内可接受。
                let probe = TcpPortProbe::default();
                let report = check_ports(&plan, &probe);
                *health_summary = report.summary_text();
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
        || old.lan_control != config.lan_control;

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
fn kvm_plan() -> LaunchPlan {
    let config = load_config(&config_path());
    kvm_plan_from(&config)
}

/// 启动 KVM 的核心逻辑：重置看门狗、记住计划、按依赖顺序拉起进程。
///
/// - `force_full`：用户点「打开远程桌面」，无视 mapping_only 强制拉起整屏组件；
/// - `standby`：程序启动 / 手动重试 / 配置变更后的默认待命。控制端在待命模式
///   只拉 bridge（应用映射就绪），**不启动 RustDesk、不弹连接窗口、不自动连对端**——
///   连哪台由用户点「打开远程桌面」后在 RustDesk 界面自己决定，换目标不必先关当前连接。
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

    // 控制端待命：只拉 bridge，整屏组件等用户点「打开远程桌面」再起。
    // bridge 是应用映射与画面的唯一依赖，先就绪不影响用户随后启动整屏远程。
    // 注意不能改磁盘上的 mapping_only（用户设置原样保留），只裁剪本次内存计划。
    if standby && effective.role == "controller" && !force_full {
        let before = plan.processes.len();
        plan.processes.retain(|p| p.component == Component::Bridge);
        if plan.processes.len() < before {
            plan.warnings.push(
                "控制端已就绪：应用映射可用；点「打开远程桌面」才启动整屏组件，连哪台电脑由你在 RustDesk 界面决定。"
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

/// 启动前置阶段失败时，把 supervisor 状态置 Failed（前端据此显示重试），
/// 再把原错误原样返回给命令调用方。
fn mark_start_failed(state: &LauncherState, reason: String) -> String {
    if let Ok(mut rt) = state.runtime.lock() {
        rt.supervisor.mark_failed(&reason);
    }
    reason
}

/// G3：一键启动（失败后的手动重试入口）。
#[tauri::command]
fn kvm_start(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    start_kvm_core(&state, false, true)
}

/// 「打开远程桌面」入口：无论配置是否为仅画面通道，都拉起整屏组件。
/// 不改磁盘配置——用户 saved 的 mapping_only 保持原样，下次自动启动仍按配置走。
#[tauri::command]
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
#[tauri::command]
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
    let rustdesk_path = resolve_rustdesk_path(&install_dir, &locations);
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

// ───────────────────────────── G8 多组件协同更新 ─────────────────────────────

/// G8：加载组件版本清单；文件缺失时返回 None（不伪造版本）。
fn load_component_manifest() -> Option<ComponentManifest> {
    let path = kvm_launcher::component_manifest_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| parse_manifest(&text).ok())
}

/// G8：安装目录（三个被管理 exe 的父目录）。
fn install_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// G8：组件名 → 真实 exe 路径。RustDesk 走 G9 系统路径解析。
fn component_exe_path(component: &str) -> Option<std::path::PathBuf> {
    let root = install_dir();
    match component {
        COMPONENT_LAUNCHER => Some(root.join("kvm-launcher.exe")),
        COMPONENT_BRIDGE => Some(root.join("kvm-bridge.exe")),
        COMPONENT_DESKFLOW => Some(root.join("deskflow-core.exe")),
        COMPONENT_RUSTDESK => Some(resolve_rustdesk_path(&root, &collect_rustdesk_locations())),
        _ => None,
    }
}

/// G8：更新计划回显（含冲突与合规自检，前端据此提示）。
#[derive(Debug, Serialize)]
struct ComponentPlanView {
    manifest: Option<ComponentManifest>,
    current_versions: std::collections::BTreeMap<String, String>,
    plan: UpdatePlan,
    conflicts: Vec<RustdeskConflict>,
    compliance_problems: Vec<String>,
    notices_dir: String,
}

/// G8：预览组件协同更新计划。只读，不改进程不写文件。
#[tauri::command]
fn kvm_component_plan(c15_verified: bool) -> ComponentPlanView {
    let config = load_config(&config_path());
    let current = current_versions(&config);
    let manifest = load_component_manifest();
    let plan = manifest
        .as_ref()
        .map(|m| build_update_plan(&current, m, c15_verified))
        .unwrap_or_else(|| UpdatePlan {
            actions: vec![],
            skipped: vec![],
            warnings: vec!["未找到组件版本清单 component-manifest.json，无法 checks 更新".into()],
            blockers: vec![],
            ready: false,
        });
    let candidates = collect_rustdesk_locations();
    let managed = component_exe_path(COMPONENT_RUSTDESK)
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .into_iter()
        .collect::<Vec<_>>();
    let conflicts = detect_unmanaged_rustdesk(&candidates, &managed);
    let mut compliance = Vec::new();
    match missing_notices(&notices_dir()) {
        Ok(missing) => {
            for name in missing {
                compliance.push(format!("缺少 GPL 声明文件：{}", name));
            }
        }
        Err(e) => compliance.push(format!("GPL 声明目录检查失败：{}", e)),
    }
    if let Some(m) = &manifest {
        compliance.extend(missing_source_info(m));
    }
    ComponentPlanView {
        manifest,
        current_versions: current,
        plan,
        conflicts,
        compliance_problems: compliance,
        notices_dir: notices_dir().to_string_lossy().into_owned(),
    }
}

/// G8：执行结果回显。
#[derive(Debug, Serialize)]
struct ComponentApplyResult {
    applied: Vec<String>,
    config_backup: Option<String>,
    restarted: bool,
}

/// G8 扩展：自动拉取清单的结果回显。
#[derive(Debug, Serialize)]
struct ManifestFetchResult {
    /// 是否实际写入了新清单。
    updated: bool,
    /// 线上/本地清单的 release 版本。
    remote_release: String,
    local_release: Option<String>,
    /// 跳过或失败原因（无变化时说明为何不覆盖）。
    reason: String,
}

/// G8 扩展：从 GitHub Releases 拉取 component-manifest.json，校验+防降级后原子落盘。
/// 返回 Err 时不修改本地清单（fail-closed）。
async fn fetch_manifest_core(force: bool, pubkey: &str) -> Result<ManifestFetchResult, String> {
    let client = reqwest::Client::builder()
        .user_agent("longrel-updater")
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败：{}", e))?;

    let url = manifest_url();
    let sig_url = format!("{}.sig", url);
    // 国内网络访问 GitHub 偶发 SSL 握手失败，重试 4 次（与组件下载/发布脚本一致）。
    // 清单与签名必须成对拉取：缺签名一律 fail-closed，绝不退化成无验签解析。
    let mut last_err = String::new();
    let mut text = None;
    let mut signature = None;
    for attempt in 0..4 {
        if attempt > 0 {
            let delay = [0u64, 2, 5, 10][attempt];
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(body) => {
                    // 签名文件与清单成对拉取；失败也重试，不带着半套数据继续。
                    match client.get(&sig_url).send().await {
                        Ok(sig_resp) if sig_resp.status().is_success() => {
                            match sig_resp.text().await {
                                Ok(sig_body) => {
                                    text = Some(body);
                                    signature = Some(sig_body);
                                    break;
                                }
                                Err(e) => last_err = format!("读取清单签名失败：{}", e),
                            }
                        }
                        Ok(sig_resp) => {
                            last_err = format!(
                                "拉取清单签名 {} 返回 HTTP {}，拒绝无验签更新",
                                sig_url,
                                sig_resp.status().as_u16()
                            );
                        }
                        Err(e) => last_err = format!("拉取清单签名失败：{}", e),
                    }
                }
                Err(e) => last_err = format!("读取清单响应体失败：{}", e),
            },
            Ok(resp) => {
                return Err(format!(
                    "拉取清单 {} 返回 HTTP {}，拒绝更新",
                    url,
                    resp.status().as_u16()
                ))
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let signature = signature
        .ok_or_else(|| format!("拉取清单签名 {} 失败（已重试 3 次）：{}", sig_url, last_err))?;
    let text = text.ok_or_else(|| format!("拉取清单 {} 失败（已重试 3 次）：{}", url, last_err))?;

    // P0-1：先验签再解析，签名覆盖清单原始字节，失败一律不落盘。
    let remote = validate_manifest_signed(&text, &signature, pubkey)?;
    let local = load_component_manifest();
    let must_replace = should_replace(local.as_ref(), &remote, force)?;
    let local_release = local.as_ref().map(|m| m.release.clone());

    if must_replace {
        save_manifest_atomic(&kvm_launcher::component_manifest_path(), &text)?;
    }

    Ok(ManifestFetchResult {
        updated: must_replace,
        remote_release: remote.release.clone(),
        local_release,
        reason: if must_replace {
            "已更新本地清单".to_string()
        } else {
            "本地清单已是最新，未覆盖（手动刷新可传 force=true）".to_string()
        },
    })
}

/// G8 扩展：前端「刷新清单」按钮触发。force=true 允许同版本强制刷新。
#[tauri::command(async)]
async fn kvm_component_fetch_manifest(
    app: tauri::AppHandle,
    force: Option<bool>,
) -> Result<ManifestFetchResult, String> {
    let pubkey = updater_pubkey(&app)?;
    fetch_manifest_core(force.unwrap_or(false), &pubkey).await
}

/// G8 扩展：启动时后台自动拉一次清单。失败只记日志，不阻塞启动。
/// 必须在 Tauri runtime 初始化后调用（.setup 内），用 tauri::async_runtime::spawn。
fn spawn_manifest_fetch(state: LauncherState, pubkey: String) {
    tauri::async_runtime::spawn(async move {
        let result = fetch_manifest_core(false, &pubkey).await;
        if let Ok(guard) = state.runtime.lock() {
            match result {
                Ok(r) => {
                    let _ = guard.logger.log(
                        Level::Info,
                        "manifest-fetch",
                        &format!(
                            "自动拉取清单：updated={}, remote={}, 本地={:?}",
                            r.updated, r.remote_release, r.local_release
                        ),
                    );
                }
                Err(e) => {
                    let _ = guard.logger.log(
                        Level::Warn,
                        "manifest-fetch",
                        &format!("自动拉取清单失败（不影响启动）：{}", e),
                    );
                }
            }
        }
    });
}

/// G8 下载：单个资产的下载结果。
#[derive(Debug, Serialize)]
struct DownloadedAsset {
    component: String,
    asset: String,
    sha256: String,
    bytes: usize,
}

/// G8 下载：整体结果。
#[derive(Debug, Serialize)]
struct ComponentDownloadResult {
    downloaded: Vec<DownloadedAsset>,
    skipped: Vec<String>,
    staging_dir: String,
}

/// G8 下载：从 manifest.release 推导 release 资产 base URL。
/// 与 publish_release.py 的 tag 命名保持一致（v<version>）。
fn release_asset_base_url(release: &str) -> Result<String, String> {
    if release.trim().is_empty() {
        return Err("组件清单缺少 release，无法推导下载地址".to_string());
    }
    Ok(format!(
        "https://github.com/wwssaabb/longrel/releases/download/v{}",
        release.trim_start_matches('v')
    ))
}

/// G8 下载：从 GitHub Releases 拉取组件资产到 staging，逐个 SHA-256 校验后落盘。
/// fail-closed：清单缺失、URL 不合法、哈希不符、网络失败都返回 Err，不污染 staging。
#[tauri::command(async)]
async fn kvm_component_download(
    base_url: Option<String>,
) -> Result<ComponentDownloadResult, String> {
    use kvm_launcher::component_download::{
        build_download_plan, save_downloaded_asset, sha256_bytes,
    };

    let manifest = load_component_manifest().ok_or_else(|| {
        "未找到组件版本清单 component-manifest.json，拒绝下载（fail-closed）".to_string()
    })?;
    let base =
        base_url.unwrap_or_else(|| release_asset_base_url(&manifest.release).unwrap_or_default());
    let staging = kvm_launcher::component_staging_dir();
    let tasks = build_download_plan(&manifest, &base, &staging)?;

    let skipped = manifest
        .components
        .keys()
        .filter(|name| !tasks.iter().any(|t| &t.component == *name))
        .cloned()
        .collect::<Vec<_>>();

    let client = reqwest::Client::builder()
        .user_agent("longrel-updater")
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败：{}", e))?;

    let mut downloaded = Vec::new();
    for task in &tasks {
        // 国内网络访问 GitHub 偶发 SSL 握手失败，重试 4 次（与 publish_release.py 一致）。
        let mut last_err = String::new();
        let mut data = None;
        for attempt in 0..4 {
            if attempt > 0 {
                let delay = [0u64, 2, 5, 10][attempt];
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            }
            match client.get(&task.url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => {
                        data = Some(bytes);
                        break;
                    }
                    Err(e) => last_err = format!("读取响应体失败：{}", e),
                },
                Ok(resp) => {
                    return Err(format!(
                        "下载 {} 返回 HTTP {}，拒绝更新",
                        task.url,
                        resp.status().as_u16()
                    ))
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        let data =
            data.ok_or_else(|| format!("下载 {} 失败（已重试 3 次）：{}", task.url, last_err))?;
        save_downloaded_asset(task, &data)?;
        downloaded.push(DownloadedAsset {
            component: task.component.clone(),
            asset: task.asset.clone(),
            sha256: sha256_bytes(&data),
            bytes: data.len(),
        });
    }

    Ok(ComponentDownloadResult {
        downloaded,
        skipped,
        staging_dir: staging.to_string_lossy().to_string(),
    })
}

/// G8：执行协同更新。流程：校验 → 停进程 → 备份配置 → 校验哈希并替换 →
/// 迁移配置 → 按 G3 顺序重启。任一步失败即回滚（配置 + 已替换二进制 + 重启）。
#[tauri::command]
fn kvm_component_apply(
    c15_verified: bool,
    state: tauri::State<'_, LauncherState>,
) -> Result<ComponentApplyResult, String> {
    let config = load_config(&config_path());
    let current = current_versions(&config);
    let manifest = load_component_manifest().ok_or_else(|| {
        "未找到组件版本清单 component-manifest.json，拒绝更新（fail-closed）".to_string()
    })?;

    // 冲突检测：官方 RustDesk 存在且本轮要动 rustdesk → 拒绝，不静默覆盖。
    let candidates = collect_rustdesk_locations();
    let managed = component_exe_path(COMPONENT_RUSTDESK)
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .into_iter()
        .collect::<Vec<_>>();
    let conflicts = detect_unmanaged_rustdesk(&candidates, &managed);
    let plan = build_update_plan(&current, &manifest, c15_verified);
    if !conflicts.is_empty()
        && plan
            .actions
            .iter()
            .any(|a| a.component == COMPONENT_RUSTDESK)
    {
        return Err(
            "检测到非 Longrel 管理的 RustDesk，拒绝覆盖官方版；请先卸载官方版并重装 Longrel".into(),
        );
    }

    // GPL 合规：声明文件与源码信息不全则拒绝分发更新（硬要求）。
    // 目录不存在也算失败（fail-closed），不能因为自检读不到就放行更新。
    let missing =
        missing_notices(&notices_dir()).map_err(|e| format!("GPL 合规自检无法执行：{}", e))?;
    if !missing.is_empty() {
        return Err(format!(
            "GPL 合规自检未通过，缺少声明文件：{}",
            missing.join("、")
        ));
    }
    let source_problems = missing_source_info(&manifest);
    if !source_problems.is_empty() {
        return Err(format!(
            "GPL 合规自检未通过：{}",
            source_problems.join("；")
        ));
    }

    if !plan.ready {
        return Err(format!("更新计划被阻止：{}", plan.blockers.join("；")));
    }

    let staging = kvm_launcher::component_staging_dir();
    let mut prepared: Vec<(
        String,
        std::path::PathBuf,
        std::path::PathBuf,
        Option<String>,
    )> = Vec::new();
    // preflight：所有资产必须存在，且 hash 与清单一致，否则一个都不替换。
    for action in &plan.actions {
        if action.component == COMPONENT_LAUNCHER {
            continue; // 启动器自身归 G7 plugin-updater，不能热替换正在运行的 exe
        }
        let asset = action
            .asset
            .as_ref()
            .ok_or_else(|| format!("组件 {} 未指定资产文件名", action.component))?;
        let source = staging.join(asset);
        if !source.is_file() {
            return Err(format!(
                "组件 {} 的更新资产未下载：{}（请先放到暂存目录）",
                action.component,
                source.display()
            ));
        }
        if let Some(expected) = &action.sha256 {
            kvm_launcher::component_updater::check_file_hash(&source, expected)?;
        }
        let dest = component_exe_path(&action.component)
            .ok_or_else(|| format!("未知组件 {}，拒绝替换", action.component))?;
        prepared.push((
            action.component.clone(),
            source,
            dest,
            action.sha256.clone(),
        ));
    }

    // P1-18：停进程前先确认每个目标目录可写。RustDesk 默认装在
    // Program Files，launcher 无管理员权限——不停进程直接复制必然
    // Access denied；反过来先停进程再失败会让用户白断一次连接。
    for (name, _source, dest, _hash) in &prepared {
        if let Some(parent) = dest.parent() {
            let probe = parent.join(".longrel-write-probe");
            match std::fs::write(&probe, b"") {
                Ok(()) => {
                    let _ = std::fs::remove_file(&probe);
                }
                Err(e) => {
                    return Err(format!(
                        "组件 {} 的安装目录不可写（{}）：{}。\
                         需要管理员权限运行 launcher，或更换该组件的安装位置",
                        name,
                        parent.display(),
                        e
                    ));
                }
            }
        }
    }

    // 抢占更新标志：watchdog 从此刻起不再重启进程。
    // P0-4：用 RAII guard，任何早退/panic 都自动复位，避免标志永久卡住 watchdog。
    let update_runtime = state.runtime.clone();
    let _update_guard = UpdateGuard::new(move |v: bool| {
        if let Ok(mut rt) = update_runtime.lock() {
            rt.updating = v;
        }
    });
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        rt.supervisor.stop()?;
        rt.plan = None;
    }

    let backup_dir = kvm_launcher::config_backup_dir();
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let backup = backup_config(&config_path(), &backup_dir, &manifest.release, unix_secs);

    let mut applied: Vec<String> = Vec::new();
    let result = (|| -> Result<(), String> {
        for (name, source, dest, hash) in &prepared {
            replace_binary(source, dest, hash.as_deref())?;
            applied.push(name.clone());
        }
        // 配置迁移：只更新版本清单与 schema，用户 IP/密码/热键/座位表保留。
        let mut incoming = config.clone();
        for action in &plan.actions {
            incoming
                .components
                .insert(action.component.clone(), action.to.clone());
        }
        incoming.schema_version = manifest.schema_version;
        let migrated = migrate_config(&config, &incoming);
        save_config(&config_path(), &migrated).map_err(|e| format!("迁移配置写入失败：{}", e))?;
        if let Ok(mut cached) = state.config.lock() {
            *cached = migrated;
        }
        Ok(())
    })();

    if let Err(e) = result {
        // 回滚：按已替换列表逐个还原 .old，再还原配置。
        for name in applied.iter().rev() {
            if let Some(dest) = component_exe_path(name) {
                let bak = backup_binary_path(&dest);
                let _ = restore_binary(&bak, &dest);
            }
        }
        if let Ok(backup) = &backup {
            let _ = restore_config(backup, &config_path());
        }
        // 锁异常仍按原逻辑报错；updating 复位交给 _update_guard 的 Drop。
        let _rt = state
            .runtime
            .lock()
            .map_err(|m| format!("{}（回滚后锁异常：{}）", e, m))?;
        return Err(format!("协同更新失败，已回滚：{}", e));
    }

    // 重启：用迁移后的配置重建计划，按 G3 顺序拉起。
    let new_config = load_config(&config_path());
    let mut new_plan = kvm_plan_from(&new_config);
    let warnings = prepare_runtime_files(&new_config)?;
    new_plan.warnings.extend(warnings);
    let mut restarted = false;
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        match rt.supervisor.start(&new_plan) {
            Ok(()) => {
                rt.plan = Some(new_plan);
                rt.watchdog.reset();
                restarted = true;
                let _ = rt.logger.log(
                    Level::Info,
                    "component-updater",
                    &format!(
                        "协同更新完成，{} 个组件已替换并按 G3 顺序重启",
                        applied.len()
                    ),
                );
            }
            Err(e) => {
                let _ = rt.logger.log(
                    Level::Error,
                    "component-updater",
                    &format!("更新后重启失败：{}", e),
                );
            }
        }
    }

    Ok(ComponentApplyResult {
        applied,
        config_backup: backup.ok().map(|p| p.to_string_lossy().into_owned()),
        restarted,
    })
}

/// G8：从最近一次配置备份回滚（二进制由 replace_binary 保留的 .old 还原）。
#[tauri::command]
fn kvm_component_rollback(state: tauri::State<'_, LauncherState>) -> Result<String, String> {
    let backups = list_backups(&kvm_launcher::config_backup_dir()).map_err(|e| e.to_string())?;
    let latest = backups
        .first()
        .ok_or_else(|| "没有任何配置备份可回滚".to_string())?;

    // P0-4：RAII guard 保证 prepare_runtime_files 早退/panic 时 updating 也能复位。
    let update_runtime = state.runtime.clone();
    let _update_guard = UpdateGuard::new(move |v: bool| {
        if let Ok(mut rt) = update_runtime.lock() {
            rt.updating = v;
        }
    });
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        rt.supervisor.stop()?;
        rt.plan = None;
    }

    restore_config(latest, &config_path())?;
    for name in [COMPONENT_BRIDGE, COMPONENT_DESKFLOW, COMPONENT_RUSTDESK] {
        if let Some(dest) = component_exe_path(name) {
            let bak = backup_binary_path(&dest);
            if bak.is_file() {
                let _ = restore_binary(&bak, &dest);
            }
        }
    }

    let config = load_config(&config_path());
    let mut plan = kvm_plan_from(&config);
    let warnings = prepare_runtime_files(&config)?;
    plan.warnings.extend(warnings);
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        let restart_result = rt.supervisor.start(&plan);
        restart_result?;
        rt.plan = Some(plan);
        rt.watchdog.reset();
    } // rt 必须先释放，函数返回时 _update_guard 才能 lock 复位 updating
    Ok(latest.to_string_lossy().into_owned())
}

/// G8：GPL 合规自检（发版前前端可点）。
#[tauri::command]
fn kvm_gpl_check() -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let missing = missing_notices(&notices_dir()).map_err(|e| e.to_string())?;
    problems.extend(missing.into_iter().map(|n| format!("缺少声明文件：{}", n)));
    if let Some(m) = load_component_manifest() {
        problems.extend(missing_source_info(&m));
    }
    Ok(problems)
}

// ───────────────────────────── 阶段 F：应用映射面板 ─────────────────────────────

/// F16：打开（或聚焦）独立的应用映射面板窗口。
/// 面板入口只在主窗口点「应用映射」时调用，不主动弹出。
///
/// **必须 async**：同步命令跑在主线程上，在里面 `build()` 会阻塞事件循环，
/// 窗框和标题能出来，但 WebView2 永远不导航 —— 表现为一个纯白的空窗口。
#[tauri::command]
async fn app_panel_open(
    app: tauri::AppHandle,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    if let Some(window) = app.get_webview_window(PANEL_WINDOW_LABEL) {
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    let window = WebviewWindowBuilder::new(
        &app,
        PANEL_WINDOW_LABEL,
        WebviewUrl::App("app-panel.html".into()),
    )
    .title("应用映射")
    .inner_size(900.0, 760.0)
    .center()
    .resizable(true)
    .build()
    .map_err(|e| e.to_string())?;
    // 留一条可核对的足迹：建窗成功但页面仍白，就说明问题在资源/导航而非建窗。
    let url = window
        .url()
        .map(|u| u.to_string())
        .unwrap_or_else(|_| "url 不可读".to_string());
    let size = window
        .inner_size()
        .map(|s| format!("{}×{}", s.width, s.height))
        .unwrap_or_else(|_| "尺寸不可读".to_string());
    let _ = state.runtime.lock().map(|rt| {
        rt.logger.log(
            Level::Info,
            "app",
            &format!("面板窗口已创建 url={} {}", url, size),
        )
    });
    Ok(())
}

/// F16：当前面板视图（对端 / 窗口 / 挂载 / 文案 key）。纯读状态，不发网络请求。
#[tauri::command]
fn app_panel_view(state: tauri::State<'_, LauncherState>) -> Result<PanelView, String> {
    let config = load_config(&config_path());
    let panel = state.panel.lock().map_err(|e| e.to_string())?;
    Ok(panel.view(&config))
}

/// F16：切换对端。先清除上一台清单，防止窗口串台；不自动切 KVM 控制权。
#[tauri::command]
fn app_panel_select_peer(
    seat: u8,
    state: tauri::State<'_, LauncherState>,
) -> Result<PanelView, String> {
    let config = load_config(&config_path());
    let known = seat == 0 || config.seats.iter().any(|s| s.seat == seat);
    if !known {
        return Err(format!("座位 {} 不在当前座位表中", seat));
    }
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    panel.select_peer(seat);
    Ok(panel.view(&config))
}

/// F3：刷新窗口清单。真实 TCP 请求对端 bridge；采集端未接入/网络不可达时
/// 返回 Err，不返回空清单冒充"没有窗口"。
#[tauri::command]
fn app_panel_refresh(state: tauri::State<'_, LauncherState>) -> Result<PanelView, String> {
    let config = load_config(&config_path());
    let addr = bridge_addr(&config.peer_address)?;
    let (seq, seat) = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        (panel.next_seq(), panel.selected_seat())
    };
    let windows = request_windows(&addr, seq)?;
    let device_id = config
        .seats
        .iter()
        .find(|s| s.seat == seat)
        .map(|s| s.device_id.clone())
        .unwrap_or_else(|| local_device_id(&config));
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    panel.apply_windows(device_id, windows);
    Ok(panel.view(&config))
}

/// F16 + 协议 `app_attach`：只有拿到真实清单才允许挂载；协议失败如实报错。
#[tauri::command]
fn app_panel_mount(
    window_id: u64,
    state: tauri::State<'_, LauncherState>,
) -> Result<PanelView, String> {
    let config = load_config(&config_path());
    let addr = bridge_addr(&config.peer_address)?;
    {
        let panel = state.panel.lock().map_err(|e| e.to_string())?;
        if !panel.has_real_list() {
            return Err("还没有读到对端的窗口清单，先点「刷新」".to_string());
        }
    }
    let seq = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        panel.next_seq()
    };
    let id = WindowId(window_id);
    send_and_confirm(&addr, attach_message(id, seq))?;
    // 挂载后补发当前框色：bridge 重启会丢掉内存里的颜色，用户在挂载前改的色
    // 也要在出画时生效。发失败不回滚挂载——框色是外观项，画面本身仍可用，
    // 但错误必须打日志，不能静默。
    let accent = kvm_launcher::config::normalize_accent(&config.mapped_accent);
    if !accent.is_empty() {
        let accent_seq = state.panel.lock().map_err(|e| e.to_string())?.next_seq();
        if let Err(e) = kvm_launcher::app_transport::send_accent(&addr, &accent, accent_seq) {
            eprintln!("app_panel_mount: 框色同步失败（画面仍可显示）：{}", e);
        }
    }
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    if !panel.mount(id) {
        return Err("窗口不在当前清单里，挂载被拒绝".to_string());
    }
    Ok(panel.view(&config))
}

/// F16 + 协议 `app_detach`：取消当前唯一挂载。没有挂载时不发协议消息。
/// 取消挂载的共用实现：映射窗口右键关闭与面板「关闭映射」都走这里，
/// 避免两处各写一遍 detach + 状态清理，导致其中一处漏改主控台状态。
fn unmount_current(state: &LauncherState) -> Result<PanelView, String> {
    let config = load_config(&config_path());
    let panel = state.panel.lock().map_err(|e| e.to_string())?;
    let mounted = match panel.view(&config).mounted {
        Some(id) => id,
        None => return Ok(panel.view(&config)),
    };
    drop(panel);
    let addr = bridge_addr(&config.peer_address)?;
    let seq = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        panel.next_seq()
    };
    send_and_confirm(&addr, detach_message(WindowId(mounted), seq))?;
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    panel.unmount();
    Ok(panel.view(&config))
}

#[tauri::command]
fn app_panel_unmount(state: tauri::State<'_, LauncherState>) -> Result<PanelView, String> {
    unmount_current(&state)
}

// ───────────────────────────── F7：B 端画面显示 ─────────────────────────────

/// 渲染端状态视图（前端只读，不参与判定）。
#[derive(Serialize)]
struct FrameStatusView {
    ready: bool,
    host: String,
    port: u16,
    max_width: u32,
    connected: bool,
    received: u64,
    encoded: u64,
    rejected: u64,
    dropped_stale: u64,
    connect_failures: u64,
}

fn frame_status_of(view: &Arc<FrameView>) -> FrameStatusView {
    let cfg = view.config();
    let stats = view.stats();
    FrameStatusView {
        ready: true,
        host: cfg.host,
        port: cfg.port,
        max_width: cfg.max_width,
        connected: stats.connected,
        received: stats.received,
        encoded: stats.encoded,
        rejected: stats.rejected,
        dropped_stale: stats.dropped_stale,
        connect_failures: stats.connect_failures,
    }
}

/// F7：开始接收对端画面。连的是下行口 38119（不是采集口 38118）。
/// 配置非法 / 对端地址未填时直接报错，不启动一个注定失败的连接。
#[tauri::command]
fn app_frame_open(state: tauri::State<'_, LauncherState>) -> Result<FrameStatusView, String> {
    let config = load_config(&config_path());
    let (host, port) = render_addr(&config.peer_address)?;
    // 幂等：面板挂载时开一次、映射窗口 boot 又开一次，曾是两次建 FrameView。
    // 第二次会 request_stop 掉第一路连接，收帧线程重建期间画面全黑。
    // 同一个对端已经有活着的接收端就直接复用，不重建连接。
    {
        let slot = state.frame.lock().map_err(|e| e.to_string())?;
        if let Some(existing) = slot.as_ref() {
            if !existing.stop_requested() {
                let cfg = existing.config();
                if cfg.host == host && cfg.port == port {
                    return Ok(frame_status_of(existing));
                }
            }
        }
    }
    let view = Arc::new(FrameView::new(RenderConfig {
        host,
        port,
        max_width: 1280,
        jpeg_quality: 70,
    }));
    view.connect()?;
    let mut slot = state.frame.lock().map_err(|e| e.to_string())?;
    if let Some(prev) = slot.take() {
        prev.request_stop();
    }
    *slot = Some(Arc::clone(&view));
    Ok(frame_status_of(&view))
}

/// F7：停止接收（幂等）。已挂载的窗口不受影响，只是 B 端不再显示。
#[tauri::command]
fn app_frame_close(state: tauri::State<'_, LauncherState>) -> Result<(), String> {
    let mut slot = state.frame.lock().map_err(|e| e.to_string())?;
    if let Some(view) = slot.take() {
        view.request_stop();
    }
    Ok(())
}

/// F7：当前状态。未开始时 `ready=false`，计数全 0（不伪造"正在显示"）。
#[tauri::command]
fn app_frame_status(state: tauri::State<'_, LauncherState>) -> Result<FrameStatusView, String> {
    let slot = state.frame.lock().map_err(|e| e.to_string())?;
    match slot.as_ref() {
        Some(view) => Ok(frame_status_of(view)),
        None => Ok(FrameStatusView {
            ready: false,
            host: String::new(),
            port: 0,
            max_width: 0,
            connected: false,
            received: 0,
            encoded: 0,
            rejected: 0,
            dropped_stale: 0,
            connect_failures: 0,
        }),
    }
}

/// F7：取一帧画面（JPEG 二进制）。二进制布局：seq(8) + 宽(4) + 高(4) + JPEG。
///
/// 返回空字节数组表示"这段时间没有新帧"——不是错误，前端继续等即可。
/// 必须 `async`：等帧会阻塞到 timeout，放在主线程会卡住窗口。
#[tauri::command(async)]
fn app_frame_next(
    after_seq: u64,
    timeout_ms: u64,
    state: tauri::State<'_, LauncherState>,
) -> Result<tauri::ipc::Response, String> {
    let view = {
        let slot = state.frame.lock().map_err(|e| e.to_string())?;
        slot.as_ref()
            .cloned()
            .ok_or_else(|| "还没有开始接收画面，先点「开始显示」".to_string())?
    };
    let wait = Duration::from_millis(timeout_ms.clamp(50, 5_000));
    let Some(frame) = view.next(after_seq, wait) else {
        return Ok(tauri::ipc::Response::new(Vec::new()));
    };
    let mut buf = Vec::with_capacity(16 + frame.jpeg.len());
    buf.extend_from_slice(&frame.seq.to_be_bytes());
    buf.extend_from_slice(&frame.width.to_be_bytes());
    buf.extend_from_slice(&frame.height.to_be_bytes());
    buf.extend_from_slice(&frame.jpeg);
    Ok(tauri::ipc::Response::new(buf))
}

/// 面板顶栏用的轻量帧信息：最新帧尺寸 + 累计帧序号。
/// 面板不再渲染画面，但仍要显示分辨率/帧率；这里只读槽位、不拉帧、不阻塞。
#[derive(Serialize)]
struct FrameBrief {
    width: u32,
    height: u32,
    received: u64,
}

#[tauri::command]
fn app_frame_brief(state: tauri::State<'_, LauncherState>) -> Result<FrameBrief, String> {
    let view = {
        let slot = state.frame.lock().map_err(|e| e.to_string())?;
        slot.as_ref().cloned()
    };
    let Some(view) = view else {
        return Ok(FrameBrief {
            width: 0,
            height: 0,
            received: 0,
        });
    };
    let (width, height) = view.latest_size().unwrap_or((0, 0));
    Ok(FrameBrief {
        width,
        height,
        received: view.stats().received,
    })
}

// ───────────────────────── 独立应用窗口 + 输入回传 ─────────────────────────

/// 独立应用窗口的 label。一个映射会话只有一个独立窗口，复用同一个 label。
const MAPPED_WINDOW_LABEL: &str = "app-mapped";

/// 打开（或聚焦）独立应用窗口。窗口加载 app-mapped.html，里面渲染挂载画面 +
/// 采集鼠标键盘输入。没有挂载窗口时拒绝——避免出现一个能看不能操作、还不
/// 知道在控制谁的空白窗口。
///
/// 必须 async：同步命令在 Tauri 主线程建窗会卡住 WebView 导航（app_panel_open
/// 踩过这个坑，见其注释）。
#[tauri::command]
async fn app_mapped_window_open(
    app: tauri::AppHandle,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

    // 必须有真实挂载，才允许弹独立窗口。
    {
        let config = load_config(&config_path());
        let view = state.panel.lock().map_err(|e| e.to_string())?.view(&config);
        if view.mounted.is_none() {
            return Err("还没有挂载应用，先在应用映射面板里挂载一个窗口".to_string());
        }
    }
    if let Some(window) = app.get_webview_window(MAPPED_WINDOW_LABEL) {
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    // 无头窗口：去掉系统标题栏和边框，页面就是应用画面本身。
    // 窗口操作（置顶/透明度/最大最小化/关闭）都收进画面右键菜单。
    // transparent 让 WebView 背景透明，配合 Rust 侧补的 WS_EX_LAYERED 实现整体透明度。
    let window = WebviewWindowBuilder::new(
        &app,
        MAPPED_WINDOW_LABEL,
        WebviewUrl::App("app-mapped.html".into()),
    )
    .title("Longrel 应用映射")
    .inner_size(560.0, 960.0)
    .center()
    .resizable(true)
    .decorations(false)
    .transparent(true)
    .build()
    .map_err(|e| e.to_string())?;
    // 给窗口补 WS_EX_LAYERED：Tauri 的 transparent 在部分 Windows 版本上只设了
    // 背景透明，没有给顶层窗口加分层样式，导致后续 SetLayeredWindowAttributes 失败。
    enable_layered(&window);
    let _ = state.runtime.lock().map(|rt| {
        rt.logger
            .log(Level::Info, "app", "独立应用窗口已创建（无边框 + 分层）")
    });
    // 显式 show：透明窗口在某些平台 build 后默认隐藏。
    window.show().map_err(|e| e.to_string())?;
    Ok(())
}

/// 第一帧到达后按画面真实尺寸调整独立窗口，画面铺满、无黑边。
/// 前端传的是逻辑像素（已按 devicePixelRatio 换算），这里直接用。
#[tauri::command]
fn app_mapped_window_fit(width: f64, height: f64, app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err("画面尺寸非法".to_string());
    }
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    // 给 Windows 一点余量：无边框窗口 inner_size 就是内容尺寸，
    // 画面正好铺满，不留黑边。
    // 前端传逻辑像素；Tauri 的 set_size(Physical) 要物理像素，
    // 高分屏下必须乘 scale_factor，否则窗口偏小、画面被拉伸。
    let scale = window.scale_factor().unwrap_or(1.0);
    window
        .set_size(tauri::Size::Physical(tauri::PhysicalSize {
            width: (width * scale).round().max(1.0) as u32,
            height: (height * scale).round().max(1.0) as u32,
        }))
        .map_err(|e| e.to_string())?;
    window.center().map_err(|e| e.to_string())?;
    Ok(())
}

/// 「还原窗口」：回到映射时记录的原窗口分辨率。
/// 先解除最大化，再按首帧尺寸设置——只 unmaximize 会停在用户拉伸后的大小。
#[tauri::command]
fn app_mapped_window_restore(width: f64, height: f64, app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err("原始画面尺寸非法".to_string());
    }
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    if window.is_maximized().map_err(|e| e.to_string())? {
        window.unmaximize().map_err(|e| e.to_string())?;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    window
        .set_size(tauri::Size::Physical(tauri::PhysicalSize {
            width: (width * scale).round().max(1.0) as u32,
            height: (height * scale).round().max(1.0) as u32,
        }))
        .map_err(|e| e.to_string())?;
    window.center().map_err(|e| e.to_string())?;
    let _ = window.set_focus();
    Ok(())
}

/// 右键菜单的真实窗口状态。前端据 always_on_top 决定勾选，
/// 不再靠本地变量猜——之前写死的 ✓ 就是这么来的。
#[derive(Serialize)]
struct MappedWindowState {
    always_on_top: bool,
    maximized: bool,
    minimized: bool,
}

#[tauri::command]
fn app_mapped_window_state(app: tauri::AppHandle) -> Result<MappedWindowState, String> {
    use tauri::Manager;
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    Ok(MappedWindowState {
        always_on_top: window.is_always_on_top().map_err(|e| e.to_string())?,
        maximized: window.is_maximized().map_err(|e| e.to_string())?,
        minimized: window.is_minimized().map_err(|e| e.to_string())?,
    })
}

/// 关闭独立应用窗口，并把焦点交回面板。只关窗口，不改挂载状态。
#[tauri::command]
fn app_mapped_window_close(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if let Some(window) = app.get_webview_window(MAPPED_WINDOW_LABEL) {
        window.close().map_err(|e| e.to_string())?;
    }
    if let Some(panel) = app.get_webview_window(PANEL_WINDOW_LABEL) {
        let _ = panel.set_focus();
    }
    Ok(())
}

/// 映射窗口右键「关闭映射」：关窗口 + 取消挂载 + 停帧一次完成。
/// 用户看到的是“关闭了这个映射”，不是“只把窗口藏起来”，
/// 主控台列表必须同步回到未挂载；对端离线时也要清本地状态，不能卡在「已挂载」。
#[tauri::command]
fn app_mapped_window_close_mapping(
    app: tauri::AppHandle,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    use tauri::Manager;
    if let Err(e) = unmount_current(&state) {
        eprintln!("关闭映射：detach 失败（{}），仍清理本地状态", e);
        if let Ok(mut panel) = state.panel.lock() {
            panel.unmount();
        }
    }
    if let Ok(mut slot) = state.frame.lock() {
        if let Some(view) = slot.take() {
            view.request_stop();
        }
    }
    if let Some(window) = app.get_webview_window(MAPPED_WINDOW_LABEL) {
        let _ = window.close();
    }
    if let Some(panel) = app.get_webview_window(PANEL_WINDOW_LABEL) {
        let _ = panel.set_focus();
    }
    Ok(())
}

/// 独立窗口获得/失去焦点：通知被控端 arbiter 进/出 RemoteApp 态。
/// 只有 focused=true 后，app_input 才会被 arbiter 放行——这是输入能生效的前置条件。
#[tauri::command]
fn app_input_focus(focused: bool, state: tauri::State<'_, LauncherState>) -> Result<(), String> {
    let config = load_config(&config_path());
    let addr = bridge_addr(&config.peer_address)?;
    let (window_id, seq) = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        let view = panel.view(&config);
        let id = view.mounted.ok_or_else(|| "还没有挂载应用".to_string())?;
        (WindowId(id), panel.next_seq())
    };
    send_and_confirm(&addr, focus_message(window_id, focused, seq))
}

/// 给窗口加 WS_EX_LAYERED 样式。Tauri 的 `transparent(true)` 在部分 Windows
/// 版本上只让 WebView 背景透明，却没给顶层窗口加分层样式，导致随后调用
/// SetLayeredWindowAttributes 返回 0（就是用户看到的"设置透明度失败"）。
/// 这里在建窗后显式补上，幂等。
#[cfg(windows)]
fn enable_layered(window: &tauri::WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_LAYERED,
    };
    if let Ok(hwnd) = window.hwnd() {
        let raw = hwnd.0 as isize;
        unsafe {
            let style = GetWindowLongPtrW(raw as _, GWL_EXSTYLE);
            if style & (WS_EX_LAYERED as i32) as isize == 0 {
                SetWindowLongPtrW(raw as _, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
            }
        }
    }
}

#[cfg(not(windows))]
fn enable_layered(_window: &tauri::WebviewWindow) {}

/// 设置窗口整体透明度（0.2..=1.0）。
/// 先确保分层样式在，再设 alpha；非 Windows 平台如实返回不支持。
#[cfg(windows)]
fn set_window_opacity(window: &tauri::WebviewWindow, value: f64) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetLayeredWindowAttributes, LWA_ALPHA};
    let v = value.clamp(0.2, 1.0);
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    let raw = hwnd.0 as isize;
    enable_layered(window);
    let ok =
        unsafe { SetLayeredWindowAttributes(raw as _, 0, (v * 255.0).round() as u8, LWA_ALPHA) };
    if ok == 0 {
        Err("系统拒绝了透明度设置".to_string())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn set_window_opacity(_window: &tauri::WebviewWindow, _value: f64) -> Result<(), String> {
    Err("当前平台不支持窗口透明度调节".to_string())
}

/// 独立窗口工具条动作：置顶/透明度/最大化/最小化/还原/关闭。
/// 参数 action 取值见前端：always_on_top / opacity / maximize / minimize / restore / close。
/// value 仅 opacity 用（0.1..=1.0）。
#[tauri::command]
fn app_mapped_window_action(
    app: tauri::AppHandle,
    action: String,
    value: Option<f64>,
) -> Result<(), String> {
    use tauri::Manager;
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    match action.as_str() {
        "always_on_top" => {
            let on = window.is_always_on_top().map_err(|e| e.to_string())?;
            window.set_always_on_top(!on).map_err(|e| e.to_string())?;
        }
        "opacity" => {
            let raw = value.ok_or_else(|| "透明度需要一个数值".to_string())?;
            set_window_opacity(&window, raw)?;
        }
        "maximize" => {
            window.maximize().map_err(|e| e.to_string())?;
        }
        "minimize" => {
            window.minimize().map_err(|e| e.to_string())?;
        }
        "restore" => {
            window.unmaximize().map_err(|e| e.to_string())?;
            let _ = window.show();
            let _ = window.set_focus();
        }
        "close" => {
            window.close().map_err(|e| e.to_string())?;
        }
        other => return Err(format!("未知的窗口动作：{}", other)),
    }
    Ok(())
}

/// 发送输入事件（高频）。nx/ny 为窗口客户区归一化坐标，keys 可含滚轮保留码。
///
/// 不等 ack、失败只记日志：输入是最态覆盖语义，偶发丢包由下一帧完整状态兜底，
/// 绝不能因为一次 ack 超时就弹窗打断用户操作。
#[tauri::command]
fn app_input_send(
    nx: f64,
    ny: f64,
    buttons: u32,
    keys: Vec<u32>,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    // 坐标钳制：NaN/越界由 bridge 侧 window_to_host 再兜一次，这里先挡一层，
    // 避免非法值占着 seq 水位发过去被拒、白白消耗一次序号。
    if !nx.is_finite() || !ny.is_finite() {
        return Err("输入坐标非法".to_string());
    }
    let config = load_config(&config_path());
    let addr = bridge_addr(&config.peer_address)?;
    let (window_id, seq) = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        let view = panel.view(&config);
        let id = view.mounted.ok_or_else(|| "还没有挂载应用".to_string())?;
        (WindowId(id), panel.next_seq())
    };
    let msg = input_message(window_id, nx, ny, buttons, keys, seq);
    if let Err(e) = send_input_fast(&addr, &msg) {
        // 高频路径：只记日志，不返回错误（返回错误会让前端每帧都弹"接收中断"）。
        if let Ok(rt) = state.runtime.lock() {
            let _ = rt
                .logger
                .log(Level::Warn, "app", &format!("输入发送失败：{}", e));
        }
    }
    Ok(())
}

/// 应用映射面板的挂载强调色。空串 = 跟随产品主色（前端据此不改变量）。
///
/// 单独走一个命令而不是塞进 `PanelView`：`PanelView` 是纯逻辑结构、有 `Eq` 约束
/// 且被十几处测试按字面量构造，加字段会让这些测试全部改一遍，收益却只是多一个色值。
#[tauri::command]
fn app_panel_accent() -> String {
    let config = load_config(&config_path());
    kvm_launcher::config::normalize_accent(&config.mapped_accent)
}

/// 设置页「选色即生效」：单独写盘，不让颜色依赖整份配置的保存动作。
///
/// 真机上的原故障：颜色只是 `config` 里的一个字段，用户选完色直接去看画面，
/// 没点「保存设置」——配置里从头到尾没有过颜色，页面自然保持默认主色。
/// 现在选色立刻落盘，返回后端**实际生效**的值，界面照这个值回显。
#[tauri::command]
fn app_panel_set_accent(
    hex: String,
    state: tauri::State<'_, LauncherState>,
) -> Result<kvm_launcher::AccentResult, String> {
    let path = config_path();
    let mut config = load_config(&path);
    let effective = kvm_launcher::config::set_accent(&mut config, &hex);
    save_config(&path, &config).map_err(|e| e.to_string())?;
    if let Ok(mut cached) = state.config.lock() {
        *cached = config.clone();
    }

    // 同步到采集端：框画在画面里（不是面板 UI），所以颜色必须到 bridge 才看得到。
    // 本地配置已经生效，远端失败不能回滚本地——但要如实回报，让用户知道画面还没变。
    let remote = if config.peer_address.trim().is_empty() {
        "skipped_no_peer".to_string()
    } else {
        let addr = match kvm_launcher::app_transport::bridge_addr(&config.peer_address) {
            Ok(a) => a,
            Err(e) => format!("failed:{}", e),
        };
        if addr.starts_with("failed:") {
            addr
        } else {
            let seq = match state.panel.lock() {
                Ok(mut p) => p.next_seq(),
                Err(e) => return Err(format!("面板状态锁损坏：{}", e)),
            };
            match kvm_launcher::app_transport::send_accent(&addr, &effective, seq) {
                Ok(()) => "synced".to_string(),
                Err(e) => format!("failed:{}", e),
            }
        }
    };
    Ok(kvm_launcher::AccentResult { effective, remote })
}

fn main() {
    use tauri::Manager;

    let state = LauncherState::default();
    spawn_watchdog_thread(state.clone());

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
            spawn_manifest_fetch(state.clone(), pubkey);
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
            kvm_watchdog_status,
            kvm_diagnostic_report,
            kvm_diagnostic_export,
            kvm_update_check,
            kvm_update_install,
            kvm_component_plan,
            kvm_component_fetch_manifest,
            kvm_component_download,
            kvm_component_apply,
            kvm_component_rollback,
            kvm_gpl_check,
            app_panel_open,
            app_panel_view,
            app_panel_select_peer,
            app_panel_refresh,
            app_panel_mount,
            app_panel_unmount,
            app_panel_accent,
            app_panel_set_accent,
            app_frame_open,
            app_frame_close,
            app_frame_status,
            app_frame_brief,
            app_frame_next,
            app_mapped_window_open,
            app_mapped_window_fit,
            app_mapped_window_restore,
            app_mapped_window_state,
            app_mapped_window_close,
            app_mapped_window_close_mapping,
            app_mapped_window_action,
            app_input_focus,
            app_input_send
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
