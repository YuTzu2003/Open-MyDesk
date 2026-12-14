use super::*;
use openh264::{
    OpenH264API,
    decoder::Decoder as H264Decoder,
    encoder::{BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode},
    formats::{RgbaSliceU8, YUVBuffer, YUVSource},
};

#[path = "../app/unix/wayland.rs"]
#[allow(dead_code)]
mod wayland;
#[path = "../app/unix/x11.rs"]
mod x11;

fn capture() -> Result<image::RgbaImage> {
    if wayland::is_wayland() {
        wayland::capture()
    } else {
        x11::capture()
    }
}

pub struct Decoder(H264Decoder);

impl Decoder {
    pub fn new() -> Result<Self> {
        H264Decoder::new()
            .map(Self)
            .map_err(|e| anyhow::anyhow!("H.264 decoder: {e}"))
    }

    pub fn decode(
        &mut self,
        data: &[u8],
        size: (usize, usize),
        picture: &mut Picture,
    ) -> Result<bool> {
        let Some(yuv) = self
            .0
            .decode(data)
            .map_err(|e| anyhow::anyhow!("H.264 decode: {e}"))?
        else {
            return Ok(false);
        };
        let (width, height) = yuv.dimensions();
        ensure!(
            (width, height) == size,
            "H.264 frame dimensions do not match"
        );
        let (ys, us, vs) = yuv.strides();
        picture.width = width;
        picture.height = height;
        picture.luma.resize(width * height, 0);
        picture.chroma.resize(width * height / 2, 0);
        for y in 0..height {
            picture.luma[y * width..(y + 1) * width]
                .copy_from_slice(&yuv.y()[y * ys..y * ys + width]);
        }
        for y in 0..height / 2 {
            for x in 0..width / 2 {
                let pos = y * width + x * 2;
                picture.chroma[pos] = yuv.u()[y * us + x];
                picture.chroma[pos + 1] = yuv.v()[y * vs + x];
            }
        }
        Ok(true)
    }
}

pub struct ScreenEncoder {
    settings: VideoSettings,
    format: VideoFormat,
    desktop: (u32, u32),
    encoder: Encoder,
    last_frame: Option<Instant>,
    delivered: bool,
    bitrate: u32,
    requested_bitrate: u32,
}

fn make_encoder(format: VideoFormat, bitrate: u32) -> Result<Encoder> {
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(bitrate))
        .max_frame_rate(FrameRate::from_hz(format.fps as f32))
        .intra_frame_period(IntraFramePeriod::from_num_frames(
            format.fps.saturating_mul(5),
        ))
        .rate_control_mode(RateControlMode::Bitrate);
    Encoder::with_api_config(OpenH264API::from_source(), config)
        .map_err(|e| anyhow::anyhow!("H.264 encoder: {e}"))
}

impl ScreenEncoder {
    pub fn new(settings: VideoSettings, _: &[String]) -> Result<Self> {
        let image = capture()?;
        let desktop = image.dimensions();
        ensure!(desktop.0 >= 2 && desktop.1 >= 2, "screen unavailable");
        let format = VideoFormat::choose(desktop, settings);
        let bitrate = format.target_bitrate();
        let encoder = make_encoder(format, bitrate)?;
        Ok(Self {
            settings,
            format,
            desktop,
            encoder,
            last_frame: None,
            delivered: false,
            bitrate,
            requested_bitrate: bitrate,
        })
    }
    pub fn outdated(&self, settings: VideoSettings) -> bool {
        self.settings.max_height != settings.max_height || self.settings.fps != settings.fps
    }
    pub fn desktop(&self) -> (u32, u32) {
        self.desktop
    }
    pub fn delivered(&self) -> bool {
        self.delivered
    }
    pub fn format(&self) -> VideoFormat {
        self.format
    }
    pub fn encoder_name(&self) -> &str {
        "OpenH264"
    }
    pub fn set_bitrate(&mut self, bitrate: u32) {
        self.requested_bitrate = bitrate.max(100_000);
    }
    pub fn next(&mut self, keyframe: bool) -> Result<Capture> {
        if let Some(last) = self.last_frame {
            let interval = Duration::from_secs_f64(1.0 / self.format.fps as f64);
            if let Some(wait) = interval.checked_sub(last.elapsed()) {
                std::thread::sleep(wait);
            }
        }
        let started = Instant::now();
        if self.requested_bitrate.abs_diff(self.bitrate) > self.bitrate / 4 {
            self.encoder = make_encoder(self.format, self.requested_bitrate)?;
            self.bitrate = self.requested_bitrate;
        }
        let image = capture()?;
        ensure!(
            image.dimensions() == self.desktop,
            "screen dimensions changed"
        );
        let image = if image.dimensions() == (self.format.width, self.format.height) {
            image
        } else {
            image::imageops::resize(
                &image,
                self.format.width,
                self.format.height,
                image::imageops::FilterType::Triangle,
            )
        };
        let source = RgbaSliceU8::new(
            image.as_raw(),
            (self.format.width as usize, self.format.height as usize),
        );
        let yuv = YUVBuffer::from_rgba8_source(source);
        if keyframe {
            self.encoder.force_intra_frame();
        }
        let data = self
            .encoder
            .encode(&yuv)
            .map_err(|e| anyhow::anyhow!("H.264 encode: {e}"))?
            .to_vec();
        self.last_frame = Some(started);
        if data.is_empty() {
            return Ok(Capture::default());
        }
        self.delivered = true;
        Ok(Capture {
            frame: Some(EncodedFrame { data }),
            work: started.elapsed(),
            ..Capture::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_h264_round_trip_preserves_frame_size() {
        let format = VideoFormat {
            width: 64,
            height: 64,
            fps: 15,
        };
        let mut encoder = make_encoder(format, 500_000).unwrap();
        let pixels = vec![128u8; 64 * 64 * 4];
        let rgba = RgbaSliceU8::new(&pixels, (64, 64));
        let yuv = YUVBuffer::from_rgba8_source(rgba);
        let bytes = encoder.encode(&yuv).unwrap().to_vec();
        let mut decoder = Decoder::new().unwrap();
        let mut picture = Picture::default();
        assert!(decoder.decode(&bytes, (64, 64), &mut picture).unwrap());
        assert_eq!((picture.width, picture.height), (64, 64));
        assert_eq!(picture.luma.len(), 64 * 64);
        assert_eq!(picture.chroma.len(), 64 * 64 / 2);
    }
}
