use std::{sync::mpsc as std_mpsc, thread, time::Duration};

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async_with_config, tungstenite::Message};

use crate::protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage};

#[derive(Debug)]
pub enum NetEvent {
    Status(String),
    Server(ServerMessage),
    Binary(Vec<u8>),
    DirectConnected(std::net::SocketAddr),
    DirectRtt(u64),
    Stopped,
}

#[derive(Debug)]
pub enum Outbound {
    Control(ClientMessage),
    Binary(Vec<u8>),
    Stop,
}

pub struct ClientHandle {
    pub outbound: mpsc::UnboundedSender<Outbound>,
    pub events: std_mpsc::Receiver<NetEvent>,
}

#[derive(Clone)]
enum ClientRole {
    Monitor,
    Host {
        device_id: Option<String>,
        token: Option<String>,
    },
    Controller {
        target_device_id: String,
        controller_name: String,
        unattended: bool,
    },
}

pub fn spawn_monitor(server_url: String) -> ClientHandle {
    spawn_client(server_url, ClientRole::Monitor)
}

pub fn spawn_host(
    server_url: String,
    device_id: Option<String>,
    token: Option<String>,
) -> ClientHandle {
    spawn_client(server_url, ClientRole::Host { device_id, token })
}

pub fn spawn_controller(
    server_url: String,
    target_device_id: String,
    controller_name: String,
    unattended: bool,
) -> ClientHandle {
    spawn_client(
        server_url,
        ClientRole::Controller {
            target_device_id,
            controller_name,
            unattended,
        },
    )
}

pub fn spawn_lan_controller(
    target_device_id: String,
    controller_name: String,
    unattended: bool,
) -> ClientHandle {
    spawn_client(
        "lan://discover".to_owned(),
        ClientRole::Controller {
            target_device_id,
            controller_name,
            unattended,
        },
    )
}

fn spawn_client(server_url: String, role: ClientRole) -> ClientHandle {
    let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = std_mpsc::channel();
    thread::Builder::new()
        .name("remotedesk-network".to_owned())
        .spawn(move || {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => {
                    let result = runtime.block_on(client_loop(
                        if server_url == "lan://discover" {
                            server_url
                        } else {
                            websocket_url(&server_url)
                        },
                        role,
                        outbound_rx,
                        event_tx.clone(),
                    ));
                    if let Err(error) = result {
                        let _ = event_tx.send(NetEvent::Status(format!("網路錯誤：{error:#}")));
                    }
                }
                Err(error) => {
                    let _ = event_tx.send(NetEvent::Status(format!("啟動網路執行緒失敗：{error}")));
                }
            }
            let _ = event_tx.send(NetEvent::Stopped);
        })
        .expect("could not start RemoteDesk network thread");
    ClientHandle {
        outbound: outbound_tx,
        events: event_rx,
    }
}

async fn client_loop(
    url: String,
    mut role: ClientRole,
    mut outbound_rx: mpsc::UnboundedReceiver<Outbound>,
    event_tx: std_mpsc::Sender<NetEvent>,
) -> Result<()> {
    if url != "lan://discover" {
        let parsed = url::Url::parse(&url)?;
        let local_ws = parsed.scheme() == "ws"
            && parsed.host_str().is_some_and(|host| {
                host == "localhost"
                    || host.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
                        std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
                        std::net::IpAddr::V6(ip) => ip.is_loopback(),
                    })
            });
        anyhow::ensure!(
            parsed.scheme() == "wss" || local_ws,
            "公開網路的 ID 協調服務必須使用 wss:// 加密連線"
        );
    }
    let mut retry_seconds = 1u64;
    loop {
        let connect_url = if url == "lan://discover" {
            let _ = event_tx.send(NetEvent::Status("正在搜尋區網裝置…".into()));
            let ClientRole::Controller {
                target_device_id, ..
            } = &role
            else {
                return Ok(());
            };
            let discovery = tokio::select! {
                result = crate::lan::discover(target_device_id) => result,
                command = outbound_rx.recv() => {
                    if matches!(command, Some(Outbound::Stop) | None) { return Ok(()); }
                    continue;
                }
            };
            match discovery {
                Ok(address) => format!("ws://{address}/ws"),
                Err(error) => {
                    let _ = event_tx.send(NetEvent::Status(format!("區網搜尋失敗：{error:#}")));
                    return Ok(());
                }
            }
        } else {
            url.clone()
        };
        let _ = event_tx.send(NetEvent::Status(format!("連線至 {connect_url}")));
        let connection = tokio::time::timeout(
            Duration::from_secs(10),
            connect_async_with_config(&connect_url, None, true),
        )
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result.map_err(anyhow::Error::from));
        let (socket, _) = match connection {
            Ok(result) => result,
            Err(error) => {
                let _ = event_tx.send(NetEvent::Status(format!(
                    "ID 協調服務不可達，{retry_seconds} 秒後重試：{error:?}"
                )));
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(retry_seconds)) => {},
                    command = outbound_rx.recv() => {
                        if matches!(command, Some(Outbound::Stop) | None) {
                            return Ok(());
                        }
                    }
                }
                retry_seconds = (retry_seconds * 2).min(15);
                continue;
            }
        };
        retry_seconds = 1;
        let _ = event_tx.send(NetEvent::Status("伺服器已連線".to_owned()));
        let (mut socket_tx, mut socket_rx) = socket.split();

        match &role {
            ClientRole::Monitor => {}
            ClientRole::Host { device_id, token } => {
                send_text(
                    &mut socket_tx,
                    ClientMessage::RegisterHost {
                        device_id: device_id.clone(),
                        token: token.clone(),
                        protocol_version: PROTOCOL_VERSION,
                    },
                )
                .await?;
            }
            ClientRole::Controller {
                target_device_id,
                controller_name,
                unattended,
            } => {
                send_text(
                    &mut socket_tx,
                    ClientMessage::Connect {
                        target_device_id: target_device_id.clone(),
                        controller_name: controller_name.clone(),
                        unattended: *unattended,
                        protocol_version: PROTOCOL_VERSION,
                    },
                )
                .await?;
            }
        }

        let (direct_events, mut direct_rx) = mpsc::channel::<crate::p2p::Event>(12);
        // A host verifies the next controller while one is still in control.
        let mut directs = std::collections::HashMap::<String, crate::p2p::DirectSession>::new();
        let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
        let mut last_received = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if last_received.elapsed() > Duration::from_secs(35) { break; }
                    if send_text(&mut socket_tx, ClientMessage::Ping).await.is_err() { break; }
                }
                event = direct_rx.recv() => {
                    let Some(event) = event else { break; };
                    if !directs.contains_key(&event.session_id) { continue; }
                    use crate::p2p::EventKind;
                    match event.kind {
                        EventKind::Local(info) => {
                            if send_text(&mut socket_tx, ClientMessage::PeerEndpoint { session_id: event.session_id, addresses: info.addresses, certificate: info.certificate }).await.is_err() { break; }
                        }
                        EventKind::Connected(peer) => { let _ = event_tx.send(NetEvent::DirectConnected(peer)); }
                        EventKind::Rtt(ms) => { let _ = event_tx.send(NetEvent::DirectRtt(ms)); }
                        EventKind::Packet(packet) => {
                            if crate::protocol::split_relay_frame(&packet).is_some_and(|(sid,_)| sid == event.session_id) {
                                let _ = event_tx.send(NetEvent::Binary(packet));
                            }
                        }
                        EventKind::Failed(reason) => {
                            let _ = send_text(&mut socket_tx, ClientMessage::CloseSession { session_id: event.session_id.clone(), reason: reason.clone() }).await;
                            directs.remove(&event.session_id);
                            let _ = event_tx.send(NetEvent::Server(ServerMessage::SessionEnded { session_id: event.session_id, reason }));
                            if matches!(role, ClientRole::Controller { .. }) { return Ok(()); }
                        }
                    }
                }
                outgoing = outbound_rx.recv() => {
                    match outgoing {
                        Some(Outbound::Stop) | None => return Ok(()),
                        Some(Outbound::Control(message)) => {
                            // The peer learns the reason from the service. Closing the direct
                            // connection at once would reach it first, as an unexplained error.
                            if let ClientMessage::CloseSession { session_id, .. } = &message {
                                if let Some(direct) = directs.remove(session_id) {
                                    tokio::spawn(async move {
                                        tokio::time::sleep(Duration::from_millis(500)).await;
                                        drop(direct);
                                    });
                                }
                            }
                            if send_text(&mut socket_tx, message).await.is_err() {
                                break;
                            }
                        }
                        Some(Outbound::Binary(bytes)) => {
                            if url == "lan://discover" {
                                if socket_tx.send(Message::Binary(bytes.into())).await.is_err() { break; }
                            } else if let Some(session) = crate::protocol::split_relay_frame(&bytes).and_then(|(sid,_)| directs.get(sid)) {
                                if !matches!(tokio::time::timeout(Duration::from_secs(10), session.packets.send(bytes)).await, Ok(Ok(()))) { break; }
                            } else if directs.is_empty() {
                                let _ = event_tx.send(NetEvent::Status("P2P 尚未建立，未傳送畫面資料".into()));
                            }
                        }
                    }
                }
                incoming = socket_rx.next() => {
                    last_received = tokio::time::Instant::now();
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            match serde_json::from_str::<ServerMessage>(&text) {
                                Ok(message) => {
                                    match &message {
                                        ServerMessage::SessionAccepted { session_id, .. } if url != "lan://discover" => {
                                            directs.entry(session_id.clone()).or_insert_with(|| {
                                                crate::p2p::spawn(session_id.clone(), matches!(role, ClientRole::Host { .. }), direct_events.clone())
                                            });
                                        }
                                        ServerMessage::PeerEndpoint { session_id, addresses, certificate } => {
                                            if let Some(d) = directs.get_mut(session_id) {
                                                if let Some(peer) = d.peer.take() { let _ = peer.send(crate::p2p::PeerInfo { addresses: addresses.clone(), certificate: certificate.clone() }); }
                                            }
                                            continue;
                                        }
                                        ServerMessage::SessionRejected { session_id, .. } | ServerMessage::SessionEnded { session_id, .. } => { directs.remove(session_id); }
                                        _ => {}
                                    }
                                    if let ServerMessage::Registered { device_id, token, .. } = &message {
                                        role = match role.clone() {
                                            ClientRole::Host { .. } => ClientRole::Host {
                                                device_id: Some(device_id.clone()),
                                                token: Some(token.clone()),
                                            },
                                            other => other,
                                        };
                                    }
                                    let _ = event_tx.send(NetEvent::Server(message));
                                }
                                Err(error) => {
                                    let _ = event_tx.send(NetEvent::Status(format!("無法解析伺服器訊息：{error}")));
                                }
                            }
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            if url == "lan://discover" { let _ = event_tx.send(NetEvent::Binary(bytes.to_vec())); }
                        }
                        Some(Ok(Message::Ping(bytes))) => {
                            let _ = socket_tx.send(Message::Pong(bytes)).await;
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                    }
                }
            }
        }
        for session_id in directs.into_keys() {
            let _ = event_tx.send(NetEvent::Server(ServerMessage::SessionEnded {
                session_id,
                reason: "協調連線中斷，P2P 工作階段已關閉".into(),
            }));
        }
        if matches!(role, ClientRole::Controller { .. }) {
            return Ok(());
        }
        let _ = event_tx.send(NetEvent::Status("連線中斷，準備重連".to_owned()));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn send_text<S>(socket: &mut S, message: ClientMessage) -> Result<()>
where
    S: futures_util::Sink<Message> + Unpin,
    S::Error: std::error::Error + Send + Sync + 'static,
{
    let text = serde_json::to_string(&message)?;
    socket.send(Message::Text(text.into())).await?;
    Ok(())
}

fn websocket_url(server_url: &str) -> String {
    let trimmed = server_url.trim().trim_end_matches('/');
    let with_scheme = if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        trimmed.to_owned()
    } else {
        format!("wss://{trimmed}")
    };
    if with_scheme.ends_with("/ws") {
        with_scheme
    } else {
        format!("{with_scheme}/ws")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crypto::SecureChannel,
        protocol::{SecurePayload, encode_relay_frame, split_relay_frame},
    };

    async fn wait(client: &ClientHandle, predicate: impl Fn(&NetEvent) -> bool) -> NetEvent {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                while let Ok(event) = client.events.try_recv() {
                    if predicate(&event) {
                        return event;
                    }
                    if let NetEvent::Server(ServerMessage::SessionEnded { reason, .. }) = &event {
                        panic!("unexpected session end: {reason}");
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("network event timed out")
    }

    #[tokio::test]
    async fn id_lookup_approval_presence_and_direct_encrypted_session_work_together() {
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);
        let data =
            std::env::temp_dir().join(format!("remotedesk-p2p-test-{}", uuid::Uuid::new_v4()));
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(crate::relay::run_server(address, data, None));
        full_session(format!("ws://{address}")).await;
    }

    /// Runs the same session against a deployed coordination service:
    /// `REMOTEDESK_TEST_SIGNAL=wss://... cargo test deployed -- --ignored`
    #[tokio::test]
    #[ignore = "needs REMOTEDESK_TEST_SIGNAL"]
    async fn deployed_coordination_service_supports_a_full_session() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        full_session(std::env::var("REMOTEDESK_TEST_SIGNAL").unwrap()).await;
    }

    async fn full_session(url: String) {
        let host = spawn_host(url.clone(), None, None);
        let registered = wait(&host, |e| {
            matches!(e, NetEvent::Server(ServerMessage::Registered { .. }))
        })
        .await;
        let NetEvent::Server(ServerMessage::Registered { device_id, .. }) = registered else {
            unreachable!()
        };
        let monitor = spawn_monitor(url.clone());
        monitor
            .outbound
            .send(Outbound::Control(ClientMessage::StatusRequest {
                device_id: device_id.clone(),
            }))
            .unwrap();
        let status = wait(&monitor, |e| {
            matches!(e, NetEvent::Server(ServerMessage::DeviceStatus { .. }))
        })
        .await;
        assert!(matches!(
            status,
            NetEvent::Server(ServerMessage::DeviceStatus {
                online: true,
                busy: false,
                ..
            })
        ));
        let controller = spawn_controller(
            url.clone(),
            device_id.clone(),
            "integration controller".into(),
            true,
        );
        let offer = wait(&host, |e| {
            matches!(e, NetEvent::Server(ServerMessage::SessionOffer { .. }))
        })
        .await;
        let NetEvent::Server(ServerMessage::SessionOffer {
            session_id,
            unattended: true,
            ..
        }) = offer
        else {
            unreachable!()
        };
        host.outbound
            .send(Outbound::Control(ClientMessage::Respond {
                session_id: session_id.clone(),
                accepted: true,
                allow_control: false,
                reason: None,
            }))
            .unwrap();
        wait(&host, |e| matches!(e, NetEvent::DirectConnected(_))).await;
        wait(&controller, |e| matches!(e, NetEvent::DirectConnected(_))).await;
        monitor
            .outbound
            .send(Outbound::Control(ClientMessage::StatusRequest {
                device_id: device_id.clone(),
            }))
            .unwrap();
        let status = wait(&monitor, |e| {
            matches!(e, NetEvent::Server(ServerMessage::DeviceStatus { .. }))
        })
        .await;
        assert!(matches!(
            status,
            NetEvent::Server(ServerMessage::DeviceStatus {
                online: true,
                busy: true,
                ..
            })
        ));
        let mut host_crypto =
            SecureChannel::from_shared_secret(b"derived shared secret", &session_id, true).unwrap();
        let mut controller_crypto =
            SecureChannel::from_shared_secret(b"derived shared secret", &session_id, false)
                .unwrap();
        let challenge = host_crypto
            .seal(&session_id, &SecurePayload::AuthChallenge)
            .unwrap();
        host.outbound
            .send(Outbound::Binary(encode_relay_frame(
                &session_id,
                &challenge,
            )))
            .unwrap();
        let event = wait(&controller, |e| matches!(e, NetEvent::Binary(_))).await;
        let NetEvent::Binary(packet) = event else {
            unreachable!()
        };
        assert!(matches!(
            controller_crypto
                .open(&session_id, split_relay_frame(&packet).unwrap().1)
                .unwrap(),
            SecurePayload::AuthChallenge
        ));
        let reply = controller_crypto
            .seal(&session_id, &SecurePayload::AuthConfirm)
            .unwrap();
        controller
            .outbound
            .send(Outbound::Binary(encode_relay_frame(&session_id, &reply)))
            .unwrap();
        let event = wait(&host, |e| matches!(e, NetEvent::Binary(_))).await;
        let NetEvent::Binary(packet) = event else {
            unreachable!()
        };
        assert!(matches!(
            host_crypto
                .open(&session_id, split_relay_frame(&packet).unwrap().1)
                .unwrap(),
            SecurePayload::AuthConfirm
        ));
        host.outbound
            .send(Outbound::Control(ClientMessage::SessionActive {
                session_id: session_id.clone(),
            }))
            .unwrap();
        let active = wait(&controller, |e| {
            matches!(e, NetEvent::Server(ServerMessage::SessionActive { .. }))
        })
        .await;
        assert!(matches!(
            active,
            NetEvent::Server(ServerMessage::SessionActive {
                allow_control: false,
                ..
            })
        ));
        // The next controller connects while this one is in control, and stays
        // connected when the host ends the earlier session.
        let next = spawn_controller(url.clone(), device_id.clone(), "next".into(), true);
        let offer = wait(&host, |e| {
            matches!(e, NetEvent::Server(ServerMessage::SessionOffer { .. }))
        })
        .await;
        let NetEvent::Server(ServerMessage::SessionOffer {
            session_id: second, ..
        }) = offer
        else {
            unreachable!()
        };
        host.outbound
            .send(Outbound::Control(ClientMessage::Respond {
                session_id: second.clone(),
                accepted: true,
                allow_control: true,
                reason: None,
            }))
            .unwrap();
        wait(&host, |e| matches!(e, NetEvent::DirectConnected(_))).await;
        wait(&next, |e| matches!(e, NetEvent::DirectConnected(_))).await;
        for (id, viewer) in [(&session_id, &controller), (&second, &next)] {
            let frame = encode_relay_frame(id, b"for one viewer");
            host.outbound.send(Outbound::Binary(frame.clone())).unwrap();
            let event = wait(viewer, |e| matches!(e, NetEvent::Binary(_))).await;
            assert!(matches!(event, NetEvent::Binary(received) if received == frame));
        }
        host.outbound
            .send(Outbound::Control(ClientMessage::CloseSession {
                session_id: session_id.clone(),
                reason: "replaced".into(),
            }))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match controller.events.try_recv() {
                    Ok(NetEvent::Server(ServerMessage::SessionEnded { reason, .. })) => {
                        assert_eq!(reason, "replaced");
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await
        .expect("the first controller is told");
        let frame = encode_relay_frame(&second, b"still connected");
        host.outbound.send(Outbound::Binary(frame.clone())).unwrap();
        let event = wait(&next, |e| matches!(e, NetEvent::Binary(_))).await;
        assert!(matches!(event, NetEvent::Binary(received) if received == frame));
        let _ = next.outbound.send(Outbound::Stop);

        // A raw WebSocket cannot use the signaling service as a payload relay.
        let (mut raw, _) = connect_async_with_config(format!("{url}/ws"), None, true)
            .await
            .unwrap();
        raw.send(Message::Binary(
            encode_relay_frame(&session_id, b"not forwarded").into(),
        ))
        .await
        .unwrap();
        loop {
            match raw.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    assert!(matches!(
                        serde_json::from_str::<ServerMessage>(&text).unwrap(),
                        ServerMessage::Error { .. }
                    ));
                    break;
                }
                Message::Ping(data) => {
                    raw.send(Message::Pong(data)).await.unwrap();
                }
                _ => {}
            }
        }
        let _ = controller.outbound.send(Outbound::Stop);
        let _ = host.outbound.send(Outbound::Stop);
        let _ = monitor.outbound.send(Outbound::Stop);
    }
}
