//! `onedrop`: send and receive files on the local network from a terminal.
//! Also the Phase 0 test bench for the engine.

use std::io::{BufRead, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use onedrop_core::discovery::{self, kind_str, os_str};
use onedrop_core::events::{self, Event, EventRx, OfferContent, OfferSummary};
use onedrop_core::net::{client_endpoint, server_endpoint};
use onedrop_core::receive::{Receiver, ReceiverConfig};
use onedrop_core::send::{Payload, SendOptions, send};
use onedrop_core::{Direction, Identity, local_device_info};
use onedrop_proto::sas::format_code;
use onedrop_proto::{DEFAULT_PORT, DeviceInfo, DeviceKind, Fingerprint};

#[derive(Parser)]
#[command(
    name = "onedrop",
    version,
    about = "Share files and text with devices on your network"
)]
struct Cli {
    /// Folder that holds this device's identity.
    #[arg(long, global = true, env = "ONEDROP_CONFIG_DIR")]
    config_dir: Option<PathBuf>,

    /// Name other devices see (default: a friendly name such as "Blue Fox").
    #[arg(long, global = true, env = "ONEDROP_NAME")]
    name: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show this device's name, id and fingerprint.
    Id,
    /// List One Drop devices on this network.
    List {
        /// Seconds to listen.
        #[arg(long, default_value_t = 3)]
        wait: u64,
    },
    /// Wait for files and text from other devices.
    Receive {
        /// Where to save (default: Downloads/One Drop).
        #[arg(long, short)]
        dir: Option<PathBuf>,
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// Accept everything without asking.
        #[arg(long, short)]
        yes: bool,
        /// Do not announce this device (mDNS and the LAN beacon).
        #[arg(long)]
        no_mdns: bool,
    },
    /// Send files, folders or text.
    Send {
        /// Files and folders to send.
        #[arg(required_unless_present = "text")]
        paths: Vec<PathBuf>,
        /// Send this text instead of files.
        #[arg(long, conflicts_with = "paths")]
        text: Option<String>,
        /// Device name (or part of it), device id prefix, IP or IP:PORT.
        #[arg(long, short)]
        to: Option<String>,
        /// Expected fingerprint when sending to an IP (shown by `onedrop id`).
        #[arg(long)]
        fp: Option<String>,
        /// Seconds to look for devices.
        #[arg(long, default_value_t = 3)]
        wait: u64,
        /// Send without asking to compare the verification code first.
        /// Not needed with --fp.
        #[arg(long, short)]
        yes: bool,
        /// Parallel data streams.
        #[arg(long, default_value_t = 4)]
        streams: usize,
        /// Testing: drop the connection after this many chunks.
        #[arg(long, hide = true)]
        abort_after_chunks: Option<u64>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let config_dir = match cli.config_dir {
        Some(dir) => dir,
        None => dirs::config_dir()
            .context("no config folder on this system")?
            .join("onedrop"),
    };
    let identity = Identity::load_or_create(&config_dir)?;
    let me = local_device_info(&identity, cli.name.as_deref(), DeviceKind::Cli);

    match cli.command {
        Command::Id => {
            println!("Name         {}", me.name);
            println!("Device id    {}", me.id);
            println!("Fingerprint  {}", identity.fingerprint());
            println!("Identity in  {}", config_dir.display());
            Ok(())
        }
        Command::List { wait } => list(&me, wait).await,
        Command::Receive {
            dir,
            port,
            yes,
            no_mdns,
        } => receive(identity, me, dir, port, yes, no_mdns).await,
        Command::Send {
            paths,
            text,
            to,
            fp,
            wait,
            yes,
            streams,
            abort_after_chunks,
        } => {
            let payload = match text {
                Some(text) => Payload::Text(text),
                None => Payload::Paths(paths),
            };
            // A fingerprint the user typed was checked another way; one
            // found on the network was not.
            let opts = SendOptions {
                streams,
                abort_after_chunks,
                confirm: !yes && fp.is_none(),
                ..SendOptions::default()
            };
            send_cmd(identity, me, payload, to, fp, wait, opts).await
        }
    }
}

async fn list(me: &DeviceInfo, wait: u64) -> Result<()> {
    eprintln!("Looking for devices for {wait} s...");
    let peers = discovery::browse(Duration::from_secs(wait), Some(me.id)).await?;
    if peers.is_empty() {
        println!(
            "No devices found. Is `onedrop receive` running on the other device, on the same Wi-Fi?"
        );
    }
    for peer in peers {
        let addrs: Vec<String> = peer.addrs.iter().map(ToString::to_string).collect();
        println!(
            "{:<20} {:<8} {:<8} {:<10} {}",
            peer.device.name,
            kind_str(peer.device.kind),
            os_str(peer.device.os),
            &peer.device.id.to_hex()[..8],
            addrs.join(", ")
        );
    }
    Ok(())
}

async fn receive(
    identity: Identity,
    me: DeviceInfo,
    dir: Option<PathBuf>,
    port: u16,
    yes: bool,
    no_mdns: bool,
) -> Result<()> {
    let save_dir = match dir {
        Some(dir) => dir,
        None => dirs::download_dir()
            .or_else(dirs::home_dir)
            .context("no Downloads folder; pass --dir")?
            .join("One Drop"),
    };
    std::fs::create_dir_all(&save_dir)
        .with_context(|| format!("creating {}", save_dir.display()))?;

    let endpoint = server_endpoint(&identity, port)?;
    let port = endpoint.local_addr()?.port();
    let _advertiser = if no_mdns {
        None
    } else {
        match discovery::advertise(&me, &identity.fingerprint(), port) {
            Ok(adv) => Some(adv),
            Err(err) => {
                eprintln!("warning: mDNS unavailable ({err:#}); others can still use your IP");
                None
            }
        }
    };

    println!("{} is ready to receive", me.name);
    for ip in local_ips() {
        println!("  address      {ip}:{port}");
    }
    println!("  fingerprint  {}", identity.fingerprint());
    println!("  saving to    {}", save_dir.display());
    println!("Press Ctrl-C to stop.\n");

    let (tx, rx) = events::channel();
    let receiver = Receiver::new(
        endpoint.clone(),
        ReceiverConfig {
            save_dir,
            device: me,
            fingerprint: identity.fingerprint(),
        },
        tx,
    );
    tokio::spawn(async move { receiver.run().await });
    let ui = tokio::spawn(receive_ui(rx, yes));

    tokio::signal::ctrl_c().await?;
    eprintln!("\nStopping.");
    endpoint.close(0u32.into(), b"shutting down");
    ui.abort();
    Ok(())
}

async fn receive_ui(mut rx: EventRx, yes: bool) {
    let mut progress = ProgressLine::default();
    while let Some(event) = rx.recv().await {
        match event {
            Event::IncomingOffer {
                peer,
                offer,
                code,
                respond,
                ..
            } => {
                progress.clear();
                describe_offer(&peer, &offer);
                println!("  verification code: {}", format_code(code));
                let accepted = if yes {
                    println!("  accepted (--yes)");
                    true
                } else {
                    ask("  Accept? [y/N] ").await
                };
                let _ = respond.send(accepted);
            }
            Event::TextReceived { peer, text } => {
                progress.clear();
                println!("Text from {}:\n{text}\n", peer.name);
            }
            Event::TransferStarted {
                total_bytes,
                resumed_bytes,
                ..
            } => {
                progress.start(total_bytes, resumed_bytes);
                if resumed_bytes > 0 {
                    println!("  resuming: {} already here", human_bytes(resumed_bytes));
                }
            }
            Event::Progress {
                bytes_done,
                total_bytes,
                ..
            } => progress.update(bytes_done, total_bytes),
            Event::FileSaved { path, .. } => {
                progress.clear();
                println!("  saved {}", path.display());
            }
            Event::TransferFinished { result, .. } => {
                progress.clear();
                match result {
                    Ok(()) => println!("Done. {}\n", progress.summary()),
                    Err(err) => println!(
                        "Transfer stopped: {err}\n  Send again to resume where it left off.\n"
                    ),
                }
            }
            Event::Connected {
                peer,
                direction: Direction::Receive,
                code,
                ..
            } => {
                progress.clear();
                println!(
                    "{} ({}) connected, verification code {}",
                    peer.name,
                    os_str(peer.os),
                    format_code(code)
                );
            }
            Event::OfferWithdrawn { .. } => {
                progress.clear();
                println!("  The sender stopped before you answered.");
            }
            _ => {}
        }
    }
}

fn describe_offer(peer: &DeviceInfo, offer: &OfferSummary) {
    let from = format!("{} ({})", peer.name, os_str(peer.os));
    match &offer.content {
        OfferContent::Text(text) => {
            let preview: String = text.chars().take(80).collect();
            println!("{from} wants to send text: {preview:?}");
        }
        OfferContent::Files {
            files,
            total_bytes,
            sample,
            entries,
            ..
        } => {
            println!(
                "{from} wants to send {files} file(s), {}:",
                human_bytes(*total_bytes)
            );
            for (path, size, dir) in sample {
                if *dir {
                    println!("    {path}/");
                } else {
                    println!("    {path}  ({})", human_bytes(*size));
                }
            }
            if *entries > sample.len() {
                println!("    ... and {} more", entries - sample.len());
            }
        }
    }
}

async fn ask(prompt: &str) -> bool {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).ok();
        matches!(
            line.trim().to_lowercase().as_str(),
            "y" | "yes" | "haan" | "ha" | "ji"
        )
    })
    .await
    .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
async fn send_cmd(
    identity: Identity,
    me: DeviceInfo,
    payload: Payload,
    to: Option<String>,
    fp: Option<String>,
    wait: u64,
    opts: SendOptions,
) -> Result<()> {
    let expected_fp = fp
        .as_deref()
        .map(Fingerprint::from_hex)
        .transpose()
        .context("bad --fp")?;
    let (addr, expected_fp) = resolve_target(&me, to.as_deref(), expected_fp, wait).await?;

    let endpoint = client_endpoint()?;
    let (tx, rx) = events::channel();
    let ui = tokio::spawn(send_ui(rx, opts.confirm));
    let started = Instant::now();
    let result = send(
        &identity,
        &me,
        &endpoint,
        addr,
        expected_fp,
        payload,
        &opts,
        &tx,
    )
    .await;
    drop(tx);
    let _ = ui.await;

    let outcome = result?;
    let secs = started.elapsed().as_secs_f64().max(0.001);
    let sent = outcome.total_bytes - outcome.resumed_bytes;
    if outcome.total_bytes == 0 {
        println!("Sent to {}.", outcome.peer.name);
    } else {
        println!(
            "Sent {} to {} in {secs:.1} s ({}/s){}",
            human_bytes(outcome.total_bytes),
            outcome.peer.name,
            human_bytes((sent as f64 / secs) as u64),
            if outcome.resumed_bytes > 0 {
                format!(", {} resumed", human_bytes(outcome.resumed_bytes))
            } else {
                String::new()
            }
        );
    }
    Ok(())
}

/// `confirm`: the user is asked to compare codes before anything is sent.
async fn send_ui(mut rx: EventRx, confirm: bool) {
    let mut progress = ProgressLine::default();
    while let Some(event) = rx.recv().await {
        match event {
            Event::Connected {
                peer,
                direction: Direction::Send,
                code,
                ..
            } => {
                println!(
                    "Connected to {} ({}), verification code {}",
                    peer.name,
                    os_str(peer.os),
                    format_code(code)
                );
                if !confirm {
                    println!("Waiting for {} to accept...", peer.name);
                }
            }
            Event::ConfirmCode { peer, respond, .. } => {
                let ok = ask(&format!("Does {} show the same code? [y/N] ", peer.name)).await;
                let _ = respond.send(ok);
                if ok {
                    println!("Waiting for {} to accept...", peer.name);
                }
            }
            Event::TransferStarted {
                total_bytes,
                resumed_bytes,
                ..
            } => {
                progress.start(total_bytes, resumed_bytes);
                if resumed_bytes > 0 {
                    println!("Resuming: {} already there", human_bytes(resumed_bytes));
                }
            }
            Event::Progress {
                bytes_done,
                total_bytes,
                ..
            } => progress.update(bytes_done, total_bytes),
            Event::TransferFinished { .. } => progress.clear(),
            _ => {}
        }
    }
    progress.clear();
}

/// Turns `--to` into an address and, when known, the fingerprint to pin.
async fn resolve_target(
    me: &DeviceInfo,
    to: Option<&str>,
    expected_fp: Option<Fingerprint>,
    wait: u64,
) -> Result<(SocketAddr, Option<Fingerprint>)> {
    if let Some(to) = to {
        if let Ok(addr) = to.parse::<SocketAddr>() {
            return Ok((addr, expected_fp));
        }
        if let Ok(ip) = to.parse::<IpAddr>() {
            return Ok((SocketAddr::new(ip, DEFAULT_PORT), expected_fp));
        }
    }

    eprintln!("Looking for devices...");
    let peers = discovery::browse(Duration::from_secs(wait), Some(me.id)).await?;
    let wanted = to.map(str::to_lowercase);
    let matches: Vec<_> = peers
        .iter()
        .filter(|p| match &wanted {
            Some(q) => {
                p.device.name.to_lowercase().contains(q)
                    || p.device.id.to_hex().starts_with(q.as_str())
            }
            None => true,
        })
        .collect();
    match matches.as_slice() {
        [] if peers.is_empty() => bail!(
            "no devices found; run `onedrop receive` on the other device, or pass --to IP:PORT"
        ),
        [] => bail!(
            "no device matches {:?}; found: {}",
            to.unwrap_or_default(),
            names(&peers)
        ),
        [peer] => {
            if expected_fp.is_some_and(|fp| fp != peer.fingerprint) {
                bail!(
                    "{} does not have the fingerprint you gave",
                    peer.device.name
                );
            }
            Ok((peer.addrs[0], Some(peer.fingerprint)))
        }
        _ => bail!(
            "several devices match, pick one with --to: {}",
            names(&matches.iter().map(|p| (*p).clone()).collect::<Vec<_>>())
        ),
    }
}

fn names(peers: &[discovery::Peer]) -> String {
    peers
        .iter()
        .map(|p| p.device.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn local_ips() -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback() && !i.is_link_local() && i.ip().is_ipv4())
        .map(|i| i.ip())
        .collect();
    ips.sort();
    ips.dedup();
    ips
}

/// A single self-updating progress line on stderr.
#[derive(Default)]
struct ProgressLine {
    started: Option<Instant>,
    base: u64,
    last_draw: Option<Instant>,
    last_done: u64,
    total: u64,
    drawn: bool,
}

impl ProgressLine {
    fn start(&mut self, total: u64, already: u64) {
        *self = Self {
            started: Some(Instant::now()),
            base: already,
            total,
            last_done: already,
            ..Self::default()
        };
    }

    fn update(&mut self, done: u64, total: u64) {
        self.last_done = done;
        self.total = total;
        let now = Instant::now();
        if self
            .last_draw
            .is_some_and(|t| now - t < Duration::from_millis(100))
            && done < total
        {
            return;
        }
        self.last_draw = Some(now);
        let pct = if total == 0 {
            100.0
        } else {
            done as f64 * 100.0 / total as f64
        };
        eprint!(
            "\r  {pct:5.1}%  {} / {}  {}/s      ",
            human_bytes(done),
            human_bytes(total),
            human_bytes(self.rate())
        );
        self.drawn = true;
    }

    fn rate(&self) -> u64 {
        let secs = self.started.map_or(0.0, |t| t.elapsed().as_secs_f64());
        if secs < 0.05 {
            return 0;
        }
        (self.last_done.saturating_sub(self.base) as f64 / secs) as u64
    }

    fn summary(&self) -> String {
        let secs = self.started.map_or(0.0, |t| t.elapsed().as_secs_f64());
        format!(
            "{} in {secs:.1} s ({}/s)",
            human_bytes(self.total),
            human_bytes(self.rate())
        )
    }

    fn clear(&mut self) {
        if self.drawn {
            eprint!("\r{:70}\r", "");
            self.drawn = false;
        }
    }
}

fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
