//! MP4 screen recorder on the viewer side using Windows Media Foundation (`IMFSinkWriter`).
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use chrono::Local;

pub fn default_recording_path(fallback_dir: Option<&Path>) -> Result<PathBuf> {
    let base = directories::UserDirs::new()
        .and_then(|u| u.video_dir().map(|p| p.join("Open-MyDesk")))
        .or_else(|| fallback_dir.map(|d| d.join("recordings")))
        .context("找不到錄影儲存資料夾")?;
    std::fs::create_dir_all(&base).with_context(|| format!("建立資料夾 {}", base.display()))?;
    let name = format!("錄影_{}.mp4", Local::now().format("%Y%m%d_%H%M%S"));
    Ok(base.join(name))
}

/// Converts RGBA8 pixels into NV12 (luma + interleaved UV chroma) with even dimensions.
pub fn rgba_to_nv12(width: usize, height: usize, rgba: &[u8]) -> (usize, usize, Vec<u8>, Vec<u8>) {
    let w = (width & !1).max(2);
    let h = (height & !1).max(2);
    let mut luma = vec![16u8; w * h];
    let mut chroma = vec![128u8; w * (h / 2)];
    if rgba.len() < width * height * 4 {
        return (w, h, luma, chroma);
    }
    for y in 0..h {
        let row_off = y * width * 4;
        let luma_off = y * w;
        for x in 0..w {
            let p = row_off + x * 4;
            let r = rgba[p] as i32;
            let g = rgba[p + 1] as i32;
            let b = rgba[p + 2] as i32;
            let y_val = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            luma[luma_off + x] = y_val.clamp(0, 255) as u8;
            if y % 2 == 0 && x % 2 == 0 {
                let u_val = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let v_val = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                let c_off = (y / 2) * w + x;
                chroma[c_off] = u_val.clamp(0, 255) as u8;
                chroma[c_off + 1] = v_val.clamp(0, 255) as u8;
            }
        }
    }
    (w, h, luma, chroma)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::{
        Win32::{
            Media::MediaFoundation::{
                IMFSinkWriter, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
                MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
                MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
                MFCreateSinkWriterFromURL, MFMediaType_Video, MFSTARTUP_LITE, MFStartup,
                MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
            },
            System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
        },
        core::HSTRING,
    };

    fn pack_u64(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | (lo as u64)
    }

    pub struct ScreenRecorder {
        writer: IMFSinkWriter,
        stream_index: u32,
        width: usize,
        height: usize,
        started_at: Instant,
        last_pts_100ns: i64,
        pub path: PathBuf,
    }

    // COM is initialized with COINIT_MULTITHREADED and access is serialized by Mutex.
    unsafe impl Send for ScreenRecorder {}

    impl ScreenRecorder {
        pub fn start(path: PathBuf, width: usize, height: usize) -> Result<Self> {
            let width = (width & !1).max(2);
            let height = (height & !1).max(2);
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, MFSTARTUP_LITE).context("Media Foundation 無法啟動")?;

                let url = HSTRING::from(path.as_os_str());
                let writer = MFCreateSinkWriterFromURL(&url, None, None)
                    .context("無法建立 MP4 錄影檔")?;

                let out_type = MFCreateMediaType()?;
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
                out_type.SetUINT32(&MF_MT_AVG_BITRATE, 8_000_000)?;
                out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width as u32, height as u32))?;
                out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(60, 1))?;
                out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
                let stream_index = writer.AddStream(&out_type)?;

                let in_type = MFCreateMediaType()?;
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width as u32, height as u32))?;
                in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(60, 1))?;
                in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))?;
                writer.SetInputMediaType(stream_index, &in_type, None)?;

                writer.BeginWriting()?;
                Ok(Self {
                    writer,
                    stream_index,
                    width,
                    height,
                    started_at: Instant::now(),
                    last_pts_100ns: -1,
                    path,
                })
            }
        }

        pub fn write_nv12(
            &mut self,
            src_w: usize,
            src_h: usize,
            luma: &[u8],
            chroma: &[u8],
        ) -> Result<()> {
            let y_size = self.width * self.height;
            let uv_size = self.width * (self.height / 2);
            let total = y_size + uv_size;

            let mut pts = (self.started_at.elapsed().as_nanos() / 100) as i64;
            if pts <= self.last_pts_100ns {
                pts = self.last_pts_100ns + 166_667; // at least 1/60s step
            }
            let duration = if self.last_pts_100ns >= 0 {
                (pts - self.last_pts_100ns).max(10_000)
            } else {
                166_667
            };
            self.last_pts_100ns = pts;

            unsafe {
                let buffer = MFCreateMemoryBuffer(total as u32)?;
                let mut ptr = std::ptr::null_mut();
                buffer.Lock(&mut ptr, None, None)?;
                let dst = std::slice::from_raw_parts_mut(ptr, total);
                if src_w == self.width
                    && src_h == self.height
                    && luma.len() >= y_size
                    && chroma.len() >= uv_size
                {
                    dst[..y_size].copy_from_slice(&luma[..y_size]);
                    dst[y_size..total].copy_from_slice(&chroma[..uv_size]);
                } else {
                    dst[..y_size].fill(16);
                    dst[y_size..total].fill(128);
                    let copy_w = src_w.min(self.width);
                    let copy_h = src_h.min(self.height);
                    for row in 0..copy_h {
                        if let Some(src_row) = luma.get(row * src_w..row * src_w + copy_w) {
                            dst[row * self.width..row * self.width + copy_w]
                                .copy_from_slice(src_row);
                        }
                    }
                    for row in 0..(copy_h / 2) {
                        if let Some(src_row) = chroma.get(row * src_w..row * src_w + copy_w) {
                            let off = y_size + row * self.width;
                            dst[off..off + copy_w].copy_from_slice(src_row);
                        }
                    }
                }
                buffer.Unlock()?;
                buffer.SetCurrentLength(total as u32)?;

                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(pts)?;
                sample.SetSampleDuration(duration)?;
                self.writer.WriteSample(self.stream_index, &sample)?;
            }
            Ok(())
        }

        pub fn finish(self) -> Result<PathBuf> {
            unsafe { self.writer.Finalize()? };
            Ok(self.path)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use anyhow::bail;

    pub struct ScreenRecorder {
        pub path: PathBuf,
    }

    // COM is initialized with COINIT_MULTITHREADED and access is serialized by Mutex.
    unsafe impl Send for ScreenRecorder {}

    impl ScreenRecorder {
        pub fn start(_path: PathBuf, _width: usize, _height: usize) -> Result<Self> {
            bail!("目前僅支援在 Windows 上進行 MP4 螢幕錄影")
        }

        pub fn write_nv12(
            &mut self,
            _src_w: usize,
            _src_h: usize,
            _luma: &[u8],
            _chroma: &[u8],
        ) -> Result<()> {
            Ok(())
        }

        pub fn finish(self) -> Result<PathBuf> {
            Ok(self.path)
        }
    }
}

pub use imp::ScreenRecorder;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_converts_to_even_nv12_dimensions() {
        let rgba = vec![255u8; 4 * 3 * 4]; // 4x3 white
        let (w, h, luma, chroma) = rgba_to_nv12(4, 3, &rgba);
        assert_eq!((w, h), (4, 2));
        assert_eq!(luma.len(), 8);
        assert_eq!(chroma.len(), 4);
    }
}
