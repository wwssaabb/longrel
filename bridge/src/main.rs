use kvm_bridge::seats::{load_seats, parse_argv};
use std::net::TcpListener;
use std::path::Path;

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
            kvm_bridge::serve_with_seats_and_injector(listener, &bootstrap, production_injector())
        }
        None => kvm_bridge::serve_with_injector(listener, production_injector()),
    }
}
