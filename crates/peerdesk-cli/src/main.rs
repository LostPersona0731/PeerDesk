//! Headless PeerDesk test tool.
//!
//! ```text
//! peerdesk id                 show (or create) this machine's ID
//! peerdesk listen [--yes]     wait for a peer; asks before accepting
//! peerdesk connect <ID>       connect, measure ping, then chat
//! ```
//!
//! Inside a session: type to chat, `/send <path>` to offer a file or folder,
//! `/accept <n>` / `/reject <n>` for incoming offers, `/ping`, `/path`, `/quit`.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use peerdesk_input::Injector;
use peerdesk_net::{
    Node, NodeId, NodeOptions, PathKind, Rejected, RelayChoice, Session, identity, security,
};
use peerdesk_proto::{
    ControlMessage, EncoderPreference, FileEntry, FileOffer, InputEvent, MouseButton, Permissions,
    RejectReason, ScreenRequest,
};
use peerdesk_stream::host::ScreenHost;
use peerdesk_transfer::Hash;
use screen::ViewOpts;
mod screen;

use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::Mutex,
};

#[derive(Parser)]
#[command(name = "peerdesk", version, about = "PeerDesk test tool")]
struct Cli {
    /// Identity file (default: %APPDATA%\PeerDesk\identity.key).
    #[arg(long, global = true)]
    key: Option<PathBuf>,

    /// Data folder for transfer state (default: %LOCALAPPDATA%\PeerDesk).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    /// Where received files go (default: Downloads\PeerDesk).
    #[arg(long, global = true)]
    downloads: Option<PathBuf>,

    /// Upload limit for file transfers in Mbit/s (default: unlimited).
    #[arg(long, global = true, value_name = "MBPS")]
    limit_mbps: Option<f64>,

    /// Accept incoming file offers without asking (testing only).
    #[arg(long, global = true)]
    accept_files: bool,

    /// Use your own iroh-relay server(s) instead of the free public ones.
    #[arg(long = "relay", global = true, value_name = "URL")]
    relays: Vec<String>,

    /// Disable relays entirely (LAN / directly reachable peers only).
    #[arg(long, global = true, conflicts_with = "relays")]
    no_relay: bool,

    /// Private mode: always go through the relay, even after approval, so the
    /// peer never sees this machine's IP address. Slower.
    #[arg(long, global = true, conflicts_with = "no_relay")]
    private: bool,

    /// Require the one-time or permanent password before the approval prompt.
    #[arg(long, global = true)]
    require_password: bool,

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
    /// Set (reads it from the console) or remove the permanent password.
    Password {
        #[arg(long)]
        clear: bool,
    },
    /// Wait for incoming connections.
    Listen {
        /// Accept every connection without asking (testing only).
        #[arg(long)]
        yes: bool,
        /// What an accepted peer may do: view, control, files, clipboard.
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "view,control,files,clipboard,audio"
        )]
        allow: Vec<String>,
    },
    /// Connect to a peer by ID.
    Connect {
        id: String,
        /// Password, if the peer requires one (otherwise asked interactively).
        #[arg(long)]
        password: Option<String>,
        /// Number of pings to send before entering chat.
        #[arg(long, default_value_t = 5)]
        pings: u32,
        /// Send these files/folders right after connecting.
        #[arg(long = "send", value_name = "PATH")]
        send: Vec<PathBuf>,
        /// Disconnect once all transfers started here are done.
        #[arg(long)]
        exit_after_send: bool,
        /// Watch the peer's screen.
        #[arg(long)]
        view: bool,
        /// Monitor to watch: 1, 2, ... (0 = primary).
        #[arg(long, default_value_t = 0)]
        monitor: u32,
        /// Maximum frames per second.
        #[arg(long, default_value_t = 60)]
        fps: u16,
        /// Downscale to fit, e.g. 1920x1080 (default: native resolution).
        #[arg(long, value_parser = parse_resolution)]
        max_res: Option<(u32, u32)>,
        /// Maximum video bitrate in kbit/s (default: automatic). The host adapts
        /// below this to the network.
        #[arg(long, default_value_t = 0)]
        bitrate: u32,
        /// Ask the host to encode on its GPU (NVENC / AMF / Quick Sync) if it has one.
        #[arg(long, value_enum, default_value = "cpu")]
        encoder: EncoderArg,
        /// Do not stream the host's system audio.
        #[arg(long)]
        no_audio: bool,
        /// Receive the audio but do not play it here.
        #[arg(long)]
        mute: bool,
        /// Save the received audio as a WAV file.
        #[arg(long)]
        record_audio: Option<PathBuf>,
        /// Save a PNG of the decoded stream after ~2 seconds.
        #[arg(long)]
        snapshot: Option<PathBuf>,
        /// Save the raw H.264 stream (play with `ffplay file.h264`).
        #[arg(long)]
        record: Option<PathBuf>,
        /// Disconnect after this many seconds.
        #[arg(long)]
        seconds: Option<u64>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum EncoderArg {
    Cpu,
    Gpu,
}

type Stdin = Arc<Mutex<tokio::io::Lines<BufReader<tokio::io::Stdin>>>>;

/// Settings shared by every session.
struct Ctx {
    node: Node,
    downloads: PathBuf,
    accept_files: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,noq=off,iroh_blobs=error".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    // Real pixel coordinates for capture and input on scaled (125%, 150%) displays.
    peerdesk_input::enable_dpi_awareness();
    let cli = Cli::parse();
    let key_path = cli.key.clone().unwrap_or_else(identity::default_key_path);

    if let Cmd::Id { regenerate } = cli.cmd {
        let key = if regenerate {
            identity::regenerate(&key_path)?
        } else {
            identity::load_or_create(&key_path)?
        };
        println!("{}", key.public());
        return Ok(());
    }
    // Settings live next to the identity, so test identities stay separate.
    let config_dir = key_path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(identity::default_config_dir);
    if let Cmd::Password { clear } = cli.cmd {
        return password_command(&config_dir, clear).await;
    }

    let opts = NodeOptions {
        relay: relay_choice(&cli.relays, cli.no_relay)?,
        upload_limit: cli.limit_mbps.map(|mbps| (mbps * 1_000_000.0 / 8.0) as u64),
        private: cli.private,
        require_password: cli.require_password,
        config_dir,
    };
    let data_dir = cli
        .data_dir
        .clone()
        .unwrap_or_else(identity::default_data_dir);
    let node = bind(&key_path, &data_dir, opts).await?;
    let ctx = Arc::new(Ctx {
        node,
        downloads: cli
            .downloads
            .clone()
            .unwrap_or_else(identity::default_downloads_dir),
        accept_files: cli.accept_files,
    });
    let stdin: Stdin = Arc::new(Mutex::new(BufReader::new(tokio::io::stdin()).lines()));

    let res = match cli.cmd {
        Cmd::Id { .. } | Cmd::Password { .. } => unreachable!(),
        Cmd::Listen { yes, allow } => match parse_permissions(&allow) {
            Ok(allow) => listen(&ctx, stdin, yes, allow).await,
            Err(e) => Err(e),
        },
        Cmd::Connect {
            id,
            password,
            pings,
            send,
            exit_after_send,
            view,
            monitor,
            fps,
            max_res,
            bitrate,
            encoder,
            no_audio,
            mute,
            record_audio,
            snapshot,
            record,
            seconds,
        } => {
            let peer = peerdesk_net::parse_node_id(&id)?;
            let (max_width, max_height) = max_res.unwrap_or((0, 0));
            let plan = Plan {
                pings,
                send,
                exit_after_send,
                view: view.then_some((
                    ScreenRequest {
                        monitor,
                        max_fps: fps,
                        max_width,
                        max_height,
                        bitrate_kbps: bitrate,
                        encoder: match encoder {
                            EncoderArg::Cpu => EncoderPreference::Cpu,
                            EncoderArg::Gpu => EncoderPreference::Gpu,
                        },
                        // This tool decodes with openh264, which lacks reliable CABAC.
                        high_profile: false,
                        audio: !no_audio,
                    },
                    ViewOpts {
                        snapshot,
                        record,
                        play_audio: !no_audio && !mute,
                        record_audio,
                    },
                )),
                seconds,
            };
            connect(&ctx, stdin, peer, password, plan).await
        }
    };
    ctx.node.close().await;
    res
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

async fn bind(
    key_path: &std::path::Path,
    data_dir: &std::path::Path,
    opts: NodeOptions,
) -> Result<Node> {
    let key = identity::load_or_create(key_path)?;
    let disabled = matches!(opts.relay, RelayChoice::Disabled);
    let node = Node::bind(key, data_dir, opts).await?;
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

async fn listen(ctx: &Arc<Ctx>, stdin: Stdin, auto_accept: bool, allow: Permissions) -> Result<()> {
    let sec = ctx.node.security();
    if sec.require_password() {
        println!("one-time password: {}", sec.one_time_password());
        if sec.has_permanent_password() {
            println!("permanent password: set");
        }
    }
    println!("waiting for connections... (Ctrl+C to quit)");
    while let Some(mut incoming) = ctx.node.accept().await {
        let peer = incoming.peer();
        println!(
            "\nconnection request from {peer} (PeerDesk {})",
            incoming.app_version
        );
        let offered = peerdesk_net::intersect(allow, incoming.requested);

        let granted = if auto_accept {
            Some(offered)
        } else {
            println!(
                "accept? [y]es / [v]iew only / [N]o   (would grant: {})",
                describe_permissions(offered)
            );
            let line = stdin.lock().await.next_line().await?.unwrap_or_default();
            match line.trim() {
                "y" | "Y" | "e" | "E" | "yes" | "evet" => Some(offered),
                "v" | "V" | "i" | "I" => {
                    Some(peerdesk_net::intersect(offered, Permissions::VIEW_ONLY))
                }
                _ => None,
            }
        };
        let Some(granted) = granted else {
            incoming.reject(RejectReason::UserDeclined).await;
            println!("rejected");
            continue;
        };

        let session = match incoming.accept(granted).await {
            Ok(s) => s,
            Err(e) => {
                eprintln!("connection failed: {e:#}");
                continue;
            }
        };
        println!(
            "connected to {} ({})",
            peer.fmt_short(),
            describe_permissions(granted)
        );
        if sec.require_password() {
            println!("next one-time password: {}", sec.one_time_password());
        }
        // One peer at a time for the test tool.
        if let Err(e) = chat(ctx.clone(), session, stdin.clone(), Plan::default()).await {
            eprintln!("session ended: {e:#}");
        }
        println!("\nwaiting for connections...");
    }
    Ok(())
}

/// What to do automatically once connected.
#[derive(Default)]
struct Plan {
    pings: u32,
    send: Vec<PathBuf>,
    exit_after_send: bool,
    view: Option<(ScreenRequest, ViewOpts)>,
    seconds: Option<u64>,
}

async fn connect(
    ctx: &Arc<Ctx>,
    stdin: Stdin,
    peer: NodeId,
    mut password: Option<String>,
    plan: Plan,
) -> Result<()> {
    let mut tries = 0;
    let session = loop {
        println!(
            "connecting to {}... (waiting for approval)",
            peer.fmt_short()
        );
        match ctx.node.connect(peer, password.take()).await {
            Ok(s) => break s,
            Err(e) => match e.downcast_ref::<Rejected>() {
                Some(Rejected(
                    reason @ (RejectReason::PasswordRequired | RejectReason::WrongPassword),
                )) if tries < 3 => {
                    tries += 1;
                    if *reason == RejectReason::WrongPassword {
                        println!("wrong password");
                    }
                    println!("password:");
                    let line = stdin.lock().await.next_line().await?;
                    match line.as_deref().map(str::trim) {
                        Some(p) if !p.is_empty() => password = Some(p.to_owned()),
                        _ => return Err(e),
                    }
                }
                _ => return Err(e),
            },
        }
    };
    println!("connected ({})", describe_permissions(session.granted()));
    chat(ctx.clone(), session, stdin, plan).await
}

/// `peerdesk password [--clear]`.
async fn password_command(config_dir: &std::path::Path, clear: bool) -> Result<()> {
    if clear {
        if security::clear_permanent_password(config_dir)? {
            println!("permanent password removed");
        } else {
            println!("no permanent password was set");
        }
        return Ok(());
    }
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    println!("new permanent password (at least 8 characters):");
    let first = lines.next_line().await?.unwrap_or_default();
    println!("repeat:");
    let second = lines.next_line().await?.unwrap_or_default();
    if first != second {
        bail!("passwords do not match");
    }
    security::set_permanent_password(config_dir, first.trim_end_matches(['\r', '\n']))?;
    println!("permanent password saved (only its Argon2 hash is stored)");
    println!("it is used when listening with --require-password");
    Ok(())
}

fn parse_permissions(list: &[String]) -> Result<Permissions> {
    let mut p = Permissions::default();
    for item in list {
        match item.trim() {
            "view" => p.view = true,
            "control" => p.control = true,
            "files" => p.file_transfer = true,
            "clipboard" => p.clipboard = true,
            "audio" => p.audio = true,
            "" => {}
            other => {
                bail!("unknown permission {other:?} (use view, control, files, clipboard, audio)")
            }
        }
    }
    Ok(p)
}

fn describe_permissions(p: Permissions) -> String {
    let parts: Vec<&str> = [
        (p.view, "view"),
        (p.control, "control"),
        (p.file_transfer, "files"),
        (p.clipboard, "clipboard"),
        (p.audio, "audio"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    if parts.is_empty() {
        "nothing".into()
    } else {
        parts.join(", ")
    }
}

/// Per-session transfer bookkeeping.
#[derive(Default)]
struct Transfers {
    next_id: u64,
    /// Offers we sent, by id.
    outgoing: HashMap<u64, Hash>,
    /// Offers we received and have not answered yet.
    incoming: HashMap<u64, FileOffer>,
}

struct Chat {
    ctx: Arc<Ctx>,
    session: Arc<Session>,
    transfers: Mutex<Transfers>,
    start: Instant,
    /// Set when every outgoing transfer finished (for `--exit-after-send`).
    all_sent: tokio::sync::Notify,
    /// Our screen, while the peer is watching it.
    screen: std::sync::Mutex<Option<ScreenHost>>,
    /// Monitor the peer is watching; remote input is mapped onto it.
    screen_monitor: std::sync::atomic::AtomicU32,
    /// Applies the peer's mouse and keyboard; releases everything when dropped.
    input: std::sync::Mutex<Option<Injector>>,
    input_error_shown: AtomicBool,
}

/// Single reader for all control messages; the terminal is the writer.
async fn chat(ctx: Arc<Ctx>, session: Session, stdin: Stdin, plan: Plan) -> Result<()> {
    let Plan {
        pings,
        send,
        exit_after_send,
        view,
        seconds,
    } = plan;
    let chat = Arc::new(Chat {
        ctx,
        session: Arc::new(session),
        transfers: Mutex::new(Transfers::default()),
        start: Instant::now(),
        all_sent: tokio::sync::Notify::new(),
        screen: std::sync::Mutex::new(None),
        screen_monitor: std::sync::atomic::AtomicU32::new(0),
        input: std::sync::Mutex::new(None),
        input_error_shown: AtomicBool::new(false),
    });

    let reader = {
        let chat = chat.clone();
        tokio::spawn(async move {
            while let Some(msg) = chat.session.recv().await? {
                chat.clone().handle(msg).await?;
            }
            println!("peer disconnected");
            anyhow::Ok(())
        })
    };

    for _ in 0..pings {
        chat.send_ping().await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let sending = !send.is_empty();
    for path in send {
        chat.offer(vec![path]).await?;
    }
    let viewer = match view {
        Some((req, opts)) => {
            chat.session.send(&ControlMessage::StartScreen(req)).await?;
            let session = chat.session.clone();
            Some(tokio::spawn(screen::run_viewer(session, opts)))
        }
        None => None,
    };
    println!(
        "chat: type a message, /send <path>, /accept <n>, /reject <n>, /ping, /path, /quit\n      input: /move <x> <y>, /click [left|right], /scroll <n>, /key ControlLeft+KeyC, /type text"
    );

    let writer = {
        let chat = chat.clone();
        async move {
            if let Some(secs) = seconds {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                return anyhow::Ok(());
            }
            if exit_after_send && sending {
                chat.all_sent.notified().await;
                return anyhow::Ok(());
            }
            loop {
                let Some(line) = stdin.lock().await.next_line().await? else {
                    // No terminal attached (e.g. piped input ended): keep the
                    // session open until the peer leaves.
                    chat.session.closed().await;
                    break;
                };
                if let Err(e) = chat.command(line.trim()).await {
                    if e.is::<Quit>() {
                        break;
                    }
                    println!("! {e:#}");
                }
            }
            anyhow::Ok(())
        }
    };

    let res = tokio::select! {
        r = reader => r.map_err(anyhow::Error::from).and_then(|r| r),
        r = writer => r,
    };
    // Stop sharing our screen and release any key or button the peer held.
    chat.screen.lock().unwrap().take();
    chat.input.lock().unwrap().take();
    if let Some(v) = viewer {
        v.abort();
    }
    chat.session.close();
    res
}

#[derive(Debug)]
struct Quit;
impl std::fmt::Display for Quit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("quit")
    }
}
impl std::error::Error for Quit {}

impl Chat {
    async fn command(self: &Arc<Self>, line: &str) -> Result<()> {
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        let arg = arg.trim().trim_matches('"');
        match cmd {
            "" => {}
            "/quit" => return Err(Quit.into()),
            "/ping" => self.send_ping().await?,
            "/path" => println!("{}", describe(&self.session)),
            "/send" if !arg.is_empty() => self.offer(vec![PathBuf::from(arg)]).await?,
            "/move" | "/click" | "/scroll" | "/key" | "/type" => self.send_input(cmd, arg).await?,
            "/accept" => self.clone().accept(parse_id(arg)?).await?,
            "/reject" => {
                let id = parse_id(arg)?;
                if self.transfers.lock().await.incoming.remove(&id).is_none() {
                    bail!("no pending offer #{id}");
                }
                self.session
                    .send(&ControlMessage::FileCancel { id })
                    .await?;
                println!("rejected offer #{id}");
            }
            _ if cmd.starts_with('/') => bail!("unknown command {cmd}"),
            _ => {
                self.session
                    .send(&ControlMessage::Text(line.into()))
                    .await?
            }
        }
        Ok(())
    }

    /// Apply remote input, if the peer is allowed to control this machine.
    fn on_input(&self, ev: InputEvent) {
        if !self.session.granted().control {
            self.input_error_once("peer sent input but has no control permission");
            return;
        }
        let mut guard = self.input.lock().unwrap();
        if guard.is_none() {
            let monitor = self.screen_monitor.load(Ordering::Relaxed) as usize;
            match Injector::new(monitor) {
                Ok(i) => *guard = Some(i),
                Err(e) => {
                    self.input_error_once(&format!("remote input unavailable: {e:#}"));
                    return;
                }
            }
        }
        if let Err(e) = guard.as_mut().expect("set above").apply(ev) {
            self.input_error_once(&format!("{e:#}"));
        }
    }

    fn input_error_once(&self, msg: &str) {
        if !self.input_error_shown.swap(true, Ordering::Relaxed) {
            println!("! {msg}");
        }
    }

    /// Viewer-side test commands: send input events to the peer.
    async fn send_input(&self, cmd: &str, arg: &str) -> Result<()> {
        let mut events = Vec::new();
        match cmd {
            "/move" => {
                let mut it = arg.split_whitespace().map(str::parse::<f32>);
                let (Some(Ok(x)), Some(Ok(y))) = (it.next(), it.next()) else {
                    bail!("usage: /move <x 0..1> <y 0..1>");
                };
                events.push(InputEvent::MouseMove { x, y });
            }
            "/click" => {
                let button = match arg {
                    "" | "left" => MouseButton::Left,
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    other => bail!("unknown button {other:?}"),
                };
                events.push(InputEvent::MouseButton { button, down: true });
                events.push(InputEvent::MouseButton {
                    button,
                    down: false,
                });
            }
            "/scroll" => {
                let notches: i16 = arg.parse().context("usage: /scroll <notches, + = up>")?;
                events.push(InputEvent::Wheel {
                    dx: 0,
                    dy: notches.saturating_mul(120),
                });
            }
            "/key" => {
                // e.g. `ControlLeft+KeyC`: press in order, release in reverse.
                let keys = arg
                    .split('+')
                    .map(|c| {
                        peerdesk_input::code_to_scancode(c.trim())
                            .with_context(|| format!("unknown key code {c:?}"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                for &(scancode, extended) in &keys {
                    events.push(InputEvent::Key {
                        scancode,
                        extended,
                        down: true,
                    });
                }
                for &(scancode, extended) in keys.iter().rev() {
                    events.push(InputEvent::Key {
                        scancode,
                        extended,
                        down: false,
                    });
                }
            }
            "/type" => {
                for ch in arg.chars() {
                    let (code, shift) = char_to_code(ch).with_context(|| {
                        format!("/type supports a-z, 0-9 and space, not {ch:?}")
                    })?;
                    let (scancode, extended) =
                        peerdesk_input::code_to_scancode(&code).expect("mapped codes exist");
                    let shift_sc = peerdesk_input::code_to_scancode("ShiftLeft").expect("exists");
                    if shift {
                        events.push(InputEvent::Key {
                            scancode: shift_sc.0,
                            extended: false,
                            down: true,
                        });
                    }
                    events.push(InputEvent::Key {
                        scancode,
                        extended,
                        down: true,
                    });
                    events.push(InputEvent::Key {
                        scancode,
                        extended,
                        down: false,
                    });
                    if shift {
                        events.push(InputEvent::Key {
                            scancode: shift_sc.0,
                            extended: false,
                            down: false,
                        });
                    }
                }
            }
            _ => unreachable!(),
        }
        for ev in events {
            self.session.send(&ControlMessage::Input(ev)).await?;
        }
        Ok(())
    }

    async fn send_ping(&self) -> Result<()> {
        // Nonce = microseconds since `start`, so the Pong carries its own send time.
        let nonce = self.start.elapsed().as_micros() as u64;
        self.session.send(&ControlMessage::Ping { nonce }).await
    }

    async fn handle(self: Arc<Self>, msg: ControlMessage) -> Result<()> {
        match msg {
            ControlMessage::Text(t) => println!("< {t}"),
            ControlMessage::PermissionsChanged(p) => {
                self.session.set_granted(p);
                println!("* permissions changed: {}", describe_permissions(p));
            }
            ControlMessage::Ping { nonce } => {
                self.session.send(&ControlMessage::Pong { nonce }).await?
            }
            ControlMessage::Pong { nonce } => {
                let rtt = self.start.elapsed() - Duration::from_micros(nonce);
                println!("ping: {:.1} ms via {}", ms(rtt), describe(&self.session));
            }
            ControlMessage::FileOffer(offer) => self.on_offer(offer).await?,
            ControlMessage::FileAccept { id } => {
                if self.transfers.lock().await.outgoing.contains_key(&id) {
                    println!("#{id}: peer accepted, sending...");
                }
            }
            ControlMessage::FileCancel { id } => {
                self.finish_outgoing(id, "peer declined or cancelled").await;
                self.transfers.lock().await.incoming.remove(&id);
            }
            ControlMessage::FileDone { id } => {
                self.finish_outgoing(id, "delivered and verified").await;
            }
            ControlMessage::StartScreen(req) => {
                self.screen_monitor
                    .store(req.monitor, std::sync::atomic::Ordering::Relaxed);
                // Re-map input onto the newly shared monitor.
                self.input.lock().unwrap().take();
                let res = if self.session.granted().view {
                    ScreenHost::start(self.session.clone(), req, !self.session.granted().control)
                } else {
                    Err(anyhow::anyhow!("screen viewing not permitted"))
                };
                match res {
                    Ok(host) => {
                        println!("peer is now watching the screen");
                        *self.screen.lock().unwrap() = Some(host);
                    }
                    Err(e) => {
                        let reason = format!("{e:#}");
                        println!("! cannot share screen: {reason}");
                        self.session
                            .send(&ControlMessage::ScreenStopped { reason })
                            .await?;
                    }
                }
            }
            ControlMessage::StopScreen => {
                if self.screen.lock().unwrap().take().is_some() {
                    println!("peer stopped watching");
                }
            }
            ControlMessage::FrameAck { seq } => {
                if let Some(h) = self.screen.lock().unwrap().as_ref() {
                    h.on_ack(seq);
                }
            }
            ControlMessage::RequestKeyframe => {
                if let Some(h) = self.screen.lock().unwrap().as_ref() {
                    h.request_keyframe();
                }
            }
            ControlMessage::ScreenStarted(info) => println!(
                "screen: {}x{} (source {}x{}), up to {} fps, max {} kbit/s, encoder: {}",
                info.width,
                info.height,
                info.source_width,
                info.source_height,
                info.max_fps,
                info.bitrate_kbps,
                info.encoder
            ),
            ControlMessage::ScreenStopped { reason } => println!("screen stopped: {reason}"),
            ControlMessage::Input(ev) => self.on_input(ev),
            ControlMessage::HostStats(s) => {
                let path = self.session.path();
                println!(
                    "host:  cpu {:.1}%  ram {} MB  target {:.1} Mbit/s  path {}{}",
                    s.cpu_percent,
                    s.memory_mb,
                    f64::from(s.target_kbps) / 1000.0,
                    match path.kind {
                        PathKind::Direct => "direct P2P",
                        PathKind::Relay => "relay",
                        PathKind::Unknown => "unknown",
                    },
                    path.rtt
                        .map(|r| format!(" rtt {:.1} ms", ms(r)))
                        .unwrap_or_default()
                );
            }
            other => println!("< {other:?}"),
        }
        Ok(())
    }

    async fn offer(&self, paths: Vec<PathBuf>) -> Result<()> {
        if !self.session.granted().file_transfer {
            bail!("file transfer not permitted in this session");
        }
        println!("hashing {}...", display_paths(&paths));
        let started = Instant::now();
        let prepared = self
            .ctx
            .node
            .transfer()
            .prepare(self.session.remote(), &paths)
            .await?;
        let id = {
            let mut t = self.transfers.lock().await;
            t.next_id += 1;
            let id = t.next_id;
            t.outgoing.insert(id, prepared.root);
            id
        };
        let offer = FileOffer {
            id,
            root: *prepared.root.as_bytes(),
            files: prepared
                .entries
                .iter()
                .map(|e| FileEntry {
                    name: e.name.clone(),
                    size: e.size,
                })
                .collect(),
            total_bytes: prepared.total_bytes,
        };
        self.session.send(&ControlMessage::FileOffer(offer)).await?;
        println!(
            "#{id}: offered {} file(s), {} (hashed in {:.1}s)",
            prepared.entries.len(),
            human(prepared.total_bytes),
            started.elapsed().as_secs_f64()
        );
        Ok(())
    }

    async fn finish_outgoing(&self, id: u64, why: &str) {
        let mut t = self.transfers.lock().await;
        if let Some(root) = t.outgoing.remove(&id) {
            self.ctx.node.transfer().revoke(root);
            println!("#{id}: {why}");
            if t.outgoing.is_empty() {
                self.all_sent.notify_one();
            }
        }
    }

    async fn on_offer(self: Arc<Self>, offer: FileOffer) -> Result<()> {
        let id = offer.id;
        if !self.session.granted().file_transfer {
            self.session
                .send(&ControlMessage::FileCancel { id })
                .await?;
            return Ok(());
        }
        println!(
            "\nincoming offer #{id}: {} file(s), {}",
            offer.files.len(),
            human(offer.total_bytes)
        );
        for f in offer.files.iter().take(10) {
            println!("    {}  ({})", f.name, human(f.size));
        }
        if offer.files.len() > 10 {
            println!("    ... and {} more", offer.files.len() - 10);
        }
        self.transfers.lock().await.incoming.insert(id, offer);
        if self.ctx.accept_files {
            self.accept(id).await?;
        } else {
            println!("type /accept {id} or /reject {id}");
        }
        Ok(())
    }

    async fn accept(self: Arc<Self>, id: u64) -> Result<()> {
        let Some(offer) = self.transfers.lock().await.incoming.remove(&id) else {
            bail!("no pending offer #{id}");
        };
        self.session
            .send(&ControlMessage::FileAccept { id })
            .await?;
        tokio::spawn(async move {
            match self.receive(&offer).await {
                Ok(()) => {
                    let _ = self.session.send(&ControlMessage::FileDone { id }).await;
                }
                Err(e) => {
                    println!("#{id}: failed: {e:#}  (run the same transfer again to resume)");
                    let _ = self.session.send(&ControlMessage::FileCancel { id }).await;
                }
            }
        });
        Ok(())
    }

    async fn receive(&self, offer: &FileOffer) -> Result<()> {
        let id = offer.id;
        let transfer = self.ctx.node.transfer();
        let root = Hash::from_bytes(offer.root);
        let total = offer.total_bytes;

        let resumed = transfer.local_bytes(root).await.unwrap_or(0).min(total);
        if resumed > 0 {
            println!("#{id}: resuming, {} already here", human(resumed));
        }

        let done = Arc::new(AtomicU64::new(0));
        let finished = Arc::new(AtomicBool::new(false));
        let ticker = tokio::spawn({
            let done = done.clone();
            let finished = finished.clone();
            async move {
                let start = Instant::now();
                while !finished.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let now = done.load(Ordering::Relaxed);
                    let have = (resumed + now).min(total);
                    let rate = now as f64 / start.elapsed().as_secs_f64().max(0.001);
                    let eta = if rate > 0.0 {
                        format!("{:.0}s", (total - have) as f64 / rate)
                    } else {
                        "-".into()
                    };
                    println!(
                        "#{id}: {:5.1}%  {} / {}  {}/s  eta {eta}",
                        pct(have, total),
                        human(have),
                        human(total),
                        human(rate as u64),
                    );
                }
            }
        });

        let started = Instant::now();
        // Stop as soon as the session drops instead of waiting for a QUIC idle timeout.
        let res = tokio::select! {
            r = transfer.download(self.session.remote(), root, |n| done.store(n, Ordering::Relaxed)) => r,
            _ = self.session.closed() => Err(anyhow::anyhow!("peer disconnected")),
        };
        finished.store(true, Ordering::Relaxed);
        ticker.abort();
        res?;

        let secs = started.elapsed().as_secs_f64();
        let fetched = total.saturating_sub(resumed);
        println!(
            "#{id}: downloaded {} in {secs:.1}s ({}/s), verified",
            human(fetched),
            human((fetched as f64 / secs.max(0.001)) as u64)
        );
        let written = transfer.export(root, &self.ctx.downloads).await?;
        for path in &written {
            println!("#{id}: saved {}", path.display());
        }
        Ok(())
    }
}

fn parse_id(s: &str) -> Result<u64> {
    s.trim_start_matches('#')
        .parse()
        .with_context(|| format!("expected an offer number, got {s:?}"))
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

fn display_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn pct(a: u64, b: u64) -> f64 {
    if b == 0 {
        100.0
    } else {
        a as f64 * 100.0 / b as f64
    }
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

fn parse_resolution(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s
        .split_once(['x', 'X'])
        .ok_or_else(|| "expected WIDTHxHEIGHT, e.g. 1920x1080".to_string())?;
    let w = w.trim().parse().map_err(|_| format!("bad width {w:?}"))?;
    let h = h.trim().parse().map_err(|_| format!("bad height {h:?}"))?;
    Ok((w, h))
}

/// `/type` helper: character -> (KeyboardEvent.code, needs shift). Letters and
/// digits sit on the same physical keys on US and Turkish Q layouts.
fn char_to_code(ch: char) -> Option<(String, bool)> {
    match ch {
        'a'..='z' => Some((format!("Key{}", ch.to_ascii_uppercase()), false)),
        'A'..='Z' => Some((format!("Key{ch}"), true)),
        '0'..='9' => Some((format!("Digit{ch}"), false)),
        ' ' => Some(("Space".into(), false)),
        _ => None,
    }
}
