//! 自绘高亮框的纯像素逻辑：32bpp BGRA DIB 的四边框绘制。
//!
//! 从 `window_highlight.rs` 抽出，零 Win32 / GDI 依赖，默认 feature 下也能回归。
//! 真机路径（`FrameBitmap::paint`）只负责把 DIB 内存包成 `&mut [u8]` 调这里。

/// 边框厚度（物理像素）。
pub const BORDER_PX: usize = 4;

/// 实际可画厚度：再小的窗口也至少留 1 像素内部，不能整块涂满。
pub fn border_thickness(width: usize, height: usize) -> usize {
    BORDER_PX.min(width / 2).min(height / 2)
}

/// 先在 BGRA 缓冲里清掉上一帧，再只把四周边缘写成不透明目标色。
///
/// 返回 `true` 表示真的画了边框；`color == 0`、尺寸过小或缓冲长度不足返回
/// `false`（沿用真机现状：`color == 0` 时连上一帧都不擦，由上层决定何时重建 DIB）。
pub fn paint_border_bgra(bits: &mut [u8], width: usize, height: usize, color: u32) -> bool {
    if color == 0 {
        return false;
    }
    let Some(stride) = width.checked_mul(4) else {
        return false;
    };
    let Some(total) = stride.checked_mul(height) else {
        return false;
    };
    if bits.len() < total {
        return false;
    }
    let bits = &mut bits[..total];
    // 清掉上一帧的边框，避免改色后旧色残留。
    bits.fill(0);
    let t = border_thickness(width, height);
    if t == 0 {
        return false;
    }
    let r = ((color >> 16) & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = (color & 0xFF) as u8;
    // 顶边 / 底边
    for y in 0..t {
        let row = y * stride;
        let row_bot = (height - 1 - y) * stride;
        for x in 0..width {
            let off = row + x * 4;
            bits[off] = b;
            bits[off + 1] = g;
            bits[off + 2] = r;
            bits[off + 3] = 255;
            let offb = row_bot + x * 4;
            bits[offb] = b;
            bits[offb + 1] = g;
            bits[offb + 2] = r;
            bits[offb + 3] = 255;
        }
    }
    // 左边 / 右边（角已写过，直接覆盖同色）
    for y in t..(height - t) {
        let row = y * stride;
        for x in 0..t {
            let off = row + x * 4;
            bits[off] = b;
            bits[off + 1] = g;
            bits[off + 2] = r;
            bits[off + 3] = 255;
            let offr = row + (width - 1 - x) * 4;
            bits[offr] = b;
            bits[offr + 1] = g;
            bits[offr + 2] = r;
            bits[offr + 3] = 255;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(bits: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * width + x) * 4;
        [bits[i], bits[i + 1], bits[i + 2], bits[i + 3]]
    }

    #[test]
    fn border_thickness_is_clamped_to_half_of_shorter_side() {
        assert_eq!(border_thickness(10, 10), 4);
        assert_eq!(border_thickness(6, 4), 2);
        assert_eq!(border_thickness(3, 100), 1);
        assert_eq!(border_thickness(1, 1), 0);
        assert_eq!(border_thickness(0, 10), 0);
    }

    #[test]
    fn paint_border_bgra_draws_four_edges_and_leaves_center_transparent() {
        let (w, h) = (10usize, 10usize);
        let mut bits = vec![0xAAu8; w * h * 4];
        assert!(paint_border_bgra(&mut bits, w, h, 0x112233));
        let edge = [0x33, 0x22, 0x11, 255]; // DIB 字节序 B,G,R,A
        assert_eq!(pixel(&bits, w, 0, 0), edge, "左上角");
        assert_eq!(pixel(&bits, w, 9, 9), edge, "右下角");
        assert_eq!(pixel(&bits, w, 5, 0), edge, "上边");
        assert_eq!(pixel(&bits, w, 9, 5), edge, "右边");
        assert_eq!(pixel(&bits, w, 0, 5), edge, "左边");
        assert_eq!(pixel(&bits, w, 5, 9), edge, "下边");
        assert_eq!(
            pixel(&bits, w, 5, 5),
            [0, 0, 0, 0],
            "内部必须透明，不能盖住目标窗口"
        );
        let opaque = bits.chunks_exact(4).filter(|p| p[3] == 255).count();
        assert_eq!(opaque, 2 * w * 4 + 2 * (h - 8) * 4, "只画 4px 边框");
    }

    #[test]
    fn paint_border_bgra_repaints_over_old_color_without_growing() {
        let (w, h) = (10usize, 10usize);
        let mut bits = vec![0u8; w * h * 4];
        assert!(paint_border_bgra(&mut bits, w, h, 0xFF0000));
        assert!(paint_border_bgra(&mut bits, w, h, 0x00FF00));
        assert_eq!(pixel(&bits, w, 0, 0), [0, 255, 0, 255], "改色不能残留旧色");
        assert_eq!(pixel(&bits, w, 5, 5), [0, 0, 0, 0]);
        assert_eq!(bits.len(), w * h * 4, "重画不增长缓冲");
    }

    #[test]
    fn tiny_or_malformed_rectangles_fail_closed() {
        let mut tiny = vec![0xAAu8; 4];
        assert!(
            !paint_border_bgra(&mut tiny, 1, 1, 0x112233),
            "1×1 无处留内部"
        );
        assert_eq!(tiny, [0, 0, 0, 0], "厚度钳到 0 时仍先清掉旧帧");
        let mut short = vec![0xAAu8; 4];
        assert!(
            !paint_border_bgra(&mut short, 10, 10, 0x112233),
            "缓冲不足不得越界写"
        );
        assert_eq!(short, [0xAA; 4]);
        let mut all_edge = vec![0u8; 2 * 2 * 4];
        assert!(paint_border_bgra(&mut all_edge, 2, 2, 0xFFFFFF));
        assert_eq!(pixel(&all_edge, 2, 1, 1), [255, 255, 255, 255]);
    }
}
