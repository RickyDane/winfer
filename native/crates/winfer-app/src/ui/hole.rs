//! Window backgrounds with a hole where the browser's page shows: its native view lies below
//! GPUI's, so nothing behind the panel may paint there, while menus and dialogs over it do.
//!
//! The panel cuts the hole while it lays out; backgrounds paint after that, around it.

use gpui_kit::*;
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Hole {
    /// The page shown through it.
    pub target: String,
    pub bounds: Bounds<Pixels>,
    /// Of the two bottom corners.
    pub radius: Pixels,
}

thread_local! {
    static HOLES: RefCell<HashMap<WindowId, Hole>> = RefCell::default();
}

/// Of a window whose own backgrounds are these: GPUI then draws what they leave as see-through.
pub fn window_background() -> WindowBackgroundAppearance {
    if super::browser::native::available() { WindowBackgroundAppearance::Transparent } else { WindowBackgroundAppearance::Opaque }
}

/// On whole pixels, so that the hole and the view in it end at the same ones.
pub fn snap(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let snap = |p: Point<Pixels>| p.map(|v| px((v.as_f32() * scale).round() / scale));
    Bounds::from_corners(snap(bounds.origin), snap(bounds.bottom_right()))
}

/// Cuts the window's hole for this frame.
pub fn cut(window: &Window, hole: Hole) {
    HOLES.with_borrow_mut(|h| h.insert(window.window_handle().window_id(), hole));
}

/// The view that [`cut`]s the hole, to draw in a window with a [`root_background`]. GPUI Fast
/// (Windows) draws a view that didn't change again without visiting it: the frame would end up without
/// a hole, and the page out of the window until the view next changed. Updated while the window's
/// own view renders, it's visited whenever that is, and the other way round.
pub fn cutter<V: 'static>(view: &Entity<V>, cx: &mut App) -> Entity<V> {
    view.update(cx, |_, _| {});
    view.clone()
}

/// A window's outermost background, its first child: every frame starts without a hole, and the
/// page is put in (or away from) the one the frame ended up with.
pub fn root_background(color: Hsla) -> impl IntoElement {
    canvas(
        move |_, window, _| {
            HOLES.with_borrow_mut(|h| h.remove(&window.window_handle().window_id()));
            super::browser::native::backdrop(window, color);
        },
        move |bounds, _, window, _| {
            let hole = HOLES.with_borrow(|h| h.get(&window.window_handle().window_id()).cloned());
            paint(hole.as_ref(), bounds, Corners::default(), color, window);
            if let Some(hole) = &hole {
                round(hole, color, window);
            }
            super::browser::native::settle(window, hole);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// What `.bg(color)` paints, for an element that the page shows in. Its first child.
pub fn background(color: Hsla, corners: Corners<Pixels>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let hole = HOLES.with_borrow(|h| h.get(&window.window_handle().window_id()).cloned());
            paint(hole.as_ref(), bounds, corners, color, window);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The space a hole leaves on each side of `bounds`; None when it isn't in there.
fn around(hole: Bounds<Pixels>, bounds: Bounds<Pixels>) -> Option<Edges<Pixels>> {
    let cut = hole.intersect(&bounds);
    (cut.size.width > px(0.0) && cut.size.height > px(0.0)).then(|| Edges {
        top: cut.top() - bounds.top(),
        right: bounds.right() - cut.right(),
        bottom: bounds.bottom() - cut.bottom(),
        left: cut.left() - bounds.left(),
    })
}

fn paint(hole: Option<&Hole>, bounds: Bounds<Pixels>, corners: Corners<Pixels>, color: Hsla, window: &mut Window) {
    let Some(edges) = hole.and_then(|h| around(h.bounds, bounds)) else {
        window.paint_quad(fill(bounds, color).corner_radii(corners));
        return;
    };
    // Its border is the background.
    window.paint_quad(quad(bounds, corners, transparent_black(), edges, color, BorderStyle::Solid));
}

/// Fills what the page's round corners leave of the hole: a frame around it whose inside is as
/// round. What is between the window's background and the page ends at those corners too.
fn round(hole: &Hole, color: Hsla, window: &mut Window) {
    let (r, b) = (hole.radius, hole.bounds);
    if r <= px(0.0) {
        return;
    }
    let frame = Bounds::new(point(b.left() - r, b.top()), size(b.size.width + r * 2.0, b.size.height + r));
    let corners = Corners { bottom_left: r * 2.0, bottom_right: r * 2.0, ..Default::default() };
    let edges = Edges { top: px(0.0), right: r, bottom: r, left: r };
    let bottom = Bounds::new(point(b.left(), b.bottom() - r), size(b.size.width, r));
    window.with_content_mask(Some(ContentMask { bounds: bottom }), |window| {
        window.paint_quad(quad(frame, corners, transparent_black(), edges, color, BorderStyle::Solid));
    });
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` attribute would stand in for the plain one.
    use super::{HOLES, Hole, around, cut, cutter, root_background};
    use gpui_kit::{AppContext as _, Bounds, Context, Edges, Entity, IntoElement, ParentElement as _, Pixels, Render, Styled as _, TestAppContext, Window, black, canvas, div, point, px, size};

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            canvas(|bounds, window, _| cut(window, Hole { target: "tab".into(), bounds, radius: px(0.0) }), |_, _, _, _| {}).size_full()
        }
    }

    struct Around(Entity<Page>);

    impl Render for Around {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(root_background(black())).child(cutter(&self.0, cx))
        }
    }

    /// GPUI Fast (Windows) skips views that didn't change.
    #[gpui_kit::test]
    fn the_hole_stays_when_only_the_window_around_the_page_draws_again(cx: &mut TestAppContext) {
        let (around, cx) = cx.add_window_view(|_, cx| Around(cx.new(|_| Page)));
        let holes = || HOLES.with_borrow(|h| h.len());
        cx.run_until_parked();
        assert_eq!(holes(), 1);
        for _ in 0..2 {
            around.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(holes(), 1);
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn a_background_goes_around_the_hole() {
        let window = rect(0.0, 0.0, 100.0, 80.0);
        assert_eq!(around(rect(60.0, 20.0, 30.0, 50.0), window), Some(Edges { top: px(20.0), right: px(10.0), bottom: px(10.0), left: px(60.0) }));
        // Reaching over an inner element's edges.
        assert_eq!(around(rect(60.0, 20.0, 30.0, 50.0), rect(50.0, 30.0, 30.0, 20.0)), Some(Edges { top: px(0.0), right: px(0.0), bottom: px(0.0), left: px(10.0) }));
        assert_eq!(around(rect(60.0, 20.0, 30.0, 50.0), rect(0.0, 0.0, 50.0, 80.0)), None);
    }
}
