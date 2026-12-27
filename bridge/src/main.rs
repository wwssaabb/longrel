use kvm_appstream::FrameEndpoint;
use kvm_bridge::seats::{load_seats, parse_argv};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

/// 生产桥接进程用真实 SendInput 释放残留修饰键；非 Windows 无对应 API，
/// 退化为 Noop（该平台不在本项目交付范围）。
#[cfg(windows)]
fn production_injector() -> kvm_bridge::Win32Injector {
    kvm_bridge::Win32Injector
}
#[cfg(not(windows))]
fn production_injector() -> kvm_bridge::NoopInjector {
    kvm_bridge::NoopInjector
}

/// 阶段 F：生产侧窗口清单 provider。
/// 仅 stable + `--features app-windows` 构建时注入 Win32 真枚举；
/// 默认（含 1.84 纯逻辑构建、非 Windows）返回 None，app_list 报
/// `no_window_provider`（fail-closed，不伪造空清单冒充成功）。
#[cfg(all(windows, feature = "app-windows"))]
fn production_window_provider() -> Option<Arc<dyn kvm_bridge::app_router::WindowListProvider>> {
    println!("bridge: 应用映射窗口枚举已启用（Win32 EnumWindows）");
    Some(kvm_bridge::native_provider::production_window_provider())
}

#[cfg(not(all(windows, feature = "app-windows")))]
fn production_window_provider() -> Option<Arc<dyn kvm_bridge::app_router::WindowListProvider>> {
    None
}

#[cfg(all(windows, feature = "app-windows"))]
fn production_attach_permissions(
) -> Option<Arc<dyn Fn(kvm_appstream::WindowId) -> kvm_appstream::WindowPermission + Send + Sync>> {
    Some(kvm_bridge::native_provider::production_attach_permissions())
}

#[cfg(not(all(windows, feature = "app-windows")))]
fn production_attach_permissions(
) -> Option<Arc<dyn Fn(kvm_appstream::WindowId) -> kvm_appstream::WindowPermission + Send + Sync>> {
    None
}

fn main() -> std::io::Result<()> {
    let owned: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = owned.iter().map(String::as_str).collect();
    let parsed = parse_argv(&args).unwrap_or_else(|e| {
        eprintln!("bridge: 参数错误：{}", e);
        std::process::exit(2);
    });

    // 控制口：默认回环；跨机联调需显式 --control-lan 或 --control-bind。
    let control_ep = parsed
        .control_endpoint
        .unwrap_or_else(FrameEndpoint::control_loopback);
    let listener = TcpListener::bind(control_ep.socket_addr())?;
    println!("bridge listening on {}", listener.local_addr()?);

    // F6：帧通道端口 38118，默认只绑回环；跨机需显式 --frame-lan 或 --frame-bind。
    let frame_endpoint = if parsed.frame_disabled {
        println!("bridge: 帧通道已关闭（--no-frame），app_attach 将 fail-closed");
        None
    } else {
        let ep = parsed
            .frame_endpoint
            .unwrap_or_else(FrameEndpoint::loopback);
        println!("bridge: 帧通道端点 {}（{}）", ep, ep.port);
        Some(ep)
    };

    // F7：渲染下行端口 38119。默认回环（同机联调）；B 机要看必须 --render-lan。
    let render_endpoint = if parsed.render_disabled {
        println!("bridge: 渲染下行已关闭（--no-render），B 端将看不到画面");
        None
    } else {
        let ep = parsed
            .render_endpoint
            .unwrap_or_else(FrameEndpoint::render_loopback);
        println!("bridge: 渲染下行端点 {}（{}）", ep, ep.port);
        Some(ep)
    };

    // F17：本机采集是否编译进来。没编译就说清楚，别让人以为"点挂载就有画面"。
    if cfg!(all(windows, feature = "local-capture")) {
        println!("bridge: 本机采集已启用（挂载成功即开始抓帧）");
    } else {
        println!("bridge: 本机采集未编译（画面需外部采集端推 38118）");
    }

    let bootstrap = match parsed.seats_path {
        Some(path) => {
            // 座位表是切换约束：文件损坏时拒绝启动，不静默降级成"谁都能切"。
            let mut seed = load_seats(Path::new(&path)).unwrap_or_else(|e| {
                eprintln!("bridge: {}", e);
                std::process::exit(2);
            });
            if let Some(limit) = parsed.seat_limit {
                seed.seat_limit = limit;
            }
            println!(
                "bridge: 座位表已加载（limit={}, 绑定 {} 台）",
                seed.seat_limit,
                seed.seats.len()
            );
            Some(seed)
        }
        None => None,
    };

    kvm_bridge::serve_configured_with_control(
        listener,
        control_ep,
        bootstrap.as_ref(),
        production_injector(),
        production_window_provider(),
        kvm_bridge::ServeOptions {
            frame_endpoint,
            frame_port_tx: None,
            render_endpoint,
            render_port_tx: None,
            attach_permissions: production_attach_permissions(),
            auth_token: parsed.auth_token.clone(),
        },
    )
}
