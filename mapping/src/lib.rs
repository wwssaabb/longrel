use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Rect { pub x: i32, pub y: i32, pub w: u32, pub h: u32 }

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y
            && x < self.x + self.w as i32
            && y < self.y + self.h as i32
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Monitor {
    pub id: String,
    pub rect: Rect,
    pub dpi: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VirtualDesktop { pub monitors: Vec<Monitor> }

impl VirtualDesktop {
    pub fn from_json(s: &str) -> Self { serde_json::from_str(s).unwrap() }
    pub fn bounds(&self) -> Rect {
        let min_x = self.monitors.iter().map(|m| m.rect.x).min().unwrap();
        let min_y = self.monitors.iter().map(|m| m.rect.y).min().unwrap();
        let max_x = self.monitors.iter().map(|m| m.rect.x + m.rect.w as i32).max().unwrap();
        let max_y = self.monitors.iter().map(|m| m.rect.y + m.rect.h as i32).max().unwrap();
        Rect { x: min_x, y: min_y, w: (max_x - min_x) as u32, h: (max_y - min_y) as u32 }
    }
    pub fn monitor_at(&self, x: i32, y: i32) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.rect.contains(x, y))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Viewport { pub width: u32, pub height: u32 }

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform { pub scale: f64, pub offset_x: f64, pub offset_y: f64 }

pub fn fit_transform(bounds: Rect, vp: Viewport) -> Transform {
    let scale = (vp.width as f64 / bounds.w as f64)
        .min(vp.height as f64 / bounds.h as f64);
    let offset_x = (vp.width as f64 - bounds.w as f64 * scale) / 2.0;
    let offset_y = (vp.height as f64 - bounds.h as f64 * scale) / 2.0;
    Transform { scale, offset_x, offset_y }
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

    #[test]
    fn parses_dual_monitor_layout() {
        let d = VirtualDesktop::from_json(r#"{"monitors":[
            {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
            {"id":"b","rect":{"x":1920,"y":0,"w":2560,"h":1440},"dpi":144,"primary":false}
        ]}"#);
        assert_eq!(d.monitors.len(), 2);
        assert_eq!(d.bounds(), Rect { x: 0, y: 0, w: 4480, h: 1440 });
        assert_eq!(d.monitor_at(2000, 100).unwrap().id, "b");
    }

    #[test]
    fn handles_negative_origin() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/fixtures/negative_origin.json"
        )).unwrap();
        let d = VirtualDesktop::from_json(&s);
        assert_eq!(d.bounds(), Rect { x: -1920, y: -200, w: 3840, h: 1280 });
        assert_eq!(d.monitor_at(-1000, 0).unwrap().id, "left");
    }

    #[test]
    fn letterbox_transform() {
        let t = fit_transform(
            Rect { x: 0, y: 0, w: 3840, h: 1080 },
            Viewport { width: 1920, height: 1080 },
        );
        assert_eq!(t.scale, 0.5);
        assert_eq!(t.offset_x, 0.0);
        assert_eq!(t.offset_y, 270.0);
    }
}
