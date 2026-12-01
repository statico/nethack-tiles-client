//! Works out how to paint the tile overlay on top of the terminal.
//!
//! The result is a list of draw operations, not pixels, so the rules can be
//! tested without a window. The view runs the list in order.
//!
//! The view must sample the tile sheet nearest-neighbour. NetHack tiles are
//! pixel art; smoothing turns them to mush when the cell size does not divide
//! evenly by the tile size.

use crate::glyph::GlyphFlags;
use crate::overlay::grid::TileEntry;
use crate::tileset::{TileRect, TilesetManifest};

/// Everything the painter needs to know about where to draw.
#[derive(Debug, Clone, Copy)]
pub struct OverlayTarget<'a> {
    pub manifest: &'a TilesetManifest,
    /// Size of one terminal cell, in logical pixels.
    pub cell_width: f32,
    pub cell_height: f32,
    /// Size of the overlay, in logical pixels.
    pub width_px: f32,
    pub height_px: f32,
    /// Draw each tile at a whole-number multiple of its native pixel size,
    /// centred in its cell, instead of stretching it to fill. Sharper, but it
    /// needs a cell at least as large as one tile -- which is what the cell
    /// width and height controls are for.
    pub pixel_perfect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// A colour with straight (not premultiplied) alpha from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba { r, g, b, a: 1.0 }
}

/// Matches the terminal theme's cursor colour.
pub const CURSOR_COLOR: Rgba = rgb(0xff, 0xb6, 0x42);
pub const INVISIBLE_TINT: Rgba = Rgba {
    r: 255,
    g: 255,
    b: 255,
    a: 0.25,
};
pub const DETECTED_TINT: Rgba = Rgba {
    r: 120,
    g: 180,
    b: 255,
    a: 0.30,
};
pub const PET_HEART_COLOR: Rgba = rgb(0xff, 0x33, 0x55);
/// The placeholder for a tile the sheet does not have: background, 1 px
/// border inset by half a pixel, and a "?" at 0.7 of the cell height.
pub const MISSING_FILL: Rgba = rgb(0x3a, 0x10, 0x20);
pub const MISSING_STROKE: Rgba = rgb(0xff, 0x55, 0x77);
pub const MISSING_TEXT: Rgba = rgb(0xff, 0x99, 0xaa);

#[derive(Debug, Clone, PartialEq)]
pub enum DrawOp {
    /// Make the whole overlay transparent.
    Clear {
        width: f32,
        height: f32,
    },
    /// Copy `src` from the tile sheet into `dst`, nearest-neighbour.
    Tile {
        src: TileRect,
        dst: Rect,
    },
    Fill {
        rect: Rect,
        color: Rgba,
    },
    StrokeRect {
        rect: Rect,
        color: Rgba,
        line_width: f32,
    },
    /// Fill the closed polygon through `points` in [`PET_HEART_COLOR`].
    Heart {
        points: [(f32, f32); 6],
    },
    /// Draw the placeholder for a tile index the sheet does not have; see
    /// [`MISSING_FILL`].
    MissingTile {
        rect: Rect,
    },
}

/// What a paint drew, so the UI can see a bad sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintReport {
    pub drawn: u32,
    /// Tiles whose index is not in the sheet -- the version-mismatch signal.
    pub missing: u32,
    /// Highest index the server asked for, or -1 if none.
    pub max_index: i64,
}

/// Paints `tiles`. `cursor` is the terminal's cursor cell as (row, col).
pub fn paint<'a>(
    target: &OverlayTarget,
    tiles: impl IntoIterator<Item = &'a TileEntry<GlyphFlags>>,
    cursor: Option<(usize, usize)>,
) -> (Vec<DrawOp>, PaintReport) {
    let mut report = PaintReport {
        drawn: 0,
        missing: 0,
        max_index: -1,
    };
    let (cw, ch) = (target.cell_width, target.cell_height);
    let mut ops = vec![DrawOp::Clear {
        width: target.width_px,
        height: target.height_px,
    }];
    let mut cursor_covered = false;

    for tile in tiles {
        report.max_index = report.max_index.max(i64::from(tile.tile));
        let x = tile.col as f32 * cw;
        let y = tile.row as f32 * ch;
        if x >= target.width_px || y >= target.height_px || x + cw <= 0.0 || y + ch <= 0.0 {
            continue;
        }
        let cell = Rect {
            x,
            y,
            width: cw,
            height: ch,
        };

        let Some(src) = target.manifest.tile_rect(tile.tile) else {
            report.missing += 1;
            ops.push(DrawOp::MissingTile { rect: cell });
            continue;
        };
        report.drawn += 1;

        // How many whole tiles fit in the cell; 0 means the cell is too small
        // for even one, so stretching is the only option that stays inside
        // the cell.
        let whole = if target.pixel_perfect {
            (cw / src.width as f32).min(ch / src.height as f32).floor()
        } else {
            0.0
        };
        let (dw, dh) = if whole >= 1.0 {
            (src.width as f32 * whole, src.height as f32 * whole)
        } else {
            (cw, ch)
        };
        ops.push(DrawOp::Tile {
            src,
            dst: Rect {
                x: x + (cw - dw) / 2.0,
                y: y + (ch - dh) / 2.0,
                width: dw,
                height: dh,
            },
        });

        if tile.flags.invisible || tile.flags.detected {
            let color = if tile.flags.invisible {
                INVISIBLE_TINT
            } else {
                DETECTED_TINT
            };
            ops.push(DrawOp::Fill { rect: cell, color });
        }

        if tile.flags.pet {
            ops.push(pet_heart(cell));
        }

        if cursor == Some((tile.row, tile.col)) {
            cursor_covered = true;
        }
    }

    // The overlay sits on top of the terminal, so the terminal's cursor is
    // behind the tile and invisible -- and during travel or a `;` look that
    // cursor *is* the thing the player is aiming, which made choosing a
    // destination impossible on any square that had a tile. An outline rather
    // than a block, because the tile underneath is what is being aimed at.
    if let Some((row, col)) = cursor.filter(|_| cursor_covered) {
        ops.push(DrawOp::StrokeRect {
            rect: Rect {
                x: col as f32 * cw + 1.0,
                y: row as f32 * ch + 1.0,
                width: cw - 2.0,
                height: ch - 2.0,
            },
            color: CURSOR_COLOR,
            line_width: 2.0,
        });
    }

    (ops, report)
}

/// The classic tty pet marker, in the corner of the tile.
fn pet_heart(cell: Rect) -> DrawOp {
    let size = (cell.width.min(cell.height) * 0.35).max(3.0);
    let cx = cell.x + size * 0.7;
    let cy = cell.y + cell.height - size * 0.7;
    DrawOp::Heart {
        points: [
            (cx, cy + size * 0.35),
            (cx - size * 0.5, cy - size * 0.1),
            (cx - size * 0.25, cy - size * 0.45),
            (cx, cy - size * 0.15),
            (cx + size * 0.25, cy - size * 0.45),
            (cx + size * 0.5, cy - size * 0.1),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyph::NetHackVersion;

    fn manifest() -> TilesetManifest {
        TilesetManifest {
            id: "t".into(),
            name: "T".into(),
            version: NetHackVersion::V36,
            tile_width: 16,
            tile_height: 16,
            columns: 40,
            tile_count: 1082,
        }
    }

    fn target(manifest: &TilesetManifest) -> OverlayTarget<'_> {
        OverlayTarget {
            manifest,
            cell_width: 10.0,
            cell_height: 20.0,
            width_px: 800.0,
            height_px: 480.0,
            pixel_perfect: false,
        }
    }

    fn tile(row: usize, col: usize, tile: u32) -> TileEntry<GlyphFlags> {
        tile_with(row, col, tile, GlyphFlags::default())
    }

    fn tile_with(row: usize, col: usize, tile: u32, flags: GlyphFlags) -> TileEntry<GlyphFlags> {
        TileEntry {
            row,
            col,
            tile,
            flags,
            ch: 'x',
        }
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn src(x: u32, y: u32) -> TileRect {
        TileRect {
            x,
            y,
            width: 16,
            height: 16,
        }
    }

    fn draws(ops: &[DrawOp]) -> Vec<(TileRect, Rect)> {
        ops.iter()
            .filter_map(|op| match op {
                DrawOp::Tile { src, dst } => Some((*src, *dst)),
                _ => None,
            })
            .collect()
    }

    fn strokes(ops: &[DrawOp]) -> Vec<Rect> {
        ops.iter()
            .filter_map(|op| match op {
                DrawOp::StrokeRect { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect()
    }

    fn fills(ops: &[DrawOp]) -> Vec<Rgba> {
        ops.iter()
            .filter_map(|op| match op {
                DrawOp::Fill { color, .. } => Some(*color),
                _ => None,
            })
            .collect()
    }

    fn hearts(ops: &[DrawOp]) -> usize {
        ops.iter()
            .filter(|op| matches!(op, DrawOp::Heart { .. }))
            .count()
    }

    #[test]
    fn clears_the_whole_canvas_before_drawing() {
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(0, 0, 1)], None);
        assert_eq!(
            ops.first(),
            Some(&DrawOp::Clear {
                width: 800.0,
                height: 480.0
            })
        );
    }

    #[test]
    fn draws_nothing_when_there_are_no_tiles() {
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[], None);
        assert!(draws(&ops).is_empty());
    }

    #[test]
    fn maps_a_tile_index_to_its_sheet_rect_and_the_cell_to_its_pixel_rect() {
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(3, 5, 41)], None);
        // Tile 41 at 40 columns -> column 1, row 1 of the sheet.
        // Cell (row 3, col 5) -> x = 5*10, y = 3*20.
        assert_eq!(draws(&ops), [(src(16, 16), rect(50.0, 60.0, 10.0, 20.0))]);
    }

    #[test]
    fn draws_the_tile_at_the_origin_for_cell_0_0_and_tile_0() {
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(0, 0, 0)], None);
        assert_eq!(draws(&ops), [(src(0, 0), rect(0.0, 0.0, 10.0, 20.0))]);
    }

    #[test]
    fn draws_every_tile_it_is_given() {
        let m = manifest();
        let tiles = [tile(0, 0, 1), tile(1, 1, 2), tile(2, 2, 3)];
        let (ops, _) = paint(&target(&m), &tiles, None);
        assert_eq!(draws(&ops).len(), 3);
    }

    #[test]
    fn draws_a_placeholder_instead_of_a_tile_when_the_index_is_off_the_sheet() {
        // This is the tileset/server version mismatch case: it must be
        // visible, not silently blank.
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(1, 1, 99999)], None);
        assert!(draws(&ops).is_empty());
        assert!(ops.contains(&DrawOp::MissingTile {
            rect: rect(10.0, 20.0, 10.0, 20.0)
        }));
    }

    #[test]
    fn marks_a_pet_with_an_extra_overlay_on_top_of_its_tile() {
        let m = manifest();
        let pet = GlyphFlags {
            pet: true,
            ..GlyphFlags::default()
        };
        let (ops, _) = paint(&target(&m), &[tile_with(1, 1, 10, pet)], None);
        assert_eq!(draws(&ops).len(), 1);
        assert_eq!(hearts(&ops), 1);
        // On top: after the tile.
        assert!(matches!(ops.last(), Some(DrawOp::Heart { .. })));
    }

    #[test]
    fn draws_the_pet_heart_in_the_bottom_left_corner() {
        let m = manifest();
        let pet = GlyphFlags {
            pet: true,
            ..GlyphFlags::default()
        };
        let (ops, _) = paint(&target(&m), &[tile_with(1, 1, 10, pet)], None);
        // size = max(3, min(10, 20) * 0.35) = 3.5; centre at
        // (10 + 3.5*0.7, 20 + 20 - 3.5*0.7).
        let Some(DrawOp::Heart { points }) = ops.last() else {
            panic!("no heart");
        };
        let (cx, cy, s) = (10.0 + 3.5 * 0.7, 40.0 - 3.5 * 0.7, 3.5_f32);
        let expected = [
            (cx, cy + s * 0.35),
            (cx - s * 0.5, cy - s * 0.1),
            (cx - s * 0.25, cy - s * 0.45),
            (cx, cy - s * 0.15),
            (cx + s * 0.25, cy - s * 0.45),
            (cx + s * 0.5, cy - s * 0.1),
        ];
        for ((x, y), (ex, ey)) in points.iter().zip(expected) {
            assert!((x - ex).abs() < 1e-4 && (y - ey).abs() < 1e-4);
        }
    }

    #[test]
    fn does_not_mark_a_non_pet() {
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(1, 1, 10)], None);
        assert_eq!(hearts(&ops), 0);
    }

    #[test]
    fn tints_a_detected_monster() {
        let m = manifest();
        let detected = GlyphFlags {
            detected: true,
            ..GlyphFlags::default()
        };
        let (ops, _) = paint(&target(&m), &[tile_with(1, 1, 10, detected)], None);
        assert_eq!(fills(&ops), [DETECTED_TINT]);
    }

    #[test]
    fn gives_the_invisible_tint_when_a_monster_is_both_detected_and_invisible() {
        let m = manifest();
        let both = GlyphFlags {
            detected: true,
            invisible: true,
            ..GlyphFlags::default()
        };
        let (ops, _) = paint(&target(&m), &[tile_with(1, 1, 10, both)], None);
        assert_eq!(fills(&ops), [INVISIBLE_TINT]);
    }

    #[test]
    fn draws_a_pixel_perfect_tile_at_a_whole_multiple_of_its_size_centred() {
        let m = manifest();
        let t = OverlayTarget {
            cell_width: 40.0,
            cell_height: 40.0,
            pixel_perfect: true,
            ..target(&m)
        };
        let (ops, _) = paint(&t, &[tile(0, 0, 0)], None);
        // A 16px tile in a 40px cell doubles to 32px, leaving 4px each side.
        assert_eq!(draws(&ops), [(src(0, 0), rect(4.0, 4.0, 32.0, 32.0))]);
    }

    #[test]
    fn stretches_to_the_cell_when_pixel_perfect_would_not_fit_even_once() {
        // A default terminal cell is much narrower than 16px. Drawing the tile
        // at its native size there would spill over the neighbouring columns,
        // so the stretched fit is the better of the two.
        let m = manifest();
        let t = OverlayTarget {
            pixel_perfect: true,
            ..target(&m)
        };
        let (ops, _) = paint(&t, &[tile(0, 0, 0)], None);
        assert_eq!(draws(&ops), [(src(0, 0), rect(0.0, 0.0, 10.0, 20.0))]);
    }

    #[test]
    fn stretches_to_the_cell_when_pixel_perfect_is_off() {
        let m = manifest();
        let t = OverlayTarget {
            cell_width: 40.0,
            cell_height: 40.0,
            ..target(&m)
        };
        let (ops, _) = paint(&t, &[tile(0, 0, 0)], None);
        assert_eq!(draws(&ops), [(src(0, 0), rect(0.0, 0.0, 40.0, 40.0))]);
    }

    #[test]
    fn skips_a_tile_that_falls_outside_the_canvas() {
        let m = manifest();
        let t = OverlayTarget {
            width_px: 40.0,
            height_px: 40.0,
            ..target(&m)
        };
        let (ops, _) = paint(&t, &[tile(50, 50, 1)], None);
        assert!(draws(&ops).is_empty());
    }

    #[test]
    fn draws_the_cursor_when_a_tile_is_sitting_on_top_of_it() {
        // The overlay covers the terminal, so the terminal's own cursor block
        // is invisible under a tile. That is the cursor NetHack parks on the
        // square you are choosing during travel, so it has to be drawn back on
        // top.
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(2, 3, 1)], Some((2, 3)));
        assert_eq!(
            ops.last(),
            Some(&DrawOp::StrokeRect {
                rect: rect(31.0, 41.0, 8.0, 18.0),
                color: CURSOR_COLOR,
                line_width: 2.0,
            })
        );
    }

    #[test]
    fn leaves_the_cursor_to_the_terminal_when_no_tile_covers_it() {
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(2, 3, 1)], Some((5, 0)));
        assert!(strokes(&ops).is_empty());
    }

    #[test]
    fn draws_no_cursor_when_none_was_given() {
        let m = manifest();
        let (ops, _) = paint(&target(&m), &[tile(2, 3, 1)], None);
        assert!(strokes(&ops).is_empty());
    }

    #[test]
    fn reports_nothing_drawn_for_an_empty_map() {
        let m = manifest();
        let (_, report) = paint(&target(&m), &[], None);
        assert_eq!(
            report,
            PaintReport {
                drawn: 0,
                missing: 0,
                max_index: -1
            }
        );
    }

    #[test]
    fn counts_the_tiles_it_drew() {
        let m = manifest();
        let (_, report) = paint(&target(&m), &[tile(0, 0, 1), tile(0, 1, 2)], None);
        assert_eq!((report.drawn, report.missing), (2, 0));
    }

    #[test]
    fn counts_indices_the_sheet_does_not_have() {
        // The signal that the sheet does not match the server's version.
        let m = manifest();
        let tiles = [tile(0, 0, 1), tile(0, 1, 1272), tile(0, 2, 1292)];
        let (_, report) = paint(&target(&m), &tiles, None);
        assert_eq!((report.drawn, report.missing), (1, 2));
    }

    #[test]
    fn reports_the_highest_index_the_server_asked_for() {
        // 5.0's "dark part of a room" is 1292; against a 1082-tile 3.6.7 sheet
        // that number is the evidence the wrong sheet is loaded.
        let m = manifest();
        let (_, report) = paint(&target(&m), &[tile(0, 0, 93), tile(0, 1, 1292)], None);
        assert_eq!(report.max_index, 1292);
    }

    #[test]
    fn does_not_count_a_tile_that_was_skipped_for_being_off_canvas() {
        let m = manifest();
        let t = OverlayTarget {
            width_px: 40.0,
            height_px: 40.0,
            ..target(&m)
        };
        let (_, report) = paint(&t, &[tile(50, 50, 1)], None);
        assert_eq!(report.drawn, 0);
    }
}
