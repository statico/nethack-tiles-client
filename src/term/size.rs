//! The terminal size the game is told about.
//!
//! NetHack draws an 80-column map. Extra columns give it nothing, but each size
//! change sends a SIGWINCH, and NetHack 5.0 can exit when it gets one at the
//! wrong moment (for example in the role menu). So the size has a cap, and a
//! layout change above the cap, such as the Display panel opening or closing,
//! does not change the size the game sees.

pub const MAX_COLS: u32 = 132;
pub const MAX_ROWS: u32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    pub cols: u32,
    pub rows: u32,
}

/// Limits a fitted size to the cap.
pub fn clamp_size(size: TermSize) -> TermSize {
    TermSize {
        cols: size.cols.clamp(1, MAX_COLS),
        rows: size.rows.clamp(1, MAX_ROWS),
    }
}

pub fn same_size(a: Option<TermSize>, b: TermSize) -> bool {
    a == Some(b)
}

/// How many whole cells fit in an area. Not clamped: the caller decides.
pub fn fit(width_px: f32, height_px: f32, cell_width: f32, cell_height: f32) -> TermSize {
    // `as` saturates, so a zero cell size or a negative area cannot wrap.
    TermSize {
        cols: (width_px / cell_width).floor() as u32,
        rows: (height_px / cell_height).floor() as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(cols: u32, rows: u32) -> TermSize {
        TermSize { cols, rows }
    }

    #[test]
    fn keeps_a_size_under_the_cap() {
        assert_eq!(clamp_size(size(100, 40)), size(100, 40));
    }

    #[test]
    fn gives_a_wide_window_and_a_narrower_one_the_same_size() {
        // The Display panel open (175 columns) and closed (208 columns).
        assert_eq!(clamp_size(size(175, 48)), clamp_size(size(208, 48)));
    }

    #[test]
    fn limits_both_dimensions() {
        assert_eq!(clamp_size(size(400, 200)), size(MAX_COLS, MAX_ROWS));
    }

    #[test]
    fn never_goes_below_one_cell() {
        assert_eq!(clamp_size(size(0, 0)), size(1, 1));
    }

    #[test]
    fn is_not_the_same_before_any_size_was_sent() {
        assert!(!same_size(None, size(80, 24)));
    }

    #[test]
    fn compares_both_dimensions() {
        assert!(same_size(Some(size(80, 24)), size(80, 24)));
        assert!(!same_size(Some(size(80, 24)), size(80, 25)));
    }

    #[test]
    fn fits_whole_cells_and_drops_the_remainder() {
        assert_eq!(fit(805.0, 485.0, 10.0, 20.0), size(80, 24));
    }

    #[test]
    fn fits_nothing_into_an_area_smaller_than_a_cell() {
        assert_eq!(fit(5.0, 5.0, 10.0, 20.0), size(0, 0));
    }
}
