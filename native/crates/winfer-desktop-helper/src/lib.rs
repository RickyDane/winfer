//! The desktop helper (docs/plans/jarvis-desktop.md 4.2, 4.5): its protocol, its policy-checking
//! service, its socket server and the app's client.
//!
//! Why a process of its own: macOS gives privacy permissions (Accessibility, Screen Recording,
//! Calendars, Automation) to a process's *responsible* process, and children inherit it, so
//! every shell and agent winfer starts could use winfer's permissions and get around the
//! never-touch list. The helper has its own bundle id and signature
//! (`winfer.app/Contents/Helpers/WinferDesktopHelper.app`), is started as its own responsible
//! process (see [`client`]), holds those permissions alone, checks every request against the
//! Jarvis policy itself and takes requests only from the winfer app.

pub mod client;
pub mod computer;
pub mod selftest;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub mod macos_computer;
pub mod observe;
pub mod peer;
pub mod proto;
pub mod sealed;
/// The socket server: Unix domain sockets only.
#[cfg(unix)]
pub mod server;
pub mod service;

use std::path::{Path, PathBuf};

/// The helper's bundle inside winfer.app.
pub const HELPER_APP: &str = "WinferDesktopHelper.app";
/// Its executable's name.
pub const HELPER_EXE: &str = "winfer-desktop-helper";

/// The helper inside the app whose executable is `app_exe` (`X.app/Contents/MacOS/winfer` →
/// `X.app/Contents/Helpers/WinferDesktopHelper.app/Contents/MacOS/winfer-desktop-helper`).
pub fn bundled_helper(app_exe: &Path) -> Option<PathBuf> {
    let contents = app_exe.parent()?.parent()?;
    (contents.file_name()? == "Contents").then(|| contents.join("Helpers").join(HELPER_APP).join("Contents/MacOS").join(HELPER_EXE))
}

/// The app bundle the helper at `helper_exe` was shipped in: `None` unless it sits at
/// `X.app/Contents/Helpers/WinferDesktopHelper.app/Contents/MacOS/<exe>`.
pub fn containing_app(helper_exe: &Path) -> Option<PathBuf> {
    let macos = helper_exe.parent()?;
    let contents = macos.parent()?;
    let helper = contents.parent()?;
    let helpers = helper.parent()?;
    let app_contents = helpers.parent()?;
    let app = app_contents.parent()?;
    let ok = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && helper.file_name()? == HELPER_APP
        && helpers.file_name()? == "Helpers"
        && app_contents.file_name()? == "Contents"
        && app.extension()? == "app";
    ok.then(|| app.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_helper_and_its_app() {
        let app_exe = Path::new("/Applications/winfer.app/Contents/MacOS/winfer");
        let helper = bundled_helper(app_exe).unwrap();
        assert_eq!(helper, Path::new("/Applications/winfer.app/Contents/Helpers/WinferDesktopHelper.app/Contents/MacOS/winfer-desktop-helper"));
        assert_eq!(containing_app(&helper).unwrap(), Path::new("/Applications/winfer.app"));
        // Dev builds run from target/: no bundle, nothing to verify against.
        assert_eq!(bundled_helper(Path::new("/x/target/debug/winfer-native")), None);
        assert_eq!(containing_app(Path::new("/x/target/debug/winfer-desktop-helper")), None);
        assert_eq!(containing_app(Path::new("/tmp/Evil/Contents/Helpers/WinferDesktopHelper.app/Contents/MacOS/x")), None);
    }
}
