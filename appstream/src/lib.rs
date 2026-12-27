//! 应用映射（RemoteApp 模式）独立模块。
//!
//! 设计原则（见 docs/APP-MAPPING-DESIGN.md）：只新增，不修改 RustDesk 采集/视频通道，
//! 仅复用 `handoff`/`bridge` 做仲裁，因此现有 KVM 整屏链路零回归。
//!
//! 公共类型定义在 `kvm-mapping`（纯逻辑 crate，无 Win32 依赖），本 crate 重导出，
//! 避免 `mapping` 反向依赖 `appstream` 造成循环依赖。

pub mod arbiter;
pub mod auth;
pub mod boundary;
pub mod capture;
pub mod capture_policy;
pub mod enum_windows;
#[cfg(all(windows, feature = "wgc-real"))]
pub mod enum_windows_win;
pub mod filter;
pub mod frame;
pub mod frame_channel;
pub mod frame_endpoint;
pub mod frame_hub;
pub mod frame_publisher;
pub mod frame_view;
pub mod input_inject;
pub mod launcher;
pub mod panel;
pub mod permission;
pub mod protocol;
pub mod publish;
pub mod session;
pub mod transport;
#[cfg(all(windows, feature = "wgc-real"))]
pub mod wgc_native;
#[cfg(all(windows, feature = "wgc-real"))]
pub mod wgc_publisher;
pub mod window_tree;

pub use arbiter::{input_to_sendinput, SessionArbiter, SessionSnapshot};
pub use boundary::{BoundaryEffect, BoundaryEvent, BoundaryMachine, BoundaryState};
pub use capture::{CaptureConfig, CaptureError, CaptureSession, CaptureState};
pub use capture_policy::{
    appstream_dpi_awareness, frame_pool_capacity, frame_rate_cap, fullscreen_decision,
    minimize_action, DpiAwareness, FullscreenDecision,
};
pub use enum_windows::{
    build_window_list, dedupe_by_hwnd, drop_untitled, exe_basename, to_candidate,
    window_id_from_hwnd, RawWindow,
};
pub use filter::{display_label, filter_windows, CandidateWindow, PublishedWhitelist};
pub use frame::{extract_bgra_rows, FrameDropPolicy, FramePixels, FrameQueue, FrameReadError};
pub use frame_channel::{
    send_frame, serve_connection, serve_frames, serve_frames_gated, serve_frames_gated_with_auth,
    serve_render_channel, serve_render_channel_with_auth, FrameRead, FrameReader,
};
pub use frame_endpoint::{FrameBindMode, FrameEndpoint, FRAME_PORT, RENDER_PORT};
pub use frame_hub::{
    Frame, FrameHub, FrameSubscriber, HubStats, PublishReport, SubscriberPoll, SubscriberStats,
    MAX_SUBSCRIBERS,
};
pub use frame_view::{
    downscale_bgra, encode_jpeg, to_render_frame, FrameView, RenderConfig, RenderFrame,
    RenderStats, ScaledRgb,
};
pub use input_inject::{plan_input, InjectAction, InputDelta, WHEEL_DELTA, WHEEL_DOWN, WHEEL_UP};
pub use kvm_mapping::{window_to_host, AppInput, FrameMeta, Rect, WindowId, WindowInfo};
pub use launcher::{
    classify_create_error, parse_kvmapp, pick_main_window, KvmApp, LaunchFailure, LaunchOutcome,
    LaunchTracker, ManifestError,
};
pub use panel::{sort_peers, MountBinding, PanelState, PeerSummary};
pub use permission::{
    evaluate_attach, is_blocked, IntegrityLevel, PermissionDecision, UiHint, WindowPermission,
};
pub use protocol::AppMessage;
pub use publish::{publish, replace, to_json, unpublish};
pub use session::{ProtocolEffect, ProtocolSession};
pub use transport::{decode_header, encode_header, FrameHeader, FrameStream, PayloadCodec};
pub use window_tree::{
    canvas_to_client, compose_tree, diff_tree, hit_test, owner_reaches_root, union_bounds,
    ComposedTree, LogicalCanvas, TreeDiff, TreeError, TreePolicy, TreeWindow,
};

/// 会话三态：Local（本机）/ RemoteFull（整屏 KVM）/ RemoteApp（单窗口映射）。
/// RemoteApp 是 Local 的子态——B 桌面始终可见，只有一个窗口"通往 A"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMode {
    Local,
    RemoteFull,
    RemoteApp,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reexports_mapping_types() {
        let info = WindowInfo {
            id: WindowId(1),
            title: "t".into(),
            pid: 1,
            rect: kvm_mapping::Rect {
                x: 0,
                y: 0,
                w: 100,
                h: 100,
            },
            dpi: 96,
        };
        assert_eq!(window_to_host(&info, 0.5, 0.5), (50, 50));
    }

    #[test]
    fn remote_app_is_distinct_from_full_and_local() {
        // 三态必须可区分：RemoteApp 语义 ≠ RemoteFull（设计 §1.1）
        assert_ne!(SessionMode::RemoteApp, SessionMode::RemoteFull);
        assert_ne!(SessionMode::RemoteApp, SessionMode::Local);
        assert_eq!(SessionMode::Local, SessionMode::Local);
    }
}
