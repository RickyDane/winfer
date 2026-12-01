//! The Rust side of `companion.swift`.

use super::{Event, Float, Hotkey, MenuLine, NativeWindow, Platform, Point, Rect, Screen, TrayMark};
use std::ffi::{CStr, CString, c_char, c_void};

type EventCallback = extern "C" fn(i32, u32);
type ScreenCallback = extern "C" fn(*mut c_void, *const c_char, *const f64, bool);

unsafe extern "C" {
    fn wf_desk_listen(cb: EventCallback);
    fn wf_desk_screens(ctx: *mut c_void, cb: ScreenCallback);
    /// `out`: x, y.
    fn wf_desk_pointer(out: *mut f64);
    fn wf_desk_float(view: *mut c_void, kind: i32);
    fn wf_desk_click_through(view: *mut c_void, through: bool);
    /// `out`: x, y, w, h.
    fn wf_desk_frame(view: *mut c_void, out: *mut f64) -> bool;
    fn wf_desk_set_frame(view: *mut c_void, x: f64, y: f64, w: f64, h: f64);
    /// 0 hide, 1 show, 2 show with the keyboard.
    fn wf_desk_order(view: *mut c_void, how: i32);
    fn wf_desk_is_focused(view: *mut c_void) -> bool;
    fn wf_desk_clear_hover(view: *mut c_void);
    fn wf_desk_card_controls(view: *mut c_void, id: u32, visible: bool, pinned: bool, has_open: bool);
    /// `titles`: one line per item, in the order of `ids` and `flags` (1 checked, 2 separator).
    fn wf_desk_tray(ids: *const u32, flags: *const u8, count: usize, titles: *const c_char, mark: i32);
    fn wf_desk_input_idle() -> f64;
    fn wf_desk_front_app(out: *mut c_char, size: usize);
    fn wf_desk_tray_remove();
    fn wf_desk_popup(ids: *const u32, flags: *const u8, count: usize, titles: *const c_char);
    fn wf_desk_hotkeys_clear();
    fn wf_desk_hotkey(id: u32, key: u32, modifiers: u8) -> bool;
    /// 0 lets go.
    fn wf_desk_escape(id: u32) -> bool;
    fn wf_desk_release_overlays(force: bool);
}

static EVENTS: parking_lot::Mutex<Option<async_channel::Sender<Event>>> = parking_lot::Mutex::new(None);

/// kind: 0 a menu item, 1 a global shortcut, 2 the overlays let go (see `confirm_release`),
/// 3 card pin, 4 card close, 5 card open.
extern "C" fn on_event(kind: i32, id: u32) {
    // Not through the event loop: the watchdog must hear of it even if that is stuck.
    if kind == 2 {
        return super::guard::watch().released();
    }
    if let Some(tx) = EVENTS.lock().as_ref() {
        let ev = match kind {
            0 => Event::Menu(id),
            1 => Event::Hotkey(id),
            3 => Event::CardPin(id),
            4 => Event::CardClose(id),
            5 => Event::CardOpen(id),
            _ => return,
        };
        let _ = tx.try_send(ev);
    }
}

extern "C" fn on_screen(ctx: *mut c_void, id: *const c_char, rects: *const f64, primary: bool) {
    // Called back before `wf_desk_screens` returns, with the vector it was given.
    let screens = unsafe { &mut *(ctx as *mut Vec<Screen>) };
    let id = unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned();
    // The frame, the visible frame and the scale.
    let r = unsafe { std::slice::from_raw_parts(rects, 9) };
    let rect = |at: usize| Rect { x: r[at], y: r[at + 1], w: r[at + 2], h: r[at + 3] };
    screens.push(Screen { id, frame: rect(0), visible: rect(4), primary, scale: if r[8] > 0.0 { r[8] } else { 1.0 } });
}

/// A menu as the Swift side takes it.
fn encode(menu: &[MenuLine]) -> (Vec<u32>, Vec<u8>, CString) {
    let (mut ids, mut flags, mut titles) = (Vec::new(), Vec::new(), Vec::new());
    for line in menu {
        let (id, flag, title) = match line {
            MenuLine::Item { id, title, checked } => (*id, u8::from(*checked), title.replace(['\n', '\0'], " ")),
            MenuLine::Separator => (0, 2, String::new()),
        };
        ids.push(id);
        flags.push(flag);
        titles.push(title);
    }
    (ids, flags, CString::new(titles.join("\n")).unwrap_or_default())
}

pub struct MacOs;

impl Platform for MacOs {
    fn supported(&self) -> bool {
        true
    }

    fn listen(&self, tx: async_channel::Sender<Event>) {
        *EVENTS.lock() = Some(tx);
        unsafe { wf_desk_listen(on_event) };
    }

    fn screens(&self) -> Vec<Screen> {
        let mut screens: Vec<Screen> = Vec::new();
        unsafe { wf_desk_screens((&raw mut screens).cast(), on_screen) };
        screens
    }

    fn pointer(&self) -> Option<Point> {
        let mut out = [0.0f64; 2];
        unsafe { wf_desk_pointer(out.as_mut_ptr()) };
        Some(Point { x: out[0], y: out[1] })
    }

    fn float(&self, window: NativeWindow, kind: Float) {
        let kind = match kind {
            Float::Companion => 0,
            Float::Card => 1,
            Float::Overlay => 2,
        };
        unsafe { wf_desk_float(window.0, kind) };
    }

    fn set_click_through(&self, window: NativeWindow, through: bool) {
        unsafe { wf_desk_click_through(window.0, through) };
    }

    fn frame(&self, window: NativeWindow) -> Option<Rect> {
        let mut r = [0.0f64; 4];
        unsafe { wf_desk_frame(window.0, r.as_mut_ptr()) }.then(|| Rect { x: r[0], y: r[1], w: r[2], h: r[3] })
    }

    fn set_frame(&self, window: NativeWindow, f: Rect) {
        unsafe { wf_desk_set_frame(window.0, f.x, f.y, f.w, f.h) };
    }

    fn show(&self, window: NativeWindow) {
        unsafe { wf_desk_order(window.0, 1) };
    }

    fn hide(&self, window: NativeWindow) {
        unsafe { wf_desk_order(window.0, 0) };
    }

    fn focus(&self, window: NativeWindow) {
        unsafe { wf_desk_order(window.0, 2) };
    }

    fn is_focused(&self, window: NativeWindow) -> bool {
        unsafe { wf_desk_is_focused(window.0) }
    }

    fn clear_hover(&self, window: NativeWindow) {
        unsafe { wf_desk_clear_hover(window.0) };
    }

    fn set_card_controls(&self, window: NativeWindow, id: u32, visible: bool, pinned: bool, has_open: bool) {
        unsafe { wf_desk_card_controls(window.0, id, visible, pinned, has_open) };
    }

    fn set_tray(&self, menu: Option<&[MenuLine]>, mark: TrayMark) {
        match menu {
            Some(menu) => {
                let (ids, flags, titles) = encode(menu);
                // Swift copies everything before returning.
                unsafe { wf_desk_tray(ids.as_ptr(), flags.as_ptr(), ids.len(), titles.as_ptr(), mark as i32) };
            }
            None => unsafe { wf_desk_tray_remove() },
        }
    }

    fn popup_menu(&self, menu: &[MenuLine]) {
        let (ids, flags, titles) = encode(menu);
        unsafe { wf_desk_popup(ids.as_ptr(), flags.as_ptr(), ids.len(), titles.as_ptr()) };
    }

    fn set_hotkeys(&self, keys: &[Hotkey]) -> Vec<u32> {
        unsafe { wf_desk_hotkeys_clear() };
        let refused = |k: &&Hotkey| {
            let modifiers = u8::from(k.control) | u8::from(k.option) << 1 | u8::from(k.command) << 2 | u8::from(k.shift) << 3;
            !unsafe { wf_desk_hotkey(k.id, k.key, modifiers) }
        };
        keys.iter().filter(refused).map(|k| k.id).collect()
    }

    fn set_escape(&self, id: Option<u32>) -> bool {
        unsafe { wf_desk_escape(id.unwrap_or(0)) }
    }

    fn confirm_release(&self, force: bool) {
        unsafe { wf_desk_release_overlays(force) };
    }

    fn input_idle(&self) -> Option<std::time::Duration> {
        let s = unsafe { wf_desk_input_idle() };
        (s.is_finite() && s >= 0.0).then(|| std::time::Duration::from_secs_f64(s))
    }

    fn front_app(&self) -> Option<String> {
        let mut buf = [0 as c_char; 256];
        unsafe { wf_desk_front_app(buf.as_mut_ptr(), buf.len()) };
        let s = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
        (!s.is_empty()).then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_goes_over_as_one_title_per_line() {
        let menu = [MenuLine::Item { id: 3, title: "Main\nwindow".into(), checked: true }, MenuLine::Separator, MenuLine::Item { id: 4, title: "Quit".into(), checked: false }];
        let (ids, flags, titles) = encode(&menu);
        assert_eq!((ids, flags), (vec![3, 0, 4], vec![1, 2, 0]));
        assert_eq!(titles.to_str().unwrap(), "Main window\n\nQuit");
    }
}
