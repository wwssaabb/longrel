//! 帧传输通道的纯逻辑：帧头编解码 + TCP 流粘包/半包组装。
//!
//! 设计要点（docs/APP-MAPPING-DESIGN.md §2.1、F6）：
//! - 帧头带 window_id / seq / cw / ch / dpi / payload_len。
//! - 独立 TCP 通道，先 TCP 后 UDP；本模块只做与 socket 无关的部分，便于 TDD。
//! - payload_len 设上限，防止畸形头触发 OOM（fail-closed）。

use kvm_mapping::WindowId;

/// 魔数 "LRMA"（Longrel RemoteApp），payload 为未压缩 BGRA8。
pub const MAGIC: u32 = 0x4C52_4D41;
/// 魔数 "LRMJ"，payload 为采集端已编好的 JPEG 字节（尺寸见 cw/ch）。
///
/// 为什么单独用一个魔数而不是复用 LRMA + 标志位：解码端必须**先**知道 payload
/// 是什么才能决定要不要按 `cw*ch*4` 校验长度。魔数是最早能读到、也最不可能
/// 被误解的字段；给错魔数就整帧丢弃，不会把 JPEG 当像素去分配几十 MB。
pub const MAGIC_JPEG: u32 = 0x4C52_4D4A;
/// 帧头固定长度：magic(4) + window_id(8) + seq(8) + cw(4) + ch(4) + dpi(4) + payload_len(4)
pub const HEADER_LEN: usize = 36;
/// 单帧负载上限 32 MiB，超过视为畸形（fail-closed）。
pub const MAX_FRAME_BYTES: u32 = 32 * 1024 * 1024;

/// payload 的编码方式。由魔数承载，因此同一条通道可以混跑两种帧
/// （例如采集端已升级、而老版本渲染端仍在吃 BGRA 时）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadCodec {
    /// 紧凑 BGRA8，长度必须等于 `cw*ch*4`。
    Bgra8,
    /// JPEG 字节流，长度即 `payload_len`，`cw/ch` 是**编码后**的像素尺寸。
    Jpeg,
}

impl PayloadCodec {
    pub fn magic(self) -> u32 {
        match self {
            Self::Bgra8 => MAGIC,
            Self::Jpeg => MAGIC_JPEG,
        }
    }

    pub fn from_magic(magic: u32) -> Option<Self> {
        match magic {
            MAGIC => Some(Self::Bgra8),
            MAGIC_JPEG => Some(Self::Jpeg),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bgra8 => "raw-bgra8",
            Self::Jpeg => "jpeg",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHeader {
    pub window_id: WindowId,
    pub seq: u64,
    pub cw: u32,
    pub ch: u32,
    pub dpi: u32,
    pub payload_len: u32,
    /// payload 编码方式（由魔数决定，解码时必填）。
    pub codec: PayloadCodec,
}

/// 编码帧头为大端字节（网络字节序）。
pub fn encode_header(h: &FrameHeader) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[0..4].copy_from_slice(&h.codec.magic().to_be_bytes());
    out[4..12].copy_from_slice(&h.window_id.0.to_be_bytes());
    out[12..20].copy_from_slice(&h.seq.to_be_bytes());
    out[20..24].copy_from_slice(&h.cw.to_be_bytes());
    out[24..28].copy_from_slice(&h.ch.to_be_bytes());
    out[28..32].copy_from_slice(&h.dpi.to_be_bytes());
    out[32..36].copy_from_slice(&h.payload_len.to_be_bytes());
    out
}

/// 解码帧头。魔数未知 / 长度不足 / payload 超限一律返回 None。
pub fn decode_header(bytes: &[u8]) -> Option<FrameHeader> {
    if bytes.len() < HEADER_LEN {
        return None;
    }
    let codec =
        PayloadCodec::from_magic(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))?;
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
        codec,
    })
}

/// 单次 `push` 的读分片余量（64KiB，与 `frame_channel` 读缓冲一致）：
/// 一张最大帧（36B 头 + 32MiB 负载）的尾部可能与下一帧开头同处一次 push。
pub const MAX_PUSH_CHUNK: usize = 64 * 1024;
/// 缓冲上限（P2-11）：帧头 + 最大负载 + 一次读分片余量。
/// `push` 超过此上限即拒绝（返回 false），伪造帧头不能让缓冲无限增长。
pub const MAX_BUFFERED_BYTES: usize = HEADER_LEN + MAX_FRAME_BYTES as usize + MAX_PUSH_CHUNK;

/// TCP 流组装器：处理粘包与半包。
#[derive(Debug, Default)]
pub struct FrameStream {
    buf: Vec<u8>,
}

impl FrameStream {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// 追加一段从 socket 读到的字节。超过 `MAX_BUFFERED_BYTES` 时拒绝并返回
    /// false（不追加任何字节）——调用方应按畸形流断开（fail-closed）。
    pub fn push(&mut self, chunk: &[u8]) -> bool {
        if chunk.len() > MAX_BUFFERED_BYTES || self.buf.len() + chunk.len() > MAX_BUFFERED_BYTES {
            return false;
        }
        self.buf.extend_from_slice(chunk);
        true
    }

    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// P2-11：从 `from` 开始找下一个候选帧头（魔数命中，且头完整时可解码）。
    /// 头尚未收全的魔数命中也要保留（返回其下标），等后续字节再判断。
    fn find_next_header(&self, from: usize) -> Option<usize> {
        let buf = &self.buf;
        let mut i = from;
        while i + 4 <= buf.len() {
            let magic = u32::from_be_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
            if magic == MAGIC || magic == MAGIC_JPEG {
                if i + HEADER_LEN <= buf.len() {
                    if decode_header(&buf[i..i + HEADER_LEN]).is_some() {
                        return Some(i);
                    }
                    // 魔数碰巧命中但头非法（如 payload_len 超限）：跳过继续找。
                } else {
                    return Some(i);
                }
            }
            i += 1;
        }
        None
    }

    /// 取出一帧。字节不足返回 None（等下次 push）。
    /// P2-11：畸形字节一次跳到下一个候选帧头重同步（旧实现逐字节 `drain(..1)`
    /// 是 O(N²) memmove，随机字节即可烧满 CPU）；取 payload 时复用原缓冲的
    /// 大块分配（旧实现每帧 `to_vec()` 拷贝 5–14 MB + 全量 `drain`）。
    pub fn next_frame(&mut self) -> Option<(FrameHeader, Vec<u8>)> {
        loop {
            if self.buf.len() < HEADER_LEN {
                return None;
            }
            let header = match decode_header(&self.buf[..HEADER_LEN]) {
                Some(h) => h,
                None => match self.find_next_header(1) {
                    Some(next) => {
                        self.buf.drain(..next);
                        continue;
                    }
                    None => {
                        // 找不到候选头：只留可能是半个魔数的尾部（3 字节）。
                        let keep = 3.min(self.buf.len());
                        let drop_len = self.buf.len() - keep;
                        self.buf.drain(..drop_len);
                        return None;
                    }
                },
            };
            let total = HEADER_LEN + header.payload_len as usize;
            if self.buf.len() < total {
                return None;
            }
            // 复用缓冲：整段（含后续帧）移到 `frame_buf`，只把余下的后续帧拆到
            // 新 Vec；原大块分配就地左移 36 字节后作为 payload 归还调用方。
            let mut frame_buf = std::mem::take(&mut self.buf);
            let rest = frame_buf.split_off(total);
            frame_buf.drain(..HEADER_LEN);
            self.buf = rest;
            return Some((header, frame_buf));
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
            codec: PayloadCodec::Bgra8,
        }
    }

    #[test]
    fn header_roundtrip() {
        let h = header(7);
        let bytes = encode_header(&h);
        assert_eq!(bytes.len(), HEADER_LEN);
        assert_eq!(decode_header(&bytes), Some(h));
    }

    /// 采集端自己编好的 JPEG 帧：魔数不同，解码后 codec 必须如实是 Jpeg，
    /// 否则渲染端会按 cw*ch*4 去校验一个 60KB 的 payload 而整帧丢弃。
    #[test]
    fn jpeg_header_roundtrip_keeps_codec() {
        let h = FrameHeader {
            window_id: WindowId(9),
            seq: 12,
            cw: 1280,
            ch: 720,
            dpi: 96,
            payload_len: 61_000,
            codec: PayloadCodec::Jpeg,
        };
        let bytes = encode_header(&h);
        assert_eq!(
            u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            MAGIC_JPEG
        );
        let back = decode_header(&bytes).expect("JPEG 帧头必须能解");
        assert_eq!(back.codec, PayloadCodec::Jpeg);
        assert_eq!(back, h);
    }

    #[test]
    fn rejects_unknown_magic() {
        // 既不是 LRMA 也不是 LRMJ：老的单魔数实现会直接拒绝，这里必须保持。
        let mut bytes = encode_header(&header(1));
        bytes[3] = b'Z';
        assert_eq!(decode_header(&bytes), None);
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

    #[test]
    fn stream_resyncs_across_large_garbage_in_one_step() {
        // P2-11：大段垃圾 + 尾随合法帧必须仍能同步，且不能逐字节 memmove。
        let h = header(11);
        let frame = [encode_header(&h).as_slice(), &[9, 8, 7, 6]].concat();
        let mut junk: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 251) as u8).collect();
        junk.extend_from_slice(&frame);
        let mut s = FrameStream::new();
        assert!(s.push(&junk));
        let (got, payload) = s.next_frame().expect("垃圾之后必须能重同步出帧");
        assert_eq!(got.seq, 11);
        assert_eq!(payload, vec![9, 8, 7, 6]);
        assert_eq!(s.buffered(), 0, "垃圾必须被一次性丢弃，不得滞留");
    }

    #[test]
    fn stream_keeps_partial_magic_header_across_pushes() {
        let h = header(12);
        let bytes = encode_header(&h);
        let mut s = FrameStream::new();
        // 前面 2 字节垃圾 + 半个帧头（魔数跨 push）。
        s.push(&[0xAA, 0xBB, bytes[0], bytes[1]]);
        assert!(s.next_frame().is_none());
        let mut rest = bytes[2..].to_vec();
        rest.extend_from_slice(&[5, 5, 5, 5]);
        assert!(s.push(&rest));
        let (got, payload) = s.next_frame().unwrap();
        assert_eq!(got.seq, 12);
        assert_eq!(payload, vec![5, 5, 5, 5]);
    }

    #[test]
    fn push_rejects_overflow_beyond_buffer_cap() {
        // P2-11：伪造大帧头不能让缓冲无限增长；超过上限的 push 整体拒绝。
        let mut s = FrameStream::new();
        let chunk = vec![0u8; 1024 * 1024];
        let mut accepted = 0usize;
        while s.push(&chunk) {
            accepted += chunk.len();
            assert!(
                accepted <= MAX_BUFFERED_BYTES,
                "缓冲不得超过上限，实际 {}",
                accepted
            );
            if accepted >= MAX_BUFFERED_BYTES {
                break;
            }
        }
        assert!(s.buffered() <= MAX_BUFFERED_BYTES);
        let before = s.buffered();
        assert!(
            !s.push(&vec![0u8; MAX_BUFFERED_BYTES]),
            "超过上限的 push 必须返回 false"
        );
        assert_eq!(s.buffered(), before, "被拒绝的 push 不得改动缓冲");
    }
}
