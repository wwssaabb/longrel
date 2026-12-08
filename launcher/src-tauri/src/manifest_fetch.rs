//! G8 扩展：组件版本清单的自动拉取（纯逻辑，不依赖 Tauri / HTTP 客户端）。
//!
//! 职责边界：
//! - 定义线上清单 URL、校验下载字节、判断本地清单是否需要刷新、原子落盘；
//! - HTTP 拉取与重试由 Tauri 命令层用 reqwest 完成，只把字节交给本模块；
//! - fail-closed：清单格式错误、缺字段、GPL 占位符一律拒绝，不覆盖本地清单；
//! - 防降级：线上 release 版本低于本地时拒绝覆盖（即使 force 也不绕过）。

use crate::component_updater::{missing_source_info, parse_manifest, ComponentManifest};
use crate::updater::{compare_versions, verify_signature};
use std::cmp::Ordering;
use std::fs;
use std::path::Path;

/// 线上清单固定地址：跟随 GitHub Releases 的 latest 通道。
pub const MANIFEST_URL: &str =
    "https://github.com/wwssaabb/longrel/releases/latest/download/component-manifest.json";

/// 获取线上清单 URL（便于测试与未来配置化）。
pub fn manifest_url() -> &'static str {
    MANIFEST_URL
}

/// 校验下载到的清单字节：解析 + 结构检查 + GPL 合规占位符检查。
/// 返回解析后的清单供调用方判断新鲜度；任何不合法都返回 Err（fail-closed）。
pub fn validate_manifest_bytes(text: &str) -> Result<ComponentManifest, String> {
    let manifest = parse_manifest(text)?;
    let problems = missing_source_info(&manifest);
    if !problems.is_empty() {
        return Err(format!("线上清单合规校验失败：{}", problems.join("；")));
    }
    Ok(manifest)
}

/// 校验线上清单：先验证签名（覆盖清单原始字节），再走原有 fail-closed 结构校验。
///
/// 清单来自 GitHub Releases，一旦被篡改可下发恶意组件 URL 造成供应链 RCE。
/// 因此线上清单必须先验签再解析；验签失败一律拒绝，绝不"先解析再用"。
/// `signature` 为 minisign 签名文本，`pubkey` 为 minisign base64 公钥。
pub fn validate_manifest_signed(
    text: &str,
    signature: &str,
    pubkey: &str,
) -> Result<ComponentManifest, String> {
    verify_signature(text.as_bytes(), signature, pubkey)
        .map_err(|e| format!("线上清单签名验证失败：{}", e))?;
    validate_manifest_bytes(text)
}

/// 判断是否需要用线上清单覆盖本地清单。
/// - 本地不存在 → true
/// - 线上更新 → true
/// - 版本相同 → 只有 force=true 才覆盖（用于手动强制刷新）
/// - 线上更旧 → Err（防降级，force 也不绕过）
pub fn should_replace(
    local: Option<&ComponentManifest>,
    remote: &ComponentManifest,
    force: bool,
) -> Result<bool, String> {
    let Some(local) = local else {
        return Ok(true);
    };
    match compare_versions(&remote.release, &local.release) {
        Ordering::Greater => Ok(true),
        Ordering::Equal => Ok(force),
        Ordering::Less => Err(format!(
            "线上清单版本 {} 低于本地 {}，拒绝降级覆盖",
            remote.release, local.release
        )),
    }
}

/// 原子写入清单：临时文件 + 落盘校验 + rename，避免半截文件被当成有效清单。
/// 写入前再次校验文本可解析，双保险。
pub fn save_manifest_atomic(path: &Path, text: &str) -> Result<(), String> {
    // 写入前先校验字节，非法内容绝不落盘。
    parse_manifest(text)?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("清单路径无父目录：{}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("创建清单目录 {} 失败：{}", parent.display(), e))?;
    let tmp = path.with_extension("json.part");
    fs::write(&tmp, text).map_err(|e| format!("写入临时清单 {} 失败：{}", tmp.display(), e))?;
    // 回读校验，确认临时文件完整。
    let written = fs::read_to_string(&tmp)
        .map_err(|e| format!("回读临时清单 {} 失败：{}", tmp.display(), e))?;
    parse_manifest(&written).map_err(|e| format!("临时清单校验失败，拒绝替换：{}", e))?;
    fs::rename(&tmp, path).map_err(|e| format!("原子替换清单 {} 失败：{}", path.display(), e))?;
    Ok(())
}
