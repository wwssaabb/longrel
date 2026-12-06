//! G7：bridge 启动时的座位表注入。
//!
//! `launcher` 把 `%APPDATA%\Longrel\config.json` 的座位表原子写成
//! `seats.json`，`kvm-bridge --seats <path>` 启动时恢复 SeatTable，
//! 此后 `switch_to` 只能切到已绑定的座位；`state` 响应回显座位表。

use kvm_handoff::SeatSnapshot;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 座位表条目，与 launcher 的 `config::SeatEntry` 同形。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatRow {
    pub seat: u8,
    #[serde(rename = "device_id")]
    pub device_id: String,
    pub name: String,
    pub connected: bool,
}

impl From<SeatRow> for SeatSnapshot {
    fn from(row: SeatRow) -> Self {
        Self {
            seat: row.seat,
            device_id: row.device_id,
            name: row.name,
            connected: row.connected,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatBootstrap {
    pub seat_limit: usize,
    pub seats: Vec<SeatRow>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CliArgs {
    pub seats_path: Option<String>,
    pub seat_limit: Option<usize>,
}

/// 解析 bridge 命令行。只接受 `--seats <path>` / `--seat-limit <n>`。
pub fn parse_argv(args: &[&str]) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--seats" => {
                i += 1;
                let value = args.get(i).ok_or("--seats 缺少路径")?;
                if value.starts_with("--") {
                    return Err("--seats 缺少路径".to_string());
                }
                parsed.seats_path = Some((*value).to_string());
            }
            "--seat-limit" => {
                i += 1;
                let value = args.get(i).ok_or("--seat-limit 缺少数值")?;
                parsed.seat_limit = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| format!("--seat-limit 非法数值：{}", value))?,
                );
            }
            other => return Err(format!("未知参数：{}", other)),
        }
        i += 1;
    }
    Ok(parsed)
}

/// 从 JSON 文件读取座位表；文件缺失或损坏时返回 Err（由调用方决定是否降级）。
pub fn load_seats(path: &Path) -> Result<SeatBootstrap, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读取座位表 {} 失败：{}", path.display(), e))?;
    serde_json::from_str(&text).map_err(|e| format!("座位表 {} 格式错误：{}", path.display(), e))
}
