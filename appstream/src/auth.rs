//! P1-1：三端口跨机鉴权（共享配对码）与握手工具。
//!
//! 设计：
//! - 控制口（38117）与渲染口（38119）：对端为非回环地址且本机配置了配对码时，
//!   连接建立后必须先完成鉴权，再进入原有协议；
//! - 帧口（38118）：非回环对端先用一行 `LONGREL-AUTH <token>` 握手，服务端回
//!   `LONGREL-AUTH-OK` 后才开始读帧；
//! - **回环对端豁免**：同机进程（本机采集、hook、健康自检、单机自动验收）与
//!   既有测试不要求配对码，保持原有行为零回归；
//! - 配对码只在两端配置里共享，不写日志、不出现在诊断包（`redact_config`）。

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{SystemTime, UNIX_EPOCH};

/// 帧/渲染通道的鉴权行前缀（后跟配对码）。
pub const AUTH_LINE_PREFIX: &str = "LONGREL-AUTH ";
/// 鉴权成功应答行。
pub const AUTH_OK_LINE: &str = "LONGREL-AUTH-OK";
/// 鉴权失败应答行。
pub const AUTH_ERR_LINE: &str = "LONGREL-AUTH-ERR";
/// 鉴权行最大读取字节数（防对端无限发字节）。
const MAX_AUTH_LINE_BYTES: usize = 512;
/// 配对码合理长度上限。
pub const MAX_TOKEN_LEN: usize = 128;

/// 生成 32 位十六进制配对码。
///
/// 使用标准库 `RandomState`（OS 随机种子）混入时间、进程号与计数器，
/// 避免为一个 128-bit 令牌引入额外随机数依赖。输出只含 `[0-9a-f]`，
/// 无空白字符，适合直接写进配置与行协议。
pub fn generate_token() -> String {
    let mut out = String::with_capacity(32);
    for round in 0..2u32 {
        let mut hasher = RandomState::new().build_hasher();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        nanos.hash(&mut hasher);
        std::process::id().hash(&mut hasher);
        round.hash(&mut hasher);
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

/// 校验配对码格式：非空且仅允许可见 ASCII（不含空白/控制字符），长度 6..=128。
pub fn validate_token(token: &str) -> Result<(), String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("配对码不能为空".to_string());
    }
    if trimmed.len() < 6 {
        return Err("配对码至少 6 位".to_string());
    }
    if trimmed.len() > MAX_TOKEN_LEN {
        return Err(format!("配对码过长（最多 {} 位）", MAX_TOKEN_LEN));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("配对码不能包含空白或控制字符".to_string());
    }
    Ok(())
}

/// 常量时间比较（长度不同直接 false；内容逐字节异或）。
pub fn tokens_match(expected: &str, got: &str) -> bool {
    let e = expected.as_bytes();
    let g = got.as_bytes();
    if e.len() != g.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in e.iter().zip(g.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// 构造帧/渲染通道鉴权行（含换行）。
pub fn auth_line(token: &str) -> String {
    format!("{}{}\n", AUTH_LINE_PREFIX, token.trim())
}

/// 从一行（不含换行）提取配对码；前缀不对返回 None。
pub fn parse_auth_line(line: &str) -> Option<&str> {
    line.trim_end_matches(['\r', '\n'])
        .strip_prefix(AUTH_LINE_PREFIX)
        .map(str::trim)
}

/// 逐字节读一行（最多 `MAX_AUTH_LINE_BYTES`），避免 BufReader 预读吞掉后续帧字节。
/// 对端立即关闭返回 `Ok(None)`；超时/IO 错误原样返回。
pub fn read_line_limited(stream: &mut TcpStream) -> io::Result<Option<String>> {
    let mut buf: Vec<u8> = Vec::with_capacity(64);
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => {
                if buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                if buf.len() >= MAX_AUTH_LINE_BYTES {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "鉴权行过长"));
                }
                buf.push(byte[0]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// 服务端：读取对端鉴权行并返回是否匹配。
pub fn verify_handshake(stream: &mut TcpStream, expected: &str) -> io::Result<bool> {
    match read_line_limited(stream)? {
        Some(line) => {
            let ok = parse_auth_line(&line)
                .map(|got| tokens_match(expected, got))
                .unwrap_or(false);
            Ok(ok)
        }
        None => Ok(false),
    }
}

/// 服务端：写鉴权应答行。
pub fn write_handshake_reply(stream: &mut TcpStream, ok: bool) -> io::Result<()> {
    let line = if ok { AUTH_OK_LINE } else { AUTH_ERR_LINE };
    stream.write_all(format!("{}\n", line).as_bytes())?;
    stream.flush()
}

/// 客户端：发送鉴权行并读取服务端应答；返回是否通过。
pub fn client_handshake(stream: &mut TcpStream, token: &str) -> io::Result<bool> {
    stream.write_all(auth_line(token).as_bytes())?;
    stream.flush()?;
    match read_line_limited(stream)? {
        Some(line) => Ok(line.trim() == AUTH_OK_LINE),
        None => Ok(false),
    }
}

/// 主机名/地址是否回环（`localhost` 或回环 IP）。回环不要求握手。
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_token_is_hex_and_valid() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b, "两次生成不应相同");
        assert!(validate_token(&a).is_ok());
    }

    #[test]
    fn validate_token_rejects_bad_shapes() {
        assert!(validate_token("").is_err());
        assert!(validate_token("abc").is_err(), "少于 6 位应拒绝");
        assert!(validate_token("abc def").is_err(), "含空白应拒绝");
        assert!(validate_token(&"a".repeat(MAX_TOKEN_LEN + 1)).is_err());
        assert!(validate_token("abcdef").is_ok());
    }

    #[test]
    fn tokens_match_is_exact() {
        assert!(tokens_match("abcdef12", "abcdef12"));
        assert!(!tokens_match("abcdef12", "abcdef13"));
        assert!(!tokens_match("abcdef12", "abcdef1"));
        assert!(!tokens_match("", "x"));
    }

    #[test]
    fn auth_line_roundtrip_and_prefix_parse() {
        let line = auth_line(" secret-token ");
        assert_eq!(line, "LONGREL-AUTH secret-token\n");
        assert_eq!(parse_auth_line(line.trim_end()), Some("secret-token"));
        assert_eq!(parse_auth_line("OTHER x"), None);
    }

    #[test]
    fn loopback_host_detection() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("localhost"));
        assert!(!is_loopback_host("192.168.0.6"));
        assert!(!is_loopback_host(""));
    }

    #[test]
    fn handshake_roundtrip_over_stream() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let ok = verify_handshake(&mut s, "tok-123456").unwrap();
            write_handshake_reply(&mut s, ok).unwrap();
            ok
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let ok = client_handshake(&mut client, "tok-123456").unwrap();
        assert!(ok);
        assert!(server.join().unwrap());
    }

    #[test]
    fn handshake_rejects_wrong_token() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let ok = verify_handshake(&mut s, "tok-123456").unwrap();
            write_handshake_reply(&mut s, ok).unwrap();
            ok
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let ok = client_handshake(&mut client, "wrong-token").unwrap();
        assert!(!ok);
        assert!(!server.join().unwrap());
    }
}
