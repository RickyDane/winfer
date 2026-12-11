//! The browser panel's Chromium in the app's own process, each tab a native view: CEF on macOS,
//! WebView2 on Windows. See `README.md` beside this crate.
//!
//! Everything here is empty on platforms without a native view yet; they show the headless
//! Chromium's stream instead (`winfer_backend::browser`).

#[cfg(any(target_os = "macos", windows))]
mod bridge;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

/// Sends this crate's log lines to `write`, with their level ("warn", "error").
#[cfg(any(target_os = "macos", windows))]
pub fn log_to(write: fn(&str, &str)) {
    struct To(fn(&str, &str));
    impl log::Log for To {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.target().starts_with("winfer_cef")
        }
        fn log(&self, record: &log::Record) {
            if self.enabled(record.metadata()) {
                self.0(&record.level().as_str().to_lowercase(), &record.args().to_string());
            }
        }
        fn flush(&self) {}
    }
    // Another logger set before this one stays.
    if log::set_boxed_logger(Box::new(To(write))).is_ok() {
        log::set_max_level(if std::env::var_os("WINFER_BROWSER_DEBUG").is_some() { log::LevelFilter::Debug } else { log::LevelFilter::Info });
    }
}
