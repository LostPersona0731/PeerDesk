//! Headless PeerDesk test tool.
//!
//! ```text
//! peerdesk id                 show (or create) this machine's ID
//! peerdesk listen [--yes]     wait for a peer; asks before accepting
//! peerdesk connect <ID>       connect, measure ping, then chat
//! ```

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use peerdesk_net::{Node, PathKind, RelayChoice, Session, identity, parse_node_id};
use peerdesk_proto::{ControlMessage, Permissions, RejectReason};
use tokio::io::{AsyncBufReadExt, BufReader};

#[derive(Parser)]
#[command(name = "peerdesk", version, about = "PeerDesk test tool")]
struct Cli {
    /// Identity file (default: %APPDATA%\PeerDesk\identity.key).
    #[arg(long, global = true)]
    key: Option<PathBuf>,

    /// Use your own iroh-relay server(s) instead of the free public ones.
    #[arg(long = "relay", global = true, value_name = "URL")]
    relays: Vec<String>,

    /// Disable relays entirely (LAN / directly reachable peers only).
    #[arg(long, global = true, conflicts_with = "relays")]
    no_relay: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print this machine's PeerDesk ID.
    Id {
        /// Throw away the current ID and create a new one.
        #[arg(long)]
        regenerate: bool,
    },
    /// Wait for incoming connections.
    Listen {
        /// Accept every connection without asking (testing only).
        #[arg(long)]
        yes: bool,
    },
    /// Connect to a peer by ID.
    Connect {
        id: String,
        /// Number of pings to send before entering chat.
        #[arg(long, default_value_t = 5)]
        pings: u32,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,noq=off".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let key_path = cli.key.clone().unwrap_or_else(identity::default_key_path);

    match cli.cmd {
        Cmd::Id { regenerate } => {
            let key = if regenerate {
                identity::regenerate(&key_path)?
            } else {
                identity::load_or_create(&key_path)?
            };
            println!("{}", key.public());
            Ok(())
        }
        Cmd::Listen { yes } => {
            let node = bind(&key_path, relay_choice(&cli.relays, cli.no_relay)?).await?;
            listen(node, yes).await
        }
        Cmd::Connect { id, pings } => {
            let peer = parse_node_id(&id)?;
            let node = bind(&key_path, relay_choice(&cli.relays, cli.no_relay)?).await?;
            connect(node, peer, pings).await
        }
    }
}

fn relay_choice(relays: &[String], disabled: bool) -> Result<RelayChoice> {
    if disabled {
        return Ok(RelayChoice::Disabled);
    }
    if relays.is_empty() {
        return Ok(RelayChoice::Default);
    }
    let urls = relays
        .iter()
        .map(|r| r.parse().with_context(|| format!("invalid relay URL: {r}")))
        .collect::<Result<_>>()?;
    Ok(RelayChoice::Custom(urls))
}

async fn bind(key_path: &std::path::Path, relay: RelayChoice) -> Result<Node> {
    let key = identity::load_or_create(key_path)?;
    let disabled = matches!(relay, RelayChoice::Disabled);
    let node = Node::bind(key, relay).await?;
    println!("ID: {}", node.id());
    if !disabled {
        if node.wait_online(Duration::from_secs(10)).await {
            if let Some(relay) = node.home_relay() {
                println!("relay: {relay}");
            }
        } else {
            println!("relay: unreachable (only direct connections will work)");
        }
    }
    Ok(node)
}

async fn listen(node: Node, auto_accept: bool) -> Result<()> {
    println!("waiting for connections... (Ctrl+C to quit)");
    let stdin = Arc::new(tokio::sync::Mutex::new(
        BufReader::new(tokio::io::stdin()).lines(),
    ));

    while let Some(incoming) = node.accept().await {
        let mut incoming = match incoming {
            Ok(i) => i,
            Err(e) => {
                eprintln!("incoming connection failed: {e:#}");
                continue;
            }
        };
        let peer = incoming.peer();
        println!(
            "\nconnection request from {peer} (PeerDesk {})",
            incoming.app_version
        );

        let accept = auto_accept || {
            println!("accept? [y/N]");
            let line = stdin.lock().await.next_line().await?.unwrap_or_default();
            matches!(line.trim(), "y" | "Y" | "e" | "E" | "yes" | "evet")
        };
        if !accept {
            incoming.reject(RejectReason::UserDeclined).await;
            println!("rejected");
            continue;
        }

        let session = incoming.accept(Permissions::FULL).await?;
        println!("connected to {}", peer.fmt_short());
        // One peer at a time for the test tool.
        if let Err(e) = chat(session, stdin.clone(), 0).await {
            eprintln!("session ended: {e:#}");
        }
        println!("\nwaiting for connections...");
    }
    Ok(())
}

async fn connect(node: Node, peer: peerdesk_net::NodeId, pings: u32) -> Result<()> {
    println!("connecting to {}...", peer.fmt_short());
    let session = node.connect(peer).await?;
    println!("connected, permissions: {:?}", session.granted());

    let stdin = Arc::new(tokio::sync::Mutex::new(
        BufReader::new(tokio::io::stdin()).lines(),
    ));
    let res = chat(session, stdin, pings).await;
    node.close().await;
    res
}

/// Single reader for all control messages; the terminal is the writer.
/// Sends `pings` pings first, then `/ping`, `/path` and `/quit` work any time.
async fn chat(
    session: Session,
    stdin: Arc<tokio::sync::Mutex<tokio::io::Lines<BufReader<tokio::io::Stdin>>>>,
    pings: u32,
) -> Result<()> {
    let session = Arc::new(session);
    // Ping nonce = microseconds since `start`, so the Pong carries its own send time.
    let start = Instant::now();
    let send_ping = {
        let session = session.clone();
        move || {
            let session = session.clone();
            async move {
                let nonce = start.elapsed().as_micros() as u64;
                session.send(&ControlMessage::Ping { nonce }).await
            }
        }
    };

    let reader = {
        let session = session.clone();
        tokio::spawn(async move {
            while let Some(msg) = session.recv().await? {
                match msg {
                    ControlMessage::Text(t) => println!("< {t}"),
                    ControlMessage::Ping { nonce } => {
                        session.send(&ControlMessage::Pong { nonce }).await?
                    }
                    ControlMessage::Pong { nonce } => {
                        let rtt = start.elapsed() - Duration::from_micros(nonce);
                        println!("ping: {:.1} ms via {}", ms(rtt), describe(&session));
                    }
                    other => println!("< {other:?}"),
                }
            }
            println!("peer disconnected");
            anyhow::Ok(())
        })
    };

    for _ in 0..pings {
        send_ping().await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    println!("chat: type a message, /ping, /path, /quit");

    let writer = {
        let session = session.clone();
        async move {
            loop {
                let Some(line) = stdin.lock().await.next_line().await? else {
                    // No terminal attached (e.g. piped input ended): keep the
                    // session open until the peer leaves.
                    session.closed().await;
                    break;
                };
                match line.trim() {
                    "" => {}
                    "/quit" => break,
                    "/ping" => send_ping().await?,
                    "/path" => println!("{}", describe(&session)),
                    text => session.send(&ControlMessage::Text(text.into())).await?,
                }
            }
            anyhow::Ok(())
        }
    };

    tokio::select! {
        r = reader => r??,
        r = writer => r?,
    }
    session.close();
    Ok(())
}

fn describe(session: &Session) -> String {
    let path = session.path();
    let kind = match path.kind {
        PathKind::Direct => "direct P2P",
        PathKind::Relay => "relay",
        PathKind::Unknown => "unknown path",
    };
    match path.rtt {
        Some(rtt) => format!("{kind} (path rtt {:.1} ms)", ms(rtt)),
        None => kind.to_string(),
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
