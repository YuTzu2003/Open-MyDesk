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
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        Media::MediaFoundation::*,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        },
        System::Variant::VARIANT,
    },
    core::{GUID, Interface},
};

/// H.264 level 5.2, the most that hardware encoders and decoders share.
const MAX_MACROBLOCKS_PER_SECOND: u64 = 2_073_600;
const MAX_WIDTH: u32 = 4096;
/// A still picture is sent a few more times so that it sharpens after motion.
const REFINE_FRAMES: u32 = 12;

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
        let rate = pixels * 60.0 * 0.1 * (self.fps as f64 / 60.0).powf(0.7);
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

pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
}

/// Initializes COM and Media Foundation for the calling thread.
fn start_media() -> Result<()> {
    unsafe {
        // Already initialized in another mode is fine: these APIs accept both.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE).context("Media Foundation 無法啟動")
    }
}

fn create_device(adapter: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let adapter: Option<IDXGIAdapter> = adapter.map(|a| a.cast()).transpose()?;
    let kind = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE
    };
    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            adapter.as_ref(),
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device: ID3D11Device = device.context("沒有 D3D11 裝置")?;
    // Media Foundation uses the device from its own threads.
    unsafe {
        let _ = device
            .cast::<ID3D11Multithread>()?
            .SetMultithreadProtected(true);
    }
    Ok((device, context.context("沒有 D3D11 環境")?))
}

fn device_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager> {
    unsafe {
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.context("沒有裝置管理員")?;
        manager.ResetDevice(device, token)?;
        Ok(manager)
    }
}

fn texture(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    bind: u32,
    staging: bool,
) -> Result<ID3D11Texture2D> {
    let description = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: if staging {
            D3D11_USAGE_STAGING
        } else {
            D3D11_USAGE_DEFAULT
        },
        BindFlags: bind,
        CPUAccessFlags: if staging {
            D3D11_CPU_ACCESS_READ.0 as u32
        } else {
            0
        },
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&description, None, Some(&mut texture))? };
    texture.context("無法建立貼圖")
}

// ---------------------------------------------------------------------------
// Capture

pub struct ScreenEncoder {
    settings: VideoSettings,
    format: VideoFormat,
    desktop: (u32, u32),
    origin: (i32, i32),
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    duplication: Option<IDXGIOutputDuplication>,
    converter: Converter,
    encoder: Encoder,
    refine_left: u32,
    has_picture: bool,
    frame_index: u64,
    last_frame: Option<Instant>,
}

impl ScreenEncoder {
    pub fn new(settings: VideoSettings) -> Result<Self> {
        start_media()?;
        let (adapter, output) = primary_output()?;
        let (device, context) = create_device(Some(&adapter))?;
        let (desktop, origin) = desktop_area(&output)?;
        let format = VideoFormat::choose(desktop, settings);
        let converter = Converter::new(&device, &context, desktop, format)?;
        let encoder = Encoder::new(&device, &context, format)?;
        let mut this = Self {
            settings,
            format,
            desktop,
            origin,
            device,
            context,
            output,
            duplication: None,
            converter,
            encoder,
            refine_left: 0,
            has_picture: false,
            frame_index: 0,
            last_frame: None,
        };
        this.duplicate()?;
        Ok(this)
    }

    pub fn format(&self) -> VideoFormat {
        self.format
    }

    pub fn desktop(&self) -> (u32, u32) {
        self.desktop
    }

    pub fn encoder_name(&self) -> &str {
        &self.encoder.name
    }

    pub fn set_bitrate(&mut self, bits_per_second: u32) {
        self.encoder.set_bitrate(bits_per_second);
    }

    fn duplicate(&mut self) -> Result<()> {
        self.duplication = None;
        self.duplication =
            Some(unsafe { self.output.DuplicateOutput(&self.device) }.context("無法擷取桌面")?);
        Ok(())
    }

    /// Waits for the next moment a frame is due, then returns what changed.
    /// An error means the screen changed shape or went away: create a new one.
    pub fn next(&mut self, keyframe: bool) -> Result<Capture> {
        let interval = Duration::from_secs_f64(1.0 / self.format.fps as f64);
        if let Some(last) = self.last_frame {
            // Slightly early, so that a 60 Hz screen is not sampled at 30.
            let due = last + interval.mul_f64(0.85);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        let mut capture = Capture::default();
        let changed = self.acquire(&mut capture, keyframe)?;
        if changed {
            self.refine_left = REFINE_FRAMES;
        }
        if !self.has_picture || !(changed || keyframe || self.refine_left > 0) {
            return Ok(capture);
        }
        if !changed {
            self.refine_left = self.refine_left.saturating_sub(1);
        }
        let started = Instant::now();
        self.last_frame = Some(started);
        let picture = self.converter.convert()?;
        capture.frame =
            self.encoder
                .encode(picture, self.frame_index, keyframe || self.frame_index == 0)?;
        self.frame_index += 1;
        capture.work = started.elapsed();
        Ok(capture)
    }

    /// Copies the newest desktop picture, if there is one.
    fn acquire(&mut self, capture: &mut Capture, keyframe: bool) -> Result<bool> {
        let duplication = self.duplication.as_ref().context("沒有桌面擷取")?;
        let hurry = keyframe && self.has_picture;
        let wait = if hurry { 0 } else { 1000 / self.format.fps + 8 };
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        match unsafe { duplication.AcquireNextFrame(wait, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
            Err(error) => return Err(error).context("桌面擷取中斷"),
        }
        if info.LastMouseUpdateTime != 0 {
            let position = info.PointerPosition;
            capture.cursor = Some(
                position
                    .Visible
                    .as_bool()
                    .then_some((position.Position.x, position.Position.y)),
            );
        }
        if info.PointerShapeBufferSize > 0 {
            capture.shape = cursor_shape(duplication, info.PointerShapeBufferSize);
        }
        // A pure pointer move carries no new picture.
        let changed = info.LastPresentTime != 0 || !self.has_picture;
        let copied = (|| {
            if changed {
                let screen: ID3D11Texture2D = resource.context("沒有桌面畫面")?.cast()?;
                unsafe { self.context.CopyResource(&self.converter.desktop, &screen) };
            }
            Ok::<_, anyhow::Error>(())
        })();
        unsafe { duplication.ReleaseFrame()? };
        copied?;
        self.has_picture = true;
        Ok(changed)
    }

    /// True when the settings or the screen no longer match this encoder.
    pub fn outdated(&self, settings: VideoSettings) -> bool {
        settings != self.settings
            || desktop_area(&self.output).ok() != Some((self.desktop, self.origin))
    }
}

fn primary_output() -> Result<(IDXGIAdapter1, IDXGIOutput1)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut first = None;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else {
                break;
            };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else {
                    break;
                };
                let area = output.GetDesc()?.DesktopCoordinates;
                let output: IDXGIOutput1 = output.cast()?;
                // Windows places the primary screen at the origin.
                if area.left == 0 && area.top == 0 {
                    return Ok((adapter, output));
                }
                first.get_or_insert((adapter.clone(), output));
            }
        }
        first.context("找不到螢幕")
    }
}

fn desktop_area(output: &IDXGIOutput1) -> Result<((u32, u32), (i32, i32))> {
    let description = unsafe { output.GetDesc()? };
    ensure!(
        description.Rotation.0 <= DXGI_MODE_ROTATION_IDENTITY.0,
        "旋轉的螢幕改用相容模式"
    );
    let area = description.DesktopCoordinates;
    Ok((
        (
            (area.right - area.left) as u32,
            (area.bottom - area.top) as u32,
        ),
        (area.left, area.top),
    ))
}

fn cursor_shape(duplication: &IDXGIOutputDuplication, size: u32) -> Option<CursorShape> {
    let mut buffer = vec![0u8; size as usize];
    let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
    let mut needed = 0;
    unsafe {
        duplication
            .GetFramePointerShape(size, buffer.as_mut_ptr().cast(), &mut needed, &mut info)
            .ok()?;
    }
    convert_cursor(
        info.Type,
        info.Width as usize,
        info.Height as usize,
        info.Pitch as usize,
        (info.HotSpot.x, info.HotSpot.y),
        &buffer,
    )
}

/// Turns the three Windows pointer formats into plain RGBA. Pixels that invert
/// the screen cannot be expressed that way; they become white with a black
/// outline, which stays visible on any background.
fn convert_cursor(
    kind: u32,
    width: usize,
    mut height: usize,
    pitch: usize,
    hot: (i32, i32),
    data: &[u8],
) -> Option<CursorShape> {
    let monochrome = kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
    let masked = kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32;
    if monochrome {
        height /= 2; // an AND mask stacked on an XOR mask
    }
    let rows = if monochrome { height * 2 } else { height };
    if width == 0 || height == 0 || width > 256 || height > 256 || data.len() < pitch * rows {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    let mut inverted = vec![false; width * height];
    for y in 0..height {
        for x in 0..width {
            let pixel = &mut rgba[(y * width + x) * 4..][..4];
            if monochrome {
                let bit = |row: usize| data[row * pitch + x / 8] >> (7 - x % 8) & 1 == 1;
                match (bit(y), bit(y + height)) {
                    (false, false) => pixel.copy_from_slice(&[0, 0, 0, 255]),
                    (false, true) => pixel.copy_from_slice(&[255; 4]),
                    (true, false) => {}
                    (true, true) => inverted[y * width + x] = true,
                }
            } else {
                let source = &data[y * pitch + x * 4..][..4];
                let color = [source[2], source[1], source[0]];
                if !masked {
                    pixel[..3].copy_from_slice(&color);
                    pixel[3] = source[3];
                } else if source[3] == 0 {
                    pixel[..3].copy_from_slice(&color);
                    pixel[3] = 255;
                } else if color != [0; 3] {
                    inverted[y * width + x] = true;
                }
            }
        }
    }
    for y in 0..height {
        for x in 0..width {
            if !inverted[y * width + x] {
                continue;
            }
            for ny in y.saturating_sub(1)..(y + 2).min(height) {
                for nx in x.saturating_sub(1)..(x + 2).min(width) {
                    let index = ny * width + nx;
                    if !inverted[index] && rgba[index * 4 + 3] == 0 {
                        rgba[index * 4 + 3] = 255;
                    }
                }
            }
            rgba[(y * width + x) * 4..][..4].copy_from_slice(&[255; 4]);
        }
    }
    Some(CursorShape {
        width: width as u16,
        height: height as u16,
        hot_x: hot.0.clamp(0, width as i32) as u16,
        hot_y: hot.1.clamp(0, height as i32) as u16,
        rgba,
    })
}

/// Scales the desktop and converts it to NV12 on the GPU.
struct Converter {
    desktop: ID3D11Texture2D,
    context: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    // The encoder may still read one picture while the next is drawn.
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    turn: usize,
}

impl Converter {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        desktop_size: (u32, u32),
        format: VideoFormat,
    ) -> Result<Self> {
        let desktop = texture(
            device,
            desktop_size,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET.0 as u32,
            false,
        )?;
        let video: ID3D11VideoDevice = device.cast()?;
        let context: ID3D11VideoContext = context.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: format.fps,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: desktop_size.0,
            InputHeight: desktop_size.1,
            OutputFrameRate: rate,
            OutputWidth: format.width,
            OutputHeight: format.height,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        unsafe {
            let enumerator = video.CreateVideoProcessorEnumerator(&content)?;
            let processor = video.CreateVideoProcessor(&enumerator, 0)?;
            // Full-range RGB in; BT.709 studio-range YUV out, as the viewer's
            // shader expects.
            context.VideoProcessorSetStreamColorSpace(
                &processor,
                0,
                &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 },
            );
            context.VideoProcessorSetOutputColorSpace(
                &processor,
                &D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: 1 << 2 | 1 << 4,
                },
            );
            // Drivers may otherwise "enhance" the desktop.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let mut input = None;
            video.CreateVideoProcessorInputView(
                &desktop,
                &enumerator,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                },
                Some(&mut input),
            )?;
            let mut outputs = Vec::new();
            for _ in 0..4 {
                let target = texture(
                    device,
                    (format.width, format.height),
                    DXGI_FORMAT_NV12,
                    D3D11_BIND_RENDER_TARGET.0 as u32,
                    false,
                )?;
                let mut view = None;
                video.CreateVideoProcessorOutputView(
                    &target,
                    &enumerator,
                    &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        ..Default::default()
                    },
                    Some(&mut view),
                )?;
                outputs.push((target, view.context("無法建立輸出畫面")?));
            }
            Ok(Self {
                desktop,
                context,
                processor,
                input: input.context("無法建立輸入畫面")?,
                outputs,
                turn: 0,
            })
        }
    }

    fn convert(&mut self) -> Result<&ID3D11Texture2D> {
        self.turn = (self.turn + 1) % self.outputs.len();
        let (target, view) = &self.outputs[self.turn];
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        };
        let result = unsafe {
            self.context
                .VideoProcessorBlt(&self.processor, view, 0, std::slice::from_ref(&stream))
        };
        unsafe { ManuallyDrop::drop(&mut stream.pInputSurface) };
        result?;
        Ok(target)
    }
}

// ---------------------------------------------------------------------------
// Encoding

struct Encoder {
    name: String,
    transform: IMFTransform,
    codec: ICodecAPI,
    /// Hardware encoders report their progress through events.
    events: Option<IMFMediaEventGenerator>,
    inputs_wanted: u32,
    outputs_ready: u32,
    /// Software encoders read system memory.
    readback: Option<(ID3D11DeviceContext, ID3D11Texture2D)>,
    format: VideoFormat,
    bitrate: u32,
    header: Vec<u8>,
    _manager: IMFDXGIDeviceManager,
}

impl Encoder {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        format: VideoFormat,
    ) -> Result<Self> {
        let mut problems = Vec::new();
        for hardware in [true, false] {
            for activate in find_encoders(hardware)? {
                let name = friendly_name(&activate);
                match Self::open(&activate, device, context, format, name.clone(), hardware) {
                    Ok(encoder) => return Ok(encoder),
                    // Typically an encoder that belongs to another GPU.
                    Err(error) => problems.push(format!("{name}：{error:#}")),
                }
            }
        }
        bail!("沒有可用的 H.264 編碼器（{}）", problems.join("；"))
    }

    fn open(
        activate: &IMFActivate,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        format: VideoFormat,
        name: String,
        hardware: bool,
    ) -> Result<Self> {
        unsafe {
            let transform: IMFTransform = activate.ActivateObject()?;
            let manager = device_manager(device)?;
            let events = if hardware {
                let attributes = transform.GetAttributes()?;
                attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
                Some(transform.cast::<IMFMediaEventGenerator>()?)
            } else {
                None
            };
            let codec: ICodecAPI = transform.cast()?;
            let bitrate = format.target_bitrate();
            // Optional hints: not every encoder knows every one of them.
            let hint = |key: &GUID, value: VARIANT| {
                let _ = codec.SetValue(key, &value);
            };
            hint(&CODECAPI_AVLowLatencyMode, true.into());
            hint(
                &CODECAPI_AVEncCommonRateControlMode,
                (eAVEncCommonRateControlMode_CBR.0 as u32).into(),
            );
            hint(&CODECAPI_AVEncCommonMeanBitRate, bitrate.into());
            hint(&CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
            // Nothing is lost on the way, so keyframes are only sent on request.
            hint(&CODECAPI_AVEncMPVGOPSize, (format.fps * 600).into());

            let output = media_type(&MFVideoFormat_H264, format)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            transform.SetOutputType(0, &output, 0)?;
            transform.SetInputType(0, &media_type(&MFVideoFormat_NV12, format)?, 0)?;

            let readback = if hardware {
                None
            } else {
                let size = (format.width, format.height);
                let staging = texture(device, size, DXGI_FORMAT_NV12, 0, true)?;
                Some((context.clone(), staging))
            };
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                name,
                transform,
                codec,
                events,
                inputs_wanted: 0,
                outputs_ready: 0,
                readback,
                format,
                bitrate,
                header: Vec::new(),
                _manager: manager,
            })
        }
    }

    fn set_bitrate(&mut self, bitrate: u32) {
        if bitrate != self.bitrate {
            self.bitrate = bitrate;
            let value = VARIANT::from(bitrate);
            let _ = unsafe {
                self.codec
                    .SetValue(&CODECAPI_AVEncCommonMeanBitRate, &value)
            };
        }
    }

    fn encode(
        &mut self,
        picture: &ID3D11Texture2D,
        index: u64,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>> {
        if keyframe {
            let value = VARIANT::from(1u32);
            let _ = unsafe {
                self.codec
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &value)
            };
        }
        let sample = self.sample(picture, index)?;
        if self.events.is_some() {
            self.wait_until(Duration::from_secs(1), |e| e.inputs_wanted > 0)?;
            ensure!(self.inputs_wanted > 0, "編碼器沒有回應");
            self.inputs_wanted -= 1;
        }
        unsafe { self.transform.ProcessInput(0, &sample, 0)? };
        if self.events.is_some() {
            self.wait_until(Duration::from_millis(200), |e| e.outputs_ready > 0)?;
            if self.outputs_ready == 0 {
                return Ok(None);
            }
            self.outputs_ready -= 1;
        }
        let Some(sample) = take_output(&self.transform)?.sample() else {
            return Ok(None);
        };
        let keyframe = unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) } == Ok(1);
        let mut data = sample_bytes(&sample)?;
        if keyframe && !starts_with_parameter_set(&data) {
            if self.header.is_empty() {
                self.header = self.sequence_header();
            }
            data.splice(0..0, self.header.iter().copied());
        }
        Ok(Some(EncodedFrame { data, keyframe }))
    }

    fn sample(&self, picture: &ID3D11Texture2D, index: u64) -> Result<IMFSample> {
        unsafe {
            let buffer = match &self.readback {
                None => {
                    let buffer =
                        MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, picture, 0, false)?;
                    buffer
                        .SetCurrentLength(buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
                    buffer
                }
                Some((context, staging)) => {
                    context.CopyResource(staging, picture);
                    let (width, height) = (self.format.width as usize, self.format.height as usize);
                    let size = width * height * 3 / 2;
                    let buffer = MFCreateMemoryBuffer(size as u32)?;
                    let mut target = std::ptr::null_mut();
                    buffer.Lock(&mut target, None, None)?;
                    let target = std::slice::from_raw_parts_mut(target, size);
                    let (luma, chroma) = target.split_at_mut(width * height);
                    let read = read_nv12(context, staging, height, (width, height), luma, chroma);
                    buffer.Unlock()?;
                    read?;
                    buffer.SetCurrentLength(size as u32)?;
                    buffer
                }
            };
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            let duration = 10_000_000 / self.format.fps as i64;
            sample.SetSampleDuration(duration)?;
            sample.SetSampleTime(index as i64 * duration)?;
            Ok(sample)
        }
    }

    fn wait_until(&mut self, limit: Duration, done: impl Fn(&Self) -> bool) -> Result<()> {
        let started = Instant::now();
        loop {
            while let Some(events) = &self.events {
                let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(event) => event,
                    Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(error) => return Err(error.into()),
                };
                unsafe { event.GetStatus()?.ok()? };
                let kind = MF_EVENT_TYPE(unsafe { event.GetType()? } as i32);
                if kind == METransformNeedInput {
                    self.inputs_wanted += 1;
                } else if kind == METransformHaveOutput {
                    self.outputs_ready += 1;
                }
            }
            if done(self) || started.elapsed() > limit {
                return Ok(());
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    fn sequence_header(&self) -> Vec<u8> {
        unsafe {
            let Ok(kind) = self.transform.GetOutputCurrentType(0) else {
                return Vec::new();
            };
            let size = kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0);
            let mut header = vec![0; size as usize];
            if size > 0
                && kind
                    .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)
                    .is_err()
            {
                header.clear();
            }
            header
        }
    }
}

fn find_encoders(hardware: bool) -> Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let kind = if hardware {
        MFT_ENUM_FLAG_HARDWARE
    } else {
        MFT_ENUM_FLAG_SYNCMFT
    };
    unsafe {
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            kind | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut list,
            &mut count,
        )?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        // Moves each reference out of the list, then frees the list itself.
        let found = (0..count as usize)
            .filter_map(|i| std::ptr::read(list.add(i)))
            .collect();
        windows::Win32::System::Com::CoTaskMemFree(Some(list.cast()));
        Ok(found)
    }
}

fn friendly_name(activate: &IMFActivate) -> String {
    unsafe {
        let length = activate
            .GetStringLength(&MFT_FRIENDLY_NAME_Attribute)
            .unwrap_or(0);
        let mut text = vec![0u16; length as usize + 1];
        let _ = activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut text, None);
        String::from_utf16_lossy(&text[..length as usize])
    }
}

fn media_type(subtype: &GUID, format: VideoFormat) -> Result<IMFMediaType> {
    let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(format.width, format.height))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(format.fps, 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(kind)
    }
}

enum Output {
    Sample(IMFSample),
    NeedsInput,
    FormatChanged,
}

impl Output {
    fn sample(self) -> Option<IMFSample> {
        match self {
            Self::Sample(sample) => Some(sample),
            _ => None,
        }
    }
}

fn take_output(transform: &IMFTransform) -> Result<Output> {
    unsafe {
        let info = transform.GetOutputStreamInfo(0)?;
        let provides =
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
        let own = if info.dwFlags & provides as u32 == 0 {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1))?)?;
            Some(sample)
        } else {
            None
        };
        let mut output = [MFT_OUTPUT_DATA_BUFFER {
            pSample: ManuallyDrop::new(own),
            ..Default::default()
        }];
        let mut status = 0;
        let result = transform.ProcessOutput(0, &mut output, &mut status);
        let [output] = output;
        drop(ManuallyDrop::into_inner(output.pEvents));
        let sample = ManuallyDrop::into_inner(output.pSample);
        match result {
            Ok(()) => Ok(sample.map_or(Output::NeedsInput, Output::Sample)),
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Output::NeedsInput),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Output::FormatChanged),
            Err(error) => Err(error.into()),
        }
    }
}

fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut length))?;
        let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

/// Whether the stream begins with an H.264 sequence parameter set, perhaps
/// after an access unit delimiter.
fn starts_with_parameter_set(data: &[u8]) -> bool {
    data.windows(4)
        .take(64)
        .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
}

// ---------------------------------------------------------------------------
// Decoding

/// A decoded picture in NV12: full-size brightness, half-size color pairs.
#[derive(Default)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub luma: Vec<u8>,
    pub chroma: Vec<u8>,
}

pub struct Decoder {
    transform: IMFTransform,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<(ID3D11Texture2D, (u32, u32))>,
    stride: usize,
    rows: usize,
    hardware: bool,
    index: i64,
    _manager: IMFDXGIDeviceManager,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        start_media()?;
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                    .context("此 Windows 沒有 H.264 解碼器")?;
            let (device, context) = create_device(None)?;
            let manager = device_manager(&device)?;
            let hardware = transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .is_ok();
            if let Ok(attributes) = transform.GetAttributes() {
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            transform.SetInputType(0, &input, 0)?;
            let mut this = Self {
                transform,
                device,
                context,
                staging: None,
                stride: 0,
                rows: 0,
                hardware,
                index: 0,
                _manager: manager,
            };
            this.choose_output()?;
            this.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(this)
        }
    }

    fn choose_output(&mut self) -> Result<()> {
        unsafe {
            for index in 0.. {
                let kind = self.transform.GetOutputAvailableType(0, index)?;
                if kind.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.transform.SetOutputType(0, &kind, 0)?;
                    if let Ok(size) = kind.GetUINT64(&MF_MT_FRAME_SIZE) {
                        self.rows = size as u32 as usize;
                        self.stride = kind
                            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                            .unwrap_or((size >> 32) as u32)
                            as usize;
                    }
                    return Ok(());
                }
            }
        }
        unreachable!("the loop ends by returning")
    }

    /// Decodes one frame into `picture`. Returns false if the decoder wants
    /// more data first. `size` is the true size; decoders pad to 16 pixels.
    pub fn decode(
        &mut self,
        data: &[u8],
        size: (usize, usize),
        picture: &mut Picture,
    ) -> Result<bool> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(self.index * 100_000)?;
            sample.SetSampleDuration(100_000)?;
            self.index += 1;
            self.transform.ProcessInput(0, &sample, 0)?;
        }
        let mut decoded = false;
        loop {
            match take_output(&self.transform)? {
                Output::Sample(sample) => {
                    self.read(&sample, size, picture)?;
                    decoded = true;
                }
                Output::FormatChanged => self.choose_output()?,
                Output::NeedsInput => return Ok(decoded),
            }
        }
    }

    fn read(
        &mut self,
        sample: &IMFSample,
        size: (usize, usize),
        picture: &mut Picture,
    ) -> Result<()> {
        let (width, height) = size;
        picture.width = width;
        picture.height = height;
        picture.luma.resize(width * height, 0);
        picture.chroma.resize(width * height / 2, 0);
        unsafe {
            if self.hardware {
                let buffer = sample.GetBufferByIndex(0)?;
                if let Ok(surface) = buffer.cast::<IMFDXGIBuffer>() {
                    return self.read_surface(&surface, size, picture);
                }
            }
            let data = sample_bytes(sample)?;
            let needed = self.stride * self.rows * 3 / 2;
            ensure!(
                width <= self.stride && height <= self.rows && data.len() >= needed,
                "解碼畫面大小不符"
            );
            copy_rows(&data, self.stride, width, &mut picture.luma);
            let chroma = &data[self.stride * self.rows..];
            copy_rows(chroma, self.stride, width, &mut picture.chroma);
        }
        Ok(())
    }

    unsafe fn read_surface(
        &mut self,
        surface: &IMFDXGIBuffer,
        size: (usize, usize),
        picture: &mut Picture,
    ) -> Result<()> {
        unsafe {
            let mut raw = std::ptr::null_mut();
            surface.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            let source = ID3D11Texture2D::from_raw(raw);
            let slice = surface.GetSubresourceIndex()?;
            let mut description = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut description);
            let padded = (description.Width, description.Height);
            ensure!(
                size.0 <= padded.0 as usize && size.1 <= padded.1 as usize,
                "解碼畫面大小不符"
            );
            if self
                .staging
                .as_ref()
                .is_none_or(|(_, size)| *size != padded)
            {
                let staging = texture(&self.device, padded, DXGI_FORMAT_NV12, 0, true)?;
                self.staging = Some((staging, padded));
            }
            let (staging, _) = self.staging.as_ref().expect("created above");
            self.context
                .CopySubresourceRegion(staging, 0, 0, 0, 0, &source, slice, None);
            read_nv12(
                &self.context,
                staging,
                padded.1 as usize,
                size,
                &mut picture.luma,
                &mut picture.chroma,
            )
        }
    }
}

/// Copies an NV12 staging texture of `rows` rows into tightly packed planes.
unsafe fn read_nv12(
    context: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    rows: usize,
    (width, _): (usize, usize),
    luma: &mut [u8],
    chroma: &mut [u8],
) -> Result<()> {
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch as usize;
        let data = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * rows * 3 / 2);
        copy_rows(data, pitch, width, luma);
        copy_rows(&data[pitch * rows..], pitch, width, chroma);
        context.Unmap(staging, 0);
    }
    Ok(())
}

fn copy_rows(source: &[u8], pitch: usize, width: usize, target: &mut [u8]) {
    for (from, to) in source.chunks(pitch).zip(target.chunks_exact_mut(width)) {
        to.copy_from_slice(&from[..width]);
    }
}

// ---------------------------------------------------------------------------
// Messages from host to viewer. They are sealed like every other payload; JSON
// payloads always start with '{', so the first byte tells them apart.

const VIDEO: u8 = 1;
const CURSOR: u8 = 2;
const CURSOR_SHAPE: u8 = 3;
const BLOCKED: u8 = 4;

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

    #[test]
    fn inverting_cursor_pixels_stay_visible() {
        // A monochrome 8x1 pointer: one black, one white, one inverted pixel.
        let and_mask = 0b0011_1111;
        let xor_mask = 0b0100_1000;
        let shape = convert_cursor(
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32,
            8,
            2,
            1,
            (0, 0),
            &[and_mask, xor_mask],
        )
        .unwrap();
        let pixel = |x: usize| &shape.rgba[x * 4..x * 4 + 4];
        assert_eq!((shape.width, shape.height), (8, 1));
        assert_eq!(pixel(0), [0, 0, 0, 255]);
        assert_eq!(pixel(1), [255; 4]);
        assert_eq!(pixel(4), [255; 4]);
        assert_eq!(pixel(3), [0, 0, 0, 255]);
        assert_eq!(pixel(5), [0, 0, 0, 255]);
        assert_eq!(pixel(7), [0; 4]);
    }
}
