use anyhow::{Context, Result, anyhow};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use sha2::Sha256;

use crate::protocol::SecurePayload;

pub struct SecureChannel {
    key: [u8; 32],
    send_direction: u8,
    receive_direction: u8,
    send_sequence: u64,
    receive_sequence: u64,
}

impl SecureChannel {
    pub fn from_shared_secret(
        shared_secret: &[u8],
        session_id: &str,
        is_host: bool,
    ) -> Result<Self> {
        let hkdf = Hkdf::<Sha256>::new(Some(session_id.as_bytes()), shared_secret);
        let mut key = [0u8; 32];
        hkdf.expand(b"RemoteDesk session payload v1", &mut key)
            .map_err(|_| anyhow!("derive session encryption key"))?;
        Ok(Self {
            key,
            send_direction: if is_host { 1 } else { 2 },
            receive_direction: if is_host { 2 } else { 1 },
            send_sequence: 0,
            receive_sequence: 0,
        })
    }

    pub fn seal(&mut self, session_id: &str, payload: &SecurePayload) -> Result<Vec<u8>> {
        let plaintext = serde_json::to_vec(payload)?;
        self.seal_bytes(session_id, &plaintext)
    }

    pub fn seal_bytes(&mut self, session_id: &str, plaintext: &[u8]) -> Result<Vec<u8>> {
        let sequence = self.send_sequence;
        let nonce = make_nonce(self.send_direction, sequence);
        let aad = make_aad(session_id, self.send_direction, sequence);
        let cipher = ChaCha20Poly1305::new_from_slice(&self.key)
            .map_err(|_| anyhow!("create session cipher"))?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| anyhow!("encrypt session payload"))?;
        let mut packet = Vec::with_capacity(9 + ciphertext.len());
        packet.push(self.send_direction);
        packet.extend_from_slice(&sequence.to_be_bytes());
        packet.extend_from_slice(&ciphertext);
        self.send_sequence = self
            .send_sequence
            .checked_add(1)
            .ok_or_else(|| anyhow!("session send sequence exhausted"))?;
        Ok(packet)
    }

    pub fn open(&mut self, session_id: &str, packet: &[u8]) -> Result<SecurePayload> {
        let plaintext = self.open_bytes(session_id, packet)?;
        serde_json::from_slice(&plaintext).context("parse encrypted session payload")
    }

    pub fn open_bytes(&mut self, session_id: &str, packet: &[u8]) -> Result<Vec<u8>> {
        if packet.len() < 9 + 16 || packet[0] != self.receive_direction {
            return Err(anyhow!(
                "encrypted packet has an invalid direction or length"
            ));
        }
        let sequence = u64::from_be_bytes(packet[1..9].try_into()?);
        if sequence != self.receive_sequence {
            return Err(anyhow!("encrypted packet is duplicated or out of order"));
        }
        let nonce = make_nonce(self.receive_direction, sequence);
        let aad = make_aad(session_id, self.receive_direction, sequence);
        let cipher = ChaCha20Poly1305::new_from_slice(&self.key)
            .map_err(|_| anyhow!("create session cipher"))?;
        let plaintext = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &packet[9..],
                    aad: &aad,
                },
            )
            .map_err(|_| anyhow!("password or session authentication failed"))?;
        self.receive_sequence = self
            .receive_sequence
            .checked_add(1)
            .ok_or_else(|| anyhow!("session receive sequence exhausted"))?;
        Ok(plaintext)
    }
}

fn make_nonce(direction: u8, sequence: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..4].copy_from_slice(&[b'R', b'D', direction, 1]);
    nonce[4..12].copy_from_slice(&sequence.to_be_bytes());
    nonce
}

fn make_aad(session_id: &str, direction: u8, sequence: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(session_id.len() + 9);
    aad.extend_from_slice(session_id.as_bytes());
    aad.push(direction);
    aad.extend_from_slice(&sequence.to_be_bytes());
    aad
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SecurePayload;

    const SID: &str = "00000000-0000-4000-8000-000000000000";

    #[test]
    fn host_and_controller_round_trip_both_directions() {
        let secret = b"shared-secret-xyz";
        let mut host = SecureChannel::from_shared_secret(secret, SID, true).unwrap();
        let mut ctrl = SecureChannel::from_shared_secret(secret, SID, false).unwrap();
        let packet = host.seal(SID, &SecurePayload::AuthChallenge).unwrap();
        assert!(matches!(
            ctrl.open(SID, &packet).unwrap(),
            SecurePayload::AuthChallenge
        ));
        let reply = ctrl.seal(SID, &SecurePayload::AuthConfirm).unwrap();
        assert!(matches!(
            host.open(SID, &reply).unwrap(),
            SecurePayload::AuthConfirm
        ));
    }

    #[test]
    fn rejects_wrong_direction_and_replay() {
        let secret = b"shared-secret-xyz";
        let mut host = SecureChannel::from_shared_secret(secret, SID, true).unwrap();
        let mut other_host = SecureChannel::from_shared_secret(secret, SID, true).unwrap();
        let packet = host.seal(SID, &SecurePayload::AuthChallenge).unwrap();
        // A second host expects the controller->host direction, so a host-sent
        // packet is rejected: no cross-direction confusion.
        assert!(other_host.open(SID, &packet).is_err());
        let mut ctrl = SecureChannel::from_shared_secret(secret, SID, false).unwrap();
        assert!(ctrl.open(SID, &packet).is_ok());
        // Replaying the same packet fails because the receive sequence advanced.
        assert!(ctrl.open(SID, &packet).is_err());
    }

    #[test]
    fn wrong_shared_secret_fails_to_open() {
        let mut host = SecureChannel::from_shared_secret(b"secret-A", SID, true).unwrap();
        let mut ctrl = SecureChannel::from_shared_secret(b"secret-B", SID, false).unwrap();
        let packet = host.seal(SID, &SecurePayload::AuthChallenge).unwrap();
        assert!(ctrl.open(SID, &packet).is_err());
    }
}
