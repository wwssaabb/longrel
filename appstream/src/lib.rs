//! 应用映射（RemoteApp 模式）独立模块。
//!
//! 设计原则（见 docs/APP-MAPPING-DESIGN.md）：只新增，不修改 RustDesk 采集/视频通道，
//! 仅复用 `handoff`/`bridge` 做仲裁，因此现有 KVM 整屏链路零回归。
//!
//! 公共类型定义在 `kvm-mapping`（纯逻辑 crate，无 Win32 依赖），本 crate 重导出，
//! 避免 `mapping` 反向依赖 `appstream` 造成循环依赖。

pub mod arbiter;
pub mod boundary;
pub mod capture;
pub mod capture_policy;
pub mod enum_windows;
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
pub mod window_tree;
#[cfg(all(windows, feature = "wgc-real"))]
pub mod enum_windows_win;
#[cfg(all(windows, feature = "wgc-real"))]
pub mod wgc_native;
#[cfg(all(windows, feature = "wgc-real"))]
pub mod wgc_publisher;

pub use arbiter::{SessionArbiter, SessionSnapshot, input_to_sendinput};
pub use boundary::{BoundaryEffect, BoundaryEvent, BoundaryMachine, BoundaryState};
pub use permission::{
    IntegrityLevel, PermissionDecision, UiHint, WindowPermission, evaluate_attach, is_blocked,
};
pub use capture::{
    CaptureConfig, CaptureError, CaptureSession, CaptureState,
};
pub use capture_policy::{
    DpiAwareness, FullscreenDecision, appstream_dpi_awareness, frame_pool_capacity, frame_rate_cap,
    fullscreen_decision, minimize_action,
};
pub use enum_windows::{
    RawWindow, build_window_list, dedupe_by_hwnd, drop_untitled, exe_basename, to_candidate,
    window_id_from_hwnd,
};
pub use filter::{CandidateWindow, PublishedWhitelist, display_label, filter_windows};
pub use frame::{
    FrameDropPolicy, FramePixels, FrameQueue, FrameReadError, extract_bgra_rows,
};
pub use frame_channel::{
    FrameRead, FrameReader, send_frame, serve_connection, serve_frames, serve_frames_gated,
    serve_render_channel,
};
pub use frame_endpoint::{FRAME_PORT, RENDER_PORT, FrameBindMode, FrameEndpoint};
pub use frame_hub::{
    Frame, FrameHub, FrameSubscriber, HubStats, MAX_SUBSCRIBERS, PublishReport, SubscriberPoll,
    SubscriberStats,
};
pub use frame_view::{
    FrameView, RenderConfig, RenderFrame, RenderStats, ScaledRgb, downscale_bgra, encode_jpeg,
    to_render_frame,
};
pub use launcher::{
    KvmApp, LaunchFailure, LaunchOutcome, LaunchTracker, ManifestError, classify_create_error,
    parse_kvmapp, pick_main_window,
};
pub use panel::{MountBinding, PanelState, PeerSummary, sort_peers};
pub use protocol::AppMessage;
pub use session::{ProtocolEffect, ProtocolSession};
pub use publish::{publish, replace, to_json, unpublish};
pub use transport::{decode_header, encode_header, FrameHeader, FrameStream, PayloadCodec};
pub use window_tree::{
    ComposedTree, LogicalCanvas, TreeDiff, TreeError, TreePolicy, TreeWindow,
    canvas_to_client, compose_tree, diff_tree, hit_test, owner_reaches_root, union_bounds,
};
pub use input_inject::{
    InjectAction, InputDelta, WHEEL_DELTA, WHEEL_DOWN, WHEEL_UP, plan_input,
};
pub use kvm_mapping::{AppInput, FrameMeta, Rect, WindowId, WindowInfo, window_to_host};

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
            id: WindowId(1), title: "t".into(), pid: 1,
            rect: kvm_mapping::Rect { x: 0, y: 0, w: 100, h: 100 }, dpi: 96,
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
