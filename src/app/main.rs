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

mod computers;
mod controlling;
mod hosting;
mod input;
mod media;
#[cfg(test)]
mod tests;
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
    /// This offer was made with the receive dialog's live P2P code.
    file_drop: bool,
    /// The ID of this computer that was asked for.
    device_id: String,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
enum ReceiveMode {
    #[default]
    Lan,
    P2p,
}

#[derive(Default)]
struct FileDropSession {
    /// Code is present only while it can start one FileDrop session.
    code: Option<String>,
    used: bool,
    session_id: Option<String>,
    progress: Arc<Mutex<FileDropProgress>>,
}

#[derive(Debug, Clone, Default)]
struct FileDropProgress {
    current: Option<(String, u64, u64)>,
    received_files: usize,
    received_bytes: u64,
    last_error: Option<String>,
}

struct HostPake {
    session_id: String,
    allow_control: bool,
    state: Spake2<Ed25519Group>,
    verification_code: Option<String>,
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
    file_drop: bool,
    allow_control: bool,
    started_at: Option<Instant>,
    authenticated: bool,
    /// Whether it began while Windows Remote Desktop was in use already.
    in_remote_desktop: bool,
    screen_lost: Option<Instant>,
    /// It is ending Windows Remote Desktop at the moment.
    taking_over: bool,
    /// Whether the controller asked to lock this computer on disconnect.
    lock_on_disconnect: bool,
}

const REMOTE_DESKTOP_REASON: &str = "對方電腦正由 Windows 遠端桌面使用，連線已中斷";
const REPLACED_REASON: &str = "已由另一個連線接手操控，這個連線已中斷";

struct OpenMyDeskApp {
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
    starts_at_login: bool,
    /// Whether the person knows why others cannot see this screen.
    obstacle_seen: bool,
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
    audio_muted: bool,
    lock_remote_on_disconnect: bool,
    traffic: Traffic,
    new_password: String,
    confirm_password: String,
    show_password: bool,
    export_status: String,
    /// What is typed as the address of the server, before it is in use.
    server_input: String,
    checking_server: Option<(String, Receiver<Result<(), String>>)>,
    server_result: Option<Result<String, String>>,
    /// Whether the "receive files" window is open.
    receiving: bool,
    receive_mode: ReceiveMode,
    file_drop: FileDropSession,
    /// The local-network receive endpoint, while that window is open.
    receiver: Option<remotedesk::receive::Receiver>,
    /// A rendered QR, kept until the string it encodes changes.
    qr: Option<(String, TextureHandle)>,
}

impl OpenMyDeskApp {
    fn in_session(&self) -> bool {
        self.controller_client.is_some()
            || self.host_session.is_some()
            || self.incoming_offer.is_some()
    }

    fn load(ctx: egui::Context) -> Self {
        let (mut config, mut notice) = match AppConfig::load() {
            Ok(config) => {
                remotedesk::i18n::set_language_code(&config.language);
                (config, String::new())
            }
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
        let share = Share::new(true);
        let host_media = HostMedia::new(
            crypto.clone(),
            share.clone(),
            video_settings(&config),
            config.jpeg_quality,
        );
        host_media
            .share_audio
            .store(config.share_audio, Ordering::Relaxed);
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
            host_status: remotedesk::i18n::tr("尚未啟用", "Not started").to_owned(),
            host_ready: String::new(),
            card: lan::Card::default(),
            controller_status: remotedesk::i18n::tr("尚未連線", "Not connected").to_owned(),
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
            starts_at_login: false,
            obstacle_seen: false,
            capture_worker_started: false,
            fullscreen: false,
            actual_size: false,
            fullscreen_since: None,
            session_bar: None,
            bar_shown: false,
            window_theme: None,
            show_traffic: true,
            audio_muted: false,
            lock_remote_on_disconnect: false,
            traffic: Traffic::default(),
            new_password: String::new(),
            confirm_password: String::new(),
            show_password: false,
            export_status: String::new(),
            server_input,
            checking_server: None,
            server_result: None,
            receiving: false,
            receive_mode: ReceiveMode::Lan,
            file_drop: FileDropSession::default(),
            receiver: None,
            qr: None,
        }
    }

    fn save_config(&mut self) {
        match self.config.save() {
            Ok(()) => self.notice = self.t("設定已儲存", "Settings saved").to_owned(),
            Err(error) => {
                self.notice = if self.en() {
                    format!("Failed to save settings: {error:#}")
                } else {
                    format!("儲存設定失敗：{error:#}")
                };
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

    fn store_password(&mut self) {
        let en = self.en();
        if self.new_password.chars().count() < 8 {
            self.notice = remotedesk::i18n::tr_bool(en, "密碼至少需要 8 個字元", "Password must be at least 8 characters").to_owned();
            return;
        }
        if self.new_password != self.confirm_password {
            self.notice = remotedesk::i18n::tr_bool(en, "兩次輸入的密碼不一致", "Passwords do not match").to_owned();
            return;
        }
        match self.config.set_password(Some(&self.new_password)) {
            Ok(()) => {
                self.new_password.clear();
                self.confirm_password.clear();
                self.notice = remotedesk::i18n::tr_bool(en, "密碼已更新；舊密碼立即失效", "Password updated; previous password is no longer valid").to_owned();
            }
            Err(error) => {
                self.notice = if en {
                    format!("Failed to set password: {error:#}")
                } else {
                    format!("設定密碼失敗：{error:#}")
                };
            }
        }
    }

    fn export_diagnostics(&mut self) {
        let en = self.en();
        let source = match AppConfig::data_dir() {
            Ok(dir) => dir.join("events.jsonl"),
            Err(error) => {
                self.export_status = if en {
                    format!("Invalid diagnostics path: {error:#}")
                } else {
                    format!("診斷檔路徑錯誤：{error:#}")
                };
                return;
            }
        };
        if !source.exists() {
            self.export_status = remotedesk::i18n::tr_bool(en, "目前沒有診斷資料", "No diagnostics data yet").to_owned();
            return;
        }
        let destination = std::env::current_dir()
            .unwrap_or_default()
            .join("open-mydesk-diagnostics.jsonl");
        match std::fs::copy(&source, &destination) {
            Ok(_) => {
                self.export_status = if en {
                    format!("Exported to {}", destination.display())
                } else {
                    format!("已匯出至 {}", destination.display())
                }
            }
            Err(error) => {
                self.export_status = if en {
                    format!("Export failed: {error}")
                } else {
                    format!("匯出失敗：{error}")
                }
            }
        }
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
        let goes_on = !AppConfig::is_portable()
            && self.config.run_in_background
            && self.host_client.is_some()
            && self.tray.is_some()
            && !self.quitting;
        if goes_on && close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.hidden {
                self.hide_window(ctx);
                if let Some(tray) = &self.tray {
                    tray.notify(self.t(
                        "仍在背景執行，別人可以繼續連線。要結束請在這個圖示按右鍵。",
                        "Still running in background so others can connect. Right-click this icon to quit.",
                    ));
                }
            }
        }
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
}

impl eframe::App for OpenMyDeskApp {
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

impl Drop for OpenMyDeskApp {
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
    let instance =
        match AppConfig::data_dir().and_then(|data| session::Instance::claim(&data, background)) {
            Ok(Some(instance)) => Some(instance),
            // It runs already and shows its window now.
            Ok(None) => return Ok(()),
            Err(_) => None,
        };
    let image = image::load_from_memory(include_bytes!("../../assets/open-mydesk-app-icon.png"))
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
            // Clamp the requested size to the actual monitor before creating
            // the window; retain a compact minimum for Raspberry Pi displays.
            .with_min_inner_size([360.0, 280.0])
            .with_clamp_size_to_monitor_size(true),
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
            let mut app = OpenMyDeskApp::load(cc.egui_ctx.clone());
            app.share.use_system_clipboard();
            app.starts_at_login = session::starts_at_login();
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
            } else if background {
                cc.egui_ctx
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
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

/// Where fonts with Chinese characters are, normal and bold, and bold Latin
/// ones. The number tells which font of a collection to use.
#[cfg(windows)]
const FONTS: [&[(&str, u32)]; 3] = [
    &[("msjh.ttc", 0), ("msyh.ttc", 0), ("simsun.ttc", 0)],
    &[("msjhbd.ttc", 0), ("msyhbd.ttc", 0)],
    &[("segoeuib.ttf", 0), ("arialbd.ttf", 0)],
];
#[cfg(target_os = "macos")]
const FONTS: [&[(&str, u32)]; 3] = [
    &[
        ("/System/Library/Fonts/PingFang.ttc", 0),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0),
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
    ],
    &[("/System/Library/Fonts/STHeiti Medium.ttc", 0)],
    &[("/System/Library/Fonts/Supplemental/Arial Bold.ttf", 0)],
];
#[cfg(target_os = "linux")]
const FONTS: [&[(&str, u32)]; 3] = [
    &[
        // The fourth one is for Traditional Chinese.
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 3),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 3),
        (
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            3,
        ),
        ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
        ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
    ],
    &[
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 3),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc", 3),
        ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Bold.ttc", 3),
    ],
    &[
        ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
        ("/usr/share/fonts/TTF/DejaVuSans-Bold.ttf", 0),
        ("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf", 0),
    ],
];

fn configure_fonts(ctx: &egui::Context) {
    // Absolute paths stay as they are.
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let folder = std::path::PathBuf::from(windows).join("Fonts");
    let [chinese, thick_chinese, thick_latin] = FONTS.map(|fonts| {
        fonts.iter().find_map(|(name, index)| {
            let mut font = egui::FontData::from_owned(std::fs::read(folder.join(name)).ok()?);
            font.index = *index;
            Some(Arc::new(font))
        })
    });
    let mut fonts = egui::FontDefinitions::default();
    if let Some(font) = chinese {
        fonts.font_data.insert("cjk".to_owned(), font);
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            let names = fonts.families.entry(family).or_default();
            names.push("cjk".to_owned());
        }
    }
    let mut thick = fonts.families[&egui::FontFamily::Proportional].clone();
    for (name, font) in [("bold_cjk", thick_chinese), (BOLD, thick_latin)] {
        if let Some(font) = font {
            fonts.font_data.insert(name.to_owned(), font);
            thick.insert(0, name.to_owned());
        }
    }
    fonts
        .families
        .insert(egui::FontFamily::Name(BOLD.into()), thick);
    ctx.set_fonts(fonts);
}
