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

/// The part of `area` the auto-placed cards use: all of it, unless something (the focused window,
/// a card the user placed) is in it; then the largest strip beside that (left, right, above or
/// below) that is still usable, so a new graphic prefers the side away from what's in use.
fn free_area(area: Rect, avoid: &[Rect]) -> Rect {
    let avoid: Vec<Rect> = avoid.iter().copied().filter(|a| overlaps(*a, area)).collect();
    if avoid.is_empty() {
        return area;
    }
    let strips = avoid.iter().flat_map(|a| {
        [
            Rect { w: a.x - GAP - area.x, ..area },
            Rect { x: a.right() + GAP, w: area.right() - a.right() - GAP, ..area },
            Rect { h: a.y - GAP - area.y, ..area },
            Rect { y: a.bottom() + GAP, h: area.bottom() - a.bottom() - GAP, ..area },
        ]
    });
    strips
        .filter(|s| s.w >= MIN_STRIP.0 && s.h >= MIN_STRIP.1 && !avoid.iter().any(|a| overlaps(*s, *a)))
        .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
        .unwrap_or(area)
}

/// The smallest strip beside a window worth tiling into.
const MIN_STRIP: (f64, f64) = (360.0, 240.0);
/// Auto-placed cards are never scaled below this share of their own size.
const MIN_SCALE: f64 = 0.35;

/// Where auto-placed cards of `sizes` go on `screen`: one in the middle of the visible area, several
/// in rows (2 side by side, 3 as a triangle or a row, 4 as a 2×2 grid, …) that are centred as a
/// whole and row by row. All are scaled by one factor (never up; down to [`MIN_SCALE`]) so they fit
/// with a margin and don't overlap. `avoid`: what's in use already (the focused window, cards the
/// user placed): the cards go beside it when there's room. The result is in the order of `sizes`.
pub fn tile(screen: &Screen, sizes: &[(f64, f64)], avoid: &[Rect]) -> Vec<Rect> {
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }
    let v = screen.visible;
    let area = free_area(Rect { x: v.x + MARGIN, y: v.y + MARGIN, w: (v.w - 2.0 * MARGIN).max(1.0), h: (v.h - 2.0 * MARGIN).max(1.0) }, avoid);
    let sizes: Vec<(f64, f64)> = sizes.iter().map(|&(w, h)| (w.max(1.0), h.max(1.0))).collect();
    // For each number of rows, the cards per row as even as can be (the first rows get the extra).
    let arrangements = (1..=n).map(|rows| {
        let (base, extra) = (n / rows, n % rows);
        let mut at = 0;
        let rows: Vec<std::ops::Range<usize>> = (0..rows)
            .map(|r| {
                let len = base + usize::from(r < extra);
                at += len;
                at - len..at
            })
            .collect();
        let fit = |room: f64, parts: usize, sum: f64| (room - GAP * (parts.saturating_sub(1)) as f64) / sum.max(1.0);
        let width_k = rows.iter().map(|r| fit(area.w, r.len(), sizes[r.clone()].iter().map(|s| s.0).sum())).fold(f64::INFINITY, f64::min);
        let heights: Vec<f64> = rows.iter().map(|r| sizes[r.clone()].iter().map(|s| s.1).fold(0.0, f64::max)).collect();
        let height_k = fit(area.h, rows.len(), heights.iter().sum());
        let k = width_k.min(height_k).clamp(MIN_SCALE, 1.0);
        // How far the block's shape is from the area's (in ratio), to choose between equally big ones.
        let block_w = rows.iter().map(|r| sizes[r.clone()].iter().map(|s| s.0 * k).sum::<f64>() + GAP * (r.len() - 1) as f64).fold(0.0, f64::max);
        let block_h = heights.iter().map(|h| h * k).sum::<f64>() + GAP * (rows.len() - 1) as f64;
        let shape = ((block_w / block_h) / (area.w / area.h)).ln().abs();
        (rows, heights, k, shape)
    });
    let (rows, heights, k, _) = arrangements
        .max_by(|a, b| ((a.2 * 1000.0).round()).total_cmp(&(b.2 * 1000.0).round()).then(b.3.total_cmp(&a.3)))
        .expect("at least one arrangement");
    let block_h = heights.iter().map(|h| h * k).sum::<f64>() + GAP * (rows.len() - 1) as f64;
    let mut out = vec![Rect::default(); n];
    let mut y = area.y + (area.h - block_h).max(0.0) / 2.0;
    for (row, height) in rows.iter().zip(&heights) {
        let row_h = height * k;
        let row_w = sizes[row.clone()].iter().map(|s| s.0 * k).sum::<f64>() + GAP * (row.len() - 1) as f64;
        let mut x = area.x + (area.w - row_w).max(0.0) / 2.0;
        for i in row.clone() {
            let (w, h) = ((sizes[i].0 * k).round(), (sizes[i].1 * k).round());
            out[i] = Rect { x: x.round(), y: (y + (row_h - h) / 2.0).round(), w, h };
            x += sizes[i].0 * k + GAP;
        }
        y += row_h + GAP;
    }
    out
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

    /// No two overlap, all lie within the visible area (with the margin), in input order.
    fn assert_tiled(s: &Screen, rects: &[Rect]) {
        let inner = Rect { x: s.visible.x + MARGIN, y: s.visible.y + MARGIN, w: s.visible.w - 2.0 * MARGIN, h: s.visible.h - 2.0 * MARGIN };
        for (i, r) in rects.iter().enumerate() {
            assert_eq!(r.within(inner), *r, "{r:?} leaves {inner:?}");
            for o in &rects[i + 1..] {
                assert!(!overlaps(*r, *o), "{r:?} over {o:?}");
            }
        }
    }

    fn mid(r: Rect) -> Point {
        r.center()
    }

    #[test]
    fn one_card_goes_in_the_middle_of_the_visible_area() {
        let s = screen("a", 0.0, 0.0, 1440.0, 900.0, true);
        let r = tile(&s, &[(520.0, 340.0)], &[]);
        assert_eq!((r[0].x, r[0].w, r[0].h), (460.0, 520.0, 340.0));
        assert!((mid(r[0]).x - s.visible.center().x).abs() <= 1.0 && (mid(r[0]).y - s.visible.center().y).abs() <= 1.0);
        // A card larger than the screen shrinks to fit it with a margin.
        let big = tile(&s, &[(3000.0, 2000.0)], &[]);
        assert_tiled(&s, &big);
        assert!(big[0].w <= s.visible.w - 32.0 && big[0].h <= s.visible.h - 32.0);
        assert!((big[0].w / big[0].h - 1.5).abs() < 0.01, "its aspect ratio stays");
        assert!(tile(&s, &[], &[]).is_empty());
    }

    #[test]
    fn two_sit_side_by_side_as_a_centred_pair() {
        let s = screen("a", 0.0, 0.0, 1440.0, 900.0, true);
        let r = tile(&s, &[(460.0, 300.0), (400.0, 300.0)], &[]);
        assert_tiled(&s, &r);
        assert_eq!(r[0].y, r[1].y, "one row");
        assert!(r[0].right() < r[1].x, "in order, left to right");
        let (left, right) = (r[0].x - s.visible.x, s.visible.right() - r[1].right());
        assert!((left - right).abs() <= 1.0, "centred as a pair: {left} / {right}");
        assert!((mid(Rect { x: r[0].x, y: r[0].y, w: r[1].right() - r[0].x, h: r[0].h }).y - s.visible.center().y).abs() <= 1.0);
        // On a portrait screen they stack instead.
        let tall = screen("t", 0.0, 0.0, 700.0, 1400.0, true);
        let r = tile(&tall, &[(460.0, 300.0), (460.0, 300.0)], &[]);
        assert_tiled(&tall, &r);
        assert_eq!(r[0].x, r[1].x);
        assert!(r[0].bottom() < r[1].y);
    }

    #[test]
    fn three_make_a_triangle_four_a_grid_and_up_to_six_fit() {
        let s = screen("a", 0.0, 0.0, 1440.0, 900.0, true);
        let c = (400.0, 300.0);
        let three = tile(&s, &[c; 3], &[]);
        assert_tiled(&s, &three);
        assert_eq!(three.iter().map(|r| r.w).collect::<Vec<_>>(), vec![400.0; 3], "full size");
        let four = tile(&s, &[c; 4], &[]);
        assert_tiled(&s, &four);
        let xs: std::collections::BTreeSet<i64> = four.iter().map(|r| r.x as i64).collect();
        let ys: std::collections::BTreeSet<i64> = four.iter().map(|r| r.y as i64).collect();
        assert_eq!((xs.len(), ys.len()), (2, 2), "a 2×2 grid: {four:?}");
        let centre = |rs: &[Rect]| Point { x: rs.iter().map(|r| mid(*r).x).sum::<f64>() / rs.len() as f64, y: rs.iter().map(|r| mid(*r).y).sum::<f64>() / rs.len() as f64 };
        assert!((centre(&four).x - s.visible.center().x).abs() <= 1.0 && (centre(&four).y - s.visible.center().y).abs() <= 1.0);
        for n in 1..=6 {
            let r = tile(&s, &vec![(520.0, 340.0); n], &[]);
            assert_eq!(r.len(), n);
            assert_tiled(&s, &r);
            // The first block is centred on the screen horizontally.
            let (l, rt) = (r.iter().map(|r| r.x).fold(f64::MAX, f64::min), r.iter().map(|r| r.right()).fold(f64::MIN, f64::max));
            assert!(((l - s.visible.x) - (s.visible.right() - rt)).abs() <= 2.0, "n={n}");
        }
        // 3 in the triangle: a pair above, the third centred below it.
        let t = tile(&s, &[(520.0, 340.0); 3], &[]);
        assert!(t[0].y == t[1].y && t[2].y > t[0].bottom());
        assert!((mid(t[2]).x - s.visible.center().x).abs() <= 1.0);
    }

    #[test]
    fn mixed_aspect_ratios_scale_together_and_keep_their_shape() {
        let s = screen("a", 0.0, 0.0, 1440.0, 900.0, true);
        let sizes = [(900.0, 620.0), (340.0, 260.0), (480.0, 480.0), (300.0, 700.0), (460.0, 200.0)];
        for n in 1..=sizes.len() {
            let r = tile(&s, &sizes[..n], &[]);
            assert_tiled(&s, &r);
            for (rect, (w, h)) in r.iter().zip(&sizes) {
                assert!((rect.w / rect.h - w / h).abs() < 0.02, "{rect:?} vs {w}×{h}");
                assert!(rect.w <= *w && rect.h <= *h, "never bigger than asked");
            }
        }
    }

    #[test]
    fn small_screens_shrink_the_cards_instead_of_overflowing() {
        let s = screen("small", 0.0, 0.0, 800.0, 600.0, true);
        for n in 1..=6 {
            let r = tile(&s, &vec![(520.0, 340.0); n], &[]);
            assert_tiled(&s, &r);
        }
        let six = tile(&s, &[(520.0, 340.0); 6], &[]);
        assert!(six.iter().all(|r| r.w >= 520.0 * MIN_SCALE - 1.0));
        // A tiny screen: still a rect inside it.
        let tiny = screen("tiny", 0.0, 0.0, 300.0, 200.0, true);
        let r = tile(&tiny, &[(520.0, 340.0)], &[]);
        assert_eq!(r[0].within(tiny.visible), r[0]);
    }

    #[test]
    fn cards_go_beside_what_is_in_use() {
        let s = screen("a", 0.0, 0.0, 1440.0, 900.0, true);
        // A focused window on the left half: the cards take the right side.
        let focused = Rect { x: 0.0, y: 25.0, w: 700.0, h: 875.0 };
        let r = tile(&s, &[(520.0, 340.0)], &[focused]);
        assert!(r[0].x > focused.right(), "{:?}", r[0]);
        assert_tiled(&s, &r);
        let two = tile(&s, &[(520.0, 340.0), (520.0, 340.0)], &[focused]);
        assert!(two.iter().all(|r| !overlaps(*r, focused)));
        // On the right half: the left side.
        let right = Rect { x: 740.0, ..focused };
        assert!(tile(&s, &[(520.0, 340.0)], &[right])[0].right() < right.x);
        // A window that is nearly everything leaves it centred.
        let maxed = Rect { x: 0.0, y: 25.0, w: 1440.0, h: 875.0 };
        assert_eq!(tile(&s, &[(520.0, 340.0)], &[maxed]), tile(&s, &[(520.0, 340.0)], &[]));
        // One that's out of the way changes nothing.
        let far = Rect { x: 5000.0, y: 0.0, w: 100.0, h: 100.0 };
        assert_eq!(tile(&s, &[(520.0, 340.0)], &[far]), tile(&s, &[(520.0, 340.0)], &[]));
    }

    #[test]
    fn another_screen_tiles_on_its_own_visible_area() {
        let s = two();
        let r = tile(&s[1], &[(520.0, 340.0), (520.0, 340.0)], &[]);
        assert_tiled(&s[1], &r);
        assert!(r.iter().all(|r| s[1].visible.contains(mid(*r))));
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
