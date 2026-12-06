//! 应用映射协议路由（F3 剩余 + F14/F15）。
//!
//! bridge 在 JSON-lines 通道里识别 `app_*` 消息，交给本模块：
//! - `AppMessage` 解析（复用 appstream 的 12 种消息类型）；
//! - `ProtocolSession` 做状态映射（非法迁移 fail-closed）；
//! - 产出 `AppRouteResult`：需要回给客户端的响应 + 交给采集端的 effect。
//!
//! KVM 零回归：非 `app_*` 消息完全不经过本模块；无采集端注册时 app_* 回明确错误，
//! 不影响 KVM 热键 / 座位表链路。
//!
//! 跨连接 seq 去重：app 消息走独立的 `ProtocolSession.last_seq`，与 bridge 主
//! `BridgeState.last_seq` 隔离，避免应用映射消息意外推进 KVM seq 水位。

use kvm_appstream::{
    AppMessage, ProtocolEffect, ProtocolSession, WindowId,
};
use serde_json::Value;

/// 路由结果：响应消息 + 需要交给采集端的 effect。
#[derive(Debug, Clone, PartialEq)]
pub struct AppRouteResult {
    /// 需要写回客户端的 JSON 消息（通常含 app_* 响应）。
    pub responses: Vec<Value>,
    /// 协议状态机产出的副作用（采集端按此执行）。
    pub effects: Vec<ProtocolEffect>,
}

impl Default for AppRouteResult {
    fn default() -> Self {
        Self { responses: Vec::new(), effects: Vec::new() }
    }
}

/// 应用映射路由器。包住 ProtocolSession，按 seq 幂等。
#[derive(Debug, Clone, PartialEq)]
pub struct AppRouter {
    session: ProtocolSession,
}

impl Default for AppRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl AppRouter {
    pub fn new() -> Self {
        Self { session: ProtocolSession::new() }
    }

    /// 判断一个 kind 是否为应用映射消息（`app_` 前缀）。
    pub fn is_app_message(kind: &str) -> bool {
        kind.starts_with("app_")
    }

    /// 路由一条完整 JSON 消息。解析失败返回 `error` 响应，不改变会话状态。
    pub fn route(&mut self, value: &Value) -> AppRouteResult {
        let msg: AppMessage = match serde_json::from_value(value.clone()) {
            Ok(m) => m,
            Err(e) => {
                return AppRouteResult {
                    responses: vec![serde_json::json!({
                        "type": "app_error",
                        "reason": format!("invalid_message: {}", e),
                    })],
                    effects: Vec::new(),
                };
            }
        };
        let seq = msg.seq();
        let effect = self.session.handle(&msg);
        let mut result = AppRouteResult::default();
        match effect {
            ProtocolEffect::Reject(reason) => {
                result.responses.push(serde_json::json!({
                    "type": "app_error", "reason": reason, "seq": seq,
                }));
            }
            other => {
                // 把 effect 交给采集端，同时回一条 ack 型响应（含 seq）。
                result.effects.push(other);
                result.responses.push(serde_json::json!({
                    "type": "app_ack", "seq": seq,
                }));
            }
        }
        result
    }

    /// 当前会话快照（供诊断/UI）。
    pub fn snapshot(&self) -> (String, Option<u64>) {
        let (mode, mounted) = self.session.snapshot();
        let name = match mode {
            kvm_appstream::SessionMode::Local => "local",
            kvm_appstream::SessionMode::RemoteFull => "remote_full",
            kvm_appstream::SessionMode::RemoteApp => "remote_app",
        };
        (name.into(), mounted.map(|WindowId(id)| id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_app_messages_by_prefix() {
        assert!(AppRouter::is_app_message("app_attach"));
        assert!(AppRouter::is_app_message("app_list"));
        assert!(!AppRouter::is_app_message("switch"));
        assert!(!AppRouter::is_app_message("clipboard"));
    }

    #[test]
    fn route_app_list_returns_ack_and_effect() {
        let mut r = AppRouter::new();
        let out = r.route(&serde_json::json!({"type": "app_list", "seq": 1}));
        assert_eq!(out.effects, vec![ProtocolEffect::RequestWindowList]);
        assert_eq!(out.responses[0]["type"], "app_ack");
        assert_eq!(out.responses[0]["seq"], 1);
    }

    #[test]
    fn invalid_message_returns_error_without_state_change() {
        let mut r = AppRouter::new();
        let before = r.snapshot();
        let out = r.route(&serde_json::json!({"type": "app_attach", "window_id": "bad"}));
        assert_eq!(out.responses[0]["type"], "app_error");
        assert!(out.effects.is_empty());
        assert_eq!(r.snapshot(), before);
    }

    #[test]
    fn attach_then_input_follows_protocol_state_machine() {
        let mut r = AppRouter::new();
        r.route(&serde_json::json!({
            "type": "app_attach", "window_id": 42, "seq": 1
        }));
        // 未 focus → input 被拒
        let out = r.route(&serde_json::json!({
            "type": "app_input", "window_id": 42, "nx": 0.5, "ny": 0.5,
            "buttons": 1, "keys": [], "seq": 2
        }));
        assert_eq!(out.responses[0]["type"], "app_error");
        assert!(out.effects.is_empty());
    }

    #[test]
    fn duplicate_seq_is_rejected() {
        let mut r = AppRouter::new();
        r.route(&serde_json::json!({"type": "app_list", "seq": 5}));
        let out = r.route(&serde_json::json!({"type": "app_list", "seq": 5}));
        assert_eq!(out.responses[0]["type"], "app_error");
        assert_eq!(out.responses[0]["reason"], "duplicate_or_stale_seq");
    }

    #[test]
    fn error_response_has_no_seq_for_parse_failure() {
        let mut r = AppRouter::new();
        let out = r.route(&serde_json::json!({"type": "app_attach"}));
        assert_eq!(out.responses[0]["type"], "app_error");
        assert!(out.responses[0].get("seq").is_none());
    }
}
