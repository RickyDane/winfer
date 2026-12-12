//! Windows: a window that shows a page composes itself from GPUI Fast's surfaces. From the
//! bottom: GPUI's base surface (left empty), the page (a [`winfer_cef::Layer`], WebView2's
//! visuals), a GPUI surface everything of the window paints on (so the hole's surroundings, menus
//! and dialogs are above the page, as on macOS), and GPUI's overlay surface (deferred elements).
//! GPUI hands the page the mouse where nothing of its own is over it.

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::*;
use raw_window_handle::RawWindowHandle;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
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

fn compose(window: &mut Window) -> anyhow::Result<Composed> {
    let hwnd = match raw_window_handle::HasWindowHandle::window_handle(window)?.as_raw() {
        RawWindowHandle::Win32(h) => h.hwnd.get() as *mut std::ffi::c_void,
        _ => anyhow::bail!("not a Win32 window"),
    };
    let layer = Layer::new(hwnd)?;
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
        match self.surface {
            Some(s) => _ = window.with_composition_surface(s, |w| self.child.paint(w, cx)),
            None => self.child.paint(window, cx),
        }
    }
}
