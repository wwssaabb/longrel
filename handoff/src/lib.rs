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
}
