//! G7 自更新：manifest 解析、版本比较、Ed25519(minisign) 验签。
//! RED → GREEN：验签测试用临时密钥对，绝不写私钥到仓库。

use kvm_launcher::updater::{
    compare_versions, is_newer, parse_manifest, select_asset, validate_pubkey, verify_signature,
};
use minisign::{sign, KeyPair, SignatureBox};
use std::io::Cursor;

fn manifest_text() -> &'static str {
    r#"{
        "version": "0.2.0",
        "notes": "修复热键与座位表",
        "pub_date": "2026-12-06T10:00:00Z",
        "platforms": {
            "windows-x86_64": {
                "url": "https://example.com/Longrel_0.2.0_x64.msi.zip",
                "signature": "RWQg...=="
            }
        }
    }"#
}

#[test]
fn parse_manifest_reads_platform_assets() {
    let m = parse_manifest(manifest_text()).unwrap();
    assert_eq!(m.version, "0.2.0");
    assert_eq!(m.notes.as_deref(), Some("修复热键与座位表"));
    let asset = select_asset(&m, "windows-x86_64").unwrap();
    assert!(asset.url.ends_with(".zip"));
    assert_eq!(asset.signature, "RWQg...==");
    assert!(select_asset(&m, "linux-x86_64").is_none());
}

#[test]
fn parse_manifest_rejects_missing_fields() {
    assert!(parse_manifest("{}").is_err());
    assert!(parse_manifest("not json").is_err());
}

#[test]
fn version_compare_handles_v_prefix_and_patch() {
    assert!(is_newer("0.2.0", "0.1.0"));
    assert!(is_newer("v0.1.10", "v0.1.9"));
    assert!(!is_newer("0.1.0", "0.1.0"));
    assert!(!is_newer("0.1.0", "0.2.0"));
    assert_eq!(
        compare_versions("1.2.3", "1.2.4").cmp(&std::cmp::Ordering::Less),
        std::cmp::Ordering::Equal
    );
}

#[test]
fn validate_pubkey_rejects_placeholder() {
    assert!(validate_pubkey("").is_err());
    assert!(validate_pubkey("YOUR_PUBKEY_HERE").is_err());
}

#[test]
fn valid_signature_verifies_and_tampered_file_fails() {
    let kp = KeyPair::generate_unencrypted_keypair().unwrap();
    let pubkey = kp.pk.to_base64();
    assert!(validate_pubkey(&pubkey).is_ok());

    let payload = b"Longrel MSI payload for update";
    let sig: SignatureBox = sign(
        Some(&kp.pk),
        &kp.sk,
        Cursor::new(payload),
        Some("longrel-test"),
        None,
    )
    .unwrap();
    let sig_text = sig.into_string();

    assert!(verify_signature(payload, &sig_text, &pubkey).is_ok());

    let tampered = b"Longrel MSI payload for updXte";
    assert!(verify_signature(tampered, &sig_text, &pubkey).is_err());
}

#[test]
fn wrong_public_key_cannot_verify() {
    let kp = KeyPair::generate_unencrypted_keypair().unwrap();
    let other = KeyPair::generate_unencrypted_keypair().unwrap();
    let sig: SignatureBox =
        sign(Some(&kp.pk), &kp.sk, Cursor::new(b"payload"), None, None).unwrap();
    assert!(verify_signature(
        b"payload",
        &sig.clone().into_string(),
        &other.pk.to_base64()
    )
    .is_err());
}
