#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect { pub x: i32, pub y: i32, pub w: u32, pub h: u32 }

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y
            && x < self.x + self.w as i32
            && y < self.y + self.h as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rect_contains_inside_point() {
        let r = Rect { x: 0, y: 0, w: 1920, h: 1080 };
        assert!(r.contains(100, 200));
        assert!(!r.contains(2000, 200));
    }
}
