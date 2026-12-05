use std::net::TcpListener;

fn main() -> std::io::Result<()> {
    let listener = TcpListener::bind(kvm_bridge::LISTEN_ADDR)?;
    println!("bridge listening on {}", kvm_bridge::LISTEN_ADDR);
    kvm_bridge::serve(listener)
}
