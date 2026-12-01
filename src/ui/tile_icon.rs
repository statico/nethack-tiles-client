//! One tile from a sheet, drawn as a crisp icon.

use rune::{El, ImageFilter, Pixels, PixelsWrap, el};

use crate::tileset::Tileset;
use crate::ui::theme::{EDGE, c};

/// A tile sheet uploaded once, so each icon only moves a window over it.
#[derive(Clone)]
pub struct Sheet {
    pub pixels: Pixels,
    pub tileset: Tileset,
}

impl Sheet {
    pub fn new(tileset: &Tileset) -> Self {
        let image = tileset.image();
        let pixels = Pixels::new();
        pixels.set(image.width(), image.height(), image.as_raw().clone());
        Sheet { pixels, tileset: tileset.clone() }
    }
}

/// Tile `index` at `scale` times its size. The element is one tile big and
/// shows the whole sheet shifted so that only that tile falls inside it; the
/// element clips the rest. The scale is a whole number and the sampling is
/// nearest, so each sheet pixel is an exact square on screen.
///
/// With no sheet, or an index the sheet does not have, it draws an empty box
/// of the same size, so the layout does not move when the sheet arrives.
pub fn tile_icon(sheet: Option<&Sheet>, index: u32, scale: u32) -> El {
    let rect = sheet.and_then(|s| s.tileset.tile_rect(index).map(|r| (s, r)));
    let Some((sheet, rect)) = rect else {
        let m = sheet.map_or(16, |s| s.tileset.manifest().tile_width);
        let side = (m * scale) as f32;
        return el().size(side, side).border(1.0, c(EDGE));
    };
    let k = scale as f32;
    let image = sheet.tileset.image();
    el().size(rect.width as f32 * k, rect.height as f32 * k)
        .pixels_wrap(
            &sheet.pixels,
            [-(rect.x as f32) * k, -(rect.y as f32) * k, image.width() as f32 * k, image.height() as f32 * k],
            PixelsWrap::Repeat,
        )
        .image_filter(ImageFilter::Nearest)
}
