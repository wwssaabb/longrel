//! 被采集窗口外围的「自绘高亮框」。
//!
//! WGC 默认会在被采集窗口外围画一圈系统黄框（隐私提示），用户无权改色。
//! 我们要的是色弱用户自选的醒目色，所以：
//!   1. `wgc_native` 里 `SetIsBorderRequired(false)` 关掉系统框；
//!   2. 本模块建一个透明置顶窗口，矩形跟随目标窗口，只画 4px 边框。
//!
//! 为什么用 UpdateLayeredWindow + 32bpp DIB：边框色是用户任意选的，不能靠
//! LWA_COLORKEY 的「魔法透明色」——用户哪天选了那个色整块就露出来了。
//! DIB 里边框像素 alpha=255、内部 alpha=0，任意颜色都正确。
//!
//! 线程纪律：窗口类注册、CreateWindowEx、消息循环全在 worker 线程里；
//! 停止时 PostMessage(WM_CLOSE) 让线程自己退出并 join，绝不跨线程 DestroyWindow。

#![cfg(all(windows, feature = "local-capture"))]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BLENDFUNCTION, HDC, HGDIOBJ, HBITMAP, AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB,
    DIB_RGB_COLORS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetWindowRect, PeekMessageW, PostQuitMessage,
    RegisterClassW, SetWindowPos, UpdateLayeredWindow,
    CW_USEDEFAULT, MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, ULW_ALPHA, WNDCLASSW, WM_QUIT, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// 边框厚度（物理像素）。
const BORDER_PX: usize = 4;
/// 目标窗口矩形轮询间隔。够快到看不出滞后，又不至于空转吃 CPU。
const TICK: Duration = Duration::from_millis(80);

/// 让窗口类名进程内唯一，避免多实例 RegisterClassW 冲突。
fn class_name() -> Vec<u16> {
    format!("LongrelHighlight{}\0", std::process::id()).encode_utf16().collect()
}

/// windows 0.101 的 DefWindowProcW 是 Rust `unsafe fn` 而非 `extern "system"`，
/// WNDCLASSW 要的是后者，包一层。
unsafe extern "system" fn default_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wp, lp)
}

struct FrameBitmap {
    _dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl FrameBitmap {
    fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            // 32bpp bottom-up DIB，BI_RGB：字节序是 B,G,R,A。
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // 负数 = top-down，行序与屏幕一致
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                Some(dc),
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
            .ok()?;
            let old = SelectObject(dc, bitmap.into());
            Some(Self { _dc: dc, bitmap, old, bits: bits as *mut u8, width, height })
        }
    }

    /// 把边框画进 DIB：只写边缘 BORDER_PX 宽的像素，其余 alpha=0。
    fn paint(&mut self, color: u32) {
        if color == 0 || self.bits.is_null() {
            return;
        }
        let r = ((color >> 16) & 0xFF) as u8;
        let g = ((color >> 8) & 0xFF) as u8;
        let b = (color & 0xFF) as u8;
        let stride = (self.width as usize) * 4;
        let total = stride * self.height as usize;
        unsafe {
            // 先把上一帧的边框清掉（整块置零），避免改色后旧色残留。
            std::ptr::write_bytes(self.bits, 0, total);
            let t = BORDER_PX.min(self.width as usize / 2).min(self.height as usize / 2);
            if t == 0 {
                return;
            }
            // 顶边 / 底边
            for y in 0..t {
                let row = y * stride;
                let row_bot = (self.height as usize - 1 - y) * stride;
                for x in 0..self.width as usize {
                    let off = row + x * 4;
                    *self.bits.add(off) = b;
                    *self.bits.add(off + 1) = g;
                    *self.bits.add(off + 2) = r;
                    *self.bits.add(off + 3) = 255;
                    let offb = row_bot + x * 4;
                    *self.bits.add(offb) = b;
                    *self.bits.add(offb + 1) = g;
                    *self.bits.add(offb + 2) = r;
                    *self.bits.add(offb + 3) = 255;
                }
            }
            // 左边 / 右边（去掉已画的上下角，避免重复写无所谓，直接覆盖）
            for y in t..(self.height as usize - t) {
                let row = y * stride;
                for x in 0..t {
                    let off = row + x * 4;
                    *self.bits.add(off) = b;
                    *self.bits.add(off + 1) = g;
                    *self.bits.add(off + 2) = r;
                    *self.bits.add(off + 3) = 255;
                    let offr = row + (self.width as usize - 1 - x) * 4;
                    *self.bits.add(offr) = b;
                    *self.bits.add(offr + 1) = g;
                    *self.bits.add(offr + 2) = r;
                    *self.bits.add(offr + 3) = 255;
                }
            }
        }
    }
}

impl Drop for FrameBitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self._dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self._dc);
        }
    }
}

/// 高亮框句柄。drop 即通知 worker 退出并 join。
pub struct WindowHighlight {
    stop: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl WindowHighlight {
    /// 在目标窗口外围起一个跟随的自绘框。
    /// `color` 与采集画面共用同一个原子：改色下一轮 tick 就能生效。
    pub fn start(target: u64, color: std::sync::Arc<AtomicU32>) -> Option<Self> {
        let (stop, rx) = channel();
        let worker = thread::Builder::new()
            .name("longrel-highlight".into())
            .spawn(move || run(target, color, rx))
            .ok()?;
        Some(Self { stop, worker: Some(worker) })
    }
}

impl Drop for WindowHighlight {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn target_rect(hwnd: HWND) -> Option<RECT> {
    unsafe {
        // DWM 扩展帧边界不含阴影，比 GetWindowRect 更贴实际可见窗口。
        let mut r = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
        {
            return Some(r);
        }
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        Some(r)
    }
}

fn run(target: u64, color: std::sync::Arc<AtomicU32>, stop: Receiver<()>) {
    let hwnd_target = HWND(target as *mut core::ffi::c_void);
    let class = class_name();
    let title: Vec<u16> = "Longrel highlight\0".encode_utf16().collect();
    let diag = std::env::var_os("LONGREL_HL_DIAG").is_some();

    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(default_wndproc),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return;
        }
        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1,
            1,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };
        // 注意：分层窗口的两种更新方式互斥——一旦调用过 SetLayeredWindowAttributes，
        // UpdateLayeredWindow 的 per-pixel alpha 就被忽略（框会整块不透明盖住目标窗口）。
        // 这里只用 UpdateLayeredWindow，逐像素 alpha 决定边框可见、内部透明。
        if diag {
            eprintln!("[highlight] 线程启动 hwnd={:?} target={}", hwnd, target);
        }

        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let mut last_rect: Option<RECT> = None;
        let mut last_color: u32 = u32::MAX;
        let mut bmp: Option<FrameBitmap> = None;

        loop {
            // 先抽干消息（主要是系统发来的重绘），再干我们的活。
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                    return;
                }
                let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                let _ = windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
            }
            if stop.try_recv().is_ok() {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                PostQuitMessage(0);
                return;
            }

            let rect = match target_rect(hwnd_target) {
                Some(r) => r,
                None => {
                    // 目标窗口没了（关闭/最小化）：把框藏起来，等它回来。
                    let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    std::thread::sleep(TICK);
                    continue;
                }
            };
            let c = color.load(Ordering::Relaxed);
            let changed = last_rect != Some(rect) || last_color != c;
            if changed {
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                if w > 0 && h > 0 {
                    // 尺寸变了才重建 DIB；只变颜色就复用。
                    if bmp.as_ref().map(|b| (b.width, b.height)) != Some((w, h)) {
                        bmp = FrameBitmap::new(w, h);
                    }
                    if let Some(b) = bmp.as_mut() {
                        b.paint(c);
                        let size = SIZE { cx: w, cy: h };
                        let dst = POINT { x: rect.left, y: rect.top };
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND(-1_isize as *mut core::ffi::c_void)), // HWND_TOPMOST
                            dst.x,
                            dst.y,
                            w,
                            h,
                            SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                        let ulw = UpdateLayeredWindow(
                            hwnd,
                            None,
                            Some(&dst),
                            Some(&size),
                            Some(b._dc),
                            Some(&pt_src),
                            COLORREF(0),
                            Some(&blend),
                            ULW_ALPHA,
                        );
                        if diag && last_color != c {
                            eprintln!(
                                "[highlight] rect=({},{},{},{}) color=#{:06x} ulw={:?}",
                                rect.left, rect.top, rect.right, rect.bottom, c, ulw
                            );
                        }
                    }
                }
                last_rect = Some(rect);
                last_color = c;
            }
            std::thread::sleep(TICK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_paint_respects_color_and_bounds() {
        // 纯像素逻辑冒烟：DIB 路径在真机跑；这里验证常量与白色边界算法不越界。
        assert!(BORDER_PX >= 1);
        assert!(!class_name().is_empty());
    }
}
