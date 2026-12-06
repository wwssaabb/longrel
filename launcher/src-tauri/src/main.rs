#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use kvm_launcher::config::{
    get_password, load_config, save_config, set_password, AppConfig,
};
use kvm_launcher::{app_meta as core_app_meta, config_path, AppMeta};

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

/// G2：保存配置（原子写）。
#[tauri::command]
fn config_save(config: AppConfig) -> Result<(), String> {
    save_config(&config_path(), &config).map_err(|e| e.to_string())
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

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            app_meta,
            config_load,
            config_save,
            config_set_password,
            config_get_password
        ])
        .run(tauri::generate_context!())
        .expect("Longrel 启动器启动失败");
}
