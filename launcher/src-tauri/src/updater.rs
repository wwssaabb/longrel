//! G7 自更新：更新清单解析、版本比较、minisign/Ed25519 验签。
//!
//! 更新下载与安装交给 `tauri-plugin-updater`（它自己也强制验签）；
//! 这里的纯逻辑用于：CI 生成 manifest、启动前校验公钥配置、
//! 以及独立验证下载文件（双重验签，防止插件配置被意外关闭）。
//!
//! 验收：无签名/错误公钥的更新包必须被拒绝（fail-closed）。

use minisign::{verify, PublicKey, SignatureBox};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::Cursor;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAsset {
    pub url: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default, rename = "pub_date")]
    pub pub_date: Option<String>,
    pub platforms: BTreeMap<String, UpdateAsset>,
}

/// Tauri updater 的 Windows target 名。
pub const WINDOWS_TARGET: &str = "windows-x86_64";

pub fn parse_manifest(text: &str) -> Result<UpdateManifest, String> {
    let manifest: UpdateManifest =
        serde_json::from_str(text).map_err(|e| format!("更新清单格式错误：{}", e))?;
    if manifest.version.trim().is_empty() {
        return Err("更新清单缺少 version".to_string());
    }
    if manifest.platforms.is_empty() {
        return Err("更新清单缺少 platforms".to_string());
    }
    Ok(manifest)
}

pub fn select_asset<'a>(manifest: &'a UpdateManifest, target: &str) -> Option<&'a UpdateAsset> {
    manifest.platforms.get(target)
}

fn numeric_parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(|c: char| c == 'v' || c == 'V')
        .split(|c: char| c == '.' || c == '-' || c == '+')
        .filter_map(|p| p.parse::<u64>().ok())
        .collect()
}

pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let left = numeric_parts(a);
    let right = numeric_parts(b);
    let n = left.len().max(right.len());
    for i in 0..n {
        match left.get(i).unwrap_or(&0).cmp(right.get(i).unwrap_or(&0)) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

/// 严格"更新"才返回 true；相等或更旧返回 false（防降级）。
pub fn is_newer(remote: &str, current: &str) -> bool {
    compare_versions(remote, current) == Ordering::Greater
}

/// 校验公钥是合法的 minisign base64 公钥，拒绝空串与占位符。
pub fn validate_pubkey(pubkey: &str) -> Result<(), String> {
    let key = PublicKey::from_base64(pubkey.trim())
        .map_err(|e| format!("更新签名公钥无效：{}", e))?;
    // 全零 key id 说明是占位/损坏数据，不接受。
    if key.keynum().iter().all(|b| *b == 0) {
        return Err("更新签名公钥是占位值".to_string());
    }
    Ok(())
}

/// 独立验签：下载字节 + manifest 中的 signature + 配置里的公钥。
/// 任何一步失败都返回 Err（fail-closed，绝不"先装上再说"）。
pub fn verify_signature(data: &[u8], signature_text: &str, pubkey: &str) -> Result<(), String> {
    let key = PublicKey::from_base64(pubkey.trim())
        .map_err(|e| format!("更新签名公钥无效：{}", e))?;
    let sig = SignatureBox::from_string(signature_text.trim())
        .map_err(|e| format!("更新签名格式无效：{}", e))?;
    verify(&key, &sig, Cursor::new(data), true, false, false)
        .map_err(|e| format!("更新包签名验证失败：{}", e))
}
