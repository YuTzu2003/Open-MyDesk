//! Screen video: GPU capture (DXGI desktop duplication), GPU scaling, and H.264
//! through Media Foundation, which reaches the NVIDIA, Intel and AMD encoders
//! and falls back to the Windows software encoder.
//!
//! Everything here belongs to the thread that created it.
use std::{
    mem::ManuallyDrop,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
/// H.264 level 5.2, the most that hardware encoders and decoders share.
const MAX_MACROBLOCKS_PER_SECOND: u64 = 2_073_600;
const MAX_WIDTH: u32 = 4096;
/// A still picture is sent a few more times so that it sharpens after motion.
const REFINE_FRAMES: u32 = 12;
/// How long a new encoder may take for its first picture.
const PATIENCE: Duration = Duration::from_millis(1500);

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct VideoSettings {
    /// Longest picture height to send; 0 keeps the native resolution.
    pub max_height: u32,
    pub fps: u32,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl VideoFormat {
    fn choose(desktop: (u32, u32), settings: VideoSettings) -> Self {
        let (width, height) = desktop;
        let mut scale = 1.0f64.min(MAX_WIDTH as f64 / width as f64);
        if settings.max_height > 0 {
            // Compared against the short side, so portrait screens match too.
            scale = scale.min(settings.max_height as f64 / width.min(height) as f64);
        }
        // NV12 needs even dimensions.
        let even = |v: u32| ((v as f64 * scale).round() as u32).max(64) & !1;
        let (width, height) = (even(width), even(height));
        let macroblocks = width.div_ceil(16) as u64 * height.div_ceil(16) as u64;
        let limit = (MAX_MACROBLOCKS_PER_SECOND / macroblocks) as u32;
        Self {
            width,
            height,
            fps: settings.fps.min(limit).max(1),
        }
    }

    /// Bits per second that keep desktop text clean. More frames per second
    /// cost less than proportionally, as neighbouring frames differ less.
    pub fn target_bitrate(self) -> u32 {
        let pixels = self.width as f64 * self.height as f64;
        let rate = pixels * 60.0 * 0.12 * (self.fps as f64 / 60.0).powf(0.7);
        (rate as u32).clamp(2_000_000, 60_000_000)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShape {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    /// Unmultiplied RGBA.
    pub rgba: Vec<u8>,
}

/// What changed since the previous call.
#[derive(Default)]
pub struct Capture {
    pub frame: Option<EncodedFrame>,
    /// Top-left corner in desktop pixels; `None` inside means hidden.
    pub cursor: Option<Option<(i32, i32)>>,
    pub shape: Option<CursorShape>,
    /// Time spent producing the frame, without waiting for the screen.
    pub work: Duration,
}

/// Marks an error as that of the encoder, which another one may not have, as
/// opposed to a screen that changed or went away.
#[derive(Debug)]
pub struct BrokenEncoder;

impl std::fmt::Display for BrokenEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("編碼器無法使用")
    }
}

pub struct EncodedFrame {
    pub data: Vec<u8>,
}

/// A decoded picture in NV12: full-size brightness, half-size color pairs.
#[derive(Default)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub luma: Vec<u8>,
    pub chroma: Vec<u8>,
}

#[cfg(windows)]
#[path = "windows.rs"]
mod backend;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod backend;
#[cfg(target_os = "linux")]
#[path = "unix.rs"]
mod backend;
#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
#[path = "unsupported.rs"]
mod backend;
pub mod recorder;
pub use backend::{Decoder, ScreenEncoder};

const VIDEO: u8 = 1;
const CURSOR: u8 = 2;
const CURSOR_SHAPE: u8 = 3;
const BLOCKED: u8 = 4;
const AUDIO: u8 = 5;

pub enum MediaMessage<'a> {
    Video {
        sequence: u32,
        /// Size of the remote desktop, which input coordinates refer to.
        desktop: (u32, u32),
        size: (u16, u16),
        data: &'a [u8],
    },
    Cursor(Option<(i32, i32)>),
    CursorShape(CursorShape),
    /// Whether the host is at its lock screen or an administrator prompt.
    Blocked(bool),
    /// Interleaved little-endian i16 PCM audio frames.
    Audio {
        sample_rate: u32,
        channels: u8,
        pcm: &'a [u8],
    },
}

pub fn video_message(
    sequence: u32,
    desktop: (u32, u32),
    format: VideoFormat,
    data: &[u8],
) -> Vec<u8> {
    let mut message = Vec::with_capacity(17 + data.len());
    message.push(VIDEO);
    message.extend(sequence.to_be_bytes());
    message.extend(desktop.0.to_be_bytes());
    message.extend(desktop.1.to_be_bytes());
    message.extend((format.width as u16).to_be_bytes());
    message.extend((format.height as u16).to_be_bytes());
    message.extend(data);
    message
}

pub fn cursor_message(position: Option<(i32, i32)>) -> Vec<u8> {
    let (x, y) = position.unwrap_or_default();
    let mut message = vec![CURSOR, position.is_some() as u8];
    message.extend(x.to_be_bytes());
    message.extend(y.to_be_bytes());
    message
}

pub fn cursor_shape_message(shape: &CursorShape) -> Vec<u8> {
    let mut message = vec![CURSOR_SHAPE];
    for value in [shape.width, shape.height, shape.hot_x, shape.hot_y] {
        message.extend(value.to_be_bytes());
    }
    message.extend(&shape.rgba);
    message
}

/// Viewers from before this message existed ignore it.
pub fn blocked_message(blocked: bool) -> Vec<u8> {
    vec![BLOCKED, blocked as u8]
}

pub fn audio_message(sample_rate: u32, channels: u8, pcm: &[i16]) -> Vec<u8> {
    let mut message = Vec::with_capacity(6 + pcm.len() * 2);
    message.push(AUDIO);
    message.extend(sample_rate.to_be_bytes());
    message.push(channels);
    for &sample in pcm {
        message.extend(sample.to_le_bytes());
    }
    message
}

impl<'a> MediaMessage<'a> {
    pub fn parse(message: &'a [u8]) -> Option<Self> {
        fn u16_at(data: &[u8], at: usize) -> Option<u16> {
            Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
        }
        fn u32_at(data: &[u8], at: usize) -> Option<u32> {
            Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
        }
        let (kind, body) = message.split_first()?;
        match *kind {
            VIDEO => {
                let size = (u16_at(body, 12)?, u16_at(body, 14)?);
                let valid = |v: u16| v >= 2 && v as u32 <= MAX_WIDTH && v % 2 == 0;
                if !valid(size.0) || !valid(size.1) {
                    return None;
                }
                Some(Self::Video {
                    sequence: u32_at(body, 0)?,
                    desktop: (u32_at(body, 4)?, u32_at(body, 8)?),
                    size,
                    data: &body[16..],
                })
            }
            CURSOR => {
                let position = (u32_at(body, 1)? as i32, u32_at(body, 5)? as i32);
                Some(Self::Cursor((body[0] == 1).then_some(position)))
            }
            CURSOR_SHAPE => {
                let (width, height) = (u16_at(body, 0)?, u16_at(body, 2)?);
                let rgba = body.get(8..)?;
                let expected = width as usize * height as usize * 4;
                if width > 256 || height > 256 || expected == 0 || rgba.len() != expected {
                    return None;
                }
                Some(Self::CursorShape(CursorShape {
                    width,
                    height,
                    hot_x: u16_at(body, 4)?,
                    hot_y: u16_at(body, 6)?,
                    rgba: rgba.to_vec(),
                }))
            }
            BLOCKED => match body {
                [reason] => Some(Self::Blocked(*reason != 0)),
                _ => None,
            },
            AUDIO => {
                let sample_rate = u32_at(body, 0)?;
                let channels = *body.get(4)?;
                let pcm = body.get(5..)?;
                if sample_rate == 0
                    || !(1..=2).contains(&channels)
                    || pcm.is_empty()
                    || pcm.len() % (channels as usize * 2) != 0
                {
                    return None;
                }
                Some(Self::Audio {
                    sample_rate,
                    channels,
                    pcm,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_respects_settings_and_codec_limits() {
        let choose = |desktop, max_height, fps| {
            let f = VideoFormat::choose(desktop, VideoSettings { max_height, fps });
            (f.width, f.height, f.fps)
        };
        assert_eq!(choose((3840, 2160), 1080, 60), (1920, 1080, 60));
        assert_eq!(choose((3840, 2160), 0, 60), (3840, 2160, 60));
        assert_eq!(choose((1920, 1080), 1440, 144), (1920, 1080, 144));
        // Never enlarged, always even, and within what H.264 can carry.
        assert_eq!(choose((1366, 768), 1080, 60), (1366, 768, 60));
        assert_eq!(choose((1080, 1920), 720, 60), (720, 1280, 60));
        assert_eq!(choose((3840, 2160), 0, 144).2, 64);
        assert!(choose((5120, 2160), 0, 60).0 <= MAX_WIDTH);
    }

    #[test]
    fn media_messages_round_trip_and_reject_garbage() {
        let format = VideoFormat {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let message = video_message(7, (3840, 2160), format, b"h264");
        assert!(matches!(
            MediaMessage::parse(&message),
            Some(MediaMessage::Video {
                sequence: 7,
                desktop: (3840, 2160),
                size: (1920, 1080),
                data: b"h264"
            })
        ));
        for position in [None, Some((-5, 900))] {
            assert!(matches!(
                MediaMessage::parse(&cursor_message(position)),
                Some(MediaMessage::Cursor(p)) if p == position
            ));
        }
        for reason in [false, true] {
            assert!(matches!(
                MediaMessage::parse(&blocked_message(reason)),
                Some(MediaMessage::Blocked(r)) if r == reason
            ));
        }
        let pcm = [100i16, -100, 300, -300];
        let audio_msg = audio_message(48000, 2, &pcm);
        assert!(matches!(
            MediaMessage::parse(&audio_msg),
            Some(MediaMessage::Audio {
                sample_rate: 48000,
                channels: 2,
                pcm: raw,
            }) if raw.len() == 8
        ));
        let shape = CursorShape {
            width: 2,
            height: 1,
            hot_x: 1,
            hot_y: 0,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        let message = cursor_shape_message(&shape);
        assert!(matches!(
            MediaMessage::parse(&message),
            Some(MediaMessage::CursorShape(s)) if s == shape
        ));
        for broken in [
            &message[..message.len() - 1],
            &message[..5],
            b"{}",
            b"",
            &[1u8; 12],
        ] {
            assert!(MediaMessage::parse(broken).is_none());
        }
    }
}
