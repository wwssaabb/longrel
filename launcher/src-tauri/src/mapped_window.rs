//! 独立应用窗口 + 输入回传命令（从 main.rs 拆出，P2-26，纯搬移）。

use crate::app_panel_commands::unmount_current;
use crate::*;

// ───────────────────────── 独立应用窗口 + 输入回传 ─────────────────────────

/// 独立应用窗口的 label。一个映射会话只有一个独立窗口，复用同一个 label。
pub(crate) const MAPPED_WINDOW_LABEL: &str = "app-mapped";

/// 打开（或聚焦）独立应用窗口。窗口加载 app-mapped.html，里面渲染挂载画面 +
/// 采集鼠标键盘输入。没有挂载窗口时拒绝——避免出现一个能看不能操作、还不
/// 知道在控制谁的空白窗口。
///
/// 必须 async：同步命令在 Tauri 主线程建窗会卡住 WebView 导航（app_panel_open
/// 踩过这个坑，见其注释）。
#[tauri::command]
pub(crate) async fn app_mapped_window_open(
    app: tauri::AppHandle,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

    // 必须有真实挂载，才允许弹独立窗口。
    {
        let config = config_snapshot(&state);
        let view = state.panel.lock().map_err(|e| e.to_string())?.view(&config);
        if view.mounted.is_none() {
            return Err("还没有挂载应用，先在应用映射面板里挂载一个窗口".to_string());
        }
    }
    if let Some(window) = app.get_webview_window(MAPPED_WINDOW_LABEL) {
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    // 无头窗口：去掉系统标题栏和边框，页面就是应用画面本身。
    // 窗口操作（置顶/透明度/最大最小化/关闭）都收进画面右键菜单。
    // transparent 让 WebView 背景透明，配合 Rust 侧补的 WS_EX_LAYERED 实现整体透明度。
    let window = WebviewWindowBuilder::new(
        &app,
        MAPPED_WINDOW_LABEL,
        WebviewUrl::App("app-mapped.html".into()),
    )
    .title("Longrel 应用映射")
    .inner_size(560.0, 960.0)
    .center()
    .resizable(true)
    .decorations(false)
    .transparent(true)
    .build()
    .map_err(|e| e.to_string())?;
    // 给窗口补 WS_EX_LAYERED：Tauri 的 transparent 在部分 Windows 版本上只设了
    // 背景透明，没有给顶层窗口加分层样式，导致后续 SetLayeredWindowAttributes 失败。
    enable_layered(&window);
    let _ = state.runtime.lock().map(|rt| {
        rt.logger
            .log(Level::Info, "app", "独立应用窗口已创建（无边框 + 分层）")
    });
    // 显式 show：透明窗口在某些平台 build 后默认隐藏。
    window.show().map_err(|e| e.to_string())?;
    Ok(())
}

/// 第一帧到达后按画面真实尺寸调整独立窗口，画面铺满、无黑边。
/// 前端传的是逻辑像素（已按 devicePixelRatio 换算），这里直接用。
#[tauri::command]
pub(crate) fn app_mapped_window_fit(
    width: f64,
    height: f64,
    state: tauri::State<'_, LauncherState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    use tauri::Manager;
    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err("画面尺寸非法".to_string());
    }
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    // 给 Windows 一点余量：无边框窗口 inner_size 就是内容尺寸，
    // 画面正好铺满，不留黑边。
    // 前端传逻辑像素；Tauri 的 set_size(Physical) 要物理像素，
    // 高分屏下必须乘 scale_factor，否则窗口偏小、画面被拉伸。
    let scale = window.scale_factor().unwrap_or(1.0);
    window
        .set_size(tauri::Size::Physical(tauri::PhysicalSize {
            width: (width * scale).round().max(1.0) as u32,
            height: (height * scale).round().max(1.0) as u32,
        }))
        .map_err(|e| e.to_string())?;
    window.center().map_err(|e| e.to_string())?;
    // N-12 接线：窗口尺寸变化后，在画质档位上限内按窗口物理宽度收紧渲染降采样宽度
    // （源更窄不放大，下限 960）。`FrameView` 收帧线程每轮重新取配置，下一帧生效。
    // 先取配置快照再锁 frame，避免嵌套锁顺序与其它命令不一致。
    let cfg = config_snapshot(&state);
    let tier = kvm_appstream::frame_view::render_config_for_image_quality(&cfg.image_quality)?;
    if let Ok(slot) = state.frame.lock() {
        if let Some(view) = slot.as_ref() {
            let phys_w = (width * scale).round().max(1.0) as u32;
            let next_w = phys_w.min(tier.max_width).max(960);
            let mut rc = view.config();
            if rc.max_width != next_w {
                rc.max_width = next_w;
                rc.jpeg_quality = tier.jpeg_quality;
                let _ = view.set_config(rc);
            }
        }
    }
    Ok(())
}

/// 「还原窗口」：回到映射时记录的原窗口分辨率。
/// 先解除最大化，再按首帧尺寸设置——只 unmaximize 会停在用户拉伸后的大小。
#[tauri::command]
pub(crate) fn app_mapped_window_restore(
    width: f64,
    height: f64,
    app: tauri::AppHandle,
) -> Result<(), String> {
    use tauri::Manager;
    if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
        return Err("原始画面尺寸非法".to_string());
    }
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    if window.is_maximized().map_err(|e| e.to_string())? {
        window.unmaximize().map_err(|e| e.to_string())?;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    window
        .set_size(tauri::Size::Physical(tauri::PhysicalSize {
            width: (width * scale).round().max(1.0) as u32,
            height: (height * scale).round().max(1.0) as u32,
        }))
        .map_err(|e| e.to_string())?;
    window.center().map_err(|e| e.to_string())?;
    let _ = window.set_focus();
    Ok(())
}

/// 右键菜单的真实窗口状态。前端据 always_on_top 决定勾选，
/// 不再靠本地变量猜——之前写死的 ✓ 就是这么来的。
#[derive(Serialize)]
pub(crate) struct MappedWindowState {
    always_on_top: bool,
    maximized: bool,
    minimized: bool,
}

#[tauri::command]
pub(crate) fn app_mapped_window_state(app: tauri::AppHandle) -> Result<MappedWindowState, String> {
    use tauri::Manager;
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    Ok(MappedWindowState {
        always_on_top: window.is_always_on_top().map_err(|e| e.to_string())?,
        maximized: window.is_maximized().map_err(|e| e.to_string())?,
        minimized: window.is_minimized().map_err(|e| e.to_string())?,
    })
}

/// 关闭独立应用窗口，并把焦点交回面板。只关窗口，不改挂载状态。
#[tauri::command]
pub(crate) fn app_mapped_window_close(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if let Some(window) = app.get_webview_window(MAPPED_WINDOW_LABEL) {
        window.close().map_err(|e| e.to_string())?;
    }
    if let Some(panel) = app.get_webview_window(PANEL_WINDOW_LABEL) {
        let _ = panel.set_focus();
    }
    Ok(())
}

/// 映射窗口右键「关闭映射」：关窗口 + 取消挂载 + 停帧一次完成。
/// 用户看到的是“关闭了这个映射”，不是“只把窗口藏起来”，
/// 主控台列表必须同步回到未挂载；对端离线时也要清本地状态，不能卡在「已挂载」。
#[tauri::command]
pub(crate) fn app_mapped_window_close_mapping(
    app: tauri::AppHandle,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    use tauri::Manager;
    if let Err(e) = unmount_current(&state) {
        eprintln!("关闭映射：detach 失败（{}），仍清理本地状态", e);
        if let Ok(mut panel) = state.panel.lock() {
            panel.unmount();
        }
    }
    if let Ok(mut slot) = state.frame.lock() {
        if let Some(view) = slot.take() {
            view.request_stop();
        }
    }
    if let Some(window) = app.get_webview_window(MAPPED_WINDOW_LABEL) {
        let _ = window.close();
    }
    if let Some(panel) = app.get_webview_window(PANEL_WINDOW_LABEL) {
        let _ = panel.set_focus();
    }
    Ok(())
}

/// 独立窗口获得/失去焦点：通知被控端 arbiter 进/出 RemoteApp 态。
/// 只有 focused=true 后，app_input 才会被 arbiter 放行——这是输入能生效的前置条件。
/// async：同步 TCP 往返不能阻塞 UI 主线程。
#[tauri::command(async)]
pub(crate) fn app_input_focus(
    focused: bool,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    let config = config_snapshot(&state);
    let addr = bridge_addr(&config.peer_address)?;
    let (window_id, seq) = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        let view = panel.view(&config);
        let id = view.mounted.ok_or_else(|| "还没有挂载应用".to_string())?;
        (WindowId(id), panel.next_seq())
    };
    send_and_confirm_with_token(
        &addr,
        focus_message(window_id, focused, seq),
        &config.auth_token,
    )
}

/// 给窗口加 WS_EX_LAYERED 样式。Tauri 的 `transparent(true)` 在部分 Windows
/// 版本上只让 WebView 背景透明，却没给顶层窗口加分层样式，导致随后调用
/// SetLayeredWindowAttributes 返回 0（就是用户看到的"设置透明度失败"）。
/// 这里在建窗后显式补上，幂等。
#[cfg(windows)]
pub(crate) fn enable_layered(window: &tauri::WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_LAYERED,
    };
    if let Ok(hwnd) = window.hwnd() {
        let raw = hwnd.0 as isize;
        unsafe {
            let style = GetWindowLongPtrW(raw as _, GWL_EXSTYLE);
            if style & (WS_EX_LAYERED as i32) as isize == 0 {
                SetWindowLongPtrW(raw as _, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
            }
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn enable_layered(_window: &tauri::WebviewWindow) {}

/// 设置窗口整体透明度（0.2..=1.0）。
/// 先确保分层样式在，再设 alpha；非 Windows 平台如实返回不支持。
#[cfg(windows)]
pub(crate) fn set_window_opacity(window: &tauri::WebviewWindow, value: f64) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetLayeredWindowAttributes, LWA_ALPHA};
    let v = value.clamp(0.2, 1.0);
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    let raw = hwnd.0 as isize;
    enable_layered(window);
    let ok =
        unsafe { SetLayeredWindowAttributes(raw as _, 0, (v * 255.0).round() as u8, LWA_ALPHA) };
    if ok == 0 {
        Err("系统拒绝了透明度设置".to_string())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub(crate) fn set_window_opacity(
    _window: &tauri::WebviewWindow,
    _value: f64,
) -> Result<(), String> {
    Err("当前平台不支持窗口透明度调节".to_string())
}

/// 独立窗口工具条动作：置顶/透明度/最大化/最小化/还原/关闭。
/// 参数 action 取值见前端：always_on_top / opacity / maximize / minimize / restore / close。
/// value 仅 opacity 用（0.1..=1.0）。
#[tauri::command]
pub(crate) fn app_mapped_window_action(
    app: tauri::AppHandle,
    action: String,
    value: Option<f64>,
) -> Result<(), String> {
    use tauri::Manager;
    let window = app
        .get_webview_window(MAPPED_WINDOW_LABEL)
        .ok_or_else(|| "独立应用窗口还没打开".to_string())?;
    match action.as_str() {
        "always_on_top" => {
            let on = window.is_always_on_top().map_err(|e| e.to_string())?;
            window.set_always_on_top(!on).map_err(|e| e.to_string())?;
        }
        "opacity" => {
            let raw = value.ok_or_else(|| "透明度需要一个数值".to_string())?;
            set_window_opacity(&window, raw)?;
        }
        "maximize" => {
            window.maximize().map_err(|e| e.to_string())?;
        }
        "minimize" => {
            window.minimize().map_err(|e| e.to_string())?;
        }
        "restore" => {
            window.unmaximize().map_err(|e| e.to_string())?;
            let _ = window.show();
            let _ = window.set_focus();
        }
        "close" => {
            window.close().map_err(|e| e.to_string())?;
        }
        other => return Err(format!("未知的窗口动作：{}", other)),
    }
    Ok(())
}

/// 发送输入事件（高频）。nx/ny 为窗口客户区归一化坐标，keys 可含滚轮保留码。
///
/// 不等 ack、失败只记日志：输入是最态覆盖语义，偶发丢包由下一帧完整状态兜底，
/// 绝不能因为一次 ack 超时就弹窗打断用户操作。
/// 本命令只做校验 + 入队（非阻塞）；真正的 TCP 发送由单线程 FIFO 工作线程完成：
/// 既不阻塞 Tauri 主线程（connect 2s / write 3s），又保证事件顺序不乱。
/// 配置走内存快照，不再每个鼠标事件读一次磁盘。
#[tauri::command]
pub(crate) fn app_input_send(
    nx: f64,
    ny: f64,
    buttons: u32,
    keys: Vec<u32>,
    state: tauri::State<'_, LauncherState>,
) -> Result<(), String> {
    // 坐标钳制：NaN/越界由 bridge 侧 window_to_host 再兜一次，这里先挡一层，
    // 避免非法值占着 seq 水位发过去被拒、白白消耗一次序号。
    if !nx.is_finite() || !ny.is_finite() {
        return Err("输入坐标非法".to_string());
    }
    let config = config_snapshot(&state);
    let addr = bridge_addr(&config.peer_address)?;
    let (window_id, seq) = {
        let mut panel = state.panel.lock().map_err(|e| e.to_string())?;
        let view = panel.view(&config);
        let id = view.mounted.ok_or_else(|| "还没有挂载应用".to_string())?;
        (WindowId(id), panel.next_seq())
    };
    let msg = input_message(window_id, nx, ny, buttons, keys, seq);
    let slot = input_mailbox();
    {
        let mut guard = slot.0.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(InputJob {
            addr,
            msg,
            state: state.inner().clone(),
            token: config.auth_token.clone(),
        });
    }
    slot.1.notify_one();
    Ok(())
}
