//! System audio capture (host loopback) and playback (viewer).
//!
//! Audio is transported as interleaved 16-bit little-endian PCM in 20 ms chunks
//! with silence suppression so idle sessions use zero audio bandwidth.

#[cfg(windows)]
#[path = "windows.rs"]
mod backend;
#[cfg(unix)]
#[path = "unix.rs"]
mod backend;

pub use backend::{AudioCapture, AudioPlayer};

/// Resamples interleaved i16 PCM from `(src_rate, src_ch)` to `(dst_rate, dst_ch)`.
pub fn resample_pcm(
    input: &[i16],
    src_rate: u32,
    src_ch: u8,
    dst_rate: u32,
    dst_ch: u8,
) -> Vec<i16> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 || src_ch == 0 || dst_ch == 0 {
        return Vec::new();
    }
    let src_ch = src_ch as usize;
    let dst_ch = dst_ch as usize;
    let src_frames = input.len() / src_ch;
    if src_frames == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate && src_ch == dst_ch {
        return input.to_vec();
    }
    let dst_frames = ((src_frames as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * dst_ch);
    let ratio = src_frames as f64 / dst_frames as f64;
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx0 = (pos as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = pos - idx0 as f64;
        for ch in 0..dst_ch {
            let s_ch = ch.min(src_ch - 1);
            let s0 = if src_ch == 2 && dst_ch == 1 {
                (input[idx0 * 2] as f64 + input[idx0 * 2 + 1] as f64) * 0.5
            } else {
                input[idx0 * src_ch + s_ch] as f64
            };
            let s1 = if src_ch == 2 && dst_ch == 1 {
                (input[idx1 * 2] as f64 + input[idx1 * 2 + 1] as f64) * 0.5
            } else {
                input[idx1 * src_ch + s_ch] as f64
            };
            let val = s0 + (s1 - s0) * frac;
            out.push(val.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_identity_and_mono_to_stereo() {
        let pcm = vec![100, -100, 200, -200];
        assert_eq!(resample_pcm(&pcm, 48000, 2, 48000, 2), pcm);
        let mono = vec![500, -500];
        assert_eq!(
            resample_pcm(&mono, 48000, 1, 48000, 2),
            vec![500, 500, -500, -500]
        );
    }
}
