# src/crypto.rs

- SecureChannel · struct · L11-L17 — pub struct SecureChannel
- from_shared_secret · function · L20-L36 — pub fn from_shared_secret(
- seal · function · L38-L41 — pub fn seal(&mut self, session_id: &str, payload: &SecurePayload) -> Result<Vec<u8>>
- seal_bytes · function · L43-L67 — pub fn seal_bytes(&mut self, session_id: &str, plaintext: &[u8]) -> Result<Vec<u8>>
- open · function · L69-L72 — pub fn open(&mut self, session_id: &str, packet: &[u8]) -> Result<SecurePayload>
- open_bytes · function · L74-L102 — pub fn open_bytes(&mut self, session_id: &str, packet: &[u8]) -> Result<Vec<u8>>
- make_nonce · function · L105-L110 — fn make_nonce(direction: u8, sequence: u64) -> [u8; 12]
- make_aad · function · L112-L118 — fn make_aad(session_id: &str, direction: u8, sequence: u64) -> Vec<u8>
- tests · module · L121-L166 — mod tests
- SID · constant · L125-L125 — const SID: &str = "00000000-0000-4000-8000-000000000000";
- host_and_controller_round_trip_both_directions · function · L128-L142 — fn host_and_controller_round_trip_both_directions()
- rejects_wrong_direction_and_replay · function · L145-L157 — fn rejects_wrong_direction_and_replay()
- wrong_shared_secret_fails_to_open · function · L160-L165 — fn wrong_shared_secret_fails_to_open()
