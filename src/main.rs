// No console window beside the released app.
#![cfg_attr(not(any(debug_assertions, test)), windows_subsystem = "windows")]

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use eframe::egui::{self, Pos2, Rect, TextureHandle};
use remotedesk::{
    audit,
    client::{self, ClientHandle, NetEvent, Outbound},
    config::AppConfig,
    crypto::SecureChannel,
    history::{self, History, Outcome},
    host,
    keyboard::Grab,
    lan,
    peers::{self, PeerStore},
    protocol::{
        ClientMessage, InputAction, MouseButton, PROTOCOL_VERSION, SecretKind, SecurePayload,
        ServerMessage, confirmed_secret, encode_relay_frame,
    },
    session::{self, in_remote_desktop, screen_available},
    share::{self, About, Share},
    specs::Specs,
    video::VideoSettings,
    wallpaper,
};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use uuid::Uuid;

mod media;
#[cfg_attr(unix, path = "unix/tray.rs")]
mod tray;
mod ui;

use media::{AppClient, AppEvent, HostMedia, VideoPainter, ViewerMedia, lock};

type SharedCrypto = Arc<Mutex<HashMap<String, SecureChannel>>>;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Page {
    Control,
    History,
    Settings,
}

struct Presence {
    online: bool,
    busy: bool,
    checked: Instant,
}

/// The small window that gives a saved computer another name.
struct Renaming {
    id: String,
    name: String,
    opened: bool,
}

/// The small window that tells what a computer is made of.
struct ShownSpecs {
    title: String,
    /// With the time they are from.
    specs: Option<(Specs, String)>,
}

struct HistoryUi {
    store: Option<History>,
    incoming: bool,
    records: Vec<history::Record>,
    wrong_attempts: u32,
    loaded: Option<Instant>,
    clearing: bool,
    message: String,
}

impl HistoryUi {
    fn new() -> Self {
        let store = AppConfig::data_dir().and_then(|dir| {
            History::open(&dir.join("computers.sqlite3"), &dir.join("events.jsonl"))
        });
        let (store, message) = match store {
            Ok(store) => (Some(store), String::new()),
            Err(error) => (None, format!("連線紀錄無法開啟：{error:#}")),
        };
        Self {
            store,
            incoming: true,
            records: Vec::new(),
            wrong_attempts: 0,
            loaded: None,
            clearing: false,
            message,
        }
    }

    /// Something happened that is worth remembering.
    fn note(&mut self, action: impl FnOnce(&History) -> Result<()>) {
        if let Some(store) = &self.store
            && let Err(error) = action(store)
        {
            self.message = format!("連線紀錄無法儲存：{error:#}");
        }
        self.loaded = None;
    }

    fn refresh(&mut self) {
        let recent = |loaded: Instant| loaded.elapsed() < Duration::from_secs(5);
        if self.loaded.is_some_and(recent) {
            return;
        }
        self.loaded = Some(Instant::now());
        let Some(store) = &self.store else { return };
        match store.list(self.incoming, 200) {
            Ok(records) => self.records = records,
            Err(error) => self.message = format!("無法讀取連線紀錄：{error:#}"),
        }
        self.wrong_attempts = store.wrong_attempts(30).unwrap_or(0);
    }
}

struct ComputersUi {
    renaming: Option<Renaming>,
    showing: Option<ShownSpecs>,
    store: Option<PeerStore>,
    thumbnails: HashMap<String, Option<TextureHandle>>,
    monitor: Option<ClientHandle>,
    lan_probe: Option<ClientHandle>,
    /// Who is around in the local network, as of the last search.
    found: Vec<lan::Found>,
    searched: Option<Instant>,
    searching: Option<Receiver<Vec<lan::Found>>>,
    states: HashMap<String, Presence>,
    last_refresh: Option<Instant>,
    search: String,
    message: String,
}

impl ComputersUi {
    fn new() -> Self {
        let (store, message) = match AppConfig::data_dir()
            .and_then(|dir| PeerStore::open(&dir.join("computers.sqlite3")))
        {
            Ok(store) => (Some(store), String::new()),
            Err(error) => (None, format!("電腦清單無法開啟：{error:#}")),
        };
        Self {
            renaming: None,
            showing: None,
            store,
            thumbnails: HashMap::new(),
            message,
            monitor: None,
            lan_probe: None,
            found: Vec::new(),
            searched: None,
            searching: None,
            states: HashMap::new(),
            last_refresh: None,
            search: String::new(),
        }
    }
}

#[derive(Clone)]
struct PendingOffer {
    session_id: String,
    controller_name: String,
    unattended: bool,
    /// The ID of this computer that was asked for.
    device_id: String,
}

struct HostPake {
    session_id: String,
    allow_control: bool,
    state: Spake2<Ed25519Group>,
}

struct ControllerReady {
    session_id: String,
    host_message: Vec<u8>,
    secret_kind: SecretKind,
}

/// How much a session moves over the network.
#[derive(Default)]
struct Traffic {
    counted: Option<(Instant, u64, u64)>,
    /// Bits per second, in and out.
    rates: (f64, f64),
}

impl Traffic {
    fn update(&mut self, received: u64, sent: u64) {
        let now = Instant::now();
        let Some((at, before, sent_before)) = self.counted else {
            self.counted = Some((now, received, sent));
            return;
        };
        let seconds = (now - at).as_secs_f64();
        // Another session counts from the start again.
        if seconds >= 1.0 || received < before {
            let rate = |now: u64, before: u64| now.saturating_sub(before) as f64 * 8.0 / seconds;
            self.rates = (rate(received, before), rate(sent, sent_before));
            self.counted = Some((now, received, sent));
        }
    }
}

/// What was asked for outside of the window.
#[derive(Default)]
struct Asked {
    open: AtomicBool,
    quit: AtomicBool,
}

struct HostSession {
    session_id: String,
    controller_name: String,
    allow_control: bool,
    started_at: Option<Instant>,
    authenticated: bool,
    /// Whether it began while Windows Remote Desktop was in use already.
    in_remote_desktop: bool,
    screen_lost: Option<Instant>,
    /// It is ending Windows Remote Desktop at the moment.
    taking_over: bool,
}

const REMOTE_DESKTOP_REASON: &str = "對方電腦正由 Windows 遠端桌面使用，連線已中斷";
const REPLACED_REASON: &str = "已由另一個連線接手操控，這個連線已中斷";

fn connected_status(allow_control: bool) -> &'static str {
    if allow_control {
        "已連線：允許操控"
    } else {
        "已連線：僅觀看"
    }
}

struct RemoteDeskApp {
    ctx: egui::Context,
    computers: ComputersUi,
    history: HistoryUi,
    direct_peer: Option<String>,
    config: AppConfig,
    page: Page,
    settings_tab: ui::SettingsTab,
    notice: String,
    host_client: Option<AppClient>,
    controller_client: Option<AppClient>,
    host_status: String,
    /// How this computer can be reached, while no session says more.
    host_ready: String,
    /// What the local network is told about this computer.
    card: lan::Card,
    controller_status: String,
    incoming_offer: Option<PendingOffer>,
    host_pake: Option<HostPake>,
    host_session: Option<HostSession>,
    /// Still in use while the controller in `host_session` is being verified.
    host_previous: Option<HostSession>,
    /// Whether a controller may end Windows Remote Desktop on this computer.
    can_take_over: Arc<AtomicBool>,
    /// Whether `can_take_over` is known by now.
    take_over_known: Arc<AtomicBool>,
    changing_take_over: Option<Receiver<Result<(), String>>>,
    host_auth_deadline: Option<Instant>,
    auth_failures: VecDeque<Instant>,
    host_reregister_attempted: bool,
    controller_target: String,
    /// Whether this attempt uses the password instead of asking over there.
    controller_unattended: bool,
    controller_secret: String,
    /// Typed or remembered, for when the host asks for it.
    controller_password: Option<String>,
    /// Whether the dialog is open that accompanies connecting.
    connecting: bool,
    /// Whether the host accepts its password, and whether someone can confirm.
    controller_options: Option<(bool, bool)>,
    /// The one in use, to be kept if it turns out to be right.
    controller_used_password: Option<String>,
    remember_password: bool,
    /// The name of the host, once it told that it can copy and paste.
    controller_hello: Option<String>,
    /// What the host told about itself.
    controller_about: Option<About>,
    controller_wallpaper: Option<Vec<u8>>,
    /// Pictures of the screen then no longer stand for this computer.
    controller_has_wallpaper: bool,
    /// Where the host was found, for another try at the same one.
    controller_lan: Option<bool>,
    /// Whether to look in the local network at all. Off in tests of the server.
    nearby: bool,
    /// The entry of this attempt in the history.
    controller_attempt: Option<String>,
    controller_ready: Option<ControllerReady>,
    controller_session_id: Option<String>,
    controller_allow_control: bool,
    controller_authenticated: bool,
    controller_started_at: Option<Instant>,
    last_ping_sent: Option<Instant>,
    relay_rtt_ms: Option<u64>,
    viewer: Arc<ViewerMedia>,
    video_painter: Arc<VideoPainter>,
    jpeg_texture: Option<TextureHandle>,
    cursor_texture: Option<(TextureHandle, egui::Vec2)>,
    remote_rect: Option<Rect>,
    remote_focus: bool,
    local_ime_text: String,
    ime_composing: bool,
    /// The other computer gets the keys as they are pressed, and its own input
    /// method makes text of them. Otherwise that of this computer does.
    bare_keys: bool,
    grab: Option<Grab>,
    /// What is being composed, and where the last click was, near which that
    /// and the choices of the input method are shown.
    composing: String,
    typing_spot: Option<Pos2>,
    /// The click on a menu took the keyboard away, which is to come back.
    refocus: bool,
    /// Wheel movement too small to send as a whole step yet.
    wheel_rest: egui::Vec2,
    forwarded_keys: HashSet<u16>,
    forwarded_mouse: HashSet<MouseButton>,
    forwarded_modifiers: egui::Modifiers,
    crypto: SharedCrypto,
    share: Arc<Share>,
    host_media: Arc<HostMedia>,
    tray: Option<tray::Tray>,
    asked: Arc<Asked>,
    /// Whether the window was closed while the app goes on.
    hidden: bool,
    quitting: bool,
    starts_with_windows: bool,
    capture_worker_started: bool,
    fullscreen: bool,
    actual_size: bool,
    /// When fullscreen began, and where its bar lies over the picture.
    fullscreen_since: Option<Instant>,
    session_bar: Option<Rect>,
    bar_shown: bool,
    /// What the frame of the window was told to look like.
    window_theme: Option<egui::SystemTheme>,
    show_traffic: bool,
    traffic: Traffic,
    new_password: String,
    confirm_password: String,
    show_password: bool,
    export_status: String,
    /// What is typed as the address of the server, before it is in use.
    server_input: String,
    checking_server: Option<(String, Receiver<Result<(), String>>)>,
    server_result: Option<Result<String, String>>,
}

impl RemoteDeskApp {
    fn in_session(&self) -> bool {
        self.controller_client.is_some()
            || self.host_session.is_some()
            || self.incoming_offer.is_some()
    }

    /// Tries the typed address, which is used once the server answered.
    fn check_server(&mut self) {
        if self.server_input.trim().is_empty() && !self.config.server_url.is_empty() {
            self.use_server(String::new());
            self.server_result = Some(Ok("已移除伺服器網址".to_owned()));
            return;
        }
        let address = match client::server_address(&self.server_input) {
            Ok(address) => address,
            Err(error) => {
                self.server_result = Some(Err(error.to_string()));
                return;
            }
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        self.checking_server = Some((address.clone(), receiver));
        self.server_result = None;
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let result = client::check_server(&address);
            let _ = sender.send(result.map_err(|error| format!("{error:#}")));
            ctx.request_repaint();
        });
    }

    fn poll_server_check(&mut self) {
        let Some((address, receiver)) = &self.checking_server else {
            return;
        };
        let result = match receiver.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("無法測試連線".to_owned()),
            Ok(result) => result,
        };
        let address = address.clone();
        self.checking_server = None;
        self.server_result = Some(match result {
            Err(error) => Err(error),
            Ok(()) if self.in_session() => Err("連線使用中，請先中斷再變更伺服器".to_owned()),
            Ok(()) => {
                self.server_input.clone_from(&address);
                self.use_server(address);
                Ok("已連上伺服器，網址已儲存".to_owned())
            }
        });
    }

    /// Goes on with it at once if this computer was reachable.
    fn use_server(&mut self, server: String) {
        let hosting = self.host_client.is_some();
        if hosting {
            self.stop_host();
        }
        if client::server_scope(&self.config.server_url) != client::server_scope(&server) {
            // The ID belongs to the server that gave it.
            self.config.device_id = None;
            self.config.protected_token = None;
        }
        self.config.server_url = server;
        if let Some(monitor) = self.computers.monitor.take() {
            let _ = monitor.outbound.send(Outbound::Stop);
        }
        self.computers.last_refresh = None;
        self.save_config();
        if hosting {
            self.start_host();
        }
    }

    /// Asks in both ways which of the saved computers are there.
    fn refresh_computer_status(&mut self) {
        for lan in [true, false] {
            let client = if lan {
                &mut self.computers.lan_probe
            } else {
                &mut self.computers.monitor
            };
            let events = client
                .as_ref()
                .map(|client| client.events.try_iter().collect::<Vec<_>>())
                .unwrap_or_default();
            if events
                .iter()
                .any(|event| matches!(event, NetEvent::Stopped))
            {
                *client = None;
            }
            for event in events {
                let NetEvent::Server(ServerMessage::DeviceStatus {
                    device_id,
                    online,
                    busy,
                    last_seen_utc,
                }) = event
                else {
                    continue;
                };
                if let Some(store) = &self.computers.store
                    && let Err(error) = store.last_seen(&device_id, last_seen_utc.as_deref())
                {
                    self.computers.message = format!("儲存裝置狀態失敗：{error:#}");
                }
                // Being absent in one way says nothing about the other.
                let there = self.computers.states.get(&device_id).is_some_and(|state| {
                    state.online && state.checked.elapsed() < Duration::from_secs(20)
                });
                if online || !there {
                    let checked = Instant::now();
                    let presence = Presence {
                        online,
                        busy,
                        checked,
                    };
                    self.computers.states.insert(device_id, presence);
                }
            }
        }
        let recent = |asked: Instant| asked.elapsed() < Duration::from_secs(15);
        if self.computers.last_refresh.is_some_and(recent) {
            return;
        }
        self.computers.last_refresh = Some(Instant::now());
        let Some(store) = &self.computers.store else {
            return;
        };
        let ids: Vec<String> = match store.computers() {
            Ok(computers) => computers.into_iter().map(|c| c.device_id).collect(),
            Err(error) => {
                self.computers.message = format!("讀取電腦清單失敗：{error:#}");
                return;
            }
        };
        if ids.is_empty() {
            return;
        }
        if self.computers.lan_probe.is_none() {
            self.computers.lan_probe = Some(lan::spawn_status_probe(ids.clone()));
        }
        if self.config.server_url.is_empty() {
            return;
        }
        let server = &self.config.server_url;
        let monitor = self
            .computers
            .monitor
            .get_or_insert_with(|| client::spawn_monitor(server.clone()));
        for device_id in ids {
            let question = ClientMessage::StatusRequest { device_id };
            let _ = monitor.outbound.send(Outbound::Control(question));
        }
    }

    fn load(ctx: egui::Context) -> Self {
        let (mut config, mut notice) = match AppConfig::load() {
            Ok(config) => (config, String::new()),
            Err(error) => (
                AppConfig::default(),
                format!("無法載入設定，使用預設值：{error:#}"),
            ),
        };
        if config.lan_device_id.is_none() {
            config.lan_device_id = Some(Uuid::new_v4().simple().to_string()[..12].to_uppercase());
            if let Err(error) = config.save() {
                config.lan_device_id = None;
                notice = format!("無法儲存區網裝置 ID：{error:#}");
            }
        }
        let server_input = config.server_url.clone();
        let crypto = SharedCrypto::default();
        let share = Share::new(cfg!(windows));
        let host_media = HostMedia::new(
            crypto.clone(),
            share.clone(),
            video_settings(&config),
            config.jpeg_quality,
        );
        Self {
            ctx,
            computers: ComputersUi::new(),
            history: HistoryUi::new(),
            direct_peer: None,
            config,
            page: Page::Control,
            settings_tab: ui::SettingsTab::General,
            notice,
            host_client: None,
            controller_client: None,
            host_status: "尚未啟用".to_owned(),
            host_ready: String::new(),
            card: lan::Card::default(),
            controller_status: "尚未連線".to_owned(),
            incoming_offer: None,
            host_pake: None,
            host_session: None,
            host_previous: None,
            can_take_over: Arc::default(),
            take_over_known: Arc::default(),
            changing_take_over: None,
            host_auth_deadline: None,
            auth_failures: VecDeque::new(),
            host_reregister_attempted: false,
            controller_target: String::new(),
            controller_unattended: false,
            controller_secret: String::new(),
            controller_password: None,
            connecting: false,
            controller_options: None,
            controller_used_password: None,
            remember_password: false,
            controller_hello: None,
            controller_about: None,
            controller_wallpaper: None,
            controller_has_wallpaper: false,
            controller_lan: None,
            nearby: true,
            controller_attempt: None,
            controller_ready: None,
            controller_session_id: None,
            controller_allow_control: false,
            controller_authenticated: false,
            controller_started_at: None,
            last_ping_sent: None,
            relay_rtt_ms: None,
            viewer: Arc::default(),
            video_painter: Arc::default(),
            jpeg_texture: None,
            cursor_texture: None,
            remote_rect: None,
            remote_focus: false,
            local_ime_text: String::new(),
            ime_composing: false,
            bare_keys: true,
            grab: None,
            composing: String::new(),
            typing_spot: None,
            refocus: false,
            wheel_rest: egui::Vec2::ZERO,
            forwarded_keys: HashSet::new(),
            forwarded_mouse: HashSet::new(),
            forwarded_modifiers: egui::Modifiers::default(),
            crypto,
            share,
            host_media,
            tray: None,
            asked: Arc::default(),
            hidden: false,
            quitting: false,
            starts_with_windows: false,
            capture_worker_started: false,
            fullscreen: false,
            actual_size: false,
            fullscreen_since: None,
            session_bar: None,
            bar_shown: false,
            window_theme: None,
            show_traffic: true,
            traffic: Traffic::default(),
            new_password: String::new(),
            confirm_password: String::new(),
            show_password: false,
            export_status: String::new(),
            server_input,
            checking_server: None,
            server_result: None,
        }
    }

    fn save_config(&mut self) {
        match self.config.save() {
            Ok(()) => self.notice = "設定已儲存".to_owned(),
            Err(error) => self.notice = format!("儲存設定失敗：{error:#}"),
        }
    }

    fn start_host(&mut self) {
        if self.host_client.is_some() {
            return;
        }
        let token = match self.config.token() {
            Ok(token) => token,
            Err(_) => {
                // The saved token is protected with Windows DPAPI bound to the
                // Windows user that created it. A portable copy moved to another
                // PC or user cannot decrypt it, so the saved registration is
                // unusable here. Clear it and register fresh instead of dead-ending.
                if let Err(error) = self.config.clear_registration() {
                    self.host_status = format!("清除無法使用的裝置授權資料失敗：{error:#}");
                    return;
                }
                self.notice =
                    "偵測到無法解密的裝置授權資料（可能是從其他電腦複製而來），已重新註冊"
                        .to_owned();
                None
            }
        };
        let server = &self.config.server_url;
        let server = (!server.is_empty()).then(|| host::Registration {
            url: server.clone(),
            device_id: self.config.device_id.clone(),
            token,
        });
        self.host_ready = "正在啟動…".to_owned();
        self.host_status.clone_from(&self.host_ready);
        let lan_ids = self.config.lan_device_id.clone().into_iter().collect();
        self.update_card();
        self.serve(host::spawn(lan_ids, self.card.clone(), server));
    }

    fn update_card(&self) {
        let name = &self.config.display_name;
        let card = self
            .current_id()
            .filter(|_| self.config.discoverable)
            .map(|id| lan::Found::this_computer(id, name));
        *lock(&self.card) = card;
    }

    /// Looks around in the local network every now and then, while someone can
    /// see the result.
    fn search_nearby(&mut self) {
        if let Some(searching) = &self.computers.searching {
            match searching.try_recv() {
                Ok(mut found) => {
                    let own = [&self.config.lan_device_id, &self.config.device_id];
                    found.retain(|one| !own.into_iter().flatten().any(|id| *id == one.id));
                    self.computers.found = found;
                    self.computers.searching = None;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.computers.searching = None,
            }
        }
        let recent = |searched: Instant| searched.elapsed() < Duration::from_secs(8);
        if !self.computers.searched.is_some_and(recent) {
            self.computers.searched = Some(Instant::now());
            self.computers.searching = Some(lan::find_all());
            self.update_card();
        }
    }

    fn stop_host(&mut self) {
        self.end_host_sessions("被控端暫停接受連線", "被控端中斷");
        if let Some(client) = self.host_client.take() {
            let _ = client.outbound.send(Outbound::Stop);
        }
        *lock(&self.host_media.outbound) = None;
        self.host_pake = None;
        if let Some(offer) = self.incoming_offer.take() {
            self.history.note(|history| {
                history.end(&offer.session_id, Outcome::Cancelled, "已暫停遠端存取")
            });
        }
        self.host_auth_deadline = None;
        self.host_status = "已暫停接受連線".to_owned();
    }

    fn start_controller(&mut self) {
        if self.controller_client.is_some() {
            return;
        }
        let target = match peers::normalize_id(&self.controller_target) {
            Ok(id) => id,
            Err(error) => {
                self.controller_status = error.to_string();
                return;
            }
        };
        let own = [&self.config.lan_device_id, &self.config.device_id];
        if own.into_iter().flatten().any(|id| *id == target) {
            self.controller_status = "請輸入另一台電腦的 ID".into();
            return;
        }
        self.computers.last_refresh = None;
        self.direct_peer = None;
        self.controller_target = target.clone();
        self.controller_status = "正在連線…".to_owned();
        self.controller_session_id = None;
        self.controller_ready = None;
        self.controller_started_at = None;
        self.controller_allow_control = false;
        self.controller_authenticated = false;
        self.relay_rtt_ms = None;
        self.controller_secret.clear();
        self.controller_hello = None;
        self.controller_about = None;
        self.controller_wallpaper = None;
        self.controller_has_wallpaper = false;
        let attempt = Uuid::new_v4().to_string();
        let name = self.computer_name(&target).unwrap_or_default();
        let by_password = self.controller_unattended;
        self.history.note(|history| {
            history.begin(&attempt, false, &name, Some(&target), None)?;
            if by_password {
                history.method(&attempt, true)?;
            }
            Ok(())
        });
        self.controller_attempt = Some(attempt);
        self.controller_used_password = None;
        self.connecting = true;
        if !self.controller_unattended {
            self.controller_options = None;
        }
        self.clear_remote_screen();
        let server = &self.config.server_url;
        let client = client::spawn_controller(
            self.nearby && self.controller_lan != Some(false),
            (!server.is_empty()).then(|| server.clone()),
            target,
            self.config.display_name.clone(),
            self.controller_unattended,
        );
        self.controller_client = Some(self.viewer.attach(
            client,
            self.crypto.clone(),
            self.share.clone(),
            self.ctx.clone(),
        ));
        let _ = audit::log_event(
            self.config.device_id.as_deref(),
            None,
            "本機使用者",
            "connection_requested",
            None,
        );
    }

    /// Only the first call for an attempt counts, so a reason goes before
    /// `stop_controller`.
    fn end_attempt(&mut self, outcome: Outcome, reason: &str) {
        if let Some(attempt) = self.controller_attempt.take() {
            self.history
                .note(|history| history.end(&attempt, outcome, reason));
        }
    }

    fn fail_controller(&mut self, outcome: Outcome, reason: String) {
        self.end_attempt(outcome, &reason);
        self.stop_controller();
        self.controller_status = reason;
    }

    /// The name of a saved computer, if it has one.
    fn computer_name(&self, id: &str) -> Option<String> {
        let computers = self.computers.store.as_ref()?;
        let computers = computers.computers().ok()?;
        let computer = computers.into_iter().find(|c| c.device_id == id)?;
        Some(computer.name).filter(|name| name != id)
    }

    fn show_specs(&mut self, id: &str) {
        let store = self.computers.store.as_ref();
        let specs = store.and_then(|store| store.specs(id).ok()?);
        self.computers.showing = Some(ShownSpecs {
            title: self.computer_name(id).unwrap_or_else(|| id.to_owned()),
            specs: specs,
        });
        // The keyboard and mouse belong to this window until it is closed.
        self.release_controller_inputs();
    }

    fn stop_controller(&mut self) {
        self.end_attempt(Outcome::Cancelled, "由這台電腦中斷");
        self.release_controller_inputs();
        self.leave_share();
        self.clear_crypto_for_controller();
        if let Some(session_id) = self.controller_session_id.clone() {
            self.send_controller_control(ClientMessage::CloseSession {
                session_id,
                reason: "控制端中斷".to_owned(),
            });
        }
        if let Some(client) = self.controller_client.take() {
            let _ = client.outbound.send(Outbound::Stop);
        }
        self.controller_session_id = None;
        self.controller_ready = None;
        self.controller_started_at = None;
        self.controller_allow_control = false;
        self.controller_authenticated = false;
        self.clear_remote_screen();
        self.controller_status = "已中斷".to_owned();
        self.direct_peer = None;
        self.clear_crypto_for_controller();
    }

    /// Connects to `controller_target`. Without a remembered password this asks
    /// the other side to confirm, while the password can be typed instead.
    fn connect(&mut self) {
        if let Ok(target) = peers::normalize_id(&self.controller_target) {
            self.controller_target = target;
        }
        self.controller_options = None;
        self.controller_lan = None;
        self.controller_password = self.saved_password();
        self.controller_unattended = self.controller_password.is_some();
        self.remember_password = self.controller_unattended;
        self.start_controller();
    }

    /// The password that was typed into the dialog. Nothing at all asks the
    /// other side to confirm once more.
    fn submit_secret(&mut self) {
        let typed = std::mem::take(&mut self.controller_secret);
        if typed.is_empty() && self.controller_client.is_some() {
            return;
        }
        if self.controller_client.is_some() {
            self.stop_controller();
        }
        self.controller_unattended = !typed.is_empty();
        self.controller_password = Some(typed).filter(|typed| !typed.is_empty());
        self.start_controller();
    }

    fn cancel_connecting(&mut self) {
        if self.controller_client.is_some() {
            self.stop_controller();
        }
        self.connecting = false;
        self.controller_password = None;
        self.controller_secret.clear();
        self.controller_status = "尚未連線".to_owned();
    }

    fn saved_password(&self) -> Option<String> {
        let store = self.computers.store.as_ref()?;
        let password = store.password(&self.controller_target);
        password.ok().flatten()
    }

    /// Runs `action` on the list of computers, whose errors appear above it.
    fn remember(&mut self, action: impl FnOnce(&PeerStore, &str) -> Result<()>) {
        if let Some(store) = &self.computers.store
            && let Err(error) = action(store, &self.controller_target)
        {
            self.computers.message = format!("儲存電腦失敗：{error:#}");
        }
    }

    /// Starts to copy and paste once the session is active and the host told
    /// that it can. Either may come first.
    fn join_share(&mut self) {
        let (Some(name), Some(session), true) = (
            self.controller_hello.clone(),
            self.controller_session_id.clone(),
            self.controller_started_at.is_some(),
        ) else {
            return;
        };
        self.remember(|store, id| store.suggest_name(id, &name));
        if let Some(attempt) = &self.controller_attempt
            && self.computer_name(&self.controller_target).as_ref() == Some(&name)
        {
            let name = Some(name.as_str());
            self.history
                .note(|history| history.identify(attempt, name, None));
        }
        if let Some(client) = &self.controller_client
            && self.controller_allow_control
        {
            let send = share_sender(&self.crypto, &client.outbound, &session);
            // Files are often copied first and the connection made after.
            self.share.connect(&session, send, true);
        }
    }

    /// Tells the host who this is, and keeps what the host told.
    fn introduce(&mut self) {
        // Versions that say nothing themselves might not bear this message.
        let spoke = self.controller_hello.is_some() || self.controller_about.is_some();
        let (Some(session), true) = (
            self.controller_session_id.clone(),
            self.controller_started_at.is_some() && spoke,
        ) else {
            return;
        };
        let about = self.controller_about.as_ref();
        if let Some(specs) = about.and_then(|about| about.specs.clone()) {
            self.remember(|store, id| store.set_specs(id, &specs));
        }
        if let Some(jpeg) = self.controller_wallpaper.take() {
            self.controller_has_wallpaper = true;
            self.remember(|store, id| store.set_thumbnail(id, &jpeg));
            self.computers.thumbnails.remove(&self.controller_target);
        }
        let id = self.current_id().map(str::to_owned);
        if let (Some(client), Some(_)) = (&self.controller_client, &id) {
            let about = share::about_message(&About {
                device_id: id,
                specs: None,
            });
            media::send(&self.crypto, &client.outbound, &session, &about);
        }
    }

    fn leave_share(&mut self) {
        if let Some(session) = &self.controller_session_id {
            self.share.disconnect(session);
        }
    }

    fn serve(&mut self, client: ClientHandle) {
        *lock(&self.host_media.outbound) = Some(client.outbound.clone());
        self.host_client = Some(self.host_media.attach(client, self.ctx.clone()));
        if !self.capture_worker_started {
            self.capture_worker_started = true;
            self.host_media.start_capture();
        }
    }

    fn clear_remote_screen(&mut self) {
        self.viewer = Arc::default();
        self.video_painter.clear();
        self.jpeg_texture = None;
        self.cursor_texture = None;
    }

    fn start_host_auth(&mut self, offer: PendingOffer, allow_control: bool) {
        if allow_control && !lock(&self.host_media.input).available() {
            self.notice = "無法初始化滑鼠與鍵盤控制，請重新啟動程式".into();
            self.reject_offer(&offer.session_id, "被控端無法初始化滑鼠與鍵盤控制");
            return;
        }
        let (secret, secret_kind) = if !offer.unattended {
            let secret = confirmed_secret(&offer.session_id);
            (secret, SecretKind::Confirmed)
        } else {
            match self.config.password() {
                Ok(Some(secret)) if !secret.is_empty() => (secret, SecretKind::Password),
                Ok(_) => {
                    self.notice = "尚未設定密碼".to_owned();
                    self.reject_offer(&offer.session_id, "被控端尚未設定密碼");
                    return;
                }
                Err(error) => {
                    self.notice = format!("讀取密碼失敗：{error:#}");
                    self.reject_offer(&offer.session_id, "無法讀取被控端密碼");
                    return;
                }
            }
        };
        let (id_a, id_b) = pake_identities(&offer.session_id, &offer.device_id);
        let (state, host_message) = Spake2::<Ed25519Group>::start_b(
            &Password::new(secret.as_bytes()),
            &Identity::new(&id_a),
            &Identity::new(&id_b),
        );
        self.host_pake = Some(HostPake {
            session_id: offer.session_id.clone(),
            allow_control,
            state,
        });
        self.history
            .note(|history| history.method(&offer.session_id, offer.unattended));
        self.host_previous = self.host_session.take();
        self.host_session = Some(HostSession {
            session_id: offer.session_id.clone(),
            controller_name: offer.controller_name,
            allow_control,
            started_at: None,
            authenticated: false,
            in_remote_desktop: in_remote_desktop(),
            screen_lost: None,
            taking_over: false,
        });
        self.send_host_control(ClientMessage::Respond {
            session_id: offer.session_id.clone(),
            accepted: true,
            allow_control,
            reason: None,
        });
        self.send_host_control(ClientMessage::SessionReady {
            session_id: offer.session_id,
            host_pake_message: host_message,
            secret_kind,
        });
        self.host_status = if allow_control {
            "驗證中（允許操控）".to_owned()
        } else {
            "驗證中（僅觀看）".to_owned()
        };
        self.host_auth_deadline = Some(Instant::now() + Duration::from_secs(45));
        self.incoming_offer = None;
    }

    fn reject_offer(&mut self, session_id: &str, reason: &str) {
        self.send_host_control(ClientMessage::Respond {
            session_id: session_id.to_owned(),
            accepted: false,
            allow_control: false,
            reason: Some(reason.to_owned()),
        });
        self.history
            .note(|history| history.end(session_id, Outcome::Rejected, reason));
        let _ = audit::log_event(
            self.config.device_id.as_deref(),
            Some(session_id),
            "連線請求",
            "rejected",
            None,
        );
        self.incoming_offer = None;
    }

    fn authenticate_controller(&mut self, secret: &str) {
        let Some(ready) = self.controller_ready.take() else {
            return;
        };
        let (id_a, id_b) = pake_identities(&ready.session_id, &self.controller_target);
        let (state, client_message) = Spake2::<Ed25519Group>::start_a(
            &Password::new(secret.as_bytes()),
            &Identity::new(&id_a),
            &Identity::new(&id_b),
        );
        let shared_secret = match state.finish(&ready.host_message) {
            Ok(secret) => secret,
            Err(error) => {
                self.controller_status = format!("驗證程序失敗：{error}");
                return;
            }
        };
        match SecureChannel::from_shared_secret(&shared_secret, &ready.session_id, false) {
            Ok(channel) => {
                self.crypto
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(ready.session_id.clone(), channel);
                self.send_controller_control(ClientMessage::PakeMessage {
                    session_id: ready.session_id,
                    message: client_message,
                });
                self.controller_status = "驗證中…".to_owned();
            }
            Err(error) => {
                self.controller_status = format!("建立加密工作階段失敗：{error:#}");
            }
        }
    }

    fn poll_network(&mut self, ctx: &egui::Context) {
        let host_events = self
            .host_client
            .as_ref()
            .map(|client| drain_events(&client.events))
            .unwrap_or_default();
        for event in host_events {
            let event = match event {
                AppEvent::Net(event) => event,
                AppEvent::Payload(session_id, payload) => {
                    self.handle_host_payload(&session_id, payload);
                    continue;
                }
                AppEvent::Hello(..) | AppEvent::Wallpaper(..) => continue,
                AppEvent::About(session_id, about) => {
                    let known = self.host_session.as_ref().is_some_and(|session| {
                        session.session_id == session_id && session.authenticated
                    });
                    if let (true, Some(id)) = (known, about.device_id) {
                        self.history
                            .note(|history| history.identify(&session_id, None, Some(&id)));
                    }
                    continue;
                }
            };
            if matches!(event, NetEvent::Stopped) {
                self.end_host_sessions("網路服務已停止", "網路服務已停止");
                self.host_client = None;
                *lock(&self.host_media.outbound) = None;
                continue;
            }
            self.handle_host_event(ctx, event);
        }
        let controller_events = self
            .controller_client
            .as_ref()
            .map(|client| drain_events(&client.events))
            .unwrap_or_default();
        for event in controller_events {
            let event = match event {
                AppEvent::Net(event) => event,
                AppEvent::Payload(session_id, payload) => {
                    self.handle_controller_payload(&session_id, payload);
                    continue;
                }
                AppEvent::Hello(session_id, name) => {
                    if self.controller_session_id.as_ref() == Some(&session_id) {
                        self.controller_hello = Some(name);
                        self.join_share();
                        self.introduce();
                    }
                    continue;
                }
                AppEvent::About(session_id, about) => {
                    if self.controller_session_id.as_ref() == Some(&session_id) {
                        self.controller_about = Some(about);
                        self.introduce();
                    }
                    continue;
                }
                AppEvent::Wallpaper(session_id, jpeg) => {
                    if self.controller_session_id.as_ref() == Some(&session_id) {
                        self.controller_wallpaper = Some(jpeg);
                        self.introduce();
                    }
                    continue;
                }
            };
            if matches!(event, NetEvent::Stopped) {
                let reason = self.controller_status.clone();
                self.end_attempt(Outcome::Failed, &reason);
                self.release_controller_inputs();
                self.leave_share();
                self.controller_client = None;
                self.controller_started_at = None;
                self.controller_ready = None;
                self.clear_remote_screen();
                self.clear_crypto_for_controller();
                continue;
            }
            self.handle_controller_event(event);
        }
        self.answer_host();
        self.expire_pending_auth();
        if self.host_session.is_some() {
            self.end_if_remote_desktop_took_over(in_remote_desktop(), screen_available());
        }
        self.poll_take_over_setting();
        self.poll_server_check();
        let idle = self.host_session.is_none() && self.incoming_offer.is_none();
        if idle && self.host_client.is_some() {
            self.host_status.clone_from(&self.host_ready);
        }
        self.maybe_ping();
    }

    /// Once the way to the host is open, proves to know the password, or that
    /// someone over there agreed to exactly this session.
    fn answer_host(&mut self) {
        let reachable = self.controller_lan == Some(true) || self.direct_peer.is_some();
        let Some(ready) = self.controller_ready.as_ref().filter(|_| reachable) else {
            return;
        };
        match ready.secret_kind {
            SecretKind::Password => {
                if let Some(password) = self.controller_password.take() {
                    self.authenticate_controller(&password);
                    self.controller_used_password = Some(password);
                }
            }
            SecretKind::Confirmed if !self.controller_unattended => {
                let secret = confirmed_secret(&ready.session_id);
                self.authenticate_controller(&secret);
            }
            // Whoever is asked for the password must prove to know it.
            SecretKind::Confirmed => {
                let reason = "連線失敗：對方沒有驗證密碼".to_owned();
                self.fail_controller(Outcome::Failed, reason);
            }
            SecretKind::OneTimeCode => {
                let reason = "連線失敗：對方的程式版本較舊，請先更新那台電腦".to_owned();
                self.fail_controller(Outcome::Failed, reason);
            }
        }
    }

    fn handle_host_event(&mut self, ctx: &egui::Context, event: NetEvent) {
        match event {
            NetEvent::DirectConnected(peer) => {
                if let Some(session) = &self.host_session
                    && session.started_at.is_none()
                {
                    let (id, address) = (&session.session_id, peer.ip().to_string());
                    self.history.note(|history| history.address(id, &address));
                }
                self.host_status = "驗證中…".into()
            }
            NetEvent::DirectRtt(_) => {}
            NetEvent::Stopped => {}
            NetEvent::Status(status) => self.host_ready = status,
            NetEvent::Found { .. } | NetEvent::Unreachable(_) => {}
            NetEvent::Server(message) => match message {
                ServerMessage::Registered {
                    device_id,
                    token,
                    protocol_version,
                } => {
                    self.config.device_id = Some(device_id.clone());
                    match self.config.set_token(&token) {
                        Ok(()) => {
                            self.host_reregister_attempted = false;
                            if protocol_version != PROTOCOL_VERSION {
                                self.notice = "伺服器的版本不相容".to_owned();
                            }
                        }
                        Err(error) => self.notice = format!("保存裝置授權資料失敗：{error:#}"),
                    }
                }
                ServerMessage::SessionOffer {
                    session_id,
                    controller_name,
                    unattended,
                    address,
                    target,
                } => {
                    let address = address.map(|address| address.to_string());
                    self.history.note(|history| {
                        let address = address.as_deref();
                        history.begin(&session_id, true, &controller_name, None, address)
                    });
                    self.prune_auth_failures();
                    if self.auth_failures.len() >= 5 {
                        self.reject_offer(&session_id, "驗證嘗試過多，請稍後再試");
                        return;
                    }
                    let offer = PendingOffer {
                        session_id,
                        controller_name,
                        unattended,
                        device_id: target
                            .or_else(|| self.config.device_id.clone())
                            .unwrap_or_default(),
                    };
                    let hidden = in_remote_desktop() && !screen_available();
                    let verifying = self
                        .host_session
                        .as_ref()
                        .is_some_and(|session| session.started_at.is_none());
                    let password = self.config.protected_password.is_some();
                    // Nobody can see a question on a screen that is not there.
                    let confirm = !hidden;
                    if hidden && !self.can_take_over.load(Ordering::Relaxed) {
                        let reason =
                            "對方電腦正由 Windows 遠端桌面使用。請先在對方電腦的首頁按「授權」";
                        self.reject_offer(&offer.session_id, reason);
                    } else if !password && !confirm {
                        self.reject_offer(
                            &offer.session_id,
                            "對方沒有設定密碼，目前也無法在那台電腦上確認",
                        );
                    } else if verifying {
                        self.reject_offer(&offer.session_id, "對方正在確認另一個連線，請稍後再試");
                    } else if offer.unattended {
                        if !password {
                            let reason = "對方沒有開放密碼連線，只能由對方在那台電腦上確認";
                            self.reject_offer(&offer.session_id, reason);
                            return;
                        }
                        // Whoever knows the password need not wait for an answer
                        // to someone else.
                        if let Some(asking) = self.incoming_offer.take() {
                            self.reject_offer(&asking.session_id, REPLACED_REASON);
                        }
                        self.start_host_auth(offer, true);
                    } else if self.incoming_offer.is_some() {
                        self.reject_offer(&offer.session_id, "對方正在確認另一個連線，請稍後再試");
                    } else {
                        self.send_host_control(ClientMessage::SessionOptions {
                            session_id: offer.session_id.clone(),
                            password,
                            confirm,
                        });
                        if !confirm {
                            // It comes back with the password.
                            return;
                        }
                        self.incoming_offer = Some(offer);
                        self.host_status = "等待現場確認".to_owned();
                        self.show_window(ctx);
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Critical,
                        ));
                        ctx.request_repaint();
                    }
                }
                ServerMessage::SessionAccepted { session_id, .. } => {
                    if self
                        .host_session
                        .as_ref()
                        .is_some_and(|s| s.session_id == session_id)
                    {
                        self.host_status = "已接受，驗證中".to_owned();
                    }
                }
                ServerMessage::PakeMessage {
                    session_id,
                    message,
                } => {
                    self.finish_host_pake(&session_id, &message);
                }
                ServerMessage::SessionActive {
                    session_id,
                    allow_control,
                } => {
                    // Verified: whoever was in control makes way.
                    let replaces = self.host_session.as_ref().is_some_and(|session| {
                        session.session_id == session_id && session.authenticated
                    });
                    if let Some(previous) = self.host_previous.take_if(|_| replaces) {
                        self.send_host_control(ClientMessage::CloseSession {
                            session_id: previous.session_id.clone(),
                            reason: REPLACED_REASON.to_owned(),
                        });
                        self.forget_active_session(&previous, "由另一個連線接手");
                    }
                    if let Some(session) = self.host_session.as_mut() {
                        if session.session_id == session_id && session.authenticated {
                            session.allow_control = session.allow_control && allow_control;
                            session.started_at = Some(Instant::now());
                            self.host_auth_deadline = None;
                            self.host_pake = None;
                            if session.allow_control {
                                lock(&self.host_media.input).allow(&session_id);
                            }
                            *lock(&self.host_media.session) = Some(session_id);
                            if session.allow_control
                                && in_remote_desktop()
                                && self.can_take_over.load(Ordering::Relaxed)
                            {
                                session.taking_over = true;
                                thread::spawn(|| {
                                    if let Err(error) = session::take_over() {
                                        tracing::warn!("Remote Desktop stays: {error:#}");
                                    }
                                });
                            }
                            #[cfg(windows)]
                            if let Some(client) = &self.host_client {
                                let hello = share::hello_message(&self.config.display_name);
                                media::send(
                                    &self.crypto,
                                    &client.outbound,
                                    &session.session_id,
                                    &hello,
                                );
                                if session.allow_control {
                                    let id = &session.session_id;
                                    let send = share_sender(&self.crypto, &client.outbound, id);
                                    self.share.connect(id, send, false);
                                }
                            }
                            if let Some(client) = &self.host_client {
                                let crypto = self.crypto.clone();
                                let outbound = client.outbound.clone();
                                let id = session.session_id.clone();
                                thread::spawn(move || {
                                    let about = About {
                                        device_id: None,
                                        specs: Some(Specs::of_this_computer()),
                                    };
                                    let about = share::about_message(&about);
                                    media::send(&crypto, &outbound, &id, &about);
                                    if let Some(jpeg) = wallpaper::of_this_computer() {
                                        let jpeg = share::wallpaper_message(&jpeg);
                                        media::send(&crypto, &outbound, &id, &jpeg);
                                    }
                                });
                            }
                            let (id, control) = (&session.session_id, session.allow_control);
                            self.history.note(|history| history.connected(id, control));
                            self.host_status = connected_status(allow_control).to_owned();
                            let _ = audit::log_event(
                                self.config.device_id.as_deref(),
                                Some(&session.session_id),
                                &session.controller_name,
                                if allow_control {
                                    "accepted_control"
                                } else {
                                    "accepted_view_only"
                                },
                                None,
                            );
                        }
                    }
                }
                ServerMessage::SessionRejected { session_id, reason }
                | ServerMessage::SessionEnded { session_id, reason } => {
                    if self
                        .incoming_offer
                        .as_ref()
                        .is_some_and(|offer| offer.session_id == session_id)
                    {
                        self.incoming_offer = None;
                    }
                    if [&self.host_session, &self.host_previous]
                        .into_iter()
                        .flatten()
                        .any(|s| s.session_id == session_id)
                    {
                        self.notice = format!("連線已結束：{reason}");
                        self.finish_host_session(&session_id, &reason);
                    }
                    // A question that was never answered.
                    self.history
                        .note(|history| history.end(&session_id, Outcome::Cancelled, &reason));
                }
                ServerMessage::VersionMismatch { .. } => {
                    self.notice = "伺服器的版本不相容".to_owned();
                }
                ServerMessage::Error { message } => {
                    // A portable copy can carry a saved device_id that this
                    // relay does not know (fresh server, reset database), or a
                    // token the server rejects. Recover once by discarding the
                    // stale registration and asking for a fresh device ID over
                    // the live connection, instead of dead-ending.
                    let stale_registration = message.contains("Unknown device ID")
                        || message.contains("token was rejected");
                    if stale_registration
                        && !self.host_reregister_attempted
                        && self.host_client.is_some()
                    {
                        self.host_reregister_attempted = true;
                        let _ = self.config.clear_registration();
                        self.config.device_id = None;
                        self.send_host_control(ClientMessage::RegisterHost {
                            device_id: None,
                            token: None,
                            protocol_version: PROTOCOL_VERSION,
                        });
                    } else {
                        self.notice = message;
                    }
                }
                ServerMessage::Pong => {}
                ServerMessage::DeviceOffline { .. }
                | ServerMessage::PeerEndpoint { .. }
                | ServerMessage::PeerCandidate { .. }
                | ServerMessage::Busy { .. }
                | ServerMessage::SessionWaiting { .. }
                | ServerMessage::SessionReady { .. }
                | ServerMessage::SessionOptions { .. }
                | ServerMessage::DeviceStatus { .. } => {}
            },
            NetEvent::Binary(_) => {}
        }
    }

    fn handle_controller_event(&mut self, event: NetEvent) {
        match event {
            NetEvent::DirectConnected(peer) => {
                self.direct_peer = Some(peer.to_string());
                if let Some(attempt) = &self.controller_attempt {
                    let address = peer.ip().to_string();
                    self.history
                        .note(|history| history.address(attempt, &address));
                }
                self.controller_status = "已連通，驗證中…".into();
            }
            NetEvent::DirectRtt(ms) => self.relay_rtt_ms = Some(ms),
            NetEvent::Found { lan } => self.controller_lan = Some(lan),
            NetEvent::Unreachable(reason) => self.fail_controller(Outcome::Failed, reason),
            NetEvent::Stopped => {}
            NetEvent::Status(status) => {
                if self.controller_client.is_some() {
                    if status.contains("重連") || status.contains("中斷") {
                        self.controller_status = "重連中…".to_owned();
                        self.release_controller_inputs();
                    } else {
                        self.controller_status = status;
                    }
                }
            }
            NetEvent::Server(message) => match message {
                ServerMessage::SessionWaiting { session_id } => {
                    self.controller_session_id = Some(session_id);
                    self.controller_status = "等待被控端確認".to_owned();
                }
                ServerMessage::SessionAccepted {
                    session_id,
                    allow_control,
                } => {
                    self.controller_session_id = Some(session_id);
                    self.controller_allow_control = allow_control;
                    self.controller_status = "已接受，等待驗證".to_owned();
                }
                ServerMessage::SessionOptions {
                    session_id,
                    password,
                    confirm,
                } => {
                    if self.controller_session_id.as_ref() == Some(&session_id) {
                        self.controller_options = Some((password, confirm));
                    }
                }
                ServerMessage::SessionReady {
                    session_id,
                    host_pake_message,
                    secret_kind,
                } => {
                    if let Some(attempt) = &self.controller_attempt {
                        let by_password = matches!(secret_kind, SecretKind::Password);
                        self.history
                            .note(|history| history.method(attempt, by_password));
                    }
                    self.controller_session_id = Some(session_id.clone());
                    self.controller_ready = Some(ControllerReady {
                        session_id,
                        host_message: host_pake_message,
                        secret_kind,
                    });
                    self.controller_status = "驗證中".to_owned();
                }
                ServerMessage::SessionActive {
                    session_id,
                    allow_control,
                } => {
                    if !self.controller_authenticated
                        || self.controller_session_id.as_deref() != Some(&session_id)
                    {
                        return;
                    }
                    self.controller_session_id = Some(session_id);
                    self.controller_allow_control = allow_control;
                    self.controller_started_at = Some(Instant::now());
                    self.connecting = false;
                    self.controller_status = "已連線".to_owned();
                    self.remember(|store, id| store.connected(id));
                    if let Some(password) = self.controller_used_password.take() {
                        let keep = self.remember_password.then_some(password);
                        self.remember(|store, id| store.set_password(id, keep.as_deref()));
                    }
                    if let Some(attempt) = &self.controller_attempt {
                        self.history
                            .note(|history| history.connected(attempt, allow_control));
                    }
                    self.join_share();
                    self.introduce();
                    // Control works at once, without clicking the picture first.
                    self.remote_focus = allow_control;
                    self.ime_composing = false;
                    self.last_ping_sent = None;
                    let _ = audit::log_event(
                        self.config.device_id.as_deref(),
                        self.controller_session_id.as_deref(),
                        "本機使用者",
                        if allow_control {
                            "connected_control"
                        } else {
                            "connected_view_only"
                        },
                        None,
                    );
                }
                ServerMessage::SessionRejected { session_id, reason } => {
                    self.fail_controller(Outcome::Rejected, reason);
                    self.controller_ready = None;
                    self.controller_session_id = None;
                    self.clear_crypto(&session_id);
                    let _ = audit::log_event(
                        self.config.device_id.as_deref(),
                        Some(&session_id),
                        "被控端",
                        "rejected",
                        None,
                    );
                }
                ServerMessage::SessionEnded { session_id, reason } => {
                    self.fail_controller(Outcome::Failed, reason);
                    self.controller_started_at = None;
                    self.controller_ready = None;
                    self.release_controller_inputs();
                    self.clear_crypto(&session_id);
                }
                ServerMessage::DeviceOffline {
                    device_id,
                    last_seen_utc,
                } => {
                    let seen = last_seen_utc
                        .as_deref()
                        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                        .map(|time| time.with_timezone(&chrono::Local).format("%Y/%m/%d %H:%M"))
                        .map(|time| format!("，最後上線：{time}"))
                        .unwrap_or_default();
                    let reason = format!(
                        "連線失敗：區域網路和伺服器都找不到 {device_id}{seen}。請確認 ID 正確，對方也已開啟程式"
                    );
                    self.fail_controller(Outcome::Failed, reason);
                }
                ServerMessage::Busy { device_id } => {
                    let reason = format!("裝置 {device_id} 正在使用中");
                    self.fail_controller(Outcome::Failed, reason);
                }
                ServerMessage::VersionMismatch { .. } => {
                    let reason = "協調服務與桌面程式版本不相容，請同步更新到 P2P 版本";
                    self.fail_controller(Outcome::Failed, reason.into());
                }
                ServerMessage::DeviceStatus {
                    online,
                    last_seen_utc,
                    ..
                } => {
                    self.controller_status = if online {
                        "裝置在線".to_owned()
                    } else {
                        format!(
                            "裝置離線，最後上線：{}",
                            last_seen_utc.unwrap_or_else(|| "未知".to_owned())
                        )
                    };
                }
                ServerMessage::Error { message } => {
                    self.fail_controller(Outcome::Failed, message);
                }
                ServerMessage::Pong => {
                    let signal_rtt = self
                        .last_ping_sent
                        .take()
                        .map(|sent| sent.elapsed().as_millis() as u64);
                    if self.controller_lan == Some(true) {
                        self.relay_rtt_ms = signal_rtt;
                    }
                }
                ServerMessage::Registered { .. }
                | ServerMessage::PeerEndpoint { .. }
                | ServerMessage::PeerCandidate { .. }
                | ServerMessage::SessionOffer { .. }
                | ServerMessage::PakeMessage { .. } => {}
            },
            NetEvent::Binary(_) => {}
        }
    }

    fn finish_host_pake(&mut self, session_id: &str, message: &[u8]) {
        let Some(pake) = self.host_pake.take() else {
            return;
        };
        if pake.session_id != session_id {
            self.host_pake = Some(pake);
            return;
        }
        let shared_secret = match pake.state.finish(message) {
            Ok(secret) => secret,
            Err(error) => {
                self.notice = format!("驗證失敗：{error}");
                self.send_host_control(ClientMessage::CloseSession {
                    session_id: session_id.to_owned(),
                    reason: "密碼錯誤".to_owned(),
                });
                return;
            }
        };
        match SecureChannel::from_shared_secret(&shared_secret, session_id, true) {
            Ok(mut channel) => {
                let packet = match channel.seal(session_id, &SecurePayload::AuthChallenge) {
                    Ok(packet) => packet,
                    Err(error) => {
                        self.notice = format!("建立安全工作階段失敗：{error:#}");
                        return;
                    }
                };
                self.crypto
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(session_id.to_owned(), channel);
                if let Some(client) = &self.host_client {
                    let _ = client
                        .outbound
                        .send(Outbound::Binary(encode_relay_frame(session_id, &packet)));
                }
                self.host_auth_deadline = Some(Instant::now() + Duration::from_secs(12));
                self.host_status = if pake.allow_control {
                    "驗證中…".to_owned()
                } else {
                    "驗證中（僅觀看）".to_owned()
                };
            }
            Err(error) => self.notice = format!("建立加密工作階段失敗：{error:#}"),
        }
    }

    /// `payload` is `None` when a packet failed authentication.
    fn handle_host_payload(&mut self, session_id: &str, payload: Option<SecurePayload>) {
        match payload {
            Some(SecurePayload::AuthConfirm) => {
                let Some(session) = self
                    .host_session
                    .as_mut()
                    .filter(|s| s.session_id == session_id)
                else {
                    return;
                };
                session.authenticated = true;
                self.host_auth_deadline = None;
                self.send_host_control(ClientMessage::SessionActive {
                    session_id: session_id.to_owned(),
                });
            }
            Some(_) => {}
            None => {
                self.send_host_control(ClientMessage::CloseSession {
                    session_id: session_id.to_owned(),
                    reason: "加密驗證失敗".to_owned(),
                });
                self.notice = "有人輸入了錯誤的密碼".to_owned();
            }
        }
    }

    fn handle_controller_payload(&mut self, session_id: &str, payload: Option<SecurePayload>) {
        match payload {
            Some(SecurePayload::AuthChallenge) => {
                if self.send_to_host(session_id, &SecurePayload::AuthConfirm) {
                    self.controller_authenticated = true;
                    self.controller_status = "驗證成功，等待畫面".to_owned();
                    if self.viewer.can_decode.load(Ordering::Relaxed) {
                        self.send_to_host(session_id, &SecurePayload::VideoReady);
                    }
                }
            }
            Some(_) => {}
            None => {
                if self.controller_used_password.take().is_some() {
                    // It was changed over there, so ask the next time.
                    self.remember(|store, id| store.set_password(id, None));
                }
                self.send_controller_control(ClientMessage::CloseSession {
                    session_id: session_id.to_owned(),
                    reason: "密碼錯誤".to_owned(),
                });
                // The coordination service does not report back what was closed here.
                self.end_attempt(Outcome::Wrong, "密碼錯誤");
                self.stop_controller();
                self.controller_status = "密碼錯誤，請再試一次".to_owned();
            }
        }
    }

    fn store_password(&mut self) {
        if self.new_password.chars().count() < 8 {
            self.notice = "密碼至少需要 8 個字元".to_owned();
            return;
        }
        if self.new_password != self.confirm_password {
            self.notice = "兩次輸入的密碼不一致".to_owned();
            return;
        }
        match self.config.set_password(Some(&self.new_password)) {
            Ok(()) => {
                self.new_password.clear();
                self.confirm_password.clear();
                self.notice = "密碼已更新；舊密碼立即失效".to_owned();
            }
            Err(error) => self.notice = format!("設定密碼失敗：{error:#}"),
        }
    }

    fn export_diagnostics(&mut self) {
        let source = match AppConfig::data_dir() {
            Ok(dir) => dir.join("events.jsonl"),
            Err(error) => {
                self.export_status = format!("診斷檔路徑錯誤：{error:#}");
                return;
            }
        };
        if !source.exists() {
            self.export_status = "目前沒有診斷資料".to_owned();
            return;
        }
        let destination = std::env::current_dir()
            .unwrap_or_default()
            .join("open-mydesk-diagnostics.jsonl");
        match std::fs::copy(&source, &destination) {
            Ok(_) => self.export_status = format!("已匯出至 {}", destination.display()),
            Err(error) => self.export_status = format!("匯出失敗：{error}"),
        }
    }

    fn forward_controller_input(&mut self, ctx: &egui::Context) {
        let Some(session_id) = self.controller_session_id.clone() else {
            return;
        };
        if !self.controller_allow_control
            || self.controller_started_at.is_none()
            || self.computers.showing.is_some()
        {
            return;
        }
        self.forward_strokes(&session_id);
        let events = ctx.input(|input| input.events.clone());
        let has_ime_event = events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Ime(
                    egui::ImeEvent::Preedit { .. }
                        | egui::ImeEvent::Commit(_)
                        | egui::ImeEvent::DeleteSurrounding { .. }
                )
            )
        });
        let has_ime_commit = events
            .iter()
            .any(|event| matches!(event, egui::Event::Ime(egui::ImeEvent::Commit(_))));
        let window_focused = ctx.input(|input| input.focused);
        let mut pointer = None;
        for event in events {
            // Fast mice report many positions per redraw. Only the last one
            // before anything else happens matters.
            if !matches!(event, egui::Event::PointerMoved(_)) {
                self.send_pointer(pointer.take());
            }
            match event {
                egui::Event::WindowFocused(focused) => {
                    if !focused {
                        self.ime_composing = false;
                        self.release_controller_inputs();
                    }
                    self.remote_focus = focused;
                }
                egui::Event::PointerMoved(position) => {
                    let inside = self.over_remote(position);
                    if (window_focused && inside) || !self.forwarded_mouse.is_empty() {
                        pointer = Some(position);
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let mapped = match button {
                        egui::PointerButton::Primary => Some(MouseButton::Left),
                        egui::PointerButton::Secondary => Some(MouseButton::Right),
                        egui::PointerButton::Middle => Some(MouseButton::Middle),
                        _ => None,
                    };
                    if let Some(button) = mapped {
                        let inside = self.over_remote(pos);
                        if pressed {
                            // Elsewhere, the keyboard belongs to this window again.
                            self.remote_focus = inside;
                        }
                        if inside || (!pressed && self.forwarded_mouse.contains(&button)) {
                            if pressed {
                                self.forwarded_mouse.insert(button);
                                self.typing_spot = Some(pos);
                                if let Some((x, y)) = self.map_remote_point(pos) {
                                    self.send_input(InputAction::PointerMove { x, y });
                                }
                            } else {
                                self.forwarded_mouse.remove(&button);
                            }
                            self.send_input(InputAction::MouseButton { button, pressed });
                        }
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    let pointer = ctx.input(|i| i.pointer.hover_pos());
                    if pointer.is_some_and(|p| self.remote_rect.is_some_and(|r| r.contains(p))) {
                        // A notch of a wheel is one line. Positive steps scroll
                        // down and right on the host, the opposite of egui.
                        self.wheel_rest -= match unit {
                            egui::MouseWheelUnit::Point => delta / 50.0,
                            _ => delta,
                        };
                        let steps = self.wheel_rest.round();
                        if steps != egui::Vec2::ZERO {
                            self.wheel_rest -= steps;
                            self.send_input(InputAction::Scroll {
                                horizontal: steps.x as i32,
                                vertical: steps.y as i32,
                            });
                        }
                    }
                }
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                    let now_composing = !text.is_empty();
                    if now_composing && !self.ime_composing {
                        let focused = self.remote_focus;
                        self.release_controller_inputs();
                        self.remote_focus = focused;
                    }
                    self.ime_composing = now_composing;
                    self.composing = text;
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    if !text.is_empty() && self.remote_focus {
                        self.send_input(InputAction::Text { value: text });
                    }
                    self.ime_composing = false;
                    self.composing.clear();
                }
                egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { .. }) => {
                    self.ime_composing = true;
                }
                egui::Event::Ime(_) => {}
                egui::Event::Text(text)
                    if !text.is_empty()
                        && !has_ime_commit
                        && !self.ime_composing
                        && !self.bare_keys
                        && self.remote_focus =>
                {
                    self.send_input(InputAction::Text { value: text });
                }
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed,
                    modifiers,
                    ..
                } => {
                    let raw = self.bare_keys;
                    // Bare keys are those that were pressed, not what they mean
                    // in the layout of this computer.
                    let key = physical_key.filter(|_| raw).unwrap_or(key);
                    if let Some(vk) = key_to_vk(key) {
                        if is_modifier_vk(vk) {
                            continue;
                        }
                        // Whatever else happens, no key may stay held down.
                        if !pressed {
                            if self.forwarded_keys.remove(&vk) {
                                self.send_input(InputAction::Key {
                                    virtual_key: vk,
                                    pressed: false,
                                });
                            }
                            continue;
                        }
                        if self.ime_composing || has_ime_event || !self.remote_focus {
                            continue;
                        }
                        // Without a shared clipboard, at least text gets across.
                        if key == egui::Key::V
                            && modifiers.command_only()
                            && !self.share.connected(&session_id)
                        {
                            if let Some(value) = remotedesk::clipboard::text() {
                                // Typed while Ctrl is down it would be shortcuts.
                                self.forward_modifier_changes(egui::Modifiers::NONE);
                                self.send_input(InputAction::Text { value });
                            }
                            continue;
                        }
                        let text_key = is_text_key(key);
                        let shortcut = modifiers.ctrl || modifiers.alt || modifiers.command;
                        if text_key && !shortcut && !raw {
                            continue;
                        }
                        // Sent again while held: injected keys do not repeat.
                        self.forwarded_keys.insert(vk);
                        self.send_input(InputAction::Key {
                            virtual_key: vk,
                            pressed: true,
                        });
                    }
                }
                egui::Event::ModifiersChanged(modifiers) => {
                    if self.ime_composing || has_ime_event || !self.remote_focus {
                        continue;
                    }
                    self.forward_modifier_changes(modifiers);
                }
                _ => {}
            }
        }
        self.send_pointer(pointer);
        if !self.ime_composing {
            self.local_ime_text.clear();
        }
        if self.controller_started_at.is_some()
            && self
                .last_ping_sent
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.send_controller_control(ClientMessage::Ping);
            self.last_ping_sent = Some(Instant::now());
        }
        let _ = session_id;
        if std::mem::take(&mut self.refocus) {
            self.remote_focus = true;
        }
    }

    /// Whether the keyboard belongs to the other computer.
    fn typing_remotely(&self) -> bool {
        self.remote_focus && self.page == Page::Control && self.controller_started_at.is_some()
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        if self.controller_client.is_some() {
            self.stop_controller();
        }
        self.connecting = false;
        self.hidden = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn handle_window(&mut self, ctx: &egui::Context) {
        if self.asked.open.swap(false, Ordering::Relaxed) {
            self.show_window(ctx);
        }
        if self.asked.quit.swap(false, Ordering::Relaxed) {
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let close = ctx.input(|input| input.viewport().close_requested());
        if close && self.controller_started_at.is_some() && !self.quitting {
            // Closes what is on the screen, which is the other computer.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.stop_controller();
            self.page = Page::Control;
            return;
        }
        let goes_on = self.config.run_in_background
            && self.host_client.is_some()
            && self.tray.is_some()
            && !self.quitting;
        if goes_on && close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.hidden {
                self.hide_window(ctx);
                if let Some(tray) = &self.tray {
                    tray.notify("仍在背景執行，別人可以繼續連線。要結束請在這個圖示按右鍵。");
                }
            }
        }
    }

    /// Whether something there belongs to the remote desktop, and not to the bar
    /// that lies over it.
    fn over_remote(&self, position: Pos2) -> bool {
        // Menus and windows lie above the picture.
        let layer = self.ctx.layer_id_at(position);
        self.remote_rect.is_some_and(|rect| rect.contains(position))
            && !self.session_bar.is_some_and(|bar| bar.contains(position))
            && layer.is_none_or(|layer| layer.order == egui::Order::Background)
    }

    fn use_bare_keys(&mut self, bare: bool) {
        // No key stays held that the other way of typing would not release.
        self.release_controller_inputs();
        self.ime_composing = false;
        self.composing.clear();
        self.bare_keys = bare;
        self.remote_focus = true;
        self.refocus = true;
    }

    /// Has Windows give all keys to the other computer, for as long as its
    /// picture is what the person at this one works with.
    fn hold_keyboard(&mut self, ctx: &egui::Context) {
        let session = self.controller_started_at.is_some() && self.controller_allow_control;
        if !session || !self.bare_keys {
            self.grab = None;
            return;
        }
        let used = self.typing_remotely()
            && self.computers.showing.is_none()
            && self.incoming_offer.is_none()
            && ctx.input(|input| input.focused);
        if self.grab.is_none() && used {
            let ctx = ctx.clone();
            self.grab = Grab::start(move || ctx.request_repaint());
        }
        match &self.grab {
            Some(grab) if used => grab.hold(),
            Some(grab) => grab.let_go(),
            None => {}
        }
    }

    /// What was typed since the last time.
    fn forward_strokes(&mut self, session_id: &str) {
        let Some(grab) = &self.grab else { return };
        for (key, pressed) in grab.strokes.try_iter().collect::<Vec<_>>() {
            self.forward_stroke(session_id, key, pressed);
        }
    }

    fn forward_stroke(&mut self, session_id: &str, virtual_key: u16, pressed: bool) {
        if !pressed {
            if !self.forwarded_keys.remove(&virtual_key) {
                return;
            }
        } else if !self.remote_focus {
            return;
        } else {
            let control = [0x11, 0xA2, 0xA3].map(|key| self.forwarded_keys.contains(&key));
            let paste = virtual_key == 0x56 && control.contains(&true);
            // Without a shared clipboard, at least text gets across.
            if paste && !self.share.connected(session_id) {
                if let Some(value) = remotedesk::clipboard::text() {
                    // Typed while Ctrl is down it would be shortcuts.
                    self.release_controller_inputs();
                    self.remote_focus = true;
                    self.send_input(InputAction::Text { value });
                }
                return;
            }
            self.forwarded_keys.insert(virtual_key);
        }
        self.send_input(InputAction::Key {
            virtual_key,
            pressed,
        });
    }

    fn send_pointer(&mut self, position: Option<Pos2>) {
        if let Some((x, y)) = position.and_then(|p| self.map_remote_point(p)) {
            self.send_input(InputAction::PointerMove { x, y });
        }
    }

    fn map_remote_point(&self, point: Pos2) -> Option<(u32, u32)> {
        let rect = self.remote_rect?;
        let desktop = lock(&self.viewer.screen).desktop;
        if rect.width() <= 0.0 || rect.height() <= 0.0 || desktop.0 == 0 || desktop.1 == 0 {
            return None;
        }
        let x = ((point.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let y = ((point.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        Some((
            (x * desktop.0.saturating_sub(1) as f32).round() as u32,
            (y * desktop.1.saturating_sub(1) as f32).round() as u32,
        ))
    }

    fn forward_modifier_changes(&mut self, modifiers: egui::Modifiers) {
        for (vk, current, previous) in [
            (0x11, modifiers.ctrl, self.forwarded_modifiers.ctrl),
            (0x10, modifiers.shift, self.forwarded_modifiers.shift),
            (0x12, modifiers.alt, self.forwarded_modifiers.alt),
            (0x5b, modifiers.mac_cmd, self.forwarded_modifiers.mac_cmd),
        ] {
            if current != previous {
                let pressed = current;
                if pressed {
                    self.forwarded_keys.insert(vk);
                } else {
                    self.forwarded_keys.remove(&vk);
                }
                self.send_input(InputAction::Key {
                    virtual_key: vk,
                    pressed,
                });
            }
        }
        self.forwarded_modifiers = modifiers;
    }

    fn send_input(&mut self, action: InputAction) {
        let Some(session_id) = self.controller_session_id.clone() else {
            return;
        };
        self.send_to_host(&session_id, &SecurePayload::Input(action));
    }

    fn send_to_host(&self, session_id: &str, payload: &SecurePayload) -> bool {
        self.controller_client.as_ref().is_some_and(|client| {
            media::send_payload(&self.crypto, &client.outbound, session_id, payload)
        })
    }

    fn release_controller_inputs(&mut self) {
        let Some(session_id) = self.controller_session_id.clone() else {
            self.forwarded_keys.clear();
            self.forwarded_mouse.clear();
            self.forwarded_modifiers = egui::Modifiers::default();
            return;
        };
        let keys = std::mem::take(&mut self.forwarded_keys);
        for virtual_key in keys {
            let _ = self.send_input(InputAction::Key {
                virtual_key,
                pressed: false,
            });
        }
        let buttons = std::mem::take(&mut self.forwarded_mouse);
        for button in buttons {
            let _ = self.send_input(InputAction::MouseButton {
                button,
                pressed: false,
            });
        }
        self.forwarded_modifiers = egui::Modifiers::default();
        self.remote_focus = false;
        let _ = session_id;
    }

    /// The last one to connect is in control, so Windows Remote Desktop ends the
    /// session. So does a Remote Desktop window that hides the screen.
    fn end_if_remote_desktop_took_over(&mut self, in_remote_desktop: bool, screen: bool) {
        // The one in control, not one that is being verified.
        let Some(session) = [&mut self.host_previous, &mut self.host_session]
            .into_iter()
            .flatten()
            .find(|session| session.started_at.is_some())
        else {
            return;
        };
        if screen {
            session.screen_lost = None;
        }
        if !in_remote_desktop {
            session.in_remote_desktop = false;
            session.taking_over = false;
            return;
        }
        // An administrator prompt hides the screen for a moment, too.
        let patience = if session.taking_over { 15 } else { 3 };
        let lost = !screen
            && session
                .screen_lost
                .get_or_insert_with(Instant::now)
                .elapsed()
                > Duration::from_secs(patience);
        if lost || !session.in_remote_desktop {
            self.end_host_sessions(REMOTE_DESKTOP_REASON, "由 Windows 遠端桌面接手");
            self.notice = "由 Windows 遠端桌面接手，連線已中斷".to_owned();
        }
    }

    fn change_take_over(&mut self, enabled: bool) {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.changing_take_over = Some(receiver);
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let result = session::set_take_over(enabled);
            let _ = sender.send(result.map_err(|error| format!("{error:#}")));
            ctx.request_repaint();
        });
    }

    /// On by default, but Windows wants to be asked. Only once, and only while
    /// someone is looking.
    fn ask_to_take_over(&mut self) {
        let known = self.take_over_known.load(Ordering::Relaxed);
        if known && !self.config.take_over_asked && self.host_client.is_some() && !self.hidden {
            self.config.take_over_asked = true;
            self.save_config();
            if !self.can_take_over.load(Ordering::Relaxed) {
                self.change_take_over(true);
                self.notice = "請在 Windows 的視窗按「是」，以便接手遠端桌面".to_owned();
            }
        }
    }

    fn poll_take_over_setting(&mut self) {
        let Some(receiver) = &self.changing_take_over else {
            return;
        };
        self.notice = match receiver.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(())) => {
                let enabled = !self.can_take_over.load(Ordering::Relaxed);
                self.can_take_over.store(enabled, Ordering::Relaxed);
                "接手遠端桌面的設定已更新".to_owned()
            }
            Ok(Err(error)) => format!("無法變更設定：{error}"),
            Err(TryRecvError::Disconnected) => "無法變更設定".to_owned(),
        };
        self.changing_take_over = None;
    }

    fn expire_pending_auth(&mut self) {
        if self
            .host_auth_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            if let Some(session) = self.host_session.as_ref() {
                let id = session.session_id.clone();
                self.send_host_control(ClientMessage::CloseSession {
                    session_id: id.clone(),
                    reason: "驗證逾時".to_owned(),
                });
                self.finish_host_session(&id, "驗證逾時");
            }
            self.host_auth_deadline = None;
            self.host_pake = None;
        }
        self.prune_auth_failures();
    }

    fn prune_auth_failures(&mut self) {
        let cutoff = Instant::now() - Duration::from_secs(60);
        while self
            .auth_failures
            .front()
            .is_some_and(|time| *time < cutoff)
        {
            self.auth_failures.pop_front();
        }
    }

    /// Ends the session in use and the one that is being verified.
    fn end_host_sessions(&mut self, reason: &str, result: &str) {
        // Not a failed attempt to guess the password.
        self.host_auth_deadline = None;
        while let Some(id) = self.host_session.as_ref().map(|s| s.session_id.clone()) {
            self.send_host_control(ClientMessage::CloseSession {
                session_id: id.clone(),
                reason: reason.to_owned(),
            });
            self.finish_host_session(&id, result);
        }
    }

    fn finish_host_session(&mut self, session_id: &str, result: &str) {
        let is_it = |session: &mut HostSession| session.session_id == session_id;
        if let Some(session) = self.host_previous.take_if(is_it) {
            self.forget_active_session(&session, result);
        } else if let Some(session) = self.host_session.take_if(is_it) {
            if session.started_at.is_some() {
                self.forget_active_session(&session, result);
            } else {
                if self.host_auth_deadline.is_some() {
                    self.auth_failures.push_back(Instant::now());
                    // It answered with something, but could not go on.
                    if self.host_pake.is_none() {
                        self.history
                            .note(|history| history.end(session_id, Outcome::Wrong, "密碼錯誤"));
                    }
                }
                self.log_ended_session(&session, result);
                // Nothing changed for the one in control.
                self.host_session = self.host_previous.take();
                if let Some(session) = &self.host_session {
                    self.host_status = connected_status(session.allow_control).to_owned();
                }
            }
            self.host_pake = None;
            self.host_auth_deadline = None;
        }
        self.clear_crypto(session_id);
    }

    fn forget_active_session(&mut self, session: &HostSession, result: &str) {
        lock(&self.host_media.input).revoke();
        self.share.disconnect(&session.session_id);
        lock(&self.host_media.session).take_if(|id| *id == session.session_id);
        self.clear_crypto(&session.session_id);
        self.log_ended_session(session, result);
    }

    fn log_ended_session(&mut self, session: &HostSession, result: &str) {
        self.history
            .note(|history| history.end(&session.session_id, Outcome::Cancelled, result));
        let _ = audit::log_event(
            self.config.device_id.as_deref(),
            Some(&session.session_id),
            &session.controller_name,
            result,
            session.started_at.map(|start| start.elapsed()),
        );
    }

    fn clear_crypto(&mut self, session_id: &str) {
        self.crypto
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(session_id);
    }

    fn clear_crypto_for_controller(&mut self) {
        if let Some(id) = self.controller_session_id.clone() {
            self.clear_crypto(&id);
        }
    }

    fn send_host_control(&self, message: ClientMessage) {
        if let Some(client) = &self.host_client {
            let _ = client.outbound.send(Outbound::Control(message));
        }
    }

    fn send_controller_control(&self, message: ClientMessage) {
        if let Some(client) = &self.controller_client {
            let _ = client.outbound.send(Outbound::Control(message));
        }
    }

    fn maybe_ping(&mut self) {
        if self.controller_started_at.is_some()
            && self
                .last_ping_sent
                .is_none_or(|sent| sent.elapsed() > Duration::from_secs(2))
        {
            self.send_controller_control(ClientMessage::Ping);
            self.last_ping_sent = Some(Instant::now());
        }
    }
}

impl eframe::App for RemoteDeskApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        ui::clear_color()
    }

    /// Also runs while the window is hidden or minimized, unlike `ui`.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let thumbnail = lock(&self.viewer.thumbnail).take();
        if self.controller_started_at.is_some() {
            // For hosts that do not send their background.
            if let Some(bytes) = thumbnail.filter(|_| !self.controller_has_wallpaper) {
                self.remember(|store, id| store.set_thumbnail(id, &bytes));
                self.computers.thumbnails.remove(&self.controller_target);
            }
        }
        self.poll_network(ctx);
        if let Some(notice) = lock(&self.share.notice).take() {
            self.notice = notice;
        }
        self.handle_window(ctx);
        self.ask_to_take_over();
        // Messages of the network wake the app up by themselves.
        let pause = if self.hidden { 500 } else { 100 };
        ctx.request_repaint_after(Duration::from_millis(pause));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.refresh_computer_status();
        self.draw(ui);
        self.hold_keyboard(ui.ctx());
        if self.page != Page::Control {
            self.release_controller_inputs();
        }
    }

    /// Ctrl+C, Ctrl+X and Ctrl+V arrive as plain keys, for the other computer.
    /// The text fields of this window expect these events instead.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.typing_remotely() {
            return;
        }
        for event in &mut input.events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if !modifiers.command_only() {
                continue;
            }
            *event = match key {
                egui::Key::C => egui::Event::Copy,
                egui::Key::X => egui::Event::Cut,
                egui::Key::V => {
                    egui::Event::Paste(remotedesk::clipboard::text().unwrap_or_default())
                }
                _ => continue,
            };
        }
    }
}

impl Drop for RemoteDeskApp {
    fn drop(&mut self) {
        let computers = &mut self.computers;
        for client in [computers.monitor.take(), computers.lan_probe.take()]
            .into_iter()
            .flatten()
        {
            let _ = client.outbound.send(Outbound::Stop);
        }
        self.host_media.shutdown.store(true, Ordering::Relaxed);
        *lock(&self.host_media.session) = None;
        *lock(&self.host_media.outbound) = None;
        self.release_controller_inputs();
        lock(&self.host_media.input).revoke();
        if let Some(client) = self.host_client.take() {
            let _ = client.outbound.send(Outbound::Stop);
        }
        if let Some(client) = self.controller_client.take() {
            let _ = client.outbound.send(Outbound::Stop);
        }
    }
}

fn drain_events<T>(receiver: &std::sync::mpsc::Receiver<T>) -> Vec<T> {
    let mut events = Vec::new();
    for _ in 0..256 {
        match receiver.try_recv() {
            Ok(event) => events.push(event),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
        }
    }
    events
}

fn pake_identities(session_id: &str, device_id: &str) -> (Vec<u8>, Vec<u8>) {
    (
        format!("RemoteDesk controller session {session_id}").into_bytes(),
        format!("RemoteDesk host device {device_id}").into_bytes(),
    )
}

fn video_settings(config: &AppConfig) -> VideoSettings {
    VideoSettings {
        max_height: config.video_height,
        fps: config.video_fps.clamp(10, 144),
    }
}

fn is_modifier_vk(vk: u16) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn is_text_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::A
            | egui::Key::B
            | egui::Key::C
            | egui::Key::D
            | egui::Key::E
            | egui::Key::F
            | egui::Key::G
            | egui::Key::H
            | egui::Key::I
            | egui::Key::J
            | egui::Key::K
            | egui::Key::L
            | egui::Key::M
            | egui::Key::N
            | egui::Key::O
            | egui::Key::P
            | egui::Key::Q
            | egui::Key::R
            | egui::Key::S
            | egui::Key::T
            | egui::Key::U
            | egui::Key::V
            | egui::Key::W
            | egui::Key::X
            | egui::Key::Y
            | egui::Key::Z
            | egui::Key::Num0
            | egui::Key::Num1
            | egui::Key::Num2
            | egui::Key::Num3
            | egui::Key::Num4
            | egui::Key::Num5
            | egui::Key::Num6
            | egui::Key::Num7
            | egui::Key::Num8
            | egui::Key::Num9
            | egui::Key::Space
            | egui::Key::Comma
            | egui::Key::Period
            | egui::Key::Minus
            | egui::Key::Equals
            | egui::Key::Semicolon
            | egui::Key::Slash
            | egui::Key::Backslash
            | egui::Key::Quote
            | egui::Key::Backtick
            | egui::Key::OpenBracket
            | egui::Key::CloseBracket
    )
}

fn key_to_vk(key: egui::Key) -> Option<u16> {
    use egui::Key;
    Some(match key {
        Key::ArrowUp => 0x26,
        Key::ArrowDown => 0x28,
        Key::ArrowLeft => 0x25,
        Key::ArrowRight => 0x27,
        Key::Escape => 0x1B,
        Key::Tab => 0x09,
        Key::Backspace => 0x08,
        Key::Enter => 0x0D,
        Key::Space => 0x20,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::Num0 => 0x30,
        Key::Num1 => 0x31,
        Key::Num2 => 0x32,
        Key::Num3 => 0x33,
        Key::Num4 => 0x34,
        Key::Num5 => 0x35,
        Key::Num6 => 0x36,
        Key::Num7 => 0x37,
        Key::Num8 => 0x38,
        Key::Num9 => 0x39,
        Key::A => 0x41,
        Key::B => 0x42,
        Key::C => 0x43,
        Key::D => 0x44,
        Key::E => 0x45,
        Key::F => 0x46,
        Key::G => 0x47,
        Key::H => 0x48,
        Key::I => 0x49,
        Key::J => 0x4A,
        Key::K => 0x4B,
        Key::L => 0x4C,
        Key::M => 0x4D,
        Key::N => 0x4E,
        Key::O => 0x4F,
        Key::P => 0x50,
        Key::Q => 0x51,
        Key::R => 0x52,
        Key::S => 0x53,
        Key::T => 0x54,
        Key::U => 0x55,
        Key::V => 0x56,
        Key::W => 0x57,
        Key::X => 0x58,
        Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        Key::ShiftLeft => 0xA0,
        Key::ShiftRight => 0xA1,
        Key::ControlLeft => 0xA2,
        Key::ControlRight => 0xA3,
        Key::AltLeft => 0xA4,
        Key::AltRight => 0xA5,
        Key::SuperLeft => 0x5B,
        Key::SuperRight => 0x5C,
        Key::Colon | Key::Semicolon => 0xBA,
        Key::Equals | Key::Plus => 0xBB,
        Key::Comma => 0xBC,
        Key::Minus => 0xBD,
        Key::Period => 0xBE,
        Key::Slash | Key::Questionmark => 0xBF,
        Key::Backtick => 0xC0,
        Key::IntlBackslash => 0xE2,
        Key::OpenBracket | Key::OpenCurlyBracket => 0xDB,
        Key::Backslash | Key::Pipe => 0xDC,
        Key::CloseBracket | Key::CloseCurlyBracket => 0xDD,
        Key::Quote => 0xDE,
        _ => return None,
    })
}

/// Sends to the other side of a session, for `Share`.
fn share_sender(
    crypto: &SharedCrypto,
    outbound: &tokio::sync::mpsc::UnboundedSender<Outbound>,
    session: &str,
) -> share::Send {
    let (crypto, outbound, session) = (crypto.clone(), outbound.clone(), session.to_owned());
    Box::new(move |message| media::send(&crypto, &outbound, &session, message))
}

fn main() -> eframe::Result {
    let background = std::env::args().any(|argument| argument == session::BACKGROUND);
    #[cfg(windows)]
    let instance =
        match AppConfig::data_dir().and_then(|data| session::Instance::claim(&data, background)) {
            Ok(Some(instance)) => Some(instance),
            // It runs already and shows its window now.
            Ok(None) => return Ok(()),
            Err(_) => None,
        };
    let image = image::load_from_memory(include_bytes!("../assets/open-mydesk-app-icon.png"))
        .expect("embedded application icon")
        .into_rgba8();
    let (width, height) = image.dimensions();
    let icon = egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([860.0, 560.0]),
        // See `raw_input_hook`.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native(
        "Open-MyDesk",
        options,
        Box::new(move |cc| {
            ui::configure_theme(&cc.egui_ctx);
            configure_fonts(&cc.egui_ctx);
            let mut app = RemoteDeskApp::load(cc.egui_ctx.clone());
            #[cfg(windows)]
            app.share.use_system_clipboard();
            app.starts_with_windows = session::starts_with_windows();
            let (asked, ctx) = (app.asked.clone(), cc.egui_ctx.clone());
            #[cfg(windows)]
            {
                app.tray = tray::start(move |action| {
                    match action {
                        tray::Action::Open => &asked.open,
                        tray::Action::Quit => &asked.quit,
                    }
                    .store(true, Ordering::Relaxed);
                    ctx.request_repaint();
                });
            }
            #[cfg(windows)]
            if let Some(instance) = instance {
                let (asked, ctx) = (app.asked.clone(), cc.egui_ctx.clone());
                thread::spawn(move || {
                    while instance.wait() {
                        asked.open.store(true, Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                });
            }
            app.start_host();
            if background && app.tray.is_some() {
                app.hide_window(&cc.egui_ctx);
            }
            let can_take_over = app.can_take_over.clone();
            let known = app.take_over_known.clone();
            thread::spawn(move || {
                can_take_over.store(session::can_take_over(), Ordering::Relaxed);
                known.store(true, Ordering::Relaxed);
            });
            Ok(Box::new(app))
        }),
    )
}

/// Font family of text in thick letters.
const BOLD: &str = "bold";

fn configure_fonts(ctx: &egui::Context) {
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let font_dir = std::path::PathBuf::from(windows).join("Fonts");
    #[cfg(windows)]
    let candidates = ["msjh.ttc", "msyh.ttc", "simsun.ttc"];
    #[cfg(target_os = "macos")]
    let candidates = [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
    ];
    #[cfg(target_os = "linux")]
    let candidates = ["/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"];
    #[cfg(windows)]
    let bold = ["segoeuib.ttf", "arialbd.ttf"];
    #[cfg(target_os = "macos")]
    let bold = ["/System/Library/Fonts/Supplemental/Arial Bold.ttf"];
    #[cfg(target_os = "linux")]
    let bold = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
    ];
    let first = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| std::fs::read(font_dir.join(name)).ok())
    };
    let mut fonts = egui::FontDefinitions::default();
    if let Some(bytes) = first(&candidates) {
        fonts.font_data.insert(
            "windows_cjk".to_owned(),
            egui::FontData::from_owned(bytes).into(),
        );
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push("windows_cjk".to_owned());
        }
    }
    let mut thick = fonts.families[&egui::FontFamily::Proportional].clone();
    if let Some(bytes) = first(&["msjhbd.ttc", "msyhbd.ttc"]) {
        let name = "bold_cjk".to_owned();
        let font = egui::FontData::from_owned(bytes);
        fonts.font_data.insert(name.clone(), font.into());
        thick.insert(0, name);
    }
    if let Some(bytes) = first(&bold) {
        fonts
            .font_data
            .insert(BOLD.to_owned(), egui::FontData::from_owned(bytes).into());
        thick.insert(0, BOLD.to_owned());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name(BOLD.into()), thick);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, ImeEvent, Key, Modifiers, MouseWheelUnit, PointerButton, vec2};
    use remotedesk::protocol::split_relay_frame;

    struct Viewer {
        app: RemoteDeskApp,
        ctx: egui::Context,
        host: SecureChannel,
        sent: tokio::sync::mpsc::UnboundedReceiver<Outbound>,
        time: f64,
    }

    impl Viewer {
        /// A controlling session that shows a 1920x1080 desktop.
        fn new() -> Self {
            let data = std::env::temp_dir().join(format!("remotedesk-{}", Uuid::new_v4()));
            // SAFETY: the only test that changes the environment or loads settings.
            unsafe { std::env::set_var("REMOTEDESK_DATA", data) };
            let ctx = egui::Context::default();
            let mut app = RemoteDeskApp::load(ctx.clone());
            // Tests run at once and must not share a list of computers.
            app.computers.store = PeerStore::open(std::path::Path::new(":memory:")).ok();
            let nothing = std::path::Path::new("");
            app.history.store = History::open(std::path::Path::new(":memory:"), nothing).ok();
            let (outbound, sent) = tokio::sync::mpsc::unbounded_channel();
            let (_, events) = std::sync::mpsc::channel();
            app.controller_client = Some(AppClient { outbound, events });
            let session = Uuid::new_v4().to_string();
            let channel = |host| SecureChannel::from_shared_secret(b"secret", &session, host);
            lock(&app.crypto).insert(session.clone(), channel(false).unwrap());
            let host = channel(true).unwrap();
            app.controller_session_id = Some(session);
            app.controller_allow_control = true;
            app.controller_started_at = Some(Instant::now());
            lock(&app.viewer.screen).desktop = (1920, 1080);
            let mut viewer = Self {
                app,
                ctx,
                host,
                sent,
                time: 0.0,
            };
            viewer.frame(vec![Event::WindowFocused(true)]);
            viewer.frame(vec![]);
            viewer
        }

        /// Draws one frame and returns what the host would receive.
        fn frame(&mut self, events: Vec<Event>) -> Vec<String> {
            self.time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
                time: Some(self.time),
                focused: true,
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let ctx = self.ctx.clone();
            let mut output = self.ctx.run_ui(input, |ui| app.draw_session(ui, &ctx));
            output.textures_delta.clear();
            let mut received = Vec::new();
            while let Ok(message) = self.sent.try_recv() {
                if let Outbound::Binary(frame) = message {
                    let (session, packet) = split_relay_frame(&frame).unwrap();
                    if let SecurePayload::Input(action) = self.host.open(session, packet).unwrap() {
                        received.push(format!("{action:?}"));
                    }
                }
            }
            received
        }

        fn share_clipboard(&self) {
            let session = self.app.controller_session_id.as_ref().unwrap();
            self.app.share.connect(session, Box::new(|_| true), false);
        }

        fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) -> Vec<String> {
            let modifiers = Modifiers::NONE;
            self.frame(vec![Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            }])
        }
    }

    fn key(key: Key, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn wheel(lines: f32) -> Event {
        Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }
    }

    fn move_to(x: u32, y: u32) -> String {
        format!("PointerMove {{ x: {x}, y: {y} }}")
    }

    fn text(value: &str) -> String {
        format!("Text {{ value: {value:?} }}")
    }

    fn key_sent(virtual_key: u16, pressed: bool) -> String {
        format!("Key {{ virtual_key: {virtual_key}, pressed: {pressed} }}")
    }

    /// Enter, Tab and a Chinese composition once ended control of the host.
    #[test]
    fn control_survives_every_kind_of_input() {
        let mut viewer = Viewer::new();
        viewer.app.use_bare_keys(false);
        viewer.frame(vec![]);
        let center = viewer.app.remote_rect.unwrap().center();
        let still_controls = |viewer: &mut Viewer| {
            let typed = viewer.frame(vec![Event::Text("a".into())]);
            assert_eq!(typed, [text("a")]);
            let moved = viewer.frame(vec![Event::PointerMoved(center)]);
            assert_eq!(moved, [move_to(960, 540)]);
        };
        still_controls(&mut viewer); // without a click first

        let down = viewer.button(center, PointerButton::Primary, true);
        let left = |pressed| format!("MouseButton {{ button: Left, pressed: {pressed} }}");
        assert_eq!(down, [move_to(960, 540), left(true)]);
        let up = viewer.button(center, PointerButton::Primary, false);
        assert_eq!(up, [left(false)]);
        still_controls(&mut viewer);

        for (name, code) in [
            (Key::Enter, 0x0D),
            (Key::Tab, 0x09),
            (Key::Escape, 0x1B),
            (Key::ArrowUp, 0x26),
            (Key::ArrowLeft, 0x25),
        ] {
            // Twice, as while the key is held.
            for pressed in [true, true, false] {
                let sent = viewer.frame(vec![key(name, pressed)]);
                assert_eq!(sent, [key_sent(code, pressed)]);
            }
            still_controls(&mut viewer);
        }

        let sent = viewer.frame(vec![wheel(1.0)]);
        assert_eq!(sent, ["Scroll { horizontal: 0, vertical: -1 }"]);

        let composing = Event::Ime(ImeEvent::Preedit {
            text: "ㄋ".into(),
            active_range_chars: None,
        });
        assert!(viewer.frame(vec![composing]).is_empty());
        let commit = Event::Ime(ImeEvent::Commit("你".into()));
        assert_eq!(viewer.frame(vec![commit]), [text("你")]);
        still_controls(&mut viewer);

        // Copying and pasting happens over there, with files as well.
        viewer.share_clipboard();
        for (name, code) in [(Key::C, 0x43), (Key::X, 0x58), (Key::V, 0x56)] {
            let with_ctrl = |pressed| match key(name, pressed) {
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    ..
                } => Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    modifiers: Modifiers::CTRL | Modifiers::COMMAND,
                },
                other => other,
            };
            let sent = viewer.frame(vec![
                Event::ModifiersChanged(Modifiers::CTRL),
                with_ctrl(true),
                with_ctrl(false),
                Event::ModifiersChanged(Modifiers::NONE),
            ]);
            let keys = [(0x11, true), (code, true), (code, false), (0x11, false)];
            assert_eq!(sent, keys.map(|(code, pressed)| key_sent(code, pressed)));
        }
    }

    #[test]
    fn the_other_computer_gets_the_keys_as_they_are() {
        let mut viewer = Viewer::new();
        viewer.app.use_bare_keys(true);
        let session = viewer.app.controller_session_id.clone().unwrap();
        // Switching the language over there, then typing with its input method.
        let strokes = [(0x5B, true), (0x20, true), (0x20, false), (0x5B, false), (0xA0, true)];
        let strokes = [&strokes[..], &[(0xA0, false), (0x53, true), (0x53, true), (0x53, false)]];
        let strokes = strokes.concat();
        for (key, pressed) in &strokes {
            viewer.app.forward_stroke(&session, *key, *pressed);
        }
        let sent: Vec<_> = strokes.iter().map(|(key, down)| key_sent(*key, *down)).collect();
        assert_eq!(viewer.frame(vec![]), sent);

        // Keys that only reach the window are what was pressed, not what they
        // mean in the layout of this computer, and make no text here.
        let one = |pressed| Event::Key {
            key: Key::Exclamationmark,
            physical_key: Some(Key::Num1),
            pressed,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        };
        let typed = viewer.frame(vec![one(true), Event::Text("!".into()), one(false)]);
        assert_eq!(typed, [key_sent(0x31, true), key_sent(0x31, false)]);

        // Nothing stays held when the keyboard goes back to this computer.
        viewer.app.forward_stroke(&session, 0xA2, true);
        viewer.frame(vec![Event::WindowFocused(false)]);
        assert!(viewer.app.forwarded_keys.is_empty());
        viewer.app.forward_stroke(&session, 0x41, true);
        assert!(viewer.frame(vec![]).is_empty());
    }

    #[test]
    fn text_can_be_composed_on_this_computer_instead() {
        let mut viewer = Viewer::new();
        viewer.app.use_bare_keys(false);
        viewer.frame(vec![]);
        let preedit = Event::Ime(ImeEvent::Preedit {
            text: "ㄋㄧ".into(),
            active_range_chars: None,
        });
        assert!(viewer.frame(vec![preedit]).is_empty());
        assert_eq!(viewer.app.composing, "ㄋㄧ");
        let commit = Event::Ime(ImeEvent::Commit("你".into()));
        assert_eq!(viewer.frame(vec![commit]), [text("你")]);
        assert!(viewer.app.composing.is_empty());
        let letter = vec![key(Key::A, true), Event::Text("a".into()), key(Key::A, false)];
        assert_eq!(viewer.frame(letter), [text("a")]);
    }

    #[test]
    fn shortcuts_reach_the_text_fields_of_this_window_only() {
        let mut viewer = Viewer::new();
        let events = |viewer: &mut Viewer| {
            let mut input = egui::RawInput::default();
            input.events.push(Event::Key {
                key: Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL | Modifiers::COMMAND,
            });
            let ctx = viewer.ctx.clone();
            eframe::App::raw_input_hook(&mut viewer.app, &ctx, &mut input);
            input.events
        };
        viewer.app.remote_focus = true;
        assert!(matches!(events(&mut viewer)[..], [Event::Key { .. }]));
        viewer.app.remote_focus = false;
        assert!(matches!(events(&mut viewer)[..], [Event::Copy]));
    }

    /// Clicks through the window like a person, finding buttons by their text.
    #[test]
    fn a_saved_computer_can_be_renamed_where_it_is_shown() {
        fn shown(shape: &egui::Shape, text: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(shape) if shape.galley.text() == text => {
                    Some(shape.visual_bounding_rect().center())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| shown(s, text)),
                _ => None,
            }
        }
        let mut viewer = Viewer::new();
        viewer.app.stop_controller();
        let id = "ABCD1234EF56";
        let store = viewer.app.computers.store.as_ref().unwrap();
        store.save_computer(id, "ASUS-A32").unwrap();

        let (app, ctx, mut time) = (&mut viewer.app, &viewer.ctx, viewer.time);
        let mut draw = |events: Vec<Event>| {
            time += 1.0 / 30.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 900.0))),
                time: Some(time),
                focused: true,
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.draw(ui));
            output.textures_delta.clear();
            output.shapes
        };
        let click = |draw: &mut dyn FnMut(Vec<Event>) -> Vec<_>, text: &str| {
            draw(vec![]);
            let shapes: Vec<egui::epaint::ClippedShape> = draw(vec![]);
            let pos = shapes.iter().rev().find_map(|s| shown(&s.shape, text));
            let pos = pos.unwrap_or_else(|| panic!("{text} is not shown"));
            draw(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                draw(vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }]);
            }
        };
        click(&mut draw, "更多");
        click(&mut draw, "編輯名稱");
        draw(vec![]);
        draw(vec![Event::Text("家裡桌機".into())]);
        click(&mut draw, "儲存");
        assert!(viewer.app.computers.renaming.is_none());
        assert!(viewer.app.page == Page::Control);
        let store = viewer.app.computers.store.as_ref().unwrap();
        assert_eq!(store.computers().unwrap()[0].name, "家裡桌機");
    }

    #[test]
    fn a_typed_id_is_kept_without_losing_its_name() {
        let mut viewer = Viewer::new();
        let app = &mut viewer.app;
        let names = |app: &RemoteDeskApp| {
            let store = app.computers.store.as_ref().unwrap();
            let computers = store.computers().unwrap().into_iter();
            computers.map(|c| c.name).collect::<Vec<_>>()
        };
        app.controller_target = "too short".into();
        app.add_computer();
        assert!(names(app).is_empty() && app.computers.renaming.is_none());

        app.controller_target = "abcd 1234 ef56".into();
        app.add_computer();
        let asked = app.computers.renaming.take().unwrap();
        assert_eq!(asked.id, "ABCD1234EF56");
        let store = app.computers.store.as_ref().unwrap();
        store.save_computer(&asked.id, "公司").unwrap();
        app.add_computer();
        assert_eq!(names(app), ["公司"]);
        assert!(app.computers.renaming.is_none());
    }

    #[test]
    fn connecting_again_needs_neither_id_nor_password() {
        let mut viewer = Viewer::new();
        let session = viewer.app.controller_session_id.clone().unwrap();
        let target = "ABCD1234EF56";
        let active = |viewer: &mut Viewer| {
            let event = NetEvent::Server(ServerMessage::SessionActive {
                session_id: session.clone(),
                allow_control: true,
            });
            viewer.app.handle_controller_event(event);
        };
        viewer.app.controller_target = target.into();
        viewer.app.controller_authenticated = true;
        viewer.app.controller_used_password = Some("right one".into());
        viewer.app.controller_hello = Some("OFFICE-PC".into());
        viewer.app.remember_password = true;
        active(&mut viewer);
        let saved = |viewer: &Viewer| {
            let store = viewer.app.computers.store.as_ref().unwrap();
            store.computers().unwrap().remove(0)
        };
        assert_eq!(saved(&viewer).device_id, target);
        assert_eq!(saved(&viewer).name, "OFFICE-PC");
        assert!(saved(&viewer).has_password);
        assert!(viewer.app.share.connected(&session));

        let password = viewer.app.saved_password();
        assert_eq!(password.as_deref(), Some("right one"));

        // A password that stopped working is forgotten.
        viewer.app.controller_used_password = password;
        viewer.app.handle_controller_payload(&session, None);
        assert!(!saved(&viewer).has_password);

        viewer.app.stop_controller();
        assert!(!viewer.app.share.connected(&session));
    }

    /// Two whole apps, connected through a local coordination service.
    /// cargo test --bin open-mydesk second_connection -- --ignored
    #[test]
    #[ignore = "needs a desktop, and asks STUN servers for its address"]
    fn second_connection_needs_no_password() {
        if std::env::var_os("ONLY_LAN").is_none() {
            two_whole_apps(false);
        }
        if std::net::TcpListener::bind(("0.0.0.0", 21119)).is_ok() {
            two_whole_apps(true);
        } else {
            println!("SKIPPED the local network: another copy uses its port");
        }
    }

    /// In the local network without any server, or else only through one.
    fn two_whole_apps(nearby: bool) {
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);
        let data = std::env::temp_dir().join(format!("remotedesk-{}", Uuid::new_v4()));
        thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(remotedesk::relay::run_server(address, data, None))
        });
        let app = || {
            let mut viewer = Viewer::new();
            viewer.app.stop_controller();
            viewer.app.nearby = nearby;
            if !nearby {
                viewer.app.config.server_url = format!("ws://{address}");
            }
            viewer
        };
        let (mut host, mut viewer) = (app(), app());
        fn wait(apps: [&mut Viewer; 2], done: impl Fn(&Viewer, &Viewer) -> bool) {
            let [host, viewer] = apps;
            let start = Instant::now();
            while !done(host, viewer) {
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "host: {}, viewer: {}",
                    host.app.host_status,
                    viewer.app.controller_status
                );
                for app in [&mut *host, &mut *viewer] {
                    let ctx = app.ctx.clone();
                    app.app.poll_network(&ctx);
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        host.app.config.display_name = "OFFICE-PC".into();
        viewer.app.config.display_name = "LAPTOP".into();
        viewer.app.config.device_id = Some("ABCD1234EF56".into());
        viewer.app.config.lan_device_id = viewer.app.config.device_id.clone();
        host.app.config.set_password(Some("Right One 1")).unwrap();
        host.app.start_host();
        // Another copy may hold the ports of the local network.
        let expected: &[&str] = if nearby {
            &["在線（僅限區域網路）"]
        } else {
            &["在線", "在線（跨網路）"]
        };
        wait([&mut host, &mut viewer], |host, _| {
            expected.contains(&host.app.host_status.as_str())
        });
        viewer.app.controller_target = host.app.current_id().unwrap().to_owned();

        let saved = |viewer: &Viewer| {
            let store = viewer.app.computers.store.as_ref().unwrap();
            store.computers().unwrap()
        };

        // With the ID alone, the other side is asked and tells what is possible.
        let asked = |host: &Viewer, viewer: &Viewer| {
            host.app.incoming_offer.is_some() && viewer.app.controller_options.is_some()
        };
        viewer.app.connect();
        wait([&mut host, &mut viewer], asked);
        assert_eq!(viewer.app.controller_options, Some((true, true)));

        // Typing the password instead withdraws the question. A wrong one can be
        // corrected.
        viewer.app.controller_secret = "Wrong One 1".into();
        viewer.app.submit_secret();
        wait([&mut host, &mut viewer], |host, viewer| {
            viewer.app.controller_client.is_none() && host.app.host_session.is_none()
        });
        assert!(host.app.incoming_offer.is_none());
        assert!(viewer.app.connecting);
        let status = &viewer.app.controller_status;
        assert!(status.contains("錯誤"), "{status}");
        assert!(saved(&viewer).is_empty());

        // The computer is always listed, the password only if asked to.
        for (typed, remember) in [(true, false), (true, true), (false, true)] {
            if !viewer.app.connecting {
                viewer.app.connect();
            }
            if typed {
                viewer.app.controller_secret = "Right One 1".into();
                viewer.app.remember_password = remember;
                viewer.app.submit_secret();
            }
            // Until pictures arrive and files can be copied in both directions.
            wait([&mut host, &mut viewer], |host, viewer| {
                let session = viewer.app.controller_session_id.as_deref();
                viewer.app.controller_started_at.is_some()
                    && lock(&viewer.app.viewer.screen).desktop.0 > 0
                    && session.is_some_and(|session| {
                        viewer.app.share.connected(session) && host.app.share.connected(session)
                    })
            });
            assert!(!viewer.app.connecting);
            let computers = saved(&viewer);
            assert_eq!(computers.len(), 1);
            assert_eq!(computers[0].name, "OFFICE-PC");
            assert_eq!(computers[0].has_password, remember);
            viewer.app.stop_controller();
            wait([&mut host, &mut viewer], |host, _| {
                host.app.host_session.is_none()
            });
        }

        // Without a password somebody over there has to agree, and that is all.
        host.app.config.set_password(None).unwrap();
        viewer
            .app
            .remember(|store, id| store.set_password(id, None));
        viewer.app.connect();
        wait([&mut host, &mut viewer], asked);
        assert_eq!(viewer.app.controller_options, Some((false, true)));
        let offer = host.app.incoming_offer.clone().unwrap();
        host.app.start_host_auth(offer, true);
        wait([&mut host, &mut viewer], |_, viewer| {
            viewer.app.controller_started_at.is_some()
        });
        assert!(!saved(&viewer)[0].has_password);

        // What the other computer is made of and looks like arrives while
        // connected.
        assert_eq!(viewer.app.controller_lan, Some(nearby));
        let target = viewer.app.controller_target.clone();
        let specs = |viewer: &Viewer| {
            let store = viewer.app.computers.store.as_ref().unwrap();
            store.specs(&target).unwrap()
        };
        let records = |viewer: &Viewer, incoming| {
            let store = viewer.app.history.store.as_ref().unwrap();
            store.list(incoming, 100).unwrap()
        };
        wait([&mut host, &mut viewer], |host, viewer| {
            specs(viewer).is_some()
                && viewer.app.controller_has_wallpaper
                && records(host, true)[0].device_id.is_some()
        });
        assert_eq!(
            specs(&viewer).unwrap().0.system,
            Specs::of_this_computer().system
        );
        assert!(records(&host, true)[0].open && records(&viewer, false)[0].open);
        host.app.stop_host();
        wait([&mut host, &mut viewer], |_, viewer| {
            viewer.app.controller_client.is_none()
        });

        // Both sides remember the same: who, how, and how it went. The question
        // that was withdrawn for the password does not count.
        use Outcome::{Connected, Wrong};
        let how = [false, true, true, true, true].map(Some);
        let went = [Connected, Connected, Connected, Connected, Wrong];
        for (records, name, id) in [
            (records(&host, true), "LAPTOP", "ABCD1234EF56"),
            (records(&viewer, false), "OFFICE-PC", target.as_str()),
        ] {
            assert_eq!(records.len(), 5, "{records:#?}");
            for (record, (how, went)) in records.iter().zip(how.into_iter().zip(went)) {
                assert_eq!((record.by_password, record.outcome), (how, went));
                assert!(!record.open && record.ended.is_some());
                let from_here = name == "OFFICE-PC";
                assert!(
                    record.address.is_some() || (nearby && from_here),
                    "{record:?}"
                );
                if went == Connected {
                    assert_eq!((record.name.as_str(), record.control), (name, true));
                    assert_eq!(record.device_id.as_deref(), Some(id));
                }
            }
        }
        assert!(records(&host, false).is_empty() && records(&viewer, true).is_empty());
    }

    /// Against `wrangler dev` or a deployed service:
    /// REMOTEDESK_TEST_SIGNAL=wss://HOST/KEY cargo test --bin open-mydesk server_address -- --ignored
    #[test]
    #[ignore = "needs REMOTEDESK_TEST_SIGNAL"]
    fn a_server_address_is_tried_before_it_is_used() {
        let address = std::env::var("REMOTEDESK_TEST_SIGNAL").unwrap();
        let mut viewer = Viewer::new();
        viewer.app.stop_controller();
        let wait = |viewer: &mut Viewer, done: &dyn Fn(&RemoteDeskApp) -> bool| {
            let start = Instant::now();
            while !done(&viewer.app) {
                assert!(
                    start.elapsed() < Duration::from_secs(25),
                    "{}",
                    viewer.app.host_status
                );
                let ctx = viewer.ctx.clone();
                viewer.app.poll_network(&ctx);
                assert!(
                    !viewer
                        .app
                        .host_status
                        .contains(address.rsplit('/').next().unwrap())
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        let tried = |app: &RemoteDeskApp| app.server_result.is_some();
        for wrong in ["", &format!("{}/wrong-key", client::server_scope(&address))] {
            viewer.app.server_input = wrong.to_owned();
            viewer.app.check_server();
            wait(&mut viewer, &tried);
            let result = viewer.app.server_result.take();
            assert!(matches!(result, Some(Err(_))), "{wrong}: {result:?}");
            assert!(viewer.app.config.server_url.is_empty());
        }
        viewer.app.server_input = format!(" {address}/ ");
        viewer.app.check_server();
        wait(&mut viewer, &tried);
        assert!(
            matches!(viewer.app.server_result, Some(Ok(_))),
            "{:?}",
            viewer.app.server_result
        );
        assert_eq!(viewer.app.config.server_url, address);
        // It can be reached there without any other step.
        viewer.app.start_host();
        wait(&mut viewer, &|app| app.config.device_id.is_some());
        viewer.app.stop_host();
    }

    fn hosted(id: &str, started: bool) -> HostSession {
        HostSession {
            session_id: id.into(),
            controller_name: id.into(),
            allow_control: true,
            started_at: started.then(Instant::now),
            authenticated: started,
            in_remote_desktop: false,
            screen_lost: None,
            taking_over: false,
        }
    }

    /// An app whose messages to controllers end up in `sent`.
    fn hosting(session: HostSession) -> Viewer {
        let mut viewer = Viewer::new();
        viewer.app.host_client = viewer.app.controller_client.take();
        *lock(&viewer.app.host_media.session) = Some(session.session_id.clone());
        lock(&viewer.app.host_media.input).allow(&session.session_id);
        viewer.app.host_session = Some(session);
        viewer
    }

    #[test]
    fn the_rates_are_those_of_the_last_second() {
        let mut traffic = Traffic::default();
        traffic.update(1000, 0);
        traffic.update(5000, 0);
        assert_eq!(traffic.rates, (0.0, 0.0));
        traffic.counted.as_mut().unwrap().0 -= Duration::from_secs(2);
        traffic.update(1000 + 250_000, 25_000);
        let (down, up) = traffic.rates;
        assert!(
            (down - 1e6).abs() < 1e4 && (up - 1e5).abs() < 1e3,
            "{down} {up}"
        );
        // The next session starts to count again.
        traffic.update(10, 25_000);
        assert_eq!(traffic.rates, (0.0, 0.0));
    }

    #[test]
    fn someone_else_cannot_pass_for_a_host_with_a_password() {
        let mut viewer = Viewer::new();
        let app = &mut viewer.app;
        app.controller_started_at = None;
        app.controller_unattended = true;
        app.controller_password = Some("right one".into());
        app.controller_lan = Some(true);
        app.controller_ready = Some(ControllerReady {
            session_id: app.controller_session_id.clone().unwrap(),
            host_message: Vec::new(),
            secret_kind: SecretKind::Confirmed,
        });
        app.answer_host();
        assert!(app.controller_client.is_none());
        assert!(app.controller_status.contains("沒有驗證密碼"));
    }

    /// The sessions that were told to end, and why.
    fn closed(viewer: &mut Viewer) -> Vec<(String, String)> {
        let mut closed = Vec::new();
        while let Ok(message) = viewer.sent.try_recv() {
            if let Outbound::Control(ClientMessage::CloseSession { session_id, reason }) = message {
                closed.push((session_id, reason));
            }
        }
        closed
    }

    #[test]
    fn windows_remote_desktop_ends_the_hosted_session() {
        let ended = || vec![("first".to_owned(), REMOTE_DESKTOP_REASON.to_owned())];

        // Someone signs in through Remote Desktop.
        let mut viewer = hosting(hosted("first", true));
        viewer.app.end_if_remote_desktop_took_over(false, true);
        // A lock screen without Remote Desktop only pauses the session.
        viewer.app.end_if_remote_desktop_took_over(false, false);
        assert!(closed(&mut viewer).is_empty());
        viewer.app.end_if_remote_desktop_took_over(true, true);
        assert_eq!(closed(&mut viewer), ended());
        assert!(viewer.app.host_session.is_none());
        assert!(lock(&viewer.app.host_media.session).is_none());

        // Started inside Remote Desktop, whose window is then closed. Taking
        // over needs longer than noticing that nothing is there any more.
        for taking_over in [false, true] {
            let mut session = hosted("first", true);
            session.in_remote_desktop = true;
            session.taking_over = taking_over;
            let mut viewer = hosting(session);
            viewer.app.end_if_remote_desktop_took_over(true, true);
            viewer.app.end_if_remote_desktop_took_over(true, false);
            assert!(closed(&mut viewer).is_empty());
            let session = viewer.app.host_session.as_mut().unwrap();
            *session.screen_lost.as_mut().unwrap() -= Duration::from_secs(4);
            viewer.app.end_if_remote_desktop_took_over(true, false);
            assert_eq!(closed(&mut viewer).is_empty(), taking_over);
            if taking_over {
                // It worked, but then someone signs in again.
                viewer.app.end_if_remote_desktop_took_over(false, true);
                viewer.app.end_if_remote_desktop_took_over(true, true);
                assert_eq!(closed(&mut viewer), ended());
            }
        }

        // Nobody loses patience while the password is being typed.
        let mut session = hosted("first", false);
        session.screen_lost = Instant::now().checked_sub(Duration::from_secs(60));
        let mut viewer = hosting(session);
        viewer.app.end_if_remote_desktop_took_over(true, false);
        assert!(viewer.app.host_session.is_some());
    }

    #[test]
    fn the_next_controller_takes_over_only_once_it_is_verified() {
        let offer = |viewer: &mut Viewer, id: &str| {
            let offer = PendingOffer {
                session_id: id.into(),
                controller_name: id.into(),
                unattended: false,
                device_id: "ABCD1234EF56".into(),
            };
            viewer.app.start_host_auth(offer, true);
        };
        let in_control = |viewer: &Viewer| lock(&viewer.app.host_media.session).clone();
        let first = Some("first".to_owned());

        // A wrong code changes nothing for the one in control.
        let mut viewer = hosting(hosted("first", true));
        offer(&mut viewer, "second");
        assert_eq!(in_control(&viewer), first);
        viewer.app.host_auth_deadline = Some(Instant::now());
        viewer.app.expire_pending_auth();
        assert_eq!(
            closed(&mut viewer),
            [("second".to_owned(), "驗證逾時".to_owned())]
        );
        assert_eq!(viewer.app.auth_failures.len(), 1);
        assert_eq!(in_control(&viewer), first);
        let session = viewer.app.host_session.as_ref().unwrap();
        assert_eq!(session.session_id, "first");
        assert!(viewer.app.host_previous.is_none());

        // Claiming to be active without having been verified does not help.
        offer(&mut viewer, "second");
        let active = || {
            NetEvent::Server(ServerMessage::SessionActive {
                session_id: "second".into(),
                allow_control: true,
            })
        };
        let ctx = viewer.ctx.clone();
        viewer.app.handle_host_event(&ctx, active());
        assert_eq!(in_control(&viewer), first);
        assert!(closed(&mut viewer).is_empty());

        // The right one does.
        viewer
            .app
            .handle_host_payload("second", Some(SecurePayload::AuthConfirm));
        viewer.app.handle_host_event(&ctx, active());
        assert_eq!(
            closed(&mut viewer),
            [("first".to_owned(), REPLACED_REASON.to_owned())]
        );
        assert_eq!(in_control(&viewer), Some("second".to_owned()));
        assert!(viewer.app.host_previous.is_none());

        // The transport reports the end of the replaced session afterwards.
        viewer.app.handle_host_event(
            &ctx,
            NetEvent::Server(ServerMessage::SessionEnded {
                session_id: "first".into(),
                reason: "gone".into(),
            }),
        );
        assert_eq!(in_control(&viewer), Some("second".to_owned()));
        assert_eq!(viewer.app.host_status, connected_status(true));

        // Stopping ends both the one in control and the one being verified.
        offer(&mut viewer, "third");
        viewer.app.stop_host();
        let ended = closed(&mut viewer).into_iter().map(|(id, _)| id);
        assert_eq!(ended.collect::<Vec<_>>(), ["third", "second"]);
        assert_eq!(in_control(&viewer), None);
    }

    #[test]
    fn keyboard_stays_local_outside_the_picture_or_window() {
        let mut viewer = Viewer::new();
        let typed = || vec![Event::Text("a".into())];
        let toolbar = Pos2::new(300.0, 10.0);
        assert!(!viewer.app.remote_rect.unwrap().contains(toolbar));
        viewer.button(toolbar, PointerButton::Primary, true);
        viewer.button(toolbar, PointerButton::Primary, false);
        assert!(viewer.frame(typed()).is_empty());

        // A key held while the window loses the focus is let go of.
        viewer.frame(vec![Event::WindowFocused(true)]);
        viewer.frame(vec![key(Key::Enter, true)]);
        let sent = viewer.frame(vec![Event::WindowFocused(false)]);
        assert_eq!(sent, [key_sent(0x0D, false)]);
        assert!(viewer.frame(typed()).is_empty());
    }
}
