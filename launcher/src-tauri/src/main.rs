#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use kvm_launcher::config::{
    get_password, load_config, save_config, seats_file_path, set_password, write_seats_file,
    AppConfig,
};
use kvm_launcher::deskflow_config::{
    deskflow_config_path, render_hotkey_ini, write_hotkey_config,
};
use kvm_launcher::diagnostics::{
    build_report, export_report, DiagnosticReport, FileLogger, Level,
};
use kvm_launcher::orchestrator::{
    build_launch_plan_with_runtime_paths, collect_rustdesk_locations, resolve_rustdesk_path,
    LaunchPlan,
};
use kvm_launcher::supervisor::{RuntimeStatus, Supervisor, SystemSpawner};
use kvm_launcher::updater::verify_signature;
use kvm_launcher::watchdog::{Watchdog, WatchdogStatus};
use kvm_launcher::{app_meta as core_app_meta, config_dir, config_path, AppMeta};
use serde::Serialize;
use tauri_plugin_updater::UpdaterExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 被后台看门狗线程与 Tauri 命令共享的运行时。
/// 单一 Mutex 包 supervisor/watchdog/plan/logger，避免多锁嵌套死锁。
struct Runtime {
    supervisor: Supervisor<SystemSpawner>,
    watchdog: Watchdog,
    plan: Option<LaunchPlan>,
    logger: FileLogger,
}

/// Tauri 托管状态。Arc 克隆给后台定时器线程，命令侧仍用 `tauri::State<LauncherState>`。
#[derive(Clone)]
struct LauncherState {
    runtime: Arc<Mutex<Runtime>>,
    config: Arc<Mutex<AppConfig>>,
}

impl Default for LauncherState {
    fn default() -> Self {
        Self {
            runtime: Arc::new(Mutex::new(Runtime {
                supervisor: Supervisor::new(SystemSpawner),
                watchdog: Watchdog::new(Default::default()),
                plan: None,
                logger: FileLogger::new(config_dir().join("logs")),
            })),
            config: Arc::new(Mutex::new(load_config(&config_path()))),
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
                // 显式解构，避免方法调用时对 rt 整体的重复可变借用
                let Runtime { supervisor, watchdog, logger, .. } = &mut *rt;
                let outcome = watchdog.tick(supervisor, &plan);
                if outcome != kvm_launcher::watchdog::TickOutcome::Noop {
                    let _ = logger.log(Level::Info, "watchdog", &format!("{:?}", outcome));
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

/// G2：保存配置（原子写），并同步刷新内存快照，让下一次 kvm_plan 立即生效。
#[tauri::command]
fn config_save(config: AppConfig, state: tauri::State<'_, LauncherState>) -> Result<(), String> {
    save_config(&config_path(), &config).map_err(|e| e.to_string())?;
    if let Ok(mut cached) = state.config.lock() {
        *cached = config;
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

/// G3：一键启动。重置看门狗计数，记住计划供崩溃重启使用。
#[tauri::command]
fn kvm_start(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    let config = load_config(&config_path());
    let warnings = prepare_runtime_files(&config)?;
    let mut plan = kvm_plan_from(&config);
    plan.warnings.extend(warnings);
    let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
    rt.watchdog.reset();
    rt.supervisor.start(&plan)?;
    rt.plan = Some(plan);
    let _ = rt.logger.log(Level::Info, "kvm", "启动 KVM：三进程已按依赖顺序拉起");
    Ok(rt.supervisor.status())
}

/// G3：一键停止，反序退出；清空计划，看门狗不会再拉起进程。
#[tauri::command]
fn kvm_stop(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
    rt.supervisor.stop()?;
    rt.watchdog.reset();
    rt.plan = None;
    let _ = rt.logger.log(Level::Info, "kvm", "停止 KVM：进程已反序退出");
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
        },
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
fn kvm_diagnostic_report(state: tauri::State<'_, LauncherState>) -> Result<DiagnosticReport, String> {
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
    // G7：dry-run 也展示两份运行时文件将在哪里生成；只有被控端会带 --config。
    build_launch_plan_with_runtime_paths(
        config,
        install_dir,
        rustdesk_path,
        Some(deskflow_config_path()),
        Some(seats_file_path()),
    )
}

/// G7：启动前生成运行时文件。座位表损坏则拒绝启动；热键 INI 有跳过项则记入告警。
/// 返回追加到计划的告警（供热键解析跳过的键提示用户）。
fn prepare_runtime_files(config: &AppConfig) -> Result<Vec<String>, String> {
    write_seats_file(&seats_file_path(), config).map_err(|e| format!("座位表写入失败：{}", e))?;

    if config.role != "controlled" {
        return Ok(Vec::new());
    }
    let rendered = render_hotkey_ini(&config.hotkeys)
        .map_err(|e| format!("deskflow 热键配置生成失败：{}", e))?;
    write_hotkey_config(&deskflow_config_path(), &rendered.text)
        .map_err(|e| format!("deskflow 热键配置写入失败：{}", e))?;
    Ok(rendered.warnings)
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
    let state = LauncherState::default();
    spawn_watchdog_thread(state.clone());

    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            app_meta,
            config_load,
            config_save,
            config_set_password,
            config_get_password,
            kvm_plan,
            kvm_start,
            kvm_stop,
            kvm_state,
            kvm_watchdog_status,
            kvm_diagnostic_report,
            kvm_diagnostic_export,
            kvm_update_check,
            kvm_update_install
        ])
        .run(tauri::generate_context!())
        .expect("Longrel 启动器启动失败");
}
