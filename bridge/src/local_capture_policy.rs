//! F17 本机采集的纯决策层：零 Win32 / COM / 网络依赖，默认 feature 下也能回归。
//!
//! 真机实现（`local_capture.rs`）只在 `windows + local-capture` 下编译，之前把
//! 「刷新率回退 / fps 上限 / 颜色解析」都写在那个文件里，普通 `cargo test`
//! 一条都覆盖不到。这里抽出同样的纯逻辑，真机实现改为调用本模块。

use kvm_appstream::capture_policy::frame_rate_cap;

/// 采集帧率的配置上限：高于常见高刷屏（165/240Hz），实际目标帧率由
/// 窗口所在显示器的探测刷新率决定（`min(刷新率, 本上限)`）。
/// 之前写死 60 导致 165Hz 显示器也只能跑 50 多帧，不是硬件瓶颈。
pub const CAPTURE_FPS_CAP: u32 = 240;

/// 刷新率探测失败时的保守回退，不把 60Hz 屏误推到高帧率。
pub const FALLBACK_MONITOR_HZ: u32 = 60;

/// 探测值 → 计算用的显示器刷新率。0 表示探测失败（真实 API 的失败哨兵）。
pub fn monitor_hz_or_fallback(detected_hz: u32) -> u32 {
    if detected_hz > 0 {
        detected_hz
    } else {
        FALLBACK_MONITOR_HZ
    }
}

/// 排障用的环境变量上限。非法 / 越界值一律回落默认上限（fail-safe），
/// 校验范围与先前内联实现保持一致：`1..=360`，不 trim（与 `str::parse` 原行为一致）。
pub fn fps_cap_from_override(raw: Option<&str>) -> u32 {
    raw.and_then(|s| s.parse::<u32>().ok())
        .filter(|v| (1..=360).contains(v))
        .unwrap_or(CAPTURE_FPS_CAP)
}

/// 目标 fps = min(探测刷新率（失败回退 60）, 配置上限)。
pub fn target_fps(detected_hz: u32, cap_override: Option<&str>) -> u32 {
    frame_rate_cap(
        monitor_hz_or_fallback(detected_hz),
        fps_cap_from_override(cap_override),
    )
}

/// 边框颜色解析。
/// - `Ok(None)`：空串 = 恢复默认（不画框）；
/// - `Ok(Some(0x00RRGGBB))`：合法 `#rrggbb`；
/// - `Err`：非法输入，fail-closed，调用方不得改动当前颜色。
pub fn resolve_border_color(hex: &str) -> Result<Option<u32>, String> {
    if hex.trim().is_empty() {
        return Ok(None);
    }
    kvm_appstream::frame_view::parse_border_color(hex)
        .map(Some)
        .ok_or_else(|| format!("高亮框颜色非法：{}（需 #rrggbb）", hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_fps_follows_detected_refresh_rate() {
        assert_eq!(target_fps(60, None), 60);
        assert_eq!(target_fps(120, None), 120);
        assert_eq!(target_fps(165, None), 165);
        assert_eq!(target_fps(240, None), 240);
        // 驱动脏数据（>360）真机探测会返回 0；>CAP 的合法值也要被钳住。
        assert_eq!(target_fps(360, None), CAPTURE_FPS_CAP);
    }

    #[test]
    fn probe_failure_falls_back_to_60_not_to_cap() {
        assert_eq!(monitor_hz_or_fallback(0), FALLBACK_MONITOR_HZ);
        assert_eq!(monitor_hz_or_fallback(1), 1);
        assert_eq!(target_fps(0, None), 60);
        // 即使有人把上限调高，探测失败仍保守回退 60。
        assert_eq!(target_fps(0, Some("240")), 60);
    }

    #[test]
    fn cap_override_rejects_invalid_values() {
        assert_eq!(fps_cap_from_override(None), CAPTURE_FPS_CAP);
        assert_eq!(fps_cap_from_override(Some("30")), 30);
        assert_eq!(fps_cap_from_override(Some("1")), 1);
        assert_eq!(fps_cap_from_override(Some("360")), 360);
        // 0 / 361 / 非数字 / 带空格都不能把上限改成 0 或放大到脏值。
        assert_eq!(fps_cap_from_override(Some("0")), CAPTURE_FPS_CAP);
        assert_eq!(fps_cap_from_override(Some("361")), CAPTURE_FPS_CAP);
        assert_eq!(fps_cap_from_override(Some("abc")), CAPTURE_FPS_CAP);
        assert_eq!(fps_cap_from_override(Some(" 60 ")), CAPTURE_FPS_CAP);
        assert_eq!(target_fps(165, Some("30")), 30);
    }

    #[test]
    fn border_color_empty_restores_default_and_garbage_is_rejected() {
        assert_eq!(resolve_border_color(""), Ok(None));
        assert_eq!(resolve_border_color("   "), Ok(None));
        assert_eq!(resolve_border_color("#ff5500"), Ok(Some(0xFF5500)));
        assert_eq!(resolve_border_color("#00FF88"), Ok(Some(0x00FF88)));
        assert_eq!(resolve_border_color("  #abcdef  "), Ok(Some(0xABCDEF)));
        for bad in [
            "red",
            "#fff",
            "#12345g",
            "#1234567",
            "#ff5500;x",
            "##ff5500",
        ] {
            let err = resolve_border_color(bad).unwrap_err();
            assert!(err.contains("#rrggbb"), "错误要说明格式：{}", err);
        }
    }
}
