//! Threads between the network and the interface. Screen frames and input are
//! handled here as they arrive, so neither waits for the window to redraw, and
//! both keep working while the window is minimized.
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, channel},
    },
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use anyhow::{Context, Result, anyhow};
use eframe::{
    egui::{self, ColorImage},
    egui_glow, glow,
};
#[cfg(windows)]
use enigo::Key;
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Keyboard, Mouse, Settings};
use image as capture_image;
#[cfg(unix)]
use remotedesk::keycodes;
use remotedesk::{
    audio::{AudioCapture, AudioPlayer},
    client::{ClientHandle, NetEvent, Outbound},
    protocol::{InputAction, MouseButton, SecurePayload, encode_relay_frame, split_relay_frame},
    session::screen_available,
    share::{self, Share},
    video::{
        BrokenEncoder, CursorShape, Decoder, MediaMessage, Picture, ScreenEncoder, VideoSettings,
        audio_message, blocked_message, cursor_message, cursor_shape_message,
        recorder::{ScreenRecorder, default_recording_path, rgba_to_nv12},
        video_message,
    },
};
#[cfg(not(target_os = "linux"))]
use screenshots::Screen;
#[cfg(target_os = "linux")]
#[path = "unix/x11.rs"]
mod x11;
#[cfg(target_os = "linux")]
#[path = "unix/wayland.rs"]
mod wayland;
use tokio::sync::mpsc::UnboundedSender;

use crate::SharedCrypto;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What is left for the interface after this module took its share.
pub enum AppEvent {
    Net(NetEvent),
    /// A decrypted message, or `None` if it failed authentication.
    Payload(String, Option<SecurePayload>),
    /// The host of this session told its name, and that it can copy and paste.
    Hello(String, String),
    /// What the other side of this session told about itself.
    About(String, share::About),
    /// The desktop background of the host of this session.
    Wallpaper(String, Vec<u8>),
}

pub struct AppClient {
    pub outbound: UnboundedSender<Outbound>,
    pub events: Receiver<AppEvent>,
}

/// Runs `handler` on its own thread for every encrypted packet of a client. The
/// handler is created on that thread because video decoders must stay on one.
fn attach<H>(
    client: ClientHandle,
    ctx: egui::Context,
    create: impl FnOnce(UnboundedSender<Outbound>) -> H + Send + 'static,
) -> AppClient
where
    H: FnMut(&str, &[u8]) -> Option<AppEvent>,
{
    let (sender, events) = channel();
    let outbound = client.outbound.clone();
    let for_handler = client.outbound;
    thread::Builder::new()
        .name("open-mydesk-media".to_owned())
        .spawn(move || {
            let mut handler = create(for_handler);
            for event in client.events {
                let event = match event {
                    NetEvent::Binary(frame) => split_relay_frame(&frame)
                        .and_then(|(session, packet)| handler(session, packet)),
                    event => Some(AppEvent::Net(event)),
                };
                if let Some(event) = event {
                    if sender.send(event).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        })
        .expect("could not start Open-MyDesk media thread");
    AppClient { outbound, events }
}

/// Bytes that left this computer in sessions.
pub static SENT: AtomicU64 = AtomicU64::new(0);

pub fn send(
    crypto: &SharedCrypto,
    outbound: &UnboundedSender<Outbound>,
    session: &str,
    plaintext: &[u8],
) -> bool {
    // Sealing and queueing share the lock: packets must leave in the order of
    // their sequence numbers, whichever thread they come from.
    let mut channels = lock(crypto);
    channels
        .get_mut(session)
        .and_then(|channel| channel.seal_bytes(session, plaintext).ok())
        .is_some_and(|packet| {
            SENT.fetch_add(packet.len() as u64, Ordering::Relaxed);
            outbound
                .send(Outbound::Binary(encode_relay_frame(session, &packet)))
                .is_ok()
        })
}

pub fn send_payload(
    crypto: &SharedCrypto,
    outbound: &UnboundedSender<Outbound>,
    session: &str,
    payload: &SecurePayload,
) -> bool {
    serde_json::to_vec(payload).is_ok_and(|json| send(crypto, outbound, session, &json))
}

// ---------------------------------------------------------------------------
// Host

pub struct HostMedia {
    crypto: SharedCrypto,
    share: Arc<Share>,
    pub input: Mutex<HostInput>,
    flow: Mutex<Flow>,
    /// The session whose viewer can decode video.
    video: Mutex<Option<String>>,
    keyframe: AtomicBool,
    pub settings: Mutex<VideoSettings>,
    pub jpeg_quality: u8,
    /// The session that may see the screen.
    pub session: Mutex<Option<String>>,
    pub outbound: Mutex<Option<UnboundedSender<Outbound>>>,
    pub shutdown: AtomicBool,
    /// Which of the capture threads counts, and when it last did something.
    capture_turn: AtomicU64,
    capture_beat: Mutex<Instant>,
    /// Selects the capture source that can see through the physical wallpaper.
    #[cfg(windows)]
    pub(crate) privacy_session: Mutex<Option<String>>,
    /// The session that gets plain pictures, as video does not work for it.
    plain: Mutex<Option<String>>,
    jpeg_acknowledged: Mutex<Option<Instant>>,
    /// Why there is no video.
    problem: Mutex<String>,
    /// The session and the text it was told last.
    told: Mutex<(String, String)>,
    /// Whether system audio should be captured and sent to the active viewer.
    pub share_audio: AtomicBool,
}

impl HostMedia {
    pub fn new(
        crypto: SharedCrypto,
        share: Arc<Share>,
        settings: VideoSettings,
        jpeg_quality: u8,
    ) -> Arc<Self> {
        Arc::new(Self {
            crypto,
            share,
            input: Mutex::new(HostInput::new()),
            flow: Mutex::new(Flow::new()),
            video: Mutex::new(None),
            keyframe: AtomicBool::new(false),
            settings: Mutex::new(settings),
            jpeg_quality,
            session: Mutex::new(None),
            outbound: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            capture_turn: AtomicU64::new(0),
            capture_beat: Mutex::new(Instant::now()),
            #[cfg(windows)]
            privacy_session: Mutex::new(None),
            plain: Mutex::default(),
            jpeg_acknowledged: Mutex::default(),
            problem: Mutex::new("對方沒有使用影片".to_owned()),
            told: Mutex::default(),
            share_audio: AtomicBool::new(true),
        })
    }

    pub fn attach(self: &Arc<Self>, client: ClientHandle, ctx: egui::Context) -> AppClient {
        let this = self.clone();
        attach(client, ctx, move |_| {
            move |session: &str, packet: &[u8]| this.receive(session, packet)
        })
    }

    fn receive(&self, session: &str, packet: &[u8]) -> Option<AppEvent> {
        let opened = lock(&self.crypto)
            .get_mut(session)?
            .open_bytes(session, packet);
        let payload = match opened {
            Ok(message) if message.first().is_some_and(|kind| *kind != b'{') => {
                if let Some(about) = share::parse_about(&message) {
                    return Some(AppEvent::About(session.to_owned(), about));
                }
                if message[0] == share::NO_PICTURE {
                    *lock(&self.problem) = "控制端無法播放影片".to_owned();
                    *lock(&self.plain) = Some(session.to_owned());
                    return None;
                }
                self.share.receive(session, &message);
                return None;
            }
            Ok(json) => serde_json::from_slice(&json).map_err(anyhow::Error::from),
            Err(error) => Err(error),
        };
        match payload {
            Ok(SecurePayload::Input(action)) => lock(&self.input).apply(session, action),
            Ok(SecurePayload::FrameAck {
                sequence: JPEG_SEQUENCE,
            }) => *lock(&self.jpeg_acknowledged) = Some(Instant::now()),
            Ok(SecurePayload::FrameAck { sequence }) => lock(&self.flow).acknowledged(sequence),
            Ok(SecurePayload::VideoReady) => *lock(&self.video) = Some(session.to_owned()),
            Ok(SecurePayload::KeyframeRequest) => self.keyframe.store(true, Ordering::Relaxed),
            opened => return Some(AppEvent::Payload(session.to_owned(), opened.ok())),
        }
        None
    }

    /// Streams system audio while a session is active and `share_audio` is enabled.
    pub fn start_audio(self: &Arc<Self>) {
        let this = self.clone();
        let _ = thread::Builder::new()
            .name("open-mydesk-audio-guard".to_owned())
            .spawn(move || {
                let mut capture: Option<AudioCapture> = None;
                while !this.shutdown.load(Ordering::Relaxed) {
                    let active = lock(&this.session).is_some()
                        && lock(&this.outbound).is_some()
                        && this.share_audio.load(Ordering::Relaxed);
                    if active && capture.is_none() {
                        let media = this.clone();
                        match AudioCapture::start(move |rate, ch, pcm| {
                            if !media.share_audio.load(Ordering::Relaxed) {
                                return;
                            }
                            let session = lock(&media.session).clone();
                            let outbound = lock(&media.outbound).clone();
                            if let (Some(session), Some(outbound)) = (session, outbound) {
                                let msg = audio_message(rate, ch, pcm);
                                send(&media.crypto, &outbound, &session, &msg);
                            }
                        }) {
                            Ok(cap) => capture = Some(cap),
                            Err(err) => {
                                tracing::warn!("audio capture unavailable: {err:#}");
                                thread::sleep(Duration::from_secs(5));
                            }
                        }
                    } else if !active && capture.is_some() {
                        capture = None;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            });
    }

    /// Keeps the screen coming: a driver that hangs or a thread that dies is
    /// replaced, and then only sends plain pictures.
    pub fn start_capture(self: &Arc<Self>) {
        let this = self.clone();
        let _ = thread::Builder::new()
            .name("open-mydesk-screen-guard".to_owned())
            .spawn(move || {
                let start = || {
                    let worker = this.clone();
                    let turn = this.capture_turn.fetch_add(1, Ordering::Relaxed) + 1;
                    *lock(&this.capture_beat) = Instant::now();
                    thread::Builder::new()
                        .name("open-mydesk-screen-capture".to_owned())
                        .spawn(move || worker.capture_loop(turn))
                };
                let mut worker = start();
                let mut looked = Instant::now();
                while !this.shutdown.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(500));
                    // The computer slept, and not only the worker.
                    if looked.elapsed() > Duration::from_secs(3) {
                        *lock(&this.capture_beat) = Instant::now();
                    }
                    looked = Instant::now();
                    let finished = worker.as_ref().is_ok_and(|worker| worker.is_finished());
                    let stuck = lock(&this.capture_beat).elapsed() > Duration::from_secs(6);
                    if (finished || stuck) && !this.shutdown.load(Ordering::Relaxed) {
                        tracing::warn!(finished, stuck, "screen capture is replaced");
                        let session = lock(&this.session).clone();
                        *lock(&this.plain) = session;
                        *lock(&this.problem) = "擷取畫面的程式沒有回應".to_owned();
                        worker = start();
                    }
                }
            });
    }

    /// Tells the viewer how it gets the screen, for when something is wrong.
    fn tell(&self, outbound: &UnboundedSender<Outbound>, session: &str, text: &str) {
        let mut told = lock(&self.told);
        if told.0 != session || told.1 != text {
            *told = (session.to_owned(), text.to_owned());
            send(&self.crypto, outbound, session, &share::note_message(text));
        }
    }

    fn capture_loop(&self, turn: u64) {
        let mut current: Option<String> = None;
        let mut encoder: Option<ScreenEncoder> = None;
        // Encoders that did not work here.
        let mut avoid: Vec<String> = Vec::new();
        let mut retry_at = Instant::now();
        let mut checked = Instant::now();
        let mut sequence = 0u32;
        let mut reported = false;
        let mut secure_desktop = false;
        let mut jpeg = JpegStream::new(self.jpeg_quality.max(75));
        while !self.shutdown.load(Ordering::Relaxed) {
            if self.capture_turn.load(Ordering::Relaxed) != turn {
                return;
            }
            *lock(&self.capture_beat) = Instant::now();
            // The SetThreadDesktop path is parked: on real multi-session
            // machines (Fast User Switching / RDP / OEM shells) this user-side
            // approach can't reach secure desktops in other sessions, and the
            // attempts caused local-desktop input freezes. Needs a per-session
            // helper architecture instead. Keeps the lock-screen hint from
            // screen_available() as the safe fallback.
            let session = lock(&self.session).clone();
            if session != current {
                current = session;
                encoder = None;
                retry_at = Instant::now();
                reported = false;
                secure_desktop = false;
                jpeg = JpegStream::new(self.jpeg_quality.max(75));
                *lock(&self.jpeg_acknowledged) = None;
                *lock(&self.flow) = Flow::new();
            }
            let outbound = lock(&self.outbound).clone();
            let (Some(session), Some(outbound)) = (&current, outbound) else {
                thread::sleep(Duration::from_millis(50));
                continue;
            };
            let settings = *lock(&self.settings);
            let now_secure = !screen_available();
            if now_secure != secure_desktop {
                secure_desktop = now_secure;
                // Neither desktop should wait for an acknowledgement from
                // the previous one before sending its first picture.
                jpeg = JpegStream::new(self.jpeg_quality.max(75));
                retry_at = Instant::now();
            }
            if checked.elapsed() > Duration::from_millis(500) {
                checked = Instant::now();
                if encoder.as_ref().is_some_and(|e| e.outdated(settings)) {
                    encoder = None;
                }
            }
            // Stop the normal encoder as soon as the input desktop changes.
            // It may continue returning stale frames after Windows is locked.
            // Handle the helper before trying to recreate that encoder.
            if secure_desktop {
                encoder = None;
                if jpeg.due(*lock(&self.jpeg_acknowledged))
                    && let Some((width, height, bytes)) = read_helper_frame()
                {
                    self.send_jpeg_frame(session, &outbound, &mut jpeg, width, height, bytes);
                }
                let blocked = jpeg.last.is_empty() || !helper_frame_fresh();
                if blocked != reported {
                    reported = blocked;
                    send(&self.crypto, &outbound, session, &blocked_message(blocked));
                }
                if blocked {
                    self.tell(&outbound, session, "對方電腦停在鎖定畫面或系統管理員確認視窗");
                } else {
                    self.tell(&outbound, session, "Windows 安全桌面");
                }
                thread::sleep(Duration::from_millis(30));
                continue;
            }
            if std::mem::take(&mut reported) {
                send(&self.crypto, &outbound, session, &blocked_message(false));
            }
            // Stop the normal encoder as soon as the input desktop changes.
            // It may continue returning stale frames after Windows is locked.
            // Handle the helper before trying to recreate that encoder.
            if secure_desktop {
                encoder = None;
                if let Some((w, h, bytes)) = read_helper_frame() {
                    if let Err(error) = self.send_helper_jpeg(session, &outbound, &mut jpeg, w, h, bytes) {
                        *lock(&self.problem) = format!("{error:#}");
                    }
                } else {
                    self.tell(&outbound, session, "對方電腦停在鎖定畫面或系統管理員確認視窗");
                }
                thread::sleep(Duration::from_millis(30));
                continue;
            }
            let plain = lock(&self.plain).as_ref() == Some(session);
            #[cfg(windows)]
            let privacy = lock(&self.privacy_session).as_ref() == Some(session);
            #[cfg(not(windows))]
            let privacy = false;
            let wants_video = cfg!(any(windows, target_os = "macos", target_os = "linux"))
                && !plain
                && lock(&self.video).as_deref() == Some(session);
            #[cfg(windows)]
            if encoder.as_ref().is_some_and(|encoder| encoder.is_privacy() != privacy) {
                encoder = None;
                retry_at = Instant::now();
                self.keyframe.store(true, Ordering::Relaxed);
            }
            if !wants_video {
                encoder = None;
            }
            if encoder.is_none() && wants_video && Instant::now() >= retry_at {
                #[cfg(windows)]
                let opened = if privacy {
                    ScreenEncoder::new_privacy(settings, &avoid)
                } else {
                    ScreenEncoder::new(settings, &avoid)
                };
                #[cfg(not(windows))]
                let opened = ScreenEncoder::new(settings, &avoid);
                match opened {
                    Ok(new) => {
                        tracing::info!(encoder = new.encoder_name(), format = ?new.format());
                        let mut flow = lock(&self.flow);
                        *flow = Flow::new();
                        flow.set_target(new.format().target_bitrate());
                        encoder = Some(new);
                    }
                    Err(error) => {
                        // For example the lock screen, or a virtual machine.
                        tracing::warn!("screen video unavailable: {error:#}");
                        *lock(&self.problem) = format!("{error:#}");
                        retry_at = Instant::now() + Duration::from_secs(2);
                    }
                }
                // It may have taken long enough to be replaced.
                continue;
            }
            let Some(active) = &mut encoder else {
                let sent = match self.send_jpeg(session, &outbound, &mut jpeg) {
                    Ok(()) => true,
                    Err(error) => {
                        *lock(&self.problem) = format!("{error:#}");
                        false
                    }
                };
                let problem = lock(&self.problem).clone();
                let mode = if privacy {
                    "隱私模式"
                } else if sent {
                    "相容模式"
                } else {
                    "無法擷取桌面"
                };
                self.tell(&outbound, session, &format!("{mode}（{problem}）"));
                continue;
            };
            let (bitrate, resync) = {
                let mut flow = lock(&self.flow);
                let resync = flow.recover_stalled();
                (flow.bitrate(), resync)
            };
            if resync {
                if lock(&self.flow).consecutive_stalls >= 2 {
                    *lock(&self.problem) = "影片連線暫停，已切換相容模式".to_owned();
                    *lock(&self.plain) = Some(session.to_owned());
                    encoder = None;
                    continue;
                }
                self.keyframe.store(true, Ordering::Relaxed);
            }
            let Some(bitrate) = bitrate else {
                // The network or the viewer is behind. Skipping frames before
                // they are encoded keeps the delay short and the video intact.
                thread::sleep(Duration::from_millis(2));
                continue;
            };
            active.set_bitrate(bitrate);
            let keyframe = self.keyframe.swap(false, Ordering::Relaxed);
            let capture = match active.next(keyframe) {
                Ok(capture) => capture,
                Err(error) => {
                    tracing::info!("screen capture restarts: {error:#}");
                    if !active.delivered() {
                        // The same would happen again.
                        let name = active.encoder_name().to_owned();
                        *lock(&self.problem) = format!("{name}：{error:#}");
                        if error.downcast_ref::<BrokenEncoder>().is_some() {
                            avoid.push(name);
                        } else {
                            retry_at = Instant::now() + Duration::from_secs(5);
                        }
                    }
                    encoder = None;
                    continue;
                }
            };
            // The host may have locked Windows while capture was encoding.
            if lock(&self.session).as_deref() != Some(session) {
                continue;
            }
            if let Some(shape) = &capture.shape {
                send(
                    &self.crypto,
                    &outbound,
                    session,
                    &cursor_shape_message(shape),
                );
            }
            if let Some(position) = capture.cursor {
                send(&self.crypto, &outbound, session, &cursor_message(position));
            }
            if let Some(frame) = capture.frame {
                sequence = sequence.wrapping_add(1) % JPEG_SEQUENCE;
                let message =
                    video_message(sequence, active.desktop(), active.format(), &frame.data);
                lock(&self.flow).sent(sequence);
                send(&self.crypto, &outbound, session, &message);
                self.tell(&outbound, session, active.encoder_name());
            }
        }
    }

    /// For viewers or screens without video support. Returns false if there is
    /// no picture of the screen at all.
    fn send_jpeg(
        &self,
        session: &str,
        outbound: &UnboundedSender<Outbound>,
        stream: &mut JpegStream,
    ) -> Result<()> {
        if !stream.due(*lock(&self.jpeg_acknowledged)) {
            thread::sleep(Duration::from_millis(5));
            return Ok(());
        }
        let (width, height, jpeg) = capture_jpeg(stream.quality).map_err(|error| {
            thread::sleep(Duration::from_millis(250));
            error
        })?;
        if lock(&self.session).as_deref() != Some(session) {
            return Ok(());
        }
        if !self.send_jpeg_frame(session, outbound, stream, width, height, jpeg) {
            thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    fn send_jpeg_frame(
        &self,
        session: &str,
        outbound: &UnboundedSender<Outbound>,
        stream: &mut JpegStream,
        width: u32,
        height: u32,
        jpeg: Vec<u8>,
    ) -> bool {
        if stream.last == jpeg {
            return false;
        }
        let payload = SecurePayload::Frame {
            width,
            height,
            jpeg_base64: STANDARD.encode(&jpeg),
        };
        stream.last = jpeg;
        stream.sent = Some(Instant::now());
        send_payload(&self.crypto, outbound, session, &payload);
        true
    }

    /// Streams a JPEG captured by the SYSTEM service-helper (which can see
    /// Winlogon / secure desktops) to the viewer as a Frame payload. Reuses
    /// the normal JpegStream pacing so the viewer acks the way it does for
    /// plain-mode frames.
    fn send_helper_jpeg(
        &self,
        session: &str,
        outbound: &UnboundedSender<Outbound>,
        stream: &mut JpegStream,
        width: u32,
        height: u32,
        jpeg: Vec<u8>,
    ) -> Result<()> {
        if !stream.due(*lock(&self.jpeg_acknowledged)) {
            return Ok(());
        }
        if stream.last == jpeg {
            return Ok(());
        }
        let payload = SecurePayload::Frame {
            width,
            height,
            jpeg_base64: STANDARD.encode(&jpeg),
        };
        stream.last = jpeg;
        stream.sent = Some(Instant::now());
        send_payload(&self.crypto, outbound, session, &payload);
        Ok(())
    }
}

/// Max age of the helper's snapshot that still counts as "live". The helper
/// writes approximately every 200 ms; give it ample slack.
#[cfg(windows)]
const HELPER_FRAME_MAX_AGE: Duration = Duration::from_secs(3);

#[cfg(windows)]
fn helper_frame_path() -> std::path::PathBuf {
    std::path::PathBuf::from("C:\\ProgramData\\Open-MyDesk\\winlogon-capture.jpg")
}

/// Returns true if the helper's snapshot exists and was written within the
/// `HELPER_FRAME_MAX_AGE` window. Does NOT read the bytes.
#[cfg(windows)]
fn helper_frame_fresh() -> bool {
    let path = helper_frame_path();
    let Ok(meta) = std::fs::metadata(&path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    match std::time::SystemTime::now().duration_since(modified) {
        Ok(age) => age <= HELPER_FRAME_MAX_AGE,
        Err(_) => true, // Clock skew: modified is in the future, treat as fresh.
    }
}

/// Reads the helper's snapshot. The file is `[8-byte LE unix millis][JPEG]`.
/// Returns `(width, height, jpeg_bytes)` on success. Width/height are read
/// back by decoding the JPEG header.
#[cfg(windows)]
fn read_helper_frame() -> Option<(u32, u32, Vec<u8>)> {
    if !helper_frame_fresh() {
        return None;
    }
    let raw = std::fs::read(helper_frame_path()).ok()?;
    if raw.len() < 16 {
        return None;
    }
    let jpeg = raw[8..].to_vec();
    // Decode just enough to get width/height.
    let decoded = image::ImageReader::with_format(
        std::io::Cursor::new(&jpeg),
        image::ImageFormat::Jpeg,
    )
    .into_dimensions()
    .ok()?;
    Some((decoded.0, decoded.1, jpeg))
}

#[cfg(not(windows))]
fn helper_frame_fresh() -> bool {
    false
}

#[cfg(not(windows))]
fn read_helper_frame() -> Option<(u32, u32, Vec<u8>)> {
    None
}

/// TCP loopback port the helper listens on. Mirrors RustDesk's convention of
/// using a fixed port for service↔child IPC.
#[cfg(windows)]
pub const HELPER_INPUT_PORT: u16 = 21120;

#[cfg(windows)]
static HELPER_CONN: std::sync::Mutex<Option<std::net::TcpStream>> = std::sync::Mutex::new(None);

/// Sends an `InputAction` to the SYSTEM service-helper over a persistent
/// loopback TCP connection, as a single `\n`-terminated JSON line. Returns
/// true on success. Opens the connection lazily; drops it on write error so
/// the next call reconnects.
#[cfg(windows)]
fn forward_to_helper(action: &InputAction) -> bool {
    use std::io::Write as _;
    use std::net::TcpStream;
    use std::time::Duration;

    if !helper_frame_fresh() {
        return false;
    }
    let Ok(json) = serde_json::to_string(action) else {
        return false;
    };
    let mut slot = HELPER_CONN.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_none() {
        let conn = TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], HELPER_INPUT_PORT)),
            Duration::from_millis(200),
        );
        match conn {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                let _ = s.set_write_timeout(Some(Duration::from_millis(200)));
                *slot = Some(s);
            }
            Err(_) => return false,
        }
    }
    if let Some(stream) = slot.as_mut() {
        let mut line = json.into_bytes();
        line.push(b'\n');
        if stream.write_all(&line).is_ok() {
            return true;
        }
        // Write failed: drop the connection so the next call reconnects.
        *slot = None;
    }
    false
}

/// Max age of the helper's snapshot that still counts as "live". The helper
/// writes approximately every 200 ms; give it ample slack.
#[cfg(windows)]
const HELPER_FRAME_MAX_AGE: Duration = Duration::from_secs(3);

#[cfg(windows)]
fn helper_frame_path() -> std::path::PathBuf {
    std::path::PathBuf::from("C:\\ProgramData\\Open-MyDesk\\winlogon-capture.jpg")
}

/// Returns true if the helper's snapshot exists and was written within the
/// `HELPER_FRAME_MAX_AGE` window. Does NOT read the bytes.
#[cfg(windows)]
fn helper_frame_fresh() -> bool {
    let path = helper_frame_path();
    let Ok(meta) = std::fs::metadata(&path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    match std::time::SystemTime::now().duration_since(modified) {
        Ok(age) => age <= HELPER_FRAME_MAX_AGE,
        Err(_) => true, // Clock skew: modified is in the future, treat as fresh.
    }
}

/// Reads the helper's snapshot. The file is `[8-byte LE unix millis][JPEG]`.
/// Returns `(width, height, jpeg_bytes)` on success. Width/height are read
/// back by decoding the JPEG header.
#[cfg(windows)]
fn read_helper_frame() -> Option<(u32, u32, Vec<u8>)> {
    if !helper_frame_fresh() {
        return None;
    }
    let raw = std::fs::read(helper_frame_path()).ok()?;
    if raw.len() < 16 {
        return None;
    }
    let jpeg = raw[8..].to_vec();
    // Decode just enough to get width/height.
    let decoded = image::ImageReader::with_format(
        std::io::Cursor::new(&jpeg),
        image::ImageFormat::Jpeg,
    )
    .into_dimensions()
    .ok()?;
    Some((decoded.0, decoded.1, jpeg))
}

#[cfg(not(windows))]
fn helper_frame_fresh() -> bool {
    false
}

#[cfg(not(windows))]
fn read_helper_frame() -> Option<(u32, u32, Vec<u8>)> {
    None
}

/// TCP loopback port the helper listens on. Mirrors RustDesk's convention of
/// using a fixed port for service↔child IPC.
#[cfg(windows)]
pub const HELPER_INPUT_PORT: u16 = 21120;

#[cfg(windows)]
static HELPER_CONN: std::sync::Mutex<Option<std::net::TcpStream>> = std::sync::Mutex::new(None);

/// Sends an `InputAction` to the SYSTEM service-helper over a persistent
/// loopback TCP connection, as a single `\n`-terminated JSON line. Returns
/// true on success. Opens the connection lazily; drops it on write error so
/// the next call reconnects.
#[cfg(windows)]
fn forward_to_helper(action: &InputAction) -> bool {
    use std::io::Write as _;
    use std::net::TcpStream;
    use std::time::Duration;

    if !helper_frame_fresh() {
        return false;
    }
    let Ok(json) = serde_json::to_string(action) else {
        return false;
    };
    let mut slot = HELPER_CONN.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_none() {
        let conn = TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], HELPER_INPUT_PORT)),
            Duration::from_millis(200),
        );
        match conn {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                let _ = s.set_write_timeout(Some(Duration::from_millis(200)));
                *slot = Some(s);
            }
            Err(_) => return false,
        }
    }
    if let Some(stream) = slot.as_mut() {
        let mut line = json.into_bytes();
        line.push(b'\n');
        if stream.write_all(&line).is_ok() {
            return true;
        }
        // Write failed: drop the connection so the next call reconnects.
        *slot = None;
    }
    false
}

/// Acknowledges a plain picture, which has no number of its own.
const JPEG_SEQUENCE: u32 = u32::MAX;

/// Plain pictures are large. The next one waits until the last one arrived, or
/// a slow connection would fall behind more and more.
struct JpegStream {
    last: Vec<u8>,
    sent: Option<Instant>,
    best: u8,
    quality: u8,
}

impl JpegStream {
    fn new(quality: u8) -> Self {
        Self {
            last: Vec::new(),
            sent: None,
            best: quality,
            quality,
        }
    }

    fn due(&mut self, acknowledged: Option<Instant>) -> bool {
        let Some(sent) = self.sent else { return true };
        let Some(acknowledged) = acknowledged else {
            // Earlier viewers never acknowledge.
            return sent.elapsed() > Duration::from_millis(250);
        };
        if acknowledged < sent {
            return sent.elapsed() > Duration::from_secs(5);
        }
        let delay = acknowledged - sent;
        self.quality = if delay > Duration::from_millis(600) {
            self.quality.saturating_sub(10).max(30.min(self.best))
        } else if delay < Duration::from_millis(250) {
            (self.quality + 5).min(self.best)
        } else {
            self.quality
        };
        self.sent = None;
        true
    }
}

fn capture_jpeg(quality: u8) -> Result<(u32, u32, Vec<u8>)> {
    #[cfg(target_os = "linux")]
    {
        if let Some((message, _)) = remotedesk::session::obstacle() {
            return Err(anyhow!("{message}"));
        }
        let captured = if wayland::is_wayland() {
            wayland::capture()?
        } else {
            x11::capture()?
        };
        Ok((
            captured.width(),
            captured.height(),
            encode_jpeg(&captured, quality).context("無法編碼桌面畫面")?,
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let screen = primary_screen()?;
        let captured = screen.capture().map_err(|error| anyhow!("螢幕擷取失敗：{error}"))?;
        #[cfg(target_os = "macos")]
        let (width, height) = (screen.display_info.width, screen.display_info.height);
        #[cfg(not(target_os = "macos"))]
        let (width, height) = captured.dimensions();
        let image = capture_image::RgbaImage::from_raw(
            captured.width(),
            captured.height(),
            captured.into_raw(),
        ).context("螢幕畫面資料無效")?;
        Ok((width, height, encode_jpeg(&image, quality).context("無法編碼桌面畫面")?))
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn primary_screen() -> Result<Screen> {
    let screens = Screen::all().map_err(|error| anyhow!("無法列出螢幕：{error}"))?;
    #[cfg(windows)]
    if let Some(primary) = screens.iter().find(|screen| screen.display_info.is_primary) {
        return Ok(*primary);
    }
    screens.into_iter().next().context("找不到可擷取的螢幕")
}

fn encode_jpeg(captured: &capture_image::RgbaImage, quality: u8) -> Option<Vec<u8>> {
    // Raised from 1600×900 so Retina / 2K hosts fall back to JPEG without
    // looking soft. Larger frames eat more bandwidth, but the Flow controller
    // dials quality down per acknowledgement when the link is slow.
    let scale = (1920.0 / captured.width() as f64)
        .min(1200.0 / captured.height() as f64)
        .min(1.0);
    let width = (f64::from(captured.width()) * scale).round().max(1.0) as u32;
    let height = (f64::from(captured.height()) * scale).round().max(1.0) as u32;
    let thumbnail = capture_image::DynamicImage::ImageRgba8(capture_image::imageops::thumbnail(
        captured, width, height,
    ))
    .to_rgb8();
    let mut jpeg = Vec::new();
    capture_image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality.clamp(25, 90))
        .encode_image(&thumbnail)
        .ok()?;
    Some(jpeg)
}

/// Decides how much to send from how fast frames are acknowledged.
struct Flow {
    waiting: VecDeque<(u32, Instant)>,
    fastest: Option<Duration>,
    target: u32,
    current: u32,
    adjusted: Instant,
    slow: bool,
    consecutive_stalls: u32,
}

impl Flow {
    const MINIMUM: u32 = 1_000_000;
    const START: u32 = 10_000_000;

    fn new() -> Self {
        Self {
            waiting: VecDeque::new(),
            fastest: None,
            target: Self::START,
            current: Self::START,
            adjusted: Instant::now(),
            slow: false,
            consecutive_stalls: 0,
        }
    }

    fn set_target(&mut self, target: u32) {
        self.target = target;
        self.current = self.current.min(target);
    }

    fn sent(&mut self, sequence: u32) {
        self.waiting.push_back((sequence, Instant::now()));
    }

    /// A missing acknowledgement must not stop the stream forever.
    fn recover_stalled(&mut self) -> bool {
        if self
            .waiting
            .front()
            .is_some_and(|(_, sent)| sent.elapsed() >= Duration::from_secs(3))
        {
            self.waiting.clear();
            self.fastest = None;
            self.current = (self.current / 2).max(Self::MINIMUM);
            self.adjusted = Instant::now();
            self.slow = false;
            self.consecutive_stalls += 1;
            return true;
        }
        false
    }

    fn acknowledged(&mut self, sequence: u32) {
        let Some(index) = self.waiting.iter().position(|(s, _)| *s == sequence) else {
            return;
        };
        let delay = self.waiting[index].1.elapsed();
        self.waiting.drain(..=index);
        self.consecutive_stalls = 0;
        // Drifts upwards, so that a route that became longer is accepted.
        let fastest = self
            .fastest
            .map_or(delay, |f| (f + Duration::from_micros(50)).min(delay));
        self.fastest = Some(fastest);
        self.slow |= delay > fastest * 2 + Duration::from_millis(50);
    }

    /// The bitrate to use for the next frame, or `None` to skip it.
    fn bitrate(&mut self) -> Option<u32> {
        let allowed = match self.fastest {
            Some(fastest) => fastest * 2 + Duration::from_millis(100),
            None => Duration::from_millis(800),
        };
        let blocked = self
            .waiting
            .front()
            .is_some_and(|(_, sent)| sent.elapsed() > allowed);
        let since = self.adjusted.elapsed();
        if (blocked || self.slow) && since > Duration::from_millis(400) {
            self.current = (self.current / 4 * 3).max(Self::MINIMUM);
            self.adjusted = Instant::now();
            self.slow = false;
        } else if since > Duration::from_secs(1) {
            self.current = (self.current / 5 * 6).min(self.target);
            self.adjusted = Instant::now();
        }
        (!blocked).then_some(self.current)
    }
}

/// Injects the viewer's input, for the one session that was allowed to.
pub struct HostInput {
    allowed: Option<String>,
    enigo: Option<Enigo>,
    #[cfg(target_os = "linux")]
    wayland: Option<wayland::WaylandInput>,
    keys: HashSet<u16>,
    buttons: HashSet<MouseButton>,
}

impl HostInput {
    fn new() -> Self {
        // enigo 0.6's X11 backend panics when it cannot reach an X server
        // (notably on Wayland sessions with no XWayland). Catch that so the
        // host still runs; input then falls back to ydotool/wtype on Wayland.
        #[cfg(target_os = "linux")]
        let enigo = if wayland::is_wayland() {
            None
        } else {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Enigo::new(&Settings::default()).ok()
            }))
            .unwrap_or(None)
        };
        #[cfg(not(target_os = "linux"))]
        let enigo = Enigo::new(&Settings::default()).ok();
        Self {
            allowed: None,
            enigo,
            #[cfg(target_os = "linux")]
            wayland: wayland::is_wayland()
                .then(wayland::WaylandInput::try_new)
                .flatten(),
            keys: HashSet::new(),
            buttons: HashSet::new(),
        }
    }

    pub fn allow(&mut self, session: &str) {
        self.allowed = Some(session.to_owned());
    }

    pub fn available(&self) -> bool {
        if self.enigo.is_some() {
            return true;
        }
        #[cfg(target_os = "linux")]
        {
            return self.wayland.is_some();
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// Retry enigo creation. macOS's Enigo::new fails until the user grants
    /// Accessibility permission; the host boots before that happens, so we
    /// re-attempt lazily when a controller actually wants to connect.
    pub fn ensure_ready(&mut self) {
        if self.enigo.is_some() {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            if wayland::is_wayland() {
                self.wayland = wayland::WaylandInput::try_new();
                return;
            }
            self.enigo = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Enigo::new(&Settings::default()).ok()
            }))
            .unwrap_or(None);
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.enigo = Enigo::new(&Settings::default()).ok();
        }
    }

    /// Withdraws permission and lets go of everything still held down.
    pub fn revoke(&mut self) {
        self.allowed = None;
        for key in std::mem::take(&mut self.keys) {
            self.key(key, Direction::Release);
        }
        for button in std::mem::take(&mut self.buttons) {
            self.button(button, Direction::Release);
        }
    }

    fn key(&mut self, key: u16, direction: Direction) {
        if let Some(enigo) = &mut self.enigo {
            #[cfg(windows)]
            let _ = enigo.key(Key::Other(key as u32), direction);
            #[cfg(unix)]
            {
                let code = if cfg!(target_os = "macos") {
                    keycodes::macos(key)
                } else {
                    keycodes::x11(key)
                };
                if let Some(code) = code {
                    let _ = enigo.raw(code, direction);
                }
            }
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(wl) = &self.wayland {
            if let Some(code) = keycodes::evdev(key) {
                wl.key(u32::from(code), matches!(direction, Direction::Press));
            }
        }
    }

    fn button(&mut self, button: MouseButton, direction: Direction) {
        let enigo_button = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
        };
        if let Some(enigo) = &mut self.enigo {
            let _ = enigo.button(enigo_button, direction);
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(wl) = &self.wayland {
            let code = match button {
                MouseButton::Left => 1,
                MouseButton::Right => 2,
                MouseButton::Middle => 3,
            };
            wl.button(code, matches!(direction, Direction::Press));
        }
    }

    fn apply(&mut self, session: &str, action: InputAction) {
        if self.allowed.as_deref() != Some(session) {
            return;
        }
        // At a secure desktop (Winlogon / Screen-saver), forward the event
        // over a persistent TCP loopback to the SYSTEM service-helper. Its
        // thread is attached to the current input desktop and injects via
        // enigo, so keystrokes reach the credential-provider UI.
        #[cfg(windows)]
        if !remotedesk::session::screen_available() && forward_to_helper(&action) {
            return;
        }
        match action {
            InputAction::PointerMove { x, y } => {
                if let Some(enigo) = &mut self.enigo {
                    let _ = enigo.move_mouse(x as i32, y as i32, Coordinate::Abs);
                } else {
                    #[cfg(target_os = "linux")]
                    if let Some(wl) = &self.wayland {
                        wl.move_mouse(x as i32, y as i32);
                    }
                }
            }
            InputAction::MouseButton { button, pressed } => {
                if pressed && self.buttons.insert(button) {
                    self.button(button, Direction::Press);
                } else if !pressed && self.buttons.remove(&button) {
                    self.button(button, Direction::Release);
                }
            }
            InputAction::Scroll {
                horizontal,
                vertical,
            } => {
                if let Some(enigo) = &mut self.enigo {
                    if vertical != 0 {
                        let _ = enigo.scroll(vertical, Axis::Vertical);
                    }
                    if horizontal != 0 {
                        let _ = enigo.scroll(horizontal, Axis::Horizontal);
                    }
                } else {
                    #[cfg(target_os = "linux")]
                    if let Some(wl) = &self.wayland {
                        wl.scroll(vertical, false);
                        wl.scroll(horizontal, true);
                    }
                }
            }
            InputAction::Key {
                virtual_key,
                pressed,
            } => {
                if pressed {
                    // Arrives repeatedly while the key is held.
                    self.keys.insert(virtual_key);
                    self.key(virtual_key, Direction::Press);
                } else if self.keys.remove(&virtual_key) {
                    self.key(virtual_key, Direction::Release);
                }
            }
            InputAction::Text { value } => {
                if let Some(enigo) = &mut self.enigo {
                    let _ = enigo.text(&value);
                } else {
                    #[cfg(target_os = "linux")]
                    if let Some(wl) = &self.wayland {
                        wl.text(&value);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Viewer

#[derive(Default)]
pub struct RemoteScreen {
    /// Size of the remote desktop; zero until the first picture.
    pub desktop: (u32, u32),
    /// Size of the pictures that arrive, which may be smaller.
    pub size: (usize, usize),
    /// New since the interface last looked.
    picture: Option<Picture>,
    pub jpeg: Option<ColorImage>,
    /// Whether the latest picture came as video.
    pub video: bool,
    pub shape: Option<CursorShape>,
    /// `None` until the host reported it; inside, `None` means hidden.
    pub cursor: Option<Option<(i32, i32)>>,
    /// The host is at its lock screen or an administrator prompt.
    pub blocked: bool,
    /// How the host says it sends its screen.
    pub note: String,
    arrivals: VecDeque<Instant>,
}

impl RemoteScreen {
    fn arrived(&mut self) {
        self.arrivals.push_back(Instant::now());
        self.frames_per_second();
    }

    pub fn frames_per_second(&mut self) -> usize {
        while self
            .arrivals
            .front()
            .is_some_and(|t| t.elapsed() > Duration::from_secs(1))
        {
            self.arrivals.pop_front();
        }
        self.arrivals.len()
    }
}

#[derive(Default)]
pub struct ViewerMedia {
    pub screen: Mutex<RemoteScreen>,
    pub thumbnail: Mutex<Option<Vec<u8>>>,
    /// Bytes that arrived.
    pub received: AtomicU64,
    /// Set once this computer is known to decode video.
    pub can_decode: AtomicBool,
    pub audio: Mutex<Option<AudioPlayer>>,
    pub audio_muted: AtomicBool,
    pub recorder: Mutex<Option<ScreenRecorder>>,
    pub recording_error: Mutex<Option<String>>,
}

impl ViewerMedia {
    pub fn set_audio_muted(&self, muted: bool) {
        self.audio_muted.store(muted, Ordering::Relaxed);
        if let Some(player) = lock(&self.audio).as_ref() {
            player.set_muted(muted);
        }
    }

    pub fn is_recording(&self) -> bool {
        lock(&self.recorder).is_some()
    }

    pub fn start_recording(
        &self,
        fallback_dir: Option<&std::path::Path>,
    ) -> anyhow::Result<std::path::PathBuf> {
        let screen = lock(&self.screen);
        let (w, h) = if screen.size.0 >= 2 && screen.size.1 >= 2 {
            screen.size
        } else if screen.desktop.0 >= 2 && screen.desktop.1 >= 2 {
            (screen.desktop.0 as usize, screen.desktop.1 as usize)
        } else {
            (1280, 720)
        };
        drop(screen);
        let path = default_recording_path(fallback_dir)?;
        let rec = ScreenRecorder::start(path.clone(), w, h)?;
        *lock(&self.recording_error) = None;
        *lock(&self.recorder) = Some(rec);
        Ok(path)
    }

    pub fn stop_recording(&self) -> Option<anyhow::Result<std::path::PathBuf>> {
        lock(&self.recorder).take().map(|rec| rec.finish())
    }
    pub fn attach(
        self: &Arc<Self>,
        client: ClientHandle,
        crypto: SharedCrypto,
        share: Arc<Share>,
        ctx: egui::Context,
    ) -> AppClient {
        let this = self.clone();
        let repaint = ctx.clone();
        attach(client, ctx, move |outbound| {
            let mut decoder = match Decoder::new() {
                Ok(decoder) => Some(decoder),
                Err(error) => {
                    tracing::warn!("no video decoder: {error:#}");
                    None
                }
            };
            this.can_decode.store(decoder.is_some(), Ordering::Relaxed);
            let mut spare = Picture::default();
            let mut last_thumbnail: Option<Instant> = None;
            // Frames until the first picture, after which nothing is counted.
            let mut undecoded = Some(0);
            move |session: &str, packet: &[u8]| {
                this.received
                    .fetch_add(packet.len() as u64, Ordering::Relaxed);
                let opened = lock(&crypto).get_mut(session)?.open_bytes(session, packet);
                let message = match opened {
                    Ok(message) if message.first() != Some(&b'{') => message,
                    Ok(json) => match serde_json::from_slice(&json) {
                        Ok(SecurePayload::Frame {
                            width,
                            height,
                            jpeg_base64,
                        }) => {
                            let picture = this.show_jpeg((width, height), &jpeg_base64);
                            let sequence = JPEG_SEQUENCE;
                            let ack = SecurePayload::FrameAck { sequence };
                            send_payload(&crypto, &outbound, session, &ack);
                            if !lock(&this.screen).blocked
                                && last_thumbnail
                                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
                            {
                                if let Some(jpeg) = picture
                                    .map(image::DynamicImage::ImageRgba8)
                                    .and_then(|image| {
                                        encode_thumbnail(image.thumbnail(320, 180).to_rgb8())
                                    })
                                {
                                    *lock(&this.thumbnail) = Some(jpeg);
                                    last_thumbnail = Some(Instant::now());
                                }
                            }
                            repaint.request_repaint();
                            return None;
                        }
                        payload => {
                            return Some(AppEvent::Payload(session.to_owned(), payload.ok()));
                        }
                    },
                    Err(_) => return Some(AppEvent::Payload(session.to_owned(), None)),
                };
                if message
                    .first()
                    .is_some_and(|kind| *kind >= share::FIRST_KIND)
                {
                    if let Some(name) = share::parse_hello(&message) {
                        return Some(AppEvent::Hello(session.to_owned(), name));
                    }
                    if let Some(about) = share::parse_about(&message) {
                        return Some(AppEvent::About(session.to_owned(), about));
                    }
                    if let Some(jpeg) = share::parse_wallpaper(&message) {
                        return Some(AppEvent::Wallpaper(session.to_owned(), jpeg));
                    }
                    if let Some(note) = share::parse_note(&message) {
                        lock(&this.screen).note = note;
                        repaint.request_repaint();
                        return None;
                    }
                    share.receive(session, &message);
                    return None;
                }
                match MediaMessage::parse(&message)? {
                    MediaMessage::Video {
                        sequence,
                        desktop,
                        size,
                        data,
                    } => {
                        let size = (size.0 as usize, size.1 as usize);
                        let decoded = match &mut decoder {
                            Some(decoder) => decoder.decode(data, size, &mut spare),
                            None => Err(anyhow::anyhow!("no decoder")),
                        };
                        match decoded {
                            Ok(true) => {
                                undecoded = None;
                                let mut screen = lock(&this.screen);
                                if !screen.blocked
                                    && last_thumbnail
                                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
                                {
                                    if let Some(jpeg) = picture_thumbnail(&spare) {
                                        *lock(&this.thumbnail) = Some(jpeg);
                                        last_thumbnail = Some(Instant::now());
                                    }
                                }
                                screen.desktop = desktop;
                                screen.size = size;
                                screen.jpeg = None;
                                screen.video = true;
                                screen.arrived();
                                if let Some(rec) = lock(&this.recorder).as_mut()
                                    && let Err(err) =
                                        rec.write_nv12(size.0, size.1, &spare.luma, &spare.chroma)
                                {
                                    *lock(&this.recording_error) = Some(format!("{err:#}"));
                                    *lock(&this.recorder) = None;
                                }
                                // Reuses the buffers of a picture never shown.
                                let full = std::mem::take(&mut spare);
                                spare = screen.picture.replace(full).unwrap_or_default();
                            }
                            Ok(false) => {}
                            Err(error) => {
                                tracing::warn!("video decoding restarts: {error:#}");
                                decoder = Decoder::new().ok();
                                let request = SecurePayload::KeyframeRequest;
                                send_payload(&crypto, &outbound, session, &request);
                            }
                        }
                        if let Some(frames) = &mut undecoded {
                            *frames += 1;
                            if *frames == 10 {
                                send(&crypto, &outbound, session, &[share::NO_PICTURE]);
                            }
                        }
                        let ack = SecurePayload::FrameAck { sequence };
                        send_payload(&crypto, &outbound, session, &ack);
                    }
                    MediaMessage::Cursor(position) => {
                        lock(&this.screen).cursor = Some(position);
                    }
                    MediaMessage::CursorShape(shape) => {
                        lock(&this.screen).shape = Some(shape);
                    }
                    MediaMessage::Blocked(blocked) => {
                        lock(&this.screen).blocked = blocked;
                    }
                    MediaMessage::Audio {
                        sample_rate,
                        channels,
                        pcm,
                    } => {
                        if !this.audio_muted.load(Ordering::Relaxed) {
                            let mut slot = lock(&this.audio);
                            if slot.is_none() {
                                match AudioPlayer::start() {
                                    Ok(player) => *slot = Some(player),
                                    Err(err) => {
                                        tracing::warn!("audio playback unavailable: {err:#}");
                                    }
                                }
                            }
                            if let Some(player) = slot.as_ref() {
                                player.push_pcm_bytes(sample_rate, channels, pcm);
                            }
                        }
                        return None;
                    }
                }
                repaint.request_repaint();
                None
            }
        })
    }

    fn show_jpeg(&self, desktop: (u32, u32), jpeg_base64: &str) -> Option<image::RgbaImage> {
        let jpeg = STANDARD.decode(jpeg_base64).ok()?;
        let rgba = image::load_from_memory(&jpeg).ok()?.into_rgba8();
        {
            let size = [rgba.width() as usize, rgba.height() as usize];
            let mut screen = lock(&self.screen);
            screen.desktop = desktop;
            screen.size = (size[0], size[1]);
            screen.jpeg = Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
            screen.video = false;
            screen.arrived();
        }
        if let Some(rec) = lock(&self.recorder).as_mut() {
            let (w, h, luma, chroma) =
                rgba_to_nv12(rgba.width() as usize, rgba.height() as usize, rgba.as_raw());
            if let Err(err) = rec.write_nv12(w, h, &luma, &chroma) {
                *lock(&self.recording_error) = Some(format!("{err:#}"));
                *lock(&self.recorder) = None;
            }
        }
        Some(rgba)
    }
}

fn encode_thumbnail(image: image::RgbImage) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 70)
        .encode_image(&image)
        .ok()?;
    Some(bytes)
}

fn picture_thumbnail(picture: &Picture) -> Option<Vec<u8>> {
    let (width, height) = (picture.width, picture.height);
    if width < 2
        || height < 2
        || picture.luma.len() < width * height
        || picture.chroma.len() < width * height / 2
    {
        return None;
    }
    let scale = (320.0 / width as f32).min(180.0 / height as f32).min(1.0);
    let (w, h) = (
        (width as f32 * scale).max(1.0) as u32,
        (height as f32 * scale).max(1.0) as u32,
    );
    let mut image = image::RgbImage::new(w, h);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let sx = x as usize * width / w as usize;
        let sy = y as usize * height / h as usize;
        let chroma = (sy / 2) * width + (sx / 2) * 2;
        let yy = (picture.luma[sy * width + sx] as f32 - 16.0) * (255.0 / 219.0);
        let u = picture.chroma[chroma] as f32 - 128.0;
        let v = picture.chroma[chroma + 1] as f32 - 128.0;
        *pixel = image::Rgb([
            (yy + 1.596 * v).clamp(0.0, 255.0) as u8,
            (yy - 0.392 * u - 0.813 * v).clamp(0.0, 255.0) as u8,
            (yy + 2.017 * u).clamp(0.0, 255.0) as u8,
        ]);
    }
    encode_thumbnail(image)
}

/// Draws NV12 pictures with a shader, so the CPU never converts colors.
#[derive(Default)]
pub struct VideoPainter {
    gl: Mutex<Option<GlVideo>>,
}

struct GlVideo {
    program: glow::Program,
    vertices: glow::VertexArray,
    textures: [glow::Texture; 2],
    size: (usize, usize),
}

const VERTEX_SHADER: &str = "#version 330
out vec2 at;
void main() {
    at = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    gl_Position = vec4(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
}";

// BT.709 studio range, matching video::Converter.
const FRAGMENT_SHADER: &str = "#version 330
in vec2 at;
out vec4 color;
uniform sampler2D luma;
uniform sampler2D chroma;
void main() {
    float y = (texture(luma, at).r - 16.0 / 255.0) * 255.0 / 219.0;
    vec2 c = (texture(chroma, at).rg - 128.0 / 255.0) * 255.0 / 224.0;
    color = vec4(
        y + 1.5748 * c.y,
        y - 0.1873 * c.x - 0.4681 * c.y,
        y + 1.8556 * c.x,
        1.0);
}";

impl VideoPainter {
    pub fn shape(self: &Arc<Self>, media: &Arc<ViewerMedia>, rect: egui::Rect) -> egui::Shape {
        let (this, media) = (self.clone(), media.clone());
        let paint = move |_: egui::PaintCallbackInfo, painter: &egui_glow::Painter| {
            let picture = lock(&media.screen).picture.take();
            let mut gl = lock(&this.gl);
            if gl.is_none() {
                match GlVideo::new(painter.gl()) {
                    Ok(new) => *gl = Some(new),
                    Err(error) => {
                        tracing::error!("video shader: {error}");
                        return;
                    }
                }
            }
            if let Some(video) = gl.as_mut() {
                video.paint(painter.gl(), picture.as_ref());
            }
        };
        egui::Shape::Callback(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(paint)),
        })
    }

    /// Prevents the last picture of one session from showing in the next.
    pub fn clear(&self) {
        if let Some(video) = lock(&self.gl).as_mut() {
            video.size = (0, 0);
        }
    }
}

impl GlVideo {
    fn new(gl: &glow::Context) -> Result<Self, String> {
        use glow::HasContext as _;
        unsafe {
            let program = gl.create_program()?;
            for (kind, source) in [
                (glow::VERTEX_SHADER, VERTEX_SHADER),
                (glow::FRAGMENT_SHADER, FRAGMENT_SHADER),
            ] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            let textures = [gl.create_texture()?, gl.create_texture()?];
            for texture in textures {
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                for (name, value) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
                }
            }
            Ok(Self {
                program,
                vertices: gl.create_vertex_array()?,
                textures,
                size: (0, 0),
            })
        }
    }

    fn paint(&mut self, gl: &glow::Context, picture: Option<&Picture>) {
        use glow::HasContext as _;
        unsafe {
            if let Some(picture) = picture {
                let size = (picture.width, picture.height);
                let planes = [
                    (&picture.luma, 1, glow::R8, glow::RED),
                    (&picture.chroma, 2, glow::RG8, glow::RG),
                ];
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                for (texture, (data, divide, internal, format)) in self.textures.iter().zip(planes)
                {
                    let (width, height) = ((size.0 / divide) as i32, (size.1 / divide) as i32);
                    gl.bind_texture(glow::TEXTURE_2D, Some(*texture));
                    if self.size == size {
                        gl.tex_sub_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            0,
                            0,
                            width,
                            height,
                            format,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::Slice(Some(data)),
                        );
                    } else {
                        gl.tex_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            internal as i32,
                            width,
                            height,
                            0,
                            format,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::Slice(Some(data)),
                        );
                    }
                }
                self.size = size;
            }
            if self.size == (0, 0) {
                return;
            }
            gl.use_program(Some(self.program));
            gl.disable(glow::BLEND);
            for (unit, name) in ["luma", "chroma"].into_iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.textures[unit]));
                let location = gl.get_uniform_location(self.program, name);
                gl.uniform_1_i32(location.as_ref(), unit as i32);
            }
            gl.active_texture(glow::TEXTURE0);
            gl.bind_vertex_array(Some(self.vertices));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_acknowledgement_recovers_and_late_ack_is_ignored() {
        let mut flow = Flow::new();
        flow.sent(1);
        flow.waiting[0].1 -= Duration::from_secs(4);
        assert!(flow.recover_stalled());
        assert_eq!(flow.bitrate(), Some(Flow::START / 2));
        flow.sent(2);
        flow.acknowledged(1);
        assert_eq!(flow.waiting.len(), 1);
        flow.acknowledged(2);
        assert!(flow.waiting.is_empty());
        assert!(!flow.recover_stalled());
    }

    #[test]
    fn host_processes_authenticated_input_without_a_ui_frame() {
        use remotedesk::crypto::SecureChannel;
        let session = "background-session";
        let crypto = SharedCrypto::default();
        lock(&crypto).insert(
            session.to_owned(),
            SecureChannel::from_shared_secret(b"test secret", session, true).unwrap(),
        );
        let host = HostMedia::new(
            crypto,
            Share::new(false),
            VideoSettings {
                max_height: 1080,
                fps: 30,
            },
            55,
        );
        {
            let mut input = lock(&host.input);
            input.enigo = None;
            #[cfg(target_os = "linux")]
            {
                input.wayland = None;
            }
            input.allow(session);
        }
        let mut controller =
            SecureChannel::from_shared_secret(b"test secret", session, false).unwrap();
        let input = SecurePayload::Input(InputAction::Key {
            virtual_key: 0x41,
            pressed: true,
        });
        let packet = controller
            .seal_bytes(session, &serde_json::to_vec(&input).unwrap())
            .unwrap();
        assert!(host.receive(session, &packet).is_none());
        assert!(lock(&host.input).keys.contains(&0x41));
    }

    #[test]
    fn repeated_stalls_trigger_fallback_and_progress_resets_count() {
        let mut flow = Flow::new();
        for sequence in 1..=2 {
            flow.sent(sequence);
            flow.waiting[0].1 -= Duration::from_secs(4);
            assert!(flow.recover_stalled());
        }
        assert_eq!(flow.consecutive_stalls, 2);
        flow.sent(3);
        flow.acknowledged(3);
        assert_eq!(flow.consecutive_stalls, 0);
    }

    #[test]
    fn flow_skips_frames_and_lowers_the_bitrate_when_acks_stop() {
        let mut flow = Flow::new();
        flow.set_target(20_000_000);
        flow.sent(1);
        flow.acknowledged(1);
        assert_eq!(flow.bitrate(), Some(Flow::START));

        flow.sent(2);
        flow.waiting[0].1 -= Duration::from_secs(1);
        flow.adjusted -= Duration::from_millis(500);
        assert_eq!(flow.bitrate(), None);
        assert_eq!(flow.current, Flow::START / 4 * 3);

        // Frames flow again at the lower rate, then it climbs to the target.
        flow.acknowledged(2);
        flow.slow = false;
        assert_eq!(flow.bitrate(), Some(Flow::START / 4 * 3));
        for _ in 0..20 {
            flow.adjusted -= Duration::from_secs(2);
            flow.bitrate();
        }
        assert_eq!(flow.current, 20_000_000);
    }

    #[test]
    fn plain_pictures_wait_for_a_slow_connection() {
        let ago = |ms| Instant::now() - Duration::from_millis(ms);
        let mut stream = JpegStream::new(55);
        assert!(stream.due(None));
        // A viewer that never acknowledges gets a few per second.
        stream.sent = Some(ago(100));
        assert!(!stream.due(None));
        stream.sent = Some(ago(300));
        assert!(stream.due(None));
        // The others get the next one when the last one arrived.
        stream.sent = Some(ago(2000));
        assert!(!stream.due(Some(ago(2500))));
        assert!(stream.due(Some(ago(1000))));
        assert_eq!(stream.quality, 45);
        for _ in 0..5 {
            stream.sent = Some(ago(100));
            assert!(stream.due(Some(ago(50))));
        }
        assert_eq!(stream.quality, 55);
    }

    #[test]
    fn input_needs_permission_for_that_exact_session() {
        let mut input = HostInput::new();
        input.enigo = None; // never touch the real desktop
        #[cfg(target_os = "linux")]
        {
            input.wayland = None;
        }
        let press = || InputAction::Key {
            virtual_key: 0x41,
            pressed: true,
        };
        input.apply("session", press());
        assert!(input.keys.is_empty());
        input.allow("session");
        input.apply("intruder", press());
        assert!(input.keys.is_empty());
        input.apply("session", press());
        assert!(input.keys.contains(&0x41));
        input.revoke();
        assert!(input.keys.is_empty());
        input.apply("session", press());
        assert!(input.keys.is_empty());
    }

    #[test]
    fn jpeg_portable_frame_round_trip() {
        let pixels =
            capture_image::RgbaImage::from_pixel(160, 90, capture_image::Rgba([220, 40, 35, 255]));
        let jpeg = encode_jpeg(&pixels, 75).unwrap();
        let viewer = ViewerMedia::default();
        let decoded = viewer.show_jpeg((160, 90), &STANDARD.encode(jpeg)).unwrap();
        assert_eq!(decoded.dimensions(), (160, 90));
        let screen = lock(&viewer.screen);
        assert_eq!(screen.desktop, (160, 90));
        assert_eq!(screen.size, (160, 90));
        let pixel = screen.jpeg.as_ref().unwrap().pixels[0];
        assert!(pixel.r() > 190 && pixel.b() < 60);
    }

    #[test]
    #[ignore = "requires an accessible desktop"]
    fn jpeg_desktop_smoke() {
        let (width, height, jpeg) = capture_jpeg(70).expect("capture a desktop");
        let viewer = ViewerMedia::default();
        viewer.show_jpeg((width, height), &STANDARD.encode(jpeg)).unwrap();
        let screen = lock(&viewer.screen);
        assert_eq!(screen.desktop, (width, height));
        assert!(
            screen
                .jpeg
                .as_ref()
                .is_some_and(|image| !image.pixels.is_empty())
        );
        #[cfg(target_os = "linux")]
        if std::env::var_os("OPEN_MYDESK_TEST_POINTER").is_some() {
            let mut input = HostInput::new();
            input.allow("test");
            input.apply("test", InputAction::PointerMove { x: 31, y: 27 });
            let device = input.enigo.as_ref().expect("X11 input device");
            let deadline = Instant::now() + Duration::from_secs(2);
            while device.location().unwrap() != (31, 27) {
                assert!(Instant::now() < deadline, "pointer did not move");
                thread::sleep(Duration::from_millis(20));
            }
            input.revoke();
        }
    }

    /// The whole path on this computer's real screen: capture, encode, encrypt,
    /// P2P, decrypt, decode, acknowledge.
    /// cargo test --release --bin open-mydesk media_path -- --ignored --nocapture
    #[test]
    #[ignore = "needs a desktop and a graphics card"]
    fn media_path_from_screen_to_decoded_picture() {
        use remotedesk::{
            client, crypto::SecureChannel, protocol::ClientMessage, protocol::ServerMessage,
        };
        fn wait<T>(client: &AppClient, pick: impl Fn(AppEvent) -> Option<T>) -> T {
            let limit = Instant::now() + Duration::from_secs(20);
            loop {
                let left = limit.saturating_duration_since(Instant::now());
                let event = client.events.recv_timeout(left).expect("event in time");
                if let Some(found) = pick(event) {
                    return found;
                }
            }
        }
        let setting = |name: &str, default: u32| {
            let value = std::env::var(name).ok().and_then(|v| v.parse().ok());
            value.unwrap_or(default)
        };
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);
        let data = std::env::temp_dir().join(format!("remotedesk-{}", uuid::Uuid::new_v4()));
        thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(remotedesk::relay::run_server(address, data, None))
        });
        let url = format!("ws://{address}");
        let ctx = egui::Context::default();
        let settings = VideoSettings {
            max_height: setting("HEIGHT", 1080),
            fps: setting("FPS", 60),
        };
        let host_crypto = SharedCrypto::default();
        let media = HostMedia::new(host_crypto.clone(), Share::new(true), settings, 55);
        let host = media.attach(client::spawn_host(url.clone(), None, None), ctx.clone());
        let id = wait(&host, |e| match e {
            AppEvent::Net(NetEvent::Server(ServerMessage::Registered { device_id, .. })) => {
                Some(device_id)
            }
            _ => None,
        });
        let viewer_crypto = SharedCrypto::default();
        let screen = Arc::new(ViewerMedia::default());
        let controller = client::spawn_controller(true, Some(url), id, "test".into(), false);
        let viewer = screen.attach(controller, viewer_crypto.clone(), Share::new(true), ctx);
        let session = wait(&host, |e| match e {
            AppEvent::Net(NetEvent::Server(ServerMessage::SessionOffer { session_id, .. })) => {
                Some(session_id)
            }
            _ => None,
        });
        let accept = ClientMessage::Respond {
            session_id: session.clone(),
            accepted: true,
            allow_control: false,
            reason: None,
        };
        host.outbound.send(Outbound::Control(accept)).unwrap();
        for client in [&host, &viewer] {
            wait(client, |e| {
                matches!(e, AppEvent::Net(NetEvent::DirectConnected(_))).then_some(())
            });
        }
        for (crypto, is_host) in [(&host_crypto, true), (&viewer_crypto, false)] {
            let channel = SecureChannel::from_shared_secret(b"secret", &session, is_host).unwrap();
            lock(crypto).insert(session.clone(), channel);
        }
        assert!(screen.can_decode.load(Ordering::Relaxed));
        let ready = SecurePayload::VideoReady;
        assert!(send_payload(
            &viewer_crypto,
            &viewer.outbound,
            &session,
            &ready
        ));
        *lock(&media.outbound) = Some(host.outbound.clone());
        *lock(&media.session) = Some(session);
        media.start_capture();
        for _ in 0..5 {
            thread::sleep(Duration::from_secs(1));
            let mut shown = lock(&screen.screen);
            let fps = shown.frames_per_second();
            let flow = lock(&media.flow);
            println!(
                "{:?} {} frames/s, fastest round trip {:.1?}, {} waiting, {:.1} Mbit/s allowed",
                shown.size,
                fps,
                flow.fastest.unwrap_or_default(),
                flow.waiting.len(),
                flow.current as f64 / 1e6,
            );
        }
        let shown = lock(&screen.screen);
        assert!(shown.video && shown.picture.is_some() && shown.shape.is_some());
        media.shutdown.store(true, Ordering::Relaxed);
    }
}
