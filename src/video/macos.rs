//! macOS screen capture via CoreGraphics + H.264 through VideoToolbox.
//!
//! Capture is pulled with `CGDisplayCreateImage` (works back to 10.6, grabs the
//! IOSurface behind the current frame — fast enough for 60 fps on modern GPUs).
//! Encoding goes through `VTCompressionSession` which drives the on-chip
//! hardware encoder (Apple Silicon video engine, or Intel Quick Sync on older
//! Macs). Decoding matches with `VTDecompressionSession`.
#![allow(non_upper_case_globals)]
#![allow(non_snake_case)]
#![allow(non_camel_case_types)]
#![allow(dead_code)]
use super::*;

use std::{
    ffi::{c_int, c_void},
    os::raw::c_char,
    ptr,
    sync::{Arc, Mutex},
};

// ---------------------------------------------------------------------------
// Minimal FFI into CoreFoundation / CoreGraphics / CoreVideo / CoreMedia /
// VideoToolbox. Nothing from this module leaks out.

#[repr(C)]
struct __CFType([u8; 0]);
type CFTypeRef = *const __CFType;
type CFStringRef = CFTypeRef;
type CFDictionaryRef = CFTypeRef;
type CFMutableDictionaryRef = CFTypeRef;
type CFNumberRef = CFTypeRef;
type CFBooleanRef = CFTypeRef;
type CFAllocatorRef = CFTypeRef;
type CFDataRef = CFTypeRef;
type CFIndex = isize;
type OSStatus = i32;
type Boolean = u8;

type CGDirectDisplayID = u32;
type CGImageRef = CFTypeRef;
type CGColorSpaceRef = CFTypeRef;
type CGContextRef = CFTypeRef;

type CVPixelBufferRef = CFTypeRef;
type CVImageBufferRef = CVPixelBufferRef;
type OSType = u32;

type CMSampleBufferRef = CFTypeRef;
type CMBlockBufferRef = CFTypeRef;
type CMFormatDescriptionRef = CFTypeRef;
type CMVideoFormatDescriptionRef = CMFormatDescriptionRef;

type VTCompressionSessionRef = CFTypeRef;
type VTDecompressionSessionRef = CFTypeRef;

#[repr(C)]
#[derive(Copy, Clone)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}
impl CMTime {
    fn invalid() -> Self {
        Self {
            value: 0,
            timescale: 0,
            flags: 0,
            epoch: 0,
        }
    }
    fn make(value: i64, timescale: i32) -> Self {
        Self {
            value,
            timescale,
            flags: 1, // kCMTimeFlags_Valid
            epoch: 0,
        }
    }
}

const K_CF_NUMBER_INT_TYPE: CFIndex = 9;
const K_CF_NUMBER_SINT_32_TYPE: CFIndex = 3;

const K_CV_PIXEL_FORMAT_TYPE_32_BGRA: OSType = u32::from_be_bytes(*b"BGRA");
const K_CM_VIDEO_CODEC_TYPE_H264: OSType = u32::from_be_bytes(*b"avc1");

const K_VT_ENCODE_INFO_FRAME_DROPPED: u32 = 1 << 1;

// VTEncodeInfoFlags.
// VTCompressionSessionEncodeFrame's frameProperties key for forcing a keyframe.
// Property keys — populated lazily from the framework at first use.

#[repr(C)]
struct CFCallBacksOpaque {
    _data: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFNumberCreate(allocator: CFAllocatorRef, kind: CFIndex, value: *const c_void) -> CFNumberRef;
    fn CFDictionaryCreateMutable(
        allocator: CFAllocatorRef,
        capacity: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFMutableDictionaryRef;
    fn CFDictionaryAddValue(dict: CFMutableDictionaryRef, key: CFTypeRef, value: CFTypeRef);
    static kCFTypeDictionaryKeyCallBacks: CFCallBacksOpaque;
    static kCFTypeDictionaryValueCallBacks: CFCallBacksOpaque;
    static kCFBooleanTrue: CFBooleanRef;
    static kCFBooleanFalse: CFBooleanRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    fn CGDisplayPixelsHigh(display: CGDirectDisplayID) -> usize;
    fn CGDisplayCreateImage(display: CGDirectDisplayID) -> CGImageRef;
    fn CGImageGetWidth(image: CGImageRef) -> usize;
    fn CGImageGetHeight(image: CGImageRef) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGContextDrawImage(ctx: CGContextRef, rect: CGRect, image: CGImageRef);
    fn CGImageRelease(image: CGImageRef);
    fn CGColorSpaceRelease(space: CGColorSpaceRef);
    fn CGContextRelease(ctx: CGContextRef);
}

#[repr(C)]
#[derive(Copy, Clone)]
struct CGPoint {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Copy, Clone)]
struct CGSize {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Copy, Clone)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

// Bitmap flags: kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little → BGRA.
const CG_BITMAP_INFO_BGRA: u32 = 6 | (2 << 12);

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferCreate(
        allocator: CFAllocatorRef,
        width: usize,
        height: usize,
        pixel_format: OSType,
        pixel_buffer_attributes: CFDictionaryRef,
        buffer_out: *mut CVPixelBufferRef,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(buffer: CVPixelBufferRef, flags: u32) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: CVPixelBufferRef, flags: u32) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: CVPixelBufferRef) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRow(buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetWidth(buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetHeight(buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(buffer: CVPixelBufferRef, plane: usize) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: CVPixelBufferRef, plane: usize) -> usize;
    fn CVPixelBufferGetPlaneCount(buffer: CVPixelBufferRef) -> usize;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMSampleBufferGetDataBuffer(sample: CMSampleBufferRef) -> CMBlockBufferRef;
    fn CMSampleBufferGetFormatDescription(sample: CMSampleBufferRef) -> CMFormatDescriptionRef;
    fn CMSampleBufferGetSampleAttachmentsArray(
        sample: CMSampleBufferRef,
        create_if_necessary: Boolean,
    ) -> CFTypeRef;
    fn CMBlockBufferGetDataLength(bb: CMBlockBufferRef) -> usize;
    fn CMBlockBufferCopyDataBytes(
        bb: CMBlockBufferRef,
        offset: usize,
        length: usize,
        dest: *mut c_void,
    ) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        allocator: CFAllocatorRef,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: CFAllocatorRef,
        custom_block_source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer_out: *mut CMBlockBufferRef,
    ) -> OSStatus;
    fn CMSampleBufferCreateReady(
        allocator: CFAllocatorRef,
        data_buffer: CMBlockBufferRef,
        format_description: CMFormatDescriptionRef,
        num_samples: isize,
        num_sample_timing_entries: isize,
        sample_timing_array: *const c_void,
        num_sample_size_entries: isize,
        sample_size_array: *const usize,
        sample_buffer_out: *mut CMSampleBufferRef,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        format: CMFormatDescriptionRef,
        index: usize,
        set_out: *mut *const u8,
        size_out: *mut usize,
        count_out: *mut usize,
        nal_header_length_out: *mut c_int,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFAllocatorRef,
        parameter_set_count: usize,
        parameter_set_pointers: *const *const u8,
        parameter_set_sizes: *const usize,
        nal_unit_header_length: c_int,
        format_out: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetDimensions(format: CMVideoFormatDescriptionRef) -> CMVideoDimensions;
    static kCMSampleAttachmentKey_NotSync: CFStringRef;
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFAllocatorNull: CFAllocatorRef;
    /// CF allocator backed by libc malloc / free. Required when passing memory
    /// returned by `malloc` into CoreMedia, so the matching free is used.
    static kCFAllocatorMalloc: CFAllocatorRef;
}

#[repr(C)]
#[derive(Copy, Clone)]
struct CMVideoDimensions {
    width: i32,
    height: i32,
}

type VTCompressionOutputCallback = Option<
    unsafe extern "C" fn(
        output_callback_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: u32,
        sample: CMSampleBufferRef,
    ),
>;

type VTDecompressionOutputCallback = Option<
    unsafe extern "C" fn(
        decompression_output_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: u32,
        image: CVImageBufferRef,
        presentation: CMTime,
        duration: CMTime,
    ),
>;

#[repr(C)]
struct VTDecompressionOutputCallbackRecord {
    callback: VTDecompressionOutputCallback,
    context: *mut c_void,
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTCompressionSessionCreate(
        allocator: CFAllocatorRef,
        width: i32,
        height: i32,
        codec: OSType,
        encoder_specification: CFDictionaryRef,
        source_image_buffer_attributes: CFDictionaryRef,
        compressed_data_allocator: CFAllocatorRef,
        output_callback: VTCompressionOutputCallback,
        output_callback_ref_con: *mut c_void,
        session_out: *mut VTCompressionSessionRef,
    ) -> OSStatus;
    fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
    fn VTCompressionSessionEncodeFrame(
        session: VTCompressionSessionRef,
        image_buffer: CVImageBufferRef,
        pts: CMTime,
        duration: CMTime,
        frame_properties: CFDictionaryRef,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    fn VTCompressionSessionCompleteFrames(
        session: VTCompressionSessionRef,
        until: CMTime,
    ) -> OSStatus;
    fn VTSessionSetProperty(session: CFTypeRef, key: CFStringRef, value: CFTypeRef) -> OSStatus;

    fn VTDecompressionSessionCreate(
        allocator: CFAllocatorRef,
        format: CMVideoFormatDescriptionRef,
        decoder_specification: CFDictionaryRef,
        destination_image_buffer_attributes: CFDictionaryRef,
        output_callback: *const VTDecompressionOutputCallbackRecord,
        session_out: *mut VTDecompressionSessionRef,
    ) -> OSStatus;
    fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    fn VTDecompressionSessionDecodeFrame(
        session: VTDecompressionSessionRef,
        sample: CMSampleBufferRef,
        decode_flags: u32,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(session: VTDecompressionSessionRef) -> OSStatus;

    static kVTCompressionPropertyKey_RealTime: CFStringRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    static kVTCompressionPropertyKey_H264EntropyMode: CFStringRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
    static kVTProfileLevel_H264_High_AutoLevel: CFStringRef;
    static kVTH264EntropyMode_CABAC: CFStringRef;
}

// ---------------------------------------------------------------------------
// Tiny safe wrappers around a few CF APIs.

fn cf_number_i32(value: i32) -> CFTypeRef {
    unsafe {
        CFNumberCreate(
            ptr::null(),
            K_CF_NUMBER_SINT_32_TYPE,
            &value as *const _ as *const c_void,
        )
    }
}

fn cf_number_u32(value: u32) -> CFTypeRef {
    cf_number_i32(value as i32)
}

struct CFHolder(CFTypeRef);
impl Drop for CFHolder {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn err(status: OSStatus, where_: &'static str) -> anyhow::Error {
    anyhow::anyhow!("{where_} 失敗（OSStatus {status}）")
}

// ---------------------------------------------------------------------------
// Encoder

struct SharedOutput {
    frames: Vec<FrameOut>,
    header: Option<Vec<u8>>, // SPS+PPS cached as Annex-B
}

struct FrameOut {
    data: Vec<u8>,
    keyframe: bool,
}

pub struct ScreenEncoder {
    settings: VideoSettings,
    format: VideoFormat,
    desktop: (u32, u32),
    display: CGDirectDisplayID,
    session: VTCompressionSessionRef,
    output: Arc<Mutex<SharedOutput>>,
    /// Raw Arc pointer handed to the encode callback. Reclaimed in Drop so the
    /// callback's shared state is not leaked for the process lifetime.
    callback_ctx: *mut c_void,
    bitrate: u32,
    frame_index: i64,
    created: Instant,
    delivered: bool,
    has_picture: bool,
    last_frame: Option<Instant>,
}

// VT session uses its own threads, but all our access is single-threaded.
unsafe impl Send for ScreenEncoder {}

impl ScreenEncoder {
    pub fn new(settings: VideoSettings, _avoid: &[String]) -> Result<Self> {
        unsafe {
            let display = CGMainDisplayID();
            let w = CGDisplayPixelsWide(display) as u32;
            let h = CGDisplayPixelsHigh(display) as u32;
            if w < 2 || h < 2 {
                bail!("找不到主螢幕");
            }
            let desktop = (w, h);
            let format = VideoFormat::choose(desktop, settings);
            let output = Arc::new(Mutex::new(SharedOutput {
                frames: Vec::new(),
                header: None,
            }));
            let callback_ctx = Arc::into_raw(output.clone()) as *mut c_void;
            let mut session: VTCompressionSessionRef = ptr::null();
            let status = VTCompressionSessionCreate(
                ptr::null(),
                format.width as i32,
                format.height as i32,
                K_CM_VIDEO_CODEC_TYPE_H264,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                Some(encode_callback),
                callback_ctx,
                &mut session,
            );
            if status != 0 || session.is_null() {
                // Reclaim the Arc we handed to the callback so we don't leak.
                let _ = Arc::from_raw(callback_ctx as *const Mutex<SharedOutput>);
                return Err(err(status, "開啟 VideoToolbox 編碼器"));
            }
            // Configure. A property-setting failure here must still invalidate
            // the session and reclaim the callback context.
            let bitrate = format.target_bitrate();
            let configure = || -> Result<()> {
                set_prop(session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)?;
                set_prop(session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)?;
                {
                    let v = CFHolder(cf_number_u32(bitrate));
                    set_prop(session, kVTCompressionPropertyKey_AverageBitRate, v.0)?;
                }
                {
                    let v = CFHolder(cf_number_u32(format.fps * 600));
                    set_prop(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, v.0)?;
                }
                {
                    let v = CFHolder(cf_number_u32(format.fps));
                    set_prop(session, kVTCompressionPropertyKey_ExpectedFrameRate, v.0)?;
                }
                set_prop(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel)?;
                Ok(())
            };
            if let Err(error) = configure() {
                VTCompressionSessionInvalidate(session);
                CFRelease(session);
                let _ = Arc::from_raw(callback_ctx as *const Mutex<SharedOutput>);
                return Err(error);
            }
            let _ = VTSessionSetProperty(session, kVTCompressionPropertyKey_H264EntropyMode, kVTH264EntropyMode_CABAC);
            Ok(Self {
                settings,
                format,
                desktop,
                display,
                session,
                output,
                callback_ctx,
                bitrate,
                frame_index: 0,
                created: Instant::now(),
                delivered: false,
                has_picture: false,
                last_frame: None,
            })
        }
    }

    pub fn format(&self) -> VideoFormat {
        self.format
    }

    pub fn desktop(&self) -> (u32, u32) {
        self.desktop
    }

    pub fn delivered(&self) -> bool {
        self.delivered
    }

    pub fn encoder_name(&self) -> &str {
        "VideoToolbox H.264"
    }

    pub fn set_bitrate(&mut self, bits_per_second: u32) {
        if bits_per_second == self.bitrate {
            return;
        }
        self.bitrate = bits_per_second;
        unsafe {
            let v = CFHolder(cf_number_u32(bits_per_second));
            let _ = VTSessionSetProperty(self.session, kVTCompressionPropertyKey_AverageBitRate, v.0);
        }
    }

    pub fn outdated(&self, settings: VideoSettings) -> bool {
        settings != self.settings
            || unsafe {
                (CGDisplayPixelsWide(self.display) as u32,
                 CGDisplayPixelsHigh(self.display) as u32) != self.desktop
            }
    }

    pub fn next(&mut self, keyframe: bool) -> Result<Capture> {
        let interval = Duration::from_secs_f64(1.0 / self.format.fps as f64);
        if let Some(last) = self.last_frame {
            let due = last + interval.mul_f64(0.85);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        let mut capture = Capture::default();
        let image = unsafe { CGDisplayCreateImage(self.display) };
        if image.is_null() {
            if !self.has_picture {
                ensure!(self.created.elapsed() < PATIENCE, "沒有收到桌面畫面");
            }
            return Ok(capture);
        }
        self.has_picture = true;
        let pixel_buffer = unsafe { cgimage_to_pixel_buffer(image, self.format.width, self.format.height) };
        unsafe { CGImageRelease(image) };
        let pixel_buffer = pixel_buffer.context(BrokenEncoder)?;
        let _pb_guard = CFHolder(pixel_buffer);
        let started = Instant::now();
        self.last_frame = Some(started);
        let frame_properties = if keyframe {
            Some(force_keyframe_dict())
        } else {
            None
        };
        let fp_ref: CFDictionaryRef = frame_properties.as_ref().map_or(ptr::null(), |d| d.0);
        let pts = CMTime::make(self.frame_index, self.format.fps as i32);
        let duration = CMTime::make(1, self.format.fps as i32);
        let mut info_flags = 0u32;
        let status = unsafe {
            VTCompressionSessionEncodeFrame(
                self.session,
                pixel_buffer,
                pts,
                duration,
                fp_ref,
                ptr::null_mut(),
                &mut info_flags,
            )
        };
        if status != 0 {
            return Err(err(status, "VT 送入畫面").context(BrokenEncoder));
        }
        // Drain whatever the encoder produced for this frame. RealTime mode
        // usually returns the sample before CompleteFrames finishes.
        let _ = unsafe { VTCompressionSessionCompleteFrames(self.session, CMTime::invalid()) };
        self.frame_index += 1;
        // Pull out all finished samples.
        let mut taken = lock(&self.output);
        if let Some(out) = taken.frames.pop() {
            capture.frame = Some(EncodedFrame { data: out.data });
            self.delivered = true;
        }
        drop(taken);
        if !self.delivered && self.created.elapsed() > PATIENCE {
            return Err(anyhow::anyhow!("沒有輸出").context(BrokenEncoder));
        }
        capture.work = started.elapsed();
        Ok(capture)
    }
}

impl Drop for ScreenEncoder {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                VTCompressionSessionInvalidate(self.session);
                CFRelease(self.session);
            }
            if !self.callback_ctx.is_null() {
                // Reclaim the Arc strong count we handed to the callback.
                let _ = Arc::from_raw(self.callback_ctx as *const Mutex<SharedOutput>);
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_prop(session: CFTypeRef, key: CFStringRef, value: CFTypeRef) -> Result<()> {
    let status = unsafe { VTSessionSetProperty(session, key, value) };
    if status != 0 {
        return Err(err(status, "設定 VT 參數"));
    }
    Ok(())
}

fn force_keyframe_dict() -> CFHolder {
    unsafe {
        let dict = CFDictionaryCreateMutable(
            ptr::null(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const _ as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const _ as *const c_void,
        );
        CFDictionaryAddValue(dict, kVTEncodeFrameOptionKey_ForceKeyFrame as CFTypeRef, kCFBooleanTrue as CFTypeRef);
        CFHolder(dict)
    }
}

/// Turns a CGImage into a BGRA CVPixelBuffer at the encoder's output size.
unsafe fn cgimage_to_pixel_buffer(
    image: CGImageRef,
    width: u32,
    height: u32,
) -> Result<CVPixelBufferRef> {
    unsafe {
        let mut pb: CVPixelBufferRef = ptr::null();
        let status = CVPixelBufferCreate(
            ptr::null(),
            width as usize,
            height as usize,
            K_CV_PIXEL_FORMAT_TYPE_32_BGRA,
            ptr::null(),
            &mut pb,
        );
        if status != 0 || pb.is_null() {
            bail!("無法建立像素緩衝（{status}）");
        }
        CVPixelBufferLockBaseAddress(pb, 0);
        let data = CVPixelBufferGetBaseAddress(pb);
        let row = CVPixelBufferGetBytesPerRow(pb);
        let color = CGColorSpaceCreateDeviceRGB();
        let ctx = CGBitmapContextCreate(
            data,
            width as usize,
            height as usize,
            8,
            row,
            color,
            CG_BITMAP_INFO_BGRA,
        );
        if !ctx.is_null() {
            let dst = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: width as f64,
                    height: height as f64,
                },
            };
            CGContextDrawImage(ctx, dst, image);
            CGContextRelease(ctx);
        }
        CGColorSpaceRelease(color);
        CVPixelBufferUnlockBaseAddress(pb, 0);
        if ctx.is_null() {
            CFRelease(pb);
            bail!("無法建立繪圖環境");
        }
        Ok(pb)
    }
}

// VT callback: every encoded frame lands here. Convert AVCC → Annex-B with
// SPS/PPS prepended on keyframes, and push into the shared slot.
unsafe extern "C" fn encode_callback(
    output_callback_ref_con: *mut c_void,
    _source_frame_ref_con: *mut c_void,
    status: OSStatus,
    info_flags: u32,
    sample: CMSampleBufferRef,
) {
    if status != 0 || sample.is_null() || (info_flags & K_VT_ENCODE_INFO_FRAME_DROPPED) != 0 {
        return;
    }
    let shared = output_callback_ref_con as *const Mutex<SharedOutput>;
    if shared.is_null() {
        return;
    }
    // Keep the Arc alive without taking ownership.
    let shared = unsafe { Arc::increment_strong_count(shared); Arc::from_raw(shared) };
    let format = unsafe { CMSampleBufferGetFormatDescription(sample) };
    let block = unsafe { CMSampleBufferGetDataBuffer(sample) };
    if block.is_null() {
        drop(shared);
        return;
    }
    let length = unsafe { CMBlockBufferGetDataLength(block) };
    let mut avcc = vec![0u8; length];
    if unsafe {
        CMBlockBufferCopyDataBytes(block, 0, length, avcc.as_mut_ptr().cast())
    } != 0
    {
        drop(shared);
        return;
    }
    // Keyframe = any IDR (NAL type 5) NAL anywhere in the sample's AVCC data.
    // VT's sample-attachments-array path is CFArray-of-CFDictionary which needs
    // extra FFI; the AVCC scan is cheap and doesn't lie.
    let keyframe = avcc_contains_idr(&avcc);
    let mut out = Vec::with_capacity(length + 64);
    {
        // Always try to refresh SPS/PPS from the format description whenever
        // VT attaches one. Then on every keyframe prepend them in Annex-B form
        // — without this, viewers that join mid-stream cannot build a decoder.
        let mut guard = lock(&shared);
        if !format.is_null() {
            let header = unsafe { extract_parameter_sets(format) };
            if !header.is_empty() {
                guard.header = Some(header);
            }
        }
        if keyframe && let Some(header) = guard.header.as_ref() {
            out.extend_from_slice(header);
        }
    }
    annexb_from_avcc(&avcc, &mut out);
    let mut guard = lock(&shared);
    guard.frames.push(FrameOut { data: out, keyframe });
    drop(guard);
    drop(shared);
}

/// Scans an AVCC-framed H.264 stream for an IDR NAL (type 5).
fn avcc_contains_idr(avcc: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 <= avcc.len() {
        let len = u32::from_be_bytes([avcc[i], avcc[i + 1], avcc[i + 2], avcc[i + 3]]) as usize;
        i += 4;
        if len == 0 || i + len > avcc.len() {
            break;
        }
        if (avcc[i] & 0x1f) == 5 {
            return true;
        }
        i += len;
    }
    false
}

unsafe fn extract_parameter_sets(format: CMFormatDescriptionRef) -> Vec<u8> {
    if format.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for index in 0..8usize {
        let mut ptr_: *const u8 = std::ptr::null();
        let mut size: usize = 0;
        let mut count: usize = 0;
        let mut nal_len: c_int = 0;
        let status = unsafe {
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format,
                index,
                &mut ptr_,
                &mut size,
                &mut count,
                &mut nal_len,
            )
        };
        if status != 0 || ptr_.is_null() || size == 0 {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr_, size) });
        if index + 1 >= count {
            break;
        }
    }
    out
}

/// AVCC = sequence of (4-byte length BE, NAL body). Annex-B = (0x00000001, NAL body) each.
fn annexb_from_avcc(avcc: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i + 4 <= avcc.len() {
        let len = u32::from_be_bytes([avcc[i], avcc[i + 1], avcc[i + 2], avcc[i + 3]]) as usize;
        i += 4;
        if len == 0 || i + len > avcc.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&avcc[i..i + len]);
        i += len;
    }
}

// ---------------------------------------------------------------------------
// Decoder

pub struct Decoder {
    session: Option<VTDecompressionSessionRef>,
    format: CMVideoFormatDescriptionRef,
    width: usize,
    height: usize,
    received: Arc<Mutex<Option<DecodedFrame>>>,
    /// Raw Arc pointer handed to the VT decode callback. Reclaimed on session
    /// teardown so the shared receive slot is not leaked.
    callback_ctx: *mut c_void,
}

struct DecodedFrame {
    width: usize,
    height: usize,
    luma: Vec<u8>,
    chroma: Vec<u8>,
}

unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self> {
        Ok(Self {
            session: None,
            format: ptr::null(),
            width: 0,
            height: 0,
            received: Arc::new(Mutex::new(None)),
            callback_ctx: ptr::null_mut(),
        })
    }

    pub fn decode(
        &mut self,
        data: &[u8],
        size: (usize, usize),
        picture: &mut Picture,
    ) -> Result<bool> {
        // Split the Annex-B stream into NAL units.
        let nals = split_annexb(data);
        if nals.is_empty() {
            return Ok(false);
        }
        // Pick out SPS and PPS; if we see them, (re)build the format desc + session.
        let mut sps: Option<Vec<u8>> = None;
        let mut pps: Option<Vec<u8>> = None;
        let mut picture_data: Vec<&[u8]> = Vec::new();
        for nal in &nals {
            let nal_type = nal.first().copied().unwrap_or(0) & 0x1f;
            match nal_type {
                7 => sps = Some(nal.to_vec()),
                8 => pps = Some(nal.to_vec()),
                _ => picture_data.push(nal),
            }
        }
        if let (Some(sps_), Some(pps_)) = (sps.as_ref(), pps.as_ref()) {
            self.rebuild_session(sps_, pps_)?;
        }
        if self.session.is_none() || picture_data.is_empty() {
            return Ok(false);
        }
        // Build an AVCC block buffer from the picture NALs and feed it as a
        // single CMSampleBuffer.
        let mut avcc = Vec::with_capacity(data.len());
        for nal in picture_data {
            let len = nal.len() as u32;
            avcc.extend_from_slice(&len.to_be_bytes());
            avcc.extend_from_slice(nal);
        }
        unsafe { self.submit_avcc(&avcc)? };
        // Wait for callback.
        let _ = unsafe { VTDecompressionSessionWaitForAsynchronousFrames(self.session.unwrap()) };
        let frame = lock(&self.received).take();
        if let Some(f) = frame {
            picture.width = size.0.min(f.width);
            picture.height = size.1.min(f.height);
            picture.luma = f.luma;
            picture.chroma = f.chroma;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn rebuild_session(&mut self, sps: &[u8], pps: &[u8]) -> Result<()> {
        unsafe {
            // Tear down what was already there, including the Arc we handed to
            // the previous session's callback — so a rebuild doesn't leak a
            // strong count per cycle.
            if !self.format.is_null() {
                CFRelease(self.format);
                self.format = ptr::null();
            }
            if let Some(s) = self.session.take() {
                VTDecompressionSessionInvalidate(s);
                CFRelease(s);
            }
            if !self.callback_ctx.is_null() {
                let _ = Arc::from_raw(self.callback_ctx as *const Mutex<Option<DecodedFrame>>);
                self.callback_ctx = ptr::null_mut();
            }
            let pointers = [sps.as_ptr(), pps.as_ptr()];
            let sizes = [sps.len(), pps.len()];
            let mut format: CMVideoFormatDescriptionRef = ptr::null();
            let status = CMVideoFormatDescriptionCreateFromH264ParameterSets(
                ptr::null(),
                2,
                pointers.as_ptr(),
                sizes.as_ptr(),
                4,
                &mut format,
            );
            if status != 0 || format.is_null() {
                return Err(err(status, "建立 H.264 格式描述"));
            }
            let dims = CMVideoFormatDescriptionGetDimensions(format);
            self.width = dims.width as usize;
            self.height = dims.height as usize;
            self.format = format;
            let ctx = Arc::into_raw(self.received.clone()) as *mut c_void;
            let callback = VTDecompressionOutputCallbackRecord {
                callback: Some(decode_callback),
                context: ctx,
            };
            let mut session: VTDecompressionSessionRef = ptr::null();
            let status = VTDecompressionSessionCreate(
                ptr::null(),
                format,
                ptr::null(),
                ptr::null(),
                &callback,
                &mut session,
            );
            if status != 0 || session.is_null() {
                let _ = Arc::from_raw(ctx as *const Mutex<Option<DecodedFrame>>);
                return Err(err(status, "開啟 VT 解碼器"));
            }
            self.session = Some(session);
            self.callback_ctx = ctx;
        }
        Ok(())
    }

    unsafe fn submit_avcc(&mut self, avcc: &[u8]) -> Result<()> {
        unsafe {
            let Some(session) = self.session else {
                bail!("解碼器尚未就緒");
            };
            if self.format.is_null() {
                bail!("缺少格式描述");
            }
            // Copy the AVCC bytes into a heap allocation CoreMedia owns; we
            // pass kCFAllocatorDefault as the block_allocator so CoreMedia
            // frees it when the CMBlockBuffer dies.
            let heap = libc_malloc(avcc.len());
            if heap.is_null() {
                bail!("記憶體不足");
            }
            std::ptr::copy_nonoverlapping(avcc.as_ptr(), heap as *mut u8, avcc.len());
            let mut block: CMBlockBufferRef = ptr::null();
            let status = CMBlockBufferCreateWithMemoryBlock(
                ptr::null(),
                heap,
                avcc.len(),
                kCFAllocatorMalloc,
                ptr::null(),
                0,
                avcc.len(),
                0,
                &mut block,
            );
            if status != 0 || block.is_null() {
                libc_free(heap);
                return Err(err(status, "建立 CMBlockBuffer"));
            }
            let _block_guard = CFHolder(block);
            let sample_size = avcc.len();
            let mut sample: CMSampleBufferRef = ptr::null();
            let status = CMSampleBufferCreateReady(
                ptr::null(),
                block,
                self.format,
                1,
                0,
                ptr::null(),
                1,
                &sample_size,
                &mut sample,
            );
            if status != 0 || sample.is_null() {
                return Err(err(status, "建立 CMSampleBuffer"));
            }
            let _sample_guard = CFHolder(sample);
            let mut info_flags = 0u32;
            let status = VTDecompressionSessionDecodeFrame(
                session,
                sample,
                0,
                ptr::null_mut(),
                &mut info_flags,
            );
            if status != 0 {
                return Err(err(status, "VT 解碼"));
            }
            Ok(())
        }
    }
}

#[link(name = "c")]
unsafe extern "C" {
    #[link_name = "malloc"]
    fn libc_malloc(size: usize) -> *mut c_void;
    #[link_name = "free"]
    fn libc_free(ptr: *mut c_void);
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            if let Some(s) = self.session.take() {
                VTDecompressionSessionInvalidate(s);
                CFRelease(s);
            }
            if !self.format.is_null() {
                CFRelease(self.format);
            }
            if !self.callback_ctx.is_null() {
                let _ = Arc::from_raw(self.callback_ctx as *const Mutex<Option<DecodedFrame>>);
            }
        }
    }
}

unsafe extern "C" fn decode_callback(
    ctx: *mut c_void,
    _src: *mut c_void,
    status: OSStatus,
    _flags: u32,
    image: CVImageBufferRef,
    _pts: CMTime,
    _dur: CMTime,
) {
    if status != 0 || image.is_null() || ctx.is_null() {
        return;
    }
    let shared = ctx as *const Mutex<Option<DecodedFrame>>;
    unsafe { Arc::increment_strong_count(shared) };
    let shared = unsafe { Arc::from_raw(shared) };
    let frame = unsafe { pixel_buffer_to_nv12(image) };
    if let Some(f) = frame {
        *lock(&shared) = Some(f);
    }
    drop(shared);
}

unsafe fn pixel_buffer_to_nv12(image: CVImageBufferRef) -> Option<DecodedFrame> {
    unsafe {
        if CVPixelBufferLockBaseAddress(image, 1) != 0 {
            return None;
        }
        let width = CVPixelBufferGetWidth(image);
        let height = CVPixelBufferGetHeight(image);
        let planes = CVPixelBufferGetPlaneCount(image);
        if planes < 2 {
            CVPixelBufferUnlockBaseAddress(image, 1);
            return None;
        }
        let luma_row = CVPixelBufferGetBytesPerRowOfPlane(image, 0);
        let chroma_row = CVPixelBufferGetBytesPerRowOfPlane(image, 1);
        let luma_src = CVPixelBufferGetBaseAddressOfPlane(image, 0) as *const u8;
        let chroma_src = CVPixelBufferGetBaseAddressOfPlane(image, 1) as *const u8;
        let mut luma = vec![0u8; width * height];
        let mut chroma = vec![0u8; width * height / 2];
        for y in 0..height {
            let src = std::slice::from_raw_parts(luma_src.add(y * luma_row), width);
            luma[y * width..(y + 1) * width].copy_from_slice(src);
        }
        for y in 0..height / 2 {
            let src = std::slice::from_raw_parts(chroma_src.add(y * chroma_row), width);
            chroma[y * width..(y + 1) * width].copy_from_slice(src);
        }
        CVPixelBufferUnlockBaseAddress(image, 1);
        Some(DecodedFrame {
            width,
            height,
            luma,
            chroma,
        })
    }
}

fn split_annexb(stream: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let mut i = 0;
    while i < stream.len() {
        // Find start code.
        let (start, prefix) = if stream[i..].starts_with(&[0, 0, 0, 1]) {
            (i + 4, 4)
        } else if stream[i..].starts_with(&[0, 0, 1]) {
            (i + 3, 3)
        } else {
            i += 1;
            continue;
        };
        let _ = prefix;
        // Find next start code.
        let mut end = stream.len();
        let mut j = start;
        while j + 3 <= stream.len() {
            if stream[j..].starts_with(&[0, 0, 0, 1]) || stream[j..].starts_with(&[0, 0, 1]) {
                end = j;
                break;
            }
            j += 1;
        }
        if end > start {
            nals.push(&stream[start..end]);
        }
        i = end;
    }
    nals
}
