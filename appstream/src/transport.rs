//! 帧传输通道的纯逻辑：帧头编解码 + TCP 流粘包/半包组装。
//!
//! 设计要点（docs/APP-MAPPING-DESIGN.md §2.1、F6）：
//! - 帧头带 window_id / seq / cw / ch / dpi / payload_len。
//! - 独立 TCP 通道，先 TCP 后 UDP；本模块只做与 socket 无关的部分，便于 TDD。
//! - payload_len 设上限，防止畸形头触发 OOM（fail-closed）。

use kvm_mapping::WindowId;

/// 魔数 "LRMA"（Longrel RemoteApp），用于对齐丢失/错位。
pub const MAGIC: u32 = 0x4C52_4D41;
/// 帧头固定长度：magic(4) + window_id(8) + seq(8) + cw(4) + ch(4) + dpi(4) + payload_len(4)
pub const HEADER_LEN: usize = 36;
/// 单帧负载上限 32 MiB，超过视为畸形（fail-closed）。
pub const MAX_FRAME_BYTES: u32 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHeader {
    pub window_id: WindowId,
    pub seq: u64,
    pub cw: u32,
    pub ch: u32,
    pub dpi: u32,
    pub payload_len: u32,
}

/// 编码帧头为大端字节（网络字节序）。
pub fn encode_header(h: &FrameHeader) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[0..4].copy_from_slice(&MAGIC.to_be_bytes());
    out[4..12].copy_from_slice(&h.window_id.0.to_be_bytes());
    out[12..20].copy_from_slice(&h.seq.to_be_bytes());
    out[20..24].copy_from_slice(&h.cw.to_be_bytes());
    out[24..28].copy_from_slice(&h.ch.to_be_bytes());
    out[28..32].copy_from_slice(&h.dpi.to_be_bytes());
    out[32..36].copy_from_slice(&h.payload_len.to_be_bytes());
    out
}

/// 解码帧头。魔数错误 / 长度不足 / payload 超限一律返回 None。
pub fn decode_header(bytes: &[u8]) -> Option<FrameHeader> {
    if bytes.len() < HEADER_LEN {
        return None;
    }
    if u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != MAGIC {
        return None;
    }
    let payload_len = u32::from_be_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]);
    if payload_len > MAX_FRAME_BYTES {
        return None;
    }
    Some(FrameHeader {
        window_id: WindowId(u64::from_be_bytes(bytes[4..12].try_into().ok()?)),
        seq: u64::from_be_bytes(bytes[12..20].try_into().ok()?),
        cw: u32::from_be_bytes(bytes[20..24].try_into().ok()?),
        ch: u32::from_be_bytes(bytes[24..28].try_into().ok()?),
        dpi: u32::from_be_bytes(bytes[28..32].try_into().ok()?),
        payload_len,
    })
}

/// TCP 流组装器：处理粘包与半包。
#[derive(Debug, Default)]
pub struct FrameStream {
    buf: Vec<u8>,
}

impl FrameStream {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// 追加一段从 socket 读到的字节。
    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// 取出一帧。字节不足返回 None（等下次 push）。
    /// 遇到畸形头丢弃 1 字节后重试，避免死锁（.resync）。
    pub fn next_frame(&mut self) -> Option<(FrameHeader, Vec<u8>)> {
        loop {
            if self.buf.len() < HEADER_LEN {
                return None;
            }
            let header = match decode_header(&self.buf[..HEADER_LEN]) {
                Some(h) => h,
                None => {
                    self.buf.drain(..1);
                    continue;
                }
            };
            let total = HEADER_LEN + header.payload_len as usize;
            if self.buf.len() < total {
                return None;
            }
            let payload = self.buf[HEADER_LEN..total].to_vec();
            self.buf.drain(..total);
            return Some((header, payload));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(seq: u64) -> FrameHeader {
        FrameHeader {
            window_id: WindowId(42),
            seq,
            cw: 1920,
            ch: 1080,
            dpi: 144,
            payload_len: 4,
        }
    }

    #[test]
    fn header_roundtrip() {
        let h = header(7);
        let bytes = encode_header(&h);
        assert_eq!(bytes.len(), HEADER_LEN);
        assert_eq!(decode_header(&bytes), Some(h));
    }

    #[test]
    fn rejects_bad_magic_and_truncated() {
        let mut bytes = encode_header(&header(1));
        bytes[0] = 0;
        assert_eq!(decode_header(&bytes), None);
        assert_eq!(decode_header(&bytes[..HEADER_LEN - 1]), None);
    }

    #[test]
    fn rejects_oversized_payload() {
        let mut h = header(1);
        h.payload_len = MAX_FRAME_BYTES + 1;
        assert_eq!(decode_header(&encode_header(&h)), None);
    }

    #[test]
    fn stream_handles_split_header_and_payload() {
        let h = header(9);
        let frame = [encode_header(&h).as_slice(), &[1, 2, 3, 4]].concat();
        let mut s = FrameStream::new();
        s.push(&frame[..10]);
        assert!(s.next_frame().is_none());
        s.push(&frame[10..HEADER_LEN + 2]);
        assert!(s.next_frame().is_none());
        s.push(&frame[HEADER_LEN + 2..]);
        let (got, payload) = s.next_frame().unwrap();
        assert_eq!(got, h);
        assert_eq!(payload, vec![1, 2, 3, 4]);
        assert_eq!(s.buffered(), 0);
    }

    #[test]
    fn stream_handles_two_frames_in_one_chunk() {
        let h1 = header(1);
        let h2 = header(2);
        let f1 = [encode_header(&h1).as_slice(), &[10, 11, 12, 13]].concat();
        let f2 = [encode_header(&h2).as_slice(), &[20, 21, 22, 23]].concat();
        let mut s = FrameStream::new();
        s.push(&[f1, f2].concat());
        let (a, p1) = s.next_frame().unwrap();
        let (b, p2) = s.next_frame().unwrap();
        assert_eq!(a.seq, 1);
        assert_eq!(p1, vec![10, 11, 12, 13]);
        assert_eq!(b.seq, 2);
        assert_eq!(p2, vec![20, 21, 22, 23]);
        assert!(s.next_frame().is_none());
    }

    #[test]
    fn stream_resyncs_after_garbage() {
        let h = header(3);
        let frame = [encode_header(&h).as_slice(), &[1, 2, 3, 4]].concat();
        let mut s = FrameStream::new();
        s.push(&[0xAA, 0xBB]);
        s.push(&frame);
        let (got, payload) = s.next_frame().unwrap();
        assert_eq!(got.seq, 3);
        assert_eq!(payload, vec![1, 2, 3, 4]);
    }
}
