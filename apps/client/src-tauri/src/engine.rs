//! The engine behind the UI. It owns this device's identity, the receiver,
//! discovery and every transfer, turns core events into [`Item`]s and sends
//! the UI a fresh [`Snapshot`] at most every 120 ms while something changes.
//!
//! One `std::sync::Mutex` guards all state. It is never held across an
//! `.await`, and nothing that takes it calls back into the engine.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use onedrop_core::discovery::{self, Advertiser, PeerEvent, kind_str, os_str};
use onedrop_core::events::{self, Event, OfferContent, OfferSummary};
use onedrop_core::net::{client_endpoint, server_endpoint};
use onedrop_core::receive::{Receiver, ReceiverConfig, STALE_PARTIAL_AGE, clean_stale_partials};
use onedrop_core::send::{Declined, OpenFile, Payload, SendOptions, send};
use onedrop_core::{APP_VERSION, Identity, local_device_info};
use onedrop_proto::sas::format_code;
use onedrop_proto::text::{MAX_NAME_CHARS, clean_label};
use onedrop_proto::{
    DEFAULT_PORT, DeclineReason, DeviceId, DeviceInfo, DeviceKind, Fingerprint, MAX_INLINE_TEXT,
    Os, TransferId,
};
use quinn::{Endpoint, VarInt};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{Notify, oneshot};

use crate::model::{
    Appearance, Dir, Item, Kind, Me, NetworkView, OpenedLink, PairingView, PeerView, Settings,
    SettingsView, SharedView, Snapshot, Status, TrustedDevice, Visibility,
};
use crate::store;

/// How often the UI may be refreshed.
const TICK: Duration = Duration::from_millis(120);
/// Items sent to the UI; older ones stay on disk.
const ITEMS_SHOWN: usize = 300;

/// Most devices listed at once, and addresses kept per device.
const MAX_PEERS: usize = 64;

/// Received or sent texts whose full text stays in the history.
const TEXTS_KEPT: usize = 100;
const MAX_PEER_ADDRS: usize = 6;
/// Paths opened with One Drop within this long of each other join one share.
#[cfg(desktop)]
const JOIN_SHARES: Duration = Duration::from_millis(1500);
/// Most paths in one share opened with One Drop.
#[cfg(desktop)]
const MAX_OPENED_PATHS: usize = 10_000;
/// Items kept in memory and history; older finished ones are dropped.
const MAX_ITEMS: usize = 500;
/// Devices remembered as checked by code.
const MAX_VERIFIED: usize = 500;
/// A connecting device is shown with its code only if no offer follows
/// this fast, which means its user is comparing codes.
const PAIRING_SHOW_AFTER: Duration = Duration::from_millis(700);
/// QUIC close code the sender uses when the user pauses or cancels.
const CLOSE_STOPPED: u32 = 1;

pub struct Engine {
    app: AppHandle,
    identity: Identity,
    data_dir: PathBuf,
    /// Where files go until the user picks a folder.
    default_save_dir: PathBuf,
    kind: DeviceKind,
    state: Mutex<State>,
    receiver: OnceLock<Arc<Receiver>>,
    /// The UI needs a new snapshot.
    dirty: AtomicBool,
    /// `history.json` needs saving.
    history_dirty: AtomicBool,
    next_id: AtomicU64,
    /// Starts mDNS browsing over, for when the network came back.
    rediscover: Notify,
    /// Keeps the device awake while files move.
    busy: crate::background::Busy,
}

#[derive(Default)]
struct State {
    settings: Settings,
    port: u16,
    peers: HashMap<String, Peer>,
    items: Vec<Item>,
    /// Incoming offers waiting for the user, by item id.
    offers: HashMap<String, oneshot::Sender<bool>>,
    /// Outgoing transfers in flight: their endpoint, so they can be stopped.
    sends: HashMap<String, Endpoint>,
    /// What the user asked a running transfer to become.
    stopping: HashMap<String, Status>,
    meters: HashMap<String, Meter>,
    advertiser: Option<Advertiser>,
    /// The user closed the app (Android back) with nothing moving: it is
    /// not advertised until it is on screen again, so others stop seeing it.
    away: bool,
    network: NetworkView,
    /// Outgoing transfers waiting for this user to compare the code, by
    /// item id, with the device they go to.
    confirms: HashMap<String, (oneshot::Sender<bool>, String)>,
    /// Devices connecting to this one, by device id, until their offer
    /// arrives or they leave.
    pairing: HashMap<String, Pairing>,
    /// Open files of outgoing items that have no paths, kept so a paused
    /// or broken send can go on; closed once the item is done or removed.
    opened: HashMap<String, Vec<OpenFile>>,
    /// What another app shared with One Drop, until the user picks a
    /// device, with a number that changes when another share replaces it.
    shared: Option<(u32, Outgoing)>,
    shares: u32,
    /// When paths were last opened with One Drop, so paths that come one
    /// launch at a time (Explorer starts One Drop once per item) join one
    /// share.
    shared_at: Option<Instant>,
    opened_link: Option<OpenedLink>,
}

struct Pairing {
    name: String,
    code: String,
    since: Instant,
}

#[derive(Debug, Clone)]
struct Peer {
    info: DeviceInfo,
    fingerprint: Option<Fingerprint>,
    addrs: Vec<SocketAddr>,
    trusted_only: bool,
    /// Added by address, not found by mDNS: discovery never removes it.
    manual: bool,
}

/// Smoothed transfer speed.
struct Meter {
    at: Instant,
    bytes: u64,
    speed: f64,
}

impl Meter {
    fn new(bytes: u64) -> Self {
        Self {
            at: Instant::now(),
            bytes,
            speed: 0.0,
        }
    }

    fn update(&mut self, bytes: u64) -> f64 {
        let dt = self.at.elapsed().as_secs_f64();
        if dt >= 0.4 {
            let now = bytes.saturating_sub(self.bytes) as f64 / dt;
            self.speed = if self.speed == 0.0 {
                now
            } else {
                self.speed * 0.6 + now * 0.4
            };
            self.at = Instant::now();
            self.bytes = bytes;
        }
        self.speed
    }
}

/// What the user wants to send.
#[derive(Debug, Clone)]
pub enum Outgoing {
    Paths(Vec<PathBuf>),
    /// Files already open, such as those a phone's file picker hands over.
    Open(Vec<OpenFile>),
    Text(String),
}

/// A device and the transfer started for it, or why none started.
pub type SendStart = (String, Result<String>);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairInfo {
    /// SVG path data for the QR code, one unit per module.
    pub qr_path: String,
    pub qr_size: u32,
    /// What the QR code holds.
    pub link: String,
    pub addresses: Vec<String>,
}

impl Engine {
    pub fn new(app: AppHandle) -> Result<Arc<Self>> {
        let data_dir = app.path().app_data_dir().context("no app data folder")?;
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let identity = Identity::load_or_create(&data_dir)?;
        let default_save_dir = default_save_dir(&app, &data_dir);
        let kind = if cfg!(any(target_os = "android", target_os = "ios")) {
            DeviceKind::Mobile
        } else {
            DeviceKind::Desktop
        };
        let state = State {
            settings: store::load_settings(&data_dir),
            items: store::load_history(&data_dir),
            ..State::default()
        };
        Ok(Arc::new(Self {
            app,
            identity,
            data_dir,
            default_save_dir,
            kind,
            state: Mutex::new(state),
            receiver: OnceLock::new(),
            dirty: AtomicBool::new(true),
            history_dirty: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            rediscover: Notify::new(),
            busy: Default::default(),
        }))
    }

    /// Starts listening, advertising, browsing and the UI refresh loop.
    pub fn start(self: &Arc<Self>) {
        let engine = self.clone();
        tauri::async_runtime::spawn(async move { engine.run_network().await });
        let engine = self.clone();
        tauri::async_runtime::spawn(async move { engine.run_ticks().await });
        #[cfg(target_os = "macos")]
        {
            let engine = self.clone();
            tauri::async_runtime::spawn(async move { engine.watch_local_network().await });
        }
    }

    fn st(&self) -> MutexGuard<'_, State> {
        // A panic elsewhere must not take the whole UI down with it.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes state and schedules a UI refresh.
    fn update<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let out = f(&mut self.st());
        self.dirty.store(true, Ordering::Relaxed);
        out
    }

    fn me(&self, st: &State) -> DeviceInfo {
        local_device_info(&self.identity, st.settings.name.as_deref(), self.kind)
    }

    /// Where received files go now.
    pub fn current_save_dir(&self) -> PathBuf {
        let st = self.st();
        self.save_dir(&st)
    }

    fn save_dir(&self, st: &State) -> PathBuf {
        st.settings
            .save_dir
            .clone()
            .filter(|dir| check_save_dir(dir).is_ok())
            .unwrap_or_else(|| self.default_save_dir.clone())
    }

    // ---- network ----------------------------------------------------------

    async fn run_network(self: Arc<Self>) {
        let endpoint = server_endpoint(&self.identity, DEFAULT_PORT)
            .or_else(|_| server_endpoint(&self.identity, 0));
        let endpoint = match endpoint {
            Ok(endpoint) => endpoint,
            Err(err) => {
                tracing::error!("cannot listen: {err:#}");
                self.update(|st| {
                    st.network.problem = Some(format!(
                        "One Drop cannot listen on this network, so nothing can arrive: {err}"
                    ));
                });
                return;
            }
        };
        let port = endpoint.local_addr().map(|a| a.port()).unwrap_or(0);
        let (device, save_dir) = {
            let st = self.st();
            (self.me(&st), self.save_dir(&st))
        };
        if let Err(err) = std::fs::create_dir_all(&save_dir) {
            tracing::warn!("creating {}: {err}", save_dir.display());
        }
        {
            // Before the receiver starts, so it never resumes a file that
            // is being deleted.
            let save_dir = save_dir.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                clean_stale_partials(&save_dir, STALE_PARTIAL_AGE)
            })
            .await;
        }
        let (tx, mut rx) = events::channel();
        let receiver = Arc::new(Receiver::new(
            endpoint,
            ReceiverConfig {
                save_dir,
                device,
                fingerprint: self.identity.fingerprint(),
            },
            tx,
        ));
        let _ = self.receiver.set(receiver.clone());
        self.sync_trusted();
        self.update(|st| {
            st.port = port;
            st.network.listening = true;
        });
        tauri::async_runtime::spawn(async move { receiver.run().await });
        let engine = self.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(event) = rx.recv().await {
                engine.on_incoming(event);
            }
        });
        self.readvertise();
        self.discover().await;
    }

    /// Advertises this device as the settings say: re-announces in place
    /// when it is already advertised, stops when hidden.
    fn readvertise(&self) {
        let mut st = self.st();
        self.dirty.store(true, Ordering::Relaxed);
        if st.port == 0 {
            return;
        }
        if st.settings.visibility == Visibility::Hidden || st.away {
            st.advertiser = None;
            return;
        }
        let me = self.me(&st);
        let fp = self.identity.fingerprint();
        let port = st.port;
        let trusted_only = st.settings.visibility == Visibility::Trusted;
        let result = match st.advertiser.as_mut() {
            Some(adv) => adv.update(&me, &fp, port, trusted_only),
            None => discovery::advertise_with(&me, &fp, port, trusted_only).map(|adv| {
                st.advertiser = Some(adv);
            }),
        };
        if let Err(err) = result {
            tracing::warn!("advertising failed: {err:#}");
            st.network.problem = Some(format!(
                "Other devices may not see this one ({err}). They can still connect by address."
            ));
        }
    }

    async fn discover(self: Arc<Self>) {
        let me = self.identity.device_id();
        loop {
            match discovery::watch(Some(me)) {
                Ok(mut watcher) => {
                    self.update(|st| st.network.discovery = true);
                    loop {
                        tokio::select! {
                            event = watcher.next() => match event {
                                Some(event) => self.on_peer(event),
                                None => {
                                    tracing::warn!("mDNS browsing stopped; restarting");
                                    break;
                                }
                            },
                            _ = self.rediscover.notified() => break,
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!("mDNS browsing failed: {err:#}");
                    self.update(|st| {
                        st.network.discovery = false;
                        st.network.problem = Some(format!(
                            "Cannot look for devices on this network ({err}). Connect by address instead."
                        ));
                    });
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                _ = self.rediscover.notified() => {}
            }
        }
    }

    /// Announces and browses afresh. What was sent while the network was
    /// out of reach is lost, and mDNS waits longer and longer before it asks
    /// again, so starting over finds devices at once.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn restart_discovery(&self) {
        self.st().advertiser = None;
        self.readvertise();
        self.rediscover.notify_one();
    }

    /// Keeps `network.local_network_blocked` current. Checks often while
    /// blocked, so the warning goes away soon after the user allows access,
    /// and rarely once devices are showing up anyway.
    #[cfg(target_os = "macos")]
    async fn watch_local_network(self: Arc<Self>) {
        let mut was_blocked = false;
        loop {
            let blocked = crate::localnet::blocked() == Some(true);
            if blocked != was_blocked {
                if blocked {
                    tracing::warn!("macOS is blocking the local network for One Drop");
                }
                self.update(|st| st.network.local_network_blocked = blocked);
                if was_blocked {
                    tracing::info!("local network access allowed; looking for devices again");
                    self.restart_discovery();
                }
                was_blocked = blocked;
            }
            let found_some = self.st().peers.values().any(|p| !p.manual);
            let wait = match (blocked, found_some) {
                (true, _) => 2,
                (false, false) => 15,
                (false, true) => 60,
            };
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    }

    fn on_peer(&self, event: PeerEvent) {
        self.update(|st| match event {
            PeerEvent::Found(found) => {
                let id = found.device.id.to_hex();
                if !st.peers.contains_key(&id) && st.peers.len() >= MAX_PEERS {
                    // Strangers cannot crowd out a trusted device.
                    let trusted = |id: &str| st.settings.trusted.iter().any(|t| t.id == id);
                    let spare = trusted(&id)
                        .then(|| {
                            st.peers
                                .iter()
                                .find(|(pid, p)| !p.manual && !trusted(pid))
                                .map(|(pid, _)| pid.clone())
                        })
                        .flatten();
                    match spare {
                        Some(spare) => {
                            st.peers.remove(&spare);
                        }
                        None => {
                            tracing::info!("too many devices nearby; not listing more");
                            return;
                        }
                    }
                }
                // A device's fingerprint never changes (its id is made from
                // it), so a record that names a listed device with another
                // fingerprint is forged: keep the one already listed. Sends
                // pin the fingerprint, so a forged one could only make them
                // fail.
                if let Some(known) = st.peers.get(&id).and_then(|p| p.fingerprint)
                    && known != found.fingerprint
                {
                    tracing::warn!("ignoring a record for {id} with another fingerprint");
                    return;
                }
                // A device we first reached by address is now discovered.
                st.peers
                    .retain(|_, p| !(p.manual && p.info.id == found.device.id));
                // Known addresses still announced come first, then new ones,
                // then known ones no longer announced (the device may have
                // moved, or the record may be forged). A forged record can
                // add a wrong address but not remove the right one, and
                // sends pin the fingerprint, so a wrong address only fails.
                let old = st
                    .peers
                    .get(&id)
                    .map(|p| p.addrs.clone())
                    .unwrap_or_default();
                let (still, gone): (Vec<_>, Vec<_>) =
                    old.into_iter().partition(|a| found.addrs.contains(a));
                let mut addrs = still;
                for addr in found.addrs.into_iter().chain(gone) {
                    if !addrs.contains(&addr) {
                        addrs.push(addr);
                    }
                }
                addrs.truncate(MAX_PEER_ADDRS);
                st.peers.insert(
                    id,
                    Peer {
                        info: found.device,
                        fingerprint: Some(found.fingerprint),
                        addrs,
                        trusted_only: found.trusted_only,
                        manual: false,
                    },
                );
            }
            PeerEvent::Lost(id) => {
                let id = id.to_hex();
                if st.peers.get(&id).is_some_and(|p| !p.manual) {
                    st.peers.remove(&id);
                }
            }
        });
    }

    // ---- ticks ------------------------------------------------------------

    async fn run_ticks(self: Arc<Self>) {
        let mut n: u64 = 0;
        loop {
            tokio::time::sleep(TICK).await;
            n += 1;
            if n.is_multiple_of(16) {
                self.housekeeping();
            }
            if self.st().pairing.values().any(|p| {
                p.since.elapsed() >= PAIRING_SHOW_AFTER
                    && p.since.elapsed() < PAIRING_SHOW_AFTER + TICK
            }) {
                self.dirty.store(true, Ordering::Relaxed);
            }
            if n % 16 == 8 && self.history_dirty.swap(false, Ordering::Relaxed) {
                self.save_history();
            }
            if n.is_multiple_of(8) {
                let busy = {
                    let mut st = self.st();
                    // Close files picked for sends that can no longer go on.
                    let State { items, opened, .. } = &mut *st;
                    opened.retain(|id, _| {
                        items.iter().any(|i| {
                            i.id == *id
                                && !matches!(
                                    i.status,
                                    Status::Done | Status::Cancelled | Status::Declined
                                )
                        })
                    });
                    items.iter().any(|i| i.status == Status::Active)
                };
                self.busy.set(&self.app, busy);
            }
            if self.dirty.swap(false, Ordering::Relaxed) {
                let snapshot = self.snapshot();
                if let Err(err) = self.app.emit("state", &snapshot) {
                    tracing::warn!("emitting state: {err}");
                }
            }
        }
    }

    /// Expires offers the receiver gave up on and zeroes stalled speeds.
    fn housekeeping(&self) {
        let mut st = self.st();
        let expired: Vec<String> = st
            .offers
            .iter()
            .filter(|(_, tx)| tx.is_closed())
            .map(|(id, _)| id.clone())
            .collect();
        let mut changed = !expired.is_empty();
        for id in expired {
            st.offers.remove(&id);
            if let Some(item) = item_mut(&mut st.items, &id) {
                set_status(item, Status::Failed);
                item.error = Some("The request expired. Ask them to send it again.".into());
                forget_offer_details(item);
            }
        }
        // A connection that went quiet without saying goodbye.
        let before = st.pairing.len();
        st.pairing.retain(|_, p| {
            p.since.elapsed() < onedrop_core::send::CONFIRM_TIMEOUT + Duration::from_secs(30)
        });
        changed |= st.pairing.len() != before;
        // Keep history bounded: drop the oldest finished items.
        while st.items.len() > MAX_ITEMS {
            match st.items.iter().rposition(|i| !i.status.is_running()) {
                Some(oldest) => {
                    st.items.remove(oldest);
                    changed = true;
                }
                None => break,
            }
        }
        let State { items, meters, .. } = &mut *st;
        // Keep the full text of the newest texts only; older ones keep their
        // preview.
        for item in items
            .iter_mut()
            .filter(|i| i.text.is_some())
            .skip(TEXTS_KEPT)
        {
            item.text = None;
            changed = true;
        }
        for item in items.iter_mut().filter(|i| i.status == Status::Active) {
            if item.speed > 0.0
                && meters
                    .get(&item.id)
                    .is_none_or(|m| m.at.elapsed() > Duration::from_secs(2))
            {
                item.speed = 0.0;
                changed = true;
            }
        }
        drop(st);
        if changed {
            self.dirty.store(true, Ordering::Relaxed);
            self.history_dirty.store(true, Ordering::Relaxed);
        }
    }

    fn save_history(&self) {
        let items = self.st().items.clone();
        if let Err(err) = store::save_history(&self.data_dir, &items) {
            tracing::warn!("saving history: {err:#}");
        }
    }

    fn save_settings(&self) {
        let settings = self.st().settings.clone();
        if let Err(err) = store::save_settings(&self.data_dir, &settings) {
            tracing::warn!("saving settings: {err:#}");
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut st = self.st();
        let me = self.me(&st);
        let trusted: HashSet<&str> = st.settings.trusted.iter().map(|t| t.id.as_str()).collect();
        let mut peers: Vec<PeerView> = st
            .peers
            .iter()
            .filter(|(id, p)| !p.trusted_only || trusted.contains(id.as_str()))
            .map(|(id, p)| PeerView {
                id: id.clone(),
                name: p.info.name.clone(),
                os: os_str(p.info.os),
                kind: kind_str(p.info.kind),
                addrs: p.addrs.iter().map(ToString::to_string).collect(),
                trusted: trusted.contains(id.as_str()),
                manual: p.manual,
                name_clash: !trusted.contains(id.as_str())
                    && st
                        .settings
                        .trusted
                        .iter()
                        .any(|t| t.name.trim().eq_ignore_ascii_case(p.info.name.trim())),
            })
            .collect();
        peers.sort_by_key(|p| (p.name.to_lowercase(), p.id.clone()));
        let port = st.port;
        let mut snapshot = Snapshot {
            me: Me {
                id: me.id.to_hex(),
                name: me.name,
                os: os_str(me.os),
                kind: kind_str(me.kind),
                fingerprint: short_fingerprint(&self.identity.fingerprint()),
                addresses: if port == 0 {
                    Vec::new()
                } else {
                    local_ips()
                        .iter()
                        .map(|ip| format!("{ip}:{port}"))
                        .collect()
                },
                version: APP_VERSION,
            },
            settings: SettingsView {
                name: st
                    .settings
                    .name
                    .clone()
                    .unwrap_or_else(|| onedrop_core::friendly_name(&self.identity.device_id())),
                appearance: st.settings.appearance,
                visibility: st.settings.visibility,
                auto_accept: st.settings.auto_accept,
                save_dir: self.save_dir(&st).display().to_string(),
                trusted: st.settings.trusted.clone(),
                check_updates: st.settings.check_updates,
            },
            peers,
            items: Vec::new(),
            network: st.network.clone(),
            pairing: st
                .pairing
                .iter()
                .filter(|(_, p)| p.since.elapsed() >= PAIRING_SHOW_AFTER)
                .map(|(id, p)| PairingView {
                    peer_id: id.clone(),
                    peer_name: p.name.clone(),
                    code: p.code.clone(),
                })
                .collect(),
            shared: st.shared.as_ref().map(|(id, what)| shared_view(*id, what)),
            opened_link: st.opened_link.clone(),
        };
        // Full texts stay here; the UI shows the preview and copies through
        // a command, so a few long texts cannot slow every refresh.
        snapshot.items = st
            .items
            .iter_mut()
            .take(ITEMS_SHOWN)
            .map(|item| {
                let text = item.text.take();
                let view = item.clone();
                item.text = text;
                view
            })
            .collect();
        snapshot
    }

    // ---- receiving --------------------------------------------------------

    fn on_incoming(&self, event: Event) {
        match event {
            Event::IncomingOffer {
                peer,
                fingerprint,
                offer,
                code,
                respond,
            } => self.on_offer(peer, fingerprint, offer, code, respond),
            Event::TextReceived { peer, text } => {
                let peer_id = peer.id.to_hex();
                self.update(|st| {
                    let pending = st.items.iter_mut().find(|i| {
                        i.dir == Dir::In
                            && i.kind == Kind::Text
                            && i.peer_id == peer_id
                            && i.status == Status::Active
                            && i.text.as_deref() == Some(text.as_str())
                    });
                    if let Some(item) = pending {
                        set_status(item, Status::Done);
                    }
                });
                self.history_dirty.store(true, Ordering::Relaxed);
            }
            Event::TransferStarted {
                transfer_id,
                total_bytes,
                resumed_bytes,
                ..
            } => {
                let id = transfer_id.to_hex();
                self.update(|st| {
                    st.meters.insert(id.clone(), Meter::new(resumed_bytes));
                    if let Some(item) = item_mut(&mut st.items, &id) {
                        set_status(item, Status::Active);
                        item.total_bytes = total_bytes;
                        item.resumed_bytes = resumed_bytes;
                        item.done_bytes = resumed_bytes;
                        item.code = None;
                        item.peer_fingerprint = None;
                    }
                });
            }
            Event::Progress {
                transfer_id,
                bytes_done,
                total_bytes,
                ..
            } => {
                let id = transfer_id.to_hex();
                self.update(|st| {
                    let speed = st
                        .meters
                        .entry(id.clone())
                        .or_insert_with(|| Meter::new(bytes_done))
                        .update(bytes_done);
                    if let Some(item) = item_mut(&mut st.items, &id) {
                        item.done_bytes = bytes_done;
                        item.total_bytes = total_bytes;
                        item.speed = speed;
                    }
                });
            }
            Event::FileSaved { transfer_id, path } => {
                let id = transfer_id.to_hex();
                self.update(|st| {
                    let base = self.save_dir(st);
                    if let Some(item) = item_mut(&mut st.items, &id)
                        && item.location.is_none()
                    {
                        // The top-level file or folder, as saved (it may have
                        // been renamed to avoid a clash).
                        let top = path
                            .strip_prefix(&base)
                            .ok()
                            .and_then(|rel| rel.components().next())
                            .map(|c| base.join(c));
                        item.location = Some(top.unwrap_or(path));
                    }
                });
            }
            Event::TransferFinished {
                transfer_id,
                result,
                ..
            } => {
                let id = transfer_id.to_hex();
                let received = self.update(|st| {
                    let stop = st.stopping.remove(&id);
                    st.meters.remove(&id);
                    let item = item_mut(&mut st.items, &id)?;
                    item.speed = 0.0;
                    item.code = None;
                    match result {
                        Ok(()) => {
                            set_status(item, Status::Done);
                            item.done_bytes = item.total_bytes;
                            item.error = None;
                            return Some((item.name.clone(), item.peer_name.clone()));
                        }
                        Err(_) if stop == Some(Status::Cancelled) => {
                            set_status(item, Status::Cancelled);
                            item.error = None;
                        }
                        Err(err) => {
                            let lower = err.to_lowercase();
                            if lower.contains("cancel") {
                                set_status(item, Status::Cancelled);
                                item.error = Some(format!("{} cancelled it", item.peer_name));
                            } else if lower.contains("paused by the sender") {
                                set_status(item, Status::Interrupted);
                                item.error = Some(format!(
                                    "Paused by {}. It continues when they resume.",
                                    item.peer_name
                                ));
                            } else {
                                set_status(item, Status::Interrupted);
                                item.error = Some(format!(
                                    "{}. It continues when {} sends it again.",
                                    friendly(&err, &item.peer_name),
                                    item.peer_name
                                ));
                            }
                        }
                    }
                    None
                });
                self.history_dirty.store(true, Ordering::Relaxed);
                if let Some((name, from)) = received {
                    self.notify(&format!("Received {name}"), &format!("From {from}"));
                }
            }
            Event::Connected {
                peer,
                fingerprint,
                code,
                ..
            } => {
                let id = fingerprint.device_id().to_hex();
                self.update(|st| {
                    let trusted = st.settings.trusted.iter().any(|t| t.id == id);
                    // In trusted-only mode strangers are turned away anyway.
                    if st.settings.visibility == Visibility::Trusted && !trusted {
                        return;
                    }
                    st.pairing.insert(
                        id,
                        Pairing {
                            name: peer.name,
                            code: format_code(code),
                            since: Instant::now(),
                        },
                    );
                });
            }
            Event::Disconnected { fingerprint } => {
                let id = fingerprint.device_id().to_hex();
                self.update(|st| st.pairing.remove(&id));
            }
            Event::OfferWithdrawn { transfer_id } => {
                let id = transfer_id.to_hex();
                self.update(|st| {
                    st.offers.remove(&id);
                    // Accepted a moment too late counts too: no data came.
                    st.meters.remove(&id);
                    if let Some(item) = item_mut(&mut st.items, &id)
                        && matches!(item.status, Status::Waiting | Status::Active)
                    {
                        set_status(item, Status::Cancelled);
                        item.speed = 0.0;
                        item.code = None;
                        item.error =
                            Some(format!("{} stopped before you answered", item.peer_name));
                        forget_offer_details(item);
                    }
                });
                self.history_dirty.store(true, Ordering::Relaxed);
            }
            Event::ConfirmCode { .. } => {}
        }
    }

    fn on_offer(
        &self,
        peer: DeviceInfo,
        fingerprint: Fingerprint,
        offer: OfferSummary,
        code: u32,
        respond: oneshot::Sender<bool>,
    ) {
        let peer_id = fingerprint.device_id().to_hex();
        let peer_name = peer.name.clone();
        let mut item = Item {
            id: offer.transfer_id.to_hex(),
            dir: Dir::In,
            kind: Kind::File,
            name: String::new(),
            count: 0,
            text: None,
            peer_id: peer_id.clone(),
            peer_name: peer.name.clone(),
            total_bytes: 0,
            done_bytes: 0,
            resumed_bytes: 0,
            speed: 0.0,
            status: Status::Waiting,
            error: None,
            code: Some(format_code(code)),
            at: now_ms(),
            sources: Vec::new(),
            location: None,
            peer_fingerprint: Some(short_fingerprint(&fingerprint)),
            peer_trusted: false,
            name_clash: false,
            confirm: false,
        };
        match offer.content {
            OfferContent::Text(text) => {
                item.kind = Kind::Text;
                item.name = preview(&text);
                item.text = Some(text);
            }
            OfferContent::Files {
                tops,
                top_count,
                folder,
                files,
                total_bytes,
                ..
            } => {
                let name = tops.into_iter().next().unwrap_or_default();
                (item.kind, item.name, item.count) = match (top_count, folder) {
                    (1, true) => (Kind::Folder, name, clamp_u32(files)),
                    (1, false) => (Kind::File, name, 1),
                    _ => (Kind::Files, format!("{top_count} items"), clamp_u32(files)),
                };
                item.total_bytes = total_bytes;
            }
        }

        let (ask, settings_changed) = self.update(|st| {
            st.pairing.remove(&peer_id);
            let mut settings_changed = false;
            let trusted = match st.settings.trusted.iter_mut().find(|t| t.id == peer_id) {
                Some(t) => {
                    if t.name != peer.name {
                        t.name = peer.name.clone();
                        settings_changed = true;
                    }
                    true
                }
                None => false,
            };
            item.peer_trusted = trusted;
            // A stranger using the name of a device the user trusts.
            item.name_clash = !trusted
                && st
                    .settings
                    .trusted
                    .iter()
                    .any(|t| t.name.trim().eq_ignore_ascii_case(peer.name.trim()));
            // A new try of a transfer that dropped replaces the old entry.
            st.items.retain(|i| {
                !(i.dir == Dir::In
                    && i.status == Status::Interrupted
                    && i.peer_id == item.peer_id
                    && i.name == item.name)
            });
            let mut ask = false;
            if st.settings.visibility == Visibility::Trusted && !trusted {
                let _ = respond.send(false);
                set_status(&mut item, Status::Declined);
                forget_offer_details(&mut item);
                item.error = Some("Declined: only trusted devices can send to you".into());
                // One such note is enough, the newest; strangers knocking
                // again and again, with new identities too, must not fill
                // the history.
                st.items.retain(|i| {
                    !(i.dir == Dir::In
                        && i.status == Status::Declined
                        && i.error.as_deref() == item.error.as_deref())
                });
            } else if trusted && st.settings.auto_accept {
                let _ = respond.send(true);
                set_status(&mut item, Status::Active);
                item.code = None;
                item.peer_fingerprint = None;
            } else {
                st.offers.insert(item.id.clone(), respond);
                ask = true;
            }
            st.items.insert(0, item);
            (ask, settings_changed)
        });
        self.history_dirty.store(true, Ordering::Relaxed);
        if settings_changed {
            self.save_settings();
        }
        if ask {
            self.ask_attention();
            self.notify(
                &format!("{peer_name} wants to send you something"),
                "Open One Drop to accept or decline.",
            );
        }
    }

    /// A system notification, on computers, when One Drop is not in front.
    fn notify(&self, title: &str, body: &str) {
        #[cfg(desktop)]
        {
            use tauri_plugin_notification::NotificationExt;
            let in_front = self.app.get_webview_window("main").is_some_and(|w| {
                w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false)
            });
            if !in_front
                && let Err(err) = self
                    .app
                    .notification()
                    .builder()
                    .title(title)
                    .body(body)
                    .show()
            {
                tracing::warn!("notification: {err}");
            }
        }
        #[cfg(mobile)]
        let _ = (title, body);
    }

    fn ask_attention(&self) {
        #[cfg(desktop)]
        if let Some(window) = self.app.get_webview_window("main")
            && !window.is_focused().unwrap_or(false)
        {
            // Hidden in the tray, the window could not show the question at
            // all, and a tray icon is easy to miss (or absent).
            if !window.is_visible().unwrap_or(true) {
                let _ = window.unminimize();
                let _ = window.show();
            }
            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
        }
    }

    pub fn respond(&self, id: &str, accept: bool, trust: bool) -> Result<()> {
        let mut trust_changed = false;
        self.update(|st| -> Result<()> {
            let tx = st
                .offers
                .remove(id)
                .ok_or_else(|| anyhow!("That request is no longer waiting"))?;
            let item = item_mut(&mut st.items, id).ok_or_else(|| anyhow!("No such transfer"))?;
            item.code = None;
            if !accept {
                let _ = tx.send(false);
                set_status(item, Status::Declined);
                forget_offer_details(item);
                return Ok(());
            }
            // Never trust a device that only borrowed a trusted one's name.
            let trust = trust && !item.name_clash;
            item.peer_fingerprint = None;
            if tx.send(true).is_err() {
                set_status(item, Status::Failed);
                item.error = Some("The request expired. Ask them to send it again.".into());
                forget_offer_details(item);
                return Ok(());
            }
            set_status(item, Status::Active);
            if trust {
                let (peer_id, peer_name) = (item.peer_id.clone(), item.peer_name.clone());
                let (os, kind) = st
                    .peers
                    .get(&peer_id)
                    .map(|p| (os_str(p.info.os), kind_str(p.info.kind)))
                    .unwrap_or(("other", "desktop"));
                if !st.settings.trusted.iter().any(|t| t.id == peer_id) {
                    st.settings.trusted.push(TrustedDevice {
                        id: peer_id,
                        name: peer_name,
                        os: os.into(),
                        kind: kind.into(),
                    });
                    trust_changed = true;
                }
            }
            Ok(())
        })?;
        self.history_dirty.store(true, Ordering::Relaxed);
        if trust_changed {
            self.save_settings();
            self.sync_trusted();
        }
        Ok(())
    }

    /// Tells the receiver which devices are trusted, so they skip the
    /// limits meant for strangers.
    fn sync_trusted(&self) {
        let Some(receiver) = self.receiver.get() else {
            return;
        };
        let ids: Vec<DeviceId> = self
            .st()
            .settings
            .trusted
            .iter()
            .filter_map(|t| DeviceId::from_hex(&t.id).ok())
            .collect();
        receiver.set_trusted(ids);
    }

    /// The user compared the code for an outgoing transfer (`ok`), or saw
    /// a different one.
    pub fn confirm_code(&self, id: &str, ok: bool) -> Result<()> {
        let (tx, peer_id) = self
            .update(|st| {
                let found = st.confirms.remove(id);
                if let Some(item) = item_mut(&mut st.items, id) {
                    item.confirm = false;
                }
                found
            })
            .ok_or_else(|| anyhow!("That transfer is no longer waiting"))?;
        if !ok {
            drop(tx);
            return self.cancel(id);
        }
        if tx.send(true).is_ok() {
            self.mark_verified(peer_id);
        }
        Ok(())
    }

    // ---- sending ----------------------------------------------------------

    /// Starts sending to a peer; returns the new item's id.
    pub fn send_to(self: &Arc<Self>, peer_id: &str, what: Outgoing) -> Result<String> {
        let peer_name = self
            .st()
            .peers
            .get(peer_id)
            .map(|p| p.info.name.clone())
            .ok_or_else(|| anyhow!("That device is not around any more"))?;
        let id = format!(
            "s{:x}{:04x}",
            now_ms(),
            self.next_id.fetch_add(1, Ordering::Relaxed) & 0xffff
        );
        let mut item = Item {
            id: id.clone(),
            dir: Dir::Out,
            kind: Kind::File,
            name: String::new(),
            count: 0,
            text: None,
            peer_id: peer_id.to_owned(),
            peer_name,
            total_bytes: 0,
            done_bytes: 0,
            resumed_bytes: 0,
            speed: 0.0,
            status: Status::Connecting,
            error: None,
            code: None,
            at: now_ms(),
            sources: Vec::new(),
            location: None,
            peer_fingerprint: None,
            peer_trusted: false,
            name_clash: false,
            confirm: false,
        };
        match &what {
            Outgoing::Text(text) => {
                ensure!(!text.trim().is_empty(), "Type something to send");
                ensure!(
                    text.len() <= MAX_INLINE_TEXT,
                    "That text is too long for a message (256 KB at most). Save it to a file and send the file."
                );
                item.kind = Kind::Text;
                item.name = preview(text);
                item.text = Some(text.clone());
            }
            Outgoing::Paths(paths) => {
                ensure!(!paths.is_empty(), "Nothing to send");
                if let [path] = paths.as_slice() {
                    let meta = std::fs::metadata(path)
                        .with_context(|| format!("Cannot read {}", path.display()))?;
                    item.name = file_name(path);
                    if meta.is_dir() {
                        item.kind = Kind::Folder;
                    } else {
                        item.count = 1;
                        item.total_bytes = meta.len();
                    }
                } else {
                    item.kind = Kind::Files;
                    item.name = format!("{} items", paths.len());
                }
                item.sources = paths.clone();
            }
            Outgoing::Open(files) => {
                ensure!(!files.is_empty(), "Nothing to send");
                let sizes: u64 = files
                    .iter()
                    .filter_map(|f| f.file.metadata().ok())
                    .map(|m| m.len())
                    .sum();
                if let [file] = files.as_slice() {
                    item.name = file.name.clone();
                    item.count = 1;
                } else {
                    item.kind = Kind::Files;
                    item.name = format!("{} items", files.len());
                    item.count = clamp_u32(files.len() as u64);
                }
                item.total_bytes = sizes;
            }
        }
        let opened = match &what {
            Outgoing::Open(files) => Some(files.clone()),
            _ => None,
        };
        self.update(|st| {
            if let Some(files) = opened {
                st.opened.insert(id.clone(), files);
            }
            st.items.insert(0, item);
        });
        self.launch_send(id.clone(), peer_id, what)?;
        Ok(id)
    }

    fn launch_send(self: &Arc<Self>, id: String, peer_id: &str, what: Outgoing) -> Result<()> {
        let peer = self
            .st()
            .peers
            .get(peer_id)
            .cloned()
            .ok_or_else(|| anyhow!("That device is not around any more"))?;
        let payload = match what {
            Outgoing::Paths(paths) => Payload::Paths(paths),
            Outgoing::Open(files) => Payload::Open(files),
            Outgoing::Text(text) => Payload::Text(text),
        };
        let engine = self.clone();
        tauri::async_runtime::spawn(async move { engine.run_send(id, peer, payload).await });
        Ok(())
    }

    async fn run_send(self: Arc<Self>, id: String, peer: Peer, payload: Payload) {
        let endpoint = match client_endpoint() {
            Ok(endpoint) => endpoint,
            Err(err) => return self.finish_send(&id, Err(err)),
        };
        let stopped_early = {
            let mut st = self.st();
            st.sends.insert(id.clone(), endpoint.clone());
            st.stopping.contains_key(&id)
        };
        let me = {
            let st = self.st();
            self.me(&st)
        };
        // Ask the user to compare codes unless they already did for this
        // device, or trust it.
        let opts = SendOptions {
            confirm: !peer
                .fingerprint
                .is_some_and(|fp| self.is_verified(&fp.device_id().to_hex())),
            ..SendOptions::default()
        };
        let (tx, mut rx) = events::channel();
        let mut result = Err(anyhow!("no address for {}", peer.info.name));
        if stopped_early {
            result = Err(anyhow!("stopped"));
        }
        for addr in peer.addrs.iter().copied() {
            if stopped_early || self.st().stopping.contains_key(&id) {
                break;
            }
            let mut connected = false;
            let attempt = send(
                &self.identity,
                &me,
                &endpoint,
                addr,
                peer.fingerprint,
                payload.clone(),
                &opts,
                &tx,
            );
            tokio::pin!(attempt);
            result = loop {
                tokio::select! {
                    r = &mut attempt => break r,
                    Some(event) = rx.recv() => {
                        connected |= matches!(event, Event::Connected { .. });
                        self.on_send_event(&id, addr, event);
                    }
                }
            };
            while let Ok(event) = rx.try_recv() {
                connected |= matches!(event, Event::Connected { .. });
                self.on_send_event(&id, addr, event);
            }
            // Only try the next address if this one never answered.
            if result.is_ok() || connected {
                break;
            }
        }
        self.finish_send(&id, result.map(|outcome| outcome.total_bytes));
    }

    fn is_verified(&self, device_id: &str) -> bool {
        let st = self.st();
        st.settings.trusted.iter().any(|t| t.id == device_id)
            || st.settings.verified.iter().any(|v| v == device_id)
    }

    fn on_send_event(&self, id: &str, addr: SocketAddr, event: Event) {
        match event {
            Event::ConfirmCode {
                fingerprint,
                code,
                respond,
                ..
            } => {
                let device_id = fingerprint.device_id().to_hex();
                // A device added by address may turn out to be one the user
                // already checked.
                if self.is_verified(&device_id) {
                    let _ = respond.send(true);
                    return;
                }
                self.update(|st| {
                    if let Some(item) = item_mut(&mut st.items, id) {
                        item.confirm = true;
                        item.code = Some(format_code(code));
                    }
                    st.confirms.insert(id.to_owned(), (respond, device_id));
                });
                self.ask_attention();
                self.notify(
                    "Check the code",
                    "Open One Drop and compare the code before anything is sent.",
                );
            }
            Event::Connected {
                peer,
                fingerprint,
                code,
                ..
            } => {
                let code = format_code(code);
                let real_id = fingerprint.device_id().to_hex();
                self.update(|st| {
                    let Some(item) = item_mut(&mut st.items, id) else {
                        return;
                    };
                    set_status(item, Status::Asking);
                    item.code = Some(code);
                    item.peer_name = peer.name.clone();
                    let old_id = std::mem::replace(&mut item.peer_id, real_id.clone());
                    // A device added by address now has a real identity.
                    if old_id != real_id && st.peers.get(&old_id).is_some_and(|p| p.manual) {
                        st.peers.remove(&old_id);
                        st.peers.entry(real_id).or_insert(Peer {
                            info: peer,
                            fingerprint: Some(fingerprint),
                            addrs: vec![addr],
                            trusted_only: false,
                            manual: true,
                        });
                    }
                });
            }
            Event::TransferStarted {
                total_bytes,
                resumed_bytes,
                ..
            } => self.update(|st| {
                st.meters.insert(id.to_owned(), Meter::new(resumed_bytes));
                if let Some(item) = item_mut(&mut st.items, id) {
                    set_status(item, Status::Active);
                    item.code = None;
                    item.total_bytes = total_bytes;
                    item.resumed_bytes = resumed_bytes;
                    item.done_bytes = resumed_bytes;
                }
            }),
            Event::Progress {
                bytes_done,
                total_bytes,
                ..
            } => self.update(|st| {
                let speed = st
                    .meters
                    .entry(id.to_owned())
                    .or_insert_with(|| Meter::new(bytes_done))
                    .update(bytes_done);
                if let Some(item) = item_mut(&mut st.items, id) {
                    item.done_bytes = bytes_done;
                    item.total_bytes = total_bytes;
                    item.speed = speed;
                }
            }),
            _ => {}
        }
    }

    fn finish_send(&self, id: &str, result: Result<u64>) {
        self.update(|st| {
            st.sends.remove(id);
            st.meters.remove(id);
            st.confirms.remove(id);
            if let Some(item) = item_mut(&mut st.items, id) {
                item.confirm = false;
            }
            let stop = st.stopping.remove(id);
            let Some(item) = item_mut(&mut st.items, id) else {
                return;
            };
            item.speed = 0.0;
            item.code = None;
            match result {
                Ok(total) => {
                    st.opened.remove(id);
                    set_status(item, Status::Done);
                    item.total_bytes = total;
                    item.done_bytes = total;
                    item.error = None;
                }
                Err(_) if stop.is_some() => {
                    set_status(item, stop.unwrap_or(Status::Cancelled));
                    item.error = None;
                }
                Err(err) => {
                    if let Some(declined) = err.downcast_ref::<Declined>() {
                        set_status(item, Status::Declined);
                        item.error = match declined.reason {
                            DeclineReason::NoSpace => {
                                Some(format!("{} does not have enough free space", declined.peer))
                            }
                            DeclineReason::Busy => Some(format!("{} is busy", declined.peer)),
                            _ => None,
                        };
                        return;
                    }
                    let message = format!("{err:#}");
                    if message.to_lowercase().contains("cancel") {
                        set_status(item, Status::Cancelled);
                        item.error = Some(format!("{} cancelled it", item.peer_name));
                    } else {
                        let started = item.done_bytes > 0 || item.status == Status::Active;
                        set_status(
                            item,
                            if started {
                                Status::Interrupted
                            } else {
                                Status::Failed
                            },
                        );
                        item.error = Some(friendly(&message, &item.peer_name));
                    }
                }
            }
        });
        self.history_dirty.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self, id: &str) -> Result<()> {
        self.update(|st| {
            let item = item_ref(&st.items, id)?;
            ensure!(
                item.dir == Dir::Out && item.status.is_running(),
                "Only a send in progress can be paused"
            );
            st.stopping.insert(id.to_owned(), Status::Paused);
            st.confirms.remove(id);
            if let Some(item) = item_mut(&mut st.items, id) {
                item.confirm = false;
            }
            if let Some(endpoint) = st.sends.get(id) {
                endpoint.close(VarInt::from_u32(CLOSE_STOPPED), b"paused by the sender");
            }
            Ok(())
        })
    }

    pub fn resume(self: &Arc<Self>, id: &str) -> Result<()> {
        let (peer_id, what) = {
            let st = self.st();
            let item = item_ref(&st.items, id)?;
            ensure!(
                item.dir == Dir::Out
                    && matches!(
                        item.status,
                        Status::Paused | Status::Interrupted | Status::Failed
                    ),
                "This transfer cannot be resumed from here"
            );
            if !st.peers.contains_key(&item.peer_id) {
                bail!(
                    "{} is not around right now. Open One Drop there, on the same Wi‑Fi, and try again.",
                    item.peer_name
                );
            }
            let what = match (item.kind, st.opened.get(id)) {
                (Kind::Text, _) => Outgoing::Text(item.text.clone().unwrap_or_default()),
                (_, Some(files)) => Outgoing::Open(files.clone()),
                _ if item.sources.is_empty() => {
                    bail!("Choose the files again to send them; what arrived already is kept")
                }
                _ => Outgoing::Paths(item.sources.clone()),
            };
            (item.peer_id.clone(), what)
        };
        self.update(|st| {
            if let Some(item) = item_mut(&mut st.items, id) {
                set_status(item, Status::Connecting);
                item.error = None;
            }
        });
        self.launch_send(id.to_owned(), &peer_id, what)
    }

    pub fn cancel(&self, id: &str) -> Result<()> {
        let receiver = self.receiver.get().cloned();
        self.update(|st| -> Result<()> {
            let item = item_ref(&st.items, id)?;
            let (dir, status, kind) = (item.dir, item.status, item.kind);
            let mark = match (dir, status) {
                (Dir::In, Status::Waiting) => {
                    if let Some(tx) = st.offers.remove(id) {
                        let _ = tx.send(false);
                    }
                    Some(Status::Declined)
                }
                (Dir::In, Status::Active) => {
                    let running = kind != Kind::Text
                        && TransferId::from_hex(id)
                            .ok()
                            .zip(receiver.as_ref())
                            .is_some_and(|(tid, r)| r.cancel(tid));
                    if running {
                        st.stopping.insert(id.to_owned(), Status::Cancelled);
                        None
                    } else {
                        Some(Status::Cancelled)
                    }
                }
                (Dir::Out, s) if s.is_running() => {
                    // A code question still open goes with it.
                    st.confirms.remove(id);
                    st.stopping.insert(id.to_owned(), Status::Cancelled);
                    match st.sends.get(id) {
                        Some(endpoint) => {
                            endpoint
                                .close(VarInt::from_u32(CLOSE_STOPPED), b"cancelled by the sender");
                            None
                        }
                        None => Some(Status::Cancelled),
                    }
                }
                (_, Status::Paused | Status::Interrupted | Status::Failed) => {
                    Some(Status::Cancelled)
                }
                _ => None,
            };
            if let Some(mark) = mark
                && let Some(item) = item_mut(&mut st.items, id)
            {
                set_status(item, mark);
                item.code = None;
                item.speed = 0.0;
            }
            Ok(())
        })?;
        self.history_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Removes a finished item from History.
    pub fn remove(&self, id: &str) {
        self.update(|st| {
            st.items.retain(|i| i.id != id || i.status.is_running());
            if !st.items.iter().any(|i| i.id == id) {
                st.opened.remove(id);
            }
        });
        self.history_dirty.store(true, Ordering::Relaxed);
    }

    /// Keeps what another app shared until the user picks a device.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn set_shared(&self, what: Outgoing) {
        self.update(|st| {
            st.shares = st.shares.wrapping_add(1);
            st.shared = Some((st.shares, what));
            st.shared_at = None;
        });
        self.ask_attention();
    }

    /// Files and folders opened with One Drop on a computer: Open With or
    /// the Dock on a Mac, the Explorer menu on Windows, or the command line.
    /// Paths that arrive within a moment of the last ones join their share.
    #[cfg(desktop)]
    pub fn share_paths(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.update(|st| {
            let now = Instant::now();
            let joins = st
                .shared_at
                .is_some_and(|at| now.duration_since(at) < JOIN_SHARES);
            st.shares = st.shares.wrapping_add(1);
            match &mut st.shared {
                Some((id, Outgoing::Paths(old))) if joins => {
                    for path in paths {
                        if !old.contains(&path) && old.len() < MAX_OPENED_PATHS {
                            old.push(path);
                        }
                    }
                    *id = st.shares;
                }
                _ => {
                    let mut paths = paths;
                    paths.dedup();
                    paths.truncate(MAX_OPENED_PATHS);
                    st.shared = Some((st.shares, Outgoing::Paths(paths)));
                }
            }
            st.shared_at = Some(now);
        });
        self.ask_attention();
    }

    /// Starts the same send to each device; one that cannot start does not
    /// stop the others.
    pub fn send_to_each(self: &Arc<Self>, peer_ids: &[String], what: &Outgoing) -> Vec<SendStart> {
        peer_ids
            .iter()
            .map(|peer| (peer.clone(), self.send_to(peer, what.clone())))
            .collect()
    }

    /// Sends what was shared to each device: the share the user looked at,
    /// not one that replaced it a moment ago. Also returns the share, which
    /// the UI sends on to browsers.
    pub fn send_shared(
        self: &Arc<Self>,
        peer_ids: &[String],
        id: u32,
    ) -> Result<(Vec<SendStart>, Outgoing)> {
        let what = self.update(|st| match &st.shared {
            Some((now, what)) if *now == id => Ok(what.clone()),
            Some(_) => Err(anyhow!(
                "Something else was just shared. Check it, then pick a device again."
            )),
            None => Err(anyhow!("Nothing is waiting to be sent")),
        })?;
        let results = self.send_to_each(peer_ids, &what);
        // Kept while nothing started, so a failure leaves it to try again.
        // With no app picked it goes to browsers, which cannot take files a
        // phone opened (they have no path): those stay too.
        let to_browsers = peer_ids.is_empty() && !matches!(what, Outgoing::Open(_));
        if to_browsers || results.iter().any(|(_, r)| r.is_ok()) {
            self.update(|st| {
                if st.shared.as_ref().is_some_and(|(now, _)| *now == id) {
                    st.shared = None;
                }
            });
        }
        Ok((results, what))
    }

    pub fn drop_shared(&self) {
        self.update(|st| st.shared = None);
    }

    pub fn clear_history(&self) {
        self.update(|st| {
            st.items.retain(|i| i.status.is_live());
            let State { items, opened, .. } = &mut *st;
            opened.retain(|id, _| items.iter().any(|i| i.id == *id));
        });
        self.history_dirty.store(true, Ordering::Relaxed);
    }

    /// What "Open" and "Show in folder" act on for an item.
    pub fn item_path(&self, id: &str) -> Result<PathBuf> {
        let st = self.st();
        let item = item_ref(&st.items, id)?;
        let path = match item.dir {
            Dir::In => item.location.clone(),
            Dir::Out => item.sources.first().cloned(),
        }
        .ok_or_else(|| anyhow!("Nothing to open for this transfer"))?;
        ensure!(path.exists(), "{} is no longer there", path.display());
        Ok(path)
    }

    pub fn is_incoming(&self, id: &str) -> bool {
        item_ref(&self.st().items, id).is_ok_and(|i| i.dir == Dir::In)
    }

    pub fn item_text(&self, id: &str) -> Result<String> {
        let st = self.st();
        item_ref(&st.items, id)?
            .text
            .clone()
            .ok_or_else(|| anyhow!("This transfer has no text"))
    }

    // ---- settings ---------------------------------------------------------

    pub fn set_name(&self, name: &str) {
        let name = clean_label(name, MAX_NAME_CHARS.min(40));
        let device = self.update(|st| {
            st.settings.name = (!name.is_empty()).then_some(name);
            self.me(st)
        });
        if let Some(receiver) = self.receiver.get() {
            receiver.set_device(device);
        }
        self.save_settings();
        self.readvertise();
    }

    pub fn set_appearance(&self, appearance: Appearance) {
        self.update(|st| st.settings.appearance = appearance);
        self.save_settings();
        self.apply_theme();
    }

    /// Stops advertising while the app is closed, and starts again once it
    /// is back on screen. Returns false (and stays visible) while files are
    /// moving, so they can finish in the background.
    pub fn set_away(&self, away: bool) -> bool {
        let changed = {
            let mut st = self.st();
            let away = away && !st.items.iter().any(|i| i.status.is_running());
            let changed = st.away != away;
            st.away = away;
            changed.then_some(away)
        };
        match changed {
            Some(away) => {
                self.readvertise();
                away
            }
            None => self.st().away,
        }
    }

    pub fn set_visibility(&self, visibility: Visibility) {
        self.update(|st| st.settings.visibility = visibility);
        self.save_settings();
        self.readvertise();
    }

    pub fn set_auto_accept(&self, on: bool) {
        self.update(|st| st.settings.auto_accept = on);
        self.save_settings();
    }

    pub fn set_check_updates(&self, on: bool) {
        self.update(|st| st.settings.check_updates = on);
        self.save_settings();
    }

    /// Whether a transfer is under way right now.
    pub fn busy(&self) -> bool {
        self.state.lock().unwrap().items.iter().any(|item| {
            matches!(
                item.status,
                Status::Connecting | Status::Asking | Status::Active
            )
        })
    }

    pub fn set_save_dir(&self, dir: PathBuf) -> Result<()> {
        check_save_dir(&dir)?;
        std::fs::create_dir_all(&dir).with_context(|| format!("Cannot use {}", dir.display()))?;
        self.update(|st| st.settings.save_dir = Some(dir.clone()));
        if let Some(receiver) = self.receiver.get() {
            receiver.set_save_dir(dir);
        }
        self.save_settings();
        Ok(())
    }

    pub fn untrust(&self, id: &str) {
        self.update(|st| {
            st.settings.trusted.retain(|t| t.id != id);
            st.settings.verified.retain(|v| v != id);
        });
        self.save_settings();
        self.sync_trusted();
    }

    /// Matches the native window frame to the chosen theme.
    pub fn apply_theme(&self) {
        #[cfg(desktop)]
        let theme = match self.st().settings.appearance {
            Appearance::System => None,
            Appearance::Light => Some(tauri::Theme::Light),
            Appearance::Dark => Some(tauri::Theme::Dark),
        };
        // Quick Drop's frosted material follows the window's theme.
        #[cfg(desktop)]
        if let Some(panel) = self.app.get_webview_window(crate::panel::LABEL) {
            let _ = panel.set_theme(theme);
        }
        #[cfg(desktop)]
        if let Some(window) = self.app.get_webview_window("main") {
            let _ = window.set_theme(theme);
            // What shows before the page paints: the app's own background,
            // never a white flash in dark mode.
            let dark = theme.or_else(|| window.theme().ok()) == Some(tauri::Theme::Dark);
            let bg = if dark {
                tauri::window::Color(0x0b, 0x11, 0x20, 0xff)
            } else {
                tauri::window::Color(0xf5, 0xf7, 0xfb, 0xff)
            };
            let _ = window.set_background_color(Some(bg));
        }
    }

    // ---- pairing ----------------------------------------------------------

    pub fn pair_info(&self) -> Result<PairInfo> {
        let port = self.st().port;
        ensure!(port != 0, "One Drop is not listening yet");
        let addresses: Vec<String> = local_ips()
            .iter()
            .map(|ip| format!("{ip}:{port}"))
            .collect();
        let link = format!(
            "onedrop://{}?fp={}",
            addresses.first().map(String::as_str).unwrap_or(""),
            self.identity.fingerprint().to_hex()
        );
        let code = qrcode::QrCode::new(link.as_bytes())
            .map_err(|err| anyhow!("cannot make a QR code: {err:?}"))?;
        let width = code.width();
        let mut qr_path = String::new();
        for (i, color) in code.to_colors().iter().enumerate() {
            if *color == qrcode::Color::Dark {
                let _ = write!(qr_path, "M{} {}h1v1h-1z", i % width, i / width);
            }
        }
        Ok(PairInfo {
            qr_path,
            qr_size: width as u32,
            link,
            addresses,
        })
    }

    /// Adds a device by `ip`, `ip:port` or a `onedrop://` link; returns its
    /// peer id.
    pub fn add_address(&self, text: &str) -> Result<String> {
        self.add_address_as(text, true)
    }

    /// Handles an `onedrop://` link the system opened One Drop with, for
    /// example from the camera app reading another device's QR code. Any
    /// app or web page can open such a link, so it only adds the device:
    /// the code is still compared before the first send, and the link must
    /// point into this network.
    pub fn open_link(&self, url: &str) {
        let result = (|| {
            let rest = url
                .trim()
                .strip_prefix("onedrop://")
                .ok_or_else(|| anyhow!("That link is not from One Drop"))?;
            let host = rest.split(['?', '/']).next().unwrap_or_default();
            let ip = host
                .parse::<SocketAddr>()
                .map(|a| a.ip())
                .or_else(|_| host.parse::<IpAddr>())
                .map_err(|_| anyhow!("That link has no device address"))?;
            if !is_local(ip) {
                bail!("That link points outside this network");
            }
            self.add_address_as(url, false)
        })();
        if let Err(err) = &result {
            tracing::warn!("opening {url:?}: {err:#}");
        }
        self.update(|st| {
            let id = st.opened_link.as_ref().map_or(1, |o| o.id.wrapping_add(1));
            let (peer_id, error) = match result {
                Ok(peer) => (Some(peer), None),
                Err(err) => (None, Some(err.to_string())),
            };
            st.opened_link = Some(OpenedLink { id, peer_id, error });
        });
    }

    /// `checked`: the text came from the user (typed, or read off the other
    /// screen by the in-app scanner), so a fingerprint in it checks the
    /// device. Links opened by the system do not.
    fn add_address_as(&self, text: &str, checked: bool) -> Result<String> {
        let text = text.trim();
        let (addr_text, fingerprint) = match text.strip_prefix("onedrop://") {
            Some(rest) => {
                let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
                let fp = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("fp="))
                    .map(Fingerprint::from_hex)
                    .transpose()
                    .map_err(|_| anyhow!("That link has a damaged fingerprint"))?;
                (addr, fp)
            }
            None => (text, None),
        };
        let addr: SocketAddr = addr_text
            .parse()
            .or_else(|_| {
                addr_text
                    .parse::<IpAddr>()
                    .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
            })
            .map_err(|_| anyhow!("Type an address like 192.168.1.50"))?;
        // A scanned code marks its device as checked, so it must point into
        // this network: a code on a poster cannot send files to the internet.
        if fingerprint.is_some() && !is_local(addr.ip()) {
            bail!("That code points outside this network");
        }
        let id = match fingerprint {
            Some(fp) => fp.device_id().to_hex(),
            None => format!("manual:{addr}"),
        };
        self.update(|st| {
            if let Some(existing) = st.peers.get_mut(&id) {
                if !existing.addrs.contains(&addr) {
                    existing.addrs.insert(0, addr);
                }
                if fingerprint.is_some() {
                    existing.fingerprint = fingerprint;
                }
                return;
            }
            st.peers.insert(
                id.clone(),
                Peer {
                    info: DeviceInfo {
                        id: fingerprint.map_or(DeviceId([0; 16]), |fp| fp.device_id()),
                        name: addr.ip().to_string(),
                        kind: DeviceKind::Desktop,
                        os: Os::Other,
                        app_version: String::new(),
                    },
                    fingerprint,
                    addrs: vec![addr],
                    trusted_only: false,
                    manual: true,
                },
            );
        });
        // A fingerprint read off the other screen (the QR link) checks the
        // device as well as comparing codes does.
        if fingerprint.is_some() && checked {
            self.mark_verified(id.clone());
        }
        Ok(id)
    }

    /// Remembers that the user checked this device, so sends to it do not
    /// ask for the code again.
    fn mark_verified(&self, device_id: String) {
        self.update(|st| {
            let v = &mut st.settings.verified;
            v.retain(|x| *x != device_id);
            v.push(device_id);
            if v.len() > MAX_VERIFIED {
                v.remove(0);
            }
        });
        self.save_settings();
    }
}

// ---- helpers ----------------------------------------------------------------

fn item_mut<'a>(items: &'a mut [Item], id: &str) -> Option<&'a mut Item> {
    items.iter_mut().find(|i| i.id == id)
}

fn item_ref<'a>(items: &'a [Item], id: &str) -> Result<&'a Item> {
    items
        .iter()
        .find(|i| i.id == id)
        .ok_or_else(|| anyhow!("No such transfer"))
}

fn set_status(item: &mut Item, status: Status) {
    item.status = status;
    item.at = now_ms();
}

/// Drops what a declined or expired offer carried: its text, and the
/// details only needed while deciding.
fn forget_offer_details(item: &mut Item) {
    item.text = None;
    item.code = None;
    item.peer_fingerprint = None;
}

fn clamp_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// True unless the file is of a type that is only ever shown when opened:
/// pictures, sound, video, PDF, plain text and office documents. Anything
/// else (apps, scripts, installers, disk images, web pages, links and types
/// One Drop does not know) could run code or point somewhere else, so
/// opening one a stranger sent should take a deliberate step.
pub fn runs_code(path: &Path) -> bool {
    const SHOWN_ONLY: &[&str] = &[
        // Pictures
        "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "bmp", "tif", "tiff", "dng",
        "raw", "cr2", "nef", "arw", "psd", // Sound and video
        "mp3", "m4a", "aac", "wav", "flac", "ogg", "oga", "opus", "aif", "aiff", "mp4", "m4v",
        "mov", "mkv", "webm", "avi", "wmv", "3gp", // Documents
        "pdf", "txt", "md", "csv", "tsv", "rtf", "log", "doc", "docx", "xls", "xlsx", "ppt",
        "pptx", "odt", "ods", "odp", "pages", "numbers", "key", "epub",
    ];
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    // Plain folders just open in the file manager; a folder with an
    // extension may be an app or another bundle.
    if path.is_dir() {
        return !ext.is_empty();
    }
    if !SHOWN_ONLY.contains(&ext.as_str()) {
        return true;
    }
    // A file marked executable, whatever its name.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            return true;
        }
    }
    false
}

/// Refuses save folders where new files could change how this computer
/// behaves: the home folder itself, folders that contain it, the system's
/// own folders, and hidden or settings folders in the home folder (such as
/// `.ssh`, `Library` or `AppData`). Cloud drive folders inside `Library`
/// (iCloud Drive, Dropbox, OneDrive, Google Drive) are fine.
pub fn check_save_dir(dir: &Path) -> Result<()> {
    use std::path::Component;
    const REFUSED: &str = "Choose a folder of its own, such as Downloads. One Drop does not \
         save into the home folder, system folders or settings folders, so no one can \
         place files where apps look for their settings.";
    ensure!(dir.is_absolute(), "{REFUSED}");
    ensure!(
        !dir.components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "{REFUSED}"
    );
    let real = resolve(dir);
    if let Some(home) = dirs::home_dir() {
        let home = resolve(&home);
        ensure!(!home.starts_with(&real), "{REFUSED}");
        if let Ok(inside) = real.strip_prefix(&home) {
            let parts: Vec<String> = inside
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            let first = parts.first().map(String::as_str).unwrap_or_default();
            let cloud = parts.len() >= 3
                && first == "Library"
                && matches!(parts[1].as_str(), "CloudStorage" | "Mobile Documents");
            let settings = ["Library", "AppData", "Applications"];
            ensure!(
                cloud
                    || (!first.starts_with('.')
                        && !settings.iter().any(|s| first.eq_ignore_ascii_case(s))),
                "{REFUSED}"
            );
            // Inside the home folder; where the home folder itself lives
            // (such as /var/home) does not matter.
            return Ok(());
        }
    }
    // Removable drives on Linux are mounted under /run/media.
    if cfg!(target_os = "linux") && real.starts_with("/run/media") {
        return Ok(());
    }
    for system in system_dirs() {
        ensure!(!real.starts_with(resolve(&system)), "{REFUSED}");
    }
    Ok(())
}

/// The real path: what exists of it resolved (links, `\\?\` prefixes),
/// the rest appended as given.
fn resolve(path: &Path) -> PathBuf {
    let mut real = path.to_path_buf();
    let mut rest = Vec::new();
    while !real.exists() {
        let Some(name) = real.file_name() else { break };
        rest.push(name.to_owned());
        real.pop();
    }
    let mut real = std::fs::canonicalize(&real).unwrap_or(real);
    real.extend(rest.iter().rev());
    real
}

fn system_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        [
            "SystemRoot",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
        ]
        .iter()
        .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
        .collect()
    } else if cfg!(target_os = "macos") {
        [
            "/System",
            "/Library",
            "/Applications",
            "/usr",
            "/bin",
            "/sbin",
            "/etc",
            "/private",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    } else if cfg!(any(target_os = "android", target_os = "ios")) {
        Vec::new()
    } else {
        [
            "/usr", "/bin", "/sbin", "/etc", "/boot", "/lib", "/lib64", "/opt", "/var", "/root",
            "/srv", "/sys", "/proc", "/dev", "/run",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Computers save to Downloads/One Drop, and so do Android phones that
/// allow it (Android 11 and later). Older Android phones keep files in the
/// app's own storage; iOS uses the app's Documents, which the Files app
/// shows.
fn default_save_dir(app: &AppHandle, data_dir: &Path) -> PathBuf {
    let dir = if cfg!(target_os = "ios") {
        app.path().document_dir().ok()
    } else if cfg!(target_os = "android") {
        #[cfg(target_os = "android")]
        {
            crate::android::downloads_dir(app)
        }
        #[cfg(not(target_os = "android"))]
        {
            None
        }
    } else {
        dirs::download_dir()
            .or_else(dirs::home_dir)
            .map(|d| d.join("One Drop"))
    };
    dir.unwrap_or_else(|| data_dir.join("Received"))
}

/// Addresses a device on this network can have: private, link-local,
/// loopback, and the shared range VPNs such as Tailscale use.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private()
                || v4.is_link_local()
                || v4.is_loopback()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// What the share sheet shows about something shared from another app.
fn shared_view(id: u32, what: &Outgoing) -> SharedView {
    const LINES: usize = 50;
    let (label, lines) = match what {
        Outgoing::Open(files) => (
            if files.len() == 1 {
                files[0].name.clone()
            } else {
                format!("{} files", files.len())
            },
            files.iter().take(LINES).map(|f| f.name.clone()).collect(),
        ),
        Outgoing::Paths(paths) => (
            format!("{} items", paths.len()),
            paths
                .iter()
                .take(LINES)
                .map(|p| {
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
        ),
        Outgoing::Text(text) => (
            if text.trim().starts_with("http") {
                "a link".into()
            } else {
                "a text".into()
            },
            vec![text.chars().take(400).collect()],
        ),
    };
    SharedView { id, label, lines }
}

/// IPv4 LAN addresses, for showing and pairing.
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

fn short_fingerprint(fp: &Fingerprint) -> String {
    let hex = fp.to_hex().to_uppercase();
    hex.as_bytes()[..16]
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The first line of a text, short enough for a list row.
fn preview(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(120).collect();
    if out.len() < line.len() || text.trim().lines().nth(1).is_some() {
        out.push('…');
    }
    out
}

/// Kind, display name and file count for an incoming file offer.
/// A short, plain explanation of a transfer error.
fn friendly(err: &str, peer: &str) -> String {
    let lower = err.to_lowercase();
    if lower.contains("did not answer") {
        format!("{peer} did not answer")
    } else if lower.contains("timed out") || lower.contains("timeout") {
        format!("Could not reach {peer}. Is One Drop open there, on the same Wi‑Fi?")
    } else if lower.contains("fingerprint") || lower.contains("certificate") {
        format!("{peer} could not prove it is the same device, so nothing was sent")
    } else if lower.contains("free space") {
        "Not enough free space".into()
    } else if lower.contains("connection lost")
        || lower.contains("reset")
        || lower.contains("closed")
        || lower.contains("lost")
    {
        format!("The connection to {peer} dropped")
    } else {
        let mut short: String = err.chars().take(160).collect();
        if short.len() < err.len() {
            short.push('…');
        }
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanned_codes_stay_on_the_local_network() {
        for ok in [
            "192.168.1.5",
            "10.0.0.2",
            "172.20.1.1",
            "169.254.3.4",
            "100.101.1.2",
            "127.0.0.1",
            "fe80::1",
            "fd12::3",
            "::1",
        ] {
            assert!(is_local(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "2001:db8::1",
            "203.0.113.9",
        ] {
            assert!(!is_local(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn share_sheet_lists_names_and_text() {
        let text = shared_view(3, &Outgoing::Text("https://example.com".into()));
        assert_eq!((text.id, text.label.as_str()), (3, "a link"));
        assert_eq!(text.lines, vec!["https://example.com".to_string()]);
        let long = shared_view(4, &Outgoing::Text("x".repeat(1000)));
        assert_eq!(long.label, "a text");
        assert_eq!(long.lines[0].len(), 400);
    }

    #[test]
    fn previews_keep_to_the_first_line() {
        assert_eq!(preview("  hello  "), "hello");
        assert_eq!(preview("line one\nline two"), "line one…");
        assert_eq!(preview(&"x".repeat(200)).chars().count(), 121);
    }

    #[test]
    fn knows_which_files_run_code() {
        assert!(runs_code(Path::new("/x/Invoice.command")));
        assert!(runs_code(Path::new("/x/setup.EXE")));
        assert!(runs_code(Path::new("/x/Cool.app")));
        assert!(runs_code(Path::new("/x/link.webloc")));
        assert!(runs_code(Path::new("/x/help.chm")));
        assert!(runs_code(Path::new("/x/disk.iso")));
        assert!(runs_code(Path::new("/x/page.html")));
        assert!(runs_code(Path::new("/x/notes")));
        assert!(!runs_code(Path::new("/x/photo.JPG")));
        assert!(!runs_code(Path::new("/x/report.pdf")));
    }

    #[test]
    fn refuses_risky_save_folders() {
        let home = dirs::home_dir().unwrap();
        assert!(check_save_dir(&home).is_err());
        assert!(check_save_dir(home.parent().unwrap()).is_err());
        assert!(check_save_dir(&home.join(".ssh")).is_err());
        assert!(check_save_dir(&home.join(".config/autostart")).is_err());
        assert!(check_save_dir(&home.join("Library/LaunchAgents")).is_err());
        assert!(check_save_dir(&home.join("AppData/Roaming")).is_err());
        assert!(check_save_dir(&home.join("Downloads/../.ssh")).is_err());
        assert!(check_save_dir(Path::new("relative")).is_err());
        assert!(check_save_dir(&home.join("Downloads/x/../../.ssh")).is_err());
        assert!(check_save_dir(&home.join("Library/CloudStorage")).is_err());
        assert!(check_save_dir(&home.join("Downloads/One Drop")).is_ok());
        assert!(check_save_dir(&home.join("Desktop")).is_ok());
        assert!(
            check_save_dir(&home.join("Library/Mobile Documents/com~apple~CloudDocs/In")).is_ok()
        );
    }

    #[test]
    fn explains_common_errors() {
        assert!(friendly("timed out", "Fox").contains("Could not reach Fox"));
        assert!(friendly("connection lost: reset by peer", "Fox").contains("dropped"));
        assert_eq!(friendly("odd", "Fox"), "odd");
    }
}
