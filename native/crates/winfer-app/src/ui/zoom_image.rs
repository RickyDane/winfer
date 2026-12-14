//! A picture that can be zoomed (wheel, pinch, double click, buttons), scrolled and dragged around.
//! Used by the chat's full-size preview and the file viewer.

use crate::model::AppState;
use crate::theme::{self, Colors};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;

/// Zoom per notch of a mouse wheel, button or key press.
pub const STEP: f32 = 1.25;

pub enum Source {
    File(PathBuf),
    Data(Arc<Image>),
}

/// A click beside the picture or on the close button.
pub struct Dismiss;

/// Zoom (1 = fitted) and how far the picture's center sits from the view's center, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Transform {
    zoom: f32,
    pan: (f32, f32),
}

impl Default for Transform {
    fn default() -> Self {
        Self { zoom: 1.0, pan: (0.0, 0.0) }
    }
}

impl Transform {
    /// Zooms to `zoom`, keeping what is under `at` (relative to the view's center) where it is.
    fn zoom_to(self, zoom: f32, at: (f32, f32), max: f32) -> Self {
        let zoom = zoom.clamp(1.0, max);
        let k = zoom / self.zoom;
        Self { zoom, pan: (at.0 - (at.0 - self.pan.0) * k, at.1 - (at.1 - self.pan.1) * k) }
    }

    /// Keeps the picture from being moved further than its own edges; centered on an axis it fits.
    fn clamped(self, fitted: (f32, f32), view: (f32, f32)) -> Self {
        let limit = |fitted: f32, view: f32| ((fitted * self.zoom - view) / 2.0).max(0.0);
        let (x, y) = (limit(fitted.0, view.0), limit(fitted.1, view.1));
        Self { zoom: self.zoom, pan: (self.pan.0.clamp(-x, x), self.pan.1.clamp(-y, y)) }
    }
}

/// The picture's size at zoom 1: inside `view`, enlarged to fill it only with `upscale`.
fn fitted(natural: Option<(f32, f32)>, view: (f32, f32), upscale: bool) -> (f32, f32) {
    let Some((w, h)) = natural.filter(|(w, h)| *w > 0.0 && *h > 0.0) else { return view };
    let s = (view.0 / w).min(view.1 / h);
    let s = if upscale { s } else { s.min(1.0) };
    (w * s, h * s)
}

/// Far enough to reach 400% of the real size, and never less than 8x.
fn max_zoom(natural: Option<(f32, f32)>, fitted: (f32, f32)) -> f32 {
    natural.map_or(8.0, |n| (4.0 * n.0 / fitted.0.max(1.0)).max(8.0))
}

fn dimensions(source: &Source) -> Option<(f32, f32)> {
    let (w, h) = match source {
        Source::File(path) => image::image_dimensions(path).ok(),
        Source::Data(data) => image::ImageReader::new(std::io::Cursor::new(&data.bytes)).with_guessed_format().ok()?.into_dimensions().ok(),
    }?;
    Some((w as f32, h as f32))
}

pub struct ZoomImage {
    /// For the theme.
    app: Entity<AppState>,
    source: Source,
    natural: Option<(f32, f32)>,
    /// Space kept free around the fitted picture.
    inset: f32,
    upscale: bool,
    closable: bool,
    transform: Transform,
    viewport: Bounds<Pixels>,
    /// The left button is down: the pointer's last position, and whether it has moved since.
    drag: Option<Point<Pixels>>,
    dragged: bool,
}

impl EventEmitter<Dismiss> for ZoomImage {}

impl ZoomImage {
    pub fn new(app: Entity<AppState>, source: Source, inset: f32, upscale: bool) -> Self {
        let natural = dimensions(&source);
        Self { app, source, natural, inset, upscale, closable: false, transform: Transform::default(), viewport: Bounds::default(), drag: None, dragged: false }
    }

    /// A click beside the picture emits [`Dismiss`], and a close button does too.
    pub fn closable(mut self) -> Self {
        self.closable = true;
        self
    }

    /// Another version of the same picture: the zoom stays.
    pub fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        self.natural = dimensions(&source);
        self.source = source;
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn shown(&self) -> (f32, (f32, f32)) {
        (self.transform.zoom, self.transform.pan)
    }

    fn view_size(&self) -> (f32, f32) {
        let side = |v: Pixels| (v / px(1.0) - 2.0 * self.inset).max(1.0);
        (side(self.viewport.size.width), side(self.viewport.size.height))
    }

    fn fitted(&self) -> (f32, f32) {
        fitted(self.natural, self.view_size(), self.upscale)
    }

    fn from_center(&self, p: Point<Pixels>) -> (f32, f32) {
        let c = self.viewport.center();
        ((p.x - c.x) / px(1.0), (p.y - c.y) / px(1.0))
    }

    fn apply(&mut self, next: Transform, cx: &mut Context<Self>) {
        let next = next.clamped(self.fitted(), self.view_size());
        if next != self.transform {
            self.transform = next;
            cx.notify();
        }
    }

    /// Zooms by `factor` around `at` (the view's center without one).
    pub fn zoom_by(&mut self, factor: f32, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let at = at.map_or((0.0, 0.0), |p| self.from_center(p));
        let max = max_zoom(self.natural, self.fitted());
        self.apply(self.transform.zoom_to(self.transform.zoom * factor, at, max), cx);
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.apply(Transform::default(), cx);
    }

    fn pan_by(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        let (x, y) = self.transform.pan;
        self.apply(Transform { pan: (x + delta.x / px(1.0), y + delta.y / px(1.0)), ..self.transform }, cx);
    }

    /// Double click: from fitted to real size (at least 2x), otherwise back to fitted.
    fn toggle(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.transform.zoom > 1.0 {
            return self.reset(cx);
        }
        let real = self.natural.map_or(2.0, |n| (n.0 / self.fitted().0.max(1.0)).max(2.0));
        self.zoom_by(real, Some(at), cx);
    }

    /// Where the picture is, relative to the view's top left.
    fn frame(&self) -> Bounds<Pixels> {
        let (fw, fh) = self.fitted();
        let (w, h) = (fw * self.transform.zoom, fh * self.transform.zoom);
        let (vw, vh) = (self.viewport.size.width / px(1.0), self.viewport.size.height / px(1.0));
        Bounds::new(point(px((vw - w) / 2.0 + self.transform.pan.0), px((vh - h) / 2.0 + self.transform.pan.1)), size(px(w), px(h)))
    }

    fn picture(&self) -> Img {
        match &self.source {
            Source::File(path) => img(path.clone()),
            Source::Data(data) => img(data.clone()),
        }
        .object_fit(ObjectFit::Contain)
    }

    fn controls(&self, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let shown = self.natural.map_or(self.transform.zoom, |n| self.fitted().0 * self.transform.zoom / n.0);
        let button = |id: &'static str, label: String| {
            div().id(id).min_w(px(26.0)).h(px(24.0)).px_1p5().flex().items_center().justify_center().rounded_md().cursor_pointer().hover(move |d| d.bg(c.hover)).child(label)
        };
        div().id("zoom-controls").absolute().bottom(px(10.0)).left_0().right_0().mx_auto().w(px(132.0)).flex().items_center().justify_between().p(px(3.0))
            .rounded_lg().border_1().border_color(c.edge).bg(c.raised).text_color(c.fg).text_size(px(12.0))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(button("zoom-out", "−".into()).on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.0 / STEP, None, cx))))
            .child(button("zoom-reset", format!("{}%", (shown * 100.0).round())).flex_1().on_click(cx.listener(|this, _, _, cx| this.reset(cx))))
            .child(button("zoom-in", "+".into()).on_click(cx.listener(|this, _, _, cx| this.zoom_by(STEP, None, cx))))
    }
}

impl Render for ZoomImage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(&self.app.read(cx).theme);
        let view = cx.entity();
        let measured = self.viewport.size.width > px(0.0);
        let pannable = measured && {
            let (frame, (vw, vh)) = (self.frame(), self.view_size());
            frame.size.width > px(vw + 0.5) || frame.size.height > px(vh + 0.5)
        };
        let dragging = self.drag.is_some();
        // Measures the view, and follows a drag that leaves it.
        let measure = canvas(
            {
                let view = view.clone();
                move |bounds, window, cx| {
                    if view.read(cx).viewport != bounds {
                        view.update(cx, |this, _| {
                            this.viewport = bounds;
                            this.transform = this.transform.clamped(this.fitted(), this.view_size());
                        });
                        let id = view.entity_id();
                        window.on_next_frame(move |_, cx| cx.notify(id));
                    }
                }
            },
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let moving = view.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    moving.update(cx, |this, cx| {
                        let Some(last) = this.drag else { return };
                        if e.pressed_button != Some(MouseButton::Left) {
                            this.drag = None;
                            return cx.notify();
                        }
                        if e.position != last {
                            this.drag = Some(e.position);
                            this.dragged = true;
                            this.pan_by(e.position - last, cx);
                        }
                    });
                });
                let released = view.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        released.update(cx, |this, cx| {
                            this.drag = None;
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let picture = if measured {
            let f = self.frame();
            self.picture().absolute().left(f.origin.x).top(f.origin.y).w(f.size.width).h(f.size.height).into_any_element()
        } else {
            // The first frame, before the view's size is known.
            div().size_full().p(px(self.inset)).child(self.picture().size_full()).into_any_element()
        };
        div()
            .id("zoom-image")
            .debug_selector(|| "zoom-image".to_string())
            .relative()
            .size_full()
            .overflow_hidden()
            .when(pannable, |d| d.cursor(if dragging { CursorStyle::ClosedHand } else { CursorStyle::OpenHand }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.drag = Some(e.position);
                this.dragged = false;
                cx.notify();
            }))
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if this.dragged {
                    return;
                }
                let at = e.position();
                let inside = this.frame().contains(&(at - this.viewport.origin));
                if !inside && this.closable {
                    cx.emit(Dismiss);
                } else if inside && e.click_count() == 2 {
                    this.toggle(at, cx);
                }
            }))
            // A mouse wheel zooms; a trackpad scrolls, and zooms with Ctrl/⌘ or a pinch.
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let zooming = e.modifiers.control || e.modifiers.platform;
                match e.delta {
                    ScrollDelta::Lines(d) => this.zoom_by(STEP.powf(d.y.clamp(-3.0, 3.0)), Some(e.position), cx),
                    ScrollDelta::Pixels(d) if zooming => this.zoom_by((d.y / px(1.0) * 0.01).exp(), Some(e.position), cx),
                    ScrollDelta::Pixels(d) => this.pan_by(d, cx),
                }
            }))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                cx.stop_propagation();
                this.zoom_by((1.0 + e.delta).max(0.1), Some(e.position), cx);
            }))
            .child(measure)
            .child(picture)
            .child(self.controls(c, cx))
            .when(self.closable, |d| {
                d.child(div().id("zoom-close").absolute().top(px(10.0)).right(px(10.0)).size(px(28.0)).flex().items_center().justify_center().rounded_md().cursor_pointer()
                    .border_1().border_color(c.edge).bg(c.raised).text_color(c.fg)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(Dismiss);
                    }))
                    .child("×"))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Transform, fitted};

    #[test]
    fn zoom_keeps_the_point_under_the_pointer_and_stays_in_range() {
        let t = Transform::default().zoom_to(2.0, (100.0, -40.0), 8.0);
        assert_eq!(t, Transform { zoom: 2.0, pan: (-100.0, 40.0) });
        assert_eq!(t.zoom_to(1.0, (100.0, -40.0), 8.0), Transform::default());
        assert_eq!(t.zoom_to(100.0, (0.0, 0.0), 8.0).zoom, 8.0);
        assert_eq!(t.zoom_to(0.1, (0.0, 0.0), 8.0).zoom, 1.0);
    }

    #[test]
    fn pan_stops_at_the_edges_and_centers_an_axis_that_fits() {
        let t = Transform { zoom: 2.0, pan: (500.0, 500.0) };
        assert_eq!(t.clamped((400.0, 100.0), (400.0, 300.0)).pan, (200.0, 0.0));
    }

    #[test]
    fn fitting_shrinks_and_enlarges_only_when_asked() {
        assert_eq!(fitted(Some((800.0, 400.0)), (400.0, 400.0), false), (400.0, 200.0));
        assert_eq!(fitted(Some((100.0, 50.0)), (400.0, 400.0), false), (100.0, 50.0));
        assert_eq!(fitted(Some((100.0, 50.0)), (400.0, 400.0), true), (400.0, 200.0));
        assert_eq!(fitted(None, (400.0, 300.0), false), (400.0, 300.0));
    }
}
