//! The browser panel's pages as native views (`winfer-cef`), on macOS and Windows. Everywhere else, in a build
//! without its Chromium and after it crashed, [`active`] is false and the panel shows the headless
//! browser's stream.

#[cfg(any(all(target_os = "macos", feature = "native-browser"), windows))]
mod engine;
#[cfg(any(all(target_os = "macos", feature = "native-browser"), windows))]
pub use engine::*;

#[cfg(not(any(all(target_os = "macos", feature = "native-browser"), windows)))]
mod none;
#[cfg(not(any(all(target_os = "macos", feature = "native-browser"), windows)))]
pub use none::*;

use super::context_menu::ContextProbe;

/// What the engine tells the panel.
#[derive(Debug, Clone)]
#[cfg_attr(not(any(all(target_os = "macos", feature = "native-browser"), windows)), allow(dead_code))]
pub enum Event {
    /// A page opened a tab, to be shown if `foreground`.
    Popup { target: String, opener: String, foreground: bool },
    /// Find in page: how many matches, and the selected one (from 1).
    Found { target: String, count: u64, index: u64 },
    /// An entry of the page's context menu was picked, for what is at `at` (of the view).
    Menu { target: String, command: i32, at: (f32, f32), info: ContextProbe },
    /// The page took the keyboard, as when it was clicked into.
    Focused { target: String },
    /// The page wants another mouse cursor (Windows): the panel paints it.
    #[allow(dead_code)]
    Cursor { target: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}
