//! A window of the app's over a page. WebView2 shows the page above all its window paints, so what
//! the app draws over a live page needs a window of its own: it lies exactly on the page, right
//! above the page's window, and lets the mouse and the keyboard through.

use super::layer::{self, Layer};
use super::pump;
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

const SUBCLASS: usize = 0x5746_4356;
/// Neither the window under it nor who has the keyboard changes with it.
const QUIETLY: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0);

/// Puts the app's window `cover` over the page that layer `host` shows, for as long as both are
/// there, or (None) takes away the one that is. It shows while the page itself does.
pub fn cover(host: *mut c_void, cover: Option<*mut c_void>) {
    let (host, cover) = (host as usize, cover.map(|c| c as usize));
    pump::on_main(move || {
        let Some(layer) = layer::find(host as *mut c_void) else { return };
        let cover = cover.map(|c| HWND(c as *mut c_void));
        if let Some(old) = layer.cover.replace(None).filter(|old| Some(*old) != cover) {
            // SAFETY: a window of this thread's, or none any more.
            unsafe { _ = ShowWindow(old, SW_HIDE) };
        }
        if let Some(cover) = cover {
            adopt(cover, layer.hwnd);
            layer.cover.set(Some(cover));
            arrange(&layer);
        }
    });
}

/// Makes a plain window a pane over `owner`: no frame, no taskbar button, not above other apps',
/// and nothing for the mouse. Windows keeps it above its owner, and minimizes and closes it along.
fn adopt(hwnd: HWND, owner: HWND) {
    // SAFETY: a window of this thread's; the subclass goes with it (WM_NCDESTROY).
    unsafe {
        _ = SetWindowSubclass(hwnd, Some(on_cover), SUBCLASS, 0);
        SetWindowLongPtrW(hwnd, GWL_STYLE, WS_POPUP.0 as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW).0 as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
        _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, QUIETLY | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED);
    }
}

/// Puts the layer's cover where its page is, or hides it while the page doesn't show. Main thread,
/// not from inside GPUI (the window hears of it at once).
pub(crate) fn arrange(layer: &Layer) {
    let Some(hwnd) = layer.cover.get() else { return };
    let host = layer.hwnd;
    // SAFETY: windows of this thread's, or none any more: the calls fail then.
    unsafe {
        if !layer.shows_page() || !IsWindowVisible(host).as_bool() || IsIconic(host).as_bool() {
            _ = ShowWindow(hwnd, SW_HIDE);
            return;
        }
        let ((x, y), (width, height)) = (layer.page_origin(), layer.page_size());
        let mut at = POINT { x, y };
        _ = ClientToScreen(host, &mut at);
        // Its owner takes it along in the order of windows once it is in its place there.
        let next = above(host);
        let (after, order) = if IsWindowVisible(hwnd).as_bool() || next == hwnd { (None, SWP_NOZORDER) } else { (Some(next), SET_WINDOW_POS_FLAGS(0)) };
        if let Err(e) = SetWindowPos(hwnd, after, at.x, at.y, width, height, QUIETLY | SWP_SHOWWINDOW | order) {
            log::warn!("the window over the page didn't get its place: {e}");
        }
    }
}

/// What a window right above `hwnd` goes behind.
fn above(hwnd: HWND) -> HWND {
    // SAFETY: plain questions about windows.
    unsafe {
        let next = GetWindow(hwnd, GW_HWNDPREV).ok().filter(|w| GetWindowLongPtrW(*w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0);
        // Below those that stay on top.
        next.unwrap_or(HWND_TOP)
    }
}

extern "system" fn on_cover(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
    // All of it is its content, whatever frame Windows or GPUI would leave room for.
    if msg == WM_NCCALCSIZE && wparam.0 != 0 {
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        layer::let_go(hwnd);
    }
    // SAFETY: the window's own procedure for everything else.
    let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    if msg == WM_DPICHANGED {
        // GPUI made it the size it would have on the other screen: it has the page's.
        pump::on_main(|| layer::all().iter().for_each(|l| arrange(l)));
    } else if msg == WM_NCDESTROY {
        for layer in layer::all() {
            if layer.cover.get() == Some(hwnd) {
                layer.cover.set(None);
            }
        }
        // SAFETY: this window's own subclass.
        unsafe { _ = RemoveWindowSubclass(hwnd, Some(on_cover), SUBCLASS) };
    }
    result
}
