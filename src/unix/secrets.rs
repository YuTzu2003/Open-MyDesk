use super::*;
use chacha20poly1305::{
    AeadCore, ChaCha20Poly1305, KeyInit,
    aead::{Aead, OsRng},
};
use std::{io::Write, os::unix::fs::OpenOptionsExt};
fn cipher() -> Result<ChaCha20Poly1305> {
    let dir =
        ProjectDirs::from("com", "RemoteDesk", "RemoteDesk").context("user data directory")?;
    let dir = dir.data_local_dir();
    fs::create_dir_all(dir)?;
    let path = dir.join("credentials.key");
    if !path.exists() {
        let tmp = dir.join(uuid::Uuid::new_v4().to_string());
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| -> std::io::Result<()> {
            file.write_all(&ChaCha20Poly1305::generate_key(&mut OsRng))?;
            file.sync_all()?;
            match fs::hard_link(&tmp, &path) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                other => other,
            }
        })();
        fs::remove_file(tmp)?;
        result?;
    }
    ChaCha20Poly1305::new_from_slice(&fs::read(path)?)
        .map_err(|_| anyhow!("invalid credential key"))
}
pub(crate) fn protect_text(value: &str) -> Result<String> {
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let data = cipher()?
        .encrypt(&nonce, value.as_bytes())
        .map_err(|_| anyhow!("encrypt credential"))?;
    Ok(STANDARD.encode([nonce.as_slice(), &data].concat()))
}
pub(crate) fn reveal_text(value: &str) -> Result<String> {
    let data = STANDARD.decode(value)?;
    let (nonce, ciphertext) = data.split_at_checked(12).context("invalid credential")?;
    Ok(String::from_utf8(
        cipher()?
            .decrypt(chacha20poly1305::Nonce::from_slice(nonce), ciphertext)
            .map_err(|_| anyhow!("decrypt credential"))?,
    )?)
}
