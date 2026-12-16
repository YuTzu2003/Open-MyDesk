use std::{
    io::Write,
    process::{Command, Stdio},
    sync::mpsc::{self, SyncSender},
};

use anyhow::{Context, Result, bail};
use image::RgbaImage;

pub fn is_wayland() -> bool {
    match std::env::var("XDG_SESSION_TYPE") {
        Ok(kind) if kind.eq_ignore_ascii_case("x11") => false,
        Ok(kind) if kind.eq_ignore_ascii_case("wayland") => true,
        _ => std::env::var_os("WAYLAND_DISPLAY").is_some(),
    }
}

/// Captures the whole Wayland desktop via `grim`, which ships with Raspberry Pi
/// OS's labwc session and most wlroots-based compositors.
pub fn capture() -> Result<RgbaImage> {
    let mut child = Command::new("grim")
        .args(["-c", "-t", "png", "-l", "0", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("找不到 grim（請執行：sudo apt install grim）")?;
    let mut stdout = child.stdout.take().context("grim 無法輸出畫面")?;
    let mut bytes = Vec::with_capacity(1 << 20);
    std::io::copy(&mut stdout, &mut bytes).context("讀取 grim 畫面失敗")?;
    let output = child.wait_with_output().context("等待 grim 結束失敗")?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("grim 擷取失敗：{}", reason.trim());
    }
    if bytes.is_empty() {
        bail!("grim 回傳空白畫面");
    }
    let image = image::load_from_memory(&bytes).context("無法解碼 grim 畫面")?;
    Ok(image.to_rgba8())
}

/// Best-effort input injection on Wayland using `ydotool` (mouse / keycode) and
/// `wtype` (text). Returns `None` when neither helper is usable so the host
/// still runs view-only without panicking.
pub struct WaylandInput {
    commands: SyncSender<InputCommand>,
}

enum InputCommand {
    Move(i32, i32),
    Button(u32, bool),
    Scroll(i32, bool),
    Key(u32, bool),
    Text(String),
}

impl WaylandInput {
    pub fn try_new() -> Option<Self> {
        let has_ydotool = Command::new("ydotool")
            .arg("debug")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        let has_wtype = tool_exists("wtype");
        if !has_ydotool {
            return None;
        }
        let (commands, receiver) = mpsc::sync_channel(32);
        std::thread::Builder::new()
            .name("open-mydesk-wayland-input".into())
            .spawn(move || {
                let mut pending = None;
                loop {
                    let mut command = match pending.take().or_else(|| receiver.recv().ok()) {
                        Some(command) => command,
                        None => break,
                    };
                    if matches!(command, InputCommand::Move(..)) {
                        while let Ok(next) = receiver.try_recv() {
                            if matches!(next, InputCommand::Move(..)) {
                                command = next;
                            } else {
                                pending = Some(next);
                                break;
                            }
                        }
                    }
                    run_input(command, has_wtype);
                }
            })
            .ok()?;
        Some(Self { commands })
    }

    pub fn move_mouse(&self, x: i32, y: i32) {
        // Preserve the final position before a button event even when the
        // worker is busy. Consecutive moves are coalesced by the worker.
        let _ = self.commands.send(InputCommand::Move(x, y));
    }

    /// `button`: 1 left, 2 right, 3 middle. `pressed`: true=down, false=up.
    pub fn button(&self, button: u32, pressed: bool) {
        let _ = self.commands.send(InputCommand::Button(button, pressed));
    }

    pub fn scroll(&self, amount: i32, horizontal: bool) {
        if amount != 0 {
            let _ = self.commands.send(InputCommand::Scroll(amount, horizontal));
        }
    }

    /// `keycode` is a Linux evdev code (e.g. KEY_A = 30). `pressed`: down/up.
    pub fn key(&self, keycode: u32, pressed: bool) {
        let _ = self.commands.send(InputCommand::Key(keycode, pressed));
    }

    pub fn text(&self, value: &str) {
        let _ = self.commands.send(InputCommand::Text(value.to_owned()));
    }
}

fn run_input(command: InputCommand, has_wtype: bool) {
    let status = match command {
        InputCommand::Move(x, y) => Command::new("ydotool")
            .args([
                "mousemove",
                "--absolute",
                "-x",
                &x.to_string(),
                "-y",
                &y.to_string(),
            ])
            .status(),
        InputCommand::Button(button, pressed) => {
            let base = button.saturating_sub(1) & 3;
            let code = if pressed { 0x40 | base } else { 0x80 | base };
            Command::new("ydotool")
                .args(["click", "--next-delay", "0", &format!("0x{code:02X}")])
                .status()
        }
        InputCommand::Scroll(amount, horizontal) => {
            let (x, y) = if horizontal { (amount, 0) } else { (0, amount) };
            Command::new("ydotool")
                .args([
                    "mousemove",
                    "--wheel",
                    "-x",
                    &x.to_string(),
                    "-y",
                    &y.to_string(),
                ])
                .status()
        }
        InputCommand::Key(keycode, pressed) => Command::new("ydotool")
            .args([
                "key",
                "--key-delay",
                "0",
                &format!("{keycode}:{}", u8::from(pressed)),
            ])
            .status(),
        InputCommand::Text(value) => {
            // Some compositors install wtype but do not expose its virtual
            // keyboard protocol. Fall back when execution fails as well.
            if has_wtype
                && Command::new("wtype")
                    .arg("--")
                    .arg(&value)
                    .status()
                    .is_ok_and(|status| status.success())
            {
                return;
            }
            if let Ok(mut child) = Command::new("ydotool")
                .args(["type", "--file", "-"])
                .stdin(Stdio::piped())
                .spawn()
                && let Some(mut stdin) = child.stdin.take()
            {
                let _ = stdin.write_all(value.as_bytes());
                drop(stdin);
                child.wait()
            } else {
                return;
            }
        }
    };
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => tracing::warn!(?status, "Wayland input command failed"),
        Err(error) => tracing::warn!(%error, "Wayland input command failed to start"),
    }
}

fn tool_exists(name: &str) -> bool {
    Command::new(name)
        .arg("--help")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success() || s.code().is_some())
        .unwrap_or(false)
}
