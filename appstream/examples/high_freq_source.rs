//! 高频重绘源窗口：给高刷帧率验收一个"内容确实在快速变化"的真窗口。
//!
//! 为什么不用浏览器：Chrome 在本机 165Hz 显示器上 rAF 只有 ~57fps（标题栏实测），
//! 它自己就是 60Hz 上限。用它测出来的 60fps 证明不了采集管道能不能上高刷。
//! 这个窗口每 1ms InvalidateRect 一次，DWM 按显示器 165Hz 合成，
//! WGC 便能拿到真正的高刷帧流。
//!
//! 用法：cargo +stable run -p kvm-appstream --features wgc-real --example high_freq_source
//! 另开一个终端跑 fps_probe <秒数> <本窗口 hwnd>，Ctrl+C 结束。

// 编译条件在 Cargo.toml 的 [[example]] required-features 声明，
// 不要在这里用 #![cfg]：默认 feature 下整个 crate 消失会报 E0601（没有 main）。

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetCompositionTimingInfo, DWM_TIMING_INFO};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, PeekMessageW,
    PostQuitMessage, RegisterClassW, ShowWindow, TranslateMessage, CW_USEDEFAULT, MSG, PM_REMOVE,
    SW_SHOW, WM_DESTROY, WM_PAINT, WM_QUIT, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

static COLOR: AtomicU32 = AtomicU32::new(0);
static PAINTS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            PAINTS.fetch_add(1, Ordering::Relaxed);
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let n = COLOR.load(Ordering::Relaxed);
            // 颜色每帧变化，确保 WGC 认为窗口内容变了，而不是拿缓存纹理。
            let brush = CreateSolidBrush(COLORREF(n));
            FillRect(hdc, &rect, brush);
            let _ = DeleteObject(brush.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    let class = "LongrelFpsSource\0".encode_utf16().collect::<Vec<_>>();
    let title = "Longrel fps source\0".encode_utf16().collect::<Vec<_>>();
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        let atom = RegisterClassW(&wc);
        assert!(atom != 0, "RegisterClassW 失败");
        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            900,
            600,
            None,
            None,
            None,
            None,
        )
        .expect("CreateWindowExW 失败");
        let _ = ShowWindow(hwnd, SW_SHOW);
        println!(
            "高频源窗口 hwnd={} pid={}",
            hwnd.0 as u64,
            std::process::id()
        );
        // DWM 实际合成帧率：EnumDisplaySettings 报的 165Hz 只是显示模式，
        // 远程会话/省电时 DWM 可能仍按 60Hz 合成，WGC 就拿不到高刷帧。
        let mut timing = DWM_TIMING_INFO::default();
        timing.cbSize = std::mem::size_of::<DWM_TIMING_INFO>() as u32;
        match DwmGetCompositionTimingInfo(hwnd, &mut timing) {
            Ok(()) => {
                // DWM_TIMING_INFO 是 packed(1)，字段不能直接按引用传给 println!。
                let refresh = timing.rateRefresh;
                let compose = timing.rateCompose;
                let rrn = refresh.uiNumerator;
                let rrd = refresh.uiDenominator;
                let cn = compose.uiNumerator;
                let cd = compose.uiDenominator;
                println!("DWM rateRefresh={rrn}/{rrd} rateCompose={cn}/{cd}");
            }
            Err(e) => println!("DWM 诊断失败：{e}"),
        }

        let mut report = std::time::Instant::now();

        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            COLOR.fetch_add(0x0020_0041, Ordering::Relaxed);
            let _ = InvalidateRect(Some(hwnd), None, false);
            if report.elapsed() >= Duration::from_secs(2) {
                let n = PAINTS.swap(0, Ordering::Relaxed);
                println!(
                    "源窗口 WM_PAINT {:.1}/s",
                    n as f64 / report.elapsed().as_secs_f64()
                );
                report = std::time::Instant::now();
            }
            // 不让这个进程把整个 CPU 吃满；1000 次/秒足够喂饱 165Hz 合成。
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
