//! The browser panel's Chromium: CEF in the app's own process, each tab a native view. See
//! `README.md` beside this crate.
//!
//! Everything here is empty on platforms without a native view yet; they show the headless
//! Chromium's stream instead (`winfer_backend::browser`).

#[cfg(target_os = "macos")]
mod bridge;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
