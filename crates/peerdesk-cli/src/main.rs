//! Headless test tool. Aşama 1 adds `id`, `listen`, `connect <ID>`, `ping`.

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "version" | "--version" | "-V" => println!(
            "peerdesk {} (protocol v{})",
            env!("CARGO_PKG_VERSION"),
            peerdesk_proto::PROTOCOL_VERSION
        ),
        _ => {
            eprintln!("usage: peerdesk <command>\n\ncommands:\n  version   print version");
            std::process::exit(if cmd.is_empty() { 0 } else { 2 });
        }
    }
}
