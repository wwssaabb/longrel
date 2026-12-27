//! 坐标映射公共层。
//!
//! - **窗口级映射**（`window_to_host`/`to_sendinput` 及 `Rect`/`WindowId`/`WindowInfo`/`FrameMeta`/`AppInput`）：
//!   appstream/bridge 生产路径正在使用，不可删除。
//! - **整屏多屏映射**（`Monitor`/`VirtualDesktop`/`fit_transform`/`client_to_host`）：
//!   当前未接线，按 2026-12-28 结论**保留作为后续整屏方向资产**（见
//!   `docs/SELF-FULLSCREEN-DESIGN.md`、`docs/STRATEGIC-DECISIONS-2026-12-08.md` 决策 1 结论更新），
//!   不要当作死代码删除；P2-1~4 已修。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    /// 半开区间命中判定。用 i64 计算上界，避免 w/h 接近 u32::MAX 时
    /// `x + w as i32` 回绕成负数导致 contains 恒 false（P2-3）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        let x = x as i64;
        let y = y as i64;
        let rx = self.x as i64;
        let ry = self.y as i64;
        x >= rx && y >= ry && x < rx + self.w as i64 && y < ry + self.h as i64
    }
}

// ---- F1：应用映射公共类型（下沉到 mapping 以避免 appstream ↔ mapping 循环依赖）----

/// 窗口句柄的可传输表示。Windows 上取 HWND 的数值（usize → u64）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowId(pub u64);

/// 可映射窗口的清单项。`rect` 为**客户区**的屏幕物理像素坐标（已含 DPI 影响）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    pub title: String,
    pub pid: u32,
    pub rect: Rect,
    /// 仅作元数据携带，换算时不做 DPI 处理（rect 已是物理像素）。
    pub dpi: u32,
}

/// 帧布局元数据，随每帧发送，通知 B 端窗口尺寸/DPI 变化。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameMeta {
    pub window_id: WindowId,
    pub cw: u32,
    pub ch: u32,
    pub dpi: u32,
    pub seq: u64,
}

/// B → A 的输入事件。`nx/ny` 为窗口客户区归一化坐标 [0,1]；
/// `buttons` 为鼠标键位掩码；`keys` 为按键码列表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppInput {
    pub window_id: WindowId,
    pub nx: f64,
    pub ny: f64,
    pub buttons: u32,
    pub keys: Vec<u32>,
    pub seq: u64,
}

/// 窗口客户区归一化坐标 → A 机屏幕物理像素坐标。
/// `rect` 已是物理像素，dpi 不参与换算（与 client_to_host 同纪律）。
/// 输入钳制到 [0,1]，NaN 视为 0，避免非法输入把光标甩出窗口。
pub fn window_to_host(info: &WindowInfo, nx: f64, ny: f64) -> (i32, i32) {
    let clamp01 = |v: f64| -> f64 {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(0.0, 1.0)
        }
    };
    let x = info.rect.x as f64 + clamp01(nx) * info.rect.w as f64;
    let y = info.rect.y as f64 + clamp01(ny) * info.rect.h as f64;
    (x.round() as i32, y.round() as i32)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Monitor {
    pub id: String,
    pub rect: Rect,
    pub dpi: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VirtualDesktop {
    pub monitors: Vec<Monitor>,
}

impl VirtualDesktop {
    /// 解析显示器拓扑 JSON。失败或显示器列表为空时返回可诊断错误，不 panic（P2-1）。
    pub fn from_json(s: &str) -> Result<Self, String> {
        let d: VirtualDesktop =
            serde_json::from_str(s).map_err(|e| format!("显示器拓扑 JSON 解析失败：{e}"))?;
        if d.monitors.is_empty() {
            return Err("显示器拓扑为空：monitors 列表不能为空".to_string());
        }
        Ok(d)
    }

    /// 所有显示器的并集包围盒。空列表返回 None；全程用 i64 防止累加溢出（P2-1/P2-3）。
    pub fn bounds(&self) -> Option<Rect> {
        let min_x = self.monitors.iter().map(|m| m.rect.x as i64).min()?;
        let min_y = self.monitors.iter().map(|m| m.rect.y as i64).min()?;
        let max_x = self
            .monitors
            .iter()
            .map(|m| m.rect.x as i64 + m.rect.w as i64)
            .max()?;
        let max_y = self
            .monitors
            .iter()
            .map(|m| m.rect.y as i64 + m.rect.h as i64)
            .max()?;
        Some(Rect {
            x: min_x.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            y: min_y.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            w: (max_x - min_x).clamp(0, u32::MAX as i64) as u32,
            h: (max_y - min_y).clamp(0, u32::MAX as i64) as u32,
        })
    }
    pub fn monitor_at(&self, x: i32, y: i32) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.rect.contains(x, y))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub scale: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

pub fn fit_transform(bounds: Rect, vp: Viewport) -> Transform {
    // 退化输入（零宽/零高）返回零缩放，由 client_to_host 统一拦成 None，
    // 避免 scale 变 inf/NaN 流到坐标计算（P2-1）。
    if bounds.w == 0 || bounds.h == 0 || vp.width == 0 || vp.height == 0 {
        return Transform {
            scale: 0.0,
            offset_x: 0.0,
            offset_y: 0.0,
        };
    }
    let scale = (vp.width as f64 / bounds.w as f64).min(vp.height as f64 / bounds.h as f64);
    let offset_x = (vp.width as f64 - bounds.w as f64 * scale) / 2.0;
    let offset_y = (vp.height as f64 - bounds.h as f64 * scale) / 2.0;
    Transform {
        scale,
        offset_x,
        offset_y,
    }
}

/// 视口像素坐标 → 被控端虚拟桌面物理像素坐标。
/// `rect` 已是物理像素（Windows 虚拟桌面坐标），SendInput 也需要物理像素，
/// 因此不做任何 DPI 换算。DPI 只影响 `rect` 的取值来源，不参与映射。
pub fn client_to_host(d: &VirtualDesktop, vp: Viewport, px: f64, py: f64) -> Option<(i32, i32)> {
    let b = d.bounds()?;
    let t = fit_transform(b, vp);
    if !t.scale.is_finite() || t.scale <= 0.0 {
        return None;
    }
    // 与 window_to_host 统一用 round()，避免两条坐标链在同一像素差 1（P2-2）。
    let vx = ((px - t.offset_x) / t.scale).round() as i64 + b.x as i64;
    let vy = ((py - t.offset_y) / t.scale).round() as i64 + b.y as i64;
    if vx < b.x as i64
        || vy < b.y as i64
        || vx >= b.x as i64 + b.w as i64
        || vy >= b.y as i64 + b.h as i64
    {
        return None;
    }
    let vx = vx as i32;
    let vy = vy as i32;
    d.monitor_at(vx, vy)?;
    Some((vx, vy))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Normalized {
    pub x: u16,
    pub y: u16,
}

/// 虚拟桌面物理像素 → SendInput 的 0..=65535 归一化绝对坐标。
/// 调用方必须同时设置 MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK。
///
/// 像素索引 [0, w-1] 线性映射到 [0, 65535] 后四舍五入。用 f64 显式四舍五入而非
/// 整数除法：负原点（副屏在主屏左侧）下整数除法的"向零截断"与正数侧不对称（P2-4）。
pub fn to_sendinput(bounds: Rect, px: i32, py: i32) -> Normalized {
    let w = (bounds.w as i64 - 1).max(1) as f64;
    let h = (bounds.h as i64 - 1).max(1) as f64;
    let x = ((px as f64 - bounds.x as f64) * 65535.0 / w).round();
    let y = ((py as f64 - bounds.y as f64) * 65535.0 / h).round();
    Normalized {
        x: x.clamp(0.0, 65535.0) as u16,
        y: y.clamp(0.0, 65535.0) as u16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rect_contains_inside_point() {
        let r = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        assert!(r.contains(100, 200));
        assert!(!r.contains(2000, 200));
    }

    #[test]
    fn rect_contains_does_not_wrap_on_huge_width() {
        // P2-3：w 接近 u32::MAX 时 `x + w as i32` 会回绕成负数，必须用 i64 判定
        let r = Rect {
            x: 0,
            y: 0,
            w: u32::MAX,
            h: 1080,
        };
        assert!(r.contains(100, 100));
        assert!(!r.contains(-1, 100));
    }

    #[test]
    fn malformed_or_empty_topology_is_error_not_panic() {
        // P2-1：坏 JSON / 空显示器列表返回可诊断错误，不 panic
        assert!(VirtualDesktop::from_json("not json").is_err());
        assert!(VirtualDesktop::from_json(r#"{"monitors":[]}"#).is_err());
        let empty = VirtualDesktop {
            monitors: Vec::new(),
        };
        assert_eq!(empty.bounds(), None);
        assert_eq!(
            client_to_host(
                &empty,
                Viewport {
                    width: 800,
                    height: 600
                },
                10.0,
                10.0
            ),
            None
        );
        // 零尺寸显示器不会让 scale 变 inf/NaN
        let zero = fit_transform(
            Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            Viewport {
                width: 800,
                height: 600,
            },
        );
        assert_eq!(zero.scale, 0.0);
    }

    #[test]
    fn client_to_host_rounds_like_window_to_host() {
        // P2-2：两条坐标链统一四舍五入（px=0.9, scale=0.5 → 1.8 → 2，而非截断成 1）
        let d = VirtualDesktop::from_json(
            r#"{"monitors":[
          {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
          {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":96,"primary":false}
        ]}"#,
        )
        .unwrap();
        let vp = Viewport {
            width: 1920,
            height: 1080,
        };
        assert_eq!(client_to_host(&d, vp, 0.9, 540.0), Some((2, 540)));
    }

    #[test]
    fn to_sendinput_negative_origin_rounds_symmetrically() {
        // P2-4：负原点（副屏在左）下相邻两像素的归一化值仍严格对称于 65535
        let b = Rect {
            x: -1920,
            y: 0,
            w: 3840,
            h: 1080,
        };
        let left = to_sendinput(b, -1, 0).x as i32;
        let right = to_sendinput(b, 0, 0).x as i32;
        assert_eq!(left + right, 65535);
        assert!(left < right);
    }

    #[test]
    fn parses_dual_monitor_layout() {
        let d = VirtualDesktop::from_json(
            r#"{"monitors":[
            {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
            {"id":"b","rect":{"x":1920,"y":0,"w":2560,"h":1440},"dpi":144,"primary":false}
        ]}"#,
        )
        .unwrap();
        assert_eq!(d.monitors.len(), 2);
        assert_eq!(
            d.bounds().unwrap(),
            Rect {
                x: 0,
                y: 0,
                w: 4480,
                h: 1440
            }
        );
        assert_eq!(d.monitor_at(2000, 100).unwrap().id, "b");
    }

    #[test]
    fn handles_negative_origin() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/fixtures/negative_origin.json"
        ))
        .unwrap();
        let d = VirtualDesktop::from_json(&s).unwrap();
        assert_eq!(
            d.bounds().unwrap(),
            Rect {
                x: -1920,
                y: -200,
                w: 3840,
                h: 1280
            }
        );
        assert_eq!(d.monitor_at(-1000, 0).unwrap().id, "left");
    }

    #[test]
    fn single_monitor_fixture_loads() {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/fixtures/single_1080p.json"
        ))
        .unwrap();
        let d = VirtualDesktop::from_json(&s).unwrap();
        assert_eq!(d.monitors.len(), 1);
        assert_eq!(
            d.bounds().unwrap(),
            Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080
            }
        );
        assert_eq!(d.monitor_at(1919, 1079).unwrap().id, "single");
        assert!(d.monitor_at(1920, 0).is_none());
    }

    #[test]
    fn letterbox_transform() {
        let t = fit_transform(
            Rect {
                x: 0,
                y: 0,
                w: 3840,
                h: 1080,
            },
            Viewport {
                width: 1920,
                height: 1080,
            },
        );
        assert_eq!(t.scale, 0.5);
        assert_eq!(t.offset_x, 0.0);
        assert_eq!(t.offset_y, 270.0);
    }

    #[test]
    fn maps_client_to_second_monitor() {
        let d = VirtualDesktop::from_json(
            r#"{"monitors":[
          {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
          {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":144,"primary":false}
        ]}"#,
        )
        .unwrap();
        let vp = Viewport {
            width: 1920,
            height: 540,
        };
        let p = client_to_host(&d, vp, 1500.0, 270.0).unwrap();
        assert_eq!(p, (3000, 540));
    }

    #[test]
    fn letterbox_click_returns_none() {
        // 双屏横排 3840x1080，视口 1920x1080 → scale=0.5, offset_y=270
        // 上方 0..270 为黑边区，点击 py=10 落在黑边内，应返回 None
        let d = VirtualDesktop::from_json(
            r#"{"monitors":[
          {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
          {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":96,"primary":false}
        ]}"#,
        )
        .unwrap();
        let vp = Viewport {
            width: 1920,
            height: 1080,
        };
        assert_eq!(client_to_host(&d, vp, 100.0, 10.0), None);
    }

    #[test]
    fn topology_changed_recomputes_mapping() {
        let before = VirtualDesktop::from_json(
            r#"{"monitors":[
          {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
          {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":96,"primary":false}
        ]}"#,
        )
        .unwrap();
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/fixtures/topology_changed.json"
        ))
        .unwrap();
        let after = VirtualDesktop::from_json(&s).unwrap();

        assert_eq!(
            before.bounds().unwrap(),
            Rect {
                x: 0,
                y: 0,
                w: 3840,
                h: 1080
            }
        );
        assert_eq!(
            after.bounds().unwrap(),
            Rect {
                x: 0,
                y: 0,
                w: 1280,
                h: 720
            }
        );
        assert_ne!(before.bounds(), after.bounds());

        let vp = Viewport {
            width: 1920,
            height: 1080,
        };
        let p_before = client_to_host(&before, vp, 1500.0, 270.0);
        let p_after = client_to_host(&after, vp, 1500.0, 270.0);
        assert_eq!(p_before, Some((3000, 0)));
        assert_eq!(p_after, Some((1000, 180)));
        assert_ne!(p_before, p_after);
    }

    #[test]
    fn normalizes_to_65535_range() {
        let b = Rect {
            x: 0,
            y: 0,
            w: 3840,
            h: 1080,
        };
        assert_eq!(to_sendinput(b, 0, 0), Normalized { x: 0, y: 0 });
        assert_eq!(
            to_sendinput(b, 3839, 1079),
            Normalized { x: 65535, y: 65535 }
        );
    }

    #[test]
    fn normalizes_monotonically() {
        let b = Rect {
            x: 0,
            y: 0,
            w: 3840,
            h: 1080,
        };
        let a = to_sendinput(b, 1000, 500);
        let c = to_sendinput(b, 2000, 600);
        assert!(c.x > a.x && c.y > a.y);
    }

    #[test]
    fn normalizes_clamps_out_of_bounds() {
        let b = Rect {
            x: 0,
            y: 0,
            w: 3840,
            h: 1080,
        };
        assert_eq!(to_sendinput(b, -500, -500), Normalized { x: 0, y: 0 });
        assert_eq!(
            to_sendinput(b, 99999, 99999),
            Normalized { x: 65535, y: 65535 }
        );
    }

    #[test]
    fn normalizes_with_negative_origin() {
        let b = Rect {
            x: -1920,
            y: -200,
            w: 3840,
            h: 1280,
        };
        assert_eq!(to_sendinput(b, -1920, -200), Normalized { x: 0, y: 0 });
        assert_eq!(
            to_sendinput(b, 1919, 1079),
            Normalized { x: 65535, y: 65535 }
        );
    }

    // ---- F1/F2：应用映射（RemoteApp）公共类型与窗口客户区换算 ----

    #[test]
    fn window_to_host_maps_normalized_to_client_pixels() {
        // 客户区在屏幕物理坐标 (100,200)，尺寸 800x600。
        // 归一化 (0.5, 0.5) → 客户区中心 (500, 500)。
        let info = WindowInfo {
            id: WindowId(7),
            title: "notepad".into(),
            pid: 1234,
            rect: Rect {
                x: 100,
                y: 200,
                w: 800,
                h: 600,
            },
            dpi: 96,
        };
        assert_eq!(window_to_host(&info, 0.5, 0.5), (500, 500));
        assert_eq!(window_to_host(&info, 0.0, 0.0), (100, 200));
        assert_eq!(window_to_host(&info, 1.0, 1.0), (900, 800));
    }

    #[test]
    fn window_to_host_dpi_does_not_affect_result() {
        // rect 已是物理像素，dpi 只作元数据携带，不参与换算（与 client_to_host 同纪律）。
        let base = WindowInfo {
            id: WindowId(1),
            title: "x".into(),
            pid: 1,
            rect: Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            dpi: 96,
        };
        let hidpi = WindowInfo {
            dpi: 144,
            ..base.clone()
        };
        assert_eq!(
            window_to_host(&base, 0.25, 0.75),
            window_to_host(&hidpi, 0.25, 0.75)
        );
        assert_eq!(window_to_host(&hidpi, 0.25, 0.75), (480, 810));
    }

    #[test]
    fn window_to_host_clamps_out_of_range_input() {
        let info = WindowInfo {
            id: WindowId(2),
            title: "x".into(),
            pid: 2,
            rect: Rect {
                x: 10,
                y: 20,
                w: 100,
                h: 50,
            },
            dpi: 96,
        };
        assert_eq!(window_to_host(&info, -0.5, 2.0), (10, 70));
        assert_eq!(window_to_host(&info, f64::NAN, 0.0), (10, 20));
    }

    #[test]
    fn app_input_and_frame_meta_serde_roundtrip() {
        let input = AppInput {
            window_id: WindowId(9),
            nx: 0.1,
            ny: 0.2,
            buttons: 1,
            keys: vec![65],
            seq: 42,
        };
        let s = serde_json::to_string(&input).unwrap();
        let back: AppInput = serde_json::from_str(&s).unwrap();
        assert_eq!(back.window_id, WindowId(9));
        assert_eq!(back.seq, 42);
        assert_eq!(back.keys, vec![65]);

        let meta = FrameMeta {
            window_id: WindowId(9),
            cw: 800,
            ch: 600,
            dpi: 144,
            seq: 43,
        };
        let s = serde_json::to_string(&meta).unwrap();
        let back: FrameMeta = serde_json::from_str(&s).unwrap();
        assert_eq!(back.cw, 800);
        assert_eq!(back.dpi, 144);
    }

    #[test]
    fn window_info_serde_roundtrip() {
        let info = WindowInfo {
            id: WindowId(3),
            title: "计算器".into(),
            pid: 99,
            rect: Rect {
                x: -100,
                y: 0,
                w: 640,
                h: 480,
            },
            dpi: 144,
        };
        let s = serde_json::to_string(&info).unwrap();
        let back: WindowInfo = serde_json::from_str(&s).unwrap();
        assert_eq!(back.id, WindowId(3));
        assert_eq!(back.title, "计算器");
        assert_eq!(back.rect.x, -100);
    }
}
