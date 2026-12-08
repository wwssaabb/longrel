//! G7：把 UI 的 `longrel.hotkeys` 翻译成 deskflow-core 真正能读的配置。
//!
//! 依据（均来自 vendor/deskflow 1.27.0 源码，非猜测）：
//! - `apps/deskflow-core/CoreArgs.h`：`--settings <file>`（或 `-s`）是唯一合法的配置参数；
//!   `--config` 会被判为 Unknown option。
//! - `lib/common/Settings.cpp::serverConfigFile()`：server 模式真正读的是
//!   `server/externalConfigFile` 指向的文件，默认 `C:/ProgramData/Deskflow/deskflow-server.conf`。
//!   所以 settings 文件与 server 配置文件必须**分成两份**：前者写 QSettings 的
//!   `[server]` 段，后者写 deskflow 自己的 `section: options` 文本。
//! - `lib/server/Config.cpp::readSectionOptions()`：热键行格式是
//!   `keystroke(Control+Alt+ScrollLock) = switchToNextScreen`。
//! - `lib/server/InputFilter.cpp` 的 `SwitchToNextComputerAction::perform`
//!   里调用 D9 hook `kvmNotifySwitch()` —— 必须选 `switchToNextScreen`。
//!
//! 只给被控端（server 模式）写这两份配置；控制端是 client 模式，没有 server 热键。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 生成的 server 配置与跳过项告警。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedHotkeys {
    pub text: String,
    pub warnings: Vec<String>,
    /// 成功写入的热键条数。
    pub count: usize,
}

/// Qt 修饰键值（`Qt::KeyboardModifier`，仅用于校验 UI 热键串）。
const QT_SHIFT: u32 = 0x02000000;
const QT_CONTROL: u32 = 0x04000000;
const QT_ALT: u32 = 0x08000000;
const QT_META: u32 = 0x10000000;
const QT_KEY_SCROLL_LOCK: u32 = 0x01000026;
const QT_KEY_F1: u32 = 0x01000030;

/// 解析 UI 热键字符串为 Qt 键码序列。未知键返回 Err，不静默丢键。
pub fn parse_hotkey(text: &str) -> Result<Vec<u32>, String> {
    let tokens: Vec<&str> = text
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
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
            s if s.len() == 1 => {
                let c = s.as_bytes()[0];
                match c {
                    b'0'..=b'9' => u32::from(c),
                    b'a'..=b'z' => u32::from(c - b'a' + b'A'),
                    _ => return Err(format!("不支持的热键：{}", token)),
                }
            }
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

/// 把 UI 热键串转成 deskflow 配置里的 `keystroke(...)` 参数。
/// 复用 parse_hotkey 做校验，再按 vendor 的 KeyTypes.cpp 名称表映射。
fn deskflow_hotkey_text(text: &str) -> Result<String, String> {
    parse_hotkey(text)?;
    let mapped: Vec<String> = text
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|token| {
            let lower = token.to_ascii_lowercase();
            match lower.as_str() {
                "shift" => "Shift".to_string(),
                "ctrl" | "control" => "Control".to_string(),
                "alt" => "Alt".to_string(),
                "win" | "meta" => "Meta".to_string(),
                "scroll" | "scrolllock" => "ScrollLock".to_string(),
                s if s.len() == 1 => token.to_ascii_uppercase(),
                s if s.starts_with('f') && s.len() > 1 => token.to_ascii_uppercase(),
                _ => token.to_string(),
            }
        })
        .collect();
    Ok(mapped.join("+"))
}

/// 生成 deskflow 原生 server 配置（`section: options` 文本）。
/// `switch` 是必须项；其它键无法解析时跳过并给出警告。
pub fn render_hotkey_config(hotkeys: &BTreeMap<String, String>) -> Result<RenderedHotkeys, String> {
    // 空/缺失 switch 时回退默认热键：用户清空热键配置不该导致整条启动链
    // 失败（RustDesk 和 bridge 都起不来）。宁可给默认值，也要能连上。
    let default_switch = "Ctrl+Alt+Scroll".to_string();
    let switch = hotkeys.get("switch").unwrap_or(&default_switch);
    let switch_text = deskflow_hotkey_text(switch)?;

    let mut out = String::from("section: options\n");
    let mut valid: Vec<String> = vec![format!(
        "\tkeystroke({}) = switchToNextScreen\n",
        switch_text
    )];
    let mut warnings = Vec::new();

    for (name, value) in hotkeys {
        if name == "switch" {
            continue;
        }
        match deskflow_hotkey_text(value) {
            Ok(text) => valid.push(format!("\tkeystroke({}) = switchToNextScreen\n", text)),
            Err(e) => warnings.push(format!("热键 {} 已跳过：{}（{}）", name, e, value)),
        }
    }

    let count = valid.len();
    for line in valid {
        out.push_str(&line);
    }
    out.push_str("end\n\n");

    Ok(RenderedHotkeys {
        text: out,
        warnings,
        count,
    })
}

/// 原子写配置（先写同目录临时文件再 rename），避免中断产生半截文件。
pub fn write_config(path: &Path, text: &str) -> std::io::Result<()> {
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

/// 生成 `--settings` 指向的 QSettings INI，让 server 去读我们自己的 server.conf。
/// 路径用正斜杠写，避免 QSettings 把反斜杠当转义符。
pub fn render_settings_ini(server_path: &Path) -> String {
    let normalized = server_path.to_string_lossy().replace('\\', "/");
    format!(
        "[server]\nexternalConfig=true\nexternalConfigFile={}\n",
        normalized
    )
}

/// `--settings` 传入的配置文件：`%APPDATA%\Longrel\deskflow\longrel.conf`。
pub fn deskflow_config_path() -> PathBuf {
    crate::config_dir().join("deskflow").join("longrel.conf")
}

/// 真正的 server 配置：`%APPDATA%\Longrel\deskflow\server.conf`。
pub fn deskflow_server_config_path() -> PathBuf {
    crate::config_dir().join("deskflow").join("server.conf")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_ini_points_to_server_config() {
        let text = render_settings_ini(Path::new(
            "C:\\Users\\long\\AppData\\Roaming\\Longrel\\deskflow\\server.conf",
        ));
        assert!(text.contains("[server]\n"));
        assert!(text.contains("externalConfig=true\n"));
        assert!(text.contains(
            "externalConfigFile=C:/Users/long/AppData/Roaming/Longrel/deskflow/server.conf"
        ));
    }

    #[test]
    fn hotkey_config_uses_deskflow_native_sections() {
        let mut hk = BTreeMap::new();
        hk.insert("switch".to_string(), "Ctrl+Alt+Scroll".to_string());
        let rendered = render_hotkey_config(&hk).unwrap();
        assert_eq!(
            rendered.text,
            "section: options\n\tkeystroke(Control+Alt+ScrollLock) = switchToNextScreen\nend\n\n"
        );
    }
}
