//! G8 多组件协同更新：版本清单、升级/回滚计划、配置迁移、哈希校验与合规自检。
//!
//! 纯逻辑模块，不依赖 Tauri，便于单测。职责边界：
//! - 本模块只产出「要做什么」的计划与文件级原子操作；
//! - 进程停/启由 Tauri 命令层调用 supervisor 完成（停 bridge→deskflow→rustdesk，启按 G3 顺序）；
//! - 启动器自身的下载/验签/安装归 G7（tauri-plugin-updater），这里只管其余组件。
//!
//! 安全原则：fail-closed。校验失败、版本冲突、缺少哈希一律拒绝替换或记为 blocker。

use crate::config::AppConfig;
use crate::updater::is_newer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// RustDesk 锁定版本。C15 直连只在这个版本验证过，改版本必须先重跑 C15。
pub const RUSTDESK_LOCKED_VERSION: &str = "1.5.3";
/// 组件名：与 orchestrator::Component 对应，另加 launcher（由 G7 管）。
pub const COMPONENT_LAUNCHER: &str = "launcher";
pub const COMPONENT_RUSTDESK: &str = "rustdesk";
pub const COMPONENT_DESKFLOW: &str = "deskflow";
pub const COMPONENT_BRIDGE: &str = "bridge";
pub const COMPONENT_HANDOFF: &str = "handoff";
/// 当前版本清单格式版本。
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// 源码与许可证信息（GPL 合规必需）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentSource {
    /// 上游仓库 URL（GPL 要求可访问）。
    pub repo: String,
    /// 精确 commit，不用浮动 tag。
    pub commit: String,
    /// 本项目的 patch 文件相对路径（修改过的组件必填）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    /// SPDX 许可证标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

/// 清单中单个组件的期望版本与校验信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComponentEntry {
    pub version: String,
    /// 发布资产文件名（相对下载目录）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// 资产 SHA-256（小写十六进制）。Deskflow 本地重编产物必填。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// 是否允许自动版本切换。RustDesk 默认 false（锁定）。
    pub auto_update: bool,
    /// C15 直连验证是否已在目标版本上通过（RustDesk 升级前置门）。
    pub direct_connect_verified: bool,
    /// GPL 组件的源码/许可证信息。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ComponentSource>,
}

impl Default for ComponentEntry {
    fn default() -> Self {
        Self {
            version: String::new(),
            asset: None,
            sha256: None,
            auto_update: false,
            direct_connect_verified: false,
            source: None,
        }
    }
}

/// `component-manifest.json`：随发布产物托管的组件版本清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComponentManifest {
    pub schema_version: u32,
    /// 产品发布版本（与启动器 crate 版本一致）。
    pub release: String,
    /// 组件名 → 条目。
    pub components: BTreeMap<String, ComponentEntry>,
    /// 随包 GPL 声明文件名（相对 notices 目录）。
    #[serde(default)]
    pub notices: Vec<String>,
}

impl Default for ComponentManifest {
    fn default() -> Self {
        Self {
            schema_version: MANIFEST_SCHEMA_VERSION,
            release: String::new(),
            components: BTreeMap::new(),
            notices: Vec::new(),
        }
    }
}

/// 解析清单。空版本/空组件集视为无效（fail-closed）。
pub fn parse_manifest(text: &str) -> Result<ComponentManifest, String> {
    let manifest: ComponentManifest =
        serde_json::from_str(text).map_err(|e| format!("组件清单格式错误：{}", e))?;
    if manifest.release.trim().is_empty() {
        return Err("组件清单缺少 release".to_string());
    }
    if manifest.components.is_empty() {
        return Err("组件清单缺少 components".to_string());
    }
    for (name, entry) in &manifest.components {
        if entry.version.trim().is_empty() {
            return Err(format!("组件 {} 缺少 version", name));
        }
    }
    Ok(manifest)
}

pub fn serialize_manifest(manifest: &ComponentManifest) -> Result<String, String> {
    serde_json::to_string_pretty(manifest).map_err(|e| format!("组件清单序列化失败：{}", e))
}

/// 从 AppConfig.components（name → version）构造当前安装版本快照。
/// 未记录的组件用空串表示"未安装"。
pub fn current_versions(config: &AppConfig) -> BTreeMap<String, String> {
    config.components.clone()
}

/// 动作类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ActionKind {
    Upgrade,
    /// 版本相同但资产需要重新校验/替换（Deskflow 重编产物）。
    Reinstall,
    /// 回滚到备份版本（允许降级）。
    Rollback,
}

/// 单个组件的替换动作。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentAction {
    pub component: String,
    pub from: String,
    pub to: String,
    pub kind: ActionKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// 被跳过的组件及原因（供 UI 明示，避免"悄悄没升级"）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedComponent {
    pub component: String,
    pub current: String,
    pub desired: String,
    pub reason: String,
}

/// 升级计划。blockers 非空时 ready=false，禁止执行任何替换。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdatePlan {
    pub actions: Vec<ComponentAction>,
    pub skipped: Vec<SkippedComponent>,
    pub warnings: Vec<String>,
    pub blockers: Vec<String>,
    pub ready: bool,
}

/// 构建升级计划。
///
/// - `current`：name → 当前版本（来自 config.components）。
/// - `desired`：目标清单。
/// - `c15_verified`：是否已在新 RustDesk 上重跑 C15 直连验证。
///
/// RustDesk 策略：清单版本必须与 `RUSTDESK_LOCKED_VERSION` 一致，否则 blocker；
/// 版本切换必须 `auto_update && c15_verified`，否则跳过并说明原因。
/// SHA-256 策略：所有需要替换的组件必须有 SHA-256，否则 blocker（无校验不替换）。
/// Deskflow 作为本地重编产物另在 `missing_source_info` 中强制校验占位符。
pub fn build_update_plan(
    current: &BTreeMap<String, String>,
    desired: &ComponentManifest,
    c15_verified: bool,
) -> UpdatePlan {
    let mut actions = Vec::new();
    let mut skipped = Vec::new();
    let warnings = Vec::new();
    let mut blockers = Vec::new();

    for (name, entry) in &desired.components {
        let cur = current.get(name).cloned().unwrap_or_default();

        if name == COMPONENT_RUSTDESK {
            if entry.version != RUSTDESK_LOCKED_VERSION {
                blockers.push(format!(
                    "清单 RustDesk 版本 {} 与锁定版本 {} 不一致：请先在目标版本重跑 C15 直连验证，再更新锁定版本",
                    entry.version, RUSTDESK_LOCKED_VERSION
                ));
                continue;
            }
            if cur == entry.version {
                continue;
            }
            if cur.is_empty() {
                skipped.push(SkippedComponent {
                    component: name.clone(),
                    current: cur,
                    desired: entry.version.clone(),
                    reason: "RustDesk 首次安装由 MSI 完成，不在协同更新范围".to_string(),
                });
                continue;
            }
            if !entry.auto_update {
                skipped.push(SkippedComponent {
                    component: name.clone(),
                    current: cur,
                    desired: entry.version.clone(),
                    reason: "RustDesk 默认锁定，不跟随官方升级（配置格式变化会导致直连失效）"
                        .to_string(),
                });
                continue;
            }
            if !c15_verified {
                blockers.push(format!(
                    "RustDesk {} → {} 需要 C15 直连验证通过；未提供验证结果，拒绝替换",
                    cur, entry.version
                ));
                continue;
            }
            actions.push(ComponentAction {
                component: name.clone(),
                from: cur,
                to: entry.version.clone(),
                kind: ActionKind::Upgrade,
                asset: entry.asset.clone(),
                sha256: entry.sha256.clone(),
            });
            continue;
        }

        if cur == entry.version {
            // 版本相同：Deskflow 只有 c15 无关；无需动作，减少无谓替换。
            continue;
        }

        if !cur.is_empty() && is_newer(&cur, &entry.version) {
            skipped.push(SkippedComponent {
                component: name.clone(),
                current: cur,
                desired: entry.version.clone(),
                reason: "目标版本低于当前版本，拒绝降级（回滚请用显式回滚流程）".to_string(),
            });
            continue;
        }

        if name == COMPONENT_DESKFLOW && entry.sha256.is_none() {
            blockers.push("Deskflow 是本地重编产物，清单缺少 SHA-256，拒绝无校验替换".to_string());
            continue;
        }
        if entry.sha256.is_none() {
            blockers.push(format!("组件 {} 未提供 SHA-256，拒绝无校验替换", name));
            continue;
        }

        let kind = if cur.is_empty() {
            ActionKind::Reinstall
        } else {
            ActionKind::Upgrade
        };
        actions.push(ComponentAction {
            component: name.clone(),
            from: cur,
            to: entry.version.clone(),
            kind,
            asset: entry.asset.clone(),
            sha256: entry.sha256.clone(),
        });
    }

    UpdatePlan {
        ready: blockers.is_empty(),
        actions,
        skipped,
        warnings,
        blockers,
    }
}

/// 从备份版本清单生成回滚计划。回滚允许降级（回到已验证版本）。
pub fn build_rollback_plan(
    current: &BTreeMap<String, String>,
    backup: &ComponentManifest,
) -> UpdatePlan {
    let mut actions = Vec::new();
    let mut skipped = Vec::new();
    let mut blockers = Vec::new();

    for (name, entry) in &backup.components {
        let cur = current.get(name).cloned().unwrap_or_default();
        if cur == entry.version {
            continue;
        }
        if cur.is_empty() {
            skipped.push(SkippedComponent {
                component: name.clone(),
                current: cur,
                desired: entry.version.clone(),
                reason: "当前未安装该组件，回滚无意义".to_string(),
            });
            continue;
        }
        if name == COMPONENT_DESKFLOW && entry.sha256.is_none() {
            blockers.push("回滚版 Deskflow 缺少 SHA-256，拒绝无校验替换".to_string());
            continue;
        }
        actions.push(ComponentAction {
            component: name.clone(),
            from: cur,
            to: entry.version.clone(),
            kind: ActionKind::Rollback,
            asset: entry.asset.clone(),
            sha256: entry.sha256.clone(),
        });
    }

    UpdatePlan {
        ready: blockers.is_empty(),
        actions,
        skipped,
        warnings: Vec::new(),
        blockers,
    }
}

/// 停止顺序 = G3 启动顺序的反序：rustdesk → deskflow → bridge。
/// 先断画面，再断热键，最后断仲裁，避免替换时半截状态。
pub fn shutdown_order() -> Vec<&'static str> {
    let mut order: Vec<&'static str> = crate::managed_processes().to_vec();
    order.reverse();
    order
}

/// 重启顺序 = G3 启动顺序：bridge → deskflow → rustdesk。
pub fn restart_order() -> Vec<&'static str> {
    crate::managed_processes().to_vec()
}

/// 计算文件 SHA-256（小写十六进制）。
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("无法读取 {}：{}", path.display(), e))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .map_err(|e| format!("计算 {} 哈希失败：{}", path.display(), e))?;
    Ok(hex::encode(hasher.finalize()))
}

/// 校验文件 SHA-256，大小写不敏感。
pub fn check_file_hash(path: &Path, expected: &str) -> Result<(), String> {
    let expected = expected.trim();
    if is_placeholder(expected) {
        return Err(format!(
            "{} 的期望哈希是占位符，拒绝替换（请填实际 SHA-256）",
            path.display()
        ));
    }
    let actual = sha256_file(path)?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(format!(
            "{} 哈希不匹配：期望 {}，实际 {}",
            path.display(),
            expected,
            actual
        ));
    }
    Ok(())
}

/// 旧二进制的备份路径（保留供人工回退）。
pub fn backup_binary_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!("{}.old", name))
}

/// 用源资产原子替换目标二进制；可选校验源资产 SHA-256。
/// 原文件改名为 `.old` 保留；替换失败会还原，不留半截状态。
pub fn replace_binary(
    source: &Path,
    dest: &Path,
    expected_sha256: Option<&str>,
) -> Result<(), String> {
    if !source.is_file() {
        return Err(format!("更新资产不存在：{}", source.display()));
    }
    if let Some(expected) = expected_sha256 {
        check_file_hash(source, expected)?;
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建 {} 目录失败：{}", dest.display(), e))?;
    }

    let tmp = dest.with_extension("new");
    let backup = backup_binary_path(dest);
    let _ = fs::remove_file(&tmp);
    fs::copy(source, &tmp).map_err(|e| format!("复制更新资产失败：{}", e))?;

    if backup.exists() {
        fs::remove_file(&backup).map_err(|e| format!("清理旧备份失败：{}", e))?;
    }
    let had_old = dest.exists();
    if had_old {
        fs::rename(dest, &backup).map_err(|e| format!("备份现有二进制失败：{}", e))?;
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        // 尝试还原现场；即便还原失败也要把错误报出去
        if had_old && backup.exists() {
            let _ = fs::rename(&backup, dest);
        }
        let _ = fs::remove_file(&tmp);
        return Err(format!("替换二进制失败：{}", e));
    }
    Ok(())
}

/// 从 `.old` 备份还原二进制（失败时保留备份文件）。
pub fn restore_binary(backup: &Path, dest: &Path) -> Result<(), String> {
    if !backup.is_file() {
        return Err(format!("备份二进制不存在：{}", backup.display()));
    }
    let tmp = dest.with_extension("new");
    let _ = fs::remove_file(&tmp);
    fs::copy(backup, &tmp).map_err(|e| format!("复制备份失败：{}", e))?;
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("还原二进制失败：{}", e));
    }
    Ok(())
}

/// 备份文件名：config.<version>.<unix_secs>.json.bak。版本号做字符净化，防目录穿越。
pub fn backup_file_name(version: &str, unix_secs: u64) -> String {
    let safe: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("config.{}.{}.json.bak", safe, unix_secs)
}

/// 升级前备份 config.json 到 backup_dir，保留用户 IP/密码/热键/座位表原样。
pub fn backup_config(
    config_path: &Path,
    backup_dir: &Path,
    version: &str,
    unix_secs: u64,
) -> Result<PathBuf, String> {
    let bytes = fs::read(config_path).map_err(|e| format!("读取配置失败：{}", e))?;
    fs::create_dir_all(backup_dir).map_err(|e| format!("创建配置备份目录失败：{}", e))?;
    let dest = backup_dir.join(backup_file_name(version, unix_secs));
    let tmp = dest.with_extension("tmp");
    fs::write(&tmp, &bytes).map_err(|e| format!("写配置备份失败：{}", e))?;
    if let Err(e) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("保存配置备份失败：{}", e));
    }
    Ok(dest)
}

/// 从备份恢复 config.json（回滚用）。
pub fn restore_config(backup_path: &Path, config_path: &Path) -> Result<(), String> {
    let bytes = fs::read(backup_path).map_err(|e| format!("读取配置备份失败：{}", e))?;
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{}", e))?;
    }
    let tmp = config_path.with_extension("json.tmp");
    fs::write(&tmp, &bytes).map_err(|e| format!("写回滚配置失败：{}", e))?;
    if let Err(e) = fs::rename(&tmp, config_path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("恢复配置失败：{}", e));
    }
    Ok(())
}

/// 列出配置备份（按修改时间倒序），供 UI 选择回滚点。
pub fn list_backups(backup_dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !backup_dir.exists() {
        return Ok(Vec::new());
    }
    let mut files: Vec<PathBuf> = fs::read_dir(backup_dir)
        .map_err(|e| format!("读取备份目录失败：{}", e))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.ends_with(".json.bak"))
                .unwrap_or(false)
        })
        .collect();
    files.sort_by_key(|p| {
        fs::metadata(p)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH)
    });
    files.reverse();
    Ok(files)
}

/// 配置迁移：用户数据字段一律以当前配置为准，绝不被新版本默认值覆盖；
/// 只有版本清单与 schema_version 来自新版本。
pub fn migrate_config(current: &AppConfig, incoming: &AppConfig) -> AppConfig {
    AppConfig {
        role: current.role.clone(),
        peer_address: current.peer_address.clone(),
        seat_limit: current.seat_limit,
        hotkeys: current.hotkeys.clone(),
        autostart: current.autostart,
        start_minimized: current.start_minimized,
        no_unmount_confirm: current.no_unmount_confirm,
        mapping_only: current.mapping_only,
        lan_control: current.lan_control,
        seats: current.seats.clone(),
        password: current.password.clone(),
        components: incoming.components.clone(),
        schema_version: incoming.schema_version,
        rustdesk_path: current.rustdesk_path.clone(),
    }
}

/// 规范化路径用于比较（Windows 大小写不敏感，去掉尾部斜杠）。
fn normalize_path(path: &Path) -> String {
    let s = path.to_string_lossy().to_lowercase();
    s.trim_end_matches(['/', '\\']).to_string()
}

/// 非 Longrel 管理的 RustDesk 安装（可能是用户自装的官方版）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RustdeskConflict {
    pub path: PathBuf,
    pub reason: String,
}

/// 冲突检测：候选位置有 rustdesk.exe、且不在受管目录集合内 → 提示，不静默覆盖。
/// 受管目录由 MSI/安装包填充，避免把我们自己静默安装的 RustDesk 误报为官方版。
pub fn detect_unmanaged_rustdesk(
    candidates: &[PathBuf],
    managed_dirs: &[PathBuf],
) -> Vec<RustdeskConflict> {
    let managed: BTreeSet<String> = managed_dirs.iter().map(|p| normalize_path(p)).collect();
    let mut conflicts = Vec::new();
    for dir in candidates {
        if !dir.join("rustdesk.exe").is_file() {
            continue;
        }
        if managed.contains(&normalize_path(dir)) {
            continue;
        }
        conflicts.push(RustdeskConflict {
            path: dir.clone(),
            reason: "检测到非 Longrel 管理的 RustDesk 安装，更新不会覆盖它；如需统一版本请先卸载官方版并重装 Longrel".to_string(),
        });
    }
    conflicts
}

/// 发版前必须随包提供的声明文件。
pub const REQUIRED_NOTICES: &[&str] = &[
    "README.md",
    "CHECKLIST.md",
    "RustDesk-AGPL-3.0.txt",
    "Deskflow-GPL-2.0.txt",
    "Deskflow-OpenSSL-Exception.txt",
    "Longrel-MIT.txt",
];

/// GPL 合规自检：返回缺失的声明文件名（空 = 通过）。
pub fn missing_notices(notices_dir: &Path) -> Result<Vec<String>, String> {
    if !notices_dir.is_dir() {
        return Err(format!("声明目录不存在：{}", notices_dir.display()));
    }
    let mut required: Vec<String> = REQUIRED_NOTICES.iter().map(|s| s.to_string()).collect();
    if let Ok(entries) = fs::read_dir(notices_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            required.retain(|r| r != &name);
        }
    }
    required.sort();
    Ok(required)
}

fn is_placeholder(value: &str) -> bool {
    let v = value.trim().to_ascii_uppercase();
    v.is_empty() || v.contains("PLACEHOLDER") || v.contains("FILL_ACTUAL") || v == "TBD"
}

/// GPL 合规自检：清单中的 GPL 组件（RustDesk/Deskflow）必须有精确 commit；
/// 修改过的 Deskflow 必须额外声明 patch 文件位置。自研 MIT 组件不强制。
/// 占位符 hash/commit 视同缺失，防止带模板清单发版。
pub fn missing_source_info(manifest: &ComponentManifest) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, entry) in &manifest.components {
        if name != COMPONENT_RUSTDESK && name != COMPONENT_DESKFLOW {
            continue;
        }
        let source = match &entry.source {
            Some(s) => s,
            None => {
                problems.push(format!("GPL 组件 {} 缺少源码/许可证声明", name));
                continue;
            }
        };
        if source.repo.trim().is_empty() || is_placeholder(&source.commit) {
            problems.push(format!(
                "组件 {} 的源码声明缺少 repo 或精确 commit（占位符不算）",
                name
            ));
        }
        if entry.sha256.as_deref().map(is_placeholder).unwrap_or(false) {
            problems.push(format!("组件 {} 的 sha256 仍是占位符，拒绝发版", name));
        }
        if source.license.as_deref().unwrap_or("").trim().is_empty() {
            problems.push(format!("组件 {} 的源码声明缺少 SPDX 许可证", name));
        }
        if name == COMPONENT_DESKFLOW && source.patch.as_deref().unwrap_or("").trim().is_empty() {
            problems.push("Deskflow 是修改后重编产物，必须声明 patch 文件位置".to_string());
        }
    }
    problems
}
