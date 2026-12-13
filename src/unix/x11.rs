use image::{Rgba, RgbaImage};
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt, ImageFormat, ImageOrder},
};

pub fn capture() -> Option<RgbaImage> {
    let (connection, index) = x11rb::connect(None).ok()?;
    let setup = connection.setup();
    let screen = setup.roots.get(index)?;
    let geometry = connection.get_geometry(screen.root).ok()?.reply().ok()?;
    let (width, height) = (geometry.width, geometry.height);
    let reply = connection
        .get_image(
            ImageFormat::Z_PIXMAP,
            screen.root,
            0,
            0,
            width,
            height,
            u32::MAX,
        )
        .ok()?
        .reply()
        .ok()?;
    let format = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == reply.depth)?;
    let bytes = match format.bits_per_pixel {
        16 => 2,
        24 => 3,
        32 => 4,
        _ => return None,
    };
    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == reply.visual)?;
    let masks = [visual.red_mask, visual.green_mask, visual.blue_mask];
    if masks.contains(&0) || height == 0 {
        return None;
    }
    let pad = usize::from(format.scanline_pad) / 8;
    if pad == 0 {
        return None;
    }
    let stride = (usize::from(width) * bytes).div_ceil(pad) * pad;
    if reply.data.len() < stride * usize::from(height) {
        return None;
    }
    let little = setup.image_byte_order == ImageOrder::LSB_FIRST;
    Some(RgbaImage::from_fn(width.into(), height.into(), |x, y| {
        let start = y as usize * stride + x as usize * bytes;
        let mut pixel = 0u32;
        for (i, byte) in reply.data[start..start + bytes].iter().enumerate() {
            let shift = if little { i } else { bytes - 1 - i };
            pixel |= u32::from(*byte) << (8 * shift);
        }
        let [r, g, b] = masks.map(|mask| {
            let shift = mask.trailing_zeros();
            (((pixel & mask) >> shift) * 255 / (mask >> shift)) as u8
        });
        Rgba([r, g, b, 255])
    }))
}
