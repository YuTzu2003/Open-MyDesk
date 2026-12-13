use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
            IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
            MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole,
            eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        },
    },
    core::GUID,
};

use super::resample_pcm;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Copy, Clone)]
enum SampleKind {
    I16,
    F32,
}

struct MixFormat {
    sample_rate: u32,
    channels: u16,
    kind: SampleKind,
}

unsafe fn parse_mix_format(fmt: *const WAVEFORMATEX) -> Result<MixFormat> {
    let wf = unsafe { &*fmt };
    let sample_rate = wf.nSamplesPerSec;
    let channels = wf.nChannels;
    let bits = wf.wBitsPerSample;
    let tag = wf.wFormatTag;
    let kind = if tag == WAVE_FORMAT_PCM as u16 && bits == 16 {
        SampleKind::I16
    } else if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
        SampleKind::F32
    } else if tag == WAVE_FORMAT_EXTENSIBLE {
        let ext = unsafe { &*(fmt as *const WAVEFORMATEXTENSIBLE) };
        let sub = ext.SubFormat;
        if sub == SUBTYPE_IEEE_FLOAT && bits == 32 {
            SampleKind::F32
        } else if sub == SUBTYPE_PCM && bits == 16 {
            SampleKind::I16
        } else {
            bail!("unsupported extensible audio format: {bits}-bit");
        }
    } else {
        bail!("unsupported audio format tag={tag} bits={bits}");
    };
    Ok(MixFormat {
        sample_rate,
        channels,
        kind,
    })
}

fn default_audio_client(loopback: bool) -> Result<(IAudioClient, MixFormat)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("IMMDeviceEnumerator")?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .context("GetDefaultAudioEndpoint")?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context("IAudioClient")?;
        let raw_fmt = client.GetMixFormat().context("GetMixFormat")?;
        let parsed = parse_mix_format(raw_fmt);
        let flags = if loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        // 100 ms buffer in 100-ns units
        let buffer_duration = 1_000_000i64;
        let init_res = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            buffer_duration,
            0,
            raw_fmt,
            None,
        );
        CoTaskMemFree(Some(raw_fmt.cast()));
        init_res.context("IAudioClient::Initialize")?;
        Ok((client, parsed?))
    }
}

/// Captures system playback audio via WASAPI loopback and invokes `on_chunk(sample_rate, channels, pcm_i16)`.
pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioCapture {
    pub fn start<F>(mut on_chunk: F) -> Result<Self>
    where
        F: FnMut(u32, u8, &[i16]) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);
        let thread = thread::Builder::new()
            .name("open-mydesk-audio-capture".to_owned())
            .spawn(move || {
                let setup = (|| -> Result<(IAudioClient, IAudioCaptureClient, MixFormat)> {
                    let (client, fmt) = default_audio_client(true)?;
                    let capture: IAudioCaptureClient =
                        unsafe { client.GetService() }.context("IAudioCaptureClient")?;
                    unsafe { client.Start() }.context("IAudioClient::Start")?;
                    Ok((client, capture, fmt))
                })();
                let (client, capture, fmt) = match setup {
                    Ok(v) => {
                        let _ = ready_tx.send(Ok(()));
                        v
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                let out_ch = fmt.channels.min(2).max(1) as u8;
                let chunk_samples = (fmt.sample_rate as usize / 50) * out_ch as usize; // 20ms
                let mut accum: Vec<i16> = Vec::with_capacity(chunk_samples * 2);
                let in_ch = fmt.channels as usize;

                while !stop_flag.load(Ordering::Relaxed) {
                    let mut packet_len = unsafe { capture.GetNextPacketSize() }.unwrap_or(0);
                    if packet_len == 0 {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    while packet_len > 0 && !stop_flag.load(Ordering::Relaxed) {
                        let mut data_ptr = std::ptr::null_mut();
                        let mut frames = 0u32;
                        let mut flags = 0u32;
                        let hr = unsafe {
                            capture.GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, None)
                        };
                        if hr.is_err() {
                            break;
                        }
                        let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                        if frames > 0 && !silent && !data_ptr.is_null() {
                            let total_in = frames as usize * in_ch;
                            match fmt.kind {
                                SampleKind::F32 => {
                                    let slice = unsafe {
                                        std::slice::from_raw_parts(data_ptr as *const f32, total_in)
                                    };
                                    for frame in slice.chunks_exact(in_ch) {
                                        for c in 0..out_ch as usize {
                                            let s = (frame[c] * 32767.0).clamp(-32768.0, 32767.0)
                                                as i16;
                                            accum.push(s);
                                        }
                                    }
                                }
                                SampleKind::I16 => {
                                    let slice = unsafe {
                                        std::slice::from_raw_parts(data_ptr as *const i16, total_in)
                                    };
                                    for frame in slice.chunks_exact(in_ch) {
                                        for c in 0..out_ch as usize {
                                            accum.push(frame[c]);
                                        }
                                    }
                                }
                            }
                        } else if frames > 0 {
                            accum.resize(accum.len() + frames as usize * out_ch as usize, 0);
                        }
                        let _ = unsafe { capture.ReleaseBuffer(frames) };
                        while accum.len() >= chunk_samples {
                            let has_sound = accum[..chunk_samples].iter().any(|&s| s.abs() >= 8);
                            if has_sound {
                                on_chunk(fmt.sample_rate, out_ch, &accum[..chunk_samples]);
                            }
                            accum.drain(..chunk_samples);
                        }
                        packet_len = unsafe { capture.GetNextPacketSize() }.unwrap_or(0);
                    }
                }
                let _ = unsafe { client.Stop() };
            })
            .context("spawn audio capture thread")?;
        ready_rx.recv().context("audio capture init")??;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Plays received PCM audio on the viewer's default playback device.
pub struct AudioPlayer {
    queue: Arc<Mutex<VecDeque<i16>>>,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    dst_rate: u32,
    dst_ch: u8,
    thread: Option<JoinHandle<()>>,
}

impl AudioPlayer {
    pub fn start() -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(Mutex::new(VecDeque::<i16>::new()));
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(u32, u8)>>(1);

        let stop_flag = stop.clone();
        let queue_ref = queue.clone();
        let thread = thread::Builder::new()
            .name("open-mydesk-audio-play".to_owned())
            .spawn(move || {
                let setup = (|| -> Result<(IAudioClient, IAudioRenderClient, MixFormat, u32)> {
                    let (client, fmt) = default_audio_client(false)?;
                    let buffer_frames =
                        unsafe { client.GetBufferSize() }.context("GetBufferSize")?;
                    let render: IAudioRenderClient =
                        unsafe { client.GetService() }.context("IAudioRenderClient")?;
                    unsafe { client.Start() }.context("IAudioClient::Start")?;
                    Ok((client, render, fmt, buffer_frames))
                })();
                let (client, render, fmt, buffer_frames) = match setup {
                    Ok(v) => {
                        let out_ch = v.2.channels.min(2).max(1) as u8;
                        let _ = ready_tx.send(Ok((v.2.sample_rate, out_ch)));
                        v
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                let dst_ch = fmt.channels as usize;
                let src_ch = dst_ch.min(2).max(1);
                // Cap queue at ~160 ms to keep latency low.
                let max_queue = (fmt.sample_rate as usize / 6) * src_ch;

                while !stop_flag.load(Ordering::Relaxed) {
                    let padding = unsafe { client.GetCurrentPadding() }.unwrap_or(0);
                    let avail = buffer_frames.saturating_sub(padding) as usize;
                    if avail == 0 {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    let mut q = queue_ref.lock().unwrap_or_else(|p| p.into_inner());
                    if q.len() > max_queue {
                        let excess = q.len() - max_queue;
                        q.drain(..excess);
                    }
                    let ready_frames = (q.len() / src_ch).min(avail);
                    if ready_frames == 0 {
                        drop(q);
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    let Ok(data_ptr) = (unsafe { render.GetBuffer(ready_frames as u32) }) else {
                        drop(q);
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    if data_ptr.is_null() {
                        drop(q);
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    match fmt.kind {
                        SampleKind::F32 => {
                            let out = unsafe {
                                std::slice::from_raw_parts_mut(
                                    data_ptr as *mut f32,
                                    ready_frames * dst_ch,
                                )
                            };
                            for frame in out.chunks_exact_mut(dst_ch) {
                                for c in 0..src_ch {
                                    let s = q.pop_front().unwrap_or(0) as f32 / 32768.0;
                                    frame[c] = s;
                                }
                                for c in src_ch..dst_ch {
                                    frame[c] = 0.0;
                                }
                            }
                        }
                        SampleKind::I16 => {
                            let out = unsafe {
                                std::slice::from_raw_parts_mut(
                                    data_ptr as *mut i16,
                                    ready_frames * dst_ch,
                                )
                            };
                            for frame in out.chunks_exact_mut(dst_ch) {
                                for c in 0..src_ch {
                                    frame[c] = q.pop_front().unwrap_or(0);
                                }
                                for c in src_ch..dst_ch {
                                    frame[c] = 0;
                                }
                            }
                        }
                    }
                    drop(q);
                    let _ = unsafe { render.ReleaseBuffer(ready_frames as u32, 0) };
                }
                let _ = unsafe { client.Stop() };
            })
            .context("spawn audio playback thread")?;

        let (dst_rate, dst_ch) = ready_rx.recv().context("audio playback init")??;
        Ok(Self {
            queue,
            muted,
            stop,
            dst_rate,
            dst_ch,
            thread: Some(thread),
        })
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        if muted {
            self.queue.lock().unwrap_or_else(|p| p.into_inner()).clear();
        }
    }

    pub fn push_pcm_bytes(&self, sample_rate: u32, channels: u8, pcm: &[u8]) {
        if self.muted.load(Ordering::Relaxed) {
            return;
        }
        let mut samples = Vec::with_capacity(pcm.len() / 2);
        for pair in pcm.chunks_exact(2) {
            samples.push(i16::from_le_bytes([pair[0], pair[1]]));
        }
        let resampled = resample_pcm(&samples, sample_rate, channels, self.dst_rate, self.dst_ch);
        let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
        q.extend(resampled);
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
