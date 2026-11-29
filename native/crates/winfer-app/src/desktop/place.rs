//! Where the bubble and its panel go: plain math on screen rectangles.

/// Global screen points, y downwards (see the module above).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    pub fn center(&self) -> Point {
        Point { x: self.x + self.w / 2.0, y: self.y + self.h / 2.0 }
    }

    /// Moved (never resized) to lie within `area`; one larger than it starts at its top left.
    pub fn within(self, area: Rect) -> Rect {
        let fit = |at: f64, len: f64, from: f64, room: f64| at.min(from + room - len).max(from);
        Rect { x: fit(self.x, self.w, area.x, area.w), y: fit(self.y, self.h, area.y, area.h), ..self }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// Stays the same across restarts and re-plugging.
    pub id: String,
    pub frame: Rect,
    /// Without the menu bar and the Dock.
    pub visible: Rect,
    pub primary: bool,
}

/// The bubble's distance from a screen's bottom right corner (of its visible area), so it stays
/// in its corner when the resolution or the Dock changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inset {
    pub right: f64,
    pub bottom: f64,
}

/// Where it goes until the user drags it: just inside the bottom right corner.
pub const DEFAULT_INSET: Inset = Inset { right: 16.0, bottom: 16.0 };

/// The window of `size` (square) at `inset` on `screen`, kept on it.
pub fn at(screen: &Screen, inset: Inset, size: f64) -> Rect {
    let v = screen.visible;
    Rect { x: v.right() - inset.right - size, y: v.bottom() - inset.bottom - size, w: size, h: size }.within(v)
}

pub fn inset_of(screen: &Screen, window: Rect) -> Inset {
    let v = screen.visible;
    Inset { right: v.right() - window.right(), bottom: v.bottom() - window.bottom() }
}

/// The screen a window is on: the one under its middle, else the nearest.
pub fn screen_of(screens: &[Screen], window: Rect) -> Option<&Screen> {
    let c = window.center();
    let away = |s: &Screen| {
        let f = s.frame;
        let (dx, dy) = ((f.x - c.x).max(c.x - f.right()).max(0.0), (f.y - c.y).max(c.y - f.bottom()).max(0.0));
        dx * dx + dy * dy
    };
    screens.iter().find(|s| s.frame.contains(c)).or_else(|| screens.iter().min_by(|a, b| away(a).total_cmp(&away(b))))
}

/// The screen the bubble starts on: the one it was last on if it's connected, else the primary.
pub fn home_screen<'a>(screens: &'a [Screen], last: Option<&str>) -> Option<&'a Screen> {
    last.and_then(|id| screens.iter().find(|s| s.id == id)).or_else(|| screens.iter().find(|s| s.primary)).or_else(|| screens.first())
}

/// Where a drag that began with the pointer at `from` and the window at `start` has it now.
pub fn dragged(start: Rect, from: Point, now: Point) -> Rect {
    Rect { x: start.x + now.x - from.x, y: start.y + now.y - from.y, ..start }
}

/// The panel (speech, history, text field) next to the bubble: above it, or below when there's no
/// room above; its edge lines up with the bubble's on the side away from the nearer screen edge.
pub fn beside(bubble: Rect, (w, h): (f64, f64), screen: &Screen) -> Rect {
    const GAP: f64 = 6.0;
    let v = screen.visible;
    let x = if bubble.center().x >= v.center().x { bubble.right() - w } else { bubble.x };
    let above = bubble.y - GAP - h;
    let y = if above >= v.y { above } else { bubble.bottom() + GAP };
    Rect { x, y, w, h }.within(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: &str, x: f64, y: f64, w: f64, h: f64, primary: bool) -> Screen {
        // A menu bar of 25 points.
        Screen { id: id.into(), frame: Rect { x, y, w, h }, visible: Rect { x, y: y + 25.0, w, h: h - 25.0 }, primary }
    }

    fn two() -> Vec<Screen> {
        vec![screen("a", 0.0, 0.0, 1440.0, 900.0, true), screen("b", 1440.0, -200.0, 2560.0, 1440.0, false)]
    }

    #[test]
    fn the_bubble_starts_in_the_bottom_right_corner_and_keeps_its_inset() {
        let s = two();
        let r = at(&s[0], DEFAULT_INSET, 80.0);
        assert_eq!(r, Rect { x: 1344.0, y: 804.0, w: 80.0, h: 80.0 });
        assert_eq!(inset_of(&s[0], r), DEFAULT_INSET);
        // The same inset on another screen is that screen's corner.
        assert_eq!(at(&s[1], DEFAULT_INSET, 80.0), Rect { x: 3904.0, y: 1144.0, w: 80.0, h: 80.0 });
    }

    #[test]
    fn a_saved_place_off_a_smaller_screen_is_pulled_back_on() {
        let s = two();
        let r = at(&s[0], Inset { right: 2000.0, bottom: -50.0 }, 80.0);
        assert_eq!(r, Rect { x: 0.0, y: 820.0, w: 80.0, h: 80.0 });
        assert_eq!(at(&s[0], Inset { right: 0.0, bottom: 5000.0 }, 80.0).y, 25.0);
    }

    #[test]
    fn the_screen_of_a_window_is_under_its_middle_or_the_nearest() {
        let s = two();
        let on = |x, y| screen_of(&s, Rect { x, y, w: 80.0, h: 80.0 }).unwrap().id.clone();
        assert_eq!(on(100.0, 100.0), "a");
        assert_eq!(on(1420.0, 100.0), "b", "its middle is past the edge");
        assert_eq!(on(-500.0, 100.0), "a");
        assert_eq!(on(5000.0, 100.0), "b");
        assert_eq!(screen_of(&[], Rect::default()), None);
    }

    #[test]
    fn a_screen_that_is_gone_falls_back_to_the_primary_one() {
        let s = two();
        assert_eq!(home_screen(&s, Some("b")).unwrap().id, "b");
        assert_eq!(home_screen(&s, Some("gone")).unwrap().id, "a");
        assert_eq!(home_screen(&s, None).unwrap().id, "a");
        assert_eq!(home_screen(&[], None), None);
    }

    #[test]
    fn dragging_moves_by_what_the_pointer_moved() {
        let start = Rect { x: 10.0, y: 20.0, w: 80.0, h: 80.0 };
        let r = dragged(start, Point { x: 50.0, y: 50.0 }, Point { x: 45.0, y: 80.0 });
        assert_eq!((r.x, r.y, r.w), (5.0, 50.0, 80.0));
    }

    #[test]
    fn the_panel_opens_above_towards_the_middle_and_below_at_the_top() {
        let s = two();
        let bottom_right = at(&s[0], DEFAULT_INSET, 80.0);
        let p = beside(bottom_right, (320.0, 200.0), &s[0]);
        assert_eq!((p.right(), p.bottom()), (bottom_right.right(), bottom_right.y - 6.0));
        let top_left = Rect { x: 4.0, y: 30.0, w: 80.0, h: 80.0 };
        let p = beside(top_left, (320.0, 200.0), &s[0]);
        assert_eq!((p.x, p.y), (4.0, 116.0));
    }
}
