//! D10 阻塞 2：bridge 生成的 InjectKeyUp 事件必须有消费方执行物理释放。
//!
//! RED → GREEN：当前 bridge 只把 keyup 回送给发送方连接（D9 hook 发完即关，
//! 收不到），没有任何代码调用 SendInput。本测试要求 serve_with_injector 在
//! keyup(ctrl) + switch 后真正调用注入器释放 Ctrl，且遵守 seq 幂等。

use kvm_bridge::{serve_with_injector, Key, KeyInjector};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone, Default)]
struct RecordingInjector {
    keys: Arc<Mutex<Vec<Key>>>,
}

impl KeyInjector for RecordingInjector {
    fn inject_key_up(&self, key: Key) {
        self.keys.lock().unwrap().push(key);
    }
}

fn start_server(injector: RecordingInjector) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = serve_with_injector(listener, injector);
    });
    addr
}

/// 模拟 D9 hook：每条消息新建一条连接，发完即关（不等响应）。
fn fire_and_forget(addr: std::net::SocketAddr, line: &str) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    writeln!(stream, "{}", line).unwrap();
    stream.flush().unwrap();
    // 读完 bridge 回送，模拟真实 hook 的行为（虽然 hook 不读，读掉避免 RST）
    let mut reader = BufReader::new(stream);
    loop {
        let mut buf = String::new();
        match reader.read_line(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if buf.trim().starts_with("\"type\":\"ack\"")
                    || buf.contains("\"type\":\"ack\"") {
                    break;
                }
            }
        }
    }
}

fn wait_for_keys(rec: &RecordingInjector, min: usize) -> Vec<Key> {
    for _ in 0..20 {
        let keys = rec.keys.lock().unwrap().clone();
        if keys.len() >= min {
            return keys;
        }
        drop(keys);
        thread::sleep(Duration::from_millis(20));
    }
    rec.keys.lock().unwrap().clone()
}

#[test]
fn keyup_then_switch_injects_ctrl_keyup() {
    let rec = RecordingInjector::default();
    let addr = start_server(rec.clone());

    // D9 hook 协议顺序：keyup ctrl(seq=1) → switch remote(seq=2)，各占一条新连接
    fire_and_forget(addr, r#"{"type":"hello","role":"controller","seq":0}"#);
    fire_and_forget(addr, r#"{"type":"keyup","key":"ctrl","seq":1}"#);
    fire_and_forget(addr, r#"{"type":"switch","to":"remote","seq":2}"#);

    let keys = wait_for_keys(&rec, 1);
    assert!(
        keys.contains(&Key::Ctrl),
        "switch 应触发物理释放 Ctrl，实际注入: {:?}",
        keys
    );
}

#[test]
fn switch_without_keyup_does_not_inject() {
    let rec = RecordingInjector::default();
    let addr = start_server(rec.clone());

    // 没有 keyup 标记，修饰键集合为空，不应误注入任何释放
    fire_and_forget(addr, r#"{"type":"switch","to":"remote","seq":1}"#);
    thread::sleep(Duration::from_millis(120));

    assert!(
        rec.keys.lock().unwrap().is_empty(),
        "无 keyup 时不应注入修饰键释放，实际: {:?}",
        rec.keys.lock().unwrap()
    );
}

#[test]
fn duplicate_seq_across_connections_injects_once() {
    let rec = RecordingInjector::default();
    let addr = start_server(rec.clone());

    fire_and_forget(addr, r#"{"type":"keyup","key":"ctrl","seq":1}"#);
    fire_and_forget(addr, r#"{"type":"switch","to":"remote","seq":2}"#);
    // 跨连接重发同一 seq 不应重复注入（幂等）
    fire_and_forget(addr, r#"{"type":"switch","to":"remote","seq":2}"#);
    thread::sleep(Duration::from_millis(150));

    let keys = rec.keys.lock().unwrap().clone();
    assert_eq!(
        keys.iter().filter(|k| **k == Key::Ctrl).count(),
        1,
        "重复 seq 只应注入一次 Ctrl 释放，实际: {:?}",
        keys
    );
}

#[test]
fn switch_to_injects_marked_modifier() {
    let rec = RecordingInjector::default();
    let addr = start_server(rec.clone());

    fire_and_forget(addr, r#"{"type":"keyup","key":"alt","seq":1}"#);
    fire_and_forget(addr, r#"{"type":"switch_to","seat":1,"seq":2}"#);

    let keys = wait_for_keys(&rec, 1);
    assert!(
        keys.contains(&Key::Alt),
        "switch_to 也应触发已标记修饰键的物理释放，实际: {:?}",
        keys
    );
}
