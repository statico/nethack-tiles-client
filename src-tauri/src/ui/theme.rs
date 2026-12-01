//! Design tokens: colours, type, spacing, and the kit theme made from them.
//!
//! The palette comes from the tileset. The vanilla tiles paint their
//! background in RGB(71, 108, 108), so the chrome uses that slate-teal family
//! and the interface sits in the same light as the art.

use rune::{Color, TextStyle};
use rune_kit::{Kit, PaletteSeed};

/// PT Mono, bundled. It ships with macOS but not with Windows or Linux, and
/// the app must look the same on each. ParaType publish it under the OFL; the
/// licence is `fonts/PTMono-OFL.txt`. Only the regular weight is bundled,
/// and Rune does not make a false bold, so hierarchy comes from size and
/// colour. Every style asks for weight 400 to say so.
pub const FONTS: &[&[u8]] = &[include_bytes!("../../fonts/PTMono-Regular.ttf")];
pub const FAMILIES: (&str, &str) = ("PT Mono", "PT Mono");

/// The window and the terminal.
pub const DEEP: u32 = 0x0d1416;
/// Rows, form fields, the play bar.
pub const PANEL: u32 = 0x141f22;
/// Hover and focused rows.
pub const PANEL_LIFT: u32 = 0x1b2a2e;
/// One-point outlines only.
pub const EDGE: u32 = 0x2a4144;
/// The tileset's own background: the strip's ground and the selection bar.
pub const STONE: u32 = 0x476c6c;
pub const PARCHMENT: u32 = 0xcfc9b8;
pub const PARCHMENT_DIM: u32 = 0x8d968f;
/// Focus, the primary action, the terminal cursor.
pub const GOLD: u32 = 0xffb642;
/// Error rules. Too dark for text on a panel (3.5:1), so text uses
/// [`BLOOD_INK`].
pub const BLOOD: u32 = 0xd13a3a;
/// Error text: the lightest red that keeps the blood hue and reads at 4.5:1
/// on a panel.
pub const BLOOD_INK: u32 = 0xe25555;
/// "Ready for tiles" and the connected state.
pub const MOSS: u32 = 0x6fbf6a;

/// The grid. Every space is a multiple of it.
pub const CELL: f32 = 8.0;
/// Controls have small corners. Tiles and the terminal have none, because
/// pixel art has square corners.
pub const RADIUS: f32 = 2.0;
/// Tiles in the chrome are drawn at this whole-number scale of 16 px.
pub const TILE_SCALE: u32 = 2;

/// An sRGB `0xrrggbb` as Rune's linear colour.
pub fn c(rgb: u32) -> Color {
    let ch = |shift: u32| rune::color::srgb_decode(((rgb >> shift) & 0xff) as f32 / 255.0);
    Color { r: ch(16), g: ch(8), b: ch(0), a: 1.0 }
}

pub fn title() -> TextStyle {
    TextStyle::new(22.0, 400.0).lh(32.0)
}
pub fn section() -> TextStyle {
    TextStyle::new(15.0, 400.0).lh(24.0)
}
pub fn body() -> TextStyle {
    TextStyle::new(14.0, 400.0).lh(24.0)
}
pub fn small() -> TextStyle {
    TextStyle::new(13.0, 400.0).lh(16.0)
}
/// Field hints and secondary text: 13 on a 20 line, so a wrapped hint
/// stays readable.
pub fn hint() -> TextStyle {
    TextStyle::new(13.0, 400.0).lh(20.0)
}

/// The kit theme. The kit draws the text fields, selects and checkbox; this
/// puts them in the app's colours, type and corners.
pub fn kit() -> Kit {
    let mut k = Kit::from_palette(PaletteSeed { bg: c(DEEP), fg: c(PARCHMENT), accent: c(GOLD) });
    let p = &mut k.c;
    p.page = c(DEEP);
    p.bg_base = c(PANEL);
    p.bg_deep = c(DEEP);
    p.surface_base = c(PANEL);
    p.surface_weak = c(PANEL);
    p.surface_raised = c(PANEL);
    p.surface_raised_base = c(PANEL);
    p.surface_raised_hover = c(PANEL_LIFT);
    p.surface_hover = c(PANEL_LIFT);
    p.bg_button_neutral = c(PANEL);
    p.hover = c(PANEL_LIFT);
    p.text_base = c(PARCHMENT);
    p.text_strong = c(PARCHMENT);
    p.text_muted = c(PARCHMENT_DIM);
    p.text_weak = c(PARCHMENT_DIM);
    p.text_faint = c(PARCHMENT_DIM);
    p.border_base = c(EDGE);
    p.border_weak = c(EDGE);
    p.border_muted = c(EDGE);
    p.border_hover = c(STONE);
    p.border_focus = c(GOLD);
    p.border_active = c(GOLD);
    p.bg_accent = c(GOLD);
    p.text_accent = c(GOLD);
    p.icon_accent = c(GOLD);
    p.icon_base = c(PARCHMENT);
    p.icon_muted = c(PARCHMENT_DIM);
    p.danger.fg = c(BLOOD_INK);
    p.danger.border = c(BLOOD);
    k.radius.xs = RADIUS;
    k.radius.sm = RADIUS;
    k.radius.md = RADIUS;
    k.radius.lg = RADIUS;
    k.radius.xl = RADIUS;
    // The kit's type scale is 11 to 14 points in a sans face. Here
    // everything is PT Mono, and 14 is the body size.
    let ui = TextStyle::new(14.0, 400.0).lh(20.0);
    k.ty.ui = ui;
    k.ty.ui_medium = ui;
    k.ty.ui_compact = ui;
    k.ty.body = body();
    k.ty.body_medium = body();
    k.ty.text_small = small();
    k.ty.text_small_medium = small();
    k.ty.text_xsmall = small();
    k.ty.text_xsmall_medium = small();
    k.ty.small = small();
    k.ty.small_medium = small();
    // Fields are 32 points tall, four grid cells, so a field lines up with
    // a button beside it.
    k.metrics.field = Some(rune_kit::FieldMetrics {
        height: 4.0 * CELL,
        large_height: 4.0 * CELL,
        padding_x: CELL,
        radius: RADIUS,
        focus_width: 1.0,
        focus_offset: -1.0,
    });
    // The design has no shadows: a surface is told apart by its fill and
    // its one-point edge. The kit draws that edge as a shadow with no blur
    // and no offset, so only those stay.
    let e = &mut k.elevation;
    for v in [&mut e.raised, &mut e.floating, &mut e.overlay, &mut e.button_neutral, &mut e.button_contrast, &mut e.elements, &mut e.md] {
        v.retain(|s| s.blur == 0.0 && s.x == 0.0 && s.y == 0.0);
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(rgb: u32) -> f64 {
        let ch = |shift: u32| {
            let v = ((rgb >> shift) & 0xff) as f64 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG AA for body text, on every surface text sits on.
    #[test]
    fn text_colours_read_on_every_surface() {
        for fg in [PARCHMENT, PARCHMENT_DIM, GOLD, BLOOD_INK, MOSS] {
            for bg in [DEEP, PANEL] {
                assert!(contrast(fg, bg) >= 4.5, "{fg:06x} on {bg:06x}: {:.2}", contrast(fg, bg));
            }
        }
        // The primary button: deep text on gold.
        assert!(contrast(DEEP, GOLD) >= 4.5);
    }

    #[test]
    fn blood_is_not_for_text() {
        assert!(contrast(BLOOD, PANEL) < 4.5);
    }
}
