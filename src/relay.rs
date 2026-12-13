use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context, Result};
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::IntoResponse,
    routing::{any, get},
};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    database::{Database, DeviceRecord},
    protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage},
};

#[derive(Clone)]
struct RelayState(Arc<RelayInner>);

struct RelayInner {
    database: Mutex<Database>,
    hub: Mutex<Hub>,
}

#[derive(Default)]
struct Hub {
    devices: HashMap<String, DeviceRecord>,
    online: HashMap<String, OnlineDevice>,
    connections: HashMap<String, Connection>,
    sessions: HashMap<String, SessionRoute>,
}

#[derive(Clone)]
struct OnlineDevice {
    connection_id: String,
    tx: mpsc::UnboundedSender<Message>,
}

#[derive(Clone)]
struct Connection {
    device_id: Option<String>,
    role: ConnectionRole,
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum ConnectionRole {
    Unregistered,
    Host,
    Controller,
}

struct SessionRoute {
    host_id: String,
    host_connection: String,
    controller_connection: String,
    host_tx: mpsc::UnboundedSender<Message>,
    controller_tx: mpsc::UnboundedSender<Message>,
    allow_control: bool,
    approved: bool,
    active: bool,
    created_at: Instant,
    started_at: Option<Instant>,
}

pub async fn run_server(
    listen: SocketAddr,
    data_dir: PathBuf,
    tls: Option<(PathBuf, PathBuf)>,
) -> Result<()> {
    std::fs::create_dir_all(&data_dir)
        .with_context(|| format!("create server data directory {}", data_dir.display()))?;
    let database_path = data_dir.join("remotedesk.sqlite3");
    let mut database = Database::open(&database_path)?;
    database.import_legacy_registry(&data_dir.join("devices.json"))?;
    let devices = database.load_devices()?;
    let state = RelayState(Arc::new(RelayInner {
        database: Mutex::new(database),
        hub: Mutex::new(Hub {
            devices,
            ..Hub::default()
        }),
    }));

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/version", get(|| async { env!("CARGO_PKG_VERSION") }))
        .route("/ws", any(websocket))
        .with_state(state);

    tracing::info!(%listen, "RemoteDesk relay starting");
    if let Some((cert, key)) = tls {
        let tls_config = axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key)
            .await
            .with_context(|| {
                format!(
                    "load TLS certificate {} and key {}",
                    cert.display(),
                    key.display()
                )
            })?;
        axum_server::tls_rustls::bind_rustls(listen, tls_config)
            .serve(app.into_make_service())
            .await
            .context("TLS relay server stopped")?;
    } else {
        let listener = tokio::net::TcpListener::bind(listen).await?;
        axum::serve(listener, app)
            .await
            .context("relay server stopped")?;
    }
    Ok(())
}

async fn websocket(
    State(state): State<RelayState>,
    upgrade: WebSocketUpgrade,
) -> impl IntoResponse {
    upgrade
        .max_message_size(32 * 1024)
        .on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: RelayState) {
    let connection_id = Uuid::new_v4().to_string();
    let (mut socket_tx, mut socket_rx) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if socket_tx.send(message).await.is_err() {
                break;
            }
        }
    });

    {
        let mut hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
        hub.connections.insert(
            connection_id.clone(),
            Connection {
                device_id: None,
                role: ConnectionRole::Unregistered,
            },
        );
    }

    let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(10));
    let mut last_activity = Instant::now();
    loop {
        let message = tokio::select! {
            message = socket_rx.next() => {
                let Some(Ok(message)) = message else { break; };
                last_activity = Instant::now();
                message
            }
            _ = heartbeat.tick() => {
                if last_activity.elapsed() > std::time::Duration::from_secs(35) { break; }
                if tx.send(Message::Ping(Vec::new().into())).is_err() { break; }
                continue;
            }
        };
        match message {
            Message::Text(text) => {
                if let Ok(message) = serde_json::from_str::<ClientMessage>(&text) {
                    handle_control(&state, &connection_id, &tx, message);
                } else {
                    send_control(
                        &tx,
                        ServerMessage::Error {
                            message: "Invalid control message".to_owned(),
                        },
                    );
                }
            }
            Message::Binary(_) => {
                // Protocol v2 is a signaling service, never a desktop relay.
                send_control(
                    &tx,
                    ServerMessage::Error {
                        message: "此服務只提供 P2P 協調，拒絕轉送畫面資料".into(),
                    },
                );
            }
            Message::Ping(payload) => {
                let _ = tx.send(Message::Pong(payload));
            }
            Message::Close(_) => break,
            Message::Pong(_) => {}
        }
    }

    disconnect(&state, &connection_id);
    drop(tx);
    let _ = writer.await;
}

fn handle_control(
    state: &RelayState,
    connection_id: &str,
    tx: &mpsc::UnboundedSender<Message>,
    message: ClientMessage,
) {
    match message {
        ClientMessage::RegisterHost {
            device_id,
            token,
            protocol_version,
        } => {
            if protocol_version != PROTOCOL_VERSION {
                send_control(
                    tx,
                    ServerMessage::VersionMismatch {
                        server_version: PROTOCOL_VERSION,
                        client_version: protocol_version,
                    },
                );
                return;
            }
            register_host(state, connection_id, tx, device_id, token);
        }
        ClientMessage::Connect {
            target_device_id,
            controller_name,
            unattended,
            protocol_version,
        } => {
            if protocol_version != PROTOCOL_VERSION {
                send_control(
                    tx,
                    ServerMessage::VersionMismatch {
                        server_version: PROTOCOL_VERSION,
                        client_version: protocol_version,
                    },
                );
                return;
            }
            connect_to_host(
                state,
                connection_id,
                tx,
                target_device_id,
                controller_name,
                unattended,
            );
        }
        ClientMessage::Respond {
            session_id,
            accepted,
            allow_control,
            reason,
        } => respond_to_offer(
            state,
            connection_id,
            session_id,
            accepted,
            allow_control,
            reason,
        ),
        ClientMessage::SessionOptions {
            session_id,
            password,
            confirm,
        } => route_session_control(
            state,
            connection_id,
            session_id,
            ServerMessage::SessionOptions {
                session_id: String::new(),
                password,
                confirm,
            },
        ),
        ClientMessage::SessionReady {
            session_id,
            host_pake_message,
            secret_kind,
        } => route_session_control(
            state,
            connection_id,
            session_id,
            ServerMessage::SessionReady {
                session_id: String::new(),
                host_pake_message,
                secret_kind,
            },
        ),
        ClientMessage::PakeMessage {
            session_id,
            message,
        } => route_session_control(
            state,
            connection_id,
            session_id,
            ServerMessage::PakeMessage {
                session_id: String::new(),
                message,
            },
        ),
        ClientMessage::PeerCandidate {
            session_id,
            address,
        } => route_session_control(
            state,
            connection_id,
            session_id,
            ServerMessage::PeerCandidate {
                session_id: String::new(),
                address,
            },
        ),
        ClientMessage::PeerEndpoint {
            session_id,
            addresses,
            certificate,
        } => {
            if crate::p2p::valid_addresses(&addresses) && certificate.len() <= 4096 {
                route_session_control(
                    state,
                    connection_id,
                    session_id,
                    ServerMessage::PeerEndpoint {
                        session_id: String::new(),
                        addresses,
                        certificate,
                    },
                );
            }
        }
        ClientMessage::SessionActive { session_id } => {
            activate_session(state, connection_id, session_id)
        }
        ClientMessage::StatusRequest { device_id } => status_request(state, tx, device_id),
        ClientMessage::CloseSession { session_id, reason } => {
            close_session(state, connection_id, &session_id, &reason)
        }
        ClientMessage::Ping => send_control(tx, ServerMessage::Pong),
    }
}

fn register_host(
    state: &RelayState,
    connection_id: &str,
    tx: &mpsc::UnboundedSender<Message>,
    requested_id: Option<String>,
    supplied_token: Option<String>,
) {
    let now = Utc::now().to_rfc3339();
    let mut hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    let (device_id, token) = match (requested_id, supplied_token) {
        (Some(id), Some(token)) => {
            let Some(record) = hub.devices.get(&id) else {
                send_control(
                    tx,
                    ServerMessage::Error {
                        message:
                            "Unknown device ID; clear the saved registration and register again"
                                .into(),
                    },
                );
                return;
            };
            if record.token_sha256 != token_hash(&token) {
                send_control(
                    tx,
                    ServerMessage::Error {
                        message: "Device registration token was rejected".into(),
                    },
                );
                return;
            }
            (id, token)
        }
        (None, None) => {
            let mut id = Uuid::new_v4().simple().to_string()[..12].to_uppercase();
            while hub.devices.contains_key(&id) {
                id = Uuid::new_v4().simple().to_string()[..12].to_uppercase();
            }
            let token = Uuid::new_v4().simple().to_string();
            let token_sha256 = token_hash(&token);
            let save_result = state
                .0
                .database
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .register_device(&id, &token_sha256, &now);
            if let Err(error) = save_result {
                tracing::error!(%error, "save device registration");
                send_control(
                    tx,
                    ServerMessage::Error {
                        message: "Could not save device registration on the server".into(),
                    },
                );
                return;
            }
            hub.devices.insert(
                id.clone(),
                DeviceRecord {
                    token_sha256,
                    last_seen_utc: Some(now.clone()),
                },
            );
            (id, token)
        }
        _ => {
            send_control(
                tx,
                ServerMessage::Error {
                    message: "Registration must include both device ID and token, or neither"
                        .into(),
                },
            );
            return;
        }
    };

    if let Some(previous) = hub.online.insert(
        device_id.clone(),
        OnlineDevice {
            connection_id: connection_id.to_owned(),
            tx: tx.clone(),
        },
    ) {
        if previous.connection_id != connection_id {
            let _ = previous.tx.send(Message::Close(None));
            close_sessions_for_connection(
                state,
                &mut hub,
                &previous.connection_id,
                "Host reconnected",
            );
        }
    }
    if let Some(record) = hub.devices.get_mut(&device_id) {
        record.last_seen_utc = Some(now.clone());
    }
    let update_result = state
        .0
        .database
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .update_last_seen(&device_id, &now);
    if let Err(error) = update_result {
        tracing::warn!(%error, "could not update device last-seen time");
    }
    if let Some(connection) = hub.connections.get_mut(connection_id) {
        connection.device_id = Some(device_id.clone());
        connection.role = ConnectionRole::Host;
    }
    send_control(
        tx,
        ServerMessage::Registered {
            device_id,
            token,
            protocol_version: PROTOCOL_VERSION,
        },
    );
}

fn connect_to_host(
    state: &RelayState,
    connection_id: &str,
    tx: &mpsc::UnboundedSender<Message>,
    target_device_id: String,
    controller_name: String,
    unattended: bool,
) {
    let mut hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    let session_id = Uuid::new_v4().to_string();
    let requested_at = Utc::now().to_rfc3339();
    let Some(host) = hub.online.get(&target_device_id).cloned() else {
        record_connection_attempt(
            state,
            &session_id,
            &target_device_id,
            &controller_name,
            &requested_at,
            "device_offline",
        );
        let last_seen_utc = hub
            .devices
            .get(&target_device_id)
            .and_then(|d| d.last_seen_utc.clone());
        send_control(
            tx,
            ServerMessage::DeviceOffline {
                device_id: target_device_id,
                last_seen_utc,
            },
        );
        return;
    };
    // A session in use makes way for the next controller once the host has
    // verified it, so only one that is still being set up blocks another.
    let connecting = |s: &SessionRoute| s.host_id == target_device_id && !s.active;
    if hub.sessions.values().any(connecting) {
        record_connection_attempt(
            state,
            &session_id,
            &target_device_id,
            &controller_name,
            &requested_at,
            "busy",
        );
        send_control(
            tx,
            ServerMessage::Busy {
                device_id: target_device_id,
            },
        );
        return;
    }
    record_connection_attempt(
        state,
        &session_id,
        &target_device_id,
        &controller_name,
        &requested_at,
        "waiting_confirmation",
    );
    hub.sessions.insert(
        session_id.clone(),
        SessionRoute {
            host_id: target_device_id.clone(),
            host_connection: host.connection_id.clone(),
            controller_connection: connection_id.to_owned(),
            host_tx: host.tx.clone(),
            controller_tx: tx.clone(),
            allow_control: false,
            approved: false,
            active: false,
            created_at: Instant::now(),
            started_at: None,
        },
    );
    if let Some(connection) = hub.connections.get_mut(connection_id) {
        connection.role = ConnectionRole::Controller;
    }
    send_control(
        &host.tx,
        ServerMessage::SessionOffer {
            session_id: session_id.clone(),
            controller_name,
            unattended,
            address: None,
            target: None,
        },
    );
    let timeout_state = state.clone();
    let timeout_session = session_id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let mut hub = timeout_state
            .0
            .hub
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let expired = hub.sessions.get(&timeout_session).is_some_and(|route| {
            !route.active && route.created_at.elapsed() >= std::time::Duration::from_secs(60)
        });
        if expired {
            if let Some(route) = hub.sessions.remove(&timeout_session) {
                finish_connection_record(
                    &timeout_state,
                    &timeout_session,
                    route.started_at,
                    "timeout",
                    "工作階段建立逾時",
                );
                let ended = ServerMessage::SessionEnded {
                    session_id: timeout_session.clone(),
                    reason: "工作階段建立逾時".to_owned(),
                };
                send_control(&route.host_tx, ended.clone());
                send_control(&route.controller_tx, ended);
            }
        }
    });
    send_control(tx, ServerMessage::SessionWaiting { session_id });
}

fn respond_to_offer(
    state: &RelayState,
    connection_id: &str,
    session_id: String,
    accepted: bool,
    allow_control: bool,
    reason: Option<String>,
) {
    let mut hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    let Some(route) = hub.sessions.get(&session_id) else {
        return;
    };
    if route.host_connection != connection_id {
        return;
    }
    if !accepted {
        let rejection_reason = reason.unwrap_or_else(|| "被控端拒絕了連線".to_owned());
        let Some(route) = hub.sessions.remove(&session_id) else {
            return;
        };
        send_control(
            &route.controller_tx,
            ServerMessage::SessionRejected {
                session_id: session_id.clone(),
                reason: rejection_reason.clone(),
            },
        );
        finish_connection_record(
            state,
            &session_id,
            route.started_at,
            "rejected",
            &rejection_reason,
        );
        return;
    }
    let route = hub
        .sessions
        .get_mut(&session_id)
        .expect("session was checked above");
    route.allow_control = allow_control;
    route.approved = true;
    let host_tx = route.host_tx.clone();
    let controller_tx = route.controller_tx.clone();
    let _ = state
        .0
        .database
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .mark_accepted(&session_id, allow_control)
        .map_err(|error| tracing::warn!(%error, "could not record session approval"));
    let message = ServerMessage::SessionAccepted {
        session_id,
        allow_control,
    };
    send_control(&host_tx, message.clone());
    send_control(&controller_tx, message);
}

fn route_session_control(
    state: &RelayState,
    connection_id: &str,
    session_id: String,
    mut message: ServerMessage,
) {
    let hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    let Some(route) = hub.sessions.get(&session_id) else {
        return;
    };
    let destination = match &mut message {
        ServerMessage::PeerEndpoint { session_id: id, .. } => {
            if !route.approved {
                return;
            }
            *id = session_id;
            if route.host_connection == connection_id {
                &route.controller_tx
            } else if route.controller_connection == connection_id {
                &route.host_tx
            } else {
                return;
            }
        }
        ServerMessage::PeerCandidate { session_id: id, .. } => {
            if !route.active {
                return;
            }
            *id = session_id;
            if route.host_connection == connection_id {
                &route.controller_tx
            } else if route.controller_connection == connection_id {
                &route.host_tx
            } else {
                return;
            }
        }
        ServerMessage::SessionReady { session_id: id, .. }
        | ServerMessage::SessionOptions { session_id: id, .. }
            if route.host_connection == connection_id =>
        {
            *id = session_id;
            &route.controller_tx
        }
        ServerMessage::PakeMessage { session_id: id, .. }
            if route.controller_connection == connection_id =>
        {
            *id = session_id;
            &route.host_tx
        }
        _ => return,
    };
    send_control(destination, message);
}

fn activate_session(state: &RelayState, connection_id: &str, session_id: String) {
    let mut hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    let Some(route) = hub.sessions.get_mut(&session_id) else {
        return;
    };
    if route.host_connection != connection_id {
        return;
    }
    if !route.approved || route.active {
        return;
    }
    route.active = true;
    route.started_at = Some(Instant::now());
    let allow_control = route.allow_control;
    let host_tx = route.host_tx.clone();
    let controller_tx = route.controller_tx.clone();
    let connected_at = Utc::now().to_rfc3339();
    if let Err(error) = state
        .0
        .database
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .mark_connected(&session_id, &connected_at)
    {
        tracing::warn!(%error, "could not record session start");
    }
    let message = ServerMessage::SessionActive {
        session_id,
        allow_control,
    };
    send_control(&host_tx, message.clone());
    send_control(&controller_tx, message);
}

fn status_request(state: &RelayState, tx: &mpsc::UnboundedSender<Message>, device_id: String) {
    let hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    let online = hub.online.contains_key(&device_id);
    let busy = hub.sessions.values().any(|s| s.host_id == device_id);
    let last_seen_utc = if online {
        Some(Utc::now().to_rfc3339())
    } else {
        hub.devices
            .get(&device_id)
            .and_then(|d| d.last_seen_utc.clone())
    };
    send_control(
        tx,
        ServerMessage::DeviceStatus {
            device_id,
            online,
            busy,
            last_seen_utc,
        },
    );
}

fn close_session(state: &RelayState, connection_id: &str, session_id: &str, reason: &str) {
    let mut hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    let Some(route) = hub.sessions.remove(session_id) else {
        return;
    };
    let destination = if route.host_connection == connection_id {
        &route.controller_tx
    } else if route.controller_connection == connection_id {
        &route.host_tx
    } else {
        hub.sessions.insert(session_id.to_owned(), route);
        return;
    };
    send_control(
        destination,
        ServerMessage::SessionEnded {
            session_id: session_id.to_owned(),
            reason: reason.to_owned(),
        },
    );
    let result = if route.started_at.is_some() {
        "ended"
    } else {
        "cancelled"
    };
    finish_connection_record(state, session_id, route.started_at, result, reason);
}

fn disconnect(state: &RelayState, connection_id: &str) {
    let mut hub = state.0.hub.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(connection) = hub.connections.remove(connection_id) {
        if let Some(device_id) = connection.device_id {
            let remove = hub
                .online
                .get(&device_id)
                .is_some_and(|device| device.connection_id == connection_id);
            if remove {
                hub.online.remove(&device_id);
                let last_seen = Utc::now().to_rfc3339();
                if let Some(record) = hub.devices.get_mut(&device_id) {
                    record.last_seen_utc = Some(last_seen.clone());
                }
                let update_result = state
                    .0
                    .database
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .update_last_seen(&device_id, &last_seen);
                if let Err(error) = update_result {
                    tracing::warn!(%error, "could not save last-seen time on disconnect");
                }
            }
        }
    }
    close_sessions_for_connection(state, &mut hub, connection_id, "連線中斷");
}

fn close_sessions_for_connection(
    state: &RelayState,
    hub: &mut Hub,
    connection_id: &str,
    reason: &str,
) {
    let ids = hub
        .sessions
        .iter()
        .filter(|(_, route)| {
            route.host_connection == connection_id || route.controller_connection == connection_id
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    for id in ids {
        if let Some(route) = hub.sessions.remove(&id) {
            let destination = if route.host_connection == connection_id {
                &route.controller_tx
            } else {
                &route.host_tx
            };
            send_control(
                destination,
                ServerMessage::SessionEnded {
                    session_id: id.clone(),
                    reason: reason.to_owned(),
                },
            );
            finish_connection_record(state, &id, route.started_at, "disconnected", reason);
        }
    }
}

fn send_control(tx: &mpsc::UnboundedSender<Message>, message: ServerMessage) {
    if let Ok(text) = serde_json::to_string(&message) {
        let _ = tx.send(Message::Text(text.into()));
    }
}

fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn record_connection_attempt(
    state: &RelayState,
    session_id: &str,
    host_device_id: &str,
    controller_name: &str,
    requested_at: &str,
    result: &str,
) {
    let save_result = state
        .0
        .database
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .record_attempt(
            session_id,
            host_device_id,
            controller_name,
            requested_at,
            result,
        );
    if let Err(error) = save_result {
        tracing::warn!(%error, "could not save connection attempt");
    }
}

fn finish_connection_record(
    state: &RelayState,
    session_id: &str,
    started_at: Option<Instant>,
    result: &str,
    detail: &str,
) {
    let ended_at = Utc::now().to_rfc3339();
    let duration = started_at.map(|started| started.elapsed().as_secs());
    let save_result = state
        .0
        .database
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .finish_session(session_id, &ended_at, result, duration, detail);
    if let Err(error) = save_result {
        tracing::warn!(%error, "could not save session end");
    }
}

#[cfg(test)]
mod candidate_tests {
    use super::*;

    #[test]
    fn candidates_go_only_to_authenticated_session_peer() {
        let database = Database::open(std::path::Path::new(":memory:")).unwrap();
        let (host_tx, mut host_rx) = mpsc::unbounded_channel();
        let (viewer_tx, mut viewer_rx) = mpsc::unbounded_channel();
        let mut hub = Hub::default();
        hub.sessions.insert(
            "session".into(),
            SessionRoute {
                host_id: "device".into(),
                host_connection: "host".into(),
                controller_connection: "viewer".into(),
                host_tx,
                controller_tx: viewer_tx,
                allow_control: false,
                approved: false,
                active: false,
                created_at: Instant::now(),
                started_at: None,
            },
        );
        let state = RelayState(Arc::new(RelayInner {
            database: Mutex::new(database),
            hub: Mutex::new(hub),
        }));
        let candidate = || ServerMessage::PeerCandidate {
            session_id: String::new(),
            address: "192.0.2.1:1234".parse().unwrap(),
        };
        route_session_control(&state, "host", "session".into(), candidate());
        assert!(viewer_rx.try_recv().is_err());
        state
            .0
            .hub
            .lock()
            .unwrap()
            .sessions
            .get_mut("session")
            .unwrap()
            .active = true;
        route_session_control(&state, "intruder", "session".into(), candidate());
        assert!(viewer_rx.try_recv().is_err());
        assert!(host_rx.try_recv().is_err());
        route_session_control(&state, "host", "session".into(), candidate());
        let Message::Text(text) = viewer_rx.try_recv().unwrap() else {
            panic!("expected text")
        };
        assert!(
            matches!(serde_json::from_str::<ServerMessage>(&text).unwrap(), ServerMessage::PeerCandidate { ref session_id, .. } if session_id == "session")
        );
        assert!(host_rx.try_recv().is_err());
    }

    #[test]
    fn direct_endpoints_require_consent_and_never_accept_third_party_senders() {
        let database = Database::open(std::path::Path::new(":memory:")).unwrap();
        let (host_tx, _host_rx) = mpsc::unbounded_channel();
        let (viewer_tx, mut viewer_rx) = mpsc::unbounded_channel();
        let mut hub = Hub::default();
        hub.sessions.insert(
            "session".into(),
            SessionRoute {
                host_id: "device".into(),
                host_connection: "host".into(),
                controller_connection: "viewer".into(),
                host_tx,
                controller_tx: viewer_tx,
                allow_control: false,
                approved: false,
                active: false,
                created_at: Instant::now(),
                started_at: None,
            },
        );
        let state = RelayState(Arc::new(RelayInner {
            database: Mutex::new(database),
            hub: Mutex::new(hub),
        }));
        let metadata = || ServerMessage::PeerEndpoint {
            session_id: String::new(),
            addresses: vec!["192.0.2.1:1234".parse().unwrap()],
            certificate: vec![1, 2, 3],
        };
        route_session_control(&state, "host", "session".into(), metadata());
        assert!(viewer_rx.try_recv().is_err());
        state
            .0
            .hub
            .lock()
            .unwrap()
            .sessions
            .get_mut("session")
            .unwrap()
            .approved = true;
        route_session_control(&state, "intruder", "session".into(), metadata());
        assert!(viewer_rx.try_recv().is_err());
        route_session_control(&state, "host", "session".into(), metadata());
        let Message::Text(text) = viewer_rx.try_recv().unwrap() else {
            panic!("expected endpoint")
        };
        assert!(
            matches!(serde_json::from_str::<ServerMessage>(&text).unwrap(),ServerMessage::PeerEndpoint { session_id, .. } if session_id == "session")
        );
    }
}
