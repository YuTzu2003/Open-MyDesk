//! A small picture of the desktop background, by which a computer is recognized
//! in the lists of others.
use image::{DynamicImage, Rgb, RgbImage, imageops::FilterType};

const SIZE: (u32, u32) = (640, 360);
/// More than this never comes from `of_this_computer`.
const MAX_BYTES: usize = 512 * 1024;

/// JPEG. Reads large files, so not for the thread of the interface.
pub fn of_this_computer() -> Option<Vec<u8>> {
    let picture = system::files()
        .iter()
        .find_map(|path| {
            // The copy that Windows keeps has no extension.
            let bytes = std::fs::read(path).ok()?;
            image::load_from_memory(&bytes).ok()
        })
        .or_else(|| {
            let color = Rgb(system::color()?);
            Some(RgbImage::from_pixel(SIZE.0, SIZE.1, color).into())
        })?;
    small(&picture)
}

fn small(picture: &DynamicImage) -> Option<Vec<u8>> {
    let picture = picture.resize_to_fill(SIZE.0, SIZE.1, FilterType::Triangle);
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82)
        .encode_image(&picture.to_rgb8())
        .ok()?;
    Some(jpeg)
}

/// Whether what another computer sent is a picture of a size to expect.
pub fn acceptable(jpeg: &[u8]) -> bool {
    let data = std::io::Cursor::new(jpeg);
    let reader = image::ImageReader::with_format(data, image::ImageFormat::Jpeg);
    let expected = |side: u32| (1..=1920).contains(&side);
    jpeg.len() <= MAX_BYTES
        && reader
            .into_dimensions()
            .is_ok_and(|(width, height)| expected(width) && expected(height))
}

#[cfg(windows)]
mod system {
    use std::path::PathBuf;

    use windows::Win32::{
        Graphics::Gdi::{COLOR_BACKGROUND, GetSysColor},
        UI::WindowsAndMessaging::{
            SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
        },
    };

    /// Where the picture may be, the best first.
    pub fn files() -> Vec<PathBuf> {
        let mut path = [0u16; 1024];
        let found = unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                path.len() as u32,
                Some(path.as_mut_ptr().cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        let length = path.iter().position(|unit| *unit == 0).unwrap_or(0);
        // Without a picture the desktop has one color.
        if found.is_err() || length == 0 {
            return Vec::new();
        }
        let mut files = vec![PathBuf::from(String::from_utf16_lossy(&path[..length]))];
        if let Some(data) = std::env::var_os("APPDATA") {
            let themes = PathBuf::from(data).join("Microsoft\\Windows\\Themes");
            files.push(themes.join("TranscodedWallpaper"));
            files.push(themes.join("Transcoded_000"));
        }
        files
    }

    pub fn color() -> Option<[u8; 3]> {
        let [red, green, blue, _] = unsafe { GetSysColor(COLOR_BACKGROUND) }.to_le_bytes();
        Some([red, green, blue])
    }
}

#[cfg(not(windows))]
mod system {
    pub fn files() -> Vec<std::path::PathBuf> {
        Vec::new()
    }

    pub fn color() -> Option<[u8; 3]> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_of_any_shape_become_small_ones() {
        let tall = DynamicImage::from(RgbImage::from_pixel(300, 2000, Rgb([200, 30, 30])));
        let jpeg = small(&tall).unwrap();
        assert!(acceptable(&jpeg));
        let shown = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((shown.width(), shown.height()), SIZE);
        assert!(!acceptable(b"not a picture"));
        let mut large = Vec::new();
        let huge = RgbImage::new(4000, 8);
        image::codecs::jpeg::JpegEncoder::new(&mut large)
            .encode_image(&huge)
            .unwrap();
        assert!(!acceptable(&large));
    }

    #[cfg(windows)]
    #[test]
    fn this_computer_has_a_background() {
        let jpeg = of_this_computer().unwrap();
        println!("{} KB", jpeg.len() / 1024);
        assert!(acceptable(&jpeg));
    }
}
