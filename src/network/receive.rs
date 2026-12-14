//! Receiving files over the local network, with no coordination server.
//!
//! The computer opens a short-lived HTTPS endpoint and shows a QR code; a phone
//! (or any second device) on the same network scans it and uploads files. The
//! QR carries the address, a token and the certificate fingerprint. The sender
//! pins the certificate and separately supplies the code shown on the receiver.
//! The endpoint only runs while the "receive files" screen
//! is open, and the token stops working once the receiver is dropped.
//!
//! This is the LAN half of the file-transfer feature (see `docs/FILE-TRANSFER`);
//! the cross-network half rides the encrypted P2P session instead and saves with
//! [`crate::share::save_into`].
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    thread::{self, JoinHandle},
};

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    routing::{get, post},
};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::share::{safe_path, unique_path};

/// The port tried first; falls back to any free port when it is taken.
pub const DEFAULT_PORT: u16 = 21120;
const PROTOCOL: u32 = 1;
/// Read from the socket in these pieces, so a big file never fills memory.
const CHUNK: usize = 256 * 1024;

/// Caps on what one receive session will accept.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: 20 * 1024 * 1024 * 1024,
            max_total_bytes: 50 * 1024 * 1024 * 1024,
            max_files: 5000,
        }
    }
}

/// A file that finished arriving.
#[derive(Debug, Clone)]
pub struct Received {
    pub name: String,
    pub bytes: u64,
    pub path: PathBuf,
}

/// What the interface reads to show progress; shared with the server threads.
#[derive(Default)]
pub struct Shared {
    /// The file now arriving: name, bytes so far, and its total if known.
    pub current: Option<(String, u64, Option<u64>)>,
    pub done: Vec<Received>,
    pub total_bytes: u64,
    pub count: usize,
    pub last_error: Option<String>,
}

#[derive(Clone)]
struct Endpoint {
    dir: PathBuf,
    name: String,
    token: String,
    code: String,
    failures: Arc<Mutex<usize>>,
    limits: Limits,
    shared: Arc<Mutex<Shared>>,
}

/// A running receive endpoint. Dropping it shuts the endpoint down and makes the
/// token stop working.
pub struct Receiver {
    handle: axum_server::Handle<SocketAddr>,
    thread: Option<JoinHandle<()>>,
    pub port: u16,
    pub token: String,
    pub code: String,
    /// SHA-256 of the TLS certificate, as lowercase hex, for the QR's `fp`.
    pub fingerprint: String,
    /// The best guess at this computer's address on the local network.
    pub host: Option<Ipv4Addr>,
    pub name: String,
    pub shared: Arc<Mutex<Shared>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Receiver {
    /// Opens the endpoint. `dir` is where files land, `name` is shown to the
    /// phone so a person can tell they are sending to the right computer.
    pub fn start(dir: PathBuf, name: String, limits: Limits) -> Result<Self> {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create {}", dir.display()))?;

        let identity = rcgen::generate_simple_self_signed(vec!["open-mydesk.invalid".into()])
            .context("generate receive certificate")?;
        let certificate = identity.cert.der().to_vec();
        let key = identity.signing_key.serialize_der();
        let fingerprint = hex(&Sha256::digest(&certificate));
        let token = uuid::Uuid::new_v4().simple().to_string();
        let code = one_time_code();

        // Learn the port here so the QR can carry it, then hand the socket over.
        let listener = std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT))
            .or_else(|_| std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)))
            .context("open a port for receiving")?;
        let port = listener.local_addr()?.port();

        let shared = Arc::new(Mutex::new(Shared::default()));
        let context = Endpoint {
            dir,
            name: name.clone(),
            token: token.clone(),
            code: code.clone(),
            failures: Arc::new(Mutex::new(0)),
            limits,
            shared: shared.clone(),
        };
        let handle = axum_server::Handle::<SocketAddr>::new();
        let server_handle = handle.clone();
        let thread = thread::Builder::new()
            .name("open-mydesk-receive".to_owned())
            .spawn(move || serve(listener, certificate, key, context, server_handle))
            .context("start receive thread")?;

        Ok(Self {
            handle,
            thread: Some(thread),
            port,
            token,
            code,
            fingerprint,
            host: local_ipv4(),
            name,
            shared,
        })
    }

    /// The `openmydesk://` URI to put in the QR code for the local-network mode.
    pub fn qr(&self) -> String {
        let host = self
            .host
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "0.0.0.0".to_owned());
        format!(
            "openmydesk://transfer?v=1&mode=lan&host={host}&port={port}&token={token}&fp=sha256:{fp}&name={name}",
            port = self.port,
            token = self.token,
            fp = self.fingerprint,
            name = encode(&self.name),
        )
    }

    /// A combined URI for apps that can try LAN first and fall back to P2P.
    pub fn combined_qr(&self, signal: &str, device_id: &str) -> String {
        let host = self
            .host
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "0.0.0.0".to_owned());
        format!(
            "openmydesk://transfer?v=1&name={name}&lan.host={host}&lan.port={port}&lan.token={token}&lan.fp={fp}&p2p.signal={signal}&p2p.id={id}",
            name = encode(&self.name),
            port = self.port,
            token = encode(&self.token),
            fp = encode(&format!("sha256:{}", self.fingerprint)),
            signal = encode(signal),
            id = encode(device_id),
        )
    }
}

/// A six-character, case-insensitive code with visually confusable characters
/// removed. `Uuid::new_v4` supplies cryptographically random bytes.
pub fn one_time_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let cutoff = (u8::MAX as usize + 1) / ALPHABET.len() * ALPHABET.len();
    let mut code = String::with_capacity(6);
    while code.len() < 6 {
        for byte in uuid::Uuid::new_v4().as_bytes() {
            if usize::from(*byte) < cutoff {
                code.push(ALPHABET[usize::from(*byte) % ALPHABET.len()] as char);
                if code.len() == 6 {
                    break;
                }
            }
        }
    }
    code
}

/// Uses the websocket endpoint shape expected by the existing coordinator.
pub fn signaling_url(server_url: &str) -> String {
    let trimmed = server_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix("/ws").unwrap_or(trimmed);
    let with_scheme = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        trimmed.to_owned()
    } else {
        format!("wss://{trimmed}")
    };
    format!("{with_scheme}/ws")
}

/// Builds the cross-network URI for the existing signaling and P2P session.
pub fn p2p_qr(signal: &str, device_id: &str, name: &str) -> String {
    format!(
        "openmydesk://transfer?v=1&mode=p2p&signal={signal}&id={id}&name={name}",
        signal = encode(signal),
        id = encode(device_id),
        name = encode(name),
    )
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.handle.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(
    listener: std::net::TcpListener,
    certificate: Vec<u8>,
    key: Vec<u8>,
    context: Endpoint,
    handle: axum_server::Handle<SocketAddr>,
) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            lock(&context.shared).last_error = Some(format!("receive runtime: {error}"));
            return;
        }
    };
    runtime.block_on(async move {
        let app = Router::new()
            .route("/info", get(info))
            .route("/upload", post(upload))
            .layer(DefaultBodyLimit::disable())
            .with_state(context.clone());
        let tls = match axum_server::tls_rustls::RustlsConfig::from_der(vec![certificate], key).await
        {
            Ok(tls) => tls,
            Err(error) => {
                lock(&context.shared).last_error = Some(format!("receive TLS: {error}"));
                return;
            }
        };
        // `from_tcp_rustls` puts the listener into non-blocking mode itself.
        let server = match axum_server::from_tcp_rustls(listener, tls) {
            Ok(server) => server,
            Err(error) => {
                lock(&context.shared).last_error = Some(format!("receive socket: {error}"));
                return;
            }
        };
        let result = server
            .handle(handle)
            .serve(app.into_make_service())
            .await;
        if let Err(error) = result {
            lock(&context.shared).last_error = Some(format!("receive server: {error}"));
        }
    });
}

#[derive(Serialize)]
struct Info {
    name: String,
    protocol: u32,
    max_file_bytes: u64,
    max_total_bytes: u64,
    max_files: usize,
}

fn authorized(context: &Endpoint, headers: &HeaderMap) -> bool {
    let token_valid = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| constant_eq(token.as_bytes(), context.token.as_bytes()));
    if !token_valid {
        return false;
    }
    // Lock the receive session after repeated failed guesses. Reopening the
    // window creates a new QR, token and code and clears the failure count.
    let mut failures = lock(&context.failures);
    if *failures >= 5 {
        lock(&context.shared).last_error = Some("驗證失敗次數過多，請關閉接收視窗再重新開啟".into());
        return false;
    }
    let code_valid = headers.get("x-openmydesk-code")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|code| constant_eq(code.trim().to_ascii_uppercase().as_bytes(), context.code.as_bytes()));
    if !code_valid {
        *failures += 1;
        lock(&context.shared).last_error = Some(if *failures >= 5 {
            "驗證失敗次數過多，請關閉接收視窗再重新開啟".into()
        } else {
            "傳送者輸入的驗證碼不正確".into()
        });
    } else {
        lock(&context.shared).last_error = None;
    }
    code_valid
}

async fn info(
    State(context): State<Endpoint>,
    headers: HeaderMap,
) -> Result<Json<Info>, StatusCode> {
    if !authorized(&context, &headers) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(Info {
        name: context.name.clone(),
        protocol: PROTOCOL,
        max_file_bytes: context.limits.max_file_bytes,
        max_total_bytes: context.limits.max_total_bytes,
        max_files: context.limits.max_files,
    }))
}

async fn upload(
    State(context): State<Endpoint>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<usize>, (StatusCode, String)> {
    use tokio::io::AsyncWriteExt as _;
    if !authorized(&context, &headers) {
        return Err((StatusCode::UNAUTHORIZED, "bad token".to_owned()));
    }
    let mut saved = 0usize;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|error| bad(&context, format!("read upload: {error}")))?
    {
        let Some(raw) = field.file_name().map(str::to_owned) else {
            continue;
        };
        // Accept `/` or `\` between folders; store with `\` as `Entry` does.
        let relative = raw.replace('/', "\\");
        if !safe_path(&relative) {
            return Err(bad(&context, format!("unsafe file name: {raw}")));
        }
        {
            let shared = lock(&context.shared);
            if shared.count >= context.limits.max_files {
                return Err(bad(&context, "too many files".to_owned()));
            }
        }
        let parts: PathBuf = relative.split('\\').collect();
        let target = context.dir.join(&parts);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| bad(&context, format!("make folder: {error}")))?;
        }
        let final_path = unique_path(&target);
        let part_path = final_path.with_extension("omd-part");
        let mut file = tokio::fs::File::create(&part_path)
            .await
            .map_err(|error| bad(&context, format!("create file: {error}")))?;
        lock(&context.shared).current = Some((relative.clone(), 0, None));
        let mut written = 0u64;
        loop {
            let chunk = field
                .chunk()
                .await
                .map_err(|error| bad(&context, format!("receive data: {error}")))?;
            let Some(chunk) = chunk else { break };
            written += chunk.len() as u64;
            let total = {
                let mut shared = lock(&context.shared);
                shared.current = Some((relative.clone(), written, None));
                shared.total_bytes + written
            };
            if written > context.limits.max_file_bytes
                || total > context.limits.max_total_bytes
            {
                drop(file);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(bad(&context, "over the size limit".to_owned()));
            }
            // Write in bounded pieces so a huge chunk is still streamed.
            for piece in chunk.chunks(CHUNK) {
                file.write_all(piece)
                    .await
                    .map_err(|error| bad(&context, format!("write file: {error}")))?;
            }
        }
        file.flush()
            .await
            .map_err(|error| bad(&context, format!("finish file: {error}")))?;
        drop(file);
        tokio::fs::rename(&part_path, &final_path)
            .await
            .map_err(|error| bad(&context, format!("save file: {error}")))?;
        {
            let mut shared = lock(&context.shared);
            shared.current = None;
            shared.total_bytes += written;
            shared.count += 1;
            shared.done.push(Received {
                name: relative,
                bytes: written,
                path: final_path,
            });
        }
        saved += 1;
    }
    Ok(Json(saved))
}

fn bad(context: &Endpoint, message: String) -> (StatusCode, String) {
    lock(&context.shared).last_error = Some(message.clone());
    lock(&context.shared).current = None;
    (StatusCode::BAD_REQUEST, message)
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// Minimal percent-encoding for the few characters that would break the URI.
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The address the OS would use to reach the local network, found by asking the
/// routing table without sending anything.
fn local_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // A private, likely-routable target; no packet is actually sent by connect.
    socket.connect((IpAddr::V4(Ipv4Addr::new(192, 168, 0, 1)), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => {
            // Fall back to a route toward a public address.
            let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
            socket.connect((IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 9)).ok()?;
            match socket.local_addr().ok()?.ip() {
                IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_a_receiver_produces_a_usable_qr() {
        let dir = std::env::temp_dir().join(format!("omd-recv-{}", uuid::Uuid::new_v4()));
        let receiver =
            Receiver::start(dir.clone(), "辦公室 電腦".into(), Limits::default()).unwrap();
        let qr = receiver.qr();
        assert!(qr.starts_with("openmydesk://transfer?v=1&mode=lan&"), "{qr}");
        assert!(qr.contains(&format!("port={}", receiver.port)));
        assert!(qr.contains(&format!("token={}", receiver.token)));
        assert!(qr.contains("fp=sha256:"));
        assert!(!qr.contains(&receiver.code));
        // The name is percent-encoded: no raw space or non-ASCII in the URI.
        assert!(qr.contains("name=") && !qr.contains("辦公室 電腦"));
        // A SHA-256 fingerprint is 64 hex characters.
        assert_eq!(receiver.fingerprint.len(), 64);
        assert!(receiver.fingerprint.bytes().all(|b| b.is_ascii_hexdigit()));
        drop(receiver);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn token_comparison_and_encoding() {
        assert!(constant_eq(b"abc", b"abc"));
        assert!(!constant_eq(b"abc", b"abd"));
        assert!(!constant_eq(b"abc", b"ab"));
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
        assert_eq!(hex(&[0x00, 0x0f, 0xff]), "000fff");
    }

    #[test]
    fn p2p_qr_omits_verification_code() {
        let code = one_time_code();
        let qr = p2p_qr("wss://signal.example/key/ws", "ABCDEF123456", "Office PC");
        assert!(qr.contains("mode=p2p"));
        assert!(qr.contains("signal=wss%3A%2F%2Fsignal.example%2Fkey%2Fws"));
        assert!(qr.contains("id=ABCDEF123456"));
        assert!(!qr.contains(&code));
        assert!(qr.contains("name=Office%20PC"));
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|byte| b"ABCDEFGHJKMNPQRSTUVWXYZ23456789".contains(&byte)));
    }

    #[test]
    fn lan_requires_code_and_locks_after_five_failed_attempts() {
        let context = Endpoint {
            dir: PathBuf::new(), name: "test".into(), token: "token".into(),
            code: "AB2CD3".into(), failures: Arc::new(Mutex::new(0)),
            limits: Limits::default(), shared: Arc::new(Mutex::new(Shared::default())),
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-openmydesk-code", "AB2CD3".parse().unwrap());
        assert!(!authorized(&context, &headers));
        headers.insert(AUTHORIZATION, "Bearer token".parse().unwrap());
        headers.insert("x-openmydesk-code", "ab2cd3".parse().unwrap());
        assert!(authorized(&context, &headers));
        headers.insert("x-openmydesk-code", "WRONG".parse().unwrap());
        for _ in 0..5 { assert!(!authorized(&context, &headers)); }
        headers.insert("x-openmydesk-code", "AB2CD3".parse().unwrap());
        assert!(!authorized(&context, &headers));
    }

    #[test]
    fn combined_qr_contains_lan_and_p2p_fields() {
        let dir = std::env::temp_dir().join(format!("omd-combined-{}", uuid::Uuid::new_v4()));
        let receiver = Receiver::start(dir.clone(), "Office PC".into(), Limits::default()).unwrap();
        let qr = receiver.combined_qr("wss://signal.example/key/ws", "ABCDEF123456");
        assert!(!qr.contains(&receiver.code));
        assert!(!qr.contains("p2p.code="));
        for field in [
            "lan.host=",
            "lan.port=",
            "lan.token=",
            "lan.fp=sha256%3A",
            "p2p.signal=wss%3A%2F%2Fsignal.example%2Fkey%2Fws",
            "p2p.id=ABCDEF123456",
        ] {
            assert!(qr.contains(field), "missing {field} in {qr}");
        }
        drop(receiver);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn signaling_url_matches_the_coordinator_websocket_path() {
        assert_eq!(signaling_url("https://signal.example/key/"), "wss://signal.example/key/ws");
        assert_eq!(signaling_url("wss://signal.example/key/ws"), "wss://signal.example/key/ws");
        assert_eq!(signaling_url("http://127.0.0.1:9001"), "ws://127.0.0.1:9001/ws");
    }
}
