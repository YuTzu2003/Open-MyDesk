//! macOS and Linux: starting with the session, running once, and what the system
//! has to allow first.
use std::{
    fs,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use directories::BaseDirs;

pub fn screen_available() -> bool {
    true
}

pub fn in_remote_desktop() -> bool {
    false
}

pub fn remote_desktop_disconnected() -> bool {
    false
}

/// Best-effort screen lock on macOS and Linux.
pub fn lock_workstation() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("pmset")
            .arg("displaysleepnow")
            .status()
            .context("unable to run pmset")?;
        if status.success() {
            return Ok(());
        }
        bail!("pmset exited with {status}");
    }
    #[cfg(not(target_os = "macos"))]
    {
        for (cmd, args) in [
            ("loginctl", ["lock-session"].as_slice()),
            ("xdg-screensaver", ["lock"].as_slice()),
            ("dm-tool", ["lock"].as_slice()),
        ] {
            if let Ok(status) = std::process::Command::new(cmd).args(args).status()
                && status.success()
            {
                return Ok(());
            }
        }
        bail!("no screen locker succeeded")
    }
}

/// Starts the app without its window in the way.
pub const BACKGROUND: &str = "--background";

/// The file that makes the app start when the user signs in, and its contents.
fn login_item() -> Result<(PathBuf, String)> {
    let dirs = BaseDirs::new().context("no home directory")?;
    let program = std::env::current_exe()?;
    let program = program
        .to_str()
        .context("the path of the app is not text")?;
    Ok(if cfg!(target_os = "macos") {
        let file = "Library/LaunchAgents/com.open-mydesk.desktop.plist";
        (dirs.home_dir().join(file), launch_agent(program))
    } else {
        let file = "autostart/open-mydesk.desktop";
        (dirs.config_dir().join(file), desktop_entry(program))
    })
}

fn launch_agent(program: &str) -> String {
    let program = program
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.open-mydesk.desktop</string>
  <key>ProgramArguments</key><array><string>{program}</string><string>{BACKGROUND}</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>
"#
    )
}

fn desktop_entry(program: &str) -> String {
    let mut quoted = String::new();
    for character in program.chars() {
        match character {
            // Escaped once for the argument, and once more for the file.
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => quoted.extend(['\\', '\\', character]),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(character),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Open-MyDesk\nExec=\"{quoted}\" {BACKGROUND}\nIcon=open-mydesk\nTerminal=false\n"
    )
}

/// Whether this copy of the app starts when the user signs in.
pub fn starts_at_login() -> bool {
    login_item().is_ok_and(|(file, contents)| fs::read_to_string(file).is_ok_and(|c| c == contents))
}

pub fn set_start_at_login(enabled: bool) -> Result<()> {
    let (file, contents) = login_item()?;
    if enabled {
        fs::create_dir_all(file.parent().context("no folder")?)?;
        fs::write(file, contents)?;
    } else if starts_at_login() {
        fs::remove_file(file)?;
    }
    Ok(())
}

/// The running app of this user with these settings.
pub struct Instance(UnixListener);

impl Instance {
    /// `None` if it runs already. Unless started in the background, that one
    /// then shows its window.
    pub fn claim(data: &Path, background: bool) -> Result<Option<Self>> {
        fs::create_dir_all(data)?;
        let path = data.join("instance.sock");
        if let Ok(stream) = UnixStream::connect(&path) {
            if !background {
                use std::io::Write as _;
                let _ = (&stream).write_all(b"1");
            }
            return Ok(None);
        }
        // Left behind by one that did not end properly.
        let _ = fs::remove_file(&path);
        Ok(Some(Self(UnixListener::bind(path)?)))
    }

    /// Blocks until the app was started once more.
    pub fn wait(&self) -> bool {
        use std::io::Read as _;
        loop {
            let Ok((mut stream, _)) = self.0.accept() else {
                return false;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(1)));
            if stream.read_exact(&mut [0]).is_ok() {
                return true;
            }
        }
    }
}

pub fn can_take_over() -> bool {
    false
}

pub fn set_take_over(_: bool) -> Result<()> {
    bail!("Windows only")
}

pub fn take_over() -> Result<()> {
    bail!("Windows only")
}

/// Why others would not see or control this computer, and whether
/// `ask_permission` helps.
#[cfg(target_os = "linux")]
pub fn obstacle() -> Option<(&'static str, bool)> {
    // Wayland is supported via grim (screen) and ydotool/wtype (input). If the
    // helper tools are missing the host still runs; it just cannot stream or
    // control. The capture layer reports a clearer error in that case.
    None
}

#[cfg(target_os = "linux")]
pub fn ask_permission() {}

#[cfg(target_os = "macos")]
mod permission {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        pub safe fn CGPreflightScreenCaptureAccess() -> bool;
        pub safe fn CGRequestScreenCaptureAccess() -> bool;
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        /// A `Boolean`, which is a byte.
        pub safe fn AXIsProcessTrusted() -> u8;
    }
}

#[cfg(target_os = "macos")]
pub fn obstacle() -> Option<(&'static str, bool)> {
    if !permission::CGPreflightScreenCaptureAccess() {
        let text = "請在系統設定允許「螢幕錄製」，別人才看得到這台的畫面（允許後重開程式）";
        Some((text, true))
    } else if permission::AXIsProcessTrusted() == 0 {
        let text = "請在系統設定允許「輔助使用」，別人才能控制這台的鍵盤和滑鼠（允許後重開程式）";
        Some((text, true))
    } else {
        None
    }
}

/// Opens the page of the system settings on which it is given.
#[cfg(target_os = "macos")]
pub fn ask_permission() {
    let page = if permission::CGPreflightScreenCaptureAccess() {
        "Privacy_Accessibility"
    } else {
        // Puts the app on the list there.
        permission::CGRequestScreenCaptureAccess();
        "Privacy_ScreenCapture"
    };
    let address = format!("x-apple.systempreferences:com.apple.preference.security?{page}");
    let _ = std::process::Command::new("open").arg(address).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_runs_once_and_is_asked_to_show_itself() {
        let data = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let first = Instance::claim(&data, false).unwrap().unwrap();
        assert!(Instance::claim(&data, true).unwrap().is_none());
        assert!(Instance::claim(&data, false).unwrap().is_none());
        assert!(first.wait());
        drop(first);
        // The file is still there, but nobody answers.
        assert!(data.join("instance.sock").exists());
        assert!(Instance::claim(&data, false).unwrap().is_some());
        fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn odd_paths_stay_one_argument() {
        let entry = desktop_entry("/home/me/a \"b\" 100%/open-mydesk");
        assert!(
            entry.contains("Exec=\"/home/me/a \\\\\"b\\\\\" 100%%/open-mydesk\" --background\n")
        );
        assert!(launch_agent("/a & b").contains("<string>/a &amp; b</string>"));
    }
}
