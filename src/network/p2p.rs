//! Direct-only, reliable QUIC transport. Signaling exchanges endpoint metadata;
//! no desktop payload is ever passed to the signaling WebSocket.
//!
//! Connecting takes three steps on one UDP socket, so the NAT mapping survives:
//! discover addresses, punch until a path works both ways, then run QUIC on it.
use anyhow::{Context, Result, bail, ensure};
use quinn::{Endpoint, TransportConfig};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot},
    time::Instant,
};

const MAX_PACKET: usize = 8 * 1024 * 1024;
const SERVER_NAME: &str = "remotedesk.invalid";
const STUN_SERVERS: &str =
    "stun.l.google.com:19302,stun1.l.google.com:19302,stun.cloudflare.com:3478";
const MAX_ADDRESSES: usize = 8;

/// A zero first byte is never valid QUIC, so late punch packets are dropped by
/// the QUIC endpoint instead of being mistaken for a connection.
const PUNCH_MAGIC: &[u8; 9] = b"\0RDPUNCH3";
const PROBE: u8 = 1;
const PROBE_ACK: u8 = 2;
const PICK: u8 = 3;
const PICK_ACK: u8 = 4;

#[derive(Debug, Clone)]
pub struct PeerInfo {
    pub addresses: Vec<SocketAddr>,
    pub certificate: Vec<u8>,
}

pub enum EventKind {
    Local(PeerInfo),
    Connected(SocketAddr),
    Packet(Vec<u8>),
    Rtt(u64),
    Failed(String),
}

pub struct Event {
    pub session_id: String,
    pub kind: EventKind,
}

pub struct DirectSession {
    pub packets: mpsc::Sender<Vec<u8>>,
    pub peer: Option<oneshot::Sender<PeerInfo>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for DirectSession {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn spawn(session_id: String, host: bool, events: mpsc::Sender<Event>) -> DirectSession {
    let (packets, rx) = mpsc::channel(4);
    let (peer, peer_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        // Unit tests use real QUIC sockets on loopback, never external STUN.
        if let Err(error) = run(&session_id, host, peer_rx, rx, &events, !cfg!(test)).await {
            let _ = events
                .send(Event {
                    session_id,
                    kind: EventKind::Failed(format!(
                        "連線失敗：兩台電腦的網路無法直接連通（{error:#}）。可以換一個網路再試。"
                    )),
                })
                .await;
        }
    });
    DirectSession {
        packets,
        peer: Some(peer),
        task,
    }
}

pub fn valid_addresses(addresses: &[SocketAddr]) -> bool {
    !addresses.is_empty()
        && addresses.len() <= MAX_ADDRESSES
        && addresses.iter().all(|a| {
            a.port() >= 1024
                && match a.ip() {
                    IpAddr::V4(ip) => {
                        !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast()
                    }
                    // Initial transport deliberately uses one IPv4 UDP socket.
                    IpAddr::V6(_) => false,
                }
        })
}

fn transport() -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config.keep_alive_interval(Some(Duration::from_secs(2)));
    config.max_idle_timeout(Some(Duration::from_secs(12).try_into().unwrap()));
    config.max_concurrent_bidi_streams(1u8.into());
    config.max_concurrent_uni_streams(0u8.into());
    config.receive_window((16 * 1024 * 1024u32).into());
    Arc::new(config)
}

/// This computer's IPv4 addresses, the one on the default route first.
async fn local_addresses(port: u16) -> Vec<SocketAddr> {
    let mut ips = Vec::new();
    if let Ok(probe) = std::net::UdpSocket::bind("0.0.0.0:0") {
        // UDP connect chooses the local route without transmitting a packet.
        if probe.connect("192.0.2.1:3478").is_ok() {
            ips.extend(probe.local_addr().map(|a| a.ip()));
        }
    }
    #[cfg(target_os = "linux")]
    ips.extend(linux_interface_addresses());
    // Windows resolves its own name to the address of every network adapter.
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if let Ok(Ok(found)) = tokio::time::timeout(
            Duration::from_secs(1),
            tokio::net::lookup_host((name.as_str(), 0)),
        )
        .await
        {
            ips.extend(found.map(|a| a.ip()));
        }
    }
    let mut addresses = Vec::new();
    for ip in ips {
        let usable = matches!(ip, IpAddr::V4(v4)
            if !v4.is_unspecified() && !v4.is_loopback() && !v4.is_link_local());
        let address = SocketAddr::new(ip, port);
        if usable && !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    // Retain the default route first, then prefer tailnet addresses over
    // container or virtual adapters when the candidate list is truncated.
    if addresses.len() > 1 {
        addresses[1..].sort_by_key(|address| !is_tailnet_address(address.ip()));
    }
    addresses
}

fn is_tailnet_address(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]))
}

/// Include VPN and other non-default interfaces, which may be the only route
/// shared with the peer. getifaddrs returns a snapshot owned by libc.
#[cfg(target_os = "linux")]
fn linux_interface_addresses() -> Vec<IpAddr> {
    let mut addresses = Vec::new();
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return addresses;
        }
        let mut current = head;
        while let Some(interface) = current.as_ref() {
            if interface.ifa_flags & libc::IFF_UP as u32 != 0
                && let Some(address) = interface.ifa_addr.as_ref()
                && address.sa_family as i32 == libc::AF_INET
            {
                let address = &*(interface.ifa_addr as *const libc::sockaddr_in);
                addresses.push(IpAddr::V4(Ipv4Addr::from(address.sin_addr.s_addr.to_ne_bytes())));
            }
            current = interface.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    addresses
}

async fn public_addresses(socket: &UdpSocket) -> Vec<SocketAddr> {
    let names = std::env::var("REMOTEDESK_STUN_SERVER").unwrap_or_else(|_| STUN_SERVERS.to_owned());
    let mut lookups = tokio::task::JoinSet::new();
    for name in names.split(',').map(|name| name.trim().to_owned()) {
        lookups.spawn(async move {
            let lookup = tokio::net::lookup_host(name);
            let found = tokio::time::timeout(Duration::from_secs(2), lookup).await;
            found.ok()?.ok()?.find(SocketAddr::is_ipv4)
        });
    }
    let mut servers = Vec::new();
    while let Some(server) = lookups.join_next().await {
        if let Ok(Some(server)) = server {
            if !servers.contains(&server) {
                servers.push(server);
            }
        }
    }
    crate::stun::discover(socket, &servers).await
}

fn punch_packet(kind: u8, sid: &str) -> Vec<u8> {
    [PUNCH_MAGIC, &[kind][..], sid.as_bytes()].concat()
}

fn parse_punch(packet: &[u8], sid: &str) -> Option<u8> {
    let (kind, received_sid) = packet.strip_prefix(PUNCH_MAGIC)?.split_first()?;
    (received_sid == sid.as_bytes()).then_some(*kind)
}

fn is_private(address: &SocketAddr) -> bool {
    matches!(address.ip(), IpAddr::V4(ip) if ip.is_private() || ip.is_loopback())
}

/// Opens both NATs by sending from each side at once, and returns an address
/// proven to work in both directions. A NAT may use another public address for
/// the peer than STUN reported, so the source of every valid probe becomes a
/// candidate too. The controller picks the path; the host follows.
async fn punch(
    socket: &UdpSocket,
    sid: &str,
    host: bool,
    mut targets: Vec<SocketAddr>,
) -> Result<SocketAddr> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut working: Vec<SocketAddr> = Vec::new();
    let mut settle: Option<Instant> = None;
    let mut picked: Option<(SocketAddr, Instant)> = None;
    let mut buf = [0u8; 2048];
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                bail!("UDP 打洞逾時，雙方的封包無法互通");
            }
            _ = tick.tick() => {
                if let Some((address, since)) = picked {
                    // The host lingers to repeat a lost PICK_ACK. The controller
                    // gives up on the reply: the path itself already worked.
                    let wait = Duration::from_millis(if host { 400 } else { 2000 });
                    if since.elapsed() >= wait {
                        return Ok(address);
                    }
                    if !host {
                        let _ = socket.send_to(&punch_packet(PICK, sid), address).await;
                    }
                    continue;
                }
                if settle.is_some_and(|at| Instant::now() >= at) {
                    // Prefer the local network over a trip through the router.
                    let best = working.iter().find(|a| is_private(a)).unwrap_or(&working[0]);
                    picked = Some((*best, Instant::now()));
                    let _ = socket.send_to(&punch_packet(PICK, sid), best).await;
                    continue;
                }
                for address in &targets {
                    let _ = socket.send_to(&punch_packet(PROBE, sid), address).await;
                }
            }
            received = socket.recv_from(&mut buf) => {
                // Windows reports an earlier ICMP "port unreachable" here.
                let Ok((len, source)) = received else { continue };
                match parse_punch(&buf[..len], sid) {
                    Some(PROBE) => {
                        let _ = socket.send_to(&punch_packet(PROBE_ACK, sid), source).await;
                        if !targets.contains(&source) && targets.len() < 2 * MAX_ADDRESSES {
                            targets.push(source);
                        }
                    }
                    Some(PROBE_ACK) if !host => {
                        if !working.contains(&source) {
                            working.push(source);
                        }
                        settle.get_or_insert(Instant::now() + Duration::from_millis(250));
                    }
                    Some(PICK) if host => {
                        let _ = socket.send_to(&punch_packet(PICK_ACK, sid), source).await;
                        picked.get_or_insert((source, Instant::now()));
                    }
                    Some(PICK_ACK) if picked.is_some_and(|(address, _)| address == source) => {
                        return Ok(source);
                    }
                    _ => {}
                }
            }
        }
    }
}

type Link = (quinn::Connection, quinn::SendStream, quinn::RecvStream);

/// Completes QUIC and checks that the peer knows this session's ID.
async fn accept_link(incoming: quinn::Incoming, sid: String) -> Result<Link> {
    let connection = incoming.await?;
    let (send, mut recv) = connection.accept_bi().await?;
    let mut received = [0; 36];
    recv.read_exact(&mut received).await?;
    ensure!(received == sid.as_bytes(), "工作階段不符");
    Ok((connection, send, recv))
}

async fn host_link(endpoint: &Endpoint, sid: &str) -> Result<Link> {
    // Strangers may reach this port. They are checked side by side so that a
    // silent or wrong one can neither delay nor end the real session.
    let mut pending = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let incoming = incoming.context("P2P listener stopped")?;
                if pending.len() < MAX_ADDRESSES {
                    pending.spawn(accept_link(incoming, sid.to_owned()));
                } else {
                    incoming.refuse();
                }
            }
            Some(finished) = pending.join_next() => {
                if let Ok(Ok(link)) = finished {
                    return Ok(link);
                }
            }
        }
    }
}

async fn controller_link(
    endpoint: &mut Endpoint,
    sid: &str,
    address: SocketAddr,
    certificate: Vec<u8>,
) -> Result<Link> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(certificate))?;
    let mut config = quinn::ClientConfig::with_root_certificates(Arc::new(roots))?;
    config.transport_config(transport());
    endpoint.set_default_client_config(config);
    let connection = endpoint.connect(address, SERVER_NAME)?.await?;
    let (mut send, recv) = connection.open_bi().await?;
    send.write_all(sid.as_bytes()).await?;
    Ok((connection, send, recv))
}

async fn emit(events: &mpsc::Sender<Event>, sid: &str, kind: EventKind) -> Result<()> {
    events
        .send(Event {
            session_id: sid.to_owned(),
            kind,
        })
        .await
        .context("network task stopped")
}

async fn run(
    sid: &str,
    host: bool,
    peer_rx: oneshot::Receiver<PeerInfo>,
    packets: mpsc::Receiver<Vec<u8>>,
    events: &mpsc::Sender<Event>,
    discover_public: bool,
) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    let port = socket.local_addr()?.port();
    let (addresses, public) = if discover_public {
        // Discovery failure does not prevent an available LAN direct path.
        let mut addresses = local_addresses(port).await;
        let public = public_addresses(&socket).await;
        // Public addresses matter most when the list has to be cut short.
        addresses.truncate(MAX_ADDRESSES - public.len().min(MAX_ADDRESSES));
        addresses.extend(public.iter().filter(|a| valid_addresses(&[**a])));
        (addresses, public)
    } else {
        (
            vec![SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)],
            vec![],
        )
    };
    ensure!(!addresses.is_empty(), "無可用的本機或對外位址");
    let (server, certificate) = if host {
        let identity = rcgen::generate_simple_self_signed(vec![SERVER_NAME.into()])?;
        let cert = identity.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
        let mut config = quinn::ServerConfig::with_single_cert(vec![cert.clone()], key.into())?;
        config.transport_config(transport());
        (Some(config), cert.to_vec())
    } else {
        (None, Vec::new())
    };
    emit(
        events,
        sid,
        EventKind::Local(PeerInfo {
            addresses,
            certificate,
        }),
    )
    .await?;
    let peer = tokio::time::timeout(Duration::from_secs(15), peer_rx)
        .await
        .context("等待對方連線資訊逾時")??;
    ensure!(valid_addresses(&peer.addresses), "無效的對方位址");
    ensure!(peer.certificate.len() <= 4096, "對方憑證過大");
    ensure!(host || !peer.certificate.is_empty(), "缺少對方憑證");
    let path = punch(&socket, sid, host, peer.addresses)
        .await
        .context(match public.len() {
            0 if discover_public => "本機查不到對外位址，這個網路可能封鎖 UDP",
            0 | 1 => "本機網路支援打洞，問題可能在對方的網路或防火牆",
            _ => "本機是對稱型 NAT，這個網路不容易直連",
        })?;
    let mut endpoint = Endpoint::new(
        Default::default(),
        server,
        socket.into_std()?,
        Arc::new(quinn::TokioRuntime),
    )?;
    let (connection, mut send, mut recv) = tokio::time::timeout(Duration::from_secs(10), async {
        if host {
            host_link(&endpoint, sid).await
        } else {
            controller_link(&mut endpoint, sid, path, peer.certificate).await
        }
    })
    .await
    .context("QUIC 連線逾時")??;
    emit(
        events,
        sid,
        EventKind::Connected(connection.remote_address()),
    )
    .await?;
    let mut tasks = tokio::task::JoinSet::<Result<()>>::new();
    // Independent reader/writer keep framed writes cancellation-safe and let
    // small input packets travel while the other side is sending large frames.
    tasks.spawn(async move {
        let mut packets = packets;
        while let Some(packet) = packets.recv().await {
            ensure!(packet.len() <= MAX_PACKET, "P2P 封包過大");
            send.write_all(&(packet.len() as u32).to_be_bytes()).await?;
            send.write_all(&packet).await?;
        }
        Ok(())
    });
    let reader_events = events.clone();
    let reader_sid = sid.to_owned();
    tasks.spawn(async move {
        loop {
            let packet = read_packet(&mut recv).await?;
            emit(&reader_events, &reader_sid, EventKind::Packet(packet)).await?;
        }
    });
    let mut rtt_tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            _ = rtt_tick.tick() => {
                emit(events, sid, EventKind::Rtt(connection.rtt().as_millis() as u64)).await?;
            }
            result = tasks.join_next(), if !tasks.is_empty() => {
                match result { Some(Ok(Ok(()))) => {}, Some(Ok(Err(error))) => return Err(error), Some(Err(error)) => return Err(error.into()), None => {} }
            }
        }
    }
}

async fn read_packet(recv: &mut quinn::RecvStream) -> Result<Vec<u8>> {
    let mut length = [0; 4];
    recv.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    ensure!((36..=MAX_PACKET).contains(&length), "無效的 P2P 封包長度");
    let mut packet = vec![0; length];
    recv.read_exact(&mut packet).await?;
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crypto::SecureChannel,
        protocol::{SecurePayload, encode_relay_frame, split_relay_frame},
    };

    #[test]
    fn tailnet_candidates_cover_only_the_shared_address_range() {
        for address in ["100.64.0.1", "100.127.255.254"] {
            assert!(is_tailnet_address(address.parse().unwrap()));
        }
        for address in ["100.63.255.255", "100.128.0.1", "192.168.1.1", "::1"] {
            assert!(!is_tailnet_address(address.parse().unwrap()));
        }
    }

    async fn next(events: &mut mpsc::Receiver<Event>) -> EventKind {
        tokio::time::timeout(Duration::from_secs(12), events.recv())
            .await
            .unwrap()
            .unwrap()
            .kind
    }

    #[tokio::test]
    async fn direct_quic_preserves_encrypted_large_frames_and_input_order() {
        let sid = "00000000-0000-4000-8000-000000000000";
        let (host_events, mut host_rx) = mpsc::channel(32);
        let (control_events, mut control_rx) = mpsc::channel(32);
        let (host_peer, host_peer_rx) = oneshot::channel();
        let (control_peer, control_peer_rx) = oneshot::channel();
        let (host_tx, host_packets) = mpsc::channel(4);
        let (control_tx, control_packets) = mpsc::channel(4);
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(async move {
            run(sid, true, host_peer_rx, host_packets, &host_events, false).await
        });
        tasks.spawn(async move {
            run(
                sid,
                false,
                control_peer_rx,
                control_packets,
                &control_events,
                false,
            )
            .await
        });
        let EventKind::Local(host_info) = next(&mut host_rx).await else {
            panic!("host metadata missing")
        };
        let EventKind::Local(control_info) = next(&mut control_rx).await else {
            panic!("controller metadata missing")
        };
        assert!(!host_info.certificate.is_empty());
        assert!(control_info.certificate.is_empty());
        host_peer.send(control_info).ok().unwrap();
        control_peer.send(host_info).ok().unwrap();
        assert!(matches!(next(&mut host_rx).await, EventKind::Connected(_)));
        assert!(matches!(
            next(&mut control_rx).await,
            EventKind::Connected(_)
        ));
        let mut host_crypto =
            SecureChannel::from_shared_secret(b"PAKE-derived-test-secret", sid, true).unwrap();
        let mut control_crypto =
            SecureChannel::from_shared_secret(b"PAKE-derived-test-secret", sid, false).unwrap();
        // Multiple large frames cross RTT ticks and QUIC packet boundaries.
        for index in 0..5 {
            let data = vec![index; 512 * 1024];
            let encrypted = host_crypto.seal_bytes(sid, &data).unwrap();
            host_tx
                .send(encode_relay_frame(sid, &encrypted))
                .await
                .unwrap();
            let received = loop {
                if let EventKind::Packet(packet) = next(&mut control_rx).await {
                    break packet;
                }
            };
            let (received_sid, packet) = split_relay_frame(&received).unwrap();
            assert_eq!(received_sid, sid);
            assert_eq!(control_crypto.open_bytes(sid, packet).unwrap(), data);
            let reply = control_crypto
                .seal(sid, &SecurePayload::AuthConfirm)
                .unwrap();
            control_tx
                .send(encode_relay_frame(sid, &reply))
                .await
                .unwrap();
            let received = loop {
                if let EventKind::Packet(packet) = next(&mut host_rx).await {
                    break packet;
                }
            };
            assert!(matches!(
                host_crypto
                    .open(sid, split_relay_frame(&received).unwrap().1)
                    .unwrap(),
                SecurePayload::AuthConfirm
            ));
        }
    }

    /// The situation behind a carrier-grade or multi-WAN NAT: the host was told
    /// an address nobody answers on, and must learn the real one from probes.
    #[tokio::test]
    async fn punching_learns_an_address_stun_never_reported() {
        let sid = "00000000-0000-4000-8000-000000000001";
        let host = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let controller = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dead = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dead_address = dead.local_addr().unwrap();
        drop(dead);
        let host_address = host.local_addr().unwrap();
        let controller_address = controller.local_addr().unwrap();
        let (host_path, controller_path) = tokio::join!(
            punch(&host, sid, true, vec![dead_address]),
            punch(&controller, sid, false, vec![dead_address, host_address]),
        );
        assert_eq!(host_path.unwrap(), controller_address);
        assert_eq!(controller_path.unwrap(), host_address);
    }

    #[test]
    fn punch_packets_from_another_session_are_ignored() {
        let sid = "00000000-0000-4000-8000-000000000001";
        let packet = punch_packet(PROBE, sid);
        assert_eq!(parse_punch(&packet, sid), Some(PROBE));
        assert_eq!(
            parse_punch(&packet, "00000000-0000-4000-8000-000000000002"),
            None
        );
        assert_eq!(parse_punch(&packet[..9], sid), None);
        assert_eq!(parse_punch(b"unrelated", sid), None);
    }

    #[test]
    fn endpoint_metadata_rejects_invalid_and_oversized_candidate_sets() {
        assert!(valid_addresses(&["192.168.1.10:21119".parse().unwrap()]));
        assert!(!valid_addresses(&[]));
        for address in [
            "0.0.0.0:4000",
            "255.255.255.255:4000",
            "224.0.0.1:4000",
            "127.0.0.1:22",
            "[::1]:4000",
        ] {
            assert!(!valid_addresses(&[address.parse().unwrap()]));
        }
        assert!(!valid_addresses(&vec![
            "192.0.2.1:4000".parse().unwrap();
            9
        ]));
    }
}
