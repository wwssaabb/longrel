//! G7：bridge 启动时的座位表注入。
//!
//! `launcher` 把 `%APPDATA%\Longrel\config.json` 的座位表原子写成
//! `seats.json`，`kvm-bridge --seats <path>` 启动时恢复 SeatTable，
//! 此后 `switch_to` 只能切到已绑定的座位；`state` 响应回显座位表。

use kvm_appstream::FrameEndpoint;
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
    /// 帧通道端点（F6）。None = 未显式指定，由 `main` 落到默认回环。
    pub frame_endpoint: Option<FrameEndpoint>,
    /// `--no-frame`：显式关闭帧通道（此时 app_attach 会 fail-closed）。
    pub frame_disabled: bool,
    /// F7 渲染下行端点。None = 未显式指定，由 `main` 落到默认回环。
    pub render_endpoint: Option<FrameEndpoint>,
    /// `--no-render`：显式关闭下行（B 机看不到画面，但挂载与采集照常）。
    pub render_disabled: bool,
    /// 控制通道端点（38117）。None = 默认回环；跨机联调需显式绑 LAN。
    pub control_endpoint: Option<FrameEndpoint>,
    /// P1-1：跨机配对码。非空时，非回环对端在控制口/帧口/渲染口都须先通过
    /// 配对码握手；回环对端豁免（单机自身进程与既有测试零回归）。
    pub auth_token: Option<String>,
}

/// 解析 bridge 命令行。
/// 座位表：`--seats <path>` / `--seat-limit <n>`；
/// 帧通道：`--frame-lan`（绑 0.0.0.0）/ `--frame-bind <ip:port>` / `--no-frame`；
/// 渲染下行：`--render-lan` / `--render-bind <ip:port>` / `--no-render`；
/// 控制通道：`--control-lan`（绑 0.0.0.0:38117）/ `--control-bind <ip:port>`。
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
            "--frame-lan" => {
                if parsed.frame_endpoint.is_some() {
                    return Err("--frame-lan 与 --frame-bind 不能同时使用".to_string());
                }
                parsed.frame_endpoint = Some(FrameEndpoint::lan());
            }
            "--frame-bind" => {
                i += 1;
                let value = args.get(i).ok_or("--frame-bind 缺少地址")?;
                if value.starts_with("--") {
                    return Err("--frame-bind 缺少地址".to_string());
                }
                if parsed.frame_endpoint.is_some() {
                    return Err("--frame-bind 与 --frame-lan 不能同时使用".to_string());
                }
                parsed.frame_endpoint =
                    Some(FrameEndpoint::parse(value).map_err(|e| format!("--frame-bind {}", e))?);
            }
            "--no-frame" => parsed.frame_disabled = true,
            "--render-lan" => {
                if parsed.render_endpoint.is_some() {
                    return Err("--render-lan 与 --render-bind 不能同时使用".to_string());
                }
                parsed.render_endpoint = Some(FrameEndpoint::render_lan());
            }
            "--render-bind" => {
                i += 1;
                let value = args.get(i).ok_or("--render-bind 缺少地址")?;
                if value.starts_with("--") {
                    return Err("--render-bind 缺少地址".to_string());
                }
                if parsed.render_endpoint.is_some() {
                    return Err("--render-bind 与 --render-lan 不能同时使用".to_string());
                }
                parsed.render_endpoint =
                    Some(FrameEndpoint::parse(value).map_err(|e| format!("--render-bind {}", e))?);
            }
            "--no-render" => parsed.render_disabled = true,
            "--control-lan" => {
                if parsed.control_endpoint.is_some() {
                    return Err("--control-lan 与 --control-bind 不能同时使用".to_string());
                }
                parsed.control_endpoint = Some(FrameEndpoint::control_lan());
            }
            "--control-bind" => {
                i += 1;
                let value = args.get(i).ok_or("--control-bind 缺少地址")?;
                if value.starts_with("--") {
                    return Err("--control-bind 缺少地址".to_string());
                }
                if parsed.control_endpoint.is_some() {
                    return Err("--control-bind 与 --control-lan 不能同时使用".to_string());
                }
                parsed.control_endpoint =
                    Some(FrameEndpoint::parse(value).map_err(|e| format!("--control-bind {}", e))?);
            }
            "--auth-token" => {
                i += 1;
                let value = args.get(i).ok_or("--auth-token 缺少配对码")?;
                if value.starts_with("--") {
                    return Err("--auth-token 缺少配对码".to_string());
                }
                kvm_appstream::auth::validate_token(value)
                    .map_err(|e| format!("--auth-token 非法：{}", e))?;
                parsed.auth_token = Some(value.trim().to_string());
            }
            other => return Err(format!("未知参数：{}", other)),
        }
        i += 1;
    }
    if parsed.frame_disabled && parsed.frame_endpoint.is_some() {
        return Err("--no-frame 与 --frame-lan/--frame-bind 不能同时使用".to_string());
    }
    if parsed.render_disabled && parsed.render_endpoint.is_some() {
        return Err("--no-render 与 --render-lan/--render-bind 不能同时使用".to_string());
    }
    Ok(parsed)
}

/// 从 JSON 文件读取座位表；文件缺失或损坏时返回 Err（由调用方决定是否降级）。
pub fn load_seats(path: &Path) -> Result<SeatBootstrap, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读取座位表 {} 失败：{}", path.display(), e))?;
    serde_json::from_str(&text).map_err(|e| format!("座位表 {} 格式错误：{}", path.display(), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_seat_args_unchanged() {
        let parsed = parse_argv(&["--seats", "s.json", "--seat-limit", "3"]).unwrap();
        assert_eq!(parsed.seats_path.as_deref(), Some("s.json"));
        assert_eq!(parsed.seat_limit, Some(3));
        assert_eq!(parsed.frame_endpoint, None, "未指定时由 main 落到默认回环");
        assert!(!parsed.frame_disabled);
        assert_eq!(
            parsed.control_endpoint, None,
            "控制口未指定时由 main 落到默认回环"
        );
    }

    #[test]
    fn parses_frame_flags() {
        let lan = parse_argv(&["--frame-lan"]).unwrap();
        assert_eq!(lan.frame_endpoint, Some(FrameEndpoint::lan()));

        let custom = parse_argv(&["--frame-bind", "192.168.1.9:39000"]).unwrap();
        let ep = custom.frame_endpoint.unwrap();
        assert_eq!(ep.port, 39000);
        assert!(ep.binds_lan());

        let off = parse_argv(&["--no-frame"]).unwrap();
        assert!(off.frame_disabled);
        assert_eq!(off.frame_endpoint, None);
    }

    #[test]
    fn frame_flag_conflicts_are_rejected() {
        assert!(parse_argv(&["--frame-lan", "--frame-bind", "127.0.0.1:38118"]).is_err());
        assert!(parse_argv(&["--no-frame", "--frame-lan"]).is_err());
        assert!(parse_argv(&["--frame-bind"]).is_err());
        assert!(
            parse_argv(&["--frame-bind", "127.0.0.1:0"]).is_err(),
            "端口 0 必须拒绝"
        );
        assert!(parse_argv(&["--frame-bind", "example.com:38118"]).is_err());
    }

    #[test]
    fn parses_render_flags() {
        let lan = parse_argv(&["--render-lan"]).unwrap();
        assert_eq!(lan.render_endpoint, Some(FrameEndpoint::render_lan()));
        assert_eq!(lan.render_endpoint.unwrap().port, 38119, "下行必须是 38119");

        let custom = parse_argv(&["--render-bind", "192.168.1.9:38119"]).unwrap();
        assert_eq!(custom.render_endpoint.unwrap().port, 38119);

        let off = parse_argv(&["--no-render"]).unwrap();
        assert!(off.render_disabled);
        assert_eq!(off.render_endpoint, None);
        // 上下行互不影响：关下行不关上行。
        assert!(!off.frame_disabled);
        assert_eq!(off.frame_endpoint, None);
    }

    #[test]
    fn render_flag_conflicts_are_rejected() {
        assert!(parse_argv(&["--render-lan", "--render-bind", "127.0.0.1:38119"]).is_err());
        assert!(parse_argv(&["--no-render", "--render-lan"]).is_err());
        assert!(parse_argv(&["--render-bind"]).is_err());
        assert!(parse_argv(&["--render-bind", "127.0.0.1:0"]).is_err());
        assert!(parse_argv(&["--render-bind", "example.com:38119"]).is_err());
    }

    #[test]
    fn parses_control_flags() {
        let lan = parse_argv(&["--control-lan"]).unwrap();
        assert_eq!(lan.control_endpoint, Some(FrameEndpoint::control_lan()));
        let lan_ep = lan.control_endpoint.unwrap();
        assert_eq!(lan_ep.port, 38117);
        assert!(lan_ep.binds_lan());

        let custom = parse_argv(&["--control-bind", "192.168.0.6:38117"]).unwrap();
        let ep = custom.control_endpoint.unwrap();
        assert_eq!(ep.port, 38117);
        assert_eq!(ep.ip, "192.168.0.6".parse::<std::net::IpAddr>().unwrap());
        assert!(ep.binds_lan());
    }

    #[test]
    fn control_flag_conflicts_are_rejected() {
        assert!(parse_argv(&["--control-lan", "--control-bind", "127.0.0.1:38117"]).is_err());
        assert!(parse_argv(&["--control-bind", "127.0.0.1:38117", "--control-lan"]).is_err());
        assert!(parse_argv(&["--control-lan", "--control-lan"]).is_err());
        assert!(parse_argv(&["--control-bind"]).is_err());
        assert!(
            parse_argv(&["--control-bind", "127.0.0.1:0"]).is_err(),
            "端口 0 必须拒绝"
        );
        assert!(parse_argv(&["--control-bind", "example.com:38117"]).is_err());
    }

    #[test]
    fn unknown_flag_still_fails_closed() {
        assert!(parse_argv(&["--frame"]).is_err());
    }

    #[test]
    fn parses_auth_token_and_rejects_bad_values() {
        let ok = parse_argv(&["--auth-token", "abcdef123456"]).unwrap();
        assert_eq!(ok.auth_token.as_deref(), Some("abcdef123456"));
        assert!(parse_argv(&["--auth-token"]).is_err());
        assert!(parse_argv(&["--auth-token", "--frame-lan"]).is_err());
        assert!(
            parse_argv(&["--auth-token", "abc"]).is_err(),
            "少于 6 位必须拒绝"
        );
        assert!(parse_argv(&["--auth-token", "has space"]).is_err());
        assert!(parsed_default_has_no_token());
    }

    fn parsed_default_has_no_token() -> bool {
        parse_argv(&[]).unwrap().auth_token.is_none()
    }
}
