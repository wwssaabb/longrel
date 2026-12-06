//! G7：把 UI 的 `longrel.hotkeys` 翻译成 deskflow-core 能读的 QSettings INI。
//!
//! 依据（均来自 vendor/deskflow 源码，非猜测）：
//! - `gui/config/ServerConfig.cpp:94`：热键写在 `internalConfig/hotkeys` 数组。
//! - `common/Hotkey.cpp` / `KeySequence.cpp`：每个热键含 `keys` 数组（Qt 键码）
//!   和 `actions` 数组；`Action::Type::switchToNextComputer = 5`。
//! - `apps/deskflow-core/CoreArgParser.cpp`：`--config <file>` 调用
//!   `Settings::setSettingsFile`，`deskflow-core server` 从该文件读热键。
//! - `lib/server/InputFilter.cpp` 的 `SwitchToNextComputerAction::perform`
//!   里调用 D9 hook `kvmNotifySwitch()` —— 必须选 action type 5 才能触发切换。
//!
//! 只给被控端（server 模式）写这份配置；控制端是 client 模式，没有 server 热键。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `Action::Type::switchToNextComputer` 的整数值（枚举第 6 项）。
pub const ACTION_SWITCH_TO_NEXT: u32 = 5;

/// 生成的 INI 与跳过项告警。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedHotkeys {
    pub text: String,
    pub warnings: Vec<String>,
    /// 成功写入的热键条数。
    pub count: usize,
}

/// Qt 修饰键值（`Qt::KeyboardModifier`，存进 KeySequence 的是 modifier 而非 Key_*）。
const QT_SHIFT: u32 = 0x02000000;
const QT_CONTROL: u32 = 0x04000000;
const QT_ALT: u32 = 0x08000000;
const QT_META: u32 = 0x10000000;
/// Qt::Key_ScrollLock，UI 默认热键 Ctrl+Alt+Scroll 的末键。
const QT_KEY_SCROLL_LOCK: u32 = 0x01000026;
/// Qt::Key_F1；F1..F35 连续。
const QT_KEY_F1: u32 = 0x01000030;

/// 解析 UI 热键字符串为 Qt 键码序列。未知键返回 Err，不静默丢键。
pub fn parse_hotkey(text: &str) -> Result<Vec<u32>, String> {
    let tokens: Vec<&str> = text.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
    if tokens.is_empty() {
        return Err("热键不能为空".to_string());
    }
    let mut keys = Vec::with_capacity(tokens.len());
    for token in &tokens {
        let code = match token.to_ascii_lowercase().as_str() {
            "shift" => QT_SHIFT,
            "ctrl" | "control" => QT_CONTROL,
            "alt" => QT_ALT,
            "win" | "meta" => QT_META,
            "scroll" | "scrolllock" => QT_KEY_SCROLL_LOCK,
            // 单字符：数字 0-9、字母 A-Z
            s if s.len() == 1 => {
                let c = s.as_bytes()[0];
                match c {
                    b'0'..=b'9' => u32::from(c),
                    b'a'..=b'z' => u32::from(c - b'a' + b'A'),
                    _ => return Err(format!("不支持的热键：{}", token)),
                }
            }
            // F1..F35
            s if s.starts_with('f') && s.len() > 1 => {
                let n: u32 = s[1..]
                    .parse()
                    .map_err(|_| format!("不支持的热键：{}", token))?;
                if !(1..=35).contains(&n) {
                    return Err(format!("不支持的热键：{}", token));
                }
                QT_KEY_F1 + n - 1
            }
            _ => return Err(format!("不支持的热键：{}", token)),
        };
        keys.push(code);
    }
    Ok(keys)
}

/// 生成 QSettings INI 文本。`switch` 是必须项（D9 hook 的触发键）。
/// 其它键无法解析时跳过并给出警告，避免一个坏键让全部热键失效。
pub fn render_hotkey_ini(hotkeys: &BTreeMap<String, String>) -> Result<RenderedHotkeys, String> {
    let switch = hotkeys
        .get("switch")
        .ok_or_else(|| "缺少 switch 热键：无法生成 deskflow 配置".to_string())?;
    let switch_keys = parse_hotkey(switch)?;

    let mut out = String::from("[internalConfig]\n");
    let mut valid: Vec<(String, Vec<u32>)> = vec![("switch".to_string(), switch_keys)];
    let mut warnings = Vec::new();

    for (name, value) in hotkeys {
        if name == "switch" {
            continue;
        }
        match parse_hotkey(value) {
            Ok(keys) => valid.push((name.clone(), keys)),
            Err(e) => warnings.push(format!("热键 {} 已跳过：{}（{}）", name, e, value)),
        }
    }

    out.push_str(&format!("hotkeys\\size={}\n", valid.len()));
    for (idx, (_name, keys)) in valid.iter().enumerate() {
        let base = format!("hotkeys\\{}", idx + 1);
        out.push_str(&format!("{}\\keys\\size={}\n", base, keys.len()));
        for (k, code) in keys.iter().enumerate() {
            out.push_str(&format!("{}\\keys\\{}\\key={}\n", base, k + 1, code));
        }
        // 一个热键绑定一个 switchToNextComputer 动作（D9 hook 挂在这个 action 上）
        out.push_str(&format!("{}\\actions\\size=1\n", base));
        let action = format!("{}\\actions\\1", base);
        out.push_str(&format!("{}\\keys\\size=0\n", action));
        out.push_str(&format!("{}\\type={}\n", action, ACTION_SWITCH_TO_NEXT));
        out.push_str(&format!("{}\\typeScreenNames\\size=0\n", action));
        out.push_str(&format!("{}\\switchScreenName=\n", action));
        out.push_str(&format!("{}\\switchInDirection=0\n", action));
        out.push_str(&format!("{}\\lockCursorToScreen=0\n", action));
        out.push_str(&format!("{}\\activeOnRelease=false\n", action));
        out.push_str(&format!("{}\\hasScreens=false\n", action));
        out.push_str(&format!("{}\\restartServer=false\n", action));
    }

    Ok(RenderedHotkeys {
        text: out,
        warnings,
        count: valid.len(),
    })
}

/// 原子写热键 INI（先写同目录临时文件再 rename），避免中断产生半截配置。
pub fn write_hotkey_config(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("conf.tmp");
    std::fs::write(&tmp, text)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// `%APPDATA%\Longrel\deskflow\longrel.conf`。
pub fn deskflow_config_path() -> PathBuf {
    crate::config_dir().join("deskflow").join("longrel.conf")
}
