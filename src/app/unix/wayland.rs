use std::{io::Write, process::{Command, Stdio}};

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
        .args(["-t", "png", "-"])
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
    has_ydotool: bool,
    has_wtype: bool,
}

impl WaylandInput {
    pub fn try_new() -> Option<Self> {
        let has_ydotool = tool_exists("ydotool");
        let has_wtype = tool_exists("wtype");
        (has_ydotool || has_wtype).then_some(Self { has_ydotool, has_wtype })
    }

    pub fn move_mouse(&self, x: i32, y: i32) {
        if self.has_ydotool {
            let _ = Command::new("ydotool")
                .args(["mousemove", "--absolute", "-x", &x.to_string(), "-y", &y.to_string()])
                .status();
        }
    }

    /// `button`: 1 left, 2 right, 3 middle. `pressed`: true=down, false=up.
    pub fn button(&self, button: u32, pressed: bool) {
        if !self.has_ydotool {
            return;
        }
        // ydotool click code: 0x40 (down) | 0x80 (up) | button-1 (0..2)
        let base = (button.saturating_sub(1)) & 0x03;
        let code = if pressed { 0x40 | base } else { 0x80 | base };
        let _ = Command::new("ydotool")
            .args(["click", &format!("0x{code:02X}")])
            .status();
    }

    pub fn scroll(&self, amount: i32, horizontal: bool) {
        if !self.has_ydotool || amount == 0 {
            return;
        }
        let axis = if horizontal { "hscroll" } else { "wheel" };
        let _ = Command::new("ydotool")
            .args([axis, &amount.to_string()])
            .status();
    }

    /// `keycode` is a Linux evdev code (e.g. KEY_A = 30). `pressed`: down/up.
    pub fn key(&self, keycode: u32, pressed: bool) {
        if !self.has_ydotool {
            return;
        }
        let suffix = if pressed { 1 } else { 0 };
        let _ = Command::new("ydotool")
            .args(["key", &format!("{keycode}:{suffix}")])
            .status();
    }

    pub fn text(&self, value: &str) {
        if self.has_wtype {
            let _ = Command::new("wtype").arg(value).status();
        } else if self.has_ydotool {
            if let Ok(mut child) = Command::new("ydotool")
                .args(["type", "--file", "-"])
                .stdin(Stdio::piped())
                .spawn()
                && let Some(mut stdin) = child.stdin.take()
            {
                let _ = stdin.write_all(value.as_bytes());
                drop(stdin);
                let _ = child.wait();
            }
        }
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
