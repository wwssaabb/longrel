//! F6 帧传输通道的运行时（独立 TCP，纯逻辑，1.84 可编译）。
//!
//! `transport.rs` 已备帧头编解码与粘包/半包组装；本模块补上真正与 socket 打交道的
//! 薄壳：写帧（头 + payload，长度 fail-closed）、从 `Read` 流读帧、accept 循环。
//! 与 KVM 的 38117 控制通道分离——帧数据走独立端口，避免大帧阻塞按键消息。
//!
//! 纪律：
//! - 帧头 `payload_len` 必须与实际 payload 字节数一致，否则拒绝发送（fail-closed）；
//! - 单帧负载超 `MAX_FRAME_BYTES` 拒绝，防畸形头 OOM；
//! - 半包在 `FrameReader` 内累积，不向调用方暴露"不完整帧"；
//! - 回环 1000 帧验收：无乱序、无丢帧、payload 逐字节一致。

use std::io::{self, Read, Write};
use std::net::TcpListener;

use kvm_mapping::WindowId;

use crate::transport::{encode_header, FrameHeader, FrameStream, MAX_FRAME_BYTES};

/// 写单帧到任意 `Write`：先 36B 帧头，后 payload。
/// 长度不一致 / 超限一律 `InvalidInput`，不写出任何字节（fail-closed）。
pub fn send_frame<W: Write>(
    writer: &mut W,
    header: &FrameHeader,
    payload: &[u8],
) -> io::Result<()> {
    if payload.len() > MAX_FRAME_BYTES as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("帧负载 {} 字节超过上限 {}", payload.len(), MAX_FRAME_BYTES),
        ));
    }
    if header.payload_len as usize != payload.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "帧头 payload_len={} 与实际 {} 字节不一致",
                header.payload_len,
                payload.len()
            ),
        ));
    }
    writer.write_all(&encode_header(header))?;
    writer.write_all(payload)?;
    writer.flush()
}

/// 从 `Read` 流读完整帧。阻塞读直到拿到一帧或 EOF。
pub enum FrameRead {
    Frame(FrameHeader, Vec<u8>),
    Eof,
}

/// 包住 `FrameStream` 的流式读帧器：处理半包/粘包，调用方只见完整帧。
pub struct FrameReader<R: Read> {
    reader: R,
    stream: FrameStream,
}

impl<R: Read> FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self { reader, stream: FrameStream::new() }
    }

    /// 阻塞读直到组装出一帧或流结束。半包在内部累积，不向调用方暴露。
    /// 畸形头由 `FrameStream::next_frame` 自行 resync，不会卡死。
    pub fn read_frame(&mut self) -> io::Result<FrameRead> {
        const CHUNK: usize = 64 * 1024;
        let mut buf = [0u8; CHUNK];
        loop {
            if let Some((header, payload)) = self.stream.next_frame() {
                return Ok(FrameRead::Frame(header, payload));
            }
            let n = self.reader.read(&mut buf)?;
            if n == 0 {
                return Ok(FrameRead::Eof);
            }
            self.stream.push(&buf[..n]);
        }
    }
}

/// 处理单条连接到 EOF：逐帧读，交给 `handler`。
/// 拆出单连接版本便于回环测试正常退出（永久 accept 的 serve_frames 无法 join）。
pub fn serve_connection<F>(stream: std::net::TcpStream, handler: &mut F) -> io::Result<()>
where
    F: FnMut(FrameHeader, Vec<u8>),
{
    let _ = stream.set_nodelay(true);
    let mut reader = FrameReader::new(stream);
    loop {
        match reader.read_frame()? {
            FrameRead::Frame(header, payload) => handler(header, payload),
            FrameRead::Eof => return Ok(()),
        }
    }
}

/// accept 循环：对每条连接逐帧读，交给 `handler`。连接 EOF 后继续 accept 下一条。
/// `handler` 的副作用由调用方决定（渲染/转发/统计），本模块不做协议判断。
pub fn serve_frames<F>(listener: TcpListener, mut handler: F) -> io::Result<()>
where
    F: FnMut(FrameHeader, Vec<u8>),
{
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("frame_channel: accept 失败: {}", e);
                continue;
            }
        };
        serve_connection(stream, &mut handler)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    fn header(seq: u64, payload_len: u32) -> FrameHeader {
        FrameHeader {
            window_id: WindowId(42),
            seq,
            cw: 1920,
            ch: 1080,
            dpi: 96,
            payload_len,
        }
    }

    #[test]
    fn send_frame_writes_header_then_payload() {
        let mut out = Vec::new();
        let h = header(7, 4);
        send_frame(&mut out, &h, &[1, 2, 3, 4]).unwrap();
        assert_eq!(out.len(), crate::transport::HEADER_LEN + 4);
        assert_eq!(&out[crate::transport::HEADER_LEN..], &[1, 2, 3, 4]);
    }

    #[test]
    fn send_frame_rejects_length_mismatch_without_writing() {
        let mut out = Vec::new();
        let h = header(1, 8);
        let e = send_frame(&mut out, &h, &[1, 2, 3]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(out.is_empty(), "长度不一致时不得写出任何字节");
    }

    #[test]
    fn send_frame_rejects_oversized_payload() {
        let mut out = Vec::new();
        let h = header(1, MAX_FRAME_BYTES + 1);
        assert!(send_frame(&mut out, &h, &[]).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn reader_handles_split_and_coalesced_frames() {
        // 一帧被拆两段 + 两帧粘一段，FrameReader 必须逐帧完整返回。
        let h1 = header(1, 4);
        let h2 = header(2, 4);
        let mut bytes = Vec::new();
        send_frame(&mut bytes, &h1, &[1, 2, 3, 4]).unwrap();
        send_frame(&mut bytes, &h2, &[5, 6, 7, 8]).unwrap();
        // 用自定义 Read 每次最多吐 5 字节，强制半包。
        struct Chunked {
            data: Vec<u8>,
            pos: usize,
        }
        impl Read for Chunked {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let remaining = self.data.len() - self.pos;
                if remaining == 0 {
                    return Ok(0);
                }
                let n = buf.len().min(5).min(remaining);
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        let mut reader = FrameReader::new(Chunked { data: bytes, pos: 0 });
        match reader.read_frame().unwrap() {
            FrameRead::Frame(h, p) => {
                assert_eq!(h.seq, 1);
                assert_eq!(p, vec![1, 2, 3, 4]);
            }
            FrameRead::Eof => panic!("第一帧不应 EOF"),
        }
        match reader.read_frame().unwrap() {
            FrameRead::Frame(h, p) => {
                assert_eq!(h.seq, 2);
                assert_eq!(p, vec![5, 6, 7, 8]);
            }
            FrameRead::Eof => panic!("第二帧不应 EOF"),
        }
        match reader.read_frame().unwrap() {
            FrameRead::Eof => {}
            FrameRead::Frame(_, _) => panic!("读尽应 EOF"),
        }
    }

    #[test]
    fn reader_returns_eof_on_empty_stream() {
        let mut reader = FrameReader::new(Cursor::new(Vec::new()));
        match reader.read_frame().unwrap() {
            FrameRead::Eof => {}
            FrameRead::Frame(_, _) => panic!("空流应 EOF"),
        }
    }

    #[test]
    fn loopback_1000_frames_no_reorder_no_loss() {
        // 设计 F6 验收项：1000 帧回环，无乱序、无丢帧、payload 逐字节一致。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let received: Arc<Mutex<Vec<(u64, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut handler = |h: FrameHeader, p: Vec<u8>| {
                sink.lock().unwrap().push((h.seq, p));
            };
            serve_connection(stream, &mut handler).unwrap();
        });

        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        for seq in 1..=1000u64 {
            let h = header(seq, 8);
            let payload = seq.to_be_bytes();
            send_frame(&mut stream, &h, &payload).unwrap();
        }
        drop(stream); // 触发服务端连接 EOF
        server.join().unwrap();

        let got = received.lock().unwrap();
        assert_eq!(got.len(), 1000, "1000 帧不得丢失");
        for (i, (seq, payload)) in got.iter().enumerate() {
            let expected = (i + 1) as u64;
            assert_eq!(*seq, expected, "帧序不得乱序：位置 {} 收到 seq {}", i, seq);
            assert_eq!(payload.as_slice(), &expected.to_be_bytes());
        }
    }
}
