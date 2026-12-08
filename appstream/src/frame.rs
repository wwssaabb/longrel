//! 帧像素纯逻辑（F4/F7 采集→渲染之间的可测部分）。
//! 不依赖 windows crate——D3D11 staging texture 映射后的行提取、帧队列丢弃策略在此实现，
//! WinRT 薄壳（wgc_native.rs）只负责把 Map 出来的裸指针+RowPitch 喂进来。

use std::collections::VecDeque;

/// 一帧紧凑 BGRA8 像素（每行无 padding）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramePixels {
    pub width: u32,
    pub height: u32,
    /// 紧凑像素：长度 = width * height * 4，行序从上到下。
    pub bgra: Vec<u8>,
}

impl FramePixels {
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Result<Self, FrameReadError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|v| v.checked_mul(4))
            .ok_or(FrameReadError::Overflow)?;
        if width == 0 || height == 0 {
            return Err(FrameReadError::EmptyFrame);
        }
        if bgra.len() != expected {
            return Err(FrameReadError::LengthMismatch {
                expected,
                actual: bgra.len(),
            });
        }
        Ok(Self {
            width,
            height,
            bgra,
        })
    }

    pub fn byte_len(&self) -> usize {
        self.bgra.len()
    }
}

/// 从 D3D11 Map 出来的子资源提取紧凑像素行。
///
/// `src` 是 `D3D11_MAPPED_SUBRESOURCE.pData` 起、长度至少 `row_pitch * (height-1) + width*4` 的切片。
/// `row_pitch` 由驱动给出（通常 >= width*4 且按 256 对齐），末尾行可能无 padding。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameReadError {
    EmptyFrame,
    InvalidPitch { row_pitch: usize, min_pitch: usize },
    Truncated { needed: usize, actual: usize },
    Overflow,
    LengthMismatch { expected: usize, actual: usize },
}

/// 按 BGRA8（4 字节/像素）从带 stride 的映射内存提取紧凑像素。
pub fn extract_bgra_rows(
    src: &[u8],
    row_pitch: usize,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, FrameReadError> {
    if width == 0 || height == 0 {
        return Err(FrameReadError::EmptyFrame);
    }
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.checked_mul(4).ok_or(FrameReadError::Overflow)?;
    if row_pitch < row_bytes {
        return Err(FrameReadError::InvalidPitch {
            row_pitch,
            min_pitch: row_bytes,
        });
    }
    // 最后一行不需要尾部 padding，最小需求 = pitch*(h-1) + row_bytes。
    let needed = row_pitch
        .checked_mul(h - 1)
        .and_then(|v| v.checked_add(row_bytes))
        .ok_or(FrameReadError::Overflow)?;
    if src.len() < needed {
        return Err(FrameReadError::Truncated {
            needed,
            actual: src.len(),
        });
    }
    let mut out = Vec::with_capacity(row_bytes * h);
    for y in 0..h {
        let start = y * row_pitch;
        out.extend_from_slice(&src[start..start + row_bytes]);
    }
    Ok(out)
}

/// 帧队列丢弃策略：渲染/编码慢于采集时，保新丢旧（低延迟优先）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameDropPolicy {
    /// 队列满时丢最旧帧（保留最新，低延迟）。
    DropOldest,
    /// 队列满时丢新帧（保序完整，高延迟）。
    DropNewest,
}

/// 有界帧队列。push 返回被丢弃的帧（若有）。
#[derive(Debug)]
pub struct FrameQueue<T> {
    capacity: usize,
    policy: FrameDropPolicy,
    frames: VecDeque<T>,
}

impl<T> FrameQueue<T> {
    pub fn new(capacity: usize, policy: FrameDropPolicy) -> Self {
        Self {
            capacity: capacity.max(1),
            policy,
            frames: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn policy(&self) -> FrameDropPolicy {
        self.policy
    }

    /// 入队；满时按策略丢弃并返回被丢弃的帧。
    pub fn push(&mut self, frame: T) -> Option<T> {
        if self.frames.len() < self.capacity {
            self.frames.push_back(frame);
            return None;
        }
        match self.policy {
            FrameDropPolicy::DropOldest => {
                let dropped = self.frames.pop_front();
                self.frames.push_back(frame);
                dropped
            }
            FrameDropPolicy::DropNewest => Some(frame),
        }
    }

    /// 出队最早帧。
    pub fn pop(&mut self) -> Option<T> {
        self.frames.pop_front()
    }

    /// 清空队列（detach / 重新 attach 时调用，防旧帧串场）。
    pub fn clear(&mut self) {
        self.frames.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_rows_without_padding() {
        let src: Vec<u8> = (0..12).collect();
        assert_eq!(extract_bgra_rows(&src, 12, 3, 1).unwrap(), src);
    }

    #[test]
    fn extract_rows_strips_pitch_padding() {
        // width=2 (8 bytes)，pitch=12（4 字节 padding），height=2
        let src = vec![
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
        ];
        let out = extract_bgra_rows(&src, 12, 2, 2).unwrap();
        assert_eq!(
            out,
            vec![1, 2, 3, 4, 5, 6, 7, 8, 13, 14, 15, 16, 17, 18, 19, 20]
        );
    }

    #[test]
    fn last_row_needs_no_trailing_padding() {
        // pitch=8，height=2 → 最少需要 8*1 + 4 = 12 字节（第二行只 4 字节）
        let src: Vec<u8> = (0..12).collect();
        assert_eq!(extract_bgra_rows(&src, 8, 1, 2).unwrap().len(), 8);
    }

    #[test]
    fn rejects_pitch_smaller_than_row() {
        let src = vec![0u8; 100];
        assert_eq!(
            extract_bgra_rows(&src, 4, 2, 2),
            Err(FrameReadError::InvalidPitch {
                row_pitch: 4,
                min_pitch: 8
            })
        );
    }

    #[test]
    fn rejects_truncated_source() {
        let src = vec![0u8; 11];
        assert_eq!(
            extract_bgra_rows(&src, 8, 1, 2),
            Err(FrameReadError::Truncated {
                needed: 12,
                actual: 11
            })
        );
    }

    #[test]
    fn rejects_zero_dimension() {
        assert_eq!(
            extract_bgra_rows(&[0u8; 16], 8, 0, 2),
            Err(FrameReadError::EmptyFrame)
        );
        assert_eq!(
            extract_bgra_rows(&[0u8; 16], 8, 2, 0),
            Err(FrameReadError::EmptyFrame)
        );
    }

    #[test]
    fn rejects_u32_max_dimension_overflow() {
        assert_eq!(
            extract_bgra_rows(&[], usize::MAX, u32::MAX, 2),
            Err(FrameReadError::Overflow)
        );
    }

    #[test]
    fn frame_pixels_validates_exact_length() {
        assert!(FramePixels::new(2, 2, vec![0u8; 16]).is_ok());
        assert_eq!(
            FramePixels::new(2, 2, vec![0u8; 15]),
            Err(FrameReadError::LengthMismatch {
                expected: 16,
                actual: 15
            })
        );
        assert_eq!(
            FramePixels::new(0, 2, vec![]),
            Err(FrameReadError::EmptyFrame)
        );
    }

    #[test]
    fn frame_queue_drop_oldest_keeps_newest() {
        let mut q = FrameQueue::new(2, FrameDropPolicy::DropOldest);
        assert_eq!(q.push(1), None);
        assert_eq!(q.push(2), None);
        assert_eq!(q.push(3), Some(1)); // 丢最旧
        assert_eq!(q.pop(), Some(2));
        assert_eq!(q.pop(), Some(3));
    }

    #[test]
    fn frame_queue_drop_newest_rejects_incoming() {
        let mut q = FrameQueue::new(2, FrameDropPolicy::DropNewest);
        assert_eq!(q.push(1), None);
        assert_eq!(q.push(2), None);
        assert_eq!(q.push(3), Some(3)); // 丢新帧
        assert_eq!(q.pop(), Some(1));
    }

    #[test]
    fn frame_queue_zero_capacity_becomes_one_and_clear_works() {
        let mut q = FrameQueue::new(0, FrameDropPolicy::DropOldest);
        assert_eq!(q.push(1), None);
        assert_eq!(q.push(2), Some(1));
        q.clear();
        assert!(q.is_empty());
    }
}
