use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    Onsite,
    #[default]
    PasswordAndConfirmation,
    Unattended,
}

impl AccessMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Onsite => "現場確認（本次驗證碼）",
            Self::PasswordAndConfirmation => "密碼＋現場確認",
            Self::Unattended => "密碼驗證後無人值守",
        }
    }

    pub fn requires_password(self) -> bool {
        self != Self::Onsite
    }

    pub fn requires_confirmation(self) -> bool {
        self != Self::Unattended
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub lan_mode: bool,
    pub lan_device_id: Option<String>,
    pub server_url: String,
    pub device_id: Option<String>,
    pub protected_token: Option<String>,
    pub access_mode: AccessMode,
    pub protected_password: Option<String>,
    pub display_name: String,
    pub jpeg_quality: u8,
    /// Height of the picture sent to viewers; 0 keeps the native resolution.
    pub video_height: u32,
    pub video_fps: u32,
    /// Skip the sign-in page, as chosen there before.
    pub guest: bool,
    /// Closing the window leaves this computer reachable.
    pub run_in_background: bool,
    pub share_clipboard: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            lan_mode: true,
            lan_device_id: None,
            server_url: "ws://127.0.0.1:9001".to_owned(),
            device_id: None,
            protected_token: None,
            access_mode: AccessMode::Onsite,
            protected_password: None,
            display_name: computer_name(),
            jpeg_quality: 55,
            video_height: 1080,
            video_fps: 60,
            guest: false,
            run_in_background: true,
            share_clipboard: true,
        }
    }
}

impl AppConfig {
    /// Returns the portable data directory when the app should keep its
    /// settings and logs beside the executable instead of in the per-user
    /// `%APPDATA%` location.
    ///
    /// Precedence: the `REMOTEDESK_DATA` environment variable (a relative value
    /// is anchored to the executable dir), then a `portable.txt` marker file
    /// next to the executable (in which case an `open-mydesk-data`
    /// folder beside the executable is used — a distinct name from the
    /// server's `remotedesk-data` so the two can share one portable folder
    /// without colliding). This lets a user copy the program folder (e.g. to a
    /// USB stick or another PC) and have a fully self-contained install with
    /// its own database.
    ///
    /// The chosen directory is write-probed; if it is not writable (e.g. the
    /// program was MSI-installed under Program Files), this returns `None` so
    /// the caller falls back to the always-writable per-user `%APPDATA%`
    /// location.
    fn portable_base() -> Option<PathBuf> {
        let candidate = if let Some(dir) = std::env::var_os("REMOTEDESK_DATA") {
            anchor_to_exe(PathBuf::from(dir))
        } else {
            let parent = std::env::current_exe().ok()?.parent()?.to_path_buf();
            if parent.join("portable.txt").exists() {
                // Copies made before the app was renamed keep their data.
                let earlier = parent.join("remotedesk-portable-data");
                if earlier.is_dir() {
                    earlier
                } else {
                    parent.join("open-mydesk-data")
                }
            } else {
                return None;
            }
        };
        if fs::create_dir_all(&candidate).is_ok() && dir_is_writable(&candidate) {
            Some(candidate)
        } else {
            tracing::warn!(
                path = %candidate.display(),
                "portable data directory is not writable; using the per-user location"
            );
            None
        }
    }

    pub fn is_portable() -> bool {
        Self::portable_base().is_some()
    }

    pub fn path() -> Result<PathBuf> {
        if let Some(base) = Self::portable_base() {
            fs::create_dir_all(&base).with_context(|| format!("create {}", base.display()))?;
            return Ok(base.join("config.json"));
        }
        let dirs = ProjectDirs::from("com", "RemoteDesk", "RemoteDesk")
            .ok_or_else(|| anyhow!("Windows app data directory is unavailable"))?;
        fs::create_dir_all(dirs.config_dir())
            .with_context(|| format!("create {}", dirs.config_dir().display()))?;
        Ok(dirs.config_dir().join("config.json"))
    }

    pub fn data_dir() -> Result<PathBuf> {
        if let Some(base) = Self::portable_base() {
            fs::create_dir_all(&base).with_context(|| format!("create {}", base.display()))?;
            return Ok(base);
        }
        let dirs = ProjectDirs::from("com", "RemoteDesk", "RemoteDesk")
            .ok_or_else(|| anyhow!("Windows app data directory is unavailable"))?;
        fs::create_dir_all(dirs.data_dir())
            .with_context(|| format!("create {}", dirs.data_dir().display()))?;
        Ok(dirs.data_dir().to_path_buf())
    }

    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        let mut config = if path.exists() {
            let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?
        } else {
            Self::default()
        };
        // The old combined mode is no longer offered. Preserve the requirement
        // for on-site approval; never silently enable unattended access.
        if config.access_mode == AccessMode::PasswordAndConfirmation {
            config.access_mode = AccessMode::Onsite;
        }
        // The name every computer had before, which told them nothing apart.
        if config.display_name == UNNAMED {
            config.display_name = computer_name();
        }
        let network = std::env::current_exe()?.with_file_name("network-config.json");
        if network.exists() {
            config.adopt_deployment(&fs::read(&network)?)?;
        }
        if let Ok(url) = std::env::var("REMOTEDESK_SIGNAL_URL") {
            if !url.trim().is_empty() {
                config.server_url = url;
                config.lan_mode = false;
            }
        }
        Ok(config)
    }

    /// Uses the packaged coordination service unless an address was already
    /// chosen. Saving stores the new address, so a later switch back to LAN
    /// mode is respected.
    fn adopt_deployment(&mut self, json: &[u8]) -> Result<()> {
        #[derive(Deserialize)]
        struct Deployment {
            signal_url: String,
        }
        let deployment: Deployment =
            serde_json::from_slice(json).context("network-config.json 格式錯誤")?;
        if self.server_url == Self::default().server_url {
            self.server_url = deployment.signal_url;
            self.lan_mode = false;
        }
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path()?;
        let bytes = serde_json::to_vec_pretty(self)?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, bytes).with_context(|| format!("write {}", temporary.display()))?;
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("remove old config {}", path.display()))?;
        }
        fs::rename(&temporary, &path).with_context(|| format!("replace {}", path.display()))?;
        Ok(())
    }

    pub fn password(&self) -> Result<Option<String>> {
        self.protected_password
            .as_deref()
            .map(reveal_text)
            .transpose()
    }

    pub fn set_password(&mut self, password: Option<&str>) -> Result<()> {
        self.protected_password = password.map(protect_text).transpose()?;
        self.save()
    }

    pub fn token(&self) -> Result<Option<String>> {
        self.protected_token.as_deref().map(reveal_text).transpose()
    }

    pub fn set_token(&mut self, token: &str) -> Result<()> {
        self.protected_token = Some(protect_text(token)?);
        self.save()
    }

    pub fn clear_registration(&mut self) -> Result<()> {
        self.device_id = None;
        self.protected_token = None;
        self.save()
    }
}

const UNNAMED: &str = "Windows 電腦";

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| UNNAMED.to_owned())
}

/// Reverses `protect_text`, for the same Windows user only.
pub(crate) fn reveal_text(value: &str) -> Result<String> {
    let protected = STANDARD.decode(value).context("decode protected setting")?;
    let clear = windows_dpapi::decrypt_data(&protected, windows_dpapi::Scope::User, None)
        .context("decrypt Windows user-protected setting")?;
    String::from_utf8(clear).context("protected setting is not UTF-8")
}

pub(crate) fn protect_text(value: &str) -> Result<String> {
    let protected = windows_dpapi::encrypt_data(value.as_bytes(), windows_dpapi::Scope::User, None)
        .context("protect setting with Windows DPAPI")?;
    Ok(STANDARD.encode(protected))
}

/// Anchors a relative path to the executable directory so a portable override
/// is stable regardless of the working directory the app was launched from.
fn anchor_to_exe(path: PathBuf) -> PathBuf {
    if path.is_relative() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                return dir.join(path);
            }
        }
    }
    path
}

fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".rd-write-probe-{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_service_replaces_only_the_unused_default() {
        let json = br#"{"signal_url":"wss://signal.example"}"#;
        let mut config = AppConfig::default();
        config.adopt_deployment(json).unwrap();
        assert_eq!(config.server_url, "wss://signal.example");
        assert!(!config.lan_mode);

        config.lan_mode = true;
        config.adopt_deployment(json).unwrap();
        assert!(config.lan_mode);

        config.server_url = "wss://mine.example".into();
        config.adopt_deployment(json).unwrap();
        assert_eq!(config.server_url, "wss://mine.example");
    }

    #[test]
    fn portable_base_follows_env_override() {
        let target = std::env::temp_dir().join("remotedesk-portable-test-dir");
        let _ = fs::remove_dir_all(&target);
        // SAFETY: the 2024 edition marks env mutation unsafe; this test sets and
        // immediately restores a process-local override on a single thread.
        unsafe {
            std::env::set_var("REMOTEDESK_DATA", &target);
        }
        assert!(AppConfig::is_portable());
        assert_eq!(
            AppConfig::portable_base(),
            Some(target.clone()),
            "the REMOTEDESK_DATA override must select the portable base dir"
        );
        unsafe {
            std::env::remove_var("REMOTEDESK_DATA");
        }
        let _ = fs::remove_dir_all(&target);
    }
}
