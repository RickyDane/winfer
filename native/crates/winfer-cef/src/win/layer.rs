//! Where a window shows its page: DirectComposition visuals of a device of this crate's own,
//! which the app puts between GPUI's surfaces (GPUI's window composition takes them as an
//! "external" surface). WebView2 shows nothing in a visual of GPUI's own device.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::{Rc, Weak};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::System::Ole::RevokeDragDrop;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{WM_DESTROY, WM_NCDESTROY, WM_WINDOWPOSCHANGED};
use windows::core::{IUnknown, Interface as _};

/// A page's place in its window, in GPUI's pixels from the window's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Of the two bottom corners.
    pub radius: f64,
}

pub struct Layer {
    pub(crate) hwnd: HWND,
    device: IDCompositionDevice,
    /// The one GPUI places.
    root: IDCompositionVisual,
    /// The page's, at its frame.
    pub(crate) page: IDCompositionVisual,
    clip: IDCompositionRectangleClip,
    /// GPUI's placement, in device pixels: the layer's own, and its parent's origin.
    bounds: Cell<(i32, i32, i32, i32)>,
    parent: Cell<(i32, i32)>,
    /// Not while a still stands in for the page ([`Layer::set_live`]).
    live: Cell<bool>,
    /// The page shows ([`Layer::set_live`] may have yet to see to it).
    shown: Cell<bool>,
    /// The app's window over the page ([`super::cover`]).
    pub(crate) cover: Cell<Option<HWND>>,
    pub(crate) state: RefCell<Shown>,
}

/// What the engine keeps of a window.
#[derive(Default)]
pub(crate) struct Shown {
    pub scale: f64,
    pub frame: Frame,
    /// The tab that is shown, by its key.
    pub tab: Option<u64>,
    /// Something of GPUI's is under the mouse, over the page.
    pub covered: bool,
    /// Buttons pressed on the page: it keeps the mouse until they're let go.
    pub buttons: u32,
    /// The page has the mouse over it: it hears when the mouse leaves.
    pub hovered: bool,
    /// The app wants the keyboard in the page.
    pub keys: bool,
    /// When a button last went down on the page.
    pub pressed: Option<std::time::Instant>,
    pub backdrop: [f64; 3],
}

thread_local! {
    static LAYERS: RefCell<HashMap<usize, Weak<Layer>>> = RefCell::default();
}

/// The live layer `host` names.
pub(crate) fn find(host: *mut c_void) -> Option<Rc<Layer>> {
    LAYERS.with_borrow(|l| l.get(&(host as usize))?.upgrade())
}

/// Every live layer; none while the map is in use or gone (a window's last messages).
pub(crate) fn all() -> Vec<Rc<Layer>> {
    LAYERS
        .try_with(|l| Some(l.try_borrow().ok()?.values().filter_map(Weak::upgrade).collect()))
        .ok()
        .flatten()
        .unwrap_or_default()
}

impl Layer {
    /// A layer for the window `hwnd`. Main thread.
    pub fn new(hwnd: *mut c_void) -> windows::core::Result<Rc<Self>> {
        // SAFETY: plain DirectComposition calls; a device without a target is ours alone.
        let (device, root, page, clip) = unsafe {
            let device: IDCompositionDevice = DCompositionCreateDevice2(None)?;
            let root = device.CreateVisual()?;
            let page = device.CreateVisual()?;
            let clip = device.CreateRectangleClip()?;
            page.SetClip(&clip)?;
            root.AddVisual(&page, true, None)?;
            device.Commit()?;
            (device, root, page, clip)
        };
        let layer = Rc::new(Self {
            hwnd: HWND(hwnd),
            device,
            root,
            page,
            clip,
            bounds: Cell::default(),
            parent: Cell::default(),
            live: Cell::new(true),
            shown: Cell::new(true),
            cover: Cell::default(),
            state: RefCell::new(Shown {
                scale: 1.0,
                covered: true,
                hovered: false,
                ..Default::default()
            }),
        });
        LAYERS.with_borrow_mut(|l| {
            l.retain(|_, w| w.strong_count() > 0);
            l.insert(layer.host() as usize, Rc::downgrade(&layer));
        });
        // SAFETY: the window is this thread's; the subclass goes with it (WM_NCDESTROY).
        unsafe {
            let _ = SetWindowSubclass(HWND(hwnd), Some(on_window), SUBCLASS, 0);
        }
        Ok(layer)
    }

    /// Names the layer to the engine's functions (`place`, `set_covered`...).
    pub fn host(&self) -> *mut c_void {
        self as *const Self as *mut c_void
    }

    /// The visual GPUI places.
    pub fn visual(&self) -> IUnknown {
        self.root.cast().expect("a visual is an IUnknown")
    }

    /// GPUI's pixels to device pixels.
    pub fn set_scale(&self, scale: f64) {
        let changed = {
            let mut s = self.state.borrow_mut();
            let changed = s.scale != scale;
            s.scale = scale;
            changed
        };
        if changed {
            self.arrange();
        }
    }

    pub fn set_bounds(&self, x: i32, y: i32, width: i32, height: i32) {
        self.bounds.set((x, y, width, height));
        self.arrange();
    }

    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        self.bounds.get()
    }

    pub fn set_parent_origin(&self, x: i32, y: i32) {
        self.parent.set((x, y));
        self.arrange();
    }

    pub fn set_visible(&self, visible: bool) {
        // SAFETY: plain DirectComposition calls.
        unsafe {
            if let Ok(v) = self.root.cast::<IDCompositionVisual3>() {
                let _ = v.SetOpacity2(if visible { 1.0 } else { 0.0 });
            }
            let _ = self.device.Commit();
        }
    }

    /// Shows the page, or hides it while the window paints a still of it in its place: anything
    /// of GPUI's is under the page, so a still is how something of the app's draws over it.
    pub fn set_live(&self, live: bool) {
        self.live.set(live);
        if live && self.cover.get().is_some() {
            // What the window over the page shows, the still's window did too: it doesn't blink
            // when that window is there before the page hides them.
            let host = self.host() as usize;
            super::pump::on_main(move || {
                if let Some(layer) = find(host as *mut c_void) {
                    super::cover::arrange(&layer);
                    layer.show_live();
                }
            });
        } else {
            self.show_live();
            self.arrange_cover();
        }
    }

    /// Has the page show as [`Layer::set_live`] last said.
    fn show_live(&self) {
        // SAFETY: plain DirectComposition calls.
        unsafe {
            if let Ok(v) = self.page.cast::<IDCompositionVisual3>() {
                let _ = v.SetOpacity2(if self.live.get() { 1.0 } else { 0.0 });
            }
            let _ = self.device.Commit();
        }
        self.shown.set(self.live.get());
    }

    /// The page shows, as [`Layer::set_live`] asked for: its still may go.
    pub fn is_shown(&self) -> bool {
        self.shown.get()
    }

    /// The page is there to see.
    pub(crate) fn shows_page(&self) -> bool {
        self.live.get() && self.state.borrow().tab.is_some()
    }

    /// The tab that is shown, or that none is.
    pub(crate) fn set_tab(&self, tab: Option<u64>) {
        self.state.borrow_mut().tab = tab;
        self.arrange_cover();
    }

    /// Has the window over the page follow it, if there is one.
    fn arrange_cover(&self) {
        if self.cover.get().is_some() {
            let host = self.host() as usize;
            super::pump::on_main(move || _ = find(host as *mut c_void).inspect(|l| super::cover::arrange(l)));
        }
    }

    pub(crate) fn set_frame(&self, frame: Frame) {
        self.state.borrow_mut().frame = frame;
        self.arrange();
        self.arrange_cover();
    }

    /// The page's size in device pixels.
    pub(crate) fn page_size(&self) -> (i32, i32) {
        let s = self.state.borrow();
        (
            ((s.frame.width * s.scale).round() as i32).max(1),
            ((s.frame.height * s.scale).round() as i32).max(1),
        )
    }

    /// Where the page is in the window, in device pixels.
    pub(crate) fn page_origin(&self) -> (i32, i32) {
        let s = self.state.borrow();
        (
            (s.frame.x * s.scale).round() as i32,
            (s.frame.y * s.scale).round() as i32,
        )
    }

    /// A point in GPUI's pixels from the window's top left, in the page's device pixels.
    pub(crate) fn to_page(&self, x: f64, y: f64) -> (i32, i32) {
        let s = self.state.borrow();
        (
            ((x - s.frame.x) * s.scale).round() as i32,
            ((y - s.frame.y) * s.scale).round() as i32,
        )
    }

    fn arrange(&self) {
        let (bx, by, ..) = self.bounds.get();
        let (px, py) = self.parent.get();
        let (frame, scale) = {
            let s = self.state.borrow();
            (s.frame, s.scale)
        };
        let (w, h) = self.page_size();
        let radius = (frame.radius * scale) as f32;
        log::debug!(
            "layer: bounds {:?} parent {:?} frame {frame:?} scale {scale} page {w}x{h}",
            self.bounds.get(),
            self.parent.get()
        );
        // SAFETY: plain DirectComposition calls.
        unsafe {
            let _ = self.root.SetOffsetX2((bx - px) as f32);
            let _ = self.root.SetOffsetY2((by - py) as f32);
            let _ = self
                .page
                .SetOffsetX2(((frame.x * scale).round() as i32 - bx) as f32);
            let _ = self
                .page
                .SetOffsetY2(((frame.y * scale).round() as i32 - by) as f32);
            let _ = self.clip.SetLeft2(0.0);
            let _ = self.clip.SetTop2(0.0);
            let _ = self.clip.SetRight2(w as f32);
            let _ = self.clip.SetBottom2(h as f32);
            // The two bottom corners, as the hole's.
            for set in [
                IDCompositionRectangleClip::SetBottomLeftRadiusX2,
                IDCompositionRectangleClip::SetBottomLeftRadiusY2,
                IDCompositionRectangleClip::SetBottomRightRadiusX2,
                IDCompositionRectangleClip::SetBottomRightRadiusY2,
            ] {
                let _ = set(&self.clip, radius);
            }
            let _ = self.device.Commit();
        }
    }

    pub(crate) fn commit(&self) {
        // SAFETY: plain DirectComposition call.
        let _ = unsafe { self.device.Commit() };
    }
}

const SUBCLASS: usize = 0x5746_4c59;

/// For a window being destroyed: GPUI's drop target keeps all of it, with the surfaces it draws
/// on, until it's revoked, and GPUI does that only for windows it closes itself, not for one that
/// the user closes or that goes with its owner.
pub(crate) fn let_go(hwnd: HWND) {
    // SAFETY: a window of this thread's. It fails where GPUI was first.
    unsafe { _ = RevokeDragDrop(hwnd) };
}

/// A window going away takes its child windows with it, and a tab whose window that is closes
/// for good: its tab is parked first, before GPUI lets go of the layer (which is too late).
extern "system" fn on_window(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_DESTROY {
        let_go(hwnd);
        for layer in all().into_iter().filter(|l| l.hwnd == hwnd) {
            let tab = layer.state.try_borrow_mut().ok().and_then(|mut s| s.tab.take());
            if let Some(tab) = tab {
                super::engine::park_key(tab, layer.host() as usize);
            }
        }
    } else if msg == WM_WINDOWPOSCHANGED {
        for layer in all().iter().filter(|l| l.hwnd == hwnd) {
            super::cover::arrange(layer);
            // Later: this may be from inside GPUI, and before the window is as it will be.
            let host = layer.host() as usize;
            super::pump::on_main(move || super::engine::follow(host as *mut c_void));
        }
    } else if msg == WM_NCDESTROY {
        // SAFETY: this window's own subclass.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(on_window), SUBCLASS);
        }
    }
    // SAFETY: the window's own procedure for everything.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

impl Drop for Layer {
    fn drop(&mut self) {
        let key = self as *const Self as usize;
        let tab = self.state.get_mut().tab.take();
        // Dropped from inside GPUI, maybe: the tab is parked from the main thread's loop.
        if let Some(tab) = tab {
            super::pump::on_main(move || super::engine::park_key(tab, key));
        }
        let _ = LAYERS.try_with(|l| l.borrow_mut().remove(&key));
    }
}
