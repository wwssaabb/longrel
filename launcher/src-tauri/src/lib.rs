//! Longrel 启动器核心逻辑（不依赖 Tauri，便于单元测试）。
//! Tauri 命令层只做薄封装，业务逻辑全部在这里。

use std::path::PathBuf;
use serde::Serialize;

pub mod config;
pub mod crypto;
pub mod deskflow_config;
pub mod diagnostics;
pub mod orchestrator;
pub mod supervisor;
pub mod updater;
pub mod watchdog;

/// 启动器元数据，前端「关于」与诊断包使用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppMeta {
    pub name: &'static str,
    pub version: &'static str,
}

/// 产品名与版本。G1 阶段取 crate 版本，G4 由构建脚本注入完整版本号。
pub fn app_meta() -> AppMeta {
    AppMeta {
        name: "Longrel",
        version: env!("CARGO_PKG_VERSION"),
    }
}

/// 配置目录：Windows = %APPDATA%\Longrel，其他平台回退到 ~/.longrel。
/// 与 docs/PRODUCT-DELIVERY.md G2 的 `%APPDATA%\Longrel\config.json` 一致。
pub fn config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Longrel");
        }
    }
    dirs_fallback().join("Longrel")
}

fn dirs_fallback() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 配置文件完整路径。
pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

/// 启动器需要编排的子进程清单（G3 消费）。顺序即启动顺序：
/// bridge 先起监听，再 Deskflow 热键，最后 RustDesk 远控。
pub fn managed_processes() -> &'static [&'static str] {
    &["bridge", "deskflow", "rustdesk"]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_meta_is_longrel() {
        let m = app_meta();
        assert_eq!(m.name, "Longrel");
        assert_eq!(m.version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn config_path_uses_appdata_longrel() {
        let p = config_path();
        assert!(p.to_string_lossy().contains("Longrel"));
        assert!(p.ends_with("config.json"));
    }

    #[test]
    fn process_order_is_bridge_then_deskflow_then_rustdesk() {
        assert_eq!(
            managed_processes(),
            &["bridge", "deskflow", "rustdesk"]
        );
    }
}
