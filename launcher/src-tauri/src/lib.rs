//! Longrel 启动器核心逻辑（不依赖 Tauri，便于单元测试）。
//! Tauri 命令层只做薄封装，业务逻辑全部在这里。

use serde::Serialize;
use std::path::PathBuf;

pub mod app_panel;
pub mod app_transport;
pub mod component_download;
pub mod component_updater;
pub mod config;
pub mod crypto;
pub mod deskflow_config;
pub mod diagnostics;
pub mod manifest_fetch;
pub mod orchestrator;
pub mod runtime_health;
pub mod rustdesk_config;
pub mod supervisor;
pub mod updater;
pub mod watchdog;

/// 改色结果：本地生效值 + 是否同步到采集端。
///
/// 为什么分开：颜色既写本地配置（面板 UI 用），也要送到采集端（画面里的框用）。
/// 对端没连上时本地仍然生效，但框不会变——必须如实告诉用户，不能让"设置成功"
/// 掩盖"画面没变"。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccentResult {
    /// 后端实际生效的六位小写色值；空串 = 跟随主题主色（不画框）。
    pub effective: String,
    /// 采集端同步状态："synced" / "skipped_no_peer" / "failed:<原因>"。
    pub remote: String,
}

/// 启动器元数据，前端「关于」与诊断包使用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppMeta {
    pub name: &'static str,
    pub version: &'static str,
    /// 构建档位："debug" / "release"。
    ///
    /// 为什么要在界面显示：debug 构建下 JPEG 编码是 release 的 10 倍以上耗时
    /// （实测 135 ms/帧 vs 9.6 ms/帧），画面只有 5~7 fps。不标出来，
    /// 用户会把"赏格之内的慢"当成产品性能问题。
    pub build: &'static str,
}

/// 产品名与版本。G1 阶段取 crate 版本，G4 由构建脚本注入完整版本号。
pub fn app_meta() -> AppMeta {
    AppMeta {
        name: "Longrel",
        version: env!("CARGO_PKG_VERSION"),
        build: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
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

/// G8：组件版本清单路径（随更新发布，can be overwritten by updater）。
pub fn component_manifest_path() -> PathBuf {
    config_dir().join("component-manifest.json")
}

/// G8：组件发布资产的暂存目录（下载后的 exe/zip 放这里，验签后替换）。
pub fn component_staging_dir() -> PathBuf {
    config_dir().join("updates")
}

/// G8：配置备份目录（升级前备份，失败可回滚）。
pub fn config_backup_dir() -> PathBuf {
    config_dir().join("backups")
}

/// G8：第三方声明目录。MSI 把 licenses 装到安装目录，开发态回退到 config_dir。
pub fn notices_dir() -> PathBuf {
    let install = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("licenses")))
        .filter(|p| p.is_dir());
    install.unwrap_or_else(|| config_dir().join("licenses"))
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
        assert_eq!(managed_processes(), &["bridge", "deskflow", "rustdesk"]);
    }
}
