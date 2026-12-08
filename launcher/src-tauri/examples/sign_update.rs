//! G7：发版签名 + 生成 Tauri updater 的 latest.json。
//!
//! 用法：
//!   LONGREL_SIGNING_PASSWORD='...' cargo run -p kvm-launcher --example sign_update -- \
//!     --version 0.2.0 \
//!     --zip installer/out/Longrel_0.2.0_x64.msi.zip \
//!     --base-url https://github.com/wwssaabb/longrel/releases/download/v0.2.0 \
//!     --key C:/Users/<你>/.longrel-signing/longrel.key \
//!     --out installer/out/latest.json
//!
//! 私钥只在本地读取，密码只从环境变量读取；仓库里只会出现公钥和签名。

use kvm_launcher::updater::{UpdateAsset, UpdateManifest, WINDOWS_TARGET};
use minisign::{sign, SecretKeyBox};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

fn arg_value(args: &[String], flag: &str) -> Result<String, String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .ok_or_else(|| format!("缺少参数 {}", flag))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let version = arg_value(&args, "--version")?;
    let zip = PathBuf::from(arg_value(&args, "--zip")?);
    let base_url = arg_value(&args, "--base-url")?;
    let key = PathBuf::from(arg_value(&args, "--key")?);
    let out = PathBuf::from(arg_value(&args, "--out")?);
    let password = std::env::var("LONGREL_SIGNING_PASSWORD")?;

    let data = std::fs::read(&zip)?;
    let secret_box = SecretKeyBox::from_string(&std::fs::read_to_string(&key)?)?;
    let sk = secret_box.into_secret_key(Some(password))?;
    let pk = minisign::PublicKey::from_secret_key(&sk)?;

    let sig = sign(
        Some(&pk),
        &sk,
        Cursor::new(&data),
        Some("Longrel update"),
        None,
    )?;
    let sig_text = sig.into_string();
    let filename = zip.file_name().ok_or("zip 路径无文件名")?.to_string_lossy();
    let sig_path = zip.with_extension("sig");
    std::fs::write(&sig_path, &sig_text)?;

    let mut platforms = BTreeMap::new();
    platforms.insert(
        WINDOWS_TARGET.to_string(),
        UpdateAsset {
            url: format!("{}/{}", base_url.trim_end_matches('/'), filename),
            signature: sig_text,
        },
    );
    let manifest = UpdateManifest {
        version: version.trim_start_matches('v').to_string(),
        notes: Some(format!("Longrel {}", version)),
        pub_date: Some(chrono_utc_now()),
        platforms,
    };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&out, serde_json::to_string_pretty(&manifest)?)?;

    // 用与运行时相同的验签函数自检，防止发版配置与校验逻辑漂移。
    kvm_launcher::updater::verify_signature(
        &data,
        &manifest.platforms[WINDOWS_TARGET].signature,
        &pk.to_base64(),
    )?;
    println!(
        "已生成：{} / {}",
        Path::new(&sig_path).display(),
        out.display()
    );
    Ok(())
}

/// 不引入 chrono 依赖：用系统 date 命令的 UTC 输出，失败时留空（manifest 允许）。
fn chrono_utc_now() -> String {
    std::process::Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}
