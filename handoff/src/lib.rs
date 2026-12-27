/// 座位编号。0 = 本机，1..N = 按连接顺序的被控端。
///
/// D11 把 Owner 二值泛化为 N 值：Owner 保留为粗粒度（本地/远端）兼容视图，
/// seat 才是切换的真实目标。第一版上限由 `DEFAULT_SEAT_LIMIT` 给出（3 台 = 本机 + 2 被控）。
pub type Seat = u8;

pub const LOCAL_SEAT: Seat = 0;
pub const DEFAULT_SEAT_LIMIT: usize = 3;

pub mod seat_table;

pub use seat_table::{new_device_id, SeatSnapshot, SeatTable};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Local,
    Remote,
}

impl From<Seat> for Owner {
    fn from(seat: Seat) -> Self {
        if seat == LOCAL_SEAT {
            Owner::Local
        } else {
            Owner::Remote
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub mouse_left: bool,
    pub mouse_right: bool,
}

pub struct Handoff {
    /// 粗粒度兼容视图：Local = seat 0，Remote = seat > 0。
    pub owner: Owner,
    /// 当前焦点座位。
    seat: Seat,
    /// 座位上限（含本机），最小 2。
    seat_limit: usize,
    pub modifiers: Modifiers,
    pub clipboard_owner: Owner,
    last_seq: u64,
}

impl Default for Handoff {
    fn default() -> Self {
        Self::new()
    }
}

impl Handoff {
    pub fn new() -> Self {
        Self::with_seat_limit(DEFAULT_SEAT_LIMIT)
    }

    /// limit 含本机；小于 2 时夹到 2（至少本机 + 1 被控）。
    pub fn with_seat_limit(limit: usize) -> Self {
        Self {
            owner: Owner::Local,
            seat: LOCAL_SEAT,
            seat_limit: limit.max(2),
            modifiers: Modifiers::default(),
            clipboard_owner: Owner::Local,
            last_seq: 0,
        }
    }

    pub fn seat(&self) -> Seat {
        self.seat
    }

    pub fn seat_limit(&self) -> usize {
        self.seat_limit
    }

    /// 切到指定座位。返回 Some(new_seat) 表示已切换；None 表示重复 seq 或座位越界。
    pub fn switch_to(&mut self, seq: u64, target: Seat) -> Option<Seat> {
        if seq == self.last_seq {
            return None;
        }
        if usize::from(target) >= self.seat_limit {
            return None;
        }
        self.last_seq = seq;
        self.seat = target;
        self.owner = Owner::from(target);
        Some(self.seat)
    }

    /// 旧接口：二值翻转（本机 ↔ 座位 1）。新代码应优先用 `switch_to`。
    pub fn switch(&mut self, seq: u64) -> Option<Owner> {
        if seq == self.last_seq {
            return None;
        }
        let target = if self.seat == LOCAL_SEAT {
            1
        } else {
            LOCAL_SEAT
        };
        self.switch_to(seq, target)?;
        Some(self.owner)
    }

    pub fn on_switch_with_modifiers(&mut self, seq: u64) -> Vec<HandoffEvent> {
        let target = if self.seat == LOCAL_SEAT {
            1
        } else {
            LOCAL_SEAT
        };
        self.on_switch_to_with_modifiers(seq, target)
    }

    /// 带修饰键释放的定向切换。重复 seq / 越界座位不释放修饰键。
    pub fn on_switch_to_with_modifiers(&mut self, seq: u64, target: Seat) -> Vec<HandoffEvent> {
        if seq == self.last_seq || usize::from(target) >= self.seat_limit {
            return Vec::new();
        }
        let mut events = Vec::with_capacity(6);
        if self.modifiers.ctrl {
            events.push(HandoffEvent::InjectKeyUp(Key::Ctrl));
        }
        if self.modifiers.alt {
            events.push(HandoffEvent::InjectKeyUp(Key::Alt));
        }
        if self.modifiers.shift {
            events.push(HandoffEvent::InjectKeyUp(Key::Shift));
        }
        if self.modifiers.win {
            events.push(HandoffEvent::InjectKeyUp(Key::Win));
        }
        if self.modifiers.mouse_left || self.modifiers.mouse_right {
            events.push(HandoffEvent::ReleaseMouseButtons);
        }
        self.modifiers = Modifiers::default();
        self.switch_to(seq, target);
        events.push(HandoffEvent::RestoreFocus);
        events
    }

    pub fn on_clipboard_changed(&mut self, writer: Owner) -> Vec<HandoffEvent> {
        self.clipboard_owner = writer;
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum HandoffEvent {
    InjectKeyUp(Key),
    ReleaseMouseButtons,
    RestoreFocus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Ctrl,
    Alt,
    Shift,
    Win,
}

impl Key {
    /// 映射到 Windows 虚拟键码，供 SendInput 的 wVk 使用
    pub fn to_vk(self) -> u16 {
        match self {
            Key::Ctrl => 0x11,  // VK_CONTROL
            Key::Alt => 0x12,   // VK_MENU
            Key::Shift => 0x10, // VK_SHIFT
            Key::Win => 0x5B,   // VK_LWIN
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_flips_owner() {
        let mut h = Handoff::new();
        assert_eq!(h.switch(1), Some(Owner::Remote));
        assert_eq!(h.switch(2), Some(Owner::Local));
    }

    #[test]
    fn duplicate_seq_is_ignored() {
        let mut h = Handoff::new();
        assert_eq!(h.switch(5), Some(Owner::Remote));
        assert_eq!(h.switch(5), None);
        assert_eq!(h.owner, Owner::Remote);
    }

    #[test]
    fn releases_held_modifiers_on_switch() {
        let mut h = Handoff::new();
        h.modifiers.ctrl = true;
        h.modifiers.alt = true;
        h.modifiers.win = true;
        h.modifiers.mouse_left = true;
        let events = h.on_switch_with_modifiers(1);
        assert!(events.contains(&HandoffEvent::InjectKeyUp(Key::Ctrl)));
        assert!(events.contains(&HandoffEvent::InjectKeyUp(Key::Alt)));
        assert!(events.contains(&HandoffEvent::InjectKeyUp(Key::Win)));
        assert!(events.contains(&HandoffEvent::ReleaseMouseButtons));
        assert!(events.contains(&HandoffEvent::RestoreFocus));
        assert!(!h.modifiers.ctrl && !h.modifiers.alt && !h.modifiers.win);
        assert!(!h.modifiers.mouse_left);
    }

    #[test]
    fn key_to_vk_matches_win32_codes() {
        assert_eq!(Key::Ctrl.to_vk(), 0x11);
        assert_eq!(Key::Alt.to_vk(), 0x12);
        assert_eq!(Key::Shift.to_vk(), 0x10);
        assert_eq!(Key::Win.to_vk(), 0x5B);
    }

    #[test]
    fn clipboard_follows_owner() {
        let mut h = Handoff::new();
        h.switch(1);
        let events = h.on_clipboard_changed(Owner::Remote);
        assert_eq!(h.clipboard_owner, Owner::Remote);
        assert!(events.is_empty());
    }
}
