//! F3 真窗口枚举（Win32）。仅在 `#[cfg(all(windows, feature="wgc-real"))]` 编译。
//!
//! API 路径按 windows 0.101.0 源码核实：EnumWindows / IsWindowVisible / IsIconic /
//! GetWindowTextLengthW / GetWindowTextW / GetWindowRect / GetWindowThreadProcessId /
//! GetWindowLongPtrW(GWL_STYLE/GW_OWNER) / DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS) /
//! GetDpiForWindow / OpenProcess + QueryFullProcessImageNameW。
//!
//! 纯逻辑转换/去重在 enum_windows.rs（可离线测），本模块只负责采集原始字段。

use std::ffi::c_void;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, GWL_STYLE, GW_OWNER,
    WINDOW_LONG_PTR_INDEX, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::PWSTR;

use kvm_mapping::Rect;

use crate::enum_windows::{dedupe_by_hwnd, drop_untitled, RawWindow};

/// 枚举所有顶层窗口的原始信息。保持 EnumWindows 的 z 序（返回值顺序即 z 序）。
/// 枚举回调失败时返回已收集的部分窗口（fail-safe：不因单个窗口异常丢整张清单）。
pub fn enumerate_top_level_windows() -> Vec<RawWindow> {
    let mut collected: Vec<RawWindow> = Vec::new();

    unsafe {
        let _ = EnumWindows(
            Some(enum_callback),
            LPARAM(&mut collected as *mut Vec<RawWindow> as isize),
        );
    }
    // 回调只收 LPARAM，z 序由枚举完成后的下标后处理赋值（保持 EnumWindows 顺序）。
    for (i, w) in collected.iter_mut().enumerate() {
        w.z = i as u32;
    }

    let windows = dedupe_by_hwnd(collected);
    drop_untitled(windows)
}

unsafe extern "system" fn enum_callback(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let out = &mut *(lparam.0 as *mut Vec<RawWindow>);
    if let Some(raw) = read_window(hwnd, out.len() as u32) {
        out.push(raw);
    }
    windows::Win32::Foundation::TRUE
}

/// 读取单个窗口的原始信息。任一字段读取失败即跳过该窗口（fail-safe）。
unsafe fn read_window(hwnd: HWND, z: u32) -> Option<RawWindow> {
    if !IsWindowVisible(hwnd).as_bool() {
        return None;
    }

    let title = read_title(hwnd)?;
    let rect = read_frame_bounds(hwnd);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return None;
    }
    let exe = process_exe_path(pid).unwrap_or_default();

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
    // 扩展样式决定“有没有任务栏按钮”：WS_EX_TOOLWINDOW 的窗口不进任务栏，
    // WS_EX_APPWINDOW 则强制进。托盘弹出窗、桌面挂件基本都是前者。
    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    // GW_OWNER 是 GET_WINDOW_CMD(4)，GetWindowLongPtrW 要 WINDOW_LONG_PTR_INDEX——值相同，显式转换。
    let owner = GetWindowLongPtrW(hwnd, WINDOW_LONG_PTR_INDEX(GW_OWNER.0 as i32)) as u64;
    let dpi = GetDpiForWindow(hwnd);
    // 安全桌面按进程名粗筛（真正的 IL/secure_desktop 判定在 permission.rs，F13）。
    let secure_desktop = is_secure_desktop_exe(&exe);

    Some(RawWindow {
        hwnd: hwnd.0 as u64,
        title,
        pid,
        exe,
        rect,
        dpi,
        visible: true,
        minimized: IsIconic(hwnd).as_bool(),
        secure_desktop,
        z,
        owner,
        popup: (style & WS_POPUP.0) != 0,
        tool_window: (ex_style & WS_EX_TOOLWINDOW.0) != 0,
        app_window: (ex_style & WS_EX_APPWINDOW.0) != 0,
        cloaked: read_cloaked(hwnd),
    })
}

/// DWM cloaked 状态。读取失败按“未 cloaked”处理——宁可多列一个，也不要因为
/// 一次 API 失败就把正常窗口藏起来（漏列比多列更难排障）。
unsafe fn read_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let ok = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut c_void,
        std::mem::size_of::<u32>() as u32,
    );
    ok.is_ok() && cloaked != 0
}

unsafe fn read_title(hwnd: HWND) -> Option<String> {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf);
    if n <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize]))
}

/// DWM extended frame bounds（视觉边界，排除不可见边框）；失败降级到 GetWindowRect。
unsafe fn read_frame_bounds(hwnd: HWND) -> Rect {
    let mut dwm_rect = RECT::default();
    let ok = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut dwm_rect as *mut RECT as *mut c_void,
        std::mem::size_of::<RECT>() as u32,
    );
    let r = if ok.is_ok() {
        dwm_rect
    } else {
        let mut fallback = RECT::default();
        let _ = GetWindowRect(hwnd, &mut fallback);
        fallback
    };
    Rect {
        x: r.left,
        y: r.top,
        w: (r.right - r.left).max(0) as u32,
        h: (r.bottom - r.top).max(0) as u32,
    }
}

/// 按 hwnd 读取采集所需的尺寸与 DPI（F5 帧池参数来源）。
///
/// 窗口已销毁 / 尺寸为 0 时返回 `None`——采集端据此 fail-closed，不建 0 尺寸帧池。
/// 用 DWM 视觉边界而非 `GetWindowRect`：帧里没有不可见阴影边框，宽高才与画面对应。
pub fn window_framing(hwnd: u64) -> Option<(Rect, u32)> {
    if hwnd == 0 {
        return None;
    }
    let h = HWND(hwnd as *mut c_void);
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return None;
        }
        let rect = read_frame_bounds(h);
        if rect.w == 0 || rect.h == 0 {
            return None;
        }
        Some((rect, GetDpiForWindow(h)))
    }
}

unsafe fn process_exe_path(pid: u32) -> Option<String> {
    let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 32768]; // Windows 路径上限 32767 字符
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(handle, windows::Win32::System::Threading::PROCESS_NAME_NATIVE, PWSTR(buf.as_mut_ptr()), &mut len);
    let _ = windows::Win32::Foundation::CloseHandle(handle);
    if ok.is_ok() && len > 0 {
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    } else {
        None
    }
}

fn is_secure_desktop_exe(exe: &str) -> bool {
    let name = crate::enum_windows::exe_basename(exe).to_ascii_lowercase();
    matches!(name.as_str(), "consent.exe" | "logonui.exe" | "winlogon.exe")
}
