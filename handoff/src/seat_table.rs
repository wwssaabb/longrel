//! 座位表：设备身份 ↔ 座位编号绑定。
//!
//! 规则（来自 `docs/UI-DRIVEN-REQUIREMENTS.md` R-MULTI-2）：
//! - seat 0 固定为本机，不分配设备
//! - 新设备取最小可用 seat；掉线保号；同 GUID 重连恢复原号
//! - `limit` 含本机，最小 2（本机 + 1 被控）

use crate::{Seat, DEFAULT_SEAT_LIMIT, LOCAL_SEAT};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 生成设备身份字符串。格式 `dev-{timestamp_ms:013x}-{counter:04x}`。
///
/// 这是无依赖的进程内唯一 ID，满足第一版「自生成 GUID」需求；
/// 正式部署若要求跨进程密码学唯一，可替换为 UUID v4（G9 配置层负责）。
pub fn new_device_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let counter = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("dev-{:013x}-{:04x}", ms, counter & 0xffff)
}

#[derive(Debug, Clone)]
struct Entry {
    device_id: String,
    name: String,
    connected: bool,
}

/// 座位表的可序列化快照（供 G2 配置持久化）。不含本机 seat 0。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatSnapshot {
    pub seat: Seat,
    pub device_id: String,
    pub name: String,
    pub connected: bool,
}

pub struct SeatTable {
    /// 下标即 seat；0 是本机的固定占位。
    entries: Vec<Option<Entry>>,
    limit: usize,
}

impl Default for SeatTable {
    fn default() -> Self {
        Self::new()
    }
}

impl SeatTable {
    pub fn new() -> Self {
        Self::with_limit(DEFAULT_SEAT_LIMIT)
    }

    pub fn with_limit(limit: usize) -> Self {
        let limit = limit.max(2);
        let mut entries: Vec<Option<Entry>> = vec![None; limit];
        entries[LOCAL_SEAT as usize] = Some(Entry {
            device_id: String::new(),
            name: "本机".to_string(),
            connected: true,
        });
        Self { entries, limit }
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    /// 已连接的被控端数量（不含本机）。
    pub fn connected_count(&self) -> usize {
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, e)| e.as_ref().is_some_and(|x| x.connected))
            .count()
    }

    /// 返回 (名字, 是否在线)。seat 0 恒为 ("本机", true)。
    pub fn device_at(&self, seat: Seat) -> Option<(&str, bool)> {
        self.entries
            .get(usize::from(seat))?
            .as_ref()
            .map(|e| (e.name.as_str(), e.connected))
    }

    /// 按设备身份查 seat（含掉线但保号的设备）。
    pub fn seat_of(&self, device_id: &str) -> Option<Seat> {
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, e)| e.as_ref().is_some_and(|x| x.device_id == device_id))
            .map(|(i, _)| i as Seat)
    }

    /// 注册或重连设备，返回分配的 seat；满员返回 None。
    /// 同 ID 重复注册视为重连（恢复在线、更新名字）。
    pub fn register(&mut self, device_id: &str, name: &str) -> Option<Seat> {
        if let Some(seat) = self.seat_of(device_id) {
            if let Some(entry) = self.entries[usize::from(seat)].as_mut() {
                entry.connected = true;
                entry.name = name.to_string();
            }
            return Some(seat);
        }
        let slot = (1..self.limit).find(|&i| self.entries[i].is_none())?;
        self.entries[slot] = Some(Entry {
            device_id: device_id.to_string(),
            name: name.to_string(),
            connected: true,
        });
        Some(slot as Seat)
    }

    /// 掉线：保留设备与 seat 绑定，仅标记离线。
    pub fn disconnect(&mut self, seat: Seat) {
        if let Some(entry) = self
            .entries
            .get_mut(usize::from(seat))
            .and_then(|e| e.as_mut())
        {
            entry.connected = false;
        }
    }

    /// 导出被控座位快照（跳过本机与空位），供配置层序列化。
    pub fn export(&self) -> Vec<SeatSnapshot> {
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(seat, slot)| {
                slot.as_ref().map(|e| SeatSnapshot {
                    seat: seat as Seat,
                    device_id: e.device_id.clone(),
                    name: e.name.clone(),
                    connected: e.connected,
                })
            })
            .collect()
    }

    /// 从快照恢复座位绑定。非法 seat（0 或越界）与重复 seat 被忽略。
    pub fn restore(&mut self, snapshot: &[SeatSnapshot]) {
        for i in 1..self.entries.len() {
            self.entries[i] = None;
        }
        for item in snapshot {
            let seat = usize::from(item.seat);
            if seat == 0 || seat >= self.limit || self.entries[seat].is_some() {
                continue;
            }
            self.entries[seat] = Some(Entry {
                device_id: item.device_id.clone(),
                name: item.name.clone(),
                connected: item.connected,
            });
        }
    }
}
