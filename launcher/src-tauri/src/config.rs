//! G2 配置持久化。
//!
//! 配置文件 `%APPDATA%\Longrel\config.json`（见 `crate::config_path`）。
//! 字段与 UI 的 `longrel.*` localStorage key 一一对应：
//!   role → longrel.role, autostart → longrel.autostart,
//!   start_minimized → longrel.startMinimized,
//!   no_unmount_confirm → longrel.appmap.noUnmountConfirm,
//!   hotkeys → longrel.hotkeys。
//! 密码不明文：由 `crypto` 模块加密后写入 `password_encrypted`（base64 DPAPI blob）。

use kvm_handoff::{SeatSnapshot, SeatTable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 座位表条目的持久化形态（与 SeatSnapshot 对应）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatEntry {
    pub seat: u8,
    #[serde(rename = "device_id")]
    pub device_id: String,
    pub name: String,
    pub connected: bool,
}

/// 配置文件根结构。`#[serde(default)]` 保证旧配置缺字段时用默认值补齐。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 角色：controller（控制端）/ controlled（被控端）。对应 longrel.role。
    pub role: String,
    /// 对端地址（纯 IP 或 host，不含端口）。控制端必填，被控端忽略。G3 编排消费。
    #[serde(default)]
    pub peer_address: String,
    /// 座位上限（含本机），第一版 3，后续可改。
    pub seat_limit: usize,
    /// 热键映射，对应 longrel.hotkeys。键如 switch / seat_1 / seat_2。
    pub hotkeys: BTreeMap<String, String>,
    /// 开机自启，对应 longrel.autostart。
    pub autostart: bool,
    /// 启动收进托盘，对应 longrel.startMinimized。
    pub start_minimized: bool,
    /// 取消挂载前不再询问，对应 longrel.appmap.noUnmountConfirm。
    pub no_unmount_confirm: bool,
    /// 仅启动画面通道（只起 kvm-bridge，不起 Deskflow/RustDesk）。
    /// 用于应用映射联调，或本机只想要 B 端渲染的场景。老配置缺这一项时为 false。
    #[serde(default)]
    pub mapping_only: bool,
    /// 跨机 LAN 准入：被控端开启后 kvm-bridge 的控制口/帧口/渲染口
    /// 三口均绑 0.0.0.0，接受同一局域网内其他机器连入；通道无鉴权，
    /// 仅限私网准入（不要在不可信网络开启）。仅 role=controlled 时生效，
    /// 控制端即使置 true 也不会监听。默认 false = 安全侧，旧配置缺字段不报错。
    #[serde(default)]
    pub lan_control: bool,
    /// 已挂载应用的强调色（`#rrggbb`）。空串 = 跟随产品主色。
    /// 独立于全局主色，只作用于应用映射面板的挂载行与画面边框，
    /// 避免为了改这一处把整站按钮颜色一起换掉。
    #[serde(default)]
    pub mapped_accent: String,
    /// 座位表（被控端绑定），G2 接线 D13。
    pub seats: Vec<SeatEntry>,
    /// DPAPI 加密后的密码 blob（base64），**绝不明文**。
    #[serde(rename = "passwordEncrypted")]
    pub password: Option<String>,
    /// 版本清单（G8 预留）：组件名 → 期望版本号。
    pub components: BTreeMap<String, String>,
    /// 配置格式版本，升级迁移用。
    pub schema_version: u32,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut hotkeys = BTreeMap::new();
        hotkeys.insert("switch".into(), "Ctrl+Alt+Scroll".into());
        hotkeys.insert("seat_0".into(), "Ctrl+Alt+0".into());
        hotkeys.insert("seat_1".into(), "Ctrl+Alt+1".into());
        hotkeys.insert("seat_2".into(), "Ctrl+Alt+2".into());
        Self {
            role: "controller".into(),
            peer_address: String::new(),
            seat_limit: kvm_handoff::DEFAULT_SEAT_LIMIT,
            hotkeys,
            autostart: true,
            start_minimized: true,
            no_unmount_confirm: true,
            mapping_only: false,
            lan_control: false,
            mapped_accent: String::new(),
            seats: Vec::new(),
            password: None,
            components: BTreeMap::new(),
            schema_version: 1,
        }
    }
}

/// 校验并规范化挂载强调色：只接受 `#rrggbb` / `rrggbb`，其余一律视为未设置（空串）。
///
/// 为什么必须校验而不是直接透传：这个值最终会被写进 `style.setProperty`，
/// 不校验就等于允许配置文件往页面里注入任意 CSS。
pub fn normalize_accent(raw: &str) -> String {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{}", hex.to_ascii_lowercase())
    } else {
        String::new()
    }
}

/// 设置挂载强调色并返回实际生效值（空串 = 跟随主色）。
///
/// 单独做成函数而不是让 UI 拼整个 config：设置页改色是"即时生效"的操作，
/// 走一次独立写盘路径才不会依赖用户点「保存设置」（真机上就是这个坑：
/// 用户选了颜色没点保存，配置里一直是空串，颜色当然不变）。
pub fn set_accent(config: &mut AppConfig, raw: &str) -> String {
    let hex = normalize_accent(raw);
    config.mapped_accent = hex.clone();
    hex
}

/// 序列化配置为 JSON（pretty，便于人工编辑与排查）。
pub fn config_to_json(config: &AppConfig) -> serde_json::Result<String> {
    serde_json::to_string_pretty(config)
}

pub fn config_from_json(json: &str) -> serde_json::Result<AppConfig> {
    serde_json::from_str(json)
}

/// SeatTable → 配置条目。
pub fn seats_to_config(table: &SeatTable) -> Vec<SeatEntry> {
    table
        .export()
        .into_iter()
        .map(|s: SeatSnapshot| SeatEntry {
            seat: s.seat,
            device_id: s.device_id,
            name: s.name,
            connected: s.connected,
        })
        .collect()
}

/// 配置条目 → SeatTable（恢复到给定 table，保留其 limit）。
pub fn seats_from_config(entries: &[SeatEntry], table: &mut SeatTable) {
    let snapshot: Vec<SeatSnapshot> = entries
        .iter()
        .map(|e| SeatSnapshot {
            seat: e.seat,
            device_id: e.device_id.clone(),
            name: e.name.clone(),
            connected: e.connected,
        })
        .collect();
    table.restore(&snapshot);
}

/// bridge `--seats` 参数消费的座位表文件格式（与 bridge::seats::SeatBootstrap 同形）。
#[derive(Debug, Serialize)]
struct SeatBootstrapFile<'a> {
    seat_limit: usize,
    seats: &'a [SeatEntry],
}

/// `%APPDATA%\Longrel\seats.json`。
pub fn seats_file_path() -> std::path::PathBuf {
    crate::config_dir().join("seats.json")
}

/// 原子写座位表文件，供 bridge 启动时恢复绑定。
pub fn write_seats_file(path: &std::path::Path, config: &AppConfig) -> std::io::Result<()> {
    let payload = SeatBootstrapFile {
        seat_limit: config.seat_limit,
        seats: &config.seats,
    };
    let text = serde_json::to_string_pretty(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// 从磁盘加载配置。文件不存在或损坏时返回默认值（不抛错）。
pub fn load_config(path: &std::path::Path) -> AppConfig {
    match std::fs::read_to_string(path) {
        Ok(json) => config_from_json(&json).unwrap_or_default(),
        Err(_) => AppConfig::default(),
    }
}

/// 原子写配置：先写临时文件再 rename，避免中断导致配置损坏。
/// 返回 Err 时不保留临时文件。
pub fn save_config(path: &std::path::Path, config: &AppConfig) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = config_to_json(config)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json.as_bytes())?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// 设置密码：加密后写入配置（不明文）。
pub fn set_password(config: &mut AppConfig, plain: &str) -> Result<(), String> {
    let protected = crate::crypto::protect(plain)?;
    config.password = Some(crate::crypto::to_base64(&protected.blob));
    Ok(())
}

/// 读取密码：解密配置中的 blob。无密码返回 None。
pub fn get_password(config: &AppConfig) -> Result<Option<String>, String> {
    match &config.password {
        None => Ok(None),
        Some(b64) => {
            let bytes = crate::crypto::from_base64(b64)?;
            let blob = crate::crypto::ProtectedBlob {
                blob: bytes,
                scheme: if cfg!(windows) {
                    "dpapi-user"
                } else {
                    "reversible-test"
                },
            };
            Ok(Some(crate::crypto::unprotect(&blob)?))
        }
    }
}
