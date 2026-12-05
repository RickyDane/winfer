//! Where popup menus go, shared by the app's context menu and the browser panel's.

/// Kept free between a menu and the window's edges.
pub(crate) const MENU_MARGIN: f32 = 8.0;

/// Where a menu opened at `at` goes: its top left corner and the height it may have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    pub x: f32,
    pub y: f32,
    pub max_h: f32,
}

/// Below and right of the cursor; flipped up or left when it would run off that edge; shifted
/// inside the window when it fits neither way. Never taller than the window less its margins.
pub(crate) fn place_menu(at: (f32, f32), size: (f32, f32), viewport: (f32, f32)) -> Placement {
    fn axis(at: f32, len: f32, room: f32) -> f32 {
        let end = room - MENU_MARGIN;
        let start = if at + len <= end {
            at
        } else if at - len >= MENU_MARGIN {
            at - len
        } else {
            end - len
        };
        start.min(end - len).max(MENU_MARGIN)
    }
    let max_h = (viewport.1 - 2.0 * MENU_MARGIN).max(0.0);
    Placement { x: axis(at.0, size.0, viewport.0), y: axis(at.1, size.1.min(max_h), viewport.1), max_h }
}

/// The next row after `from` going `step` (1 or -1) that `ok` accepts, wrapping around.
pub(crate) fn step_row(len: usize, from: Option<usize>, step: isize, ok: impl Fn(usize) -> bool) -> Option<usize> {
    let n = len as isize;
    let start = from.map_or(if step > 0 { -1 } else { n }, |i| i as isize);
    (1..=n).map(|k| (start + step * k).rem_euclid(n) as usize).find(|&i| ok(i))
}

#[cfg(test)]
mod tests {
    use super::{Placement, place_menu};

    #[test]
    fn a_menu_stays_inside_the_window() {
        let view = (800.0, 600.0);
        let at = |x, y, h| place_menu((x, y), (240.0, h), view);
        let max_h = 584.0;
        // Room below and right: at the cursor.
        assert_eq!(at(100.0, 100.0, 300.0), Placement { x: 100.0, y: 100.0, max_h });
        // Near the bottom right corner: flipped up and left.
        assert_eq!(at(780.0, 580.0, 300.0), Placement { x: 540.0, y: 280.0, max_h });
        // Fits neither below nor above: shifted up, the margin kept.
        assert_eq!(at(100.0, 300.0, 400.0), Placement { x: 100.0, y: 192.0, max_h });
        // Taller than the window: from the top margin, capped (it scrolls).
        assert_eq!(at(100.0, 590.0, 900.0), Placement { x: 100.0, y: 8.0, max_h });
        // A cursor inside the margin.
        assert_eq!(at(2.0, 3.0, 100.0), Placement { x: 8.0, y: 8.0, max_h });
    }
}
