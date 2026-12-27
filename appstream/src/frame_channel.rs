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
use std::net::{Shutdown, TcpListener};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::frame_hub::{FrameHub, SubscriberPoll};
use crate::transport::{
    encode_header, FrameHeader, FrameStream, MAX_BUFFERED_BYTES, MAX_FRAME_BYTES,
};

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

/// 拿满一帧的最大字节数（与 `transport::MAX_PUSH_CHUNK` 对齐）。
const READ_CHUNK: usize = 64 * 1024;

/// 包住 `FrameStream` 的流式读帧器：处理半包/粘包，调用方只见完整帧。
pub struct FrameReader<R: Read> {
    reader: R,
    stream: FrameStream,
    /// P2-8：64KiB 读缓冲在构造时一次性堆分配并跨帧复用——旧实现每次
    /// `read_frame` 都在栈上零初始化 64KiB（每帧一次 memset + 大栈帧）。
    buf: Vec<u8>,
}

impl<R: Read> FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            stream: FrameStream::new(),
            buf: vec![0u8; READ_CHUNK],
        }
    }

    /// 阻塞读直到组装出一帧或流结束。半包在内部累积，不向调用方暴露。
    /// 畸形头由 `FrameStream::next_frame` 自行 resync，不会卡死。
    ///
    /// N-14：超时语义是"读间隔"而非"整帧"——每收到 ≥1 字节就重置计时器。
    /// 32 MiB 大帧在 Wi-Fi 上按 64KiB 分片持续到达时，只要字节在流动就不算超时；
    /// 只有对端真正停滞（无字节可达 `CONNECTION_READ_TIMEOUT`）才判死，
    /// 避免"连上了但大帧永远传不完被误杀"。
    pub fn read_frame(&mut self) -> io::Result<FrameRead> {
        let mut last_progress = Instant::now();
        loop {
            if let Some((header, payload)) = self.stream.next_frame() {
                return Ok(FrameRead::Frame(header, payload));
            }
            if last_progress.elapsed() > CONNECTION_READ_TIMEOUT {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "读帧停滞：超过 3 秒没有收到任何新字节",
                ));
            }
            let n = self.reader.read(&mut self.buf)?;
            if n == 0 {
                return Ok(FrameRead::Eof);
            }
            last_progress = Instant::now();
            // P2-11：缓冲超过上限 = 畸形流/伪造帧头，按 InvalidData 断开（fail-closed）。
            if !self.stream.push(&self.buf[..n]) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("帧缓冲超过上限 {} 字节，疑似畸形帧头", MAX_BUFFERED_BYTES),
                ));
            }
        }
    }
}

/// F7：渲染端下行 accept 循环。每条连接一个线程，订阅 `hub` 后逐帧写出。
///
/// 与上行 `serve_frames_gated` 的方向相反：这里**向对端写**，对端是 B 机的渲染端。
/// 慢消费者不影响其它人——每个订阅者有独立槽位，堆积只发生在自己身上，且
/// `FrameHub` 的"丢旧保新"保证延迟不会无限增长。
///
/// 写失败即视为对端断开：退出本连接线程，`Subscriber` 的 `Drop` 自动退订。
/// 没有订阅名额（超过 `MAX_SUBSCRIBERS`）直接关闭连接，不假装能推。
pub fn serve_render_channel<A>(
    listener: TcpListener,
    admit: A,
    hub: FrameHub,
) -> std::io::Result<()>
where
    A: FnMut(std::net::IpAddr) -> bool,
{
    serve_render_channel_with_auth(listener, admit, None, hub)
}

/// P1-1：带跨机鉴权的渲染下行入口。非回环对端且配置了配对码时，连接建立后
/// 先做一行 `LONGREL-AUTH` 握手（成功回 `LONGREL-AUTH-OK`），通过后才订阅推送；
/// 回环对端与无配对码配置保持原行为（旧调用方/测试零回归）。
pub fn serve_render_channel_with_auth<A>(
    listener: TcpListener,
    mut admit: A,
    auth_token: Option<String>,
    hub: FrameHub,
) -> std::io::Result<()>
where
    A: FnMut(std::net::IpAddr) -> bool,
{
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("render_channel: accept 失败: {}", e);
                continue;
            }
        };
        let peer = match stream.peer_addr() {
            Ok(addr) => addr,
            Err(e) => {
                eprintln!("render_channel: 取对端地址失败: {}", e);
                continue;
            }
        };
        if !admit(peer.ip()) {
            let _ = stream.shutdown(Shutdown::Both);
            eprintln!("render_channel: 拒绝对端 {}（不在准入范围）", peer);
            continue;
        }
        let token = if !peer.ip().is_loopback() {
            auth_token
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        } else {
            None
        };
        let hub_for_conn = hub.clone();
        let hub_for_log = hub.clone();
        thread::spawn(move || {
            let _ = stream.set_nodelay(true);
            let mut stream = stream;
            if let Some(expected) = token {
                // 鉴权在读超时内完成，失败直接断开；不占用订阅槽位。
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let ok = match crate::auth::verify_handshake(&mut stream, &expected) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("render_channel: 对端 {} 鉴权读取失败: {}", peer, e);
                        false
                    }
                };
                let _ = crate::auth::write_handshake_reply(&mut stream, ok);
                let _ = stream.set_read_timeout(None);
                if !ok {
                    eprintln!("render_channel: 拒绝对端 {}（配对码不匹配）", peer);
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
            }
            let subscriber = match hub_for_conn.subscribe() {
                Some(s) => s,
                None => {
                    eprintln!(
                        "render_channel: 拒绝对端 {}（渲染端已达上限 {}）",
                        peer,
                        crate::frame_hub::MAX_SUBSCRIBERS
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
            };
            // 独立读线程检测对端 EOF：渲染端只接收不发送，健康探测连上后立刻关闭。
            // 旧实现只有推帧写失败才退订；没有挂载窗口时一帧都不推，探测连接会
            // 永久占住 MAX_SUBSCRIBERS 个槽位，真实渲染端反而连不上。
            let (disconnect_tx, disconnect_rx) = mpsc::channel::<()>();
            if let Ok(mut reader) = stream.try_clone() {
                thread::spawn(move || {
                    let mut sink = [0u8; 1];
                    loop {
                        match reader.read(&mut sink) {
                            Ok(0) | Err(_) => {
                                let _ = disconnect_tx.send(());
                                break;
                            }
                            Ok(_) => {} // 渲染端异常发数据：忽略，继续等 EOF
                        }
                    }
                });
            }
            let mut writer = stream;
            let mut written: u64 = 0;
            loop {
                if disconnect_rx.try_recv().is_ok() {
                    break;
                }
                match subscriber.poll(Duration::from_millis(200)) {
                    SubscriberPoll::Frame(frame) => {
                        if send_frame(&mut writer, &frame.header, frame.payload.as_slice()).is_err()
                        {
                            break;
                        }
                        written += 1;
                    }
                    SubscriberPoll::Timeout => {}
                    SubscriberPoll::Closed => break,
                }
                if subscriber.is_closed() {
                    break;
                }
            }
            // 读线程持有同一 socket 的 clone，必须 shutdown 才能从阻塞 read 中醒来。
            let _ = writer.shutdown(Shutdown::Both);
            let stats = hub_for_log.stats();
            eprintln!(
                "render_channel: 渲染端 {} 断开，本次写出 {} 帧（累计 delivered={} dropped_stale={}）",
                peer, written, stats.taken, stats.dropped_stale
            );
        });
    }
    Ok(())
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
pub fn serve_frames<F>(listener: TcpListener, handler: F) -> io::Result<()>
where
    F: FnMut(FrameHeader, Vec<u8>) + Send + 'static,
{
    serve_frames_gated(listener, |_| true, handler)
}

/// 单条半开连接最长占用时间。超时后连接线程自行退出，不向 accept 循环传播错误。
const CONNECTION_READ_TIMEOUT: Duration = Duration::from_secs(3);

/// 带对端准入闸门的 accept 循环：`admit(peer_ip)` 返回 false 时直接关闭连接，
/// 不读任何帧、不调用 `handler`。用于"帧通道无鉴权但只对受信网段开放"。
///
/// 每条连接独立线程 + 读超时（P0-5/P0-6）：恶意连接连上不发数据不会卡死
/// accept 循环，后续合法连接照常进；半开连接最多占用一个线程 3 秒。
/// `handler` 用 `Arc<Mutex<_>>` 共享，但**只在投递单帧的瞬间持锁**，绝不跨
/// 阻塞读持锁，否则一个半开连接仍会把所有连接的 handler 串行化。
pub fn serve_frames_gated<A, F>(listener: TcpListener, admit: A, handler: F) -> io::Result<()>
where
    A: FnMut(std::net::IpAddr) -> bool,
    F: FnMut(FrameHeader, Vec<u8>) + Send + 'static,
{
    serve_frames_gated_with_timeout(listener, admit, None, handler, CONNECTION_READ_TIMEOUT)
}

/// P1-1：带跨机鉴权的帧通道入口。非回环对端且配置了配对码时，连接后须先发
/// `LONGREL-AUTH <token>\n`，服务端回 `LONGREL-AUTH-OK` 才进入读帧循环；
/// 回环对端与未配置配对码时保持原行为（零回归）。
pub fn serve_frames_gated_with_auth<A, F>(
    listener: TcpListener,
    admit: A,
    auth_token: Option<String>,
    handler: F,
) -> io::Result<()>
where
    A: FnMut(std::net::IpAddr) -> bool,
    F: FnMut(FrameHeader, Vec<u8>) + Send + 'static,
{
    serve_frames_gated_with_timeout(
        listener,
        admit,
        auth_token,
        handler,
        CONNECTION_READ_TIMEOUT,
    )
}

/// 同 `serve_frames_gated`，但显式指定单连接读超时。供测试与特殊部署调整；
/// 生产入口走 `serve_frames_gated` 的 3 秒默认值。
fn serve_frames_gated_with_timeout<A, F>(
    listener: TcpListener,
    mut admit: A,
    auth_token: Option<String>,
    handler: F,
    read_timeout: Duration,
) -> io::Result<()>
where
    A: FnMut(std::net::IpAddr) -> bool,
    F: FnMut(FrameHeader, Vec<u8>) + Send + 'static,
{
    let handler = Arc::new(Mutex::new(handler));
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("frame_channel: accept 失败: {}", e);
                continue;
            }
        };
        let peer = match stream.peer_addr() {
            Ok(addr) => addr,
            Err(e) => {
                eprintln!("frame_channel: 取对端地址失败: {}", e);
                continue;
            }
        };
        if !admit(peer.ip()) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            eprintln!("frame_channel: 拒绝对端 {}（不在准入范围）", peer);
            continue;
        }
        if let Err(e) = stream.set_read_timeout(Some(read_timeout)) {
            eprintln!("frame_channel: 连接 {} 设置读超时失败: {}", peer, e);
            let _ = stream.shutdown(std::net::Shutdown::Both);
            continue;
        }
        let token = if !peer.ip().is_loopback() {
            auth_token
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        } else {
            None
        };
        let handler = Arc::clone(&handler);
        thread::spawn(move || {
            let _ = stream.set_nodelay(true);
            let mut stream = stream;
            if let Some(expected) = token {
                let ok = match crate::auth::verify_handshake(&mut stream, &expected) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("frame_channel: 对端 {} 鉴权读取失败: {}", peer, e);
                        false
                    }
                };
                let _ = crate::auth::write_handshake_reply(&mut stream, ok);
                if !ok {
                    eprintln!("frame_channel: 拒绝对端 {}（配对码不匹配）", peer);
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                    return;
                }
            }
            let mut reader = FrameReader::new(stream);
            loop {
                match reader.read_frame() {
                    Ok(FrameRead::Frame(header, payload)) => {
                        let mut guard = handler.lock().unwrap_or_else(|e| e.into_inner());
                        guard(header, payload);
                        drop(guard); // 关键：不能把 handler 锁带进下一次阻塞 read
                    }
                    Ok(FrameRead::Eof) => break,
                    Err(e) => {
                        eprintln!("frame_channel: 连接 {} 读帧失败/超时: {}", peer, e);
                        break;
                    }
                }
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::PayloadCodec;
    use kvm_mapping::WindowId;
    use std::io::Cursor;
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    fn header(seq: u64, payload_len: u32) -> FrameHeader {
        FrameHeader {
            window_id: WindowId(42),
            seq,
            cw: 1920,
            ch: 1080,
            dpi: 96,
            payload_len,
            codec: PayloadCodec::Bgra8,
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
        let mut reader = FrameReader::new(Chunked {
            data: bytes,
            pos: 0,
        });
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
    fn gated_server_drops_rejected_peer_without_calling_handler() {
        // 准入闸门拒绝的对端：连接被关闭，handler 一次都不应该被调用。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&hits);
        thread::spawn(move || {
            let handler = move |h: FrameHeader, _p: Vec<u8>| sink.lock().unwrap().push(h.seq);
            let _ = serve_frames_gated(listener, |_ip| false, handler);
        });

        let mut stream = TcpStream::connect(addr).unwrap();
        let _ = send_frame(&mut stream, &header(1, 4), &[1, 2, 3, 4]);
        drop(stream);
        thread::sleep(Duration::from_millis(150));
        assert!(
            hits.lock().unwrap().is_empty(),
            "被拒对端的帧不得进入 handler"
        );
    }

    #[test]
    fn gated_server_delivers_frames_from_admitted_peer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&hits);
        let server = thread::spawn(move || {
            // 只放行本机对端，验证闸门放行路径与逐帧投递都正常。
            let handler = move |h: FrameHeader, _p: Vec<u8>| sink.lock().unwrap().push(h.seq);
            let listener_clone = listener;
            let admit = |ip: std::net::IpAddr| ip.is_loopback();
            // 单连接后退出，便于 join。
            let (stream, _) = listener_clone.accept().unwrap();
            let peer = stream.peer_addr().unwrap();
            assert!(admit(peer.ip()));
            let mut handler = handler;
            serve_connection(stream, &mut handler).unwrap();
        });

        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        for seq in 1..=3u64 {
            let h = header(seq, 4);
            send_frame(&mut stream, &h, &seq.to_be_bytes()[4..]).unwrap();
        }
        drop(stream);
        server.join().unwrap();
        assert_eq!(*hits.lock().unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn half_open_peer_does_not_block_frames_from_next_connection() {
        // P0-5/P0-6：第一条连接连上后一个字节都不发，accept 循环不能卡死在它身上；
        // 后续合法连接必须照样被逐帧投递。旧实现串行 serve_connection 会挂住，
        // 这里 1.5s  deadline 会直接失败。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&hits);
        thread::spawn(move || {
            let handler = move |h: FrameHeader, _p: Vec<u8>| sink.lock().unwrap().push(h.seq);
            let _ = serve_frames_gated(listener, |_| true, handler);
        });

        // 半开连接：连上后既不发数据，也不关闭。
        let _idle = TcpStream::connect(addr).unwrap();
        let mut live = TcpStream::connect(addr).unwrap();
        live.set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        for seq in 1..=3u64 {
            let h = header(seq, 4);
            send_frame(&mut live, &h, &seq.to_be_bytes()[4..]).unwrap();
        }

        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline && hits.lock().unwrap().len() < 3 {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            *hits.lock().unwrap(),
            vec![1, 2, 3],
            "半开连接不得阻塞后续连接的帧投递"
        );
    }

    #[test]
    fn loopback_1000_frames_no_reorder_no_loss() {
        // 设计 F6 验收项：1000 帧回环，无乱序、无丢帧、payload 逐字节一致。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        type Received = Arc<Mutex<Vec<(u64, Vec<u8>)>>>;
        let received: Received = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut handler = |h: FrameHeader, p: Vec<u8>| {
                sink.lock().unwrap().push((h.seq, p));
            };
            serve_connection(stream, &mut handler).unwrap();
        });

        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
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

    // ───────────── F7：渲染端下行通道（bridge → 渲染端） ─────────────

    fn spawn_render_server(hub: FrameHub) -> (std::net::SocketAddr, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            // 只放行本机；两个渲染端连完后测试结束，靠连接断开让 accept 继续阻塞即可。
            let _ = serve_render_channel(listener, |ip| ip.is_loopback(), hub);
        });
        (addr, handle)
    }

    #[test]
    fn render_channel_pushes_frames_to_connected_client() {
        let hub = FrameHub::new();
        let (addr, _server) = spawn_render_server(hub.clone());
        let client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // 等待订阅落地（订阅发生在 accept 之后，必须给它时间）。
        for _ in 0..100 {
            if hub.subscriber_count() == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(hub.subscriber_count(), 1, "连接后必须登记为订阅者");

        let h = header(1, 4);
        let report = hub.publish(h.clone(), vec![1, 2, 3, 4]);
        assert_eq!(report.delivered, 1);

        let mut reader = FrameReader::new(client.try_clone().unwrap());
        match reader.read_frame().unwrap() {
            FrameRead::Frame(got_h, payload) => {
                assert_eq!(got_h, h, "下行帧头必须原样送达");
                assert_eq!(payload, vec![1, 2, 3, 4]);
            }
            FrameRead::Eof => panic!("渲染端不应收到 EOF"),
        }
    }

    #[test]
    fn render_channel_broadcasts_to_two_clients() {
        let hub = FrameHub::new();
        let (addr, _server) = spawn_render_server(hub.clone());
        let mut a = TcpStream::connect(addr).unwrap();
        let mut b = TcpStream::connect(addr).unwrap();
        a.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        b.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        for _ in 0..100 {
            if hub.subscriber_count() == 2 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(hub.subscriber_count(), 2);

        hub.publish(header(9, 4), vec![9, 9, 9, 9]);
        for stream in [&mut a, &mut b] {
            let mut reader = FrameReader::new(stream.try_clone().unwrap());
            match reader.read_frame().unwrap() {
                FrameRead::Frame(got_h, payload) => {
                    assert_eq!(got_h.seq, 9);
                    assert_eq!(payload, vec![9, 9, 9, 9]);
                }
                FrameRead::Eof => panic!("两个渲染端都应收帧"),
            }
        }
    }

    #[test]
    fn render_channel_releases_slot_when_client_disconnects_without_frames() {
        let hub = FrameHub::new();
        let (addr, _server) = spawn_render_server(hub.clone());
        // 模拟健康自检：连上立刻关闭，全程不推帧（无挂载窗口的真实场景）。
        for expected in 1..=crate::frame_hub::MAX_SUBSCRIBERS {
            let client = TcpStream::connect(addr).unwrap();
            for _ in 0..100 {
                if hub.subscriber_count() == expected {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(
                hub.subscriber_count(),
                expected,
                "第 {} 个探测连接应登记",
                expected
            );
            drop(client);
        }
        // 旧实现只在推帧写失败时退订：没有帧就永久占满 4 个槽位。
        for _ in 0..100 {
            if hub.subscriber_count() == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            hub.subscriber_count(),
            0,
            "对端断开后必须退订，即使一帧都没推过"
        );

        // 名额释放后真实渲染端应能立刻订阅。
        let client = TcpStream::connect(addr).unwrap();
        for _ in 0..100 {
            if hub.subscriber_count() == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(hub.subscriber_count(), 1, "退订后新渲染端应能接入");
        drop(client);
    }

    #[test]
    fn render_channel_rejects_unadmitted_peer() {
        let hub = FrameHub::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let _ = serve_render_channel(listener, |_ip| false, hub);
        });
        let client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        // 被拒后连接被 shutdown：读到 EOF 或连接重置，二者都算"没给帧"。
        let mut reader = FrameReader::new(client.try_clone().unwrap());
        match reader.read_frame() {
            Ok(FrameRead::Eof) => {}
            Ok(FrameRead::Frame(_, _)) => panic!("被拒对端不得收到帧"),
            Err(_) => {}
        }
    }
}
