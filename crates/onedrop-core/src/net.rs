//! QUIC endpoints, connections and framed reads/writes on QUIC streams.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use onedrop_proto::frame::{decode_payload, encode_frame, frame_len};
use onedrop_proto::sas::{self, NONCE_LEN, Transcript};
use onedrop_proto::{
    Control, DeviceInfo, ErrorCode, ErrorMsg, Fingerprint, Hello, MAX_CONTROL_FRAME,
    MAX_HANDSHAKE_FRAME, PROTOCOL_VERSION,
};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint, RecvStream, SendStream, VarInt};
use rustls::pki_types::CertificateDer;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::identity::{Identity, fingerprint_of};
use crate::tls;

/// TLS server name. Certificates are pinned by fingerprint, so this is only a
/// label.
pub const SERVER_NAME: &str = "onedrop.local";

/// QUIC application close codes.
pub const CLOSE_DONE: u32 = 0;
pub const CLOSE_ERROR: u32 = 1;
pub const CLOSE_SUPERSEDED: u32 = 2;
pub const CLOSE_DECLINED: u32 = 3;
/// The receiver has too many connections from strangers right now.
pub const CLOSE_BUSY: u32 = 4;

/// Connection-wide receive window before the receiver has accepted a
/// transfer. Raised to the full window once it has; see [`open_data_flow`].
const HANDSHAKE_RECEIVE_WINDOW: u32 = 2 << 20;
const FULL_RECEIVE_WINDOW: u32 = 64 << 20;

/// Data streams a sender may have open at once.
const DATA_STREAMS: u32 = 16;

fn transport_config(server: bool) -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(
        Duration::from_secs(30)
            .try_into()
            .expect("30 s is a valid idle timeout"),
    ));
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    // Large windows keep a fast LAN link full.
    t.stream_receive_window(VarInt::from_u32(16 << 20));
    t.send_window(64 << 20);
    if server {
        // Until the user accepts, a peer gets one control stream, no data
        // streams and a small window, so a stranger cannot make this device
        // buffer much. `open_data_flow` lifts the limits.
        t.receive_window(VarInt::from_u32(HANDSHAKE_RECEIVE_WINDOW));
        t.max_concurrent_uni_streams(VarInt::from_u32(0));
        t.max_concurrent_bidi_streams(VarInt::from_u32(1));
    } else {
        // The sender only reads control messages and opens every stream
        // itself.
        t.receive_window(VarInt::from_u32(HANDSHAKE_RECEIVE_WINDOW));
        t.max_concurrent_uni_streams(VarInt::from_u32(0));
        t.max_concurrent_bidi_streams(VarInt::from_u32(0));
    }
    t
}

/// Lets an accepted sender open its data streams and fill the full window.
pub(crate) fn open_data_flow(conn: &Connection) {
    conn.set_receive_window(VarInt::from_u32(FULL_RECEIVE_WINDOW));
    conn.set_max_concurrent_uni_streams(VarInt::from_u32(DATA_STREAMS));
}

/// A listening endpoint on `port` (all IPv4 interfaces). If the port is
/// taken, falls back to a port the OS picks; read it with `local_addr()`.
pub fn server_endpoint(identity: &Identity, port: u16) -> Result<Endpoint> {
    let crypto = QuicServerConfig::try_from(tls::server_config(identity)?)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(Arc::new(transport_config(true)));
    match Endpoint::server(config.clone(), (Ipv4Addr::UNSPECIFIED, port).into()) {
        Ok(endpoint) => Ok(endpoint),
        Err(err) if port != 0 => {
            tracing::warn!(port, %err, "port busy, letting the OS pick one");
            Ok(Endpoint::server(config, (Ipv4Addr::UNSPECIFIED, 0).into())?)
        }
        Err(err) => Err(err.into()),
    }
}

/// An endpoint for outgoing connections only.
pub fn client_endpoint() -> Result<Endpoint> {
    Ok(Endpoint::client((Ipv4Addr::UNSPECIFIED, 0).into())?)
}

/// Connects to a peer. With `expected` set, the handshake fails unless the
/// peer's certificate has that fingerprint. Returns the peer's fingerprint.
pub async fn connect(
    endpoint: &Endpoint,
    identity: &Identity,
    addr: SocketAddr,
    expected: Option<Fingerprint>,
) -> Result<(Connection, Fingerprint)> {
    let crypto = QuicClientConfig::try_from(tls::client_config(identity, expected)?)?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    config.transport_config(Arc::new(transport_config(false)));
    let conn = endpoint
        .connect_with(config, addr, SERVER_NAME)?
        .await
        .with_context(|| format!("connecting to {addr}"))?;
    let fingerprint = peer_fingerprint(&conn)?;
    Ok((conn, fingerprint))
}

/// The fingerprint of the certificate the peer presented.
pub fn peer_fingerprint(conn: &Connection) -> Result<Fingerprint> {
    let certs = conn
        .peer_identity()
        .and_then(|any| any.downcast::<Vec<CertificateDer<'static>>>().ok())
        .context("peer presented no certificate")?;
    let leaf = certs
        .first()
        .context("peer presented an empty certificate chain")?;
    fingerprint_of(leaf).context("peer certificate does not parse")
}

/// Writes one length-prefixed frame.
pub async fn write_frame<T: Serialize + ?Sized>(
    stream: &mut SendStream,
    msg: &T,
    max: usize,
) -> Result<()> {
    let bytes = encode_frame(msg, max)?;
    stream.write_all(&bytes).await?;
    Ok(())
}

/// Reads one length-prefixed frame. `None` if the stream ended cleanly
/// before a new frame started.
pub async fn read_frame<T: DeserializeOwned>(
    stream: &mut RecvStream,
    max: usize,
) -> Result<Option<T>> {
    let mut prefix = [0u8; 4];
    match stream.read_exact(&mut prefix).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let len = frame_len(prefix, max)?;
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await?;
    Ok(Some(decode_payload(&payload)?))
}

/// Reads one control frame. Frames over 1 MiB need one `budget` permit
/// per started MiB, taken at once or not at all: when the budget is spent
/// the frame is refused straight away, so a few peers holding large frames
/// cannot make everyone else wait. Smaller frames are bounded by the
/// connection limits instead.
pub(crate) async fn read_control_budgeted(
    stream: &mut RecvStream,
    budget: &tokio::sync::Semaphore,
) -> Result<Option<Control>> {
    let mut prefix = [0u8; 4];
    match stream.read_exact(&mut prefix).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let len = frame_len(prefix, MAX_CONTROL_FRAME)?;
    let _permit = if len > 1 << 20 {
        let mib = u32::try_from(len >> 20)
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        Some(
            budget
                .try_acquire_many(mib)
                .map_err(|_| anyhow!("too many large offers at once; try again in a moment"))?,
        )
    } else {
        None
    };
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await?;
    Ok(Some(decode_payload(&payload)?))
}

pub(crate) async fn write_control(stream: &mut SendStream, msg: &Control) -> Result<()> {
    write_frame(stream, msg, MAX_CONTROL_FRAME).await
}

pub(crate) async fn read_control(stream: &mut RecvStream) -> Result<Option<Control>> {
    read_frame(stream, MAX_CONTROL_FRAME).await
}

/// What the opening exchange establishes.
pub(crate) struct Handshake {
    /// The peer's description of itself, cleaned for display.
    pub peer: DeviceInfo,
    /// The 6-digit verification code both screens show. See
    /// [`onedrop_proto::sas`].
    pub code: u32,
}

/// The sender's side of the opening exchange: `Hello` and the pairing
/// commitment out, the receiver's `Hello` and nonce in, then the reveal.
pub(crate) async fn handshake_as_sender(
    conn: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    me: &DeviceInfo,
    my_fp: &Fingerprint,
    peer_fp: &Fingerprint,
) -> Result<Handshake> {
    let nonce = random_nonce()?;
    write_control(send, &hello(me)).await?;
    write_control(send, &Control::PairCommit(sas::commitment(&nonce))).await?;
    let peer = read_hello(send, recv, peer_fp).await?;
    let receiver_nonce = match read_handshake(recv).await? {
        Some(Control::PairNonce(n)) => n,
        Some(Control::Error(e)) => bail!("peer refused: {:?}: {}", e.code, peer_text(&e.message)),
        Some(other) => bail!("expected PairNonce, got {}", kind(&other)),
        None => bail!("peer closed the connection during pairing"),
    };
    write_control(send, &Control::PairReveal(nonce)).await?;
    let code = pairing_code(conn, my_fp, peer_fp, nonce, receiver_nonce)?;
    Ok(Handshake { peer, code })
}

/// The receiver's side: the sender's `Hello` and commitment in, ours and
/// our nonce out, then the reveal in. The receiver only sends its nonce
/// after it holds the commitment, so neither side can steer the code.
pub(crate) async fn handshake_as_receiver(
    conn: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    me: &DeviceInfo,
    my_fp: &Fingerprint,
    peer_fp: &Fingerprint,
) -> Result<Handshake> {
    let peer = read_hello(send, recv, peer_fp).await?;
    let commit = match read_handshake(recv).await? {
        Some(Control::PairCommit(c)) => c,
        Some(other) => bail!("expected PairCommit, got {}", kind(&other)),
        None => bail!("peer closed the connection during pairing"),
    };
    let nonce = random_nonce()?;
    write_control(send, &hello(me)).await?;
    write_control(send, &Control::PairNonce(nonce)).await?;
    let sender_nonce = match read_handshake(recv).await? {
        Some(Control::PairReveal(n)) => n,
        Some(other) => bail!("expected PairReveal, got {}", kind(&other)),
        None => bail!("peer closed the connection during pairing"),
    };
    ensure!(
        sas::commitment(&sender_nonce) == commit,
        "the sender's pairing nonce does not match its commitment"
    );
    let code = pairing_code(conn, my_fp, peer_fp, sender_nonce, nonce)?;
    Ok(Handshake { peer, code })
}

fn hello(me: &DeviceInfo) -> Control {
    Control::Hello(Hello {
        protocol_version: PROTOCOL_VERSION,
        device: me.clone(),
    })
}

/// Reads one small handshake frame.
async fn read_handshake(recv: &mut RecvStream) -> Result<Option<Control>> {
    read_frame(recv, MAX_HANDSHAKE_FRAME).await
}

/// Reads the peer's `Hello`. Fails on a protocol mismatch, telling the peer
/// why, or if the peer claims a device id that is not its certificate's.
async fn read_hello(
    send: &mut SendStream,
    recv: &mut RecvStream,
    peer_fingerprint: &Fingerprint,
) -> Result<DeviceInfo> {
    let mut peer = match read_handshake(recv).await? {
        Some(Control::Hello(h)) if h.protocol_version == PROTOCOL_VERSION => h.device,
        Some(Control::Hello(mut h)) => {
            let msg = Control::Error(ErrorMsg {
                code: ErrorCode::IncompatibleVersion,
                message: format!(
                    "protocol {PROTOCOL_VERSION} wanted, got {}",
                    h.protocol_version
                ),
            });
            let _ = write_control(send, &msg).await;
            h.device.sanitize();
            if h.protocol_version < PROTOCOL_VERSION {
                bail!("{} runs an older One Drop; update it there", h.device.name);
            }
            bail!("{} runs a newer One Drop; update this app", h.device.name);
        }
        Some(Control::Error(e)) if e.code == ErrorCode::IncompatibleVersion => {
            bail!("the other device runs a different One Drop version; update both")
        }
        Some(Control::Error(e)) => bail!("peer refused: {:?}: {}", e.code, peer_text(&e.message)),
        Some(other) => bail!("expected Hello, got {}", kind(&other)),
        None => bail!("peer closed the connection during Hello"),
    };
    if peer.id != peer_fingerprint.device_id() {
        bail!("peer's device id does not match its certificate");
    }
    peer.sanitize();
    Ok(peer)
}

fn pairing_code(
    conn: &Connection,
    a: &Fingerprint,
    b: &Fingerprint,
    sender_nonce: [u8; NONCE_LEN],
    receiver_nonce: [u8; NONCE_LEN],
) -> Result<u32> {
    let mut channel = [0u8; 32];
    conn.export_keying_material(&mut channel, sas::EXPORTER_LABEL, b"")
        .map_err(|_| anyhow!("could not derive the verification code"))?;
    Ok(sas::verification_code(
        a,
        b,
        &Transcript {
            sender_nonce,
            receiver_nonce,
            channel,
        },
    ))
}

fn random_nonce() -> Result<[u8; NONCE_LEN]> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow!("the system random number generator failed"))?;
    Ok(nonce)
}

/// An error text from the peer, made safe to show: one line, no invisible
/// tricks, at most 200 characters.
pub(crate) fn peer_text(raw: &str) -> String {
    onedrop_proto::text::clean_label(raw, 200)
}

/// A message's name for errors, without its (peer-chosen) contents.
pub(crate) fn kind(msg: &Control) -> &'static str {
    match msg {
        Control::Hello(_) => "Hello",
        Control::Offer(_) => "Offer",
        Control::Accept(_) => "Accept",
        Control::Decline(_) => "Decline",
        Control::Pause(_) => "Pause",
        Control::Resume(_) => "Resume",
        Control::Cancel(_) => "Cancel",
        Control::ChunkNack(_) => "ChunkNack",
        Control::FileDone(_) => "FileDone",
        Control::FileResult(_) => "FileResult",
        Control::TransferDone(_) => "TransferDone",
        Control::Error(_) => "Error",
        Control::PairCommit(_) => "PairCommit",
        Control::PairNonce(_) => "PairNonce",
        Control::PairReveal(_) => "PairReveal",
    }
}
