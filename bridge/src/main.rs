use kvm_bridge::seats::{load_seats, parse_argv};
use std::net::TcpListener;
use std::path::Path;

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
            kvm_bridge::serve_with_seats(listener, &bootstrap)
        }
        None => kvm_bridge::serve(listener),
    }
}
