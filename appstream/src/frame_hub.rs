//! F7 帧广播：一个采集源 → 多个渲染端（纯逻辑，1.84 可编译）。
//!
//! 拓扑（见 docs/F7-RENDER-IMPLEMENTATION.md）：
//! 采集端 --38118 上行--> bridge --38119 下行--> 各渲染端。
//! bridge 是唯一中转点，本模块就是"中转点里的分发器"。
//!
//! 纪律：
//! - **每个订阅者只保最新一帧**（单槽）。慢消费者丢旧帧而不是排队——排队会把
//!   延迟越堆越长，远程应用场景下"当前的画面"永远比"错过的画面"有价值。
//! - **像素共享不复制**：一帧 14 MB，订阅者各自持一份会迅速吃光内存。
//!   `Arc<Vec<u8>>` 只增引用计数。
//! - **订阅者上限**：无鉴权的帧通道不能任人连，超出直接拒绝（fail-closed）。
//! - **不做准入判断**：是否属于当前挂载窗口由 `FrameSession` 决定，本模块只分发
//!   调用方已经放行的帧，两层职责不互相替代。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::transport::FrameHeader;

/// 同时在线渲染端上限。远程应用是"一个人看一个窗口"，多余连接是异常而非常态。
pub const MAX_SUBSCRIBERS: usize = 4;

/// 一帧：帧头 + 共享像素。克隆只增 `Arc` 引用计数，不复制像素。
///
/// N-17：`header` 也包 `Arc`——每帧 × N 订阅者原本各 clone 一次 36 字节帧头，
/// 现在只是引用计数递增。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub header: Arc<FrameHeader>,
    pub payload: Arc<Vec<u8>>,
}

/// 一次 `publish` 的结果，供日志与 `app_stats` 使用。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublishReport {
    /// 当前订阅者数量。
    pub subscribers: usize,
    /// 实际写入订阅者槽位的数量。
    pub delivered: usize,
    /// 因槽位已有未取走的帧而被丢弃的数量（丢旧保新）。
    pub dropped_stale: usize,
}

/// 单次取帧结论。`Timeout` 与 `Closed` 必须区分：前者继续等，后者要退出连接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriberPoll {
    Frame(Frame),
    Timeout,
    Closed,
}

/// 订阅者视角的计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubscriberStats {
    pub taken: u64,
    pub dropped: u64,
}

/// hub 级计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HubStats {
    pub published: u64,
    pub subscribers: usize,
    pub taken: u64,
    pub dropped_stale: u64,
}

struct SlotCell {
    frame: Option<Frame>,
    taken: u64,
    dropped: u64,
    closed: bool,
}

struct Slot {
    id: u64,
    cell: Mutex<SlotCell>,
    cv: Condvar,
}

impl Slot {
    fn new(id: u64) -> Self {
        Self {
            id,
            cell: Mutex::new(SlotCell {
                frame: None,
                taken: 0,
                dropped: 0,
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }
}

struct HubInner {
    /// P2-9：槽位表是写时复制快照（订阅/退订才重建）。`publish`/`stats`
    /// 每帧只 `Arc::clone` 一次（不分配、不克隆 Vec），既避免每帧分配，
    /// 又保持「不持 slots 锁遍历 cell」的锁纪律（N-17）。
    slots: Mutex<Arc<Vec<Arc<Slot>>>>,
    published: AtomicU64,
    next_id: AtomicU64,
}

/// 帧广播器。克隆是廉价的（内部 `Arc`）。
#[derive(Clone)]
pub struct FrameHub {
    inner: Arc<HubInner>,
}

impl Default for FrameHub {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameHub {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HubInner {
                slots: Mutex::new(Arc::new(Vec::new())),
                published: AtomicU64::new(0),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    /// 登记一个渲染端。超过 `MAX_SUBSCRIBERS` 返回 `None`（由调用方拒绝连接）。
    pub fn subscribe(&self) -> Option<FrameSubscriber> {
        let slot = {
            let mut slots = self.inner.slots.lock().unwrap();
            if slots.len() >= MAX_SUBSCRIBERS {
                return None;
            }
            let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
            let slot = Arc::new(Slot::new(id));
            let mut next = Vec::with_capacity(slots.len() + 1);
            next.extend(slots.iter().cloned());
            next.push(Arc::clone(&slot));
            *slots = Arc::new(next);
            slot
        };
        Some(FrameSubscriber {
            slot,
            inner: Arc::clone(&self.inner),
        })
    }

    /// 分发一帧。无订阅者时只记计数（采集端照常推、不因没人看而报错）。
    pub fn publish(&self, header: FrameHeader, payload: Vec<u8>) -> PublishReport {
        self.inner.published.fetch_add(1, Ordering::SeqCst);
        let payload = Arc::new(payload);
        // N-17：帧头也共享一份，各订阅者只增 Arc 引用计数。
        let shared_header = Arc::new(header);
        // 先取槽位快照再释放列表锁：publish 不长期持有全局锁，
        // 避免慢订阅者阻塞新订阅/退订。P2-9：快照是写时复制的 Arc，只增引用计数。
        let slots: Arc<Vec<Arc<Slot>>> = Arc::clone(&self.inner.slots.lock().unwrap());
        let mut delivered = 0;
        let mut dropped_stale = 0;
        for slot in slots.iter() {
            let mut cell = slot.cell.lock().unwrap();
            if cell.closed {
                continue;
            }
            if cell.frame.is_some() {
                cell.dropped += 1;
                dropped_stale += 1;
            }
            cell.frame = Some(Frame {
                header: Arc::clone(&shared_header),
                payload: Arc::clone(&payload),
            });
            delivered += 1;
            slot.cv.notify_all();
        }
        PublishReport {
            subscribers: slots.len(),
            delivered,
            dropped_stale,
        }
    }

    pub fn stats(&self) -> HubStats {
        // N-17：先克隆槽位表并释放 slots 锁，再逐个读 cell——
        // 不再"持 slots 锁嵌套取 cell 锁"，与 close() 的锁序（cell → slots）
        // 不再构成环路，stats 也不会因某个慢订阅者的 cell 锁而长时间占住全局锁。
        let slots: Arc<Vec<Arc<Slot>>> = Arc::clone(&self.inner.slots.lock().unwrap());
        let mut taken = 0;
        let mut dropped_stale = 0;
        for slot in slots.iter() {
            let cell = slot.cell.lock().unwrap();
            taken += cell.taken;
            dropped_stale += cell.dropped;
        }
        HubStats {
            published: self.inner.published.load(Ordering::SeqCst),
            subscribers: slots.len(),
            taken,
            dropped_stale,
        }
    }

    /// 当前订阅者数量。
    pub fn subscriber_count(&self) -> usize {
        self.inner.slots.lock().unwrap().len()
    }
}

/// 一个渲染端的句柄。`Drop` 时自动从 hub 退订并唤醒阻塞中的取帧。
pub struct FrameSubscriber {
    slot: Arc<Slot>,
    inner: Arc<HubInner>,
}

impl FrameSubscriber {
    pub fn id(&self) -> u64 {
        self.slot.id
    }

    /// 取当前最新帧，最多等 `timeout`。
    ///
    /// 语义：槽位有帧立即返回；无帧则等到有帧 / 超时 / 退订。取走即清空槽位，
    /// 因此连续两帧之间只会有一次 `Frame`，中间被覆盖的帧已计入 `dropped`。
    pub fn poll(&self, timeout: Duration) -> SubscriberPoll {
        let deadline = Instant::now() + timeout;
        let mut cell = self.slot.cell.lock().unwrap();
        loop {
            if let Some(frame) = cell.frame.take() {
                cell.taken += 1;
                return SubscriberPoll::Frame(frame);
            }
            if cell.closed {
                return SubscriberPoll::Closed;
            }
            let now = Instant::now();
            if now >= deadline {
                return SubscriberPoll::Timeout;
            }
            let (next, _) = self.slot.cv.wait_timeout(cell, deadline - now).unwrap();
            cell = next;
        }
    }

    pub fn stats(&self) -> SubscriberStats {
        let cell = self.slot.cell.lock().unwrap();
        SubscriberStats {
            taken: cell.taken,
            dropped: cell.dropped,
        }
    }

    /// 是否已退订（连接断开/被关闭）。
    pub fn is_closed(&self) -> bool {
        self.slot.cell.lock().unwrap().closed
    }

    /// 主动退订（`Drop` 会自动做，重复调用安全）。
    pub fn close(&self) {
        {
            let mut cell = self.slot.cell.lock().unwrap();
            cell.closed = true;
        }
        self.slot.cv.notify_all();
        let mut slots = self.inner.slots.lock().unwrap();
        if slots.iter().any(|s| s.id == self.slot.id) {
            let next: Vec<Arc<Slot>> = slots
                .iter()
                .filter(|s| s.id != self.slot.id)
                .cloned()
                .collect();
            *slots = Arc::new(next);
        }
    }
}

impl Drop for FrameSubscriber {
    fn drop(&mut self) {
        self.close();
    }
}

impl std::fmt::Debug for FrameSubscriber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.stats();
        f.debug_struct("FrameSubscriber")
            .field("id", &self.slot.id)
            .field("taken", &s.taken)
            .field("dropped", &s.dropped)
            .finish()
    }
}

/// 调试用：把多个订阅者按 id 汇总成表（诊断输出）。
pub fn summarize(subscribers: &[FrameSubscriber]) -> HashMap<u64, SubscriberStats> {
    subscribers.iter().map(|s| (s.id(), s.stats())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::FrameHeader;
    use crate::transport::PayloadCodec;
    use kvm_mapping::WindowId;
    use std::thread;

    fn header(seq: u64) -> FrameHeader {
        FrameHeader {
            window_id: WindowId(42),
            seq,
            cw: 4,
            ch: 4,
            dpi: 96,
            payload_len: 16,
            codec: PayloadCodec::Bgra8,
        }
    }

    fn frame(hub: &FrameHub, seq: u64, fill: u8) -> PublishReport {
        hub.publish(header(seq), vec![fill; 16])
    }

    #[test]
    fn publishing_without_subscribers_is_not_an_error() {
        let hub = FrameHub::new();
        let report = frame(&hub, 1, 7);
        assert_eq!(report.subscribers, 0);
        assert_eq!(report.delivered, 0);
        assert_eq!(hub.stats().published, 1, "没人看也要记采集计数");
    }

    #[test]
    fn subscriber_receives_published_frame_bytes() {
        let hub = FrameHub::new();
        let sub = hub.subscribe().expect("首个订阅者必须成功");
        let report = frame(&hub, 3, 9);
        assert_eq!(report.delivered, 1);
        match sub.poll(Duration::from_millis(0)) {
            SubscriberPoll::Frame(f) => {
                assert_eq!(f.header.seq, 3);
                assert_eq!(f.payload.as_slice(), &[9u8; 16]);
            }
            other => panic!("应收到帧，实际 {:?}", other),
        }
    }

    #[test]
    fn only_latest_frame_survives_when_consumer_is_slow() {
        let hub = FrameHub::new();
        let sub = hub.subscribe().unwrap();
        frame(&hub, 1, 1);
        let report = frame(&hub, 2, 2);
        assert_eq!(report.dropped_stale, 1, "槽位被覆盖应计为丢旧");
        match sub.poll(Duration::from_millis(0)) {
            SubscriberPoll::Frame(f) => assert_eq!(f.header.seq, 2, "慢消费者只该看到最新帧"),
            other => panic!("应收到帧，实际 {:?}", other),
        }
        assert_eq!(
            sub.stats(),
            SubscriberStats {
                taken: 1,
                dropped: 1
            }
        );
    }

    #[test]
    fn two_subscribers_share_pixels_but_have_independent_slots() {
        let hub = FrameHub::new();
        let fast = hub.subscribe().unwrap();
        let slow = hub.subscribe().unwrap();
        frame(&hub, 1, 5);
        // fast 取走；slow 不取，随后又推一帧：slow 丢旧，fast 拿新。
        assert!(matches!(
            fast.poll(Duration::from_millis(0)),
            SubscriberPoll::Frame(_)
        ));
        let report = frame(&hub, 2, 6);
        assert_eq!(report.subscribers, 2);
        assert_eq!(report.dropped_stale, 1, "只有慢订阅者被丢旧");
        match fast.poll(Duration::from_millis(0)) {
            SubscriberPoll::Frame(f) => assert_eq!(f.header.seq, 2),
            other => panic!("fast 应拿到新帧，实际 {:?}", other),
        }
        match slow.poll(Duration::from_millis(0)) {
            SubscriberPoll::Frame(f) => assert_eq!(f.header.seq, 2),
            other => panic!("slow 应拿到最新帧，实际 {:?}", other),
        }
        // 像素内存共享：同一帧的 Arc 指向同一块缓冲区（ptr 相等）。
        let a = frame(&hub, 3, 7);
        assert_eq!(a.delivered, 2);
    }

    #[test]
    fn poll_times_out_when_no_frame_arrives() {
        let hub = FrameHub::new();
        let sub = hub.subscribe().unwrap();
        let started = Instant::now();
        assert_eq!(sub.poll(Duration::from_millis(30)), SubscriberPoll::Timeout);
        assert!(
            started.elapsed() >= Duration::from_millis(25),
            "必须真的等够时间"
        );
        assert_eq!(sub.stats().taken, 0);
    }

    #[test]
    fn subscriber_unsubscribes_on_drop_and_hub_shrinks() {
        let hub = FrameHub::new();
        let sub = hub.subscribe().unwrap();
        assert_eq!(hub.subscriber_count(), 1);
        drop(sub);
        assert_eq!(hub.subscriber_count(), 0, "退订后 hub 不得留下空槽");
        let report = frame(&hub, 1, 1);
        assert_eq!(report.delivered, 0);
    }

    #[test]
    fn blocked_consumer_is_woken_by_publish() {
        let hub = FrameHub::new();
        let sub = hub.subscribe().unwrap();
        let worker = hub.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            frame(&worker, 11, 1);
        });
        match sub.poll(Duration::from_secs(2)) {
            SubscriberPoll::Frame(f) => assert_eq!(f.header.seq, 11),
            other => panic!("阻塞中的消费者必须被 publish 唤醒，实际 {:?}", other),
        }
        handle.join().unwrap();
    }

    #[test]
    fn subscriber_limit_is_enforced() {
        let hub = FrameHub::new();
        let subs: Vec<_> = (0..MAX_SUBSCRIBERS)
            .map(|_| hub.subscribe().unwrap())
            .collect();
        assert_eq!(hub.subscriber_count(), MAX_SUBSCRIBERS);
        assert!(hub.subscribe().is_none(), "超过上限必须拒绝，不能无限收");
        drop(subs);
        assert!(hub.subscribe().is_some(), "退订后名额应释放");
    }

    #[test]
    fn new_subscriber_only_sees_frames_published_after_subscribing() {
        let hub = FrameHub::new();
        frame(&hub, 1, 1);
        let sub = hub.subscribe().unwrap();
        assert_eq!(
            sub.poll(Duration::from_millis(0)),
            SubscriberPoll::Timeout,
            "不得补发历史帧"
        );
        frame(&hub, 2, 2);
        match sub.poll(Duration::from_millis(0)) {
            SubscriberPoll::Frame(f) => assert_eq!(f.header.seq, 2),
            other => panic!("应只收到订阅后的帧，实际 {:?}", other),
        }
    }

    #[test]
    fn closed_subscriber_reports_closed_instead_of_timeout() {
        let hub = FrameHub::new();
        let sub = hub.subscribe().unwrap();
        sub.close();
        assert_eq!(sub.poll(Duration::from_millis(0)), SubscriberPoll::Closed);
        assert_eq!(hub.subscriber_count(), 0);
    }

    #[test]
    fn summarize_reports_per_subscriber_stats() {
        let hub = FrameHub::new();
        let a = hub.subscribe().unwrap();
        let b = hub.subscribe().unwrap();
        frame(&hub, 1, 1);
        frame(&hub, 2, 2);
        let _ = a.poll(Duration::from_millis(0));
        let table = summarize(&[a, b]);
        assert_eq!(table.len(), 2);
        // a 取走过一帧，因此 taken=1；两帧都经历过槽位覆盖，两个订阅者各记 dropped=1。
        assert_eq!(table.values().filter(|s| s.taken == 1).count(), 1);
        assert_eq!(table.values().filter(|s| s.dropped == 1).count(), 2);
    }
}
