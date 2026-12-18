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
use onedrop_core::events::{self, Event};
use onedrop_core::net::{client_endpoint, server_endpoint};
use onedrop_core::receive::{Receiver, ReceiverConfig};
use onedrop_core::send::{Declined, Payload, SendOptions, send};
use onedrop_core::{APP_VERSION, Identity, local_device_info};
use onedrop_proto::sas::{format_code, verification_code};
use onedrop_proto::{
    DEFAULT_PORT, DeclineReason, DeviceId, DeviceInfo, DeviceKind, EntryKind, Fingerprint,
    MAX_INLINE_TEXT, Offer, OfferEntry, OfferPayload, Os, TransferId,
};
use quinn::{Endpoint, VarInt};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{Notify, oneshot};

use crate::model::{
    Appearance, Dir, Item, Kind, Me, NetworkView, PeerView, Settings, SettingsView, Snapshot,
    Status, TrustedDevice, Visibility,
};
use crate::store;

/// How often the UI may be refreshed.
const TICK: Duration = Duration::from_millis(120);
/// Items sent to the UI; older ones stay on disk.
const ITEMS_SHOWN: usize = 300;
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
    network: NetworkView,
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
    Text(String),
}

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
        let data_dir = app
            .path()
            .app_data_dir()
            .context("no app data folder")?;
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

    fn save_dir(&self, st: &State) -> PathBuf {
        st.settings
            .save_dir
            .clone()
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
        let (tx, mut rx) = events::channel();
        let receiver = Arc::new(Receiver::new(
            endpoint,
            ReceiverConfig { save_dir, device },
            tx,
        ));
        let _ = self.receiver.set(receiver.clone());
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
        if st.settings.visibility == Visibility::Hidden {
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
                // A device we first reached by address is now discovered.
                st.peers
                    .retain(|_, p| !(p.manual && p.info.id == found.device.id));
                st.peers.insert(
                    id,
                    Peer {
                        info: found.device,
                        fingerprint: Some(found.fingerprint),
                        addrs: found.addrs,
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
            if n % 16 == 8 && self.history_dirty.swap(false, Ordering::Relaxed) {
                self.save_history();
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
                item.code = None;
            }
        }
        let State { items, meters, .. } = &mut *st;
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
        let st = self.st();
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
            })
            .collect();
        peers.sort_by_key(|p| (p.name.to_lowercase(), p.id.clone()));
        let port = st.port;
        Snapshot {
            me: Me {
                id: me.id.to_hex(),
                name: me.name,
                os: os_str(me.os),
                kind: kind_str(me.kind),
                fingerprint: short_fingerprint(&self.identity.fingerprint()),
                addresses: if port == 0 {
                    Vec::new()
                } else {
                    local_ips().iter().map(|ip| format!("{ip}:{port}")).collect()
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
            },
            peers,
            items: st.items.iter().take(ITEMS_SHOWN).cloned().collect(),
            network: st.network.clone(),
        }
    }

    // ---- receiving --------------------------------------------------------

    fn on_incoming(&self, event: Event) {
        match event {
            Event::IncomingOffer {
                peer,
                fingerprint,
                offer,
                respond,
            } => self.on_offer(peer, fingerprint, offer, respond),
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
                self.update(|st| {
                    let stop = st.stopping.remove(&id);
                    st.meters.remove(&id);
                    let Some(item) = item_mut(&mut st.items, &id) else {
                        return;
                    };
                    item.speed = 0.0;
                    item.code = None;
                    match result {
                        Ok(()) => {
                            set_status(item, Status::Done);
                            item.done_bytes = item.total_bytes;
                            item.error = None;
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
                });
                self.history_dirty.store(true, Ordering::Relaxed);
            }
            Event::Connected { .. } => {}
        }
    }

    fn on_offer(
        &self,
        peer: DeviceInfo,
        fingerprint: Fingerprint,
        offer: Offer,
        respond: oneshot::Sender<bool>,
    ) {
        let peer_id = fingerprint.device_id().to_hex();
        let code = format_code(verification_code(&self.identity.fingerprint(), &fingerprint));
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
            code: Some(code),
            at: now_ms(),
            sources: Vec::new(),
            location: None,
        };
        match &offer.payload {
            OfferPayload::Text { text } => {
                item.kind = Kind::Text;
                item.name = preview(text);
                item.text = Some(text.clone());
            }
            OfferPayload::Files {
                entries,
                total_bytes,
            } => {
                let (kind, name, count) = describe_entries(entries);
                item.kind = kind;
                item.name = name;
                item.count = count;
                item.total_bytes = *total_bytes;
            }
        }

        let (ask, settings_changed) = self.update(|st| {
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
                item.code = None;
                item.error = Some("Declined: only trusted devices can send to you".into());
            } else if trusted && st.settings.auto_accept {
                let _ = respond.send(true);
                set_status(&mut item, Status::Active);
                item.code = None;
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
        }
    }

    fn ask_attention(&self) {
        #[cfg(desktop)]
        if let Some(window) = self.app.get_webview_window("main")
            && !window.is_focused().unwrap_or(false)
        {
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
                return Ok(());
            }
            if tx.send(true).is_err() {
                set_status(item, Status::Failed);
                item.error = Some("The request expired. Ask them to send it again.".into());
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
        }
        self.update(|st| st.items.insert(0, item));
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
        let opts = SendOptions::default();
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

    fn on_send_event(&self, id: &str, addr: SocketAddr, event: Event) {
        match event {
            Event::Connected {
                peer, fingerprint, ..
            } => {
                let code = format_code(verification_code(&self.identity.fingerprint(), &fingerprint));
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
            let stop = st.stopping.remove(id);
            let Some(item) = item_mut(&mut st.items, id) else {
                return;
            };
            item.speed = 0.0;
            item.code = None;
            match result {
                Ok(total) => {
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
            let what = match item.kind {
                Kind::Text => Outgoing::Text(item.text.clone().unwrap_or_default()),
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
                    st.stopping.insert(id.to_owned(), Status::Cancelled);
                    match st.sends.get(id) {
                        Some(endpoint) => {
                            endpoint.close(VarInt::from_u32(CLOSE_STOPPED), b"cancelled by the sender");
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
        self.update(|st| st.items.retain(|i| i.id != id || i.status.is_running()));
        self.history_dirty.store(true, Ordering::Relaxed);
    }

    pub fn clear_history(&self) {
        self.update(|st| st.items.retain(|i| i.status.is_live()));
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

    pub fn item_text(&self, id: &str) -> Result<String> {
        let st = self.st();
        item_ref(&st.items, id)?
            .text
            .clone()
            .ok_or_else(|| anyhow!("This transfer has no text"))
    }

    // ---- settings ---------------------------------------------------------

    pub fn set_name(&self, name: &str) {
        let name: String = name.trim().chars().take(40).collect();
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

    pub fn set_visibility(&self, visibility: Visibility) {
        self.update(|st| st.settings.visibility = visibility);
        self.save_settings();
        self.readvertise();
    }

    pub fn set_auto_accept(&self, on: bool) {
        self.update(|st| st.settings.auto_accept = on);
        self.save_settings();
    }

    pub fn set_save_dir(&self, dir: PathBuf) -> Result<()> {
        std::fs::create_dir_all(&dir).with_context(|| format!("Cannot use {}", dir.display()))?;
        self.update(|st| st.settings.save_dir = Some(dir.clone()));
        if let Some(receiver) = self.receiver.get() {
            receiver.set_save_dir(dir);
        }
        self.save_settings();
        Ok(())
    }

    pub fn untrust(&self, id: &str) {
        self.update(|st| st.settings.trusted.retain(|t| t.id != id));
        self.save_settings();
    }

    /// Matches the native window frame to the chosen theme.
    pub fn apply_theme(&self) {
        #[cfg(desktop)]
        if let Some(window) = self.app.get_webview_window("main") {
            let theme = match self.st().settings.appearance {
                Appearance::System => None,
                Appearance::Light => Some(tauri::Theme::Light),
                Appearance::Dark => Some(tauri::Theme::Dark),
            };
            let _ = window.set_theme(theme);
        }
    }

    // ---- pairing ----------------------------------------------------------

    pub fn pair_info(&self) -> Result<PairInfo> {
        let port = self.st().port;
        ensure!(port != 0, "One Drop is not listening yet");
        let addresses: Vec<String> = local_ips().iter().map(|ip| format!("{ip}:{port}")).collect();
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
        let id = match fingerprint {
            Some(fp) => fp.device_id().to_hex(),
            None => format!("manual:{addr}"),
        };
        self.update(|st| {
            if let Some(existing) = st.peers.get_mut(&id) {
                if !existing.addrs.contains(&addr) {
                    existing.addrs.insert(0, addr);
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
        Ok(id)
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Computers save to Downloads/One Drop. Phones keep files in the app's own
/// storage for now: on iOS that is Documents, which the Files app shows.
fn default_save_dir(app: &AppHandle, data_dir: &Path) -> PathBuf {
    let dir = if cfg!(target_os = "ios") {
        app.path().document_dir().ok()
    } else if cfg!(target_os = "android") {
        None
    } else {
        dirs::download_dir()
            .or_else(dirs::home_dir)
            .map(|d| d.join("One Drop"))
    };
    dir.unwrap_or_else(|| data_dir.join("Received"))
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
fn describe_entries(entries: &[OfferEntry]) -> (Kind, String, u32) {
    let files = entries.iter().filter(|e| e.kind == EntryKind::File).count() as u32;
    let mut tops: Vec<&str> = entries
        .iter()
        .map(|e| e.rel_path.split('/').next().unwrap_or(&e.rel_path))
        .collect();
    tops.sort_unstable();
    tops.dedup();
    match tops.as_slice() {
        [top] => {
            let is_folder = entries
                .iter()
                .any(|e| (e.rel_path == *top && e.kind == EntryKind::Dir) || e.rel_path.len() > top.len());
            if is_folder {
                (Kind::Folder, (*top).to_owned(), files)
            } else {
                (Kind::File, (*top).to_owned(), 1)
            }
        }
        _ => (Kind::Files, format!("{} items", tops.len()), files),
    }
}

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

    fn entry(rel_path: &str, kind: EntryKind) -> OfferEntry {
        OfferEntry {
            file_id: 0,
            rel_path: rel_path.into(),
            kind,
            size: 1,
            modified_unix_ms: None,
            mime: None,
            chunk_size: 1 << 20,
        }
    }

    #[test]
    fn names_offers_by_what_was_picked() {
        let file = [entry("report.pdf", EntryKind::File)];
        assert_eq!(describe_entries(&file), (Kind::File, "report.pdf".into(), 1));

        let folder = [
            entry("Photos", EntryKind::Dir),
            entry("Photos/a.jpg", EntryKind::File),
            entry("Photos/b.jpg", EntryKind::File),
        ];
        assert_eq!(describe_entries(&folder), (Kind::Folder, "Photos".into(), 2));

        let many = [entry("a.txt", EntryKind::File), entry("b", EntryKind::Dir)];
        assert_eq!(describe_entries(&many), (Kind::Files, "2 items".into(), 1));
    }

    #[test]
    fn previews_keep_to_the_first_line() {
        assert_eq!(preview("  hello  "), "hello");
        assert_eq!(preview("line one\nline two"), "line one…");
        assert_eq!(preview(&"x".repeat(200)).chars().count(), 121);
    }

    #[test]
    fn explains_common_errors() {
        assert!(friendly("timed out", "Fox").contains("Could not reach Fox"));
        assert!(friendly("connection lost: reset by peer", "Fox").contains("dropped"));
        assert_eq!(friendly("odd", "Fox"), "odd");
    }
}
