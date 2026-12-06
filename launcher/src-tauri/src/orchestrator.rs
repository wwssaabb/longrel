//! G3 进程编排：纯逻辑层，不依赖 Tauri，便于单元测试。
//!
//! 职责：
//! 1. `build_launch_plan` 把 `AppConfig` 翻译成有序的三进程启动计划（配置生效的关键接缝）。
//! 2. `build_rustdesk_direct_toml` 生成直连配置片段——**如实标注 C17 实测结论：写 toml
//!    在部分机器不可靠，最终需在 RustDesk GUI 手动打开「启用直接 IP 访问」开关**。
//! 3. `build_firewall_plan` 生成幂等的 netsh 命令（先 query 再 add）。
//!
//! 真实进程启停、崩溃重启在 `supervisor` 子模块；本文件只产出"要做什么"的数据。

use crate::config::AppConfig;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// 三个被编排组件。顺序即启动顺序：bridge 先监听，deskflow 再起热键，最后 RustDesk 连画面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Component {
    Bridge,
    Deskflow,
    Rustdesk,
}

impl Component {
    pub fn exe_name(&self) -> &'static str {
        match self {
            Component::Bridge => "kvm-bridge.exe",
            Component::Deskflow => "deskflow-core.exe",
            Component::Rustdesk => "rustdesk.exe",
        }
    }
}

/// 单个进程的启动规格。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProcessSpec {
    pub component: Component,
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// 直连访问的生成选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectAccess {
    Enabled { port: u16 },
    Disabled,
}

/// 防火墙命令（先查后加，保证幂等）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirewallCommand {
    Query { port: u16, rule: String },
    Add { port: u16, rule: String },
}

impl FirewallCommand {
    /// 渲染为可在 cmd 执行的 netsh 文本。仅生成字符串，不执行——执行在 supervisor。
    pub fn render(&self) -> String {
        match self {
            FirewallCommand::Query { rule, .. } => format!(
                "netsh advfirewall firewall show rule name=\"{}\"",
                rule
            ),
            FirewallCommand::Add { port, rule } => format!(
                "netsh advfirewall firewall add rule name=\"{}\" dir=in action=allow protocol=TCP localport={}",
                rule, port
            )
            .into(),
        }
    }
}

/// 启动计划：配置驱动的完整产物，前端 dry-run 预览与真实执行共用同一结构。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LaunchPlan {
    /// 有序进程列表。
    pub processes: Vec<ProcessSpec>,
    /// 角色快照（回显给 UI）。
    pub role: String,
    /// 热键快照（回显给 UI，G9 接 deskflow settings）。
    pub hotkeys: BTreeMap<String, String>,
    /// 座位上限快照（供 bridge 消费）。
    pub seat_limit: usize,
    /// 计划是否可执行（控制端缺对端地址时为 false）。
    pub ready: bool,
    /// 阻塞原因（ready=false 时非空）。
    pub blockers: Vec<String>,
    /// 已知限制与人工步骤提示（C17 直连开关）。
    pub warnings: Vec<String>,
}

/// 从配置构建启动计划。安装目录决定三个 exe 的绝对路径。
pub fn build_launch_plan(config: &AppConfig, install_dir: PathBuf) -> LaunchPlan {
    let controlled = config.role == "controlled";
    let peer = config.peer_address.trim();

    let mut blockers = Vec::new();
    if !controlled && peer.is_empty() {
        blockers.push("控制端必须先填写对端地址".to_string());
    }

    let bridge = ProcessSpec {
        component: Component::Bridge,
        program: install_dir.join(Component::Bridge.exe_name()),
        args: vec![],
    };
    let deskflow = ProcessSpec {
        component: Component::Deskflow,
        program: install_dir.join(Component::Deskflow.exe_name()),
        // deskflow-core 的 coremode 是位置参数：server / client [host]
        args: if controlled {
            vec!["server".to_string()]
        } else {
            vec!["client".to_string(), peer.to_string()]
        },
    };
    let rustdesk = ProcessSpec {
        component: Component::Rustdesk,
        program: install_dir.join(Component::Rustdesk.exe_name()),
        // 被控端不主动 connect；控制端带 --connect 直连地址:端口
        args: if controlled {
            vec![]
        } else {
            vec!["--connect".to_string(), format!("{}:21118", peer)]
        },
    };

    LaunchPlan {
        processes: vec![bridge, deskflow, rustdesk],
        role: config.role.clone(),
        hotkeys: config.hotkeys.clone(),
        seat_limit: config.seat_limit,
        ready: blockers.is_empty(),
        blockers,
        warnings: vec![
            "C17 实测：RustDesk 直连监听在部分机器写配置无效，若连接失败请在 RustDesk GUI「设置→安全→启用直接 IP 访问」手动打开（端口 21118）。"
                .to_string(),
        ],
    }
}

/// 生成写入 RustDesk2.toml 的直连片段（追加到 [options]）。
/// Disabled 返回空串——调用方据此跳过写入。
pub fn build_rustdesk_direct_toml(access: DirectAccess) -> String {
    match access {
        DirectAccess::Enabled { port } => format!(
            "\n[options]\ndirect-server='Y'\ndirect-access-port='{}'\n",
            port
        ),
        DirectAccess::Disabled => String::new(),
    }
}

/// 生成防火墙幂等命令序列：先 show 再 add。
pub fn build_firewall_plan(port: u16, rule: &str) -> Vec<FirewallCommand> {
    vec![
        FirewallCommand::Query { port, rule: rule.to_string() },
        FirewallCommand::Add { port, rule: rule.to_string() },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_names_match_managed_processes() {
        assert_eq!(crate::managed_processes(), &["bridge", "deskflow", "rustdesk"]);
        assert_eq!(Component::Bridge.exe_name(), "kvm-bridge.exe");
        assert_eq!(Component::Deskflow.exe_name(), "deskflow-core.exe");
        assert_eq!(Component::Rustdesk.exe_name(), "rustdesk.exe");
    }

    #[test]
    fn firewall_render_escapes_rule_name() {
        let steps = build_firewall_plan(21118, "Longrel KVM");
        assert!(steps[0].render().contains("\"Longrel KVM\""));
        assert!(steps[1].render().contains("\"Longrel KVM\""));
    }
}
