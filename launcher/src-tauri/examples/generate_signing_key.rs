//! G7：生成更新签名密钥对（Ed25519 / minisign 格式）。
//!
//! 用法：
//!   LONGREL_SIGNING_PASSWORD='...' cargo run -p kvm-launcher --example generate_signing_key -- \
//!       --out C:\Users\<你>\.longrel-signing
//!
//! 安全约束：
//! - 输出目录必须在仓库之外（防止私钥误入库）；
//! - 私钥用密码加密后才写盘；密码不落盘，由调用方单独离线备份；
//! - 只输出公钥到 stdout（供写入 tauri.conf.json）。
//! 生产发布前必须重新生成并离线备份：私钥丢失 = 老用户再也收不到更新。

use minisign::KeyPair;
use std::path::{Path, PathBuf};

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = PathBuf::from(
        arg_value(&args, "--out").ok_or("必须提供 --out <仓库外目录>")?,
    );
    let password = std::env::var("LONGREL_SIGNING_PASSWORD")
        .map_err(|_| "请设置环境变量 LONGREL_SIGNING_PASSWORD（不要写进命令行历史）")?;
    if password.len() < 16 {
        return Err("签名密码至少 16 个字符".into());
    }

    let out = out
        .canonicalize()
        .unwrap_or_else(|_| out.clone());
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("."));
    if out.starts_with(&repo) {
        return Err("拒绝在仓库内生成私钥：请指定仓库外目录".into());
    }

    std::fs::create_dir_all(&out)?;
    let key_path = out.join("longrel.key");
    if key_path.exists() {
        return Err("私钥文件已存在，拒绝覆盖（先手动备份）".into());
    }

    let kp = KeyPair::generate_encrypted_keypair(Some(password))?;
    let secret_box = kp.sk.to_box(Some("Longrel updater signing key"))?;
    std::fs::write(&key_path, secret_box.into_string())?;

    println!("PUBLIC_KEY={}", kp.pk.to_base64());
    println!("PRIVATE_KEY={}", key_path.display());
    println!("请立即离线备份私钥与密码：私钥丢失后现有用户将无法收到更新。");
    Ok(())
}
