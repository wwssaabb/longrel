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

use kvm_appstream::{AppMessage, ProtocolEffect, ProtocolSession, WindowId, WindowInfo};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Mutex;

/// 窗口清单提供者：由宿主侧（A 机采集端）实现真枚举。
/// bridge 纯逻辑 crate 不依赖 Win32——通过 trait 注入，测试可用 mock。
pub trait WindowListProvider: Send + Sync {
    fn list_windows(&self) -> Vec<WindowInfo>;
}

/// 简单函数式 provider（方便宿主注入闭包）。
pub struct FnWindowListProvider<F>(pub F);
impl<F> WindowListProvider for FnWindowListProvider<F>
where
    F: Fn() -> Vec<WindowInfo> + Send + Sync,
{
    fn list_windows(&self) -> Vec<WindowInfo> {
        (self.0)()
    }
}

/// 路由结果：响应消息 + 需要交给采集端的 effect。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AppRouteResult {
    /// 需要写回客户端的 JSON 消息（通常含 app_* 响应）。
    pub responses: Vec<Value>,
    /// 协议状态机产出的副作用（采集端按此执行）。
    pub effects: Vec<ProtocolEffect>,
}

/// 应用映射路由器。包住 ProtocolSession，按 seq 幂等。
///
/// P0-7：会话状态用短临界区 Mutex 保护，`route` 是 `&self`；慢速
/// `window_provider.list_windows()`（Win32 EnumWindows）在**任何锁外**执行。
/// 调用方可以直接用 `Arc<AppRouter>` 跨连接共享，不必再套外层大锁。
pub struct AppRouter {
    session: Mutex<ProtocolSession>,
    /// None = A 机未接采集端：app_list 明确报 no_window_provider，不返回假清单。
    window_provider: Option<std::sync::Arc<dyn WindowListProvider>>,
}

impl Default for AppRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl AppRouter {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(ProtocolSession::new()),
            window_provider: None,
        }
    }

    /// 注入窗口清单提供者（A 机采集端）。未注入时 app_list 走 fail-closed。
    pub fn with_window_provider(
        mut self,
        provider: std::sync::Arc<dyn WindowListProvider>,
    ) -> Self {
        self.window_provider = Some(provider);
        self
    }

    /// 判断一个 kind 是否为应用映射消息（`app_` 前缀）。
    pub fn is_app_message(kind: &str) -> bool {
        kind.starts_with("app_")
    }

    /// 路由一条完整 JSON 消息。解析失败返回 `error` 响应，不改变会话状态。
    ///
    /// 会话锁只在状态转移期间持有，随后立即释放；`app_list` 的窗口枚举
    /// 在锁外完成，枚举慢不会阻塞其它协议操作。
    pub fn route(&self, value: &Value) -> AppRouteResult {
        // P2-6：直接从 `&Value` 反序列化（零拷贝借用），不再 `value.clone()` 深拷贝
        // 整棵 JSON 树；文本只在 bridge 读行时解析一次。
        let msg: AppMessage = match AppMessage::deserialize(value) {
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
        let is_app_list = matches!(msg, AppMessage::AppList { .. });
        let effect = {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            session.handle(&msg)
        }; // 会话锁在此释放；下面的慢枚举绝不在锁内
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
                if is_app_list {
                    // app_list 特殊：有 provider 时回真实清单（app_windows），否则明确报错。
                    match self.window_provider.as_ref() {
                        Some(p) => {
                            let windows = p.list_windows();
                            result.responses.push(serde_json::json!({
                                "type": "app_ack", "seq": seq,
                            }));
                            result.responses.push(serde_json::json!({
                                "type": "app_windows", "seq": seq, "windows": windows,
                            }));
                        }
                        None => {
                            // fail-closed：未接采集端不返回空清单冒充"没有窗口"。
                            result.responses.clear();
                            result.effects.clear();
                            result.responses.push(serde_json::json!({
                                "type": "app_error", "reason": "no_window_provider", "seq": seq,
                            }));
                        }
                    }
                } else {
                    result.responses.push(serde_json::json!({
                        "type": "app_ack", "seq": seq,
                    }));
                }
            }
        }
        result
    }

    /// P2-18：宿主执行 `ProtocolEffect::Attach` 失败时回滚会话里的挂载登记，
    /// 使同一窗口重试 `app_attach` 能再次产出 `Attach` effect（而不是 `Accepted` 黑屏）。
    /// 返回是否真的回滚（非当前挂载窗口为 no-op）。
    pub fn rollback_attach(&self, window: WindowId) -> bool {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .rollback_attach(window)
    }

    /// P1-5：KVM 热键切整屏/回本机，驱动**同一个** `ProtocolSession`：
    /// 切到座位 >0 → RemoteFull（`should_forward` 随即拒绝 app 输入，避免双路注入）；
    /// 切回座位 0 → Local。与 app_* 通道共用一份会话，不再维护第二套状态机。
    pub fn handle_kvm_switch(&self, seq: u64, seat: u8) -> ProtocolEffect {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .handle_kvm_switch(seq, seat)
    }

    /// 新控制会话（hello seq=0）到来时重置 KVM 热键水位。
    pub fn reset_kvm_seq(&self) {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_kvm_seq();
    }

    /// 当前会话快照（供诊断/UI）。
    pub fn snapshot(&self) -> (String, Option<u64>) {
        let (mode, mounted) = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn slow_window_enumeration_does_not_block_other_router_operations() {
        // P0-7：EnumWindows 慢枚举不能在共享锁内执行。这里用故意慢 700ms 的
        // mock provider 占住一次 app_list，同时从另一条路径路由 app_attach；
        // 若枚举在锁内，第二次调用会被阻塞超过 300ms。
        struct SlowProvider {
            started: Arc<AtomicBool>,
        }
        impl WindowListProvider for SlowProvider {
            fn list_windows(&self) -> Vec<WindowInfo> {
                use kvm_appstream::{Rect, WindowId};
                self.started.store(true, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(700));
                vec![WindowInfo {
                    id: WindowId(42),
                    title: "慢窗口".into(),
                    pid: 7,
                    rect: Rect {
                        x: 0,
                        y: 0,
                        w: 640,
                        h: 480,
                    },
                    dpi: 96,
                }]
            }
        }

        let started = Arc::new(AtomicBool::new(false));
        let router = Arc::new(
            AppRouter::new().with_window_provider(Arc::new(SlowProvider {
                started: Arc::clone(&started),
            })),
        );
        let slow_router = Arc::clone(&router);
        let slow = thread::spawn(move || {
            let out = slow_router.route(&serde_json::json!({"type": "app_list", "seq": 1}));
            assert_eq!(out.responses[1]["type"], "app_windows");
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while !started.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(started.load(Ordering::SeqCst), "慢枚举应已进入 provider");

        let begin = Instant::now();
        let other = router.route(&serde_json::json!({
            "type": "app_attach", "window_id": 9, "seq": 2
        }));
        let elapsed = begin.elapsed();
        assert!(other.effects.contains(&ProtocolEffect::Attach(WindowId(9))));
        assert!(
            elapsed < Duration::from_millis(300),
            "慢枚举期间其它路由操作不应被阻塞，实际耗时 {:?}",
            elapsed
        );
        slow.join().unwrap();
    }

    #[test]
    fn detects_app_messages_by_prefix() {
        assert!(AppRouter::is_app_message("app_attach"));
        assert!(AppRouter::is_app_message("app_list"));
        assert!(!AppRouter::is_app_message("switch"));
        assert!(!AppRouter::is_app_message("clipboard"));
    }

    #[test]
    fn route_app_list_without_provider_fails_closed() {
        let r = AppRouter::new();
        let out = r.route(&serde_json::json!({"type": "app_list", "seq": 1}));
        // 未接采集端：明确报错，不返回空清单冒充"没有窗口"。
        assert_eq!(out.responses[0]["type"], "app_error");
        assert_eq!(out.responses[0]["reason"], "no_window_provider");
        assert!(out.effects.is_empty());
    }

    #[test]
    fn route_app_list_with_provider_returns_real_window_list() {
        use kvm_appstream::{Rect, WindowId};
        let provider = FnWindowListProvider(|| {
            vec![WindowInfo {
                id: WindowId(42),
                title: "记事本".into(),
                pid: 7,
                rect: Rect {
                    x: 0,
                    y: 0,
                    w: 800,
                    h: 600,
                },
                dpi: 96,
            }]
        });
        let r = AppRouter::new().with_window_provider(std::sync::Arc::new(provider));
        let out = r.route(&serde_json::json!({"type": "app_list", "seq": 3}));
        assert_eq!(out.effects, vec![ProtocolEffect::RequestWindowList]);
        assert_eq!(out.responses[0]["type"], "app_ack");
        assert_eq!(out.responses[1]["type"], "app_windows");
        assert_eq!(out.responses[1]["windows"][0]["title"], "记事本");
        assert_eq!(out.responses[1]["windows"][0]["id"], 42);
    }

    #[test]
    fn invalid_message_returns_error_without_state_change() {
        let r = AppRouter::new();
        let before = r.snapshot();
        let out = r.route(&serde_json::json!({"type": "app_attach", "window_id": "bad"}));
        assert_eq!(out.responses[0]["type"], "app_error");
        assert!(out.effects.is_empty());
        assert_eq!(r.snapshot(), before);
    }

    #[test]
    fn attach_then_input_follows_protocol_state_machine() {
        let r = AppRouter::new();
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
    fn attach_then_focus_then_input_is_forwarded() {
        // 输入链路的前置保证：attach → focus(true) → app_input 必须产出
        // ForwardInput effect，bridge 才会真正调用 Win32 注入器。
        // 真机故障正是这里断的：只 attach 不 focus，input 会被 arbiter 用
        // input_not_forwardable 拒绝，用户"点了没反应"。
        let r = AppRouter::new();
        let a = r.route(&serde_json::json!({
            "type": "app_attach", "window_id": 42, "seq": 1
        }));
        assert!(a.effects.contains(&ProtocolEffect::Attach(WindowId(42))));
        let f = r.route(&serde_json::json!({
            "type": "app_focus", "window_id": 42, "focused": true, "seq": 2
        }));
        assert!(f
            .effects
            .contains(&ProtocolEffect::FocusEnter(WindowId(42))));
        let i = r.route(&serde_json::json!({
            "type": "app_input", "window_id": 42, "nx": 0.5, "ny": 0.5,
            "buttons": 1, "keys": [65], "seq": 3
        }));
        assert!(
            i.effects
                .contains(&ProtocolEffect::ForwardInput(WindowId(42))),
            "focus 后的输入必须被放行，实际 effects={:?}",
            i.effects
        );
        assert!(i.responses.iter().all(|v| v["type"] != "app_error"));
    }

    #[test]
    fn focus_loss_blocks_input_again() {
        let r = AppRouter::new();
        r.route(&serde_json::json!({"type":"app_attach","window_id":42,"seq":1}));
        r.route(&serde_json::json!({"type":"app_focus","window_id":42,"focused":true,"seq":2}));
        r.route(&serde_json::json!({"type":"app_focus","window_id":42,"focused":false,"seq":3}));
        let i = r.route(&serde_json::json!({
            "type":"app_input","window_id":42,"nx":0.5,"ny":0.5,"buttons":0,"keys":[],"seq":4
        }));
        assert!(i.effects.is_empty(), "焦点离开后输入必须被拒");
        assert!(i.responses.iter().any(|v| v["type"] == "app_error"));
    }

    #[test]
    fn duplicate_seq_is_rejected() {
        let r = AppRouter::new();
        r.route(&serde_json::json!({"type": "app_list", "seq": 5}));
        let out = r.route(&serde_json::json!({"type": "app_list", "seq": 5}));
        assert_eq!(out.responses[0]["type"], "app_error");
        assert_eq!(out.responses[0]["reason"], "duplicate_or_stale_seq");
    }

    #[test]
    fn rollback_attach_allows_retrying_same_window_after_host_failure() {
        // P2-18：宿主 attach 失败后调用 rollback_attach，重试必须重新产出 Attach effect。
        let r = AppRouter::new();
        let first = r.route(&serde_json::json!({"type":"app_attach","window_id":42,"seq":1}));
        assert_eq!(first.effects, vec![ProtocolEffect::Attach(WindowId(42))]);
        assert!(r.rollback_attach(WindowId(42)));
        let retry = r.route(&serde_json::json!({"type":"app_attach","window_id":42,"seq":2}));
        assert_eq!(retry.effects, vec![ProtocolEffect::Attach(WindowId(42))]);
        assert!(retry.responses.iter().all(|v| v["type"] != "app_error"));
        // 未挂载窗口的回滚是 no-op。
        assert!(!r.rollback_attach(WindowId(7)));
    }

    #[test]
    fn kvm_switch_uses_the_same_session_as_app_input_gating() {
        // P1-5：KVM 切整屏必须让同一会话拒绝 app 输入（返回 Reject，无 ForwardInput）。
        let r = AppRouter::new();
        assert_eq!(
            r.route(&serde_json::json!({"type":"app_attach","window_id":42,"seq":1}))
                .effects,
            vec![ProtocolEffect::Attach(WindowId(42))]
        );
        let focus =
            r.route(&serde_json::json!({"type":"app_focus","window_id":42,"focused":true,"seq":2}));
        assert_eq!(
            focus.effects,
            vec![ProtocolEffect::FocusEnter(WindowId(42))]
        );
        let input = |seq: u64| serde_json::json!({"type":"app_input","window_id":42,"nx":0.5,"ny":0.5,"buttons":0,"keys":[],"seq":seq});
        assert_eq!(
            r.route(&input(3)).effects,
            vec![ProtocolEffect::ForwardInput(WindowId(42))]
        );
        // KVM 热键切到整屏座位 1（seq 与 app 通道独立）。
        assert_eq!(r.handle_kvm_switch(100, 1), ProtocolEffect::SwitchFull(1));
        assert!(
            r.route(&input(4)).effects.is_empty(),
            "RemoteFull 下 app 输入必须被拒绝，不能产出 ForwardInput"
        );
        // 切回本机（座位 0）→ Local；app 输入仍不转发，直到重新获得焦点。
        assert_eq!(r.handle_kvm_switch(101, 0), ProtocolEffect::Accepted);
        assert!(r.route(&input(5)).effects.is_empty());
    }

    #[test]
    fn reset_kvm_seq_allows_new_controller_session() {
        let r = AppRouter::new();
        assert_eq!(r.handle_kvm_switch(100, 1), ProtocolEffect::SwitchFull(1));
        assert!(matches!(
            r.handle_kvm_switch(1, 0),
            ProtocolEffect::Reject(_)
        ));
        r.reset_kvm_seq();
        assert_eq!(r.handle_kvm_switch(1, 0), ProtocolEffect::Accepted);
    }

    #[test]
    fn error_response_has_no_seq_for_parse_failure() {
        let r = AppRouter::new();
        let out = r.route(&serde_json::json!({"type": "app_attach"}));
        assert_eq!(out.responses[0]["type"], "app_error");
        assert!(out.responses[0].get("seq").is_none());
    }
}
