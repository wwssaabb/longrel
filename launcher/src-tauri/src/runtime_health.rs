//! 运行时健康自检与分级降级：纯逻辑层，不依赖 Tauri。
//!
//! 四项健壮性专项的公共底座：
//! 1. 启动前预检 —— `preflight` 检查关键端口是否被外来进程占用；
//! 2. 启动后自检 —— `check_ports` 真验证端口已在监听，不是"spawn 成功就算成功"；
//! 3. 看门狗补盲 —— `missing_components` 找出计划内但未运行的组件，供补拉；
//! 4. 分级降级 —— `feature_status` 把技术状态翻译成用户能懂的"哪个功能不可用、为什么"。
//!
//! 端口探测通过 `PortProbe` trait 注入，测试全程零网络、不碰真实端口。

use crate::orchestrator::{Component, LaunchPlan};
use serde::Serialize;
use std::time::Duration;

/// 端口探测能力。生产实现查系统监听表（Windows）或真实 TCP 连接（其它平台），
/// 测试用假实现。
pub trait PortProbe {
    /// 端口是否有进程在监听。
    fn is_listening(&self, port: u16) -> bool;
}

/// Windows：用 `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_LISTENER)` 查 IPv4 + IPv6 监听表，
/// 返回 (本地端口, 占用进程 PID)。这是一次只读系统调用，不建立连接、不起子进程。
/// 两个地址族都查：双栈监听可能只出现在 IPv6 表里，只查 v4 会误报未监听。
#[cfg(windows)]
fn tcp_listeners() -> Vec<(u16, u32)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    let mut out = Vec::new();
    unsafe {
        // IPv4
        let af = AF_INET as u32;
        let mut size: u32 = 0;
        // 第一次调用只为取所需缓冲区大小（返回 ERROR_INSUFFICIENT_BUFFER）。
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            af,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        if size > 0 {
            // Vec<u32> 保证 4 字节对齐，与 MIB_TCPTABLE_OWNER_PID 的要求一致。
            let mut buf: Vec<u32> = vec![0; size as usize / 4 + 1];
            let ret = GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut size,
                0,
                af,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            );
            if ret == 0 {
                let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
                // dwNumEntries 来自系统，仍按缓冲区大小夹一层，防止越界读。
                let max_rows =
                    (size as usize).saturating_sub(4) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
                let count = (table.dwNumEntries as usize).min(max_rows);
                let rows = std::slice::from_raw_parts(table.table.as_ptr(), count);
                out.extend(
                    rows.iter()
                        // dwLocalPort 低 16 位是网络字节序。
                        .map(|r| (u16::from_be(r.dwLocalPort as u16), r.dwOwningPid)),
                );
            }
        }
        // IPv6
        let af = AF_INET6 as u32;
        let mut size: u32 = 0;
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            af,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        if size > 0 {
            let mut buf: Vec<u32> = vec![0; size as usize / 4 + 1];
            let ret = GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut size,
                0,
                af,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            );
            if ret == 0 {
                let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
                let max_rows = (size as usize).saturating_sub(4)
                    / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
                let count = (table.dwNumEntries as usize).min(max_rows);
                let rows = std::slice::from_raw_parts(table.table.as_ptr(), count);
                out.extend(
                    rows.iter()
                        .map(|r| (u16::from_be(r.dwLocalPort as u16), r.dwOwningPid)),
                );
            }
        }
    }
    out
}

/// Windows：按 PID 取进程可执行文件名（仅查询权限，不需要 PROCESS_VM_READ）。
#[cfg(windows)]
fn process_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
    }
}

/// 真实端口探测器。
///
/// - Windows：查监听表（不建立连接，不会在服务端留会话/订阅槽位，也不会因
///   本机回环被防火墙/策略拦截而误报未监听）；
/// - 其它平台：保持原来的 127.0.0.1 短超时 TCP 连接。
pub struct TcpPortProbe {
    timeout: Duration,
}

impl TcpPortProbe {
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl Default for TcpPortProbe {
    fn default() -> Self {
        Self::new(Duration::from_millis(250))
    }
}

impl PortProbe for TcpPortProbe {
    fn is_listening(&self, port: u16) -> bool {
        #[cfg(windows)]
        {
            // 查表是即时的，不需要连接超时；字段保留以兼容构造接口。
            let _ = self.timeout;
            tcp_listeners().iter().any(|(p, _)| *p == port)
        }
        #[cfg(not(windows))]
        {
            use std::net::{Shutdown, TcpStream, ToSocketAddrs};
            let addr = ("127.0.0.1", port);
            let sockaddr = match addr.to_socket_addrs() {
                Ok(mut addrs) => match addrs.next() {
                    Some(a) => a,
                    None => return false,
                },
                Err(_) => return false,
            };
            match TcpStream::connect_timeout(&sockaddr, self.timeout) {
                // 立刻关闭：探测不应在服务端留会话/订阅槽位（尤其 38119 渲染下行）。
                Ok(stream) => {
                    let _ = stream.shutdown(Shutdown::Both);
                    true
                }
                Err(_) => false,
            }
        }
    }
}

/// 组件期望监听的端口。来自端口语义：bridge 三口 + RustDesk 直连口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExpectedPort {
    pub component: Component,
    pub port: u16,
    /// 用途说明，回显给用户（"控制通道"/"帧上行"/"渲染下行"/"整屏直连"）。
    pub purpose: String,
}

/// 按启动计划推导应该监听的端口清单。纯函数。
///
/// - bridge 出现在计划里 → 38117/38118/38119（无论 LAN 还是回环，本机自检都连 127.0.0.1）；
/// - RustDesk 出现在计划里且为被控端 → 21118（`--server` 监听）；
/// - 控制端 RustDesk 是主动外连，不监听，故不列入。
pub fn expected_ports(plan: &LaunchPlan) -> Vec<ExpectedPort> {
    let mut out = Vec::new();
    let has = |c| plan.processes.iter().any(|p| p.component == c);
    if has(Component::Bridge) {
        out.push(ExpectedPort {
            component: Component::Bridge,
            port: 38117,
            purpose: "应用映射控制通道".into(),
        });
        out.push(ExpectedPort {
            component: Component::Bridge,
            port: 38118,
            purpose: "应用画面上行".into(),
        });
        out.push(ExpectedPort {
            component: Component::Bridge,
            port: 38119,
            purpose: "主控渲染下行".into(),
        });
    }
    if plan.role == "controlled" && has(Component::Rustdesk) {
        out.push(ExpectedPort {
            component: Component::Rustdesk,
            port: 21118,
            purpose: "整屏远程直连".into(),
        });
    }
    out
}

/// 单个端口的检查结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PortCheck {
    pub component: Component,
    pub port: u16,
    pub purpose: String,
    /// 启动前预检：true = 启动前已被占用（冲突）；
    /// 启动后自检：true = 已在监听（正常）。语义见所在报告的阶段说明。
    pub observed: bool,
    /// N-3：冲突端口的占用进程 "name.exe(PID)"（仅预检冲突时填充）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// 启动前预检报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreflightReport {
    /// 期望由我们用、但启动前已被占用（外来进程）的端口。
    pub conflicts: Vec<PortCheck>,
}

impl PreflightReport {
    pub fn is_clean(&self) -> bool {
        self.conflicts.is_empty()
    }

    /// N-3：Windows 下反查冲突端口的占用进程（PID + 进程名），
    /// 让用户知道"被谁占了、怎么关"。查不到保持 None，不阻塞预检。
    /// 2026-12-20：改为查 TCP 监听表 + `QueryFullProcessImageNameW`，
    /// 不再每次预检拉起 netstat/tasklist 两个子进程（GUI 下也不再闪黑框）。
    #[cfg(windows)]
    fn enrich_owners(&mut self) {
        let listeners = tcp_listeners();
        for conflict in self.conflicts.iter_mut() {
            let Some((_, pid)) = listeners.iter().find(|(port, _)| *port == conflict.port) else {
                continue;
            };
            if let Some(name) = process_name(*pid) {
                conflict.owner = Some(format!("{}({})", name, pid));
            }
        }
    }

    #[cfg(not(windows))]
    fn enrich_owners(&mut self) {}

    /// 供 UI 直接展示的一句话。无冲突返回空串。
    pub fn warning_text(&self) -> String {
        if self.conflicts.is_empty() {
            return String::new();
        }
        let parts: Vec<String> = self
            .conflicts
            .iter()
            .map(|c| match &c.owner {
                Some(owner) => format!(
                    "端口 {}（{}）被 {} 占用，可在任务管理器结束它",
                    c.port, c.purpose, owner
                ),
                None => format!("端口 {}（{}）被其它程序占用", c.port, c.purpose),
            })
            .collect();
        format!(
            "启动前发现端口已被其它程序占用：{}。这些功能可能无法启动；请关闭占用程序后重试。",
            parts.join("、")
        )
    }
}

/// 启动前预检：检查我们要用的端口是否已被占。
///
/// `already_running` 是 supervisor 当前已管理的组件：它们的端口是"我们自己占的"，
/// 紧接着的 `supervisor.start` 会先清理再重启，不能误报成"其它程序占用"
/// （用户点「重试启动」时必然遇到）。
/// 外部程序占端口 supervisor 清不掉，才在这里如实告警。
pub fn preflight(
    plan: &LaunchPlan,
    probe: &dyn PortProbe,
    already_running: &[Component],
) -> PreflightReport {
    let conflicts = expected_ports(plan)
        .into_iter()
        .filter(|expected| !already_running.contains(&expected.component))
        .filter(|expected| probe.is_listening(expected.port))
        .map(|expected| PortCheck {
            component: expected.component,
            port: expected.port,
            purpose: expected.purpose,
            observed: true,
            owner: None,
        })
        .collect();
    let mut report = PreflightReport { conflicts };
    report.enrich_owners();
    report
}

/// 启动后自检报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HealthReport {
    /// 每个期望端口的实际监听状态（observed=true 表示在监听）。
    pub ports: Vec<PortCheck>,
    /// 未在监听的组件（去重），供分级降级与看门狗补拉。
    pub not_listening: Vec<Component>,
}

impl HealthReport {
    /// 所有期望端口都在监听。
    pub fn all_listening(&self) -> bool {
        self.not_listening.is_empty()
    }

    /// 供 UI 展示的一句话。
    pub fn summary_text(&self) -> String {
        if self.ports.is_empty() {
            return "当前计划无需监听端口。".into();
        }
        let ok = self.ports.iter().filter(|p| p.observed).count();
        if self.not_listening.is_empty() {
            format!("服务自检通过：{} 个端口均在监听。", ok)
        } else {
            let parts: Vec<String> = self
                .ports
                .iter()
                .filter(|p| !p.observed)
                .map(|p| format!("{}:{}", p.component.exe_name(), p.port))
                .collect();
            format!(
                "服务自检异常：{} 未监听，对应功能可能不可用。",
                parts.join("、")
            )
        }
    }
}

/// 启动后自检：真验证端口在监听，而不是"进程 spawn 成功就算成功"。
pub fn check_ports(plan: &LaunchPlan, probe: &dyn PortProbe) -> HealthReport {
    let ports: Vec<PortCheck> = expected_ports(plan)
        .into_iter()
        .map(|expected| PortCheck {
            component: expected.component,
            port: expected.port,
            purpose: expected.purpose,
            observed: probe.is_listening(expected.port),
            owner: None,
        })
        .collect();
    let mut not_listening: Vec<Component> = ports
        .iter()
        .filter(|p| !p.observed)
        .map(|p| p.component)
        .collect();
    not_listening.dedup();
    HealthReport {
        ports,
        not_listening,
    }
}

/// 计划里列出、但当前没有运行进程句柄的组件。
/// 供看门狗补盲：启动时被跳过（缺文件）或探测失败的组件，文件就位后能被拉起。
pub fn missing_components(plan: &LaunchPlan, running: &[Component]) -> Vec<Component> {
    let mut missing: Vec<Component> = plan
        .processes
        .iter()
        .map(|p| p.component)
        .filter(|c| !running.contains(c))
        .collect();
    // plan 内进程互不重复；保险去重，避免重复告警。
    missing.dedup();
    missing
}

/// 功能可用性等级。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FeatureLevel {
    /// 完全可用。
    Ready,
    /// 降级：核心功能在，但部分能力（如整屏键鼠）不可用。
    Degraded,
    /// 不可用：依赖组件未运行。
    Unavailable,
}

/// 单个功能的可用性。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeatureStatus {
    /// 功能名（"应用映射" / "整屏远程" / "整屏键鼠"）。
    pub name: String,
    pub level: FeatureLevel,
    /// 可直接展示给用户的原因。可用时为空串。
    pub reason: String,
}

/// 完整健康快照（供 UI 一次性拉取）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeHealthView {
    pub features: Vec<FeatureStatus>,
    pub ports: Vec<PortCheck>,
    pub preflight_warning: String,
    /// 计划内但未运行的组件（补拉中/缺文件）。
    pub missing: Vec<Component>,
    /// 运行状态摘要，UI 无需再拼接进程名。
    pub summary: String,
}

/// 把运行状态翻译成用户能懂的功能可用性 —— 分级降级的核心。
///
/// 依赖映射（查证代码）：
/// - 应用映射 = kvm-bridge（38117/38118/38119），缺它则应用映射完全不可用；
/// - 整屏键鼠 = deskflow-core；
/// - 整屏远程 = rustdesk（被控端 --server 监听 21118）。
pub fn feature_status(
    plan: &LaunchPlan,
    running: &[Component],
    health: Option<&HealthReport>,
    skipped: &[String],
) -> Vec<FeatureStatus> {
    let has = |c| plan.processes.iter().any(|p| p.component == c);
    let is_running = |c| running.contains(&c);
    let port_bad = |c| {
        health
            .map(|h| h.ports.iter().any(|p| p.component == c && !p.observed))
            .unwrap_or(false)
    };
    let skip_reason = |name: &str| {
        skipped
            .iter()
            .find(|s| s.contains(name))
            .cloned()
            .unwrap_or_default()
    };

    let mut out = Vec::new();

    // 应用映射：bridge 是唯一依赖。
    out.push(if !has(Component::Bridge) {
        FeatureStatus {
            name: "应用映射".into(),
            level: FeatureLevel::Unavailable,
            reason: "当前模式未启用应用映射。".into(),
        }
    } else if !is_running(Component::Bridge) {
        FeatureStatus {
            name: "应用映射".into(),
            level: FeatureLevel::Unavailable,
            reason: if skip_reason("kvm-bridge.exe").is_empty() {
                "kvm-bridge 未运行，应用映射不可用；可点重试或检查安装。".into()
            } else {
                skip_reason("kvm-bridge.exe")
            },
        }
    } else if port_bad(Component::Bridge) {
        FeatureStatus {
            name: "应用映射".into(),
            level: FeatureLevel::Degraded,
            reason: "kvm-bridge 在运行，但画面端口未全部监听，映射画面可能出不来。".into(),
        }
    } else {
        FeatureStatus {
            name: "应用映射".into(),
            level: FeatureLevel::Ready,
            reason: String::new(),
        }
    });

    // 整屏键鼠：deskflow。
    out.push(if !has(Component::Deskflow) {
        FeatureStatus {
            name: "整屏键鼠".into(),
            level: FeatureLevel::Unavailable,
            reason: "仅画面通道模式未启用整屏键鼠。".into(),
        }
    } else if !is_running(Component::Deskflow) {
        FeatureStatus {
            name: "整屏键鼠".into(),
            level: FeatureLevel::Unavailable,
            reason: if skip_reason("deskflow-core.exe").is_empty() {
                "deskflow-core 未运行，整屏键鼠不可用；应用映射不受影响。".into()
            } else {
                skip_reason("deskflow-core.exe")
            },
        }
    } else {
        FeatureStatus {
            name: "整屏键鼠".into(),
            level: FeatureLevel::Ready,
            reason: String::new(),
        }
    });

    // 整屏远程：rustdesk。被控端额外看 21118 监听。
    out.push(if !has(Component::Rustdesk) {
        FeatureStatus {
            name: "整屏远程".into(),
            level: FeatureLevel::Unavailable,
            reason: "仅画面通道模式未启用整屏远程。".into(),
        }
    } else if !is_running(Component::Rustdesk) {
        FeatureStatus {
            name: "整屏远程".into(),
            level: FeatureLevel::Unavailable,
            reason: if skip_reason("rustdesk.exe").is_empty() {
                "rustdesk 未运行，整屏远程不可用；应用映射不受影响。".into()
            } else {
                skip_reason("rustdesk.exe")
            },
        }
    } else if port_bad(Component::Rustdesk) {
        FeatureStatus {
            name: "整屏远程".into(),
            level: FeatureLevel::Degraded,
            reason: "rustdesk 在运行，但直连口 21118 未监听，对端可能连不上。".into(),
        }
    } else {
        FeatureStatus {
            name: "整屏远程".into(),
            level: FeatureLevel::Ready,
            reason: String::new(),
        }
    });

    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use super::*;
    use crate::config::AppConfig;
    use crate::orchestrator::build_launch_plan;
    use std::path::PathBuf;

    struct FakeProbe {
        listening: Vec<u16>,
    }
    impl PortProbe for FakeProbe {
        fn is_listening(&self, port: u16) -> bool {
            self.listening.contains(&port)
        }
    }

    fn controlled_plan() -> LaunchPlan {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        build_launch_plan(&c, PathBuf::from("C:\\Longrel"))
    }

    fn controller_plan() -> LaunchPlan {
        let mut c = AppConfig::default();
        c.role = "controller".into();
        c.peer_address = "192.168.0.6".into();
        build_launch_plan(&c, PathBuf::from("C:\\Longrel"))
    }

    #[test]
    fn expected_ports_cover_bridge_triple_and_controlled_rustdesk() {
        let ports = expected_ports(&controlled_plan());
        let nums: Vec<u16> = ports.iter().map(|p| p.port).collect();
        assert_eq!(nums, vec![38117, 38118, 38119, 21118]);
    }

    #[test]
    fn controller_rustdesk_does_not_expect_local_port() {
        let ports = expected_ports(&controller_plan());
        let nums: Vec<u16> = ports.iter().map(|p| p.port).collect();
        assert_eq!(
            nums,
            vec![38117, 38118, 38119],
            "控制端 rustdesk 主动外连，不监听"
        );
    }

    #[test]
    fn mapping_only_expects_only_bridge_ports() {
        let mut c = AppConfig::default();
        c.role = "controlled".into();
        c.mapping_only = true;
        let ports = expected_ports(&build_launch_plan(&c, PathBuf::from("C:\\Longrel")));
        assert_eq!(ports.len(), 3);
        assert!(ports.iter().all(|p| p.component == Component::Bridge));
    }

    #[test]
    fn preflight_reports_foreign_port_conflict() {
        let probe = FakeProbe {
            listening: vec![38117],
        };
        let report = preflight(&controlled_plan(), &probe, &[]);
        assert!(!report.is_clean());
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].port, 38117);
        assert!(report.warning_text().contains("38117"));
    }

    #[test]
    fn preflight_ignores_ports_of_own_running_components() {
        // 「重试启动」时 bridge 三个端口仍被自己的旧进程占着——start 会先清理再拉起。
        let probe = FakeProbe {
            listening: vec![38117, 38118, 38119],
        };
        let report = preflight(&controlled_plan(), &probe, &[Component::Bridge]);
        assert!(report.is_clean(), "自己的端口不得误报为外来占用");
        assert_eq!(report.warning_text(), "");
    }

    #[test]
    fn preflight_is_clean_when_all_ports_free() {
        let report = preflight(&controlled_plan(), &FakeProbe { listening: vec![] }, &[]);
        assert!(report.is_clean());
        assert_eq!(report.warning_text(), "");
    }

    #[test]
    fn check_ports_flags_missing_listener() {
        let probe = FakeProbe {
            listening: vec![38117, 38118, 38119],
        };
        let report = check_ports(&controlled_plan(), &probe);
        assert!(!report.all_listening());
        assert_eq!(report.not_listening, vec![Component::Rustdesk]);
        assert!(report.summary_text().contains("21118"));
    }

    #[test]
    fn check_ports_all_ok_when_everything_listening() {
        let probe = FakeProbe {
            listening: vec![38117, 38118, 38119, 21118],
        };
        let report = check_ports(&controlled_plan(), &probe);
        assert!(report.all_listening());
        assert!(report.summary_text().contains("自检通过"));
    }

    #[test]
    fn missing_components_finds_skipped_ones() {
        let plan = controlled_plan();
        let missing = missing_components(&plan, &[Component::Bridge]);
        assert_eq!(missing, vec![Component::Deskflow, Component::Rustdesk]);
    }

    #[test]
    fn feature_status_all_ready_when_healthy() {
        let plan = controlled_plan();
        let all = [Component::Bridge, Component::Deskflow, Component::Rustdesk];
        let health = check_ports(
            &plan,
            &FakeProbe {
                listening: vec![38117, 38118, 38119, 21118],
            },
        );
        let features = feature_status(&plan, &all, Some(&health), &[]);
        assert_eq!(features.len(), 3);
        assert!(features.iter().all(|f| f.level == FeatureLevel::Ready));
    }

    #[test]
    fn feature_status_degrades_mapping_when_bridge_port_down() {
        let plan = controlled_plan();
        let all = [Component::Bridge, Component::Deskflow, Component::Rustdesk];
        // bridge 的控制口 38117 未监听，但 RustDesk 21118 正常 —— 只有应用映射该降级。
        let health = check_ports(
            &plan,
            &FakeProbe {
                listening: vec![38118, 38119, 21118],
            },
        );
        let features = feature_status(&plan, &all, Some(&health), &[]);
        assert_eq!(features[0].name, "应用映射");
        assert_eq!(features[0].level, FeatureLevel::Degraded);
        assert_eq!(
            features[1].level,
            FeatureLevel::Ready,
            "整屏键鼠不受 bridge 端口影响"
        );
        assert_eq!(
            features[2].level,
            FeatureLevel::Ready,
            "RustDesk 端口正常则整屏远程可用"
        );
    }

    #[test]
    fn feature_status_unavailable_when_bridge_not_running() {
        let plan = controlled_plan();
        let features = feature_status(&plan, &[], None, &[]);
        assert!(features
            .iter()
            .all(|f| f.level == FeatureLevel::Unavailable));
        assert!(features[0].reason.contains("kvm-bridge"));
    }

    #[test]
    fn feature_status_uses_skip_reason_when_available() {
        let plan = controlled_plan();
        let features = feature_status(
            &plan,
            &[Component::Bridge, Component::Deskflow],
            None,
            &["rustdesk.exe 不存在（C:\\x），已跳过：整屏 KVM 不可用".into()],
        );
        assert_eq!(features[2].name, "整屏远程");
        assert_eq!(features[2].level, FeatureLevel::Unavailable);
        assert!(features[2].reason.contains("不存在"), "要回显具体跳过原因");
    }

    #[test]
    fn tcp_probe_detects_real_listener_and_closed_port() {
        use std::net::TcpListener;
        // 端口 0 = 让系统分配空闲端口，避免与真实服务冲突。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let probe = TcpPortProbe::default();
        assert!(probe.is_listening(port), "真实监听端口必须被探测到");
        drop(listener);
        assert!(!probe.is_listening(port), "监听关闭后必须探测为未监听");
    }

    #[cfg(windows)]
    #[test]
    fn listener_table_reports_real_port_and_owner_pid() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let pid = std::process::id();
        assert!(
            tcp_listeners()
                .iter()
                .any(|(p, owner)| *p == port && *owner == pid),
            "监听表应包含刚绑定的端口与当前进程 PID"
        );
        let name = process_name(pid).expect("应能取到当前进程的可执行文件名");
        assert!(!name.is_empty());
        // IPv6 监听（双栈服务可能只出现在 v6 表里）；系统没开 IPv6 就跳过。
        if let Ok(v6) = TcpListener::bind("[::1]:0") {
            let port6 = v6.local_addr().unwrap().port();
            assert!(
                tcp_listeners()
                    .iter()
                    .any(|(p, owner)| *p == port6 && *owner == pid),
                "IPv6 监听也应被查表发现"
            );
            drop(v6);
        }
        drop(listener);
        assert!(
            !tcp_listeners().iter().any(|(p, _)| *p == port),
            "关闭监听后端口必须从表中消失"
        );
    }
}
