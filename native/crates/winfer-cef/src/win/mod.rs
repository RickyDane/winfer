mod engine;
mod layer;
mod pump;

pub use engine::{
    Button, Config, Edit, Event, Host, MenuAt, MenuEntry, Opened, Pointer, close, close_profile,
    cursor, edit, find, focus, focus_host, load, open_tab, page_has_focus, place, pointer, prepare,
    set_backdrop, set_covered, set_zoom, show_dev_tools, start, stop, stop_finding, supported,
};
pub(crate) use engine::{Download, DownloadState, PERMISSIONS, guid};
pub use layer::{Frame as ViewFrame, Layer};
pub use pump::{is_running, on_main, run_until};

/// Development aid, as on macOS; nothing to drive here yet.
#[cfg(debug_assertions)]
pub mod drive {
    pub fn run(_host: *mut std::ffi::c_void, _line: &str) -> Option<String> {
        None
    }
}
