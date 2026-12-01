//! Runs the overlay's draw operations into one RGBA image.
//!
//! The tile layer is one image, not an element for each tile. A full map is
//! some 1500 tiles, and one upload a frame costs less than 1500 elements.
//! The CPU does the work so that the sampling is exact: each device pixel
//! takes the one sheet pixel under its centre, so pixel art stays crisp.

use image::RgbaImage;

use crate::overlay::paint::{DrawOp, MISSING_FILL, MISSING_STROKE, MISSING_TEXT, PET_HEART_COLOR, Rect, Rgba};

/// Draws `ops` at `scale` device pixels per point into a `width` x `height`
/// straight-alpha image, the format `rune::Pixels::set` takes.
pub fn composite(ops: &[DrawOp], sheet: &RgbaImage, scale: f32, width: u32, height: u32) -> Vec<u8> {
    let mut c = Canvas { width, height, rgba: vec![0; (width * height * 4) as usize] };
    for op in ops {
        match op {
            DrawOp::Clear { .. } => c.rgba.fill(0),
            DrawOp::Tile { src, dst } => {
                let (x0, y0, x1, y1) = c.device(*dst, scale);
                let (dw, dh) = ((x1 - x0).max(1) as f32, (y1 - y0).max(1) as f32);
                for y in y0.max(0)..y1.min(height as i32) {
                    // The sheet pixel under the centre of this device pixel.
                    let sy = src.y + (((y - y0) as f32 + 0.5) * src.height as f32 / dh) as u32;
                    for x in x0.max(0)..x1.min(width as i32) {
                        let sx = src.x + (((x - x0) as f32 + 0.5) * src.width as f32 / dw) as u32;
                        if sx < sheet.width() && sy < sheet.height() {
                            let p = sheet.get_pixel(sx, sy).0;
                            c.blend(x, y, p, p[3] as f32 / 255.0);
                        }
                    }
                }
            }
            DrawOp::Fill { rect, color } => c.fill(c.device(*rect, scale), *color),
            DrawOp::StrokeRect { rect, color, line_width } => c.stroke(*rect, *line_width, *color, scale),
            DrawOp::Heart { points } => c.polygon(points, PET_HEART_COLOR, scale),
            DrawOp::MissingTile { rect } => {
                c.fill(c.device(*rect, scale), MISSING_FILL);
                // The web app stroked a 1 px line half a pixel in: a band
                // along the inside of the cell.
                let inset = Rect { x: rect.x + 0.5, y: rect.y + 0.5, width: rect.width - 1.0, height: rect.height - 1.0 };
                c.stroke(inset, 1.0, MISSING_STROKE, scale);
                c.question_mark(c.device(*rect, scale));
            }
        }
    }
    c.rgba
}

/// A "?" in 5 x 7 cells. A bitmap, because the layer has no text engine,
/// and a pixel-art mark suits a pixel-art map.
const QUESTION: [&str; 7] = [".###.", "#...#", "....#", "...#.", "..#..", ".....", "..#.."];

struct Canvas {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Canvas {
    /// A rect in points as device pixel edges, [x0, x1) and [y0, y1).
    fn device(&self, r: Rect, scale: f32) -> (i32, i32, i32, i32) {
        let d = |v: f32| (v * scale).round() as i32;
        (d(r.x), d(r.y), d(r.x + r.width), d(r.y + r.height))
    }

    /// Source-over with straight alpha, as a canvas 2D context does it.
    fn blend(&mut self, x: i32, y: i32, rgb: [u8; 4], alpha: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || alpha <= 0.0 {
            return;
        }
        let i = ((y as u32 * self.width + x as u32) * 4) as usize;
        let dst = &mut self.rgba[i..i + 4];
        let da = dst[3] as f32 / 255.0;
        let out = alpha + da * (1.0 - alpha);
        for k in 0..3 {
            let v = (rgb[k] as f32 * alpha + dst[k] as f32 * da * (1.0 - alpha)) / out;
            dst[k] = v.round() as u8;
        }
        dst[3] = (out * 255.0).round() as u8;
    }

    fn fill(&mut self, (x0, y0, x1, y1): (i32, i32, i32, i32), c: Rgba) {
        for y in y0.max(0)..y1.min(self.height as i32) {
            for x in x0.max(0)..x1.min(self.width as i32) {
                self.blend(x, y, [c.r, c.g, c.b, 255], c.a);
            }
        }
    }

    /// A canvas stroke: the line is centred on the edge of `r`.
    fn stroke(&mut self, r: Rect, line_width: f32, c: Rgba, scale: f32) {
        let h = line_width / 2.0;
        let outer = self.device(Rect { x: r.x - h, y: r.y - h, width: r.width + line_width, height: r.height + line_width }, scale);
        let inner = self.device(Rect { x: r.x + h, y: r.y + h, width: r.width - line_width, height: r.height - line_width }, scale);
        for y in outer.1.max(0)..outer.3.min(self.height as i32) {
            for x in outer.0.max(0)..outer.2.min(self.width as i32) {
                let inside = x >= inner.0 && x < inner.2 && y >= inner.1 && y < inner.3;
                if !inside {
                    self.blend(x, y, [c.r, c.g, c.b, 255], c.a);
                }
            }
        }
    }

    /// Fills by the even-odd rule, at pixel centres.
    fn polygon(&mut self, points: &[(f32, f32)], c: Rgba, scale: f32) {
        let pts: Vec<(f32, f32)> = points.iter().map(|&(x, y)| (x * scale, y * scale)).collect();
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &pts {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(self.height as i32) {
            for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(self.width as i32) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut inside = false;
                for i in 0..pts.len() {
                    let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                    if (a.1 > py) != (b.1 > py) && px < a.0 + (py - a.1) * (b.0 - a.0) / (b.1 - a.1) {
                        inside = !inside;
                    }
                }
                if inside {
                    self.blend(x, y, [c.r, c.g, c.b, 255], c.a);
                }
            }
        }
    }

    /// The mark is 0.7 of the cell high, as the web app's text was.
    fn question_mark(&mut self, (x0, y0, x1, y1): (i32, i32, i32, i32)) {
        let dot = ((y1 - y0) as f32 * 0.7 / 7.0).floor().max(1.0) as i32;
        let left = x0 + ((x1 - x0) - 5 * dot) / 2;
        let top = y0 + ((y1 - y0) - 7 * dot) / 2;
        for (row, line) in QUESTION.iter().enumerate() {
            for (col, ch) in line.chars().enumerate() {
                if ch == '#' {
                    let (x, y) = (left + col as i32 * dot, top + row as i32 * dot);
                    self.fill((x, y, x + dot, y + dot), MISSING_TEXT);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tileset::TileRect;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const CLEAR: [u8; 4] = [0, 0, 0, 0];

    fn sheet() -> RgbaImage {
        let mut s = RgbaImage::new(2, 2);
        s.put_pixel(0, 0, image::Rgba(RED));
        s.put_pixel(1, 0, image::Rgba(GREEN));
        s.put_pixel(0, 1, image::Rgba(BLUE));
        s.put_pixel(1, 1, image::Rgba(WHITE));
        s
    }

    fn at(img: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        img[i..i + 4].try_into().unwrap()
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect { x, y, width, height }
    }

    fn tile(dst: Rect) -> DrawOp {
        DrawOp::Tile { src: TileRect { x: 0, y: 0, width: 2, height: 2 }, dst }
    }

    #[test]
    fn a_tile_scales_nearest_with_hard_edges() {
        // Two points at 2x: each sheet pixel is a 2x2 block of device pixels.
        let img = composite(&[tile(rect(1.0, 1.0, 2.0, 2.0))], &sheet(), 2.0, 8, 8);
        assert_eq!(at(&img, 8, 1, 1), CLEAR);
        assert_eq!(at(&img, 8, 2, 2), RED);
        assert_eq!(at(&img, 8, 3, 3), RED);
        assert_eq!(at(&img, 8, 4, 2), GREEN);
        assert_eq!(at(&img, 8, 5, 3), GREEN);
        assert_eq!(at(&img, 8, 2, 4), BLUE);
        assert_eq!(at(&img, 8, 5, 5), WHITE);
        assert_eq!(at(&img, 8, 6, 6), CLEAR);
    }

    #[test]
    fn a_tile_past_the_edge_is_cut_off() {
        let img = composite(&[tile(rect(3.0, 3.0, 2.0, 2.0))], &sheet(), 1.0, 4, 4);
        assert_eq!(at(&img, 4, 3, 3), RED);
    }

    #[test]
    fn a_tint_blends_over_the_tile() {
        let ops = [
            tile(rect(0.0, 0.0, 2.0, 2.0)),
            DrawOp::Fill { rect: rect(0.0, 0.0, 2.0, 2.0), color: Rgba { r: 255, g: 255, b: 255, a: 0.25 } },
        ];
        let img = composite(&ops, &sheet(), 1.0, 2, 2);
        assert_eq!(at(&img, 2, 0, 0), [255, 64, 64, 255]);
    }

    #[test]
    fn a_tint_on_nothing_keeps_its_own_alpha() {
        let ops = [DrawOp::Fill { rect: rect(0.0, 0.0, 1.0, 1.0), color: Rgba { r: 10, g: 20, b: 30, a: 0.5 } }];
        let img = composite(&ops, &sheet(), 1.0, 1, 1);
        assert_eq!(at(&img, 1, 0, 0), [10, 20, 30, 128]);
    }

    #[test]
    fn a_stroke_draws_only_the_outline() {
        let ops = [DrawOp::StrokeRect { rect: rect(2.0, 2.0, 4.0, 4.0), color: Rgba { r: 1, g: 2, b: 3, a: 1.0 }, line_width: 2.0 }];
        let img = composite(&ops, &sheet(), 1.0, 8, 8);
        assert_eq!(at(&img, 8, 1, 1), [1, 2, 3, 255]);
        assert_eq!(at(&img, 8, 2, 4), [1, 2, 3, 255]);
        assert_eq!(at(&img, 8, 4, 4), CLEAR);
        assert_eq!(at(&img, 8, 0, 0), CLEAR);
    }

    #[test]
    fn a_missing_tile_shows_its_box_and_mark() {
        let img = composite(&[DrawOp::MissingTile { rect: rect(0.0, 0.0, 20.0, 20.0) }], &sheet(), 1.0, 20, 20);
        let rgb = |c: Rgba| [c.r, c.g, c.b, 255];
        assert_eq!(at(&img, 20, 0, 0), rgb(MISSING_STROKE));
        assert_eq!(at(&img, 20, 2, 2), rgb(MISSING_FILL));
        let mark = (0..20 * 20).filter(|i| at(&img, 20, i % 20, i / 20) == rgb(MISSING_TEXT)).count();
        assert!(mark > 10, "the ? has {mark} pixels");
    }

    #[test]
    fn a_heart_fills_its_middle() {
        let points = [(5.0, 9.0), (1.0, 4.0), (3.0, 1.0), (5.0, 3.0), (7.0, 1.0), (9.0, 4.0)];
        let img = composite(&[DrawOp::Heart { points }], &sheet(), 1.0, 10, 10);
        let c = PET_HEART_COLOR;
        assert_eq!(at(&img, 10, 5, 5), [c.r, c.g, c.b, 255]);
        assert_eq!(at(&img, 10, 0, 9), CLEAR);
    }
}
