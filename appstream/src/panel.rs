//! B 机应用面板的数据层（F16 + R-APP-1/2/3，纯逻辑）。
//!
//! UI 文案以 ui/STATES.md 为唯一来源；本模块只做数据结构与状态决策：
//! - 对端选择器：按 seat 列出所有对端（编号·名字·地址·状态）
//! - 挂载归属 (dev,id)：单次只挂一个窗口，挂新的替换当前
//! - 跨端「切过去」提示：挂载属于别的对端时提示，用户手动切（决策④）
//! - 同名窗口 PID 消歧（复用 filter::display_label）

use kvm_mapping::{WindowId, WindowInfo};
use serde::{Deserialize, Serialize};

use crate::filter::display_label;

/// 对端（座位）摘要，供面板顶部选择器渲染。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerSummary {
    pub seat: u8,
    pub name: String,
    pub address: String,
    pub connected: bool,
}

/// 挂载归属：设备 ID + 窗口 ID。设备 ID 为自生成 GUID（决策②）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountBinding {
    pub device_id: String,
    pub window_id: WindowId,
}

/// 面板状态：当前选中的对端、窗口清单、唯一挂载。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PanelState {
    pub selected_seat: u8,
    pub windows: Vec<WindowInfo>,
    pub mounted: Option<MountBinding>,
    /// 当前控制端自身的设备 ID（判断「切过去」用）。
    pub local_device_id: String,
}

impl PanelState {
    pub fn new(local_device_id: String) -> Self {
        Self {
            selected_seat: 0,
            windows: Vec::new(),
            mounted: None,
            local_device_id,
        }
    }

    /// 切换对端：更新选中座位与窗口清单（清单随之变化，R-APP-1）。
    pub fn select_peer(&mut self, seat: u8, windows: Vec<WindowInfo>) {
        self.selected_seat = seat;
        self.windows = windows;
    }

    /// 挂载窗口：绑定 (选中对端的设备, window_id)，挂新的替换当前（R-APP-2）。
    /// `device_id` 为当前选中对端的设备标识。
    pub fn mount(&mut self, device_id: String, window_id: WindowId) -> Option<MountBinding> {
        let binding = MountBinding {
            device_id,
            window_id,
        };
        self.mounted = Some(binding.clone());
        Some(binding)
    }

    /// 取消挂载（R-APP-3 的确认由 UI 层做；这里只执行状态清除）。
    pub fn unmount(&mut self) -> bool {
        if self.mounted.is_none() {
            return false;
        }
        self.mounted = None;
        true
    }

    /// 跨端「切过去」提示：挂载属于别的对端时返回其 device_id。
    /// 注意：只提示，不自动切（决策④——用户明确控制）。
    pub fn switch_hint(&self) -> Option<&str> {
        match &self.mounted {
            Some(b) if b.device_id != self.local_device_id => Some(&b.device_id),
            _ => None,
        }
    }

    /// 面板窗口标签：同名窗口用 (PID n) 消歧（R-APP-2 用户可见文案）。
    pub fn labels(&self) -> Vec<String> {
        let mut titles: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for w in &self.windows {
            *titles.entry(w.title.as_str()).or_insert(0) += 1;
        }
        self.windows
            .iter()
            .map(|w| display_label(w, titles.get(w.title.as_str()).copied().unwrap_or(0) > 1))
            .collect()
    }
}

/// 对端选择器渲染：座位按编号排序，本机（0）在前。
pub fn sort_peers(mut peers: Vec<PeerSummary>) -> Vec<PeerSummary> {
    peers.sort_by_key(|p| p.seat);
    peers
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvm_mapping::Rect;

    fn win(id: u64, title: &str, pid: u32) -> WindowInfo {
        WindowInfo {
            id: WindowId(id),
            title: title.into(),
            pid,
            rect: Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            dpi: 96,
        }
    }

    #[test]
    fn select_peer_changes_window_list() {
        let mut p = PanelState::new("local-guid".into());
        p.select_peer(1, vec![win(1, "A机记事本", 1)]);
        assert_eq!(p.selected_seat, 1);
        assert_eq!(p.windows.len(), 1);
        p.select_peer(2, vec![win(2, "B机计算器", 2), win(3, "B机表格", 3)]);
        assert_eq!(p.selected_seat, 2);
        assert_eq!(p.windows.len(), 2);
    }

    #[test]
    fn mount_replaces_previous_binding() {
        let mut p = PanelState::new("local-guid".into());
        p.mount("dev-A".into(), WindowId(1));
        p.mount("dev-B".into(), WindowId(2));
        let b = p.mounted.unwrap();
        assert_eq!(b.device_id, "dev-B");
        assert_eq!(b.window_id, WindowId(2));
    }

    #[test]
    fn switch_hint_only_for_remote_mount() {
        let mut p = PanelState::new("local-guid".into());
        p.mount("local-guid".into(), WindowId(1));
        assert_eq!(p.switch_hint(), None);
        p.mount("dev-X".into(), WindowId(2));
        assert_eq!(p.switch_hint(), Some("dev-X"));
    }

    #[test]
    fn unmount_clears_binding() {
        let mut p = PanelState::new("local".into());
        assert!(!p.unmount());
        p.mount("dev".into(), WindowId(1));
        assert!(p.unmount());
        assert_eq!(p.mounted, None);
    }

    #[test]
    fn duplicate_titles_get_pid_disambiguation() {
        let mut p = PanelState::new("local".into());
        p.select_peer(
            1,
            vec![
                win(1, "无标题", 1234),
                win(2, "无标题", 5678),
                win(3, "计算器", 9),
            ],
        );
        let labels = p.labels();
        assert_eq!(labels[0], "无标题 (PID 1234)");
        assert_eq!(labels[1], "无标题 (PID 5678)");
        assert_eq!(labels[2], "计算器");
    }

    #[test]
    fn peers_sorted_by_seat() {
        let peers = vec![
            PeerSummary {
                seat: 2,
                name: "B".into(),
                address: "192.168.1.2".into(),
                connected: true,
            },
            PeerSummary {
                seat: 0,
                name: "本机".into(),
                address: "127.0.0.1".into(),
                connected: true,
            },
            PeerSummary {
                seat: 1,
                name: "A".into(),
                address: "192.168.1.1".into(),
                connected: false,
            },
        ];
        let out = sort_peers(peers);
        assert_eq!(
            out.iter().map(|p| p.seat).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }
}
