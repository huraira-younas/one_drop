//! QUIC endpoints, connections and framed reads/writes on QUIC streams.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use onedrop_proto::frame::{decode_payload, encode_frame, frame_len};
use onedrop_proto::{
    Control, DeviceInfo, ErrorCode, ErrorMsg, Fingerprint, Hello, MAX_CONTROL_FRAME,
    PROTOCOL_VERSION,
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

fn transport_config() -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(
        Duration::from_secs(30)
            .try_into()
            .expect("30 s is a valid idle timeout"),
    ));
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    // Large windows keep a fast LAN link full.
    t.stream_receive_window(VarInt::from_u32(16 << 20));
    t.receive_window(VarInt::from_u32(64 << 20));
    t.send_window(64 << 20);
    t.max_concurrent_uni_streams(VarInt::from_u32(16));
    t.max_concurrent_bidi_streams(VarInt::from_u32(4));
    t
}

/// A listening endpoint on `port` (all IPv4 interfaces). If the port is
/// taken, falls back to a port the OS picks; read it with `local_addr()`.
pub fn server_endpoint(identity: &Identity, port: u16) -> Result<Endpoint> {
    let crypto = QuicServerConfig::try_from(tls::server_config(identity)?)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(Arc::new(transport_config()));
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
    config.transport_config(Arc::new(transport_config()));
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

pub(crate) async fn write_control(stream: &mut SendStream, msg: &Control) -> Result<()> {
    write_frame(stream, msg, MAX_CONTROL_FRAME).await
}

pub(crate) async fn read_control(stream: &mut RecvStream) -> Result<Option<Control>> {
    read_frame(stream, MAX_CONTROL_FRAME).await
}

/// Sends our `Hello` and reads the peer's. Fails on a protocol mismatch or if
/// the peer claims a device id that is not its certificate's.
pub(crate) async fn exchange_hello(
    send: &mut SendStream,
    recv: &mut RecvStream,
    me: &DeviceInfo,
    peer_fingerprint: &Fingerprint,
) -> Result<DeviceInfo> {
    let hello = Control::Hello(Hello {
        protocol_version: PROTOCOL_VERSION,
        device: me.clone(),
    });
    write_control(send, &hello).await?;
    let peer = match read_control(recv).await? {
        Some(Control::Hello(h)) if h.protocol_version == PROTOCOL_VERSION => h.device,
        Some(Control::Hello(h)) => {
            let msg = Control::Error(ErrorMsg {
                code: ErrorCode::IncompatibleVersion,
                message: format!(
                    "protocol {PROTOCOL_VERSION} wanted, got {}",
                    h.protocol_version
                ),
            });
            let _ = write_control(send, &msg).await;
            bail!(
                "peer speaks protocol version {}, this app speaks {PROTOCOL_VERSION}; update One Drop",
                h.protocol_version
            );
        }
        Some(Control::Error(e)) => bail!("peer refused: {:?}: {}", e.code, e.message),
        Some(other) => bail!("expected Hello, got {other:?}"),
        None => bail!("peer closed the connection during Hello"),
    };
    if peer.id != peer_fingerprint.device_id() {
        bail!("peer's device id does not match its certificate");
    }
    Ok(peer)
}
