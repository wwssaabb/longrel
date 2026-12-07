//! WGC 采集的纯策略层（F4/F11，零 Win32 依赖）。
//!
//! 真正的 WinRT interop（IGraphicsCaptureItemInterop / D3D11 frame pool）隔离在
//! `#[cfg(windows)]` 薄壳，待 D10 并发会话收尾后接入。本模块只做可 TDD 的决策逻辑：
//! - DPI 感知模式选择（F12 纠偏：appstream 独立进程用 V2，不改 RustDesk vendor）
//! - 帧率上限（设计 §2.1：窗口所在显示器刷新率）
//! - 最小化保持策略（§4.3）与独占全屏降级（§4.4）

use serde::{Deserialize, Serialize};

/// DPI 感知模式。appstream 是独立进程，与 RustDesk（已锁 system）互不影响。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DpiAwareness {
    System,
    PerMonitorV2,
}

/// appstream 进程应声明的 DPI 感知。
/// 选 V2：单窗口采集需要按窗口所在显示器精确取物理像素；
/// 不改 RustDesk 的 system 设置（C15 实测 system 才消除整屏跨屏跳变，两者不冲突）。
pub fn appstream_dpi_awareness() -> DpiAwareness {
    DpiAwareness::PerMonitorV2
}

/// 帧率上限 = min(显示器刷新率, 配置上限)，下限 1fps。
/// 设计 §2.1：WGC 跟 DWM 合成，帧率上限是显示器刷新率而非应用渲染帧率。
pub fn frame_rate_cap(monitor_hz: u32, config_cap: u32) -> u32 {
    let cap = monitor_hz.min(config_cap);
    cap.max(1)
}

/// 最小化窗口处理：attach 时若目标最小化，用 SW_SHOWNOACTIVATE + HWND_BOTTOM
/// 保持 DWM 继续渲染（WGC 才抓得到），同时不在 A 桌面抢焦点（§4.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinimizeAction {
    pub show_no_activate: bool,
    pub move_to_bottom: bool,
}

pub fn minimize_action(is_minimized: bool) -> Option<MinimizeAction> {
    if !is_minimized {
        return None;
    }
    Some(MinimizeAction {
        show_no_activate: true,
        move_to_bottom: true,
    })
}

/// 独占全屏降级：检测目标进入独占全屏 → 自动 detach 并提示切 RemoteFull（§4.4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenDecision {
    Continue,
    DetachAndSuggestFull,
}

pub fn fullscreen_decision(is_exclusive_fullscreen: bool) -> FullscreenDecision {
    if is_exclusive_fullscreen {
        FullscreenDecision::DetachAndSuggestFull
    } else {
        FullscreenDecision::Continue
    }
}

/// WGC 帧池最多缓存几帧。
///
/// 真机踩坑（2026-12-07）：帧池容量按 `fps × buffer_seconds` 算，60fps×2s = 120 时
/// `Direct3D11CaptureFramePool::CreateFreeThreaded` 直接 `E_INVALIDARG (0x80070057)`；
/// 高刷屏（165Hz）若照旧算 165×1 更会崩。实际上回调里同步把纹理拷进 BGRA，
/// 池里只需留几帧吸收调度抖动，8 帧 ≈ 165Hz 下 48ms，足够且显存只增几十 MB。
pub const MAX_FRAME_POOL_FRAMES: u32 = 8;

/// 采集冷启动参数（帧池容量 ≤ `MAX_FRAME_POOL_FRAMES`）。
/// 缓冲秒数仍可表达意图，但不再与帧率相乘放大到 WGC 拒绝的容量。
pub fn frame_pool_capacity(fps: u32, buffer_seconds: u32) -> u32 {
    let wanted = fps.max(1).saturating_mul(buffer_seconds.max(1));
    wanted.clamp(2, MAX_FRAME_POOL_FRAMES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appstream_uses_v2_without_touching_rustdesk() {
        // F12 纠偏：appstream 独立进程用 V2；RustDesk 保持 system（C15 实测）
        assert_eq!(appstream_dpi_awareness(), DpiAwareness::PerMonitorV2);
    }

    #[test]
    fn frame_rate_capped_by_monitor_and_config() {
        assert_eq!(frame_rate_cap(60, 30), 30);
        assert_eq!(frame_rate_cap(144, 60), 60);
        assert_eq!(frame_rate_cap(30, 120), 30);
        assert_eq!(frame_rate_cap(0, 60), 1);
    }

    #[test]
    fn minimized_window_gets_show_no_activate() {
        assert_eq!(minimize_action(false), None);
        assert_eq!(
            minimize_action(true),
            Some(MinimizeAction {
                show_no_activate: true,
                move_to_bottom: true,
            })
        );
    }

    #[test]
    fn exclusive_fullscreen_triggers_detach() {
        assert_eq!(fullscreen_decision(false), FullscreenDecision::Continue);
        assert_eq!(
            fullscreen_decision(true),
            FullscreenDecision::DetachAndSuggestFull
        );
    }

    #[test]
    fn frame_pool_capacity_is_bounded_for_high_refresh_displays() {
        // 165Hz 高刷屏不能再按 fps×秒算出 165 帧，否则 WGC CreateFreeThreaded
        // 会 E_INVALIDARG；8 帧足够回调同步拷贝。
        assert_eq!(frame_pool_capacity(165, 1), MAX_FRAME_POOL_FRAMES);
        assert_eq!(frame_pool_capacity(60, 2), MAX_FRAME_POOL_FRAMES);
        assert_eq!(frame_pool_capacity(30, 2), 8);
        assert_eq!(frame_pool_capacity(0, 0), 2);
    }

    #[test]
    fn frame_pool_capacity_stays_bounded_across_refresh_rates_and_buffers() {
        for fps in [60, 120, 165, 240] {
            for buffer_seconds in [0, 1, 2, 10, u32::MAX] {
                let capacity = frame_pool_capacity(fps, buffer_seconds);
                assert!(
                    (2..=MAX_FRAME_POOL_FRAMES).contains(&capacity),
                    "fps={fps} buffer={buffer_seconds} 得到非法容量 {capacity}"
                );
            }
        }
        // buffer_seconds=0 按 1 秒处理（60/120fps 仍被上限钳成 8）；
        // 只有 fps 与 buffer 都无效时才落到下限 2。
        assert_eq!(frame_pool_capacity(60, 0), MAX_FRAME_POOL_FRAMES);
        assert_eq!(frame_pool_capacity(120, 0), MAX_FRAME_POOL_FRAMES);
        assert_eq!(frame_pool_capacity(0, 0), 2);
        assert_eq!(frame_pool_capacity(165, 1), MAX_FRAME_POOL_FRAMES);
        assert_eq!(frame_pool_capacity(60, u32::MAX), MAX_FRAME_POOL_FRAMES);
    }

    #[test]
    fn frame_rate_cap_follows_probe_and_config_limit() {
        assert_eq!(frame_rate_cap(165, 240), 165);
        assert_eq!(frame_rate_cap(240, 240), 240);
        assert_eq!(frame_rate_cap(165, 30), 30);
        assert_eq!(frame_rate_cap(0, 240), 1);
    }
}
