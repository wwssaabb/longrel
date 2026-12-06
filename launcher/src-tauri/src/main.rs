#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use kvm_launcher::{app_meta as core_app_meta, AppMeta};

/// Tauri 命令：前端读取产品名与版本。业务逻辑在 lib.rs，此处只做薄封装。
#[tauri::command]
fn app_meta() -> AppMeta {
    core_app_meta()
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![app_meta])
        .run(tauri::generate_context!())
        .expect("Longrel 启动器启动失败");
}
