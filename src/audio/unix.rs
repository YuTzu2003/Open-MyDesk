use anyhow::Result;

pub struct AudioCapture;

impl AudioCapture {
    pub fn start<F>(_on_chunk: F) -> Result<Self>
    where
        F: FnMut(u32, u8, &[i16]) + Send + 'static,
    {
        Ok(Self)
    }
}

pub struct AudioPlayer;

impl AudioPlayer {
    pub fn start() -> Result<Self> {
        Ok(Self)
    }

    pub fn set_muted(&self, _muted: bool) {}

    pub fn push_pcm_bytes(&self, _sample_rate: u32, _channels: u8, _pcm: &[u8]) {}
}
