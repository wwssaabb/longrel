//! 密码加密：Windows DPAPI（CryptProtectData / CryptUnprotectData）。
//!
//! 用当前用户凭据加密，密文只能被同一用户解密——满足 G2「密码不明文」要求。
//! 非 Windows 平台提供可测试的可逆降级实现（仅用于单元测试/CI，不用于产品）。

/// 加密后的存储形态。`blob` 在 Windows 是原始 DPAPI 密文，降级平台是翻转字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedBlob {
    pub blob: Vec<u8>,
    pub scheme: &'static str,
}

#[cfg(windows)]
mod dpapi {
    use super::ProtectedBlob;
    use std::ptr;
    use std::slice;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
    };

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    pub fn protect(plain: &[u8]) -> Result<ProtectedBlob, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(format!(
                "CryptProtectData 失败: {}",
                std::io::Error::last_os_error()
            ));
        }
        let bytes =
            unsafe { slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
        unsafe { LocalFree(output.pbData as *mut std::ffi::c_void) };
        Ok(ProtectedBlob {
            blob: bytes,
            scheme: "dpapi-user",
        })
    }

    pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: blob.len() as u32,
            pbData: blob.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(format!(
                "CryptUnprotectData 失败: {}",
                std::io::Error::last_os_error()
            ));
        }
        let bytes =
            unsafe { slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
        unsafe { LocalFree(output.pbData as *mut std::ffi::c_void) };
        Ok(bytes)
    }
}

#[cfg(not(windows))]
mod fallback {
    use super::ProtectedBlob;

    /// 非 Windows 的可逆降级（测试用），翻转字节并加前缀，不会产生明文。
    pub fn protect(plain: &[u8]) -> Result<ProtectedBlob, String> {
        let mut blob = b"LONGREL-TEST\x00".to_vec();
        blob.extend(plain.iter().rev().map(|b| b ^ 0xA5));
        Ok(ProtectedBlob {
            blob,
            scheme: "reversible-test",
        })
    }

    pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
        let prefix = b"LONGREL-TEST\x00";
        if !blob.starts_with(prefix) {
            return Err("非法测试密文".into());
        }
        Ok(blob[prefix.len()..]
            .iter()
            .rev()
            .map(|b| b ^ 0xA5)
            .collect())
    }
}

pub fn protect(plain: &str) -> Result<ProtectedBlob, String> {
    #[cfg(windows)]
    {
        dpapi::protect(plain.as_bytes())
    }
    #[cfg(not(windows))]
    {
        fallback::protect(plain.as_bytes())
    }
}

pub fn unprotect(blob: &ProtectedBlob) -> Result<String, String> {
    #[cfg(windows)]
    {
        String::from_utf8(dpapi::unprotect(&blob.blob)?).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        String::from_utf8(fallback::unprotect(&blob.blob)?).map_err(|e| e.to_string())
    }
}

/// base64 编码（不引入 crate，用标准字母表手写）。
pub fn to_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn from_base64(s: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("base64 长度必须为 4 的倍数".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let a = val(chunk[0]).ok_or("非法 base64 字符")? as u32;
        let b = val(chunk[1]).ok_or("非法 base64 字符")? as u32;
        let c = if chunk[2] == b'=' {
            0
        } else {
            val(chunk[2]).ok_or("非法 base64 字符")? as u32
        };
        let d = if chunk[3] == b'=' {
            0
        } else {
            val(chunk[3]).ok_or("非法 base64 字符")? as u32
        };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push((n >> 16) as u8);
        if chunk[2] != b'=' {
            out.push((n >> 8) as u8);
        }
        if chunk[3] != b'=' {
            out.push(n as u8);
        }
    }
    Ok(out)
}
