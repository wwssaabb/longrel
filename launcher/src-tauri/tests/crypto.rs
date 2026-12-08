use kvm_launcher::crypto::{from_base64, protect, to_base64, unprotect};

#[test]
fn protect_round_trip() {
    let protected = protect("SuperSecret123").unwrap();
    assert_eq!(unprotect(&protected).unwrap(), "SuperSecret123");
    assert!(!protected.scheme.is_empty());
}

#[test]
fn protected_blob_does_not_contain_plaintext() {
    let secret = "MyP@ssw0rd-Clear-Text";
    let protected = protect(secret).unwrap();
    let as_text = String::from_utf8_lossy(&protected.blob);
    assert!(!as_text.contains(secret));
}

#[test]
fn different_calls_produce_different_ciphertext() {
    let a = protect("same-password").unwrap();
    let b = protect("same-password").unwrap();
    assert_ne!(a.blob, b.blob);
}

#[test]
fn base64_round_trip() {
    for data in [&b""[..], &b"a"[..], &b"ab"[..], &b"abc"[..], b"hello world"] {
        let encoded = to_base64(data);
        assert_eq!(from_base64(&encoded).unwrap(), data);
    }
}

#[test]
fn base64_rejects_bad_length() {
    assert!(from_base64("abc").is_err());
}

#[test]
fn protected_password_as_base64_has_no_plaintext() {
    let protected = protect("PlainSecret789").unwrap();
    let b64 = to_base64(&protected.blob);
    assert!(!b64.contains("PlainSecret789"));
    let decoded = from_base64(&b64).unwrap();
    assert_eq!(
        unprotect(&kvm_launcher::crypto::ProtectedBlob {
            blob: decoded,
            scheme: protected.scheme,
        })
        .unwrap(),
        "PlainSecret789"
    );
}
