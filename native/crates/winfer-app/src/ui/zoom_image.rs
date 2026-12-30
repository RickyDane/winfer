//! A picture that can be zoomed (wheel, pinch, double click, buttons), scrolled and dragged around.
//! Used by the chat's full-size preview and the file viewer (pictures and PDF pages). Zoom 1 is the
//! whole picture, centered in the view; it's fitted anew in the frame the view changes size in.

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
    /// A page the owner draws, blank until it did: `raster` has [`ZoomImage::device_size`] pixels
    /// to be sharp, which [`Rescaled`] tells to look at again. A mouse wheel scrolls it.
    Page { size: (f32, f32), raster: Option<Arc<RenderImage>> },
}

/// A click beside the picture or on the close button.
pub struct Dismiss;

/// The picture is shown at another size: the view's size, the zoom or the display's scale changed.
pub struct Rescaled;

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

/// A side of `fitted` at `zoom`, in whole device pixels (never more than there is room for).
fn device_side(fitted: f32, zoom: f32, scale: f32) -> f32 {
    // The bit extra keeps a side that fills the view from losing a pixel to rounding.
    (fitted * zoom * scale + 0.01).floor().max(1.0)
}

/// Where the picture goes in a `viewport`, from its top left. On whole device pixels, so a raster
/// of exactly that size is drawn as it is.
fn placed(fitted: (f32, f32), t: Transform, viewport: (f32, f32), scale: f32) -> Bounds<Pixels> {
    let side = |fitted: f32, pan: f32, viewport: f32| {
        let side = device_side(fitted, t.zoom, scale);
        ((((viewport * scale - side) / 2.0 + pan * scale).round()) / scale, side / scale)
    };
    let ((x, w), (y, h)) = (side(fitted.0, t.pan.0, viewport.0), side(fitted.1, t.pan.1, viewport.1));
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

fn dimensions(source: &Source) -> Option<(f32, f32)> {
    match source {
        Source::File(path) => oriented_size(image::ImageReader::open(path).ok()?.with_guessed_format().ok()?),
        Source::Data(data) => oriented_size(image::ImageReader::new(std::io::Cursor::new(&data.bytes)).with_guessed_format().ok()?),
        Source::Page { size, .. } => Some(*size),
    }
}

/// The size a picture has once turned the way its EXIF data says, as GPUI shows it.
fn oriented_size<R: std::io::BufRead + std::io::Seek>(reader: image::ImageReader<R>) -> Option<(f32, f32)> {
    use image::{ImageDecoder, metadata::Orientation::*};
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let turned = matches!(decoder.orientation(), Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH));
    Some(if turned { (h as f32, w as f32) } else { (w as f32, h as f32) })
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
    /// Device pixels per logical one.
    scale: f32,
    /// The left button is down: the pointer's last position, and whether it has moved since.
    drag: Option<Point<Pixels>>,
    dragged: bool,
}

impl EventEmitter<Dismiss> for ZoomImage {}
impl EventEmitter<Rescaled> for ZoomImage {}

impl ZoomImage {
    pub fn new(app: Entity<AppState>, source: Source, inset: f32, upscale: bool, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.drop_raster(cx)).detach();
        let natural = dimensions(&source);
        Self { app, source, natural, inset, upscale, closable: false, transform: Transform::default(), viewport: Bounds::default(), scale: 1.0, drag: None, dragged: false }
    }

    /// An overlay of its own, with zoom buttons over the picture and a close button. That and a
    /// click beside the picture emit [`Dismiss`].
    pub fn closable(mut self) -> Self {
        self.closable = true;
        self
    }

    /// Another version of the same picture: the zoom stays.
    pub fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        self.drop_raster(cx);
        self.natural = dimensions(&source);
        self.source = source;
        self.transform = self.transform.clamped(self.fitted(), self.view_size());
        cx.notify();
    }

    /// Frees the textures of a page's raster, which GPUI keeps until told.
    fn drop_raster(&mut self, cx: &mut App) {
        if let Source::Page { raster, .. } = &mut self.source
            && let Some(raster) = raster.take()
        {
            cx.drop_image(raster, None);
        }
    }

    /// The size in device pixels a page of `size` is shown at; `None` before the first layout.
    pub fn device_size(&self, size: (f32, f32)) -> Option<(u32, u32)> {
        if self.viewport.size.width <= px(0.0) {
            return None;
        }
        let (w, h) = fitted(Some(size), self.view_size(), self.upscale);
        let side = |fitted: f32| device_side(fitted, self.transform.zoom, self.scale) as u32;
        Some((side(w), side(h)))
    }

    /// The zoom in percent: of the fitted size where pictures are enlarged to fit, otherwise of
    /// the picture's real size.
    pub fn percent(&self) -> f32 {
        let real = self.natural.filter(|_| !self.upscale).map_or(1.0, |n| self.fitted().0 / n.0);
        (real * self.transform.zoom * 100.0).round()
    }

    pub fn can_zoom_out(&self) -> bool {
        self.transform.zoom > 1.0
    }

    pub fn can_zoom_in(&self) -> bool {
        self.transform.zoom < max_zoom(self.natural, self.fitted())
    }

    #[cfg(test)]
    pub(super) fn source(&self) -> &Source {
        &self.source
    }

    #[cfg(test)]
    pub(super) fn shown(&self) -> (f32, (f32, f32)) {
        (self.transform.zoom, self.transform.pan)
    }

    /// Fits the picture to the view's new place and size, with the same spot in its middle.
    /// Whether its size changed.
    fn resize(&mut self, viewport: Bounds<Pixels>, scale: f32, cx: &mut Context<Self>) -> bool {
        let rescaled = self.viewport.size != viewport.size || self.scale != scale;
        let before = self.fitted();
        self.viewport = viewport;
        self.scale = scale;
        if rescaled {
            let (after, (x, y)) = (self.fitted(), self.transform.pan);
            let pan = (x * after.0 / before.0, y * after.1 / before.1);
            self.transform = Transform { pan, ..self.transform }.clamped(after, self.view_size());
            cx.emit(Rescaled);
        }
        rescaled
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
            if next.zoom != self.transform.zoom {
                cx.emit(Rescaled);
            }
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
        let viewport = self.viewport.size;
        placed(self.fitted(), self.transform, (viewport.width / px(1.0), viewport.height / px(1.0)), self.scale)
    }

    fn picture(&self) -> AnyElement {
        let picture = match &self.source {
            Source::File(path) => img(path.clone()),
            Source::Data(data) => img(data.clone()),
            Source::Page { raster, .. } => {
                return div().size_full().bg(white()).shadow_md().children(raster.clone().map(|r| img(r).size_full().object_fit(ObjectFit::Fill))).into_any_element();
            }
        };
        picture.size_full().object_fit(ObjectFit::Contain).into_any_element()
    }

    fn controls(&self, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let button = |id: &'static str, label: String| {
            div().id(id).min_w(px(26.0)).h(px(24.0)).px_1p5().flex().items_center().justify_center().rounded_md().cursor_pointer().hover(move |d| d.bg(c.hover)).child(label)
        };
        div().id("zoom-controls").absolute().bottom(px(10.0)).left_0().right_0().mx_auto().w(px(132.0)).flex().items_center().justify_between().p(px(3.0))
            .rounded_lg().border_1().border_color(c.edge).bg(c.raised).text_color(c.fg).text_size(px(12.0))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(button("zoom-out", "−".into()).on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.0 / STEP, None, cx))))
            .child(button("zoom-reset", format!("{}%", self.percent())).flex_1().on_click(cx.listener(|this, _, _, cx| this.reset(cx))))
            .child(button("zoom-in", "+".into()).on_click(cx.listener(|this, _, _, cx| this.zoom_by(STEP, None, cx))))
    }
}

impl Render for ZoomImage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(&self.app.read(cx).theme);
        let view = cx.entity();
        let pannable = {
            let (frame, (vw, vh)) = (self.frame(), self.view_size());
            frame.size.width > px(vw + 0.5) || frame.size.height > px(vh + 0.5)
        };
        let dragging = self.drag.is_some();
        // Lays the picture out once the view's size is known, so it never shows at the size of the
        // frame before; and follows a drag that leaves the view.
        let picture = canvas(
            {
                let view = view.clone();
                move |bounds, window, cx| {
                    let scale = window.scale_factor();
                    let (rescaled, frame, picture) = view.update(cx, |this, cx| (this.resize(bounds, scale, cx), this.frame(), this.picture()));
                    if rescaled {
                        // The percentage and the cursor were drawn for the size before.
                        let id = view.entity_id();
                        window.on_next_frame(move |_, cx| cx.notify(id));
                    }
                    let mut picture = div().debug_selector(|| "zoom-picture".to_string()).w(frame.size.width).h(frame.size.height).child(picture).into_any_element();
                    picture.prepaint_as_root(bounds.origin + frame.origin, frame.size.map(AvailableSpace::Definite), window, cx);
                    picture
                }
            },
            move |_, mut picture, window, cx| {
                picture.paint(window, cx);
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
            // A mouse wheel zooms a picture and scrolls a page; a trackpad scrolls. Both zoom with
            // Ctrl/⌘, and a trackpad with a pinch.
            .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                cx.stop_propagation();
                let zooming = e.modifiers.control || e.modifiers.platform;
                let page = matches!(this.source, Source::Page { .. });
                match e.delta {
                    ScrollDelta::Lines(_) if page && !zooming => this.pan_by(e.delta.pixel_delta(window.line_height()), cx),
                    ScrollDelta::Lines(d) => this.zoom_by(STEP.powf(d.y.clamp(-3.0, 3.0)), Some(e.position), cx),
                    ScrollDelta::Pixels(d) if zooming => this.zoom_by((d.y / px(1.0) * 0.01).exp(), Some(e.position), cx),
                    ScrollDelta::Pixels(d) => this.pan_by(d, cx),
                }
            }))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                cx.stop_propagation();
                this.zoom_by((1.0 + e.delta).max(0.1), Some(e.position), cx);
            }))
            .child(picture)
            .when(self.closable, |d| {
                d.child(self.controls(c, cx)).child(div().id("zoom-close").absolute().top(px(10.0)).right(px(10.0)).size(px(28.0)).flex().items_center().justify_center().rounded_md().cursor_pointer()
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
    use super::{Source, Transform, ZoomImage, dimensions, fitted, placed};
    use gpui_kit::{AppContext, Bounds, Image, ImageFormat, Pixels, point, px, size};
    use std::sync::Arc;

    const PORTRAIT: (f32, f32) = (612.0, 792.0);
    const LANDSCAPE: (f32, f32) = (1920.0, 1080.0);

    fn edges(b: Bounds<Pixels>) -> [f32; 4] {
        [b.left() / px(1.0), b.top() / px(1.0), b.right() / px(1.0), b.bottom() / px(1.0)]
    }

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

    #[test]
    fn everything_shows_centered_in_views_of_any_shape() {
        for natural in [PORTRAIT, LANDSCAPE, (16.0, 16.0), (10.0, 4000.0)] {
            for view in [(264.0, 800.0), (40.0, 900.0), (900.0, 60.0), (1600.3, 33.7), (700.5, 700.5), (3.0, 2.0)] {
                for scale in [1.0, 1.5, 2.0] {
                    let fit = fitted(Some(natural), view, true);
                    let at = placed(fit, Transform::default(), view, scale);
                    let [left, top, right, bottom] = edges(at);
                    let pixel = 1.0 / scale + 0.01;
                    let what = format!("{natural:?} in {view:?} at {scale}: {at:?}");
                    assert!(left > -pixel && top > -pixel && right < view.0 + pixel && bottom < view.1 + pixel, "inside, {what}");
                    assert!((left - (view.0 - right)).abs() <= 2.0 * pixel && (top - (view.1 - bottom)).abs() <= 2.0 * pixel, "centered, {what}");
                    assert!(view.0 - (right - left) <= pixel || view.1 - (bottom - top) <= pixel, "fills a side, {what}");
                    assert!((fit.0 / fit.1 / (natural.0 / natural.1) - 1.0).abs() < 1e-3, "keeps its shape, {what}");
                }
            }
        }
    }

    #[test]
    fn every_edge_of_a_zoomed_picture_can_be_reached() {
        let view = (300.0, 500.0);
        let fit = fitted(Some(LANDSCAPE), view, true);
        for zoom in [1.25, 3.0, 8.0] {
            let end = |to: f32| edges(placed(fit, Transform { zoom, pan: (to, to) }.clamped(fit, view), view, 2.0));
            let ([left, top, ..], [.., right, bottom]) = (end(1e6), end(-1e6));
            assert!(left.abs() <= 0.5 && (right - view.0).abs() <= 0.5, "{zoom}: {left} {right}");
            // An axis with room left stays centered.
            assert!(top >= -0.5 && bottom <= view.1 + 0.5 || fit.1 * zoom > view.1 && top.abs() <= 0.5 && (bottom - view.1).abs() <= 0.5, "{zoom}: {top} {bottom}");
        }
    }

    #[test]
    fn turned_photos_are_fitted_the_way_they_show() {
        use image::ImageEncoder;
        // A TIFF block with one entry: orientation 6, a quarter turn.
        let exif = [b"MM\0*".as_slice(), &[0, 0, 0, 8, 0, 1, 1, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]].concat();
        let mut jpeg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut jpeg);
        encoder.set_exif_metadata(exif).unwrap();
        encoder.write_image(&[0; 40 * 20 * 3], 40, 20, image::ExtendedColorType::Rgb8).unwrap();
        assert_eq!(dimensions(&Source::Data(Arc::new(Image::from_bytes(ImageFormat::Jpeg, jpeg)))), Some((20.0, 40.0)));
    }

    /// The picture is refitted in the very frame its view changes size in, not the one after.
    #[gpui_kit::test]
    fn refits_as_the_view_is_resized(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|_, cx| {
            let app = cx.new(|_| crate::model::AppState::new());
            ZoomImage::new(app, Source::Page { size: PORTRAIT, raster: None }, 8.0, true, cx)
        });
        let picture = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.update(|window, cx| drop(window.draw(cx)));
            (vcx.debug_bounds("zoom-image").unwrap(), vcx.debug_bounds("zoom-picture").unwrap())
        };
        for (w, h) in [(900.0, 700.0), (280.0, 700.0), (1200.0, 90.0), (60.0, 60.0), (900.0, 700.0)] {
            vcx.simulate_resize(size(px(w), px(h)));
            let (area, at) = picture(vcx);
            assert_eq!(area.size, size(px(w), px(h)));
            assert!(at.left() >= px(7.0) && at.top() >= px(7.0) && at.right() <= px(w - 7.0) && at.bottom() <= px(h - 7.0), "{at:?} in {w}x{h}");
            assert!((at.center().x - area.center().x).abs() <= px(1.0) && (at.center().y - area.center().y).abs() <= px(1.0), "{at:?} in {w}x{h}");
        }

        // Zoomed in on a spot, that spot stays in the middle and 100% shows everything again.
        view.update(vcx, |v, cx| {
            v.zoom_by(4.0, None, cx);
            v.pan_by(point(px(100.0), px(200.0)), cx);
        });
        let spot = |(area, at): (Bounds<Pixels>, Bounds<Pixels>)| ((area.center().x - at.left()) / at.size.width, (area.center().y - at.top()) / at.size.height);
        let before = spot(picture(vcx));
        vcx.simulate_resize(size(px(700.0), px(500.0)));
        let after = spot(picture(vcx));
        assert!((before.0 - after.0).abs() < 0.01 && (before.1 - after.1).abs() < 0.01, "{before:?} {after:?}");
        assert_eq!(view.read_with(vcx, |v, _| v.percent()), 400.0);
        view.update(vcx, |v, cx| v.reset(cx));
        let (area, at) = picture(vcx);
        assert!(at.size.height <= area.size.height && at.top() >= px(7.0));
    }
}
