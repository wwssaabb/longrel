#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Local,
    Remote,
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
    pub owner: Owner,
    pub modifiers: Modifiers,
    pub clipboard_owner: Owner,
    last_seq: u64,
}

impl Handoff {
    pub fn new() -> Self {
        Self {
            owner: Owner::Local,
            modifiers: Modifiers::default(),
            clipboard_owner: Owner::Local,
            last_seq: 0,
        }
    }

    /// 返回 Some(new_owner) 表示已切换；None 表示重复 seq，已忽略。
    pub fn switch(&mut self, seq: u64) -> Option<Owner> {
        if seq == self.last_seq {
            return None;
        }
        self.last_seq = seq;
        self.owner = match self.owner {
            Owner::Local => Owner::Remote,
            Owner::Remote => Owner::Local,
        };
        Some(self.owner)
    }

    pub fn on_switch_with_modifiers(&mut self, seq: u64) -> Vec<HandoffEvent> {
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
        self.switch(seq);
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
