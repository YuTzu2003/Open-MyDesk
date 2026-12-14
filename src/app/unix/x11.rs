use image::{Rgba, RgbaImage};
use anyhow::{Context, Result, anyhow, bail, ensure};
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt, ImageFormat, ImageOrder},
};

pub fn capture() -> Result<RgbaImage> {
    let (connection, index) = x11rb::connect(None)
        .context("無法連接 X11 桌面，請確認樹莓派已登入 X11 圖形桌面")?;
    let setup = connection.setup();
    let screen = setup.roots.get(index).ok_or_else(|| anyhow!("找不到 X11 螢幕"))?;
    let geometry = connection.get_geometry(screen.root)?.reply().context("無法讀取 X11 螢幕尺寸")?;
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
        .context("無法向 X11 要求畫面")?
        .reply()
        .context("X11 拒絕擷取畫面")?;
    let format = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == reply.depth).ok_or_else(|| anyhow!("不支援的 X11 色彩深度"))?;
    let bytes = match format.bits_per_pixel {
        16 => 2,
        24 => 3,
        32 => 4,
        _ => bail!("不支援的 X11 像素格式：{} bits", format.bits_per_pixel),
    };
    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == reply.visual).ok_or_else(|| anyhow!("找不到 X11 畫面色彩格式"))?;
    let masks = [visual.red_mask, visual.green_mask, visual.blue_mask];
    if masks.contains(&0) || height == 0 {
        bail!("無效的 X11 螢幕尺寸或色彩格式");
    }
    let pad = usize::from(format.scanline_pad) / 8;
    if pad == 0 {
        bail!("無效的 X11 掃描線格式");
    }
    let stride = (usize::from(width) * bytes).div_ceil(pad) * pad;
    ensure!(reply.data.len() >= stride * usize::from(height), "X11 回傳的畫面資料不完整");
    let little = setup.image_byte_order == ImageOrder::LSB_FIRST;
    Ok(RgbaImage::from_fn(width.into(), height.into(), |x, y| {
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
