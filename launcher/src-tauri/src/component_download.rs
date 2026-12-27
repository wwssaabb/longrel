//! G8 扩展：组件发布资产下载（纯逻辑，不依赖 Tauri / HTTP 客户端）。
//!
//! 职责边界：
//! - 本模块根据版本清单生成下载计划、校验文件名、验证字节哈希并原子落盘到 staging；
//! - HTTP 拉取由 Tauri 命令层用 reqwest 完成，只把字节交给本模块，避免纯逻辑依赖网络栈；
//! - fail-closed：清单缺 sha256、文件名不合法、哈希不符一律拒绝，不落盘。

use crate::component_updater::{
    sha256_file, ComponentManifest, COMPONENT_LAUNCHER, COMPONENT_RUSTDESK,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

/// 单个组件的下载任务。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadTask {
    pub component: String,
    pub asset: String,
    pub url: String,
    pub expected_sha256: String,
    pub dest: PathBuf,
}

/// 校验资产文件名：只允许 `[A-Za-z0-9._-]`，拒绝路径穿越与空名（fail-closed）。
pub fn validate_asset_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("资产文件名为空".to_string());
    }
    if name == "." || name == ".." {
        return Err(format!("非法资产文件名：{}", name));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    {
        return Err(format!("资产文件名含非法字符：{}", name));
    }
    Ok(())
}

/// 生成下载 URL：`<base>/<asset>`（去掉 base 末尾斜杠）。
pub fn asset_url(base: &str, asset: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), asset)
}

/// 字节哈希校验（小写十六进制），用于下载后、落盘前校验。
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

/// 已暂存资产是否有效：文件存在且哈希与清单一致。
pub fn is_asset_cached(dest: &Path, expected: &str) -> bool {
    dest.is_file() && sha256_file(dest).map(|h| h == expected).unwrap_or(false)
}

/// 生成下载计划：只为「有 asset + 有 sha256」的组件生成任务。
/// launcher 归 G7、rustdesk 锁定官方版不走这里；已在 staging 且哈希正确的跳过。
pub fn build_download_plan(
    manifest: &ComponentManifest,
    base_url: &str,
    staging_dir: &Path,
) -> Result<Vec<DownloadTask>, String> {
    if base_url.trim().is_empty() {
        return Err("下载 base URL 为空，拒绝生成下载计划".to_string());
    }
    let mut tasks = Vec::new();
    for (name, entry) in &manifest.components {
        if name == COMPONENT_LAUNCHER || name == COMPONENT_RUSTDESK {
            continue;
        }
        let (Some(asset), Some(expected)) = (&entry.asset, &entry.sha256) else {
            continue;
        };
        validate_asset_name(asset)?;
        let dest = staging_dir.join(asset);
        if is_asset_cached(&dest, expected) {
            continue;
        }
        tasks.push(DownloadTask {
            component: name.clone(),
            asset: asset.clone(),
            url: asset_url(base_url, asset),
            expected_sha256: expected.clone(),
            dest,
        });
    }
    Ok(tasks)
}

/// 校验下载字节并原子落盘到 staging。哈希不符时拒绝写入，返回错误。
/// 用临时文件 + rename，避免半截文件被当成有效资产。
pub fn save_downloaded_asset(task: &DownloadTask, data: &[u8]) -> Result<(), String> {
    let actual = sha256_bytes(data);
    if actual != task.expected_sha256 {
        return Err(format!(
            "组件 {} 资产 {} 哈希不符：期望 {}，实际 {}，拒绝落盘",
            task.component, task.asset, task.expected_sha256, actual
        ));
    }
    if let Some(parent) = task.dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建 staging 目录 {} 失败：{}", parent.display(), e))?;
    }
    let tmp = task.dest.with_file_name(format!("{}.part", task.asset));
    fs::write(&tmp, data).map_err(|e| format!("写入临时文件 {} 失败：{}", tmp.display(), e))?;
    if task.dest.exists() {
        fs::remove_file(&task.dest)
            .map_err(|e| format!("删除旧资产 {} 失败：{}", task.dest.display(), e))?;
    }
    fs::rename(&tmp, &task.dest)
        .map_err(|e| format!("原子改名到 {} 失败：{}", task.dest.display(), e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use super::*;
    use crate::component_updater::{ComponentEntry, ComponentManifest};
    use std::collections::BTreeMap;

    fn manifest_with(entries: Vec<(&str, Option<&str>, Option<&str>)>) -> ComponentManifest {
        let mut components = BTreeMap::new();
        for (name, asset, sha) in entries {
            let mut e = ComponentEntry::default();
            e.version = "1.0.0".to_string();
            e.asset = asset.map(str::to_string);
            e.sha256 = sha.map(str::to_string);
            components.insert(name.to_string(), e);
        }
        ComponentManifest {
            schema_version: 1,
            release: "0.1.1".to_string(),
            components,
            notices: Vec::new(),
        }
    }

    #[test]
    fn validates_asset_name() {
        assert!(validate_asset_name("deskflow-core.exe").is_ok());
        assert!(validate_asset_name("kvm_bridge-1.0.exe").is_ok());
        assert!(validate_asset_name("../evil.exe").is_err());
        assert!(validate_asset_name("a/b.exe").is_err());
        assert!(validate_asset_name("").is_err());
        assert!(validate_asset_name("..").is_err());
    }

    #[test]
    fn builds_url_trimming_slash() {
        assert_eq!(
            asset_url("https://example.com/releases/download/v1/", "a.exe"),
            "https://example.com/releases/download/v1/a.exe"
        );
    }

    #[test]
    fn plan_skips_launcher_and_rustdesk() {
        let m = manifest_with(vec![
            ("launcher", Some("a.exe"), Some("abc")),
            ("rustdesk", Some("b.exe"), Some("def")),
            ("bridge", Some("kvm-bridge.exe"), Some("deadbeef")),
        ]);
        let dir = std::env::temp_dir().join("longrel-dl-test-skip");
        let tasks = build_download_plan(&m, "https://x/releases", &dir).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].component, "bridge");
        assert_eq!(tasks[0].url, "https://x/releases/kvm-bridge.exe");
    }

    #[test]
    fn plan_skips_cached_and_valid_asset() {
        let dir = std::env::temp_dir().join("longrel-dl-test-cached");
        fs::create_dir_all(&dir).unwrap();
        let data = b"cached asset content";
        let hash = sha256_bytes(data);
        fs::write(dir.join("a.exe"), data).unwrap();
        let m = manifest_with(vec![("bridge", Some("a.exe"), Some(&hash))]);
        let tasks = build_download_plan(&m, "https://x", &dir).unwrap();
        assert!(tasks.is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn plan_includes_cached_but_wrong_hash() {
        let dir = std::env::temp_dir().join("longrel-dl-test-stale");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.exe"), b"old").unwrap();
        let m = manifest_with(vec![("bridge", Some("a.exe"), Some("wronghash"))]);
        let tasks = build_download_plan(&m, "https://x", &dir).unwrap();
        assert_eq!(tasks.len(), 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_empty_base_url() {
        let m = manifest_with(vec![("bridge", Some("a.exe"), Some("abc"))]);
        assert!(build_download_plan(&m, "", Path::new("/tmp")).is_err());
    }

    #[test]
    fn save_rejects_hash_mismatch_without_writing() {
        let dir = std::env::temp_dir().join("longrel-dl-test-badhash");
        let task = DownloadTask {
            component: "bridge".to_string(),
            asset: "a.exe".to_string(),
            url: "https://x/a.exe".to_string(),
            expected_sha256: "0000".to_string(),
            dest: dir.join("a.exe"),
        };
        assert!(save_downloaded_asset(&task, b"data").is_err());
        assert!(!task.dest.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_writes_asset_when_hash_matches() {
        let dir = std::env::temp_dir().join("longrel-dl-test-ok");
        let data = b"verified asset";
        let hash = sha256_bytes(data);
        let task = DownloadTask {
            component: "bridge".to_string(),
            asset: "a.exe".to_string(),
            url: "https://x/a.exe".to_string(),
            expected_sha256: hash,
            dest: dir.join("a.exe"),
        };
        save_downloaded_asset(&task, data).unwrap();
        assert_eq!(fs::read(&task.dest).unwrap(), data);
        assert!(
            !dir.join("a.exe.part").exists(),
            "临时文件改名为正式文件后不应残留"
        );
        assert!(
            !dir.join("a.a.exe.part").exists(),
            "P2-34：临时文件名不能是 with_extension 拼出的 a.a.exe.part 怪异形态"
        );
        fs::remove_dir_all(&dir).ok();
    }
}
