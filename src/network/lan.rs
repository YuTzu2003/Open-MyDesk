//! LAN discovery and direct transport. Desktop payloads retain the same PAKE
//! authentication and encrypted framing used by the relay transport.
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc,
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::{
    net::{TcpListener, UdpSocket},
    sync::mpsc,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};
use uuid::Uuid;

use crate::{
    client::{ClientHandle, NetEvent, Outbound},
    protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage, split_relay_frame},
};

const PORT: u16 = 21119;
const DISCOVERY_PORT: u16 = 21118;
const MAX_PEERS: usize = 4;

pub type Ids = Arc<Mutex<Vec<String>>>;

fn known(ids: &Ids, id: &str) -> bool {
    let ids = ids.lock().unwrap_or_else(|p| p.into_inner());
    ids.iter().any(|known| known == id)
}

const PREFIX: &str = "REMOTEDESK-DISCOVER-1 ";

/// Asks everyone who they are. The question is as long as any answer, so that
/// nobody can use this computer to send more to a third one than they sent.
const WHO: &str = "OPEN-MYDESK-WHO-1 ";
const HERE: &str = "OPEN-MYDESK-HERE-1 ";
const WHO_LENGTH: usize = 400;
const MAX_FOUND: usize = 100;

/// What a computer tells everyone in the local network about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub system: String,
    #[serde(default)]
    pub busy: bool,
}

/// `None` keeps this computer out of the lists of others.
pub type Card = Arc<Mutex<Option<Found>>>;

impl Found {
    pub fn this_computer(id: &str, name: &str) -> Self {
        let system = match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            _ => "Linux",
        };
        Self {
            id: id.to_owned(),
            name: shorten(name, 40),
            system: system.to_owned(),
            busy: false,
        }
    }

    fn answer(&self, busy: bool) -> Option<Vec<u8>> {
        let told = Self {
            busy,
            ..self.clone()
        };
        let answer = format!("{HERE}{}", serde_json::to_string(&told).ok()?);
        (answer.len() <= WHO_LENGTH).then(|| answer.into_bytes())
    }

    fn parse(packet: &[u8]) -> Option<Self> {
        let json = std::str::from_utf8(packet).ok()?.strip_prefix(HERE)?;
        let found: Self = serde_json::from_str(json).ok()?;
        Some(Self {
            id: crate::peers::normalize_id(&found.id).ok()?,
            name: shorten(&found.name, 40),
            system: shorten(&found.system, 20),
            busy: found.busy,
        })
    }
}

fn shorten(text: &str, most: usize) -> String {
    let text = text.chars().filter(|c| !c.is_control());
    text.take(most).collect::<String>().trim().to_owned()
}

/// Everyone who answers within two seconds, by name.
pub fn find_all() -> std_mpsc::Receiver<Vec<Found>> {
    let (sender, receiver) = std_mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let found = runtime.map(|runtime| runtime.block_on(ask_everyone("255.255.255.255")));
        let _ = sender.send(found.ok().and_then(Result::ok).unwrap_or_default());
    });
    receiver
}

async fn ask_everyone(address: &str) -> Result<Vec<Found>> {
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    socket.set_broadcast(true)?;
    let question = format!("{WHO:<WHO_LENGTH$}");
    let mut found = HashMap::<String, Found>::new();
    let mut buffer = [0u8; 1024];
    let mut again = tokio::time::interval(Duration::from_millis(600));
    let end = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(end);
    loop {
        tokio::select! {
            _ = &mut end => break,
            _ = again.tick() => {
                let _ = socket.send_to(question.as_bytes(), (address, DISCOVERY_PORT)).await;
            }
            (length, _) = receive(&socket, &mut buffer) => {
                if let Some(one) = Found::parse(&buffer[..length])
                    && (found.len() < MAX_FOUND || found.contains_key(&one.id))
                {
                    found.insert(one.id.clone(), one);
                }
            }
        }
    }
    let mut found: Vec<Found> = found.into_values().collect();
    found.sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
    Ok(found)
}

pub fn spawn_status_probe(ids: Vec<String>) -> ClientHandle {
    let (outbound, mut commands) = mpsc::unbounded_channel();
    let (events, receiver) = std_mpsc::channel();
    thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread().enable_all().build().and_then(|rt| {
            rt.block_on(async {
                let socket = UdpSocket::bind("0.0.0.0:0").await?;
                socket.set_broadcast(true)?;
                let mut online = std::collections::HashMap::new();
                let deadline = tokio::time::sleep(Duration::from_secs(3));
                tokio::pin!(deadline);
                let mut retry = tokio::time::interval(Duration::from_millis(700));
                let mut buf = [0; 512];
                loop {
                    tokio::select! {
                        _ = &mut deadline => break,
                        _ = retry.tick() => {
                            for id in &ids {
                                socket.send_to(format!("{PREFIX}{id}").as_bytes(), ("255.255.255.255", DISCOVERY_PORT)).await?;
                            }
                        },
                        command = commands.recv() => if matches!(command, Some(Outbound::Stop) | None) { return Ok(()); },
                        (n, _) = receive(&socket, &mut buf) => {
                            if let Ok(response) = std::str::from_utf8(&buf[..n]) {
                                for id in &ids {
                                    if response == format!("{PREFIX}{id} {PORT}") { online.insert(id.clone(), false); }
                                    if response == format!("{PREFIX}{id} {PORT} BUSY") { online.insert(id.clone(), true); }
                                }
                            }
                        }
                    }
                }
                for id in ids {
                    let present = online.contains_key(&id);
                    let busy = online.get(&id).copied().unwrap_or(false);
                    let _ = events.send(NetEvent::Server(ServerMessage::DeviceStatus {
                        device_id: id, online: present, busy,
                        last_seen_utc: present.then(|| chrono::Utc::now().to_rfc3339()),
                    }));
                }
                Ok::<_, std::io::Error>(())
            })
        });
        if let Err(error) = result {
            let _ = events.send(NetEvent::Status(format!("狀態查詢失敗：{error}")));
        }
        let _ = events.send(NetEvent::Stopped);
    });
    ClientHandle {
        outbound,
        events: receiver,
    }
}

/// Answers to all of `ids`, which may change meanwhile.
pub fn spawn_host(ids: Ids, card: Card) -> ClientHandle {
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = std_mpsc::channel();
    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        match rt {
            Ok(rt) => {
                if let Err(error) = rt.block_on(host_loop(ids, card, out_rx, event_tx.clone())) {
                    let _ = event_tx.send(NetEvent::Status(format!("區網服務啟動失敗：{error:#}")));
                }
            }
            Err(error) => {
                let _ = event_tx.send(NetEvent::Status(format!("網路執行緒啟動失敗：{error}")));
            }
        }
        let _ = event_tx.send(NetEvent::Stopped);
    });
    ClientHandle {
        outbound: out_tx,
        events: event_rx,
    }
}

async fn host_loop(
    ids: Ids,
    card: Card,
    mut outbound: mpsc::UnboundedReceiver<Outbound>,
    events: std_mpsc::Sender<NetEvent>,
) -> Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", PORT))
        .await
        .context("TCP 21119 無法監聽")?;
    let discovery = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT))
        .await
        .context("UDP 21118 無法監聽")?;
    let _ = events.send(NetEvent::Status("區網在線，等待連線".into()));
    let busy = Arc::new(AtomicBool::new(false));
    let discovery_busy = busy.clone();
    let discovery_ids = ids.clone();
    let mut discovery_tasks = tokio::task::JoinSet::new();
    discovery_tasks.spawn(async move {
        let mut buf = [0u8; 512];
        loop {
            let (n, sender) = receive(&discovery, &mut buf).await;
            if let Ok(query) = std::str::from_utf8(&buf[..n]) {
                if n >= WHO_LENGTH && query.starts_with(WHO) {
                    let card = card.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    let busy = discovery_busy.load(Ordering::Relaxed);
                    if let Some(answer) = card.and_then(|card| card.answer(busy)) {
                        let _ = discovery.send_to(&answer, sender).await;
                    }
                    continue;
                }
                let asked = query.strip_prefix(PREFIX);
                if let Some(id) = asked.filter(|id| known(&discovery_ids, id)) {
                    let suffix = if discovery_busy.load(Ordering::Relaxed) {
                        " BUSY"
                    } else {
                        ""
                    };
                    let _ = discovery
                        .send_to(format!("{PREFIX}{id} {PORT}{suffix}").as_bytes(), sender)
                        .await;
                }
            }
        }
        #[allow(unreachable_code)]
        Ok::<_, std::io::Error>(())
    });
    // One peer may be in control while the next one is being verified.
    let mut peers = HashMap::<String, mpsc::UnboundedSender<Outbound>>::new();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            command = outbound.recv() => match command {
                Some(Outbound::Stop) | None => {
                    // Peers still get what was sent to them before.
                    peers.clear();
                    let finished = async { while tasks.join_next().await.is_some() {} };
                    let _ = tokio::time::timeout(Duration::from_secs(1), finished).await;
                    return Ok(());
                }
                Some(Outbound::Binary(frame)) => {
                    let peer = split_relay_frame(&frame).and_then(|(id, _)| peers.get(id));
                    if let Some(peer) = peer {
                        let _ = peer.send(Outbound::Binary(frame));
                    }
                }
                Some(Outbound::Control(message)) => {
                    let peer = message.session_id().and_then(|id| peers.get(id));
                    if let Some(peer) = peer {
                        let _ = peer.send(Outbound::Control(message));
                    }
                }
            },
            result = discovery_tasks.join_next() => {
                if let Some(result) = result { result??; }
                anyhow::bail!("區網狀態服務已停止");
            },
            Some(ended) = tasks.join_next(), if !tasks.is_empty() => {
                if let Ok(session_id) = ended {
                    peers.remove(&session_id);
                }
                busy.store(!peers.is_empty(), Ordering::Relaxed);
                if peers.is_empty() {
                    let _ = events.send(NetEvent::Status("區網在線，等待連線".into()));
                }
            }
            accepted = listener.accept() => {
                let (stream, peer) = accepted?;
                if tasks.len() >= MAX_PEERS {
                    continue;
                }
                // Input and frames must not wait to be merged into packets.
                let _ = stream.set_nodelay(true);
                if peers.is_empty() {
                    let _ = events.send(NetEvent::Status(format!("收到區網連線：{peer}")));
                }
                let session_id = Uuid::new_v4().to_string();
                let (to_peer, commands) = mpsc::unbounded_channel();
                peers.insert(session_id.clone(), to_peer);
                busy.store(true, Ordering::Relaxed);
                let (ids, events) = (ids.clone(), events.clone());
                tasks.spawn(async move {
                    let accepting = tokio::time::timeout(Duration::from_secs(5), accept_async(stream));
                    if let Ok(Ok(socket)) = accepting.await {
                        if let Err(error) = serve_peer(socket, &session_id, &ids, commands, &events).await {
                            tracing::info!("LAN peer ended: {error:#}");
                        }
                    }
                    session_id
                });
            }
        }
    }
}

async fn serve_peer(
    socket: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    session_id: &str,
    ids: &Ids,
    mut outbound: mpsc::UnboundedReceiver<Outbound>,
    events: &std_mpsc::Sender<NetEvent>,
) -> Result<()> {
    let address = socket.get_ref().peer_addr().ok().map(|peer| peer.ip());
    let (mut tx, mut rx) = socket.split();
    let first = tokio::time::timeout(Duration::from_secs(5), rx.next()).await;
    let Some(Ok(Message::Text(text))) = first.ok().flatten() else {
        return Ok(());
    };
    let Ok(ClientMessage::Connect {
        target_device_id,
        controller_name,
        unattended,
        protocol_version,
        file_drop,
    }) = serde_json::from_str::<ClientMessage>(&text)
    else {
        return Ok(());
    };
    if !known(ids, &target_device_id) || protocol_version != PROTOCOL_VERSION {
        return Ok(());
    }
    let session_id = session_id.to_owned();
    send(
        &mut tx,
        &ServerMessage::SessionWaiting {
            session_id: session_id.clone(),
        },
    )
    .await?;
    let _ = events.send(NetEvent::Server(ServerMessage::SessionOffer {
        session_id: session_id.clone(),
        controller_name,
        unattended,
        file_drop,
        address,
        target: Some(target_device_id),
    }));
    let mut allowed = false;
    loop {
        tokio::select! {
            command = outbound.recv() => match command {
                Some(Outbound::Stop) | None => return Ok(()),
                Some(Outbound::Binary(bytes)) => if tx.send(Message::Binary(bytes.into())).await.is_err() { break },
                Some(Outbound::Control(message)) => {
                    let translated = match message {
                        ClientMessage::Respond { session_id: id, accepted, allow_control, reason } if id == session_id => {
                            if accepted { allowed = allow_control; Some(ServerMessage::SessionAccepted { session_id: id, allow_control }) }
                            else { Some(ServerMessage::SessionRejected { session_id: id, reason: reason.unwrap_or_else(|| "被控端拒絕了連線".into()) }) }
                        },
                        ClientMessage::SessionOptions { session_id: id, password, confirm } if id == session_id => Some(ServerMessage::SessionOptions { session_id: id, password, confirm }),
                        ClientMessage::SessionReady { session_id: id, host_pake_message, secret_kind } if id == session_id => Some(ServerMessage::SessionReady { session_id: id, host_pake_message, secret_kind }),
                        ClientMessage::SessionActive { session_id: id } if id == session_id => {
                            let active = ServerMessage::SessionActive { session_id: id, allow_control: allowed };
                            let _ = events.send(NetEvent::Server(active.clone()));
                            Some(active)
                        },
                        ClientMessage::CloseSession { session_id: id, reason } if id == session_id => Some(ServerMessage::SessionEnded { session_id: id, reason }),
                        ClientMessage::Ping => { let _ = events.send(NetEvent::Server(ServerMessage::Pong)); None },
                        _ => None,
                    };
                    if let Some(message) = translated {
                        let end = matches!(message, ServerMessage::SessionRejected { .. } | ServerMessage::SessionEnded { .. });
                        if send(&mut tx, &message).await.is_err() || end { break; }
                    }
                }
            },
            incoming = rx.next() => match incoming {
                Some(Ok(Message::Binary(bytes))) => { let _ = events.send(NetEvent::Binary(bytes.to_vec())); },
                Some(Ok(Message::Text(text))) => if let Ok(message) = serde_json::from_str::<ClientMessage>(&text) {
                    match message {
                        ClientMessage::PakeMessage { session_id: id, message } if id == session_id => { let _ = events.send(NetEvent::Server(ServerMessage::PakeMessage { session_id: id, message })); },
                        ClientMessage::CloseSession { session_id: id, reason } if id == session_id => { let _ = events.send(NetEvent::Server(ServerMessage::SessionEnded { session_id: id, reason })); break; },
                        ClientMessage::Ping => { send(&mut tx, &ServerMessage::Pong).await?; },
                        _ => {}
                    }
                },
                Some(Ok(Message::Ping(bytes))) => { let _ = tx.send(Message::Pong(bytes)).await; },
                Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {},
                _ => break,
            }
        }
    }
    let _ = events.send(NetEvent::Server(ServerMessage::SessionEnded {
        session_id,
        reason: "區網連線中斷".into(),
    }));
    Ok(())
}

async fn send<S>(tx: &mut S, message: &ServerMessage) -> Result<()>
where
    S: futures_util::Sink<Message> + Unpin,
    S::Error: std::error::Error + Send + Sync + 'static,
{
    tx.send(Message::Text(serde_json::to_string(message)?.into()))
        .await?;
    Ok(())
}

/// Windows reports here that some device could not be reached by an earlier
/// packet, which must not end the search for the others.
async fn receive(socket: &UdpSocket, buffer: &mut [u8]) -> (usize, SocketAddr) {
    loop {
        match socket.recv_from(buffer).await {
            Ok(received) => return received,
            Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
}

pub async fn discover(device_id: &str) -> Result<SocketAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    socket.set_broadcast(true)?;
    let query = format!("{PREFIX}{device_id}");
    let mut buf = [0u8; 512];
    let expected = format!("{PREFIX}{device_id} {PORT}");
    let found = tokio::time::timeout(Duration::from_millis(1500), async {
        let mut retry = tokio::time::interval(Duration::from_millis(300));
        loop {
            tokio::select! {
                _ = retry.tick() => { socket.send_to(query.as_bytes(), ("255.255.255.255", DISCOVERY_PORT)).await?; }
                (n, peer) = receive(&socket, &mut buf) => {
                    // Whoever is using it makes way once we are verified.
                    let busy = format!("{expected} BUSY");
                    if buf[..n] == *expected.as_bytes() || buf[..n] == *busy.as_bytes() {
                        return Ok::<_, std::io::Error>(SocketAddr::new(peer.ip(), PORT));
                    }
                }
            }
        }
    })
    .await
    .context("區域網路找不到這台電腦")??;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};

    #[test]
    fn answers_are_never_longer_than_the_question() {
        let longest = Found::this_computer("ABCDEF123456", &"電".repeat(200));
        let answer = longest.answer(true).unwrap();
        assert!(answer.len() <= WHO_LENGTH);
        let found = Found::parse(&answer).unwrap();
        assert!(found.busy && found.name.chars().count() == 40);
        assert!(Found::parse(b"OPEN-MYDESK-HERE-1 {}").is_none());
        let bad = br#"OPEN-MYDESK-HERE-1 {"id":"../x","name":"a","system":"b"}"#;
        assert!(Found::parse(bad).is_none());
    }

    #[tokio::test]
    async fn lan_discovery_and_approval_flow() {
        let id = "ABCDEF123456".to_owned();
        let ids = vec!["OTHERID12345".to_owned(), id.clone()];
        let card = Card::default();
        let host = spawn_host(Arc::new(Mutex::new(ids)), card.clone());
        let status = host.events.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(status, NetEvent::Status(ref s) if s.contains("區網在線")),
            "{status:?}"
        );

        let discovery = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        discovery
            .send_to(
                format!("{PREFIX}{id}").as_bytes(),
                ("127.0.0.1", DISCOVERY_PORT),
            )
            .await
            .unwrap();
        let mut buf = [0; 512];
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), discovery.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], format!("{PREFIX}{id} {PORT}").as_bytes());

        // Who wants to be found is, and nobody else. Short questions, which
        // could be abused, get no answer.
        assert!(ask_everyone("127.0.0.1").await.unwrap().is_empty());
        let me = Found::this_computer(&id, "辦公室\n主機");
        *card.lock().unwrap() = Some(me.clone());
        assert_eq!(ask_everyone("127.0.0.1").await.unwrap(), [me]);
        let short = WHO.as_bytes();
        discovery
            .send_to(short, ("127.0.0.1", DISCOVERY_PORT))
            .await
            .unwrap();
        let silent = Duration::from_millis(300);
        let answer = tokio::time::timeout(silent, discovery.recv_from(&mut buf));
        assert!(answer.await.is_err());

        let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{PORT}/ws"))
            .await
            .unwrap();
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientMessage::Connect {
                    target_device_id: id,
                    controller_name: "test viewer".into(),
                    unattended: false,
                    protocol_version: PROTOCOL_VERSION,
                    file_drop: false,
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        let Message::Text(waiting) = socket.next().await.unwrap().unwrap() else {
            panic!("missing waiting message")
        };
        let ServerMessage::SessionWaiting { session_id } = serde_json::from_str(&waiting).unwrap()
        else {
            panic!("wrong waiting message")
        };
        let mut offered = false;
        while let Ok(event) = host.events.recv_timeout(Duration::from_secs(2)) {
            if matches!(event, NetEvent::Server(ServerMessage::SessionOffer { ref session_id, .. }) if *session_id == session_id_for_test(&waiting))
            {
                offered = true;
                break;
            }
        }
        assert!(offered);
        host.outbound
            .send(Outbound::Control(ClientMessage::Respond {
                session_id: session_id.clone(),
                accepted: true,
                allow_control: false,
                reason: None,
            }))
            .unwrap();
        let Message::Text(accepted) = socket.next().await.unwrap().unwrap() else {
            panic!("missing approval")
        };
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&accepted).unwrap(),
            ServerMessage::SessionAccepted {
                allow_control: false,
                ..
            }
        ));
        // Discovery stays responsive while another peer owns the session.
        discovery
            .send_to(
                format!("{PREFIX}ABCDEF123456").as_bytes(),
                ("127.0.0.1", DISCOVERY_PORT),
            )
            .await
            .unwrap();
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), discovery.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            &buf[..n],
            format!("{PREFIX}ABCDEF123456 {PORT} BUSY").as_bytes()
        );
        // The next controller gets its own session in the meantime.
        let next = crate::client::spawn_controller(
            true,
            None,
            "ABCDEF123456".into(),
            "next".into(),
            false,
        );
        let second = loop {
            match host.events.recv_timeout(Duration::from_secs(5)).unwrap() {
                NetEvent::Server(ServerMessage::SessionOffer {
                    session_id,
                    address,
                    target,
                    ..
                }) => {
                    assert!(address.is_some());
                    assert_eq!(target.as_deref(), Some("ABCDEF123456"));
                    break session_id;
                }
                _ => continue,
            }
        };
        assert_ne!(second, session_id);
        let frame = crate::protocol::encode_relay_frame(&second, b"for the second");
        host.outbound.send(Outbound::Binary(frame.clone())).unwrap();
        loop {
            match next.events.recv_timeout(Duration::from_secs(5)).unwrap() {
                NetEvent::Binary(received) => {
                    assert_eq!(received, frame);
                    break;
                }
                _ => continue,
            }
        }
        host.outbound
            .send(Outbound::Control(ClientMessage::CloseSession {
                session_id,
                reason: "test".into(),
            }))
            .unwrap();
        let Message::Text(ended) = socket.next().await.unwrap().unwrap() else {
            panic!("missing close")
        };
        assert!(matches!(
            serde_json::from_str::<ServerMessage>(&ended).unwrap(),
            ServerMessage::SessionEnded { .. }
        ));
        host.outbound.send(Outbound::Stop).unwrap();
    }

    fn session_id_for_test(waiting: &str) -> String {
        let ServerMessage::SessionWaiting { session_id } = serde_json::from_str(waiting).unwrap()
        else {
            unreachable!()
        };
        session_id
    }
}
