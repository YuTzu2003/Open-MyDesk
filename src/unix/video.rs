use super::*;
// JPEG is negotiated whenever the native H.264 backend is unavailable.
pub enum Decoder {}
impl Decoder {
    pub fn new() -> Result<Self> {
        bail!("JPEG video backend")
    }
    pub fn decode(&mut self, _: &[u8], _: (usize, usize), _: &mut Picture) -> Result<bool> {
        match *self {}
    }
}
pub enum ScreenEncoder {}
impl ScreenEncoder {
    pub fn new(_: VideoSettings, _: &[String]) -> Result<Self> {
        bail!("JPEG video backend")
    }
    pub fn outdated(&self, _: VideoSettings) -> bool {
        match *self {}
    }
    pub fn desktop(&self) -> (u32, u32) {
        match *self {}
    }
    pub fn delivered(&self) -> bool {
        match *self {}
    }
    pub fn format(&self) -> VideoFormat {
        match *self {}
    }
    pub fn encoder_name(&self) -> &str {
        match *self {}
    }
    pub fn set_bitrate(&mut self, _: u32) {
        match *self {}
    }
    pub fn next(&mut self, _: bool) -> Result<Capture> {
        match *self {}
    }
}
