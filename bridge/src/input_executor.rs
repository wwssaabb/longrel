//! 输入注入执行端（F8/F9 运行时）：把控制端传来的 `AppInput` 真正打到被控端窗口。
//!
//! 分层：
//! - 坐标换算 + 状态 diff 在 `kvm_appstream::input_inject`（纯逻辑，已离线测试）；
//! - 本模块只做两件事：查当前真实几何（窗口 rect + 虚拟桌面边界）、执行 SendInput。
//!
//! 为什么 rect 用 `window_framing`（DWM 视觉边界）而非 `GetWindowRect`：
//! 采集画面用的就是 DWM 边界，用户点击画面里的 (nx, ny) 必须映射到同一块像素，
//! 否则窗口有阴影边框时点击会整体偏移几个像素，点不准按钮。
//!
//! 纪律：
//! - 只在 windows + local-capture 下真注入；其余条件使用 Noop 实现，保证默认
//!   工具链的测试矩阵不受影响。
//! - 几何查不到（窗口已关 / 多显示器拓扑异常）时 fail-closed：跳过注入，不猜坐标。
//! - 一次注入失败只记日志、不影响后续输入；UIPI 拦截等权限问题由调用方感知。

use kvm_appstream::{plan_input, AppInput, InjectAction, InputDelta};
#[cfg(all(windows, feature = "local-capture"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// 执行端 trait：真机用 Win32 SendInput，测试/非 Windows 用记录实现。
pub trait InputSink: Send {
    fn apply(&self, actions: &[InjectAction]) -> Result<(), String>;
    /// 焦点进入映射窗口时，把被控端目标窗口激活到前台。
    /// 不激活的话，第一次点击往往只会被 Windows 当成"点醒窗口"而丢弃。
    fn focus(&self, _hwnd: u64) {}
    /// 焦点离开/取消挂载：撤销映射期间给目标窗口加的顶层层级。
    fn unfocus(&self, _hwnd: u64) {}
    fn reset(&self) {}
}

/// 空实现：非 Windows / 未启用采集时用，保证可编译、静默跳过。
pub struct NoopInputSink;
impl InputSink for NoopInputSink {
    fn apply(&self, _actions: &[InjectAction]) -> Result<(), String> {
        Ok(())
    }
}

/// 测试用：记录已经执行过的动作序列。
#[cfg(test)]
#[derive(Default)]
pub struct RecordingInputSink {
    pub applied: std::sync::Arc<std::sync::Mutex<Vec<Vec<InjectAction>>>>,
    pub focused: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
    pub unfocused: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
}
#[cfg(test)]
impl InputSink for RecordingInputSink {
    fn apply(&self, actions: &[InjectAction]) -> Result<(), String> {
        self.applied.lock().unwrap().push(actions.to_vec());
        Ok(())
    }
    fn focus(&self, hwnd: u64) {
        self.focused.lock().unwrap().push(hwnd);
    }
    fn unfocus(&self, hwnd: u64) {
        self.unfocused.lock().unwrap().push(hwnd);
    }
}

/// 几何提供者：返回当前挂载窗口的 rect 与虚拟桌面边界。
/// 抽成 trait 是为了离线测试（真机 Win32 调用不可在 CI 跑）。
pub trait GeometryProvider: Send {
    fn geometry(&self, hwnd: u64) -> Option<(kvm_appstream::Rect, kvm_appstream::Rect)>;
}

/// 真机几何：DWM 窗口边界 + 虚拟桌面边界。
#[cfg(all(windows, feature = "local-capture"))]
pub struct Win32Geometry;
#[cfg(all(windows, feature = "local-capture"))]
impl GeometryProvider for Win32Geometry {
    fn geometry(&self, hwnd: u64) -> Option<(kvm_appstream::Rect, kvm_appstream::Rect)> {
        let (rect, _dpi) = kvm_appstream::enum_windows_win::window_framing(hwnd)?;
        let bounds = virtual_desktop_bounds()?;
        Some((rect, bounds))
    }
}

/// 虚拟桌面边界：多显示器下用 SM_XVIRTUALSCREEN 等取 Union。
#[cfg(all(windows, feature = "local-capture"))]
fn virtual_desktop_bounds() -> Option<kvm_appstream::Rect> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics;
    // SM_XVIRTUALSCREEN=76, SM_YVIRTUALSCREEN=77, SM_CXVIRTUALSCREEN=78, SM_CYVIRTUALSCREEN=79
    let x = unsafe { GetSystemMetrics(76) };
    let y = unsafe { GetSystemMetrics(77) };
    let w = unsafe { GetSystemMetrics(78) };
    let h = unsafe { GetSystemMetrics(79) };
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(kvm_appstream::Rect {
        x,
        y,
        w: w as u32,
        h: h as u32,
    })
}

/// Win32 SendInput 执行端：把 InjectAction 逐条转成 INPUT 事件。
#[cfg(all(windows, feature = "local-capture"))]
#[derive(Default)]
pub struct Win32InputSink {
    /// 记录这次映射是否由我们把它设成顶层窗口，退出时只撤销自己加的层级，
    /// 不误伤用户原本就置顶的窗口。
    raised_topmost: AtomicBool,
}
#[cfg(all(windows, feature = "local-capture"))]
impl Win32InputSink {
    /// 所有注入事件打同一个 extra info 标记，便于排查 UIPI 拦截。
    const EXTRA: usize = 0x4C4F4E47; // "LONG"
}

#[cfg(all(windows, feature = "local-capture"))]
impl InputSink for Win32InputSink {
    fn focus(&self, hwnd: u64) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetWindowLongPtrW, SetForegroundWindow, SetWindowPos, ShowWindow,
            GWL_EXSTYLE, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_RESTORE,
            WS_EX_TOPMOST,
        };
        if hwnd == 0 {
            return;
        }
        let h = hwnd as isize as *mut std::ffi::c_void;
        unsafe {
            // 最小化窗口先还原，否则 SendInput 的坐标落不到它上面。
            ShowWindow(h, SW_RESTORE);
            // 被控端目标窗口若被别的程序盖住，SendInput 的点击会落到遮挡窗口上，
            // 而且 WGC 采集遮挡/最小化窗口时容易出黑帧。映射期间把它抬到顶层，
            // 一个动作同时解决「按键失效」和「画面全黑」两类症状。
            //
            // P1-14：幂等置顶——只在首次 focus 且"原本不是顶层"时抬层级并记账。
            // 旧实现每次 focus 都 store(!already)：第二次 focus 时窗口已被我们
            // 置顶（already=true），标记被翻成 false，unfocus 据此不再撤销，
            // 置顶层级永久泄漏。
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let already = style & WS_EX_TOPMOST as isize != 0;
            if !already {
                SetWindowPos(
                    h,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                self.raised_topmost.store(true, Ordering::Relaxed);
            }
            BringWindowToTop(h);
            if SetForegroundWindow(h) == 0 {
                eprintln!(
                    "input_executor: SetForegroundWindow({}) 失败，首次点击可能只激活窗口",
                    hwnd
                );
            }
        }
    }

    fn unfocus(&self, hwnd: u64) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_NOTOPMOST, SWP_NOMOVE, SWP_NOSIZE,
        };
        if hwnd == 0 || !self.raised_topmost.swap(false, Ordering::Relaxed) {
            return;
        }
        let h = hwnd as isize as *mut std::ffi::c_void;
        unsafe {
            SetWindowPos(h, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
    }

    fn apply(&self, actions: &[InjectAction]) -> Result<(), String> {
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
            MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
            MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
            MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
        };
        // P2-12：先把整批动作装进 INPUT 数组，再一次 SendInput 提交。旧实现每个动作
        // 一次系统调用（移动+按下+抬起 = 3 次），且不保证批次原子性；SendInput 天然
        // 保证同一批事件之间不被其它进程插入。
        let mut inputs: Vec<INPUT> = Vec::with_capacity(actions.len());
        for action in actions {
            // windows-sys 0.61 的 INPUT_0 是 union，按字段直接构造（无 mi_mut() accessor）。
            let input = match *action {
                InjectAction::Move { x, y } => INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: x as i32,
                            dy: y as i32,
                            mouseData: 0,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK,
                            time: 0,
                            dwExtraInfo: Self::EXTRA,
                        },
                    },
                },
                InjectAction::ButtonDown(btn) | InjectAction::ButtonUp(btn) => {
                    let down = matches!(*action, InjectAction::ButtonDown(_));
                    let flags = match (btn, down) {
                        (0, true) => MOUSEEVENTF_LEFTDOWN,
                        (0, false) => MOUSEEVENTF_LEFTUP,
                        (1, true) => MOUSEEVENTF_RIGHTDOWN,
                        (1, false) => MOUSEEVENTF_RIGHTUP,
                        (2, true) => MOUSEEVENTF_MIDDLEDOWN,
                        (2, false) => MOUSEEVENTF_MIDDLEUP,
                        _ => continue, // 非法键位跳过
                    };
                    INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: 0,
                                dwFlags: flags,
                                time: 0,
                                dwExtraInfo: Self::EXTRA,
                            },
                        },
                    }
                }
                InjectAction::Wheel(delta) => INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            // u32 两补码表示负数，Win32 按有符号解释 mouseData。
                            mouseData: delta as u32,
                            dwFlags: MOUSEEVENTF_WHEEL,
                            time: 0,
                            dwExtraInfo: Self::EXTRA,
                        },
                    },
                },
                InjectAction::KeyDown(vk) | InjectAction::KeyUp(vk) => {
                    let up = matches!(*action, InjectAction::KeyUp(_));
                    INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk as u16,
                                wScan: 0,
                                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                                time: 0,
                                dwExtraInfo: Self::EXTRA,
                            },
                        },
                    }
                }
            };
            inputs.push(input);
        }
        if inputs.is_empty() {
            return Ok(());
        }
        // P2-12：整批一次提交；同批事件不会被其它进程插入。
        let total = inputs.len() as u32;
        let sent = unsafe {
            SendInput(
                total,
                inputs.as_mut_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if sent == total {
            return Ok(());
        }
        let err = unsafe { GetLastError() };
        if sent == 0 {
            // UIPI 拦截 / 会话隔离：整批被拒，记日志并回报错误（不中断上层循环）。
            eprintln!(
                "input_executor: SendInput 拒绝整批 {} 个事件（GetLastError={}），首个动作={:?}",
                total, err, actions[0]
            );
            return Err("所有输入事件都被系统拒绝（可能被 UIPI 拦截或会话隔离）".to_string());
        }
        eprintln!(
            "input_executor: SendInput 仅注入 {}/{} 个事件（GetLastError={}）",
            sent, total, err
        );
        Ok(())
    }
}

/// 几何缓存有效期。悬停移动时每帧都向系统查 DWM 边界 + 虚拟桌面是纯浪费；
/// 150ms 内复用同一窗口的几何，窗口被拖动/改尺寸最多滞后这么久，肉眼无感。
const GEOMETRY_CACHE_TTL: Duration = Duration::from_millis(150);

/// 输入执行器：持有 diff 状态，一条一条消化 AppInput。
pub struct InputExecutor {
    delta: InputDelta,
    geometry: Box<dyn GeometryProvider>,
    sink: Box<dyn InputSink>,
    /// 当前焦点进入过的被控窗口，焦点离开/卸载时据此撤销顶层层级。
    focused_window: Option<u64>,
    /// (窗口句柄, rect, bounds, 查询时刻)。只缓存成功结果，查不到仍逐次 fail-closed。
    geometry_cache: Option<(u64, kvm_appstream::Rect, kvm_appstream::Rect, Instant)>,
    geometry_ttl: Duration,
}

impl InputExecutor {
    pub fn new(geometry: Box<dyn GeometryProvider>, sink: Box<dyn InputSink>) -> Self {
        Self {
            delta: InputDelta::new(),
            geometry,
            sink,
            focused_window: None,
            geometry_cache: None,
            geometry_ttl: GEOMETRY_CACHE_TTL,
        }
    }

    /// 测试/特殊场景可调缓存有效期（`Duration::ZERO` = 每次现查）。
    pub fn with_geometry_ttl(mut self, ttl: Duration) -> Self {
        self.geometry_ttl = ttl;
        self.geometry_cache = None;
        self
    }

    /// 取窗口几何：悬停（没有按键按下）走短 TTL 缓存；拖动窗口时按键为按下状态，
    /// 必须每次现查——否则窗口在移动、鼠标坐标还按旧 rect 映射，拖拽会抖。
    fn geometry_for(
        &mut self,
        hwnd: u64,
        cacheable: bool,
    ) -> Option<(kvm_appstream::Rect, kvm_appstream::Rect)> {
        let now = Instant::now();
        if cacheable && !self.geometry_ttl.is_zero() {
            if let Some((cached_hwnd, rect, bounds, at)) = self.geometry_cache {
                if cached_hwnd == hwnd && now.duration_since(at) < self.geometry_ttl {
                    return Some((rect, bounds));
                }
            }
        }
        match self.geometry.geometry(hwnd) {
            Some((rect, bounds)) => {
                self.geometry_cache = Some((hwnd, rect, bounds, now));
                Some((rect, bounds))
            }
            None => {
                self.geometry_cache = None;
                None
            }
        }
    }

    /// 注入一条输入快照。窗口几何查不到时静默跳过（fail-closed）。
    pub fn inject(&mut self, input: &AppInput) -> Result<(), String> {
        let Some((rect, bounds)) = self.geometry_for(input.window_id.0, input.buttons == 0) else {
            // 窗口已销毁 / 拓扑异常：不猜坐标，直接跳过。
            self.sink.reset();
            self.delta.reset();
            return Ok(());
        };
        // 2026-12-09 实测：目标窗口未被激活时，Windows 会把第一次点击当成
        // "点醒窗口"吞掉，控制端感知就是"第一次点击没反应"。控制端不一定会
        // 先发 app_focus，所以这里对首个输入自动补一次聚焦。
        if self.focused_window != Some(input.window_id.0) {
            self.focus_window(input.window_id.0);
        }
        let actions = plan_input(&mut self.delta, input, rect, bounds);
        if actions.is_empty() {
            return Ok(());
        }
        self.sink.apply(&actions)
    }

    /// 控制端映射窗口获得焦点：激活被控端目标窗口并清空残留按键状态。
    pub fn focus_window(&mut self, hwnd: u64) {
        self.sink.focus(hwnd);
        self.focused_window = Some(hwnd);
        self.reset();
    }

    /// 焦点离开 / 取消挂载：先撤销映射期间抬高的窗口层级，再清残留按键。
    pub fn release_focus(&mut self) {
        if let Some(hwnd) = self.focused_window.take() {
            self.sink.unfocus(hwnd);
        }
        self.reset();
    }

    /// 会话结束（detach / 焦点离开）时清空按键状态，避免残留按键。
    pub fn reset(&mut self) {
        self.delta.reset();
        self.sink.reset();
    }
}

/// 构造真机执行器（仅 windows + local-capture）。
#[cfg(all(windows, feature = "local-capture"))]
pub fn win32_executor() -> InputExecutor {
    InputExecutor::new(Box::new(Win32Geometry), Box::new(Win32InputSink::default()))
}

/// 默认工厂：生产（windows + local-capture）用真 Win32 注入，其余用 Noop。
/// 这样 lib.rs 无条件调用本函数，默认工具链的测试矩阵不受影响。
#[cfg(all(windows, feature = "local-capture"))]
pub fn default_executor() -> InputExecutor {
    win32_executor()
}

#[cfg(not(all(windows, feature = "local-capture")))]
pub fn default_executor() -> InputExecutor {
    struct NoGeometry;
    impl GeometryProvider for NoGeometry {
        fn geometry(&self, _: u64) -> Option<(kvm_appstream::Rect, kvm_appstream::Rect)> {
            None
        }
    }
    InputExecutor::new(Box::new(NoGeometry), Box::new(NoopInputSink))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_appstream::{Rect, WindowId};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct FakeGeometry {
        rect: Rect,
        bounds: Rect,
        calls: AtomicU64,
    }
    impl GeometryProvider for FakeGeometry {
        fn geometry(&self, _hwnd: u64) -> Option<(Rect, Rect)> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Some((self.rect, self.bounds))
        }
    }

    fn input(nx: f64, ny: f64, buttons: u32, keys: &[u32]) -> AppInput {
        AppInput {
            window_id: WindowId(42),
            nx,
            ny,
            buttons,
            keys: keys.to_vec(),
            seq: 1,
        }
    }

    #[test]
    fn executor_diffs_across_frames() {
        let geo = Box::new(FakeGeometry {
            rect: Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            bounds: Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            calls: AtomicU64::new(0),
        });
        let sink = RecordingInputSink::default();
        let applied_handle = std::sync::Arc::clone(&sink.applied);
        let mut exec = InputExecutor::new(geo, Box::new(sink));
        exec.inject(&input(0.5, 0.5, 1, &[65])).unwrap();
        exec.inject(&input(0.5, 0.5, 1, &[65])).unwrap(); // 完全重复：应无新动作
        let applied = applied_handle.lock().unwrap();
        assert_eq!(applied.len(), 1, "第二帧无变化不应调用 sink");
        let first = &applied[0];
        assert!(first
            .iter()
            .any(|a| matches!(a, InjectAction::ButtonDown(0))));
        assert!(first.iter().any(|a| matches!(a, InjectAction::KeyDown(65))));
    }

    #[test]
    fn focus_then_release_restores_window_once() {
        struct NoGeometry;
        impl GeometryProvider for NoGeometry {
            fn geometry(&self, _: u64) -> Option<(Rect, Rect)> {
                None
            }
        }
        let sink = RecordingInputSink::default();
        let focused = std::sync::Arc::clone(&sink.focused);
        let unfocused = std::sync::Arc::clone(&sink.unfocused);
        let mut exec = InputExecutor::new(Box::new(NoGeometry), Box::new(sink));
        exec.focus_window(42);
        exec.release_focus();
        exec.release_focus(); // 幂等：不能重复撤销别的窗口层级
        assert_eq!(*focused.lock().unwrap(), vec![42]);
        assert_eq!(*unfocused.lock().unwrap(), vec![42]);
    }

    struct CountingGeometry {
        calls: std::sync::Arc<AtomicU64>,
    }
    impl GeometryProvider for CountingGeometry {
        fn geometry(&self, _hwnd: u64) -> Option<(Rect, Rect)> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Some((
                Rect {
                    x: 0,
                    y: 0,
                    w: 800,
                    h: 600,
                },
                Rect {
                    x: 0,
                    y: 0,
                    w: 1920,
                    h: 1080,
                },
            ))
        }
    }

    #[test]
    fn geometry_is_cached_for_hover_and_bypassed_while_button_held() {
        let calls = std::sync::Arc::new(AtomicU64::new(0));
        let mut exec = InputExecutor::new(
            Box::new(CountingGeometry {
                calls: std::sync::Arc::clone(&calls),
            }),
            Box::new(RecordingInputSink::default()),
        );
        exec.inject(&input(0.1, 0.1, 0, &[])).unwrap();
        exec.inject(&input(0.2, 0.2, 0, &[])).unwrap();
        exec.inject(&input(0.3, 0.3, 0, &[])).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "悬停移动应复用缓存几何");
        exec.inject(&input(0.4, 0.4, 1, &[])).unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "按键按下（拖动窗口）必须现查几何，不能吃旧 rect"
        );
    }

    #[test]
    fn geometry_ttl_zero_disables_cache() {
        let calls = std::sync::Arc::new(AtomicU64::new(0));
        let mut exec = InputExecutor::new(
            Box::new(CountingGeometry {
                calls: std::sync::Arc::clone(&calls),
            }),
            Box::new(RecordingInputSink::default()),
        )
        .with_geometry_ttl(Duration::ZERO);
        exec.inject(&input(0.1, 0.1, 0, &[])).unwrap();
        exec.inject(&input(0.2, 0.2, 0, &[])).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn executor_fails_closed_when_geometry_missing() {
        struct NoGeometry;
        impl GeometryProvider for NoGeometry {
            fn geometry(&self, _: u64) -> Option<(Rect, Rect)> {
                None
            }
        }
        let sink = RecordingInputSink::default();
        let applied_handle = std::sync::Arc::clone(&sink.applied);
        let mut exec = InputExecutor::new(Box::new(NoGeometry), Box::new(sink));
        exec.inject(&input(0.5, 0.5, 1, &[65])).unwrap();
        assert!(
            applied_handle.lock().unwrap().is_empty(),
            "几何缺失不得注入"
        );
    }
}
