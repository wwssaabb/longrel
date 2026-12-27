//! D10 阻塞 2：修饰键释放的物理执行端。
//!
//! bridge 在 switch 时由 handoff 生成 `InjectKeyUp` 事件。原实现只把该事件
//! 序列化回发送方连接，而 D9 Deskflow hook 发完即关、不读响应，导致没有任何
//! 代码真正调用 SendInput —— "释放残留 Ctrl" 在真机链路上断链。
//!
//! 本模块把执行端补上：`KeyInjector` 抽象注入动作，Windows 下用 Win32
//! `SendInput(VK_* , KEYEVENTF_KEYUP)` 释放按下的修饰键；测试用记录型实现断言
//! 调用时机与 seq 幂等。注入失败（权限/会话隔离）只记录，不影响 bridge 状态机。

use kvm_handoff::Key;

/// 修饰键物理释放执行端。由 bridge 在生成 `InjectKeyUp` 事件时调用。
pub trait KeyInjector: Send + Sync {
    /// 释放一个修饰键（发送 keyup）。
    fn inject_key_up(&self, key: Key);
}

/// 空实现：非 Windows 平台、或未接输入注入的场景使用，保证 bridge 可编译运行。
pub struct NoopInjector;

impl KeyInjector for NoopInjector {
    fn inject_key_up(&self, _key: Key) {}
}

/// 测试用：记录被释放的键，不产生真实输入。
#[derive(Default)]
pub struct RecordingInjector {
    pub keys: std::sync::Mutex<Vec<Key>>,
}

impl KeyInjector for RecordingInjector {
    fn inject_key_up(&self, key: Key) {
        self.keys.lock().unwrap().push(key);
    }
}

/// Windows 下用 SendInput 发送物理 keyup，释放切换后残留的修饰键。
#[cfg(windows)]
pub struct Win32Injector;

#[cfg(windows)]
impl KeyInjector for Win32Injector {
    fn inject_key_up(&self, key: Key) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        };

        // 用 VK_* 而非扫描码：Key::to_vk() 给出的是虚拟键码，SendInput 的 wVk 接受它。
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: key.to_vk(),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        // P2-15：SendInput 返回实际插入的事件数；0 表示被 UIPI 拦截或会话隔离。
        // 旧实现丢弃返回值，真机"Ctrl 没被释放"完全无迹可查；这里检查并记日志，
        // 仍不重试、不影响切换流程（与 D9 hook "失败不影响 KVM" 的纪律一致）。
        let sent = unsafe { SendInput(1, &input, core::mem::size_of::<INPUT>() as i32) };
        if sent != 1 {
            let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            eprintln!(
                "injector: SendInput 释放修饰键 {:?} 失败（返回 {}，GetLastError={}）——可能被 UIPI 拦截或会话隔离",
                key, sent, err
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_is_silent() {
        let n = NoopInjector;
        n.inject_key_up(Key::Ctrl);
        n.inject_key_up(Key::Alt);
    }

    #[test]
    fn recording_captures_keys_in_order() {
        let r = RecordingInjector::default();
        r.inject_key_up(Key::Ctrl);
        r.inject_key_up(Key::Shift);
        assert_eq!(*r.keys.lock().unwrap(), vec![Key::Ctrl, Key::Shift]);
    }

    #[test]
    fn vk_mapping_matches_win32_modifiers() {
        assert_eq!(Key::Ctrl.to_vk(), 0x11);
        assert_eq!(Key::Alt.to_vk(), 0x12);
        assert_eq!(Key::Shift.to_vk(), 0x10);
        assert_eq!(Key::Win.to_vk(), 0x5B);
    }
}
