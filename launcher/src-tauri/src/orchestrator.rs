//! G3 进程编排：纯逻辑层，不依赖 Tauri，便于单元测试。
//!
//! 职责：
//! 1. `build_launch_plan` 把 `AppConfig` 翻译成有序的三进程启动计划（配置生效的关键接缝）。
//! 2. `build_rustdesk_direct_toml` 生成直连配置片段（历史 API，保留兼容）；
//!    2026-12-08 实测推翻 C17 旧结论：启动前写 toml + `--server` 模式即可稳定监听 21118，
//!    实际写入由 `rustdesk_config::ensure_direct_access` 完成（见 main.rs 启动前准备）。
//! 3. `build_firewall_plan` 生成幂等的 netsh 命令（先 query 再 add）。
//!
//! 真实进程启停、崩溃重启在 `supervisor` 子模块；本文件只产出"要做什么"的数据。

use crate::config::AppConfig;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    /// 额外注入的环境变量（如 bridge 的画质档位 `LONGREL_IMAGE_QUALITY`）。
    /// 由计划层生成、supervisor 原样注入，spawn 时不再回读磁盘配置。
    pub env: Vec<(String, String)>,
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
            ),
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

/// 解析 `reg query ... /v Name` 的输出，取 InstallLocation / DisplayIcon 的路径值。
/// 纯函数，测试用模拟输出；只认这两个键名，避免把 DisplayName 当成路径。
pub fn parse_reg_value(output: &str) -> Option<String> {
    for line in output.lines() {
        let upper = line.to_ascii_uppercase();
        if !upper.contains("INSTALLLOCATION") && !upper.contains("DISPLAYICON") {
            continue;
        }
        for (token, len) in [("REG_EXPAND_SZ", 13usize), ("REG_SZ", 6usize)] {
            if let Some(pos) = upper.find(token) {
                let value = line[pos + len..].trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// 收集 RustDesk 可能的安装目录。环境变量 + 注册表卸载项；无新依赖，
/// 注册表用系统自带 reg.exe 查询。非 Windows 只返回环境变量候选。
pub fn collect_rustdesk_locations() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(value) = std::env::var_os(var) {
            let base = PathBuf::from(value);
            dirs.push(base.join("RustDesk"));
            if var == "LOCALAPPDATA" {
                dirs.push(base.join("Programs").join("RustDesk"));
            }
        }
    }
    #[cfg(windows)]
    {
        for hive in ["HKLM", "HKCU"] {
            for value in ["InstallLocation", "DisplayIcon"] {
                if let Some(raw) = reg_query_rustdesk(hive, value) {
                    let path = PathBuf::from(raw);
                    // DisplayIcon 可能直接指向 exe，取其父目录
                    let dir = if path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("exe"))
                        .unwrap_or(false)
                    {
                        path.parent().unwrap_or(&path).to_path_buf()
                    } else {
                        path
                    };
                    if !dirs.contains(&dir) {
                        dirs.push(dir);
                    }
                }
            }
        }
    }
    dirs
}

#[cfg(windows)]
fn reg_query_rustdesk(hive: &str, value: &str) -> Option<String> {
    let key = format!(
        r"{}\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\RustDesk",
        hive
    );
    let output = std::process::Command::new("reg")
        .args(["query", &key, "/v", value])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_reg_value(&String::from_utf8_lossy(&output.stdout))
}

/// 解析 rustdesk.exe 的真实路径：安装根目录优先（开发/绿色部署），
/// 再依次尝试 MSI 场景下 RustDesk 的系统安装位置。全找不到时回退根目录，
/// 由计划加 warning 提示，而不是等 spawn 才报"系统找不到指定的文件"。
pub fn resolve_rustdesk_path(install_dir: &Path, extra_dirs: &[PathBuf]) -> PathBuf {
    let exe_name = Component::Rustdesk.exe_name();
    // 自包含优先：包内 rustdesk/ 子目录（免安装包布局，解压即用，不依赖系统安装）
    let bundled = install_dir.join("rustdesk").join(exe_name);
    if bundled.is_file() {
        return bundled;
    }
    let fallback = install_dir.join(exe_name);
    if fallback.is_file() {
        return fallback;
    }
    for dir in extra_dirs {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    fallback
}

/// P1-18 配套：用户自定义的 RustDesk 安装路径优先。
/// `config.rustdesk_path` 非空且该路径下存在 rustdesk.exe 时直接采用——
/// 用户可把 RustDesk 装到任意盘符/目录（D 盘绿色版等），launcher 按配置找，
/// 更新时可写性检测也针对该路径，不再受 Program Files 权限限制。
/// 配置为空或路径不存在时回退到 `resolve_rustdesk_path` 的默认搜索链。
pub fn resolve_rustdesk_path_with_config(
    config: &AppConfig,
    install_dir: &Path,
    extra_dirs: &[PathBuf],
) -> PathBuf {
    let exe_name = Component::Rustdesk.exe_name();
    let custom = PathBuf::from(&config.rustdesk_path);
    if !config.rustdesk_path.trim().is_empty() {
        let candidate = custom.join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
        // 配置了但找不到：回退默认链，并记 warning 由调用方提示。
    }
    resolve_rustdesk_path(install_dir, extra_dirs)
}

/// 从配置构建启动计划。安装目录决定三个 exe 的绝对路径。
/// RustDesk 仍按根目录处理——生产环境请用 `build_launch_plan_with_rustdesk`
/// 传入 `resolve_rustdesk_path` 的结果，以兼容 MSI 静默安装布局。
pub fn build_launch_plan(config: &AppConfig, install_dir: PathBuf) -> LaunchPlan {
    let rustdesk_path = install_dir.join(Component::Rustdesk.exe_name());
    build_launch_plan_with_rustdesk(config, install_dir, rustdesk_path)
}

/// 可指定 RustDesk 真实路径的计划构建（G9：MSI 安装后从系统位置解析）。
pub fn build_launch_plan_with_rustdesk(
    config: &AppConfig,
    install_dir: PathBuf,
    rustdesk_path: PathBuf,
) -> LaunchPlan {
    let controlled = config.role == "controlled";
    let peer = config.peer_address.trim();

    let mut blockers = Vec::new();
    if !controlled && peer.is_empty() {
        blockers.push("控制端必须先填写对端地址".to_string());
    }

    // 跨机 LAN 三口：仅被控端显式开启时监听，控制端永远只主动连对端。
    // 参数拼写须与 bridge::seats::parse_argv 保持一致。
    // P1-1：配置了配对码时一并传给 bridge，三口对非回环对端强制握手。
    let bridge_args = if controlled && config.lan_control {
        let mut args = vec![
            "--control-lan".to_string(),
            "--frame-lan".to_string(),
            "--render-lan".to_string(),
        ];
        let token = config.auth_token.trim();
        if !token.is_empty() {
            args.push("--auth-token".to_string());
            args.push(token.to_string());
        }
        args
    } else {
        vec![]
    };
    let bridge = ProcessSpec {
        component: Component::Bridge,
        program: install_dir.join(Component::Bridge.exe_name()),
        args: bridge_args,
        // N-4 接线闭环：画质档位由计划传入，bridge 采集端读 LONGREL_IMAGE_QUALITY。
        env: vec![(
            "LONGREL_IMAGE_QUALITY".to_string(),
            config.image_quality.clone(),
        )],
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
        env: Vec::new(),
    };
    let rustdesk = ProcessSpec {
        component: Component::Rustdesk,
        program: rustdesk_path,
        // 被控端用 --server 无窗口模式监听（直连配置由 prepare_runtime_files
        // 在启动前写入 RustDesk2.toml）。
        // 控制端自动连接：launcher 已知对端 IP，直接 --connect <IP>:21118，
        // 用户点「打开远程桌面」即连上，无需再在 RustDesk 界面手动输地址。
        // 换目标只需改设置页地址后重启，launcher 自动用新地址连接。
        args: if controlled {
            vec!["--server".to_string()]
        } else if !peer.is_empty() {
            vec!["--connect".to_string(), format!("{}:21118", peer)]
        } else {
            vec![]
        },
        env: Vec::new(),
    };

    // 仅画面通道模式下不启动 Deskflow/RustDesk，相关告警（C17、缺文件）也就无意义，
    // 只保留一条说清降级范围的说明，避免满屏无关橙字。
    let mut warnings = Vec::new();
    if config.mapping_only {
        warnings.push(
            "仅画面通道：只启动 kvm-bridge，不启动 Deskflow/RustDesk —— 应用映射可用，整屏键鼠不可用。"
                .to_string(),
        );
    } else {
        warnings.push(
            "整屏远程：被控端已自动开启 RustDesk 直连（21118）；控制端点「打开远程桌面」后会打开 RustDesk 窗口，在界面输入「对端IP:21118」连接，换目标直接改地址即可，只输 IP 会走 21116 失败。"
                .to_string(),
        );
        if !rustdesk.program.is_file() {
            warnings.push(
                "未找到 RustDesk：请重新安装 Longrel（会静默安装 RustDesk），或手动安装 RustDesk 1.5.3。"
                    .to_string(),
            );
        }
        if !deskflow.program.is_file() {
            warnings.push(format!(
                "未找到 Deskflow 核心：{} 不存在，整屏键鼠通道不会启动（应用映射仍可用）。",
                deskflow.program.display()
            ));
        }
    }

    // 仅画面通道：三选一，只要 bridge。
    let processes = if config.mapping_only {
        vec![bridge]
    } else {
        vec![bridge, deskflow, rustdesk]
    };

    LaunchPlan {
        processes,
        role: config.role.clone(),
        hotkeys: config.hotkeys.clone(),
        seat_limit: config.seat_limit,
        ready: blockers.is_empty(),
        blockers,
        warnings,
    }
}

/// G7：在启动计划里注入两份运行时文件路径。
///
/// - `deskflow_config`：仅被控端（server 模式）需要，写热键 INI；
/// - `seats_file`：bridge 启动参数 `--seats`，恢复座位表绑定。
///
/// 两个参数都可选，旧调用方（`build_launch_plan*`）行为保持不变。
pub fn build_launch_plan_with_runtime_paths(
    config: &AppConfig,
    install_dir: PathBuf,
    rustdesk_path: PathBuf,
    deskflow_config: Option<PathBuf>,
    seats_file: Option<PathBuf>,
) -> LaunchPlan {
    let mut plan = build_launch_plan_with_rustdesk(config, install_dir, rustdesk_path);

    if let Some(path) = seats_file {
        if let Some(bridge) = plan
            .processes
            .iter_mut()
            .find(|p| p.component == Component::Bridge)
        {
            // 追加而非覆盖：build_launch_plan 可能已按被控端 LAN 配置注入
            // --control-lan/--frame-lan/--render-lan，覆盖会把跨机参数丢掉。
            bridge.args.push("--seats".to_string());
            bridge.args.push(path.to_string_lossy().into_owned());
        }
    }

    if let Some(path) = deskflow_config {
        if config.role == "controlled" {
            if let Some(deskflow) = plan
                .processes
                .iter_mut()
                .find(|p| p.component == Component::Deskflow)
            {
                // vendor/deskflow 的 CoreArgs::configOption 是 {"s", "settings"}，
                // 不认 --config；传错会回退到 ProgramData 默认配置并直接 FATAL。
                deskflow.args.push("--settings".to_string());
                deskflow.args.push(path.to_string_lossy().into_owned());
            }
        }
    }

    plan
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
        FirewallCommand::Query {
            port,
            rule: rule.to_string(),
        },
        FirewallCommand::Add {
            port,
            rule: rule.to_string(),
        },
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use super::*;

    #[test]
    fn exe_names_match_managed_processes() {
        assert_eq!(
            crate::managed_processes(),
            &["bridge", "deskflow", "rustdesk"]
        );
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

    #[test]
    fn mapping_only_plan_keeps_bridge_alone() {
        let mut c = AppConfig::default();
        c.role = "controller".into();
        c.peer_address = "127.0.0.1".into();
        c.mapping_only = true;
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));

        assert_eq!(plan.processes.len(), 1, "仅画面通道只该有一个进程");
        assert_eq!(plan.processes[0].component, Component::Bridge);
        assert!(plan.ready);
        // 降级范围要写在警告里，不能靠用户猜
        assert!(plan.warnings.iter().any(|w| w.contains("仅画面通道")));
        // 没起 RustDesk/Deskflow 就不该再报它们的缺失
        assert!(!plan.warnings.iter().any(|w| w.contains("C17")));
        assert!(!plan.warnings.iter().any(|w| w.contains("未找到 Deskflow")));
    }

    #[test]
    fn default_plan_still_lists_three_components() {
        let mut c = AppConfig::default();
        c.role = "controller".into();
        c.peer_address = "192.168.1.20".into();
        assert!(!c.mapping_only);
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        assert_eq!(plan.processes.len(), 3);
    }

    fn bridge_args(plan: &LaunchPlan) -> &[String] {
        &plan
            .processes
            .iter()
            .find(|p| p.component == Component::Bridge)
            .unwrap()
            .args
    }

    fn rustdesk_args(plan: &LaunchPlan) -> &[String] {
        &plan
            .processes
            .iter()
            .find(|p| p.component == Component::Rustdesk)
            .unwrap()
            .args
    }

    fn deskflow_args(plan: &LaunchPlan) -> &[String] {
        &plan
            .processes
            .iter()
            .find(|p| p.component == Component::Deskflow)
            .unwrap()
            .args
    }

    #[test]
    fn controlled_deskflow_uses_settings_flag() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        let plan = build_launch_plan_with_runtime_paths(
            &c,
            PathBuf::from("C:\\Longrel"),
            PathBuf::from("C:\\Longrel\\rustdesk.exe"),
            Some(PathBuf::from(
                "C:\\AppData\\Longrel\\deskflow\\longrel.conf",
            )),
            None,
        );
        assert_eq!(
            deskflow_args(&plan),
            &[
                "server",
                "--settings",
                "C:\\AppData\\Longrel\\deskflow\\longrel.conf"
            ],
            "deskflow-core 只认 --settings/-s，--config 会被判为 Unknown option"
        );
    }

    #[test]
    fn controlled_rustdesk_uses_headless_server_mode() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        assert_eq!(
            rustdesk_args(&plan),
            &["--server"],
            "被控端必须无窗口监听，直连配置在启动前写入"
        );
    }

    #[test]
    fn controller_rustdesk_auto_connects_to_peer() {
        let mut c = AppConfig::default();
        c.role = "controller".into();
        c.peer_address = "192.168.0.6".into();
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        // 控制端自动 --connect：launcher 已知对端地址，用户点按钮即连上，
        // 不需要在 RustDesk 界面手动输入「IP:21118」。
        let args = rustdesk_args(&plan);
        assert_eq!(
            args,
            vec!["--connect".to_string(), "192.168.0.6:21118".to_string()]
        );
    }

    #[test]
    fn controller_without_peer_opens_plain_gui() {
        let mut c = AppConfig::default();
        c.role = "controller".into();
        c.peer_address = String::new();
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        // 没填对端地址时不能瞎连：只打开 GUI 等用户补配置。
        assert!(rustdesk_args(&plan).is_empty(), "空地址不应带 --connect");
    }

    #[test]
    fn controlled_with_lan_control_gets_all_three_lan_flags() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        c.lan_control = true;
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        assert_eq!(
            bridge_args(&plan),
            &["--control-lan", "--frame-lan", "--render-lan"]
        );
    }

    #[test]
    fn controlled_without_lan_control_keeps_bridge_args_empty() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        assert!(!c.lan_control, "默认值必须是安全侧 false");
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        assert!(bridge_args(&plan).is_empty());
    }

    #[test]
    fn controller_never_listens_even_with_lan_control_true() {
        let mut c = AppConfig::default();
        c.role = "controller".into();
        c.peer_address = "192.168.0.6".into();
        c.lan_control = true;
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        assert!(bridge_args(&plan).is_empty(), "控制端只主动连对端，不监听");
    }

    #[test]
    fn runtime_seats_argument_does_not_drop_lan_flags() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        c.lan_control = true;
        let plan = build_launch_plan_with_runtime_paths(
            &c,
            PathBuf::from("C:\\Longrel"),
            PathBuf::from("C:\\Longrel\\rustdesk.exe"),
            None,
            Some(PathBuf::from("C:\\Longrel\\seats.json")),
        );
        assert_eq!(
            bridge_args(&plan),
            &[
                "--control-lan",
                "--frame-lan",
                "--render-lan",
                "--seats",
                "C:\\Longrel\\seats.json"
            ]
        );
    }

    #[test]
    fn controlled_lan_with_auth_token_passes_token_to_bridge() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        c.lan_control = true;
        c.auth_token = "abcdef123456".into();
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        assert_eq!(
            bridge_args(&plan),
            &[
                "--control-lan",
                "--frame-lan",
                "--render-lan",
                "--auth-token",
                "abcdef123456"
            ]
        );
    }

    #[test]
    fn token_is_trimmed_and_omitted_when_blank() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        c.lan_control = true;
        c.auth_token = "   ".into();
        let plan = build_launch_plan(&c, PathBuf::from("C:\\Longrel"));
        assert_eq!(
            bridge_args(&plan),
            &["--control-lan", "--frame-lan", "--render-lan"]
        );
    }
}
