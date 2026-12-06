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

fn main() -> std::io::Result<()> {
    let owned: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = owned.iter().map(String::as_str).collect();
    let parsed = parse_argv(&args).unwrap_or_else(|e| {
        eprintln!("bridge: 参数错误：{}", e);
        std::process::exit(2);
    });

    let listener = TcpListener::bind(kvm_bridge::LISTEN_ADDR)?;
    println!("bridge listening on {}", kvm_bridge::LISTEN_ADDR);

    match parsed.seats_path {
        Some(path) => {
            // 座位表是切换约束：文件损坏时拒绝启动，不静默降级成"谁都能切"。
            let mut bootstrap = load_seats(Path::new(&path)).unwrap_or_else(|e| {
                eprintln!("bridge: {}", e);
                std::process::exit(2);
            });
            if let Some(limit) = parsed.seat_limit {
                bootstrap.seat_limit = limit;
            }
            println!(
                "bridge: 座位表已加载（limit={}, 绑定 {} 台）",
                bootstrap.seat_limit,
                bootstrap.seats.len()
            );
            let provider = production_window_provider();
            match provider {
                Some(p) => kvm_bridge::serve_with_seats_and_app_provider(
                    listener,
                    &bootstrap,
                    production_injector(),
                    p,
                ),
                None => kvm_bridge::serve_with_seats_and_injector(
                    listener,
                    &bootstrap,
                    production_injector(),
                ),
            }
        }
        None => match production_window_provider() {
            Some(p) => kvm_bridge::serve_with_app_provider(listener, production_injector(), p),
            None => kvm_bridge::serve_with_injector(listener, production_injector()),
        },
    }
}
