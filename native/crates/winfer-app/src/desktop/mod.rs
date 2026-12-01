//! The platform under the desktop companion, with no UI: how its windows float over other apps
//! (every Space, fullscreen apps, click-through), where they are on which screen, the menu bar
//! item, popup menus and global shortcuts. GPUI can't do these, so they go to the native window
//! behind it. macOS only so far (`companion.swift`); elsewhere [`platform`] is [`Unsupported`], whose
//! `supported()` greys the features out.
//!
//! All coordinates are global screen points with the origin at the top left of the primary screen
//! and y growing downwards (see [`place`] for the math on them).

pub mod capture;
pub mod cards;
pub mod control;
pub mod diagrams;
pub mod helper;
pub mod draw;
pub mod guard;
#[cfg(target_os = "macos")]
mod macos;
pub mod person;
pub mod place;
pub mod prefs;

pub use place::{Point, Rect, Screen};

/// The native window behind a GPUI one (macOS: its `NSView`). Only valid while that window is.
#[derive(Clone, Copy, Debug)]
pub struct NativeWindow(#[cfg_attr(not(target_os = "macos"), allow(dead_code))] *mut std::ffi::c_void);

impl NativeWindow {
    /// `None` where there's no native window to work on (tests, other platforms).
    pub fn of(window: &gpui_kit::Window) -> Option<Self> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::AppKit(h) => Some(Self(h.ns_view.as_ptr())),
            _ => None,
        }
    }
}

/// How a window floats above other apps. None of them activates winfer, hides with it or shows
/// up in window cycling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Float {
    /// The bubble and what hangs off it: borderless, on every Space and over fullscreen apps,
    /// staying put in Mission Control. It takes the keyboard only when asked to ([`Platform::focus`]).
    Companion,
    /// A desktop card: above normal windows (but under the bubble), on every Space and over
    /// fullscreen apps.
    Card,
    /// The drawing overlay of a screen: over the cards, the menu bar and the Dock, under the
    /// bubble; on every Space and over fullscreen apps; click-through from the start.
    Overlay,
}

/// A line of the menu bar item's menu or of a popup menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuLine {
    Item { id: u32, title: String, checked: bool },
    Separator,
}

/// A shortcut that works whichever app is in front. `key` is the platform's virtual key code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub id: u32,
    pub key: u32,
    pub control: bool,
    pub option: bool,
    pub command: bool,
    pub shift: bool,
}

/// What the user did with something the platform shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Event {
    /// An item of the menu bar item's menu or of a popup menu, by its id.
    Menu(u32),
    Hotkey(u32),
    /// Native floating hover corner buttons over a card's child `WKWebView`.
    CardPin(u32),
    CardClose(u32),
    CardOpen(u32),
}

/// Called from the UI thread; changes to windows and menus take effect right after the caller
/// returns, in order (so they never re-enter GPUI).
pub trait Platform: Sync {
    /// Whether this platform can do any of it.
    fn supported(&self) -> bool;
    /// Where [`Event`]s go from now on.
    fn listen(&self, tx: async_channel::Sender<Event>);
    fn screens(&self) -> Vec<Screen>;
    fn pointer(&self) -> Option<Point>;
    fn float(&self, window: NativeWindow, kind: Float);
    /// Lets clicks go through the window to whatever is under it, or takes them. On drawing
    /// overlays, taking clicks also moves the window under the menu bar so the menu bar item can
    /// end it (and needs [`guard`]); on desktop cards it keeps the card's floating level.
    fn set_click_through(&self, window: NativeWindow, through: bool);
    fn frame(&self, window: NativeWindow) -> Option<Rect>;
    fn set_frame(&self, window: NativeWindow, frame: Rect);
    /// Shows it without taking the keyboard.
    fn show(&self, window: NativeWindow);
    fn hide(&self, window: NativeWindow);
    /// Shows it and gives it the keyboard, without activating winfer.
    fn focus(&self, window: NativeWindow);
    /// Whether this floating window currently holds keyboard focus (`isKeyWindow`).
    fn is_focused(&self, window: NativeWindow) -> bool;
    /// Clears any lingering hover state if the pointer is already outside the floating window.
    fn clear_hover(&self, window: NativeWindow);
    /// Configures the native floating top-right hover buttons kept above a card's child `WKWebView`.
    fn set_card_controls(&self, window: NativeWindow, id: u32, visible: bool, pinned: bool, has_open: bool);
    /// The menu bar item with this menu; `None` removes it. `mark`: it shows that an overlay
    /// takes the mouse, or that Jarvis controls the computer.
    fn set_tray(&self, menu: Option<&[MenuLine]>, mark: TrayMark);
    /// A menu at the pointer.
    fn popup_menu(&self, menu: &[MenuLine]);
    /// Replaces all global shortcuts. The ones the system refused (taken by another app).
    fn set_hotkeys(&self, keys: &[Hotkey]) -> Vec<u32>;
    /// Holds Esc as a global shortcut that sends `Event::Hotkey(id)`, on every screen and
    /// whichever app is in front, or lets go of it (`None`). False: the system refused.
    fn set_escape(&self, id: Option<u32>) -> bool;
    /// Once the main thread gets to it: calls `guard::watch().released()`; with `force` it first
    /// lets clicks through every overlay and takes it off screen. Safe from any thread.
    fn confirm_release(&self, force: bool);
    /// How long since the user last touched the mouse or keyboard (real input only).
    fn input_idle(&self) -> Option<std::time::Duration>;
    /// The front app's bundle id.
    fn front_app(&self) -> Option<String>;
}

/// What the menu bar item shows besides its menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrayMark {
    #[default]
    None = 0,
    /// "✎": an overlay takes the mouse.
    Drawing = 1,
    /// "Jarvis steuert": computer control is on.
    Control = 2,
    /// An eye: something outside winfer is being observed.
    Watching = 3,
}

/// "Can't do that": every platform but macOS.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub struct Unsupported;

impl Platform for Unsupported {
    fn supported(&self) -> bool {
        false
    }
    fn listen(&self, _: async_channel::Sender<Event>) {}
    fn screens(&self) -> Vec<Screen> {
        Vec::new()
    }
    fn pointer(&self) -> Option<Point> {
        None
    }
    fn float(&self, _: NativeWindow, _: Float) {}
    fn set_click_through(&self, _: NativeWindow, _: bool) {}
    fn frame(&self, _: NativeWindow) -> Option<Rect> {
        None
    }
    fn set_frame(&self, _: NativeWindow, _: Rect) {}
    fn show(&self, _: NativeWindow) {}
    fn hide(&self, _: NativeWindow) {}
    fn focus(&self, _: NativeWindow) {}
    fn is_focused(&self, _: NativeWindow) -> bool {
        false
    }
    fn clear_hover(&self, _: NativeWindow) {}
    fn set_card_controls(&self, _: NativeWindow, _: u32, _: bool, _: bool, _: bool) {}
    fn set_tray(&self, _: Option<&[MenuLine]>, _: TrayMark) {}
    fn popup_menu(&self, _: &[MenuLine]) {}
    fn set_hotkeys(&self, keys: &[Hotkey]) -> Vec<u32> {
        keys.iter().map(|k| k.id).collect()
    }
    fn set_escape(&self, _: Option<u32>) -> bool {
        false
    }
    fn confirm_release(&self, _: bool) {}
    fn input_idle(&self) -> Option<std::time::Duration> {
        None
    }
    fn front_app(&self) -> Option<String> {
        None
    }
}

pub fn platform() -> &'static dyn Platform {
    #[cfg(target_os = "macos")]
    {
        &macos::MacOs
    }
    #[cfg(not(target_os = "macos"))]
    {
        &Unsupported
    }
}
