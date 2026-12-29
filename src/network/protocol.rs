use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u16 = 3;
pub const SESSION_PREFIX_LEN: usize = 36;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ClientMessage {
    RegisterHost {
        device_id: Option<String>,
        token: Option<String>,
        protocol_version: u16,
    },
    Connect {
        target_device_id: String,
        controller_name: String,
        #[serde(default)]
        unattended: bool,
        #[serde(default)]
        file_drop: bool,
        protocol_version: u16,
    },
    Respond {
        session_id: String,
        accepted: bool,
        allow_control: bool,
        reason: Option<String>,
    },
    /// How the host lets this controller in: with its password, or by someone
    /// confirming over there. Sent before anyone decided.
    SessionOptions {
        session_id: String,
        password: bool,
        confirm: bool,
    },
    SessionReady {
        session_id: String,
        host_pake_message: Vec<u8>,
        secret_kind: SecretKind,
    },
    PakeMessage {
        session_id: String,
        message: Vec<u8>,
    },
    PeerEndpoint {
        session_id: String,
        addresses: Vec<std::net::SocketAddr>,
        certificate: Vec<u8>,
    },
    SessionActive {
        session_id: String,
    },
    StatusRequest {
        device_id: String,
    },
    CloseSession {
        session_id: String,
        reason: String,
    },
    Ping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ServerMessage {
    Registered {
        device_id: String,
        token: String,
        protocol_version: u16,
    },
    DeviceStatus {
        device_id: String,
        online: bool,
        #[serde(default)]
        busy: bool,
        last_seen_utc: Option<String>,
    },
    SessionOffer {
        session_id: String,
        controller_name: String,
        #[serde(default)]
        unattended: bool,
        #[serde(default)]
        file_drop: bool,
        /// Where the controller is, if this is known already.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<std::net::IpAddr>,
        /// The ID that was asked for, if the host answers to several.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    },
    SessionWaiting {
        session_id: String,
    },
    SessionAccepted {
        session_id: String,
        allow_control: bool,
    },
    /// How the host lets this controller in: with its password, or by someone
    /// confirming over there. Sent before anyone decided.
    SessionOptions {
        session_id: String,
        password: bool,
        confirm: bool,
    },
    SessionReady {
        session_id: String,
        host_pake_message: Vec<u8>,
        secret_kind: SecretKind,
    },
    PakeMessage {
        session_id: String,
        message: Vec<u8>,
    },
    PeerEndpoint {
        session_id: String,
        addresses: Vec<std::net::SocketAddr>,
        certificate: Vec<u8>,
    },
    SessionActive {
        session_id: String,
        allow_control: bool,
    },
    SessionRejected {
        session_id: String,
        reason: String,
    },
    SessionEnded {
        session_id: String,
        reason: String,
    },
    DeviceOffline {
        device_id: String,
        last_seen_utc: Option<String>,
    },
    Busy {
        device_id: String,
    },
    VersionMismatch {
        server_version: u16,
        client_version: u16,
    },
    Error {
        message: String,
    },
    Pong,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SecurePayload {
    AuthChallenge,
    AuthConfirm,
    Frame {
        width: u32,
        height: u32,
        jpeg_base64: String,
    },
    Input(InputAction),
    /// The viewer can decode video; until then the host sends JPEG frames.
    VideoReady,
    /// Sent once a video frame is decoded, to pace the host.
    FrameAck {
        sequence: u32,
    },
    KeyframeRequest,
    /// Immediately lock the host computer's screen (requires control).
    LockScreen,
    /// Ask the host to lock its screen when this session ends (requires control).
    SetLockOnDisconnect(bool),
    /// Toggle the physical-screen curtain for this control session.
    SetPrivacyMode(bool),
    /// The host's actual curtain state after a request or a local exit.
    PrivacyModeStatus {
        enabled: bool,
        failed: bool,
        #[serde(default)]
        error: Option<String>,
    },
    /// Someone at the host removed the privacy wallpaper to use the machine.
    PrivacyReleasedLocally,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    Password,
    /// Someone at the host agreed, which is all it takes.
    Confirmed,
    /// Earlier versions: a code that was read out to the controller.
    OneTimeCode,
}

/// Stands in for the password once someone at the host agreed. Both sides know
/// it without anything to type. Like the certificate of the direct connection
/// it is only as trustworthy as the way on which the session was arranged.
pub fn confirmed_secret(session_id: &str) -> String {
    format!("open-mydesk confirmed {session_id}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum InputAction {
    PointerMove { x: u32, y: u32 },
    MouseButton { button: MouseButton, pressed: bool },
    Scroll { horizontal: i32, vertical: i32 },
    Key { virtual_key: u16, pressed: bool },
    Text { value: String },
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl ClientMessage {
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Respond { session_id, .. }
            | Self::SessionReady { session_id, .. }
            | Self::SessionOptions { session_id, .. }
            | Self::PakeMessage { session_id, .. }
            | Self::PeerEndpoint { session_id, .. }
            | Self::SessionActive { session_id }
            | Self::CloseSession { session_id, .. } => Some(session_id),
            Self::RegisterHost { .. }
            | Self::Connect { .. }
            | Self::StatusRequest { .. }
            | Self::Ping => None,
        }
    }
}

pub fn encode_relay_frame(session_id: &str, encrypted_payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(SESSION_PREFIX_LEN + encrypted_payload.len());
    frame.extend_from_slice(session_id.as_bytes());
    frame.extend_from_slice(encrypted_payload);
    frame
}

pub fn split_relay_frame(frame: &[u8]) -> Option<(&str, &[u8])> {
    if frame.len() <= SESSION_PREFIX_LEN {
        return None;
    }
    let id = std::str::from_utf8(&frame[..SESSION_PREFIX_LEN]).ok()?;
    Some((id, &frame[SESSION_PREFIX_LEN..]))
}
