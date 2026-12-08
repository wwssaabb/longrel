//! 应用映射控制协议消息类型（docs/APP-MAPPING-DESIGN.md §2.3、§2.4.1）。
//!
//! 与 KVM bridge 共用 127.0.0.1:38117 的 JSON-lines 通道与 seq/ack 纪律。
//! 本模块只定义类型与编解码，路由在 bridge 侧接入（待并发 D10 工作收尾后集成）。

use kvm_mapping::{AppInput, FrameMeta, WindowId, WindowInfo};
use serde::{Deserialize, Serialize};

/// 应用映射消息。用 `type` 标签与现有 KVM 消息共存于同一 JSON-lines 通道。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AppMessage {
    // --- B(控制端) → A(宿主) ---
    /// 请求 A 枚举可映射窗口。
    #[serde(rename = "app_list")]
    AppList { seq: u64 },
    /// 开始捕获指定窗口。
    #[serde(rename = "app_attach")]
    AppAttach { window_id: WindowId, seq: u64 },
    /// 停止捕获。
    #[serde(rename = "app_detach")]
    AppDetach { window_id: WindowId, seq: u64 },
    /// 输入事件（高优先路径，Seq 与画面帧独立）。
    #[serde(rename = "app_input")]
    AppInput(AppInput),
    /// 焦点进出（驱动 handoff 仲裁）。
    #[serde(rename = "app_focus")]
    AppFocus {
        window_id: WindowId,
        focused: bool,
        seq: u64,
    },
    /// 请求 A 启动应用并自动挂载（V3，F17）。
    #[serde(rename = "app_launch")]
    AppLaunch { exe: String, args: String, seq: u64 },
    /// 更新 A 机发布白名单（V2，F18）。
    #[serde(rename = "app_published")]
    AppPublished { exes: Vec<String>, seq: u64 },
    /// 更新画面里被映射窗口的高亮框颜色（无障碍：色弱用户自选醒目色）。
    /// 采集端就地更新共享原子，下一帧生效，不重启采集、不黑屏。
    #[serde(rename = "app_accent")]
    AppAccent { hex: String, seq: u64 },

    // --- A(宿主) → B(控制端) ---
    /// 窗口清单响应。
    #[serde(rename = "app_windows")]
    AppWindows { windows: Vec<WindowInfo>, seq: u64 },
    /// 捕获已建立。
    #[serde(rename = "app_attached")]
    AppAttached { window_id: WindowId, seq: u64 },
    /// 帧布局变化。
    #[serde(rename = "app_frame_meta")]
    AppFrameMeta(FrameMeta),
    /// 启动成功并已 attach。
    #[serde(rename = "app_launched")]
    AppLaunched {
        window_id: WindowId,
        pid: u32,
        seq: u64,
    },
    /// 启动失败：not_found / elevation_required / timeout。
    #[serde(rename = "app_launch_failed")]
    AppLaunchFailed { reason: String, seq: u64 },
}

impl AppMessage {
    /// 每条消息都带 seq（AppInput/FrameMeta 内嵌），供接收方按 seq 去重。
    pub fn seq(&self) -> u64 {
        match self {
            AppMessage::AppList { seq }
            | AppMessage::AppAttach { seq, .. }
            | AppMessage::AppDetach { seq, .. }
            | AppMessage::AppFocus { seq, .. }
            | AppMessage::AppLaunch { seq, .. }
            | AppMessage::AppPublished { seq, .. }
            | AppMessage::AppAccent { seq, .. }
            | AppMessage::AppWindows { seq, .. }
            | AppMessage::AppAttached { seq, .. }
            | AppMessage::AppLaunched { seq, .. }
            | AppMessage::AppLaunchFailed { seq, .. } => *seq,
            AppMessage::AppInput(input) => input.seq,
            AppMessage::AppFrameMeta(meta) => meta.seq,
        }
    }

    /// 是否需要接收方回 ack。ack 本身不是 AppMessage（沿用 bridge 的 `{"type":"ack"}`）。
    pub fn needs_ack(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_mapping::Rect;

    #[test]
    fn app_list_roundtrip_with_type_tag() {
        let msg = AppMessage::AppList { seq: 7 };
        let s = serde_json::to_string(&msg).unwrap();
        assert_eq!(s, r#"{"type":"app_list","seq":7}"#);
        let back: AppMessage = serde_json::from_str(&s).unwrap();
        assert_eq!(back, msg);
        assert_eq!(back.seq(), 7);
    }

    #[test]
    fn app_accent_roundtrip() {
        let msg = AppMessage::AppAccent {
            hex: "#ff5500".into(),
            seq: 12,
        };
        let s = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            s,
            "{\"type\":\"app_accent\",\"hex\":\"#ff5500\",\"seq\":12}"
        );
        let back: AppMessage = serde_json::from_str(&s).unwrap();
        assert_eq!(back, msg);
        assert_eq!(back.seq(), 12);
        // 恢复默认：空串也必须能过线，让采集端把框去掉。
        let clear = AppMessage::AppAccent {
            hex: "".into(),
            seq: 13,
        };
        let s = serde_json::to_string(&clear).unwrap();
        assert_eq!(serde_json::from_str::<AppMessage>(&s).unwrap(), clear);
    }

    fn app_attach_roundtrip() {
        let msg = AppMessage::AppAttach {
            window_id: WindowId(42),
            seq: 9,
        };
        let s = serde_json::to_string(&msg).unwrap();
        let back: AppMessage = serde_json::from_str(&s).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn app_windows_carries_window_info() {
        let windows = vec![WindowInfo {
            id: WindowId(1),
            title: "记事本".into(),
            pid: 1234,
            rect: Rect {
                x: 10,
                y: 20,
                w: 800,
                h: 600,
            },
            dpi: 144,
        }];
        let msg = AppMessage::AppWindows {
            windows: windows.clone(),
            seq: 3,
        };
        let s = serde_json::to_string(&msg).unwrap();
        let back: AppMessage = serde_json::from_str(&s).unwrap();
        assert_eq!(back, msg);
        assert!(back.needs_ack());
    }

    #[test]
    fn embedded_input_and_meta_seq_are_visible() {
        let input = AppInput {
            window_id: WindowId(1),
            nx: 0.5,
            ny: 0.5,
            buttons: 1,
            keys: vec![],
            seq: 88,
        };
        let msg = AppMessage::AppInput(input);
        assert_eq!(msg.seq(), 88);
        let meta = FrameMeta {
            window_id: WindowId(1),
            cw: 800,
            ch: 600,
            dpi: 96,
            seq: 89,
        };
        assert_eq!(AppMessage::AppFrameMeta(meta).seq(), 89);
    }

    #[test]
    fn all_messages_have_distinct_type_tags() {
        let msgs = vec![
            AppMessage::AppList { seq: 1 },
            AppMessage::AppAttach {
                window_id: WindowId(1),
                seq: 1,
            },
            AppMessage::AppDetach {
                window_id: WindowId(1),
                seq: 1,
            },
            AppMessage::AppInput(AppInput {
                window_id: WindowId(1),
                nx: 0.0,
                ny: 0.0,
                buttons: 0,
                keys: vec![],
                seq: 1,
            }),
            AppMessage::AppFocus {
                window_id: WindowId(1),
                focused: true,
                seq: 1,
            },
            AppMessage::AppLaunch {
                exe: "x".into(),
                args: "".into(),
                seq: 1,
            },
            AppMessage::AppPublished {
                exes: vec![],
                seq: 1,
            },
            AppMessage::AppAccent {
                hex: "#ff5500".into(),
                seq: 1,
            },
            AppMessage::AppWindows {
                windows: vec![],
                seq: 1,
            },
            AppMessage::AppAttached {
                window_id: WindowId(1),
                seq: 1,
            },
            AppMessage::AppFrameMeta(FrameMeta {
                window_id: WindowId(1),
                cw: 1,
                ch: 1,
                dpi: 96,
                seq: 1,
            }),
            AppMessage::AppLaunched {
                window_id: WindowId(1),
                pid: 1,
                seq: 1,
            },
            AppMessage::AppLaunchFailed {
                reason: "timeout".into(),
                seq: 1,
            },
        ];
        let mut tags: Vec<String> = msgs
            .iter()
            .map(|m| {
                serde_json::to_value(m).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        let n = tags.len();
        tags.sort();
        tags.dedup();
        assert_eq!(tags.len(), n, "type 标签必须互不相同");
    }
}
