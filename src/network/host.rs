//! Keeps this computer reachable in both ways at once: for the local network,
//! and through the server for everywhere else. To the app it is one client,
//! which tells by the session where a message belongs.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, channel},
    },
    thread,
    time::Duration,
};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::{
    client::{self, ClientHandle, NetEvent, Outbound},
    lan,
    protocol::{ClientMessage, ServerMessage, split_relay_frame},
};

pub struct Registration {
    pub url: String,
    pub device_id: Option<String>,
    pub token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Lan,
    Server,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Unused,
    Starting,
    Up,
    Down(String),
}

/// What the person at this computer wants to know.
fn summary(lan: &State, server: &State) -> String {
    use State::{Down, Starting, Unused, Up};
    match (lan, server) {
        (Up, Up) => "在線".to_owned(),
        (Up, Unused) => "在線（僅限區域網路）".to_owned(),
        (Up, Starting) => "在線（區域網路），正在連線伺服器…".to_owned(),
        (Up, Down(reason)) => format!("在線（區域網路），伺服器連線失敗：{reason}"),
        (_, Up) => "在線（跨網路）".to_owned(),
        (Starting, _) | (_, Starting) => "正在啟動…".to_owned(),
        (Down(reason), _) | (_, Down(reason)) => format!("連線失敗：{reason}"),
        (Unused, Unused) => "尚未啟用".to_owned(),
    }
}

type Outputs = Arc<Mutex<HashMap<&'static str, UnboundedSender<Outbound>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

fn key(way: Way) -> &'static str {
    match way {
        Way::Lan => "lan",
        Way::Server => "server",
    }
}

/// `lan_ids` are the IDs to answer to in the local network; the one that the
/// server gives is added to them. `card` is for whoever asks there who is around.
pub fn spawn(lan_ids: Vec<String>, card: lan::Card, server: Option<Registration>) -> ClientHandle {
    let ids = Arc::new(Mutex::new(lan_ids));
    let outputs = Outputs::default();
    let stopping = Arc::new(AtomicBool::new(false));
    let (merged, arrivals) = channel::<(Way, NetEvent)>();
    let mut server_state = State::Unused;
    if let Some(server) = server {
        server_state = State::Starting;
        if let Some(id) = &server.device_id {
            lock(&ids).push(id.clone());
        }
        let client = client::spawn_host(server.url, server.device_id, server.token);
        lock(&outputs).insert(key(Way::Server), client.outbound);
        let merged = merged.clone();
        thread::spawn(move || forward(Way::Server, &client.events, &merged));
    }
    {
        let (ids, outputs, stopping) = (ids.clone(), outputs.clone(), stopping.clone());
        thread::spawn(move || {
            loop {
                let client = lan::spawn_host(ids.clone(), card.clone());
                lock(&outputs).insert(key(Way::Lan), client.outbound.clone());
                if stopping.load(Ordering::Relaxed) {
                    let _ = client.outbound.send(Outbound::Stop);
                }
                if !forward(Way::Lan, &client.events, &merged) {
                    return;
                }
                // For example another copy that still holds the port.
                for _ in 0..50 {
                    if stopping.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            }
        });
    }

    let routes = Arc::new(Mutex::new(HashMap::<String, Way>::new()));
    let (outbound, mut wanted) = unbounded_channel();
    {
        let (routes, outputs) = (routes.clone(), outputs.clone());
        thread::spawn(move || {
            while let Some(message) = wanted.blocking_recv() {
                let session = match &message {
                    Outbound::Stop => break,
                    Outbound::Binary(frame) => split_relay_frame(frame).map(|(id, _)| id),
                    Outbound::Control(message) => message.session_id(),
                };
                let mut routes = lock(&routes);
                let way = match session {
                    Some(session) => routes.get(session).copied(),
                    None => Some(Way::Server),
                };
                // Nothing follows on a session that was turned down or ended.
                if let Outbound::Control(
                    ClientMessage::CloseSession { session_id, .. }
                    | ClientMessage::Respond {
                        session_id,
                        accepted: false,
                        ..
                    },
                ) = &message
                {
                    routes.remove(session_id);
                }
                drop(routes);
                if let Some(output) = way.and_then(|way| lock(&outputs).get(key(way)).cloned()) {
                    let _ = output.send(message);
                }
            }
            stopping.store(true, Ordering::Relaxed);
            for output in lock(&outputs).values() {
                let _ = output.send(Outbound::Stop);
            }
        });
    }

    let (events, receiver) = channel();
    thread::spawn(move || {
        let mut states = [State::Starting, server_state];
        let mut told = String::new();
        for (way, event) in arrivals {
            let state = &mut states[way as usize];
            match &event {
                NetEvent::Status(text) => *state = understand(state, text),
                NetEvent::Stopped => {
                    if !matches!(state, State::Down(_)) {
                        *state = State::Down("服務已停止".to_owned());
                    }
                }
                NetEvent::Server(ServerMessage::Registered { device_id, .. }) => {
                    *state = State::Up;
                    let mut ids = lock(&ids);
                    if !ids.contains(device_id) {
                        ids.push(device_id.clone());
                    }
                }
                NetEvent::Server(ServerMessage::SessionOffer { session_id, .. }) => {
                    lock(&routes).insert(session_id.clone(), way);
                }
                NetEvent::Server(
                    ServerMessage::SessionEnded { session_id, .. }
                    | ServerMessage::SessionRejected { session_id, .. },
                ) => {
                    lock(&routes).remove(session_id);
                }
                _ => {}
            }
            let text = summary(&states[0], &states[1]);
            if text != told {
                told.clone_from(&text);
                let _ = events.send(NetEvent::Status(text));
            }
            let forwarded = !matches!(event, NetEvent::Status(_) | NetEvent::Stopped);
            if forwarded && events.send(event).is_err() {
                break;
            }
        }
        let _ = events.send(NetEvent::Stopped);
    });
    ClientHandle {
        outbound,
        events: receiver,
    }
}

/// Returns false if nobody listens any more.
fn forward(
    way: Way,
    events: &Receiver<NetEvent>,
    merged: &std::sync::mpsc::Sender<(Way, NetEvent)>,
) -> bool {
    events.iter().all(|event| merged.send((way, event)).is_ok())
}

fn understand(state: &State, text: &str) -> State {
    let failed = ["失敗", "錯誤"].iter().any(|word| text.contains(word));
    if failed {
        // After the colon is what went wrong.
        let reason = text.split_once('：').map_or(text, |(_, reason)| reason);
        State::Down(reason.to_owned())
    } else if text.contains("在線") {
        State::Up
    } else if text.contains("中斷") {
        State::Starting
    } else {
        state.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_tells_how_this_computer_is_reachable() {
        let down = understand(
            &State::Starting,
            "伺服器連線失敗，4 秒後重試：伺服器沒有回應",
        );
        assert_eq!(down, State::Down("伺服器沒有回應".to_owned()));
        assert_eq!(understand(&down, "連線至 wss://host"), down);
        let up = understand(&State::Starting, "區網在線，等待連線");
        assert_eq!(
            summary(&up, &down),
            "在線（區域網路），伺服器連線失敗：伺服器沒有回應"
        );
        assert_eq!(summary(&up, &State::Unused), "在線（僅限區域網路）");
        assert_eq!(summary(&up, &State::Up), "在線");
        assert_eq!(summary(&down, &State::Up), "在線（跨網路）");
        assert!(summary(&down, &State::Unused).starts_with("連線失敗"));
    }
}
