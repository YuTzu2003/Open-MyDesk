# src/protocol.rs

- PROTOCOL_VERSION · constant · L3-L3 — pub const PROTOCOL_VERSION: u16 = 3;
- APP_VERSION · constant · L4-L4 — pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
- SESSION_PREFIX_LEN · constant · L5-L5 — pub const SESSION_PREFIX_LEN: usize = 36;
- ClientMessage · enum · L9-L55 — pub enum ClientMessage
- ServerMessage · enum · L59-L128 — pub enum ServerMessage
- SecurePayload · enum · L132-L148 — pub enum SecurePayload
- SecretKind · enum · L152-L155 — pub enum SecretKind
- InputAction · enum · L159-L165 — pub enum InputAction
- MouseButton · enum · L169-L173 — pub enum MouseButton
- encode_relay_frame · function · L175-L180 — pub fn encode_relay_frame(session_id: &str, encrypted_payload: &[u8]) -> Vec<u8>
- split_relay_frame · function · L182-L188 — pub fn split_relay_frame(frame: &[u8]) -> Option<(&str, &[u8])>
