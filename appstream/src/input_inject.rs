//! 输入注入的纯逻辑层（F8/F9 收尾）：把连续的「输入状态快照」diff 成「增量动作」。
//!
//! 为什么必须有 diff：前端传来的是 `AppInput`——`buttons` 是鼠标键位**掩码**、
//! `keys` 是**当前按下**的键列表，即状态快照而非边沿事件。若每帧都把快照原样
//! 送进 SendInput，按住左键的每一帧都会触发一次「按下」，鼠标会疯狂连点、
//! 键盘会疯狂重复。本模块记住上一帧状态，只输出真正发生变化的动作。
//!
//! 纪律：
//! - 纯逻辑、无 Win32 依赖，默认工具链可离线单测；真正的 SendInput 在 bridge 侧；
//! - 坐标转换不在这里——调用方先用 `input_to_sendinput` 把归一化坐标换算成
//!   SendInput 的 0..=65535 绝对坐标，本模块只处理「位置是否变化」；
//! - 滚轮用 `keys` 里的保留码承载（协议 `AppInput` 没有 wheel 字段），识别后
//!   转成 Wheel 动作，且不进入按键状态（滚轮是瞬时事件，没有按下/抬起）。

use kvm_mapping::{to_sendinput, window_to_host, AppInput, Normalized, Rect, WindowInfo};

/// 滚轮保留码：前端把滚轮事件塞进 `keys`，避免改动 AppInput 协议结构。
/// 选 0xFFFF_FFFx 段——正常 VK 码不会落到这里。
pub const WHEEL_UP: u32 = 0xFFFF_FFF0;
pub const WHEEL_DOWN: u32 = 0xFFFF_FFF1;
/// 每一格滚轮的 delta（Win32 WHEEL_DELTA 标准值）。
pub const WHEEL_DELTA: i32 = 120;

/// 一条需要 Win32 执行的增量动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectAction {
    /// 移动光标到 SendInput 绝对坐标（调用方需带 ABSOLUTE|VIRTUALDESK 标志）。
    Move { x: u16, y: u16 },
    /// 鼠标键按下：`0`=左 `1`=右 `2`=中。
    ButtonDown(u8),
    /// 鼠标键抬起：编码同上。
    ButtonUp(u8),
    /// 滚轮，delta 为 WHEEL_DELTA 的整数倍（正=上滚）。
    Wheel(i32),
    /// 按键按下（虚拟键码 VK_*）。
    KeyDown(u32),
    /// 按键抬起（虚拟键码 VK_*）。
    KeyUp(u32),
}

/// 输入状态 diff 器。一个映射会话持有一个；detach 时 `reset` 清状态。
#[derive(Debug, Clone, Default)]
pub struct InputDelta {
    last_buttons: u32,
    /// 过滤掉滚轮保留码后的、上一帧按下的键（升序不必保证，只做包含判断）。
    last_keys: Vec<u32>,
    last_cursor: Option<(u16, u16)>,
}

impl InputDelta {
    pub fn new() -> Self {
        Self::default()
    }

    /// 丢弃所有历史状态。窗口 detach / 焦点切换时调用，避免残留按键在
    /// 下次挂载后仍被当成"已按下"，从而漏发第一个 down 事件。
    pub fn reset(&mut self) {
        self.last_buttons = 0;
        self.last_keys.clear();
        self.last_cursor = None;
    }

    /// 把一帧输入快照 diff 成增量动作。
    ///
    /// - `cursor`：已经换算好的 SendInput 绝对坐标；`None` 表示本帧不移动光标。
    /// - `buttons`：鼠标键位掩码，bit0=左 bit1=右 bit2=中。
    /// - `keys`：当前按下的键列表，可含滚轮保留码。
    pub fn diff(
        &mut self,
        cursor: Option<Normalized>,
        buttons: u32,
        keys: &[u32],
    ) -> Vec<InjectAction> {
        let mut actions = Vec::new();

        // 光标：位置变化才发 Move。
        if let Some(n) = cursor {
            let cur = (n.x, n.y);
            if self.last_cursor != Some(cur) {
                actions.push(InjectAction::Move { x: n.x, y: n.y });
                self.last_cursor = Some(cur);
            }
        }

        // 鼠标键：只对 bit 变化发 down/up。只处理低 3 位，其余位忽略，
        // 避免前端误传的高位被当成未知按键反复触发。
        for i in 0..3u32 {
            let bit = 1u32 << i;
            let now = buttons & bit != 0;
            let before = self.last_buttons & bit != 0;
            if now && !before {
                actions.push(InjectAction::ButtonDown(i as u8));
            } else if !now && before {
                actions.push(InjectAction::ButtonUp(i as u8));
            }
        }
        self.last_buttons = buttons & 0b111;

        // 滚轮保留码：从 keys 里摘出来，转成 Wheel，不进按键状态。
        let mut wheel = 0i32;
        let mut regular: Vec<u32> = Vec::with_capacity(keys.len());
        for &k in keys {
            if k == WHEEL_UP {
                wheel += WHEEL_DELTA;
            } else if k == WHEEL_DOWN {
                wheel -= WHEEL_DELTA;
            } else {
                regular.push(k);
            }
        }
        if wheel != 0 {
            actions.push(InjectAction::Wheel(wheel));
        }

        // 按键：新增 → down，消失 → up。
        for &k in &regular {
            if !self.last_keys.contains(&k) {
                actions.push(InjectAction::KeyDown(k));
            }
        }
        for &k in &self.last_keys {
            if !regular.contains(&k) {
                actions.push(InjectAction::KeyUp(k));
            }
        }
        self.last_keys = regular;

        actions
    }
}

/// 把一条完整输入快照编排成动作列表（纯逻辑，可离线测试）。
///
/// 这是「坐标换算 + diff」的一站式入口，供 bridge 调用：
/// 1. 用 `rect`（挂载窗口客户区的屏幕物理边界）把 `nx/ny` 映射到屏幕物理像素；
/// 2. 用 `bounds`（A 机虚拟桌面边界）换算成 SendInput 的 0..=65535 绝对坐标；
/// 3. 交给 `InputDelta.diff` 产出增量动作。
///
/// `bounds` 宽高为 0 时返回空动作（fail-closed：没有合法桌面就不猜坐标）。
pub fn plan_input(
    delta: &mut InputDelta,
    input: &AppInput,
    rect: Rect,
    bounds: Rect,
) -> Vec<InjectAction> {
    if bounds.w == 0 || bounds.h == 0 || rect.w == 0 || rect.h == 0 {
        return Vec::new();
    }
    let info = WindowInfo {
        id: input.window_id,
        title: String::new(),
        pid: 0,
        rect,
        dpi: 0,
    };
    let (sx, sy) = window_to_host(&info, input.nx, input.ny);
    let cursor = to_sendinput(bounds, sx, sy);
    delta.diff(Some(cursor), input.buttons, &input.keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(x: u16, y: u16) -> Normalized {
        Normalized { x, y }
    }

    #[test]
    fn first_cursor_sample_moves_then_same_position_is_idempotent() {
        let mut d = InputDelta::new();
        assert_eq!(
            d.diff(Some(n(100, 200)), 0, &[]),
            vec![InjectAction::Move { x: 100, y: 200 }]
        );
        assert!(
            d.diff(Some(n(100, 200)), 0, &[]).is_empty(),
            "相同位置不得重复移动"
        );
    }

    #[test]
    fn cursor_change_emits_move() {
        let mut d = InputDelta::new();
        d.diff(Some(n(100, 200)), 0, &[]);
        assert_eq!(
            d.diff(Some(n(150, 210)), 0, &[]),
            vec![InjectAction::Move { x: 150, y: 210 }]
        );
    }

    #[test]
    fn held_button_fires_down_once_and_up_on_release() {
        let mut d = InputDelta::new();
        assert_eq!(d.diff(None, 0b001, &[]), vec![InjectAction::ButtonDown(0)]);
        // 按住期间连续多帧都带 bit0，不得重复按下。
        assert!(d.diff(None, 0b001, &[]).is_empty());
        assert!(d.diff(None, 0b001, &[]).is_empty());
        assert_eq!(d.diff(None, 0b000, &[]), vec![InjectAction::ButtonUp(0)]);
        assert!(d.diff(None, 0b000, &[]).is_empty());
    }

    #[test]
    fn multiple_buttons_are_independent() {
        let mut d = InputDelta::new();
        assert_eq!(d.diff(None, 0b001, &[]), vec![InjectAction::ButtonDown(0)]);
        // 左键仍按住，右键新按下 → 只报右键。
        assert_eq!(d.diff(None, 0b011, &[]), vec![InjectAction::ButtonDown(1)]);
        // 松左键、右键保持 → 只报左键抬起。
        assert_eq!(d.diff(None, 0b010, &[]), vec![InjectAction::ButtonUp(0)]);
    }

    #[test]
    fn ignored_button_bits_do_not_leak_into_state() {
        let mut d = InputDelta::new();
        // bit3 是非法位，不能触发任何动作。
        assert!(d.diff(None, 0b1000, &[]).is_empty());
        // 之后 legit 左键仍应正常触发（非法位没有污染 last_buttons）。
        assert_eq!(d.diff(None, 0b001, &[]), vec![InjectAction::ButtonDown(0)]);
    }

    #[test]
    fn key_press_and_release_diff_correctly() {
        let mut d = InputDelta::new();
        assert_eq!(d.diff(None, 0, &[65]), vec![InjectAction::KeyDown(65)]);
        assert!(d.diff(None, 0, &[65]).is_empty(), "按住的键不得重复 down");
        // 加一个键、保留一个键：只对新增键发 down。
        assert_eq!(d.diff(None, 0, &[65, 66]), vec![InjectAction::KeyDown(66)]);
        // 全松开：两个都发 up。
        let ups = d.diff(None, 0, &[]);
        assert!(ups.contains(&InjectAction::KeyUp(65)));
        assert!(ups.contains(&InjectAction::KeyUp(66)));
    }

    #[test]
    fn wheel_is_transient_and_never_treated_as_a_key() {
        let mut d = InputDelta::new();
        assert_eq!(
            d.diff(None, 0, &[WHEEL_UP]),
            vec![InjectAction::Wheel(WHEEL_DELTA)]
        );
        // 下一帧 keys 空：不得因为上一帧的滚轮产生 KeyUp。
        assert!(d.diff(None, 0, &[]).is_empty());
        assert_eq!(
            d.diff(None, 0, &[WHEEL_DOWN]),
            vec![InjectAction::Wheel(-WHEEL_DELTA)]
        );
    }

    #[test]
    fn wheel_and_real_key_coexist() {
        let mut d = InputDelta::new();
        let actions = d.diff(None, 0, &[65, WHEEL_DOWN]);
        assert!(actions.contains(&InjectAction::KeyDown(65)));
        assert!(actions.contains(&InjectAction::Wheel(-WHEEL_DELTA)));
        // 滚轮消失后，65 仍按住 → 无 KeyUp（滚轮没混进 last_keys）。
        assert!(d.diff(None, 0, &[65]).is_empty());
    }

    #[test]
    fn reset_clears_held_state() {
        let mut d = InputDelta::new();
        d.diff(Some(n(10, 20)), 0b011, &[65, 66]);
        d.reset();
        // reset 后再来同样的输入：所有 down/move 都要重新发一遍。
        let actions = d.diff(Some(n(10, 20)), 0b011, &[65, 66]);
        assert!(actions.contains(&InjectAction::Move { x: 10, y: 20 }));
        assert!(actions.contains(&InjectAction::ButtonDown(0)));
        assert!(actions.contains(&InjectAction::ButtonDown(1)));
        assert!(actions.contains(&InjectAction::KeyDown(65)));
        assert!(actions.contains(&InjectAction::KeyDown(66)));
    }

    #[test]
    fn combined_emits_in_stable_order() {
        let mut d = InputDelta::new();
        let actions = d.diff(Some(n(5, 6)), 0b001, &[65, WHEEL_UP]);
        assert_eq!(
            actions,
            vec![
                InjectAction::Move { x: 5, y: 6 },
                InjectAction::ButtonDown(0),
                InjectAction::Wheel(WHEEL_DELTA),
                InjectAction::KeyDown(65),
            ]
        );
    }

    // --- plan_input：坐标换算 + diff 一站式 ---

    fn app_input(nx: f64, ny: f64, buttons: u32, keys: &[u32]) -> AppInput {
        AppInput {
            window_id: kvm_mapping::WindowId(7),
            nx,
            ny,
            buttons,
            keys: keys.to_vec(),
            seq: 1,
        }
    }

    #[test]
    fn plan_input_maps_window_relative_to_desktop_absolute() {
        let mut d = InputDelta::new();
        // 窗口在桌面 (100,200)，尺寸 800×600；桌面 1920×1080。
        // 点窗口正中 → 屏幕 (500,500) → 归一化约 (500/1919, 500/1079)*65535。
        let rect = Rect {
            x: 100,
            y: 200,
            w: 800,
            h: 600,
        };
        let bounds = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let actions = plan_input(&mut d, &app_input(0.5, 0.5, 0, &[]), rect, bounds);
        let InjectAction::Move { x, y } = actions[0] else {
            panic!("应有光标移动动作");
        };
        // 500/1919*65535 ≈ 17073，500/1079*65535 ≈ 30382，允许 2px 取整误差。
        assert!((x as i32 - 17073).abs() < 40, "x={}", x);
        assert!((y as i32 - 30382).abs() < 40, "y={}", y);
    }

    #[test]
    fn plan_input_fails_closed_on_zero_bounds_or_rect() {
        let mut d = InputDelta::new();
        let good = Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        };
        let zero = Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        assert!(plan_input(&mut d, &app_input(0.5, 0.5, 1, &[]), good, zero).is_empty());
        assert!(plan_input(&mut d, &app_input(0.5, 0.5, 1, &[]), zero, good).is_empty());
    }

    #[test]
    fn plan_input_keeps_diff_semantics_across_frames() {
        let mut d = InputDelta::new();
        let rect = Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        };
        let bounds = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let down = plan_input(&mut d, &app_input(0.5, 0.5, 1, &[65]), rect, bounds);
        assert!(down.contains(&InjectAction::ButtonDown(0)));
        assert!(down.contains(&InjectAction::KeyDown(65)));
        // 第二帧同坐标同状态：只剩“无动作”，不得重复按下。
        let again = plan_input(&mut d, &app_input(0.5, 0.5, 1, &[65]), rect, bounds);
        assert!(again.is_empty());
    }
}
