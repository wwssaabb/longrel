#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use kvm_launcher::config::{
    get_password, load_config, save_config, set_password, AppConfig,
};
use kvm_launcher::orchestrator::{build_launch_plan, LaunchPlan};
use kvm_launcher::supervisor::{RuntimeStatus, Supervisor, SystemSpawner};
use kvm_launcher::{app_meta as core_app_meta, config_path, AppMeta};
use std::sync::Mutex;

/// Tauri 托管状态：进程监督器 + 当前配置快照。
struct LauncherState {
    supervisor: Mutex<Supervisor<SystemSpawner>>,
    config: Mutex<AppConfig>,
}

impl Default for LauncherState {
    fn default() -> Self {
        Self {
            supervisor: Mutex::new(Supervisor::new(SystemSpawner)),
            config: Mutex::new(load_config(&config_path())),
        }
    }
}

/// Tauri 命令：前端读取产品名与版本。业务逻辑在 lib.rs，此处只做薄封装。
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

/// G3：dry-run 预览启动计划——不改进程、不写文件，前端可展示"将启动什么"。
/// 从磁盘重读配置，确保看到的就是下一次启动会用的配置。
#[tauri::command]
fn kvm_plan() -> LaunchPlan {
    let config = load_config(&config_path());
    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    build_launch_plan(&config, install_dir)
}

/// G3：一键启动。按配置生成计划 → 依赖顺序起三进程；失败自动回滚。
#[tauri::command]
fn kvm_start(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    let config = load_config(&config_path());
    let plan = kvm_plan_from(&config);
    let mut sup = state.supervisor.lock().map_err(|e| e.to_string())?;
    sup.start(&plan)?;
    Ok(sup.status())
}

/// G3：一键停止，反序退出，无残留。
#[tauri::command]
fn kvm_stop(state: tauri::State<'_, LauncherState>) -> Result<RuntimeStatus, String> {
    let mut sup = state.supervisor.lock().map_err(|e| e.to_string())?;
    sup.stop()?;
    Ok(sup.status())
}

/// G3：查询运行状态（进程存活 + 崩溃检测）。
#[tauri::command]
fn kvm_state(state: tauri::State<'_, LauncherState>) -> RuntimeStatus {
    let mut sup = match state.supervisor.lock() {
        Ok(s) => s,
        Err(_) => return RuntimeStatus {
            state: kvm_launcher::supervisor::RunState::Failed("状态锁不可用".into()),
            running: vec![],
        },
    };
    let _ = sup.check_health();
    sup.status()
}

fn kvm_plan_from(config: &AppConfig) -> LaunchPlan {
    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    build_launch_plan(config, install_dir)
}

fn main() {
    tauri::Builder::default()
        .manage(LauncherState::default())
        .invoke_handler(tauri::generate_handler![
            app_meta,
            config_load,
            config_save,
            config_set_password,
            config_get_password,
            kvm_plan,
            kvm_start,
            kvm_stop,
            kvm_state
        ])
        .run(tauri::generate_context!())
        .expect("Longrel 启动器启动失败");
}
