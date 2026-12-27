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

/// 帧池容量：固定为 `MAX_FRAME_POOL_FRAMES`。
///
/// P2-36：旧签名 `frame_pool_capacity(fps, buffer_seconds)` 先算 `fps × 秒` 再
/// `clamp(2, MAX_FRAME_POOL_FRAMES)`——真实参数下恒等于上限，`buffer_seconds`
/// 事实上从不影响结果，接口却在暗示可调。WGC 帧池只用于吸收回调调度抖动
/// （回调里同步拷走纹理，它不是网络缓冲），容量与刷新率/缓冲秒数本就无关；
/// 故收敛为无参常量，`CaptureConfig::buffer_seconds` 仅保留字段兼容既有配置。
pub fn frame_pool_capacity() -> u32 {
    MAX_FRAME_POOL_FRAMES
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
    fn frame_pool_capacity_is_a_fixed_jitter_buffer() {
        // P2-36：容量不再由 fps × buffer_seconds 推导（旧公式在所有真实参数下
        // 恒钳上限、buffer_seconds 是假旋钮）；固定为 8 帧的抖动缓冲。
        assert_eq!(frame_pool_capacity(), MAX_FRAME_POOL_FRAMES);
        assert!(
            (2..=MAX_FRAME_POOL_FRAMES).contains(&frame_pool_capacity()),
            "帧池容量必须落在 WGC 安全区间 [2, MAX_FRAME_POOL_FRAMES]"
        );
    }

    #[test]
    fn frame_rate_cap_follows_probe_and_config_limit() {
        assert_eq!(frame_rate_cap(165, 240), 165);
        assert_eq!(frame_rate_cap(240, 240), 240);
        assert_eq!(frame_rate_cap(165, 30), 30);
        assert_eq!(frame_rate_cap(0, 240), 1);
    }
}
