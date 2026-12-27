//! F10 子窗口跟随：窗口树合成（docs/APP-MAPPING-DESIGN.md §4.1）。
//!
//! 纯逻辑，不依赖 Win32。枚举端负责采集 [`TreeWindow`]（含 owner 关系与 z-order），
//! 本模块负责：
//! 1. owner 链传递闭包，筛出属于 root 的子树（跨进程弹窗第一版明确不支持）；
//! 2. union bounding box 合成「逻辑画布」，按屏幕物理坐标摆放；
//! 3. 画布命中测试（z-order）与客户区归一化，对接 `window_to_host`；
//! 4. 树 diff（新增/消失/移动），供采集端重建 frame pool。
//!
//! 纪律：不假设 DPI 参与坐标换算（`rect` 已是屏幕物理像素，见 C14 审计）。
//!
//! 状态（2026-12-28）：未接线，保留——对应应用映射"多窗口合成画布"方向（生产调用数 0，仅测试覆盖），
//! 按 2026-12-28 决策保留资产，不按死代码删除。P2-5 已修（画布边界改半开区间）。

use kvm_mapping::{window_to_host, Rect, WindowId, WindowInfo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// 枚举端提供的窗口节点。owner 对应 `GetWindow(GW_OWNER)`，None 表示无 owner。
/// z 越小越靠前（EnumWindows 顺序），命中测试据此选最上层。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeWindow {
    pub info: WindowInfo,
    pub owner: Option<WindowId>,
    pub z: u32,
    /// WS_POPUP 且无 caption（下拉菜单等），设计 §4.1 要求纳入。
    pub popup: bool,
}

/// 树合成策略。默认值遵循设计稿第一版：纳入同进程无 owner 顶层窗口，排除跨进程。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreePolicy {
    pub include_unowned: bool,
    pub include_cross_process: bool,
}

impl Default for TreePolicy {
    fn default() -> Self {
        Self {
            include_unowned: true,
            include_cross_process: false,
        }
    }
}

/// 逻辑画布：所有纳入窗口的屏幕物理坐标包围盒。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogicalCanvas {
    pub bounds: Rect,
}

/// 合成结果。members 按 z 升序（绘制/命中顺序）。
#[derive(Debug, Clone, PartialEq)]
pub struct ComposedTree {
    pub root: WindowId,
    pub members: Vec<TreeWindow>,
    pub canvas: LogicalCanvas,
}

/// fail-closed 失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeError {
    RootNotFound,
    RootInvisible,
    CanvasOverflow,
}

/// 树变化（采集端据此增删 WGC item / 重建 frame pool）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TreeDiff {
    pub added: Vec<WindowId>,
    pub removed: Vec<WindowId>,
    pub moved: Vec<WindowId>,
}

/// 合成窗口树：root 必须在列表中且可见；其余窗口按 owner 链传递闭包判定归属。
/// 环 / 悬空 owner 的窗口单独排除，不牵连整棵树。
pub fn compose_tree(
    windows: &[TreeWindow],
    root_id: WindowId,
    policy: TreePolicy,
) -> Result<ComposedTree, TreeError> {
    let root = windows
        .iter()
        .find(|w| w.info.id == root_id)
        .ok_or(TreeError::RootNotFound)?;
    // 枚举端应先过滤不可见窗口；零尺寸作为 fail-closed 兜底。
    if root.info.rect.w == 0 || root.info.rect.h == 0 {
        return Err(TreeError::RootInvisible);
    }
    let root_pid = root.info.pid;
    let by_id: HashMap<WindowId, &TreeWindow> = windows.iter().map(|w| (w.info.id, w)).collect();

    let mut members: Vec<TreeWindow> = windows
        .iter()
        .filter(|w| {
            if w.info.id == root_id {
                return true;
            }
            // 跨进程弹窗第一版明确不支持（设计 §4.1）。
            if w.info.pid != root_pid && !policy.include_cross_process {
                return false;
            }
            if owner_reaches_root(w, &by_id, root_id) {
                return true;
            }
            // 同进程无 owner 的顶层窗口：默认纳入（设计稿口径），严格模式排除。
            policy.include_unowned && w.owner.is_none() && w.info.pid == root_pid
        })
        .cloned()
        .collect();
    members.sort_by_key(|w| w.z);

    let bounds = match union_bounds(&members) {
        None => return Err(TreeError::RootNotFound),
        Some(Err(e)) => return Err(e),
        Some(Ok(r)) => r,
    };
    Ok(ComposedTree {
        root: root_id,
        members,
        canvas: LogicalCanvas { bounds },
    })
}

/// owner 链能否追溯到 root。链上遇环 / 悬空 owner 返回 false。
pub fn owner_reaches_root(
    window: &TreeWindow,
    by_id: &HashMap<WindowId, &TreeWindow>,
    root_id: WindowId,
) -> bool {
    let mut cur = window.owner;
    let mut visited = HashSet::new();
    while let Some(id) = cur {
        if id == root_id {
            return true;
        }
        if !visited.insert(id) {
            return false; // 环
        }
        cur = by_id.get(&id).and_then(|w| w.owner);
    }
    false // 悬空 owner / 无 owner
}

/// union 包围盒。空集合返回 None；尺寸超出 u32 视为溢出。
pub fn union_bounds(windows: &[TreeWindow]) -> Option<Result<Rect, TreeError>> {
    let first = windows.first()?;
    let mut min_x = first.info.rect.x as i64;
    let mut min_y = first.info.rect.y as i64;
    let mut max_x = min_x + first.info.rect.w as i64;
    let mut max_y = min_y + first.info.rect.h as i64;
    for w in &windows[1..] {
        let r = &w.info.rect;
        min_x = min_x.min(r.x as i64);
        min_y = min_y.min(r.y as i64);
        max_x = max_x.max(r.x as i64 + r.w as i64);
        max_y = max_y.max(r.y as i64 + r.h as i64);
    }
    let width = max_x - min_x;
    let height = max_y - min_y;
    if width <= 0 || height <= 0 || width > u32::MAX as i64 || height > u32::MAX as i64 {
        return Some(Err(TreeError::CanvasOverflow));
    }
    Some(Ok(Rect {
        x: min_x as i32,
        y: min_y as i32,
        w: width as u32,
        h: height as u32,
    }))
}

/// 屏幕物理坐标命中测试：按 z 升序返回最上层包含该点的窗口。
pub fn hit_test(tree: &ComposedTree, x: i32, y: i32) -> Option<&TreeWindow> {
    tree.members.iter().find(|w| {
        let r = &w.info.rect;
        // 用 i64 比较避免 w as i32 在极大尺寸时溢出。
        x >= r.x
            && (x as i64) < r.x as i64 + r.w as i64
            && y >= r.y
            && (y as i64) < r.y as i64 + r.h as i64
    })
}

/// 画布归一化坐标 (nx, ny) → 命中窗口 + 该窗口客户区归一化 + 屏幕物理像素。
/// 画布外 / 无命中返回 None。
pub fn canvas_to_client(
    tree: &ComposedTree,
    nx: f64,
    ny: f64,
) -> Option<(WindowId, f64, f64, i32, i32)> {
    // 半开区间：nx/ny=1.0 对应画布最右/最下像素之外，hit_test 用严格 `<` 判定，
    // 闭区间放行 1.0 会让边界点击落到 None 或错窗口（P2-5）。
    if !nx.is_finite()
        || !ny.is_finite()
        || !(0.0..1.0).contains(&nx)
        || !(0.0..1.0).contains(&ny)
    {
        return None;
    }
    let b = &tree.canvas.bounds;
    let sx = (b.x as f64 + nx * b.w as f64).round() as i32;
    let sy = (b.y as f64 + ny * b.h as f64).round() as i32;
    let w = hit_test(tree, sx, sy)?;
    let r = &w.info.rect;
    let wx = (sx - r.x) as f64 / r.w as f64;
    let wy = (sy - r.y) as f64 / r.h as f64;
    let (hx, hy) = window_to_host(&w.info, wx, wy);
    Some((w.info.id, wx, wy, hx, hy))
}

/// 新旧树差异：id 集合与 rect 变化。顺序稳定（按新树 members 顺序）。
pub fn diff_tree(old: &ComposedTree, new: &ComposedTree) -> TreeDiff {
    let old_by_id: HashMap<WindowId, &TreeWindow> =
        old.members.iter().map(|w| (w.info.id, w)).collect();
    let new_by_id: HashMap<WindowId, &TreeWindow> =
        new.members.iter().map(|w| (w.info.id, w)).collect();
    let added = new
        .members
        .iter()
        .filter(|w| !old_by_id.contains_key(&w.info.id))
        .map(|w| w.info.id)
        .collect();
    let removed = old
        .members
        .iter()
        .filter(|w| !new_by_id.contains_key(&w.info.id))
        .map(|w| w.info.id)
        .collect();
    let moved = new
        .members
        .iter()
        .filter(|w| {
            old_by_id
                .get(&w.info.id)
                .map(|o| o.info.rect != w.info.rect)
                .unwrap_or(false)
        })
        .map(|w| w.info.id)
        .collect();
    TreeDiff {
        added,
        removed,
        moved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn win(
        id: u64,
        pid: u32,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        owner: Option<u64>,
        z: u32,
    ) -> TreeWindow {
        TreeWindow {
            info: WindowInfo {
                id: WindowId(id),
                title: format!("w{}", id),
                pid,
                rect: Rect { x, y, w, h },
                dpi: 96,
            },
            owner: owner.map(WindowId),
            z,
            popup: false,
        }
    }

    #[test]
    fn compose_includes_owner_chain_and_excludes_cross_process() {
        // 主窗口(1) + 另存为对话框(2, owner=1) + 二级确认框(3, owner=2)
        // + 跨进程系统文件对话框(4, owner=1, pid 不同，第一版不支持)
        let windows = vec![
            win(1, 100, 100, 100, 800, 600, None, 0),
            win(2, 100, 200, 200, 400, 300, Some(1), 1),
            win(3, 100, 300, 300, 200, 150, Some(2), 2),
            win(4, 999, 250, 250, 300, 200, Some(1), 3),
        ];
        let tree = compose_tree(&windows, WindowId(1), TreePolicy::default()).unwrap();
        let ids: Vec<u64> = tree.members.iter().map(|w| w.info.id.0).collect();
        assert_eq!(ids, vec![1, 2, 3], "跨进程弹窗必须排除");
        assert_eq!(
            tree.canvas.bounds,
            Rect {
                x: 100,
                y: 100,
                w: 800,
                h: 600
            }
        );
    }

    #[test]
    fn compose_rejects_owner_cycle_without_hanging() {
        // 5/6 互相 owner，既到不了 root 也不能死循环
        let windows = vec![
            win(1, 100, 0, 0, 800, 600, None, 0),
            win(5, 100, 50, 50, 100, 100, Some(6), 1),
            win(6, 100, 60, 60, 100, 100, Some(5), 2),
            win(7, 100, 70, 70, 100, 100, Some(1), 3),
        ];
        let tree = compose_tree(&windows, WindowId(1), TreePolicy::default()).unwrap();
        let ids: Vec<u64> = tree.members.iter().map(|w| w.info.id.0).collect();
        assert_eq!(ids, vec![1, 7]);
    }

    #[test]
    fn compose_fails_closed_on_missing_or_invisible_root() {
        let windows = vec![win(1, 100, 0, 0, 800, 600, None, 0)];
        assert_eq!(
            compose_tree(&windows, WindowId(9), TreePolicy::default()).err(),
            Some(TreeError::RootNotFound)
        );
        let mut invisible = windows.clone();
        invisible[0].info.rect = Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        assert_eq!(
            compose_tree(&invisible, WindowId(1), TreePolicy::default()).err(),
            Some(TreeError::RootInvisible)
        );
    }

    #[test]
    fn unowned_policy_controls_same_process_outliers() {
        let windows = vec![
            win(1, 100, 0, 0, 800, 600, None, 0),
            win(2, 100, 900, 0, 300, 200, None, 1), // 同进程独立主窗口
        ];
        let default = compose_tree(&windows, WindowId(1), TreePolicy::default()).unwrap();
        assert_eq!(
            default.members.len(),
            2,
            "设计稿默认纳入同进程无 owner 窗口"
        );
        let strict = compose_tree(
            &windows,
            WindowId(1),
            TreePolicy {
                include_unowned: false,
                include_cross_process: false,
            },
        )
        .unwrap();
        assert_eq!(strict.members.len(), 1, "严格模式只保留 root 子树");
    }

    #[test]
    fn canvas_union_handles_negative_origin() {
        let windows = vec![
            win(1, 100, 100, 100, 800, 600, None, 0),
            win(2, 100, -200, 50, 300, 200, Some(1), 1), // 副屏在左
        ];
        let rect = union_bounds(&windows).unwrap().unwrap();
        assert_eq!(
            rect,
            Rect {
                x: -200,
                y: 50,
                w: 1100,
                h: 650
            }
        );
    }

    #[test]
    fn canvas_overflow_fails_closed() {
        let windows = vec![
            win(1, 100, i32::MIN, 0, 10, 10, None, 0),
            win(2, 100, i32::MAX, 0, 10, 10, Some(1), 1),
        ];
        assert_eq!(
            union_bounds(&windows).unwrap().err(),
            Some(TreeError::CanvasOverflow)
        );
    }

    #[test]
    fn hit_test_respects_z_order() {
        let windows = vec![
            win(1, 100, 0, 0, 500, 500, None, 5),
            win(2, 100, 100, 100, 200, 200, Some(1), 1), // z 更小 → 更上层
            win(3, 100, 120, 120, 200, 200, Some(1), 3),
        ];
        let tree = compose_tree(&windows, WindowId(1), TreePolicy::default()).unwrap();
        assert_eq!(hit_test(&tree, 150, 150).unwrap().info.id, WindowId(2));
        assert_eq!(hit_test(&tree, 10, 10).unwrap().info.id, WindowId(1));
        assert!(hit_test(&tree, 9999, 9999).is_none());
    }

    #[test]
    fn canvas_to_client_maps_through_hit_window() {
        // 画布 bounds = (0,0,1000,500)；选中对话框 rect=(200,100,400,200)
        // 对话框 z=1 小于主窗口 z=2 → 命中测试优先对话框（设计 §4.1 弹窗在最上层）
        let windows = vec![
            win(1, 100, 0, 0, 1000, 500, None, 2),
            win(2, 100, 200, 100, 400, 200, Some(1), 1),
        ];
        let tree = compose_tree(&windows, WindowId(1), TreePolicy::default()).unwrap();
        // 画布归一化 (0.4, 0.4) → 屏幕 (400, 200) → 落在对话框(200,100,400,200) 内
        // 对话框内归一化 (0.5, 0.5) → window_to_host = (400, 200)
        let (id, wx, wy, hx, hy) = canvas_to_client(&tree, 0.4, 0.4).unwrap();
        assert_eq!(id, WindowId(2));
        assert!((wx - 0.5).abs() < 1e-9 && (wy - 0.5).abs() < 1e-9);
        assert_eq!((hx, hy), (400, 200));
        assert!(
            canvas_to_client(&tree, 1.5, 0.5).is_none(),
            "画布外必须返回 None"
        );
        // P2-5：右/下边界 1.0 是半开区间外，必须返回 None（hit_test 用严格 `<`）
        assert!(canvas_to_client(&tree, 1.0, 0.5).is_none());
        assert!(canvas_to_client(&tree, 0.5, 1.0).is_none());
        assert!(canvas_to_client(&tree, 1.0, 1.0).is_none());
    }

    #[test]
    fn diff_tree_detects_added_removed_and_moved() {
        let old_windows = vec![
            win(1, 100, 0, 0, 800, 600, None, 0),
            win(2, 100, 100, 100, 200, 200, Some(1), 1),
        ];
        let new_windows = vec![
            win(1, 100, 0, 0, 800, 600, None, 0),
            win(2, 100, 150, 100, 200, 200, Some(1), 1), // 移动
            win(3, 100, 300, 300, 100, 100, Some(1), 2), // 新增
        ];
        let old = compose_tree(&old_windows, WindowId(1), TreePolicy::default()).unwrap();
        let new = compose_tree(&new_windows, WindowId(1), TreePolicy::default()).unwrap();
        let diff = diff_tree(&old, &new);
        assert_eq!(diff.added, vec![WindowId(3)]);
        assert!(diff.removed.is_empty());
        assert_eq!(diff.moved, vec![WindowId(2)]);
    }

    #[test]
    fn popup_menu_with_owner_is_included() {
        // 设计 §4.1：下拉菜单通常是 popup 且无 caption，需纳入窗口树
        let mut menu = win(2, 100, 300, 150, 200, 30, Some(1), 0);
        menu.popup = true;
        let windows = vec![win(1, 100, 100, 100, 800, 600, None, 5), menu];
        let tree = compose_tree(&windows, WindowId(1), TreePolicy::default()).unwrap();
        assert_eq!(tree.members.len(), 2);
        assert!(tree.members[0].popup, "popup 必须排在主窗口前（z 更小）");
    }

    #[test]
    fn canvas_click_feeds_f8_input_chain() {
        // F10 画布点击 → 命中对话框 → 客户区归一化 → F8 input_to_sendinput
        use kvm_mapping::{to_sendinput, AppInput};
        let desktop = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let windows = vec![
            win(1, 100, 100, 100, 800, 600, None, 5),
            win(2, 100, 200, 200, 400, 300, Some(1), 1),
        ];
        let tree = compose_tree(&windows, WindowId(1), TreePolicy::default()).unwrap();
        // 画布 bounds=(100,100,800,600)；点屏幕(400,350) → 画布归一化(0.375, 0.4167)
        let nx = (400.0 - 100.0) / 800.0;
        let ny = (350.0 - 100.0) / 600.0;
        let (id, wx, wy, hx, hy) = canvas_to_client(&tree, nx, ny).unwrap();
        assert_eq!(id, WindowId(2));
        assert_eq!((hx, hy), (400, 350));
        let input = AppInput {
            window_id: id,
            nx: wx,
            ny: wy,
            buttons: 1,
            keys: vec![],
            seq: 7,
        };
        let dlg = windows.iter().find(|w| w.info.id == id).unwrap();
        let normalized = crate::input_to_sendinput(&dlg.info, desktop, &input).unwrap();
        assert_eq!(
            normalized,
            to_sendinput(desktop, 400, 350),
            "F10 输出必须能直接喂给 F8"
        );
    }

    #[test]
    fn owner_reaches_root_handles_dangling_and_cycle() {
        let windows = [
            win(1, 100, 0, 0, 800, 600, None, 0),
            win(2, 100, 0, 0, 10, 10, Some(1), 1),
            win(3, 100, 0, 0, 10, 10, Some(99), 2), // 悬空 owner
            win(4, 100, 0, 0, 10, 10, Some(5), 3),
            win(5, 100, 0, 0, 10, 10, Some(4), 4),
        ];
        let by_id: HashMap<WindowId, &TreeWindow> =
            windows.iter().map(|w| (w.info.id, w)).collect();
        assert!(owner_reaches_root(&windows[1], &by_id, WindowId(1)));
        assert!(!owner_reaches_root(&windows[2], &by_id, WindowId(1)));
        assert!(!owner_reaches_root(&windows[3], &by_id, WindowId(1)));
    }
}
