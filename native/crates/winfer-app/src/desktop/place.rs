//! Where the bubble and its panel go, and how coordinates convert between global points, a
//! screen's own points (the drawing overlay's), its pixels and screenshots of it: plain math on
//! screen rectangles. The computer control tools use the same conversions as the overlay, so a
//! mark and a click land on the same spot.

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
    /// Pixels per point (2 on Retina screens).
    pub scale: f64,
}

impl Screen {
    /// A point of this screen's own (from the top left of its whole frame, menu bar included: the
    /// overlay window's coordinates) as a global one.
    pub fn to_global(&self, local: Point) -> Point {
        Point { x: self.frame.x + local.x, y: self.frame.y + local.y }
    }

    pub fn to_local(&self, global: Point) -> Point {
        Point { x: global.x - self.frame.x, y: global.y - self.frame.y }
    }

    pub fn rect_to_local(&self, global: Rect) -> Rect {
        let at = self.to_local(Point { x: global.x, y: global.y });
        Rect { x: at.x, y: at.y, ..global }
    }

    pub fn rect_to_global(&self, local: Rect) -> Rect {
        let at = self.to_global(Point { x: local.x, y: local.y });
        Rect { x: at.x, y: at.y, ..local }
    }

    /// The screen's size in its own pixels.
    pub fn pixels(&self) -> (f64, f64) {
        (self.frame.w * self.scale, self.frame.h * self.scale)
    }
}

/// A pixel of a screenshot of `screen` that is `image` pixels large (at its full resolution or
/// scaled down, as sent to a model) → the screen's own point (see [`Screen::to_local`]).
pub fn shot_to_point(screen: &Screen, image: (f64, f64), pixel: Point) -> Point {
    let (sx, sy) = (if image.0 > 0.0 { screen.frame.w / image.0 } else { 0.0 }, if image.1 > 0.0 { screen.frame.h / image.1 } else { 0.0 });
    Point { x: pixel.x * sx, y: pixel.y * sy }
}

/// The other way: where a screen's own point is in a screenshot of `image` pixels.
#[cfg_attr(not(test), allow(dead_code))] // the computer_* tools (phase 5b-2)
pub fn point_to_shot(screen: &Screen, image: (f64, f64), local: Point) -> Point {
    let (sx, sy) = (if screen.frame.w > 0.0 { image.0 / screen.frame.w } else { 0.0 }, if screen.frame.h > 0.0 { image.1 / screen.frame.h } else { 0.0 });
    Point { x: local.x * sx, y: local.y * sy }
}

/// An Accessibility frame (AXPosition/AXSize: global points from the primary screen's top left,
/// y downwards, the same space as ours) → the screen it's on and the frame in that screen's own
/// points, where its overlay draws it.
pub fn ax_to_overlay(screens: &[Screen], ax: Rect) -> Option<(&Screen, Rect)> {
    let screen = screen_of(screens, ax)?;
    Some((screen, screen.rect_to_local(ax)))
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

/// A card's distance from the screen's edges and from what's already there.
const MARGIN: f64 = 16.0;
const GAP: f64 = 10.0;

/// A named place on a screen: -1 left or top, 0 the middle, 1 right or bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub x: i8,
    pub y: i8,
}

impl Anchor {
    /// "top-left", "bottom", "center", … (also with spaces or underscores, in either order).
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let mut at = Anchor { x: 0, y: 0 };
        for word in name.split(['-', '_', ' ']).filter(|w| !w.is_empty()) {
            match word {
                "left" if at.x == 0 => at.x = -1,
                "right" if at.x == 0 => at.x = 1,
                "top" if at.y == 0 => at.y = -1,
                "bottom" if at.y == 0 => at.y = 1,
                "center" | "centre" | "middle" => {}
                _ => return None,
            }
        }
        (!name.is_empty()).then_some(at)
    }
}

/// A window of `size` at a named place on `screen`.
pub fn anchored(screen: &Screen, (w, h): (f64, f64), at: Anchor) -> Rect {
    let v = screen.visible;
    let along = |side: i8, from: f64, room: f64, len: f64| match side {
        -1 => from + MARGIN,
        0 => from + (room - len) / 2.0,
        _ => from + room - MARGIN - len,
    };
    Rect { x: along(at.x, v.x, v.w, w), y: along(at.y, v.y, v.h, h), w, h }.within(v)
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

/// Where a new card goes: stacked from the `corner` (the bubble's) without covering anything in
/// `taken`, column by column towards the middle. With no room left, cascading over the others.
pub fn free_spot(screen: &Screen, (w, h): (f64, f64), corner: Anchor, taken: &[Rect]) -> Rect {
    let v = screen.visible;
    let (right, bottom) = (corner.x >= 0, corner.y >= 0);
    let first = anchored(screen, (w, h), Anchor { x: if right { 1 } else { -1 }, y: if bottom { 1 } else { -1 } });
    let mut xs: Vec<f64> = std::iter::once(first.x).chain(taken.iter().map(|t| if right { t.x - GAP - w } else { t.right() + GAP })).collect();
    let mut ys: Vec<f64> = std::iter::once(first.y).chain(taken.iter().map(|t| if bottom { t.y - GAP - h } else { t.bottom() + GAP })).collect();
    xs.retain(|x| *x >= v.x && *x + w <= v.right());
    ys.retain(|y| *y >= v.y && *y + h <= v.bottom());
    // Nearest to the corner first.
    xs.sort_by(|a, b| (a - first.x).abs().total_cmp(&(b - first.x).abs()));
    ys.sort_by(|a, b| (a - first.y).abs().total_cmp(&(b - first.y).abs()));
    let free = xs.iter().flat_map(|&x| ys.iter().map(move |&y| Rect { x, y, w, h })).find(|r| !taken.iter().any(|t| overlaps(*r, *t)));
    free.unwrap_or_else(|| {
        let step = 28.0 * (taken.len() % 10) as f64;
        let x = if right { first.x - step } else { first.x + step };
        let y = if bottom { first.y - step } else { first.y + step };
        Rect { x, y, w, h }.within(v)
    })
}

/// The corner of `screen` a window (the bubble) is nearest to.
pub fn corner_of(screen: &Screen, window: Rect) -> Anchor {
    let (c, mid) = (window.center(), screen.visible.center());
    Anchor { x: if c.x >= mid.x { 1 } else { -1 }, y: if c.y >= mid.y { 1 } else { -1 } }
}

/// A window taken to another screen, at the same place relative to it.
pub fn carried(window: Rect, from: &Screen, to: &Screen) -> Rect {
    let share = |at: f64, from: f64, room: f64| if room > 0.0 { ((at - from) / room).clamp(0.0, 1.0) } else { 0.0 };
    let (a, b) = (from.visible, to.visible);
    let (w, h) = (window.w.min(b.w), window.h.min(b.h));
    Rect { x: b.x + share(window.x, a.x, a.w - window.w) * (b.w - w), y: b.y + share(window.y, a.y, a.h - window.h) * (b.h - h), w, h }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_have_names() {
        assert_eq!(Anchor::parse("Top-Left"), Some(Anchor { x: -1, y: -1 }));
        assert_eq!(Anchor::parse("right_bottom"), Some(Anchor { x: 1, y: 1 }));
        assert_eq!(Anchor::parse("center"), Some(Anchor { x: 0, y: 0 }));
        assert_eq!(Anchor::parse("top"), Some(Anchor { x: 0, y: -1 }));
        assert_eq!((Anchor::parse(""), Anchor::parse("left-right"), Anchor::parse("up")), (None, None, None));
        let s = screen("a", 0.0, 0.0, 1000.0, 825.0, true);
        assert_eq!(anchored(&s, (200.0, 100.0), Anchor { x: 0, y: 0 }), Rect { x: 400.0, y: 375.0, w: 200.0, h: 100.0 });
        assert_eq!(anchored(&s, (200.0, 100.0), Anchor { x: -1, y: -1 }), Rect { x: 16.0, y: 41.0, w: 200.0, h: 100.0 });
    }

    #[test]
    fn cards_stack_from_the_bubbles_corner_without_overlapping() {
        let s = screen("a", 0.0, 0.0, 1440.0, 900.0, true);
        let bubble = at(&s, DEFAULT_INSET, 80.0);
        let corner = corner_of(&s, bubble);
        assert_eq!(corner, Anchor { x: 1, y: 1 });
        let mut taken = vec![bubble];
        let first = free_spot(&s, (400.0, 300.0), corner, &taken);
        assert_eq!((first.right(), first.bottom()), (1424.0, bubble.y - GAP), "above the bubble");
        for _ in 0..5 {
            let next = free_spot(&s, (400.0, 300.0), corner, &taken);
            assert!(!taken.iter().any(|t| overlaps(next, *t)), "{next:?} over {taken:?}");
            assert_eq!(next.within(s.visible), next);
            taken.push(next);
        }
        // The top left corner fills downwards and to the right.
        let corner = Anchor { x: -1, y: -1 };
        let a = free_spot(&s, (400.0, 300.0), corner, &[]);
        let b = free_spot(&s, (400.0, 300.0), corner, &[a]);
        assert_eq!((a.x, a.y, b.x, b.y), (16.0, 41.0, 16.0, a.bottom() + GAP));
    }

    #[test]
    fn a_full_screen_cascades() {
        let s = screen("a", 0.0, 0.0, 800.0, 600.0, true);
        let full = s.visible;
        let r = free_spot(&s, (400.0, 300.0), Anchor { x: 1, y: 1 }, &[full]);
        assert_eq!(r.within(s.visible), r);
        let again = free_spot(&s, (400.0, 300.0), Anchor { x: 1, y: 1 }, &[full, r]);
        assert_ne!(r, again);
    }

    #[test]
    fn another_screen_keeps_the_relative_place() {
        let s = two();
        let corner = anchored(&s[0], (400.0, 300.0), Anchor { x: 1, y: 1 });
        let there = carried(Rect { x: 1040.0, y: 600.0, ..corner }, &s[0], &s[1]);
        assert_eq!((there.right(), there.bottom()), (s[1].visible.right(), s[1].visible.bottom()));
        let big = carried(Rect { x: 0.0, y: 25.0, w: 2000.0, h: 400.0 }, &s[1], &s[0]);
        assert_eq!(big.w, 1440.0);
    }

    fn screen(id: &str, x: f64, y: f64, w: f64, h: f64, primary: bool) -> Screen {
        // A menu bar of 25 points.
        Screen { id: id.into(), frame: Rect { x, y, w, h }, visible: Rect { x, y: y + 25.0, w, h: h - 25.0 }, primary, scale: 2.0 }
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
    fn screenshots_ax_frames_and_the_overlay_share_one_conversion() {
        let s = two();
        let b = &s[1];
        // A point on screen b, its global place and back.
        let local = Point { x: 100.0, y: 50.0 };
        assert_eq!(b.to_global(local), Point { x: 1540.0, y: -150.0 });
        assert_eq!(b.to_local(b.to_global(local)), local);
        // A full-resolution screenshot (2×) and one scaled down to 1280 wide.
        assert_eq!(b.pixels(), (5120.0, 2880.0));
        assert_eq!(shot_to_point(b, b.pixels(), Point { x: 200.0, y: 100.0 }), local);
        assert_eq!(shot_to_point(b, (1280.0, 720.0), Point { x: 50.0, y: 25.0 }), local);
        assert_eq!(point_to_shot(b, (1280.0, 720.0), local), Point { x: 50.0, y: 25.0 });
        assert_eq!(shot_to_point(b, (0.0, 0.0), local), Point::default(), "no image, no point");
        // A button's AX frame on screen b lands in b's overlay.
        let (on, r) = ax_to_overlay(&s, Rect { x: 1600.0, y: 0.0, w: 80.0, h: 24.0 }).unwrap();
        assert_eq!((on.id.as_str(), r), ("b", Rect { x: 160.0, y: 200.0, w: 80.0, h: 24.0 }));
        assert_eq!(on.rect_to_global(r), Rect { x: 1600.0, y: 0.0, w: 80.0, h: 24.0 });
        assert_eq!(ax_to_overlay(&[], r), None);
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
