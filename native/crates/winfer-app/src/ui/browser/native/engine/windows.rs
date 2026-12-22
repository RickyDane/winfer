//! Windows: a window that shows a page composes itself from GPUI Fast's surfaces. From the
//! bottom: GPUI's base surface (left empty), the page (a [`winfer_cef::Layer`], WebView2's
//! visuals), a GPUI surface everything of the window paints on, and GPUI's overlay surface
//! (deferred elements). GPUI hands the page the mouse where nothing of its own is over it.
//!
//! WebView2 shows the page above all of GPUI's surfaces whatever their order, but for some seconds
//! after one of them comes or goes: then it's in its place, and what is over it shows until the page
//! jumps ahead again. (The page placed on top keeps it there, but tooltips need those seconds.) So
//! menus, dialogs and the palette over the page are drawn over a still of it, the page hidden
//! meanwhile ([`paint_still`]). Toasts, which come and go by themselves and may stay, and what
//! agents do are drawn in a window of their own over the live page ([`cover`]).

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::*;
use raw_window_handle::RawWindowHandle;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use winfer_cef::{Button, Layer, Pointer};

struct Composed {
    window: AnyWindowHandle,
    layer: Rc<Layer>,
    /// The page's surface, there as long as this is.
    _page: WindowCompositionSurface,
    /// Where the window paints.
    content: CompositionSurfaceId,
    /// Below the page: what shows where the window paints nothing.
    base: CompositionSurfaceId,
    still: Still,
    /// Where the window's toasts are: what is over the page shows them, the page stays live.
    toasts: Option<Bounds<Pixels>>,
}

/// The page is above everything GPUI paints. While something of the window's is over it (a menu,
/// the palette, a tooltip), the window paints a still of the page in its place and hides the page.
struct Still {
    /// Something was painted over the page last frame.
    covered: bool,
    image: Option<Arc<RenderImage>>,
    /// Last frame painted the still.
    painted: bool,
    /// The page shows.
    live: bool,
    /// The capture asked for last.
    asked: u64,
    /// Another page shows than when it was asked for: one is due of this one ([`swapped`]).
    stale: bool,
    /// A look at the next frame is due.
    checking: bool,
    /// A timer looks again while the page is covered.
    polling: bool,
    /// The page's hitbox and place, as last painted; None once the window shows no page.
    page: Option<(Hitbox, Bounds<Pixels>)>,
    /// The window has something unseen over all of it ([`shielded`]).
    shielded: bool,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<WindowId, Composed>> = RefCell::default();
    static PENDING: RefCell<HashSet<WindowId>> = RefCell::default();
}

/// Paints every window on its content surface, once it has one, and offers it the shortcuts
/// pressed in its page. Before the app's first window.
pub fn register(cx: &mut App) {
    Root::register_plugin::<OnContent>(cx, |_, _| OnContent);
    let app = cx.to_async();
    winfer_cef::on_shortcut(move |host, shortcut| {
        let window = WINDOWS.with_borrow(|w| {
            w.values()
                .find(|c| c.layer.host() == host)
                .map(|c| c.window)
        });
        let keystroke = Keystroke {
            modifiers: Modifiers {
                control: shortcut.control,
                alt: shortcut.alt,
                shift: shortcut.shift,
                platform: shortcut.platform,
                function: false,
            },
            key: shortcut.key.clone(),
            key_char: None,
        };
        // Not while the app is busy (a nested message loop): the page has it then.
        window.is_some_and(|window| {
            window
                .update(&mut app.clone(), |_, window, cx| {
                    let down = KeyDownEvent {
                        keystroke,
                        is_held: false,
                        prefer_character_input: false,
                    };
                    !window.dispatch_event(PlatformInput::KeyDown(down), cx).propagate
                })
                .unwrap_or(false)
        })
    });
}

/// The window's layer, once it is composed.
pub fn host(window: &Window) -> Option<usize> {
    WINDOWS.with_borrow(|w| {
        w.get(&window.window_handle().window_id())
            .map(|c| c.layer.host() as usize)
    })
}

/// Composes the window for a page, from its next frame on.
pub fn ensure(window: &Window) {
    let id = window.window_handle().window_id();
    if !PENDING.with_borrow_mut(|p| p.insert(id)) {
        return;
    }
    window.on_next_frame(move |window, _| {
        PENDING.with_borrow_mut(|p| p.remove(&id));
        match compose(window) {
            Ok(composed) => _ = WINDOWS.with_borrow_mut(|w| w.insert(id, composed)),
            Err(e) => winfer_backend::browser::log::write(
                "error",
                &format!("the window can't show pages: {e:#}"),
            ),
        }
        window.refresh();
    });
}

pub fn forget(id: WindowId) {
    WINDOWS.with_borrow_mut(|w| w.remove(&id));
}

/// Puts the window `over` on the page `window` shows, above it (WebView2 lets nothing of `window`'s
/// own be), while the page is live: it shows there, without the mouse or the keyboard.
pub fn cover(window: WindowId, over: Option<&Window>) {
    let Some(host) = WINDOWS.with_borrow(|w| w.get(&window).map(|c| c.layer.host())) else { return };
    winfer_cef::cover(host, over.and_then(|w| hwnd(w).ok()));
}

/// Where `window` has its toasts: what [`cover`]s its page shows them, so they don't count as over
/// the page.
pub fn toasts_at(window: WindowId, bounds: Option<Bounds<Pixels>>) {
    WINDOWS.with_borrow_mut(|w| _ = w.get_mut(&window).map(|c| c.toasts = bounds));
}

/// Whether `window` has something unseen over all of it, which keeps the mouse for a resize: what it
/// hides from [`covered`] stays as it was, or the page would turn into a still for every resize.
pub fn shielded(window: &Window, shielded: bool) {
    WINDOWS.with_borrow_mut(|w| _ = w.get_mut(&window.window_handle().window_id()).map(|c| c.still.shielded = shielded));
}

/// The window shows another page, or none (`gone`): the still is of the one before.
pub fn swapped(id: WindowId, gone: bool) {
    WINDOWS.with_borrow_mut(|w| {
        let Some(s) = w.get_mut(&id).map(|c| &mut c.still) else { return };
        s.image = None;
        s.painted = false;
        // A capture under way is of the page before, too.
        s.asked += 1;
        s.stale = s.covered && !gone;
        if gone {
            s.page = None;
        }
    });
}

/// The frame `window` draws has the still of its page, which then makes way.
pub fn paints_still(window: &Window) -> bool {
    WINDOWS.with_borrow(|w| w.get(&window.window_handle().window_id()).is_some_and(|c| c.still.covered && c.still.image.is_some()))
}

/// The window paints a still for the page, as something of its own is over it.
pub fn stilled(window: &Window) -> bool {
    WINDOWS.with_borrow(|w| w.get(&window.window_handle().window_id()).is_some_and(|c| c.still.covered))
}

fn hwnd(window: &Window) -> anyhow::Result<*mut std::ffi::c_void> {
    match raw_window_handle::HasWindowHandle::window_handle(window)?.as_raw() {
        RawWindowHandle::Win32(h) => Ok(h.hwnd.get() as *mut _),
        _ => anyhow::bail!("not a Win32 window"),
    }
}

fn compose(window: &mut Window) -> anyhow::Result<Composed> {
    let layer = Layer::new(hwnd(window)?)?;
    layer.set_scale(window.scale_factor().into());
    let composition = window.enable_window_composition()?;
    let page = composition.create_external_gpu_surface(Rc::new(Attach(layer.clone())))?;
    let content = composition.create_gpui_surface(None)?;
    composition.place_below(content.id(), composition.overlay_surface())?;
    Ok(Composed {
        window: window.window_handle(),
        layer,
        _page: page,
        content: content.id(),
        base: composition.base_surface(),
        still: Still { covered: false, image: None, painted: false, live: true, asked: 0, stale: false, checking: false, polling: false, page: None, shielded: false },
        toasts: None,
    })
}

/// The page's place: its surface's bounds, in device pixels.
pub fn frame(window: &Window, bounds: Bounds<Pixels>) {
    let scale = window.scale_factor();
    let device = bounds
        .scale(scale)
        .map(|v| DevicePixels(v.as_f32().round() as i32));
    WINDOWS.with_borrow(|w| {
        let Some(c) = w.get(&window.window_handle().window_id()) else {
            return;
        };
        c.layer.set_scale(scale.into());
        // The layer, not its surface: GPUI Fast would have no GPUI element over the surface hear
        // the mouse, and the panel's are (`listen`). The platform leaves an external surface's
        // place to it anyway.
        let place = (
            device.origin.x.0,
            device.origin.y.0,
            device.size.width.0,
            device.size.height.0,
        );
        if c.layer.bounds() != place {
            c.layer.set_bounds(place.0, place.1, place.2, place.3);
        }
    });
}

/// Paints, where the page is (`rect`), its still while something is over it. While the page's
/// element paints, after all else it paints; `hitbox` is the page's.
pub fn paint_still(window: &mut Window, rect: Bounds<Pixels>, hitbox: Hitbox) {
    let id = window.window_handle().window_id();
    let image = WINDOWS.with_borrow_mut(|w| {
        let s = &mut w.get_mut(&id)?.still;
        s.page = Some((hitbox, rect));
        s.painted = s.covered && s.image.is_some();
        s.image.clone().filter(|_| s.painted)
    });
    if let Some(image) = image {
        let _ = window.paint_image(rect, rect, Corners::default(), image, 0, false);
    }
    watch(window);
}

/// Looks at the frame the window shows after this one, for what is over the page. GPUI Fast draws
/// a frame without visiting the views that didn't change, so whatever may change what is over the
/// page calls this: the window's root, the page's element, and the app's root view (the palette,
/// menus and dialogs are its). While the page is hidden, it looks again every so often, too.
pub fn watch(window: &mut Window) {
    let id = window.window_handle().window_id();
    if !super::PLACED.with_borrow(|p| p.contains_key(&id)) {
        return;
    }
    let due = WINDOWS.with_borrow_mut(|w| {
        let s = &mut w.get_mut(&id)?.still;
        Some(!std::mem::replace(&mut s.checking, true))
    });
    if due == Some(true) {
        window.on_next_frame(move |window, cx| check(id, window, cx));
    }
}

fn check(id: WindowId, window: &mut Window, cx: &mut App) {
    let page = WINDOWS.with_borrow(|w| w.get(&id).and_then(|c| Some((c.still.page.clone()?, c.toasts, c.still.shielded.then_some(c.still.covered)))));
    let covered = page.as_ref().is_some_and(|((hitbox, rect), toasts, before)| before.unwrap_or_else(|| covered(window, hitbox, *rect, *toasts)));
    let mut capture = None;
    let changed = WINDOWS.with_borrow_mut(|w| {
        let Some(c) = w.get_mut(&id) else { return false };
        let s = &mut c.still;
        s.checking = false;
        if covered && std::mem::take(&mut s.stale) {
            s.asked += 1;
            capture = Some((c.layer.host() as usize, s.asked));
        }
        if covered == s.covered {
            // The still is on screen now: the page makes way.
            if covered && s.painted && s.live {
                s.live = false;
                c.layer.set_live(false);
            }
            return false;
        }
        if !covered {
            // The page shows before its still goes, which is painted until then.
            if !std::mem::replace(&mut s.live, true) {
                c.layer.set_live(true);
            }
            if !c.layer.is_shown() {
                return true;
            }
        }
        s.covered = covered;
        s.stale = false;
        if covered {
            if !std::mem::replace(&mut s.polling, true) {
                poll(id, window, cx);
            }
            s.asked += 1;
            capture = Some((c.layer.host() as usize, s.asked));
        } else {
            s.image = None;
            s.painted = false;
        }
        true
    });
    if let Some((host, asked)) = capture {
        let (tx, rx) = async_channel::bounded(1);
        winfer_cef::on_main(move || {
            winfer_cef::still(host as *mut _, move |png| _ = tx.try_send(png));
        });
        window
            .spawn(cx, async move |cx| {
                let png = rx.recv().await.ok().flatten()?;
                let image = cx.background_executor().spawn(async move { decode(&png) }).await?;
                cx.update(|window, _| {
                    let wanted = WINDOWS.with_borrow_mut(|w| {
                        let s = &mut w.get_mut(&id)?.still;
                        (s.asked == asked && s.covered).then(|| s.image = Some(image))
                    });
                    if wanted.is_some() {
                        window.refresh();
                    }
                })
                .ok()
            })
            .detach();
    }
    if changed {
        window.refresh();
    }
}

/// Looks again in a while, as long as something is over the page: what takes it away may draw no
/// frame that calls [`watch`].
fn poll(id: WindowId, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
                let covered = cx
                    .update(|window, cx| {
                        check(id, window, cx);
                        WINDOWS.with_borrow_mut(|w| {
                            let Some(c) = w.get_mut(&id) else { return false };
                            c.still.polling = c.still.covered;
                            c.still.covered
                        })
                    })
                    .unwrap_or(false);
                if !covered {
                    break;
                }
            }
        })
        .detach();
}

/// Whether something of the window's that takes the mouse (a menu, a dialog, the palette) is over
/// the page in the frame it shows: somewhere on a grid over it, the page's hitbox isn't the one
/// hovered. Not its edges, which the panel's resize handle reaches over, nor where the `toasts` are
/// ([`toasts_at`]).
fn covered(window: &Window, hitbox: &Hitbox, rect: Bounds<Pixels>, toasts: Option<Bounds<Pixels>>) -> bool {
    const STEP: f32 = 32.0;
    const EDGE: f32 = 6.0;
    let (w, h) = (rect.size.width.as_f32() - EDGE * 2.0, rect.size.height.as_f32() - EDGE * 2.0);
    if w <= 0.0 || h <= 0.0 {
        return false;
    }
    let (cols, rows) = ((w / STEP).ceil().clamp(1.0, 40.0) as usize, (h / STEP).ceil().clamp(1.0, 40.0) as usize);
    (0..=rows).any(|r| {
        (0..=cols).any(|c| {
            let at = point(
                rect.origin.x + px(EDGE + w * c as f32 / cols as f32),
                rect.origin.y + px(EDGE + h * r as f32 / rows as f32),
            );
            !toasts.is_some_and(|t| t.contains(&at)) && !hitbox.is_hovered_at(at, window)
        })
    })
}

/// A PNG as GPUI paints images (BGRA).
fn decode(png: &[u8]) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory(png).ok()?.into_rgba8();
    for p in rgba.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(rgba)])))
}

/// The page's mouse cursor, over `hitbox`. While the page's element paints.
pub fn cursor(window: &mut Window, hitbox: &Hitbox) {
    let Some(host) = host(window) else { return };
    let style = match winfer_cef::cursor(host as *mut _) {
        Some(32513) => CursorStyle::IBeam,
        Some(32515) => CursorStyle::Crosshair,
        Some(32642) => CursorStyle::ResizeUpLeftDownRight,
        Some(32643) => CursorStyle::ResizeUpRightDownLeft,
        Some(32644) => CursorStyle::ResizeLeftRight,
        Some(32645) => CursorStyle::ResizeUpDown,
        Some(32648) => CursorStyle::OperationNotAllowed,
        Some(32649) => CursorStyle::PointingHand,
        _ => CursorStyle::Arrow,
    };
    window.set_cursor_style(style, hitbox);
}

/// Hands the page GPUI's mouse where the page's element has it (nothing of the window's is over
/// it), unless `keep`. GPUI hears it all the same. While the page's element paints.
///
/// Not GPUI Fast's input forwarding: that gives the page nothing a GPUI hitbox is over, and the
/// panel's own elements are. Its surface has no place of its own for GPUI Fast (see [`frame`]), so
/// GPUI's hit test is the plain one, as on macOS.
pub fn listen(window: &mut Window, host: usize, hitbox: &Hitbox, keep: bool) {
    fn on<E: MouseEvent + Clone>(
        window: &mut Window,
        host: usize,
        hitbox: Hitbox,
        keep: bool,
        input: fn(E) -> PlatformInput,
        held: fn(&E) -> bool,
    ) {
        window.on_mouse_event(move |e: &E, phase, window, _| {
            if phase == DispatchPhase::Capture {
                // A button held from a press elsewhere: that drag is GPUI's, not the page's (a
                // press on the page keeps it, whatever this says).
                let covered = keep || held(e) || !hitbox.is_hovered(window);
                winfer_cef::set_covered(host as *mut _, covered);
                forward(host, &input(e.clone()));
            }
        });
    }
    on(window, host, hitbox.clone(), keep, PlatformInput::MouseMove, |e: &MouseMoveEvent| e.pressed_button.is_some());
    on(window, host, hitbox.clone(), keep, PlatformInput::MouseDown, |_| false);
    on(window, host, hitbox.clone(), keep, PlatformInput::MouseUp, |_| false);
    on(window, host, hitbox.clone(), keep, PlatformInput::MouseExited, |_| false);
    on(window, host, hitbox.clone(), keep, PlatformInput::Scroll, |_| false);
}

/// GPUI's mouse over the page, to the page.
fn forward(host: usize, input: &PlatformInput) -> bool {
    let button = |b: MouseButton| match b {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Middle => Some(Button::Middle),
        _ => None,
    };
    let (what, at, modifiers) = match input {
        PlatformInput::MouseMove(e) => (Pointer::Move, e.position, e.modifiers),
        PlatformInput::MouseDown(e) => {
            let Some(button) = button(e.button) else {
                return false;
            };
            (
                Pointer::Down {
                    button,
                    clicks: e.click_count,
                },
                e.position,
                e.modifiers,
            )
        }
        PlatformInput::MouseUp(e) => {
            let Some(button) = button(e.button) else {
                return false;
            };
            (Pointer::Up { button }, e.position, e.modifiers)
        }
        PlatformInput::MouseExited(e) => (Pointer::Leave, e.position, e.modifiers),
        PlatformInput::Scroll(e) => {
            let what = match e.delta {
                ScrollDelta::Lines(d) => Pointer::Wheel {
                    x: d.x.into(),
                    y: d.y.into(),
                    lines: true,
                },
                ScrollDelta::Pixels(d) => Pointer::Wheel {
                    x: d.x.as_f32().into(),
                    y: d.y.as_f32().into(),
                    lines: false,
                },
            };
            (what, e.position, e.modifiers)
        }
        _ => return false,
    };
    winfer_cef::pointer(
        host as *mut _,
        what,
        at.x.as_f32().into(),
        at.y.as_f32().into(),
        modifiers.shift,
        modifiers.control,
    )
}

/// The layer, as GPUI's composition places it.
struct Attach(Rc<Layer>);

impl PlatformSurfaceAttachment for Attach {
    fn set_bounds(&self, b: Bounds<DevicePixels>) -> anyhow::Result<()> {
        self.0
            .set_bounds(b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
        Ok(())
    }

    fn bounds(&self) -> Bounds<DevicePixels> {
        let (x, y, w, h) = self.0.bounds();
        Bounds::new(
            point(DevicePixels(x), DevicePixels(y)),
            size(DevicePixels(w), DevicePixels(h)),
        )
    }

    fn set_parent_origin(&self, origin: Point<DevicePixels>) -> anyhow::Result<()> {
        self.0.set_parent_origin(origin.x.0, origin.y.0);
        Ok(())
    }

    fn set_visible(&self, visible: bool) -> anyhow::Result<()> {
        self.0.set_visible(visible);
        Ok(())
    }

    fn input_forwarding(&self) -> bool {
        true
    }

    fn platform_handle(&self) -> anyhow::Result<Box<dyn std::any::Any>> {
        Ok(Box::new(self.0.visual()))
    }
}

/// Puts the whole window on its content surface.
struct OnContent;

impl Render for OnContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl RootPlugin for OnContent {
    fn decorate(
        &self,
        surface: AnyElement,
        _: &Root,
        window: &mut Window,
        _: &mut App,
    ) -> impl IntoElement {
        let id = window.window_handle().window_id();
        let on = WINDOWS.with_borrow(|w| w.get(&id).map(|c| (c.content, c.base)));
        let backdrop = super::BACKDROPS.with_borrow(|b| b.get(&id).copied());
        OnSurface {
            surface: on.map(|o| o.0),
            backdrop: on.and_then(|o| Some((o.1, backdrop?))),
            child: surface,
        }
    }
}

/// Paints its child on another GPUI composition surface, over a backdrop on one below the page.
struct OnSurface {
    surface: Option<CompositionSurfaceId>,
    backdrop: Option<(CompositionSurfaceId, Hsla)>,
    child: AnyElement,
}

impl Element for OnSurface {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        match self.surface {
            Some(s) => _ = window.with_composition_surface(s, |w| _ = self.child.prepaint(w, cx)),
            None => _ = self.child.prepaint(window, cx),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some((base, color)) = self.backdrop {
            _ = window.with_composition_surface(base, |w| w.paint_quad(fill(bounds, color)));
        }
        // Painted whenever anything of the window is (the root is drawn again then).
        watch(window);
        match self.surface {
            Some(s) => _ = window.with_composition_surface(s, |w| self.child.paint(w, cx)),
            None => self.child.paint(window, cx),
        }
    }
}
