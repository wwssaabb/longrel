//! 阶段 F：应用映射面板 + 画面显示命令（从 main.rs 拆出，P2-26，纯搬移）。

use crate::*;

// ───────────────────────────── 阶段 F：应用映射面板 ─────────────────────────────

/// F16：打开（或聚焦）独立的应用映射面板窗口。
/// 面板入口只在主窗口点「应用映射」时调用，不主动弹出。
///
/// **必须 async**：同步命令跑在主线程上，在里面 `build()` 会阻塞事件循环，
/// 窗框和标题能出来，但 WebView2 永远不导航 —— 表现为一个纯白的空窗口。
#[tauri::command]
pub(crate) async fn app_panel_open(
    app: tauri::AppHandle,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    if let Some(window) = app.get_webview_window(PANEL_WINDOW_LABEL) {
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    let window = WebviewWindowBuilder::new(
        &app,
        PANEL_WINDOW_LABEL,
        WebviewUrl::App("app-panel.html".into()),
    )
    .title("应用映射")
    .inner_size(900.0, 760.0)
    .center()
    .resizable(true)
    .build()
    .map_err(|e| e.to_string())?;
    // 留一条可核对的足迹：建窗成功但页面仍白，就说明问题在资源/导航而非建窗。
    let url = window
        .url()
        .map(|u| u.to_string())
        .unwrap_or_else(|_| "url 不可读".to_string());
    let size = window
        .inner_size()
        .map(|s| format!("{}×{}", s.width, s.height))
        .unwrap_or_else(|_| "尺寸不可读".to_string());
    let _ = state.runtime.lock().map(|rt| {
        rt.logger.log(
            Level::Info,
            "app",
            &format!("面板窗口已创建 url={} {}", url, size),
        )
    });
    Ok(())
}

/// F16：当前面板视图（对端 / 窗口 / 挂载 / 文案 key）。纯读状态，不发网络请求。
#[tauri::command]
pub(crate) fn app_panel_view(state: tauri::State<'_, LauncherState>) -> Result<PanelView, String> {
    let config = config_snapshot(&state);
    let panel = state.panel.lock().map_err(|e| e.to_string())?;
    Ok(panel.view(&config))
}

/// F16：切换对端。先清除上一台清单，防止窗口串台；不自动切 KVM 控制权。
#[tauri::command]
pub(crate) fn app_panel_select_peer(
    seat: u8,
    state: tauri::State<'_, LauncherState>,
) -> Result<PanelView, String> {
    let config = config_snapshot(&state);
    let known = seat == 0 || config.seats.iter().any(|s| s.seat == seat);
    if !known {
        return Err(format!("座位 {} 不在当前座位表中", seat));
    }
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    panel.select_peer(seat);
    Ok(panel.view(&config))
}

/// F3：刷新窗口清单。真实 TCP 请求对端 bridge；采集端未接入/网络不可达时
/// 返回 Err，不返回空清单冒充"没有窗口"。
/// async：内部同步 TCP 最长阻塞 2s+3s，不能卡住 UI 主线程。
#[tauri::command(async)]
pub(crate) fn app_panel_refresh(
    state: tauri::State<'_, LauncherState>,
) -> Result<PanelView, String> {
    let config = config_snapshot(&state);
    let addr = bridge_addr(&config.peer_address)?;
    let (seq, seat) = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        (panel.next_seq(), panel.selected_seat())
    };
    let windows = request_windows_with_token(&addr, seq, &config.auth_token)?;
    let device_id = config
        .seats
        .iter()
        .find(|s| s.seat == seat)
        .map(|s| s.device_id.clone())
        .unwrap_or_else(|| local_device_id(&config));
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    panel.apply_windows(device_id, windows);
    Ok(panel.view(&config))
}

/// F16 + 协议 `app_attach`：只有拿到真实清单才允许挂载；协议失败如实报错。
/// async：同步 TCP 请求不能阻塞 UI 主线程。
#[tauri::command(async)]
pub(crate) fn app_panel_mount(
    window_id: u64,
    state: tauri::State<'_, LauncherState>,
) -> Result<PanelView, String> {
    let config = config_snapshot(&state);
    let addr = bridge_addr(&config.peer_address)?;
    {
        let panel = state.panel.lock().map_err(|e| e.to_string())?;
        if !panel.has_real_list() {
            return Err("还没有读到对端的窗口清单，先点「刷新」".to_string());
        }
    }
    let seq = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        panel.next_seq()
    };
    let id = WindowId(window_id);
    send_and_confirm_with_token(&addr, attach_message(id, seq), &config.auth_token)?;
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    if !panel.mount(id) {
        return Err("窗口不在当前清单里，挂载被拒绝".to_string());
    }
    Ok(panel.view(&config))
}

/// F16 + 协议 `app_detach`：取消当前唯一挂载。没有挂载时不发协议消息。
/// 取消挂载的共用实现：映射窗口右键关闭与面板「关闭映射」都走这里，
/// 避免两处各写一遍 detach + 状态清理，导致其中一处漏改主控台状态。
pub(crate) fn unmount_current(state: &LauncherState) -> Result<PanelView, String> {
    let config = config_snapshot(state);
    let panel = state.panel.lock().map_err(|e| e.to_string())?;
    let mounted = match panel.view(&config).mounted {
        Some(id) => id,
        None => return Ok(panel.view(&config)),
    };
    drop(panel);
    let addr = bridge_addr(&config.peer_address)?;
    let seq = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        panel.next_seq()
    };
    send_and_confirm_with_token(
        &addr,
        detach_message(WindowId(mounted), seq),
        &config.auth_token,
    )?;
    let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
    panel.unmount();
    Ok(panel.view(&config))
}

#[tauri::command(async)]
pub(crate) fn app_panel_unmount(
    state: tauri::State<'_, LauncherState>,
) -> Result<PanelView, String> {
    unmount_current(&state)
}

// ───────────────────────────── F7：B 端画面显示 ─────────────────────────────

/// 渲染端状态视图（前端只读，不参与判定）。
#[derive(Serialize)]
pub(crate) struct FrameStatusView {
    ready: bool,
    host: String,
    port: u16,
    max_width: u32,
    connected: bool,
    received: u64,
    encoded: u64,
    rejected: u64,
    dropped_stale: u64,
    connect_failures: u64,
    /// 最近一帧入槽至今的毫秒数（本机单调时钟）；还没收到帧时为 null。
    frame_age_ms: Option<u64>,
}

pub(crate) fn frame_status_of(view: &Arc<FrameView>) -> FrameStatusView {
    let cfg = view.config();
    let stats = view.stats();
    FrameStatusView {
        ready: true,
        host: cfg.host,
        port: cfg.port,
        max_width: cfg.max_width,
        connected: stats.connected,
        received: stats.received,
        encoded: stats.encoded,
        rejected: stats.rejected,
        dropped_stale: stats.dropped_stale,
        connect_failures: stats.connect_failures,
        frame_age_ms: view.latest_age_ms(),
    }
}

/// F7：开始接收对端画面。连的是下行口 38119（不是采集口 38118）。
/// 配置非法 / 对端地址未填时直接报错，不启动一个注定失败的连接。
#[tauri::command]
pub(crate) fn app_frame_open(
    state: tauri::State<'_, LauncherState>,
) -> Result<FrameStatusView, String> {
    let config = config_snapshot(&state);
    let (host, port) = render_addr(&config.peer_address)?;
    // 幂等：面板挂载时开一次、映射窗口 boot 又开一次，曾是两次建 FrameView。
    // 第二次会 request_stop 掉第一路连接，收帧线程重建期间画面全黑。
    // 同一个对端已经有活着的接收端就直接复用，不重建连接。
    {
        let slot = state.frame.lock().map_err(|e| e.to_string())?;
        if let Some(existing) = slot.as_ref() {
            if !existing.stop_requested() {
                let cfg = existing.config();
                if cfg.host == host && cfg.port == port {
                    return Ok(frame_status_of(existing));
                }
            }
        }
    }
    // 非法画质档位必须显式报错（fail-closed），不能静默回退默认值。
    let rc = kvm_appstream::frame_view::render_config_for_image_quality(&config.image_quality)?;
    let view = Arc::new(FrameView::new(RenderConfig {
        host,
        port,
        max_width: rc.max_width,
        jpeg_quality: rc.jpeg_quality,
        auth_token: config.auth_token.clone(),
    }));
    view.connect()?;
    let mut slot = state.frame.lock().map_err(|e| e.to_string())?;
    if let Some(prev) = slot.take() {
        prev.request_stop();
    }
    *slot = Some(Arc::clone(&view));
    Ok(frame_status_of(&view))
}

/// F7：停止接收（幂等）。已挂载的窗口不受影响，只是 B 端不再显示。
#[tauri::command]
pub(crate) fn app_frame_close(state: tauri::State<'_, LauncherState>) -> Result<(), String> {
    let mut slot = state.frame.lock().map_err(|e| e.to_string())?;
    if let Some(view) = slot.take() {
        view.request_stop();
    }
    Ok(())
}

/// F7：当前状态。未开始时 `ready=false`，计数全 0（不伪造"正在显示"）。
#[tauri::command]
pub(crate) fn app_frame_status(
    state: tauri::State<'_, LauncherState>,
) -> Result<FrameStatusView, String> {
    let slot = state.frame.lock().map_err(|e| e.to_string())?;
    match slot.as_ref() {
        Some(view) => Ok(frame_status_of(view)),
        None => Ok(FrameStatusView {
            ready: false,
            host: String::new(),
            port: 0,
            max_width: 0,
            connected: false,
            received: 0,
            encoded: 0,
            rejected: 0,
            dropped_stale: 0,
            connect_failures: 0,
            frame_age_ms: None,
        }),
    }
}

/// F7：取一帧画面（JPEG 二进制）。二进制布局：seq(8) + 宽(4) + 高(4) + JPEG。
///
/// 返回空字节数组表示"这段时间没有新帧"——不是错误，前端继续等即可。
/// 必须 `async`：等帧会阻塞到 timeout，放在主线程会卡住窗口。
#[tauri::command(async)]
pub(crate) fn app_frame_next(
    after_seq: u64,
    timeout_ms: u64,
    state: tauri::State<'_, LauncherState>,
) -> Result<tauri::ipc::Response, String> {
    let view = {
        let slot = state.frame.lock().map_err(|e| e.to_string())?;
        slot.as_ref()
            .cloned()
            .ok_or_else(|| "还没有开始接收画面，先点「开始显示」".to_string())?
    };
    let wait = Duration::from_millis(timeout_ms.clamp(50, 5_000));
    let Some(frame) = view.next(after_seq, wait) else {
        return Ok(tauri::ipc::Response::new(Vec::new()));
    };
    let mut buf = Vec::with_capacity(16 + frame.jpeg.len());
    buf.extend_from_slice(&frame.seq.to_be_bytes());
    buf.extend_from_slice(&frame.width.to_be_bytes());
    buf.extend_from_slice(&frame.height.to_be_bytes());
    buf.extend_from_slice(&frame.jpeg);
    Ok(tauri::ipc::Response::new(buf))
}

/// 面板顶栏用的轻量帧信息：最新帧尺寸 + 累计帧序号。
/// 面板不再渲染画面，但仍要显示分辨率/帧率；这里只读槽位、不拉帧、不阻塞。
#[derive(Serialize)]
pub(crate) struct FrameBrief {
    width: u32,
    height: u32,
    received: u64,
}

#[tauri::command]
pub(crate) fn app_frame_brief(
    state: tauri::State<'_, LauncherState>,
) -> Result<FrameBrief, String> {
    let view = {
        let slot = state.frame.lock().map_err(|e| e.to_string())?;
        slot.as_ref().cloned()
    };
    let Some(view) = view else {
        return Ok(FrameBrief {
            width: 0,
            height: 0,
            received: 0,
        });
    };
    let (width, height) = view.latest_size().unwrap_or((0, 0));
    Ok(FrameBrief {
        width,
        height,
        received: view.stats().received,
    })
}
