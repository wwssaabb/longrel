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

/// 视口像素坐标 → 被控端虚拟桌面物理像素坐标。
/// `rect` 已是物理像素（Windows 虚拟桌面坐标），SendInput 也需要物理像素，
/// 因此不做任何 DPI 换算。DPI 只影响 `rect` 的取值来源，不参与映射。
pub fn client_to_host(d: &VirtualDesktop, vp: Viewport, px: f64, py: f64) -> Option<(i32, i32)> {
    let b = d.bounds();
    let t = fit_transform(b, vp);
    let vx = ((px - t.offset_x) / t.scale) as i32 + b.x;
    let vy = ((py - t.offset_y) / t.scale) as i32 + b.y;
    if vx < b.x || vy < b.y || vx >= b.x + b.w as i32 || vy >= b.y + b.h as i32 {
        return None;
    }
    d.monitor_at(vx, vy)?;
    Some((vx, vy))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Normalized { pub x: u16, pub y: u16 }

/// 虚拟桌面物理像素 → SendInput 的 0..=65535 归一化绝对坐标。
/// 调用方必须同时设置 MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK。
pub fn to_sendinput(bounds: Rect, px: i32, py: i32) -> Normalized {
    let w = (bounds.w as i64 - 1).max(1);
    let h = (bounds.h as i64 - 1).max(1);
    let x = ((px as i64 - bounds.x as i64) * 65535 + w / 2) / w;
    let y = ((py as i64 - bounds.y as i64) * 65535 + h / 2) / h;
    Normalized {
        x: x.clamp(0, 65535) as u16,
        y: y.clamp(0, 65535) as u16,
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
    fn single_monitor_fixture_loads() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/fixtures/single_1080p.json"
        )).unwrap();
        let d = VirtualDesktop::from_json(&s);
        assert_eq!(d.monitors.len(), 1);
        assert_eq!(d.bounds(), Rect { x: 0, y: 0, w: 1920, h: 1080 });
        assert_eq!(d.monitor_at(1919, 1079).unwrap().id, "single");
        assert!(d.monitor_at(1920, 0).is_none());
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

    #[test]
    fn maps_client_to_second_monitor() {
        let d = VirtualDesktop::from_json(r#"{"monitors":[
          {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
          {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":144,"primary":false}
        ]}"#);
        let vp = Viewport { width: 1920, height: 540 };
        let p = client_to_host(&d, vp, 1500.0, 270.0).unwrap();
        assert_eq!(p, (3000, 540));
    }

    #[test]
    fn letterbox_click_returns_none() {
        // 双屏横排 3840x1080，视口 1920x1080 → scale=0.5, offset_y=270
        // 上方 0..270 为黑边区，点击 py=10 落在黑边内，应返回 None
        let d = VirtualDesktop::from_json(r#"{"monitors":[
          {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
          {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":96,"primary":false}
        ]}"#);
        let vp = Viewport { width: 1920, height: 1080 };
        assert_eq!(client_to_host(&d, vp, 100.0, 10.0), None);
    }

    #[test]
    fn topology_changed_recomputes_mapping() {
        let before = VirtualDesktop::from_json(r#"{"monitors":[
          {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
          {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":96,"primary":false}
        ]}"#);
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/fixtures/topology_changed.json"
        )).unwrap();
        let after = VirtualDesktop::from_json(&s);

        assert_eq!(before.bounds(), Rect { x: 0, y: 0, w: 3840, h: 1080 });
        assert_eq!(after.bounds(), Rect { x: 0, y: 0, w: 1280, h: 720 });
        assert_ne!(before.bounds(), after.bounds());

        let vp = Viewport { width: 1920, height: 1080 };
        let p_before = client_to_host(&before, vp, 1500.0, 270.0);
        let p_after = client_to_host(&after, vp, 1500.0, 270.0);
        assert_eq!(p_before, Some((3000, 0)));
        assert_eq!(p_after, Some((1000, 180)));
        assert_ne!(p_before, p_after);
    }

    #[test]
    fn normalizes_to_65535_range() {
        let b = Rect { x: 0, y: 0, w: 3840, h: 1080 };
        assert_eq!(to_sendinput(b, 0, 0), Normalized { x: 0, y: 0 });
        assert_eq!(to_sendinput(b, 3839, 1079), Normalized { x: 65535, y: 65535 });
    }

    #[test]
    fn normalizes_monotonically() {
        let b = Rect { x: 0, y: 0, w: 3840, h: 1080 };
        let a = to_sendinput(b, 1000, 500);
        let c = to_sendinput(b, 2000, 600);
        assert!(c.x > a.x && c.y > a.y);
    }

    #[test]
    fn normalizes_clamps_out_of_bounds() {
        let b = Rect { x: 0, y: 0, w: 3840, h: 1080 };
        assert_eq!(to_sendinput(b, -500, -500), Normalized { x: 0, y: 0 });
        assert_eq!(to_sendinput(b, 99999, 99999), Normalized { x: 65535, y: 65535 });
    }

    #[test]
    fn normalizes_with_negative_origin() {
        let b = Rect { x: -1920, y: -200, w: 3840, h: 1280 };
        assert_eq!(to_sendinput(b, -1920, -200), Normalized { x: 0, y: 0 });
        assert_eq!(to_sendinput(b, 1919, 1079), Normalized { x: 65535, y: 65535 });
    }
}
