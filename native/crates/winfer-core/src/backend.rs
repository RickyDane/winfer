//! Starts the backend the way the Tauri app's `run()` does, and carries its events to the UI.

use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use winfer_backend::{android, browser, chatgpt_voice, diagnostics, env, harness, hooks, mobile, plugins, pty, realtime, store, transfer, usage_history};

/// What runs the backend: the desktop app or the headless `winferd`.
#[derive(Clone, Copy)]
pub struct Profile {
    /// Own folder and identifier: the native app runs beside the Tauri app without sharing its
    /// database, hooks or browser profiles; `winferd` beside both.
    pub identifier: &'static str,
    pub server: bool,
}

pub const DESKTOP: Profile = Profile { identifier: "dev.winfer.native", server: false };
pub const SERVER: Profile = Profile { identifier: "dev.winfer.server", server: true };

static PROFILE: OnceLock<Profile> = OnceLock::new();

/// Sets the profile, before anything else uses the backend (default: the desktop).
pub fn configure(profile: Profile) {
    let _ = PROFILE.set(profile);
    if profile.server {
        env::skip_interactive_rc();
    }
}

pub fn profile() -> Profile {
    *PROFILE.get_or_init(|| DESKTOP)
}

/// `WINFER_NATIVE_IDENTIFIER` overrides it, to run a second copy with its own data and lock.
/// Otherwise a desktop app bundle with an identifier of its own under the desktop profile's
/// (`dev.winfer.native.dev`, the dev app of scripts/dev-app-macos.sh) uses that, so it runs
/// beside the installed app however it was opened (Finder, `open`).
pub fn identifier() -> String {
    if let Some(id) = std::env::var("WINFER_NATIVE_IDENTIFIER").ok().filter(|v| !v.is_empty()) {
        return id;
    }
    let profile = profile();
    if !profile.server {
        static BUNDLE: OnceLock<Option<String>> = OnceLock::new();
        let bundle = BUNDLE.get_or_init(|| std::env::current_exe().ok().and_then(|exe| app_bundle_identifier(&exe)));
        if let Some(id) = bundle.as_deref().and_then(|id| own_identifier(profile.identifier, id)) {
            return id.into();
        }
    }
    profile.identifier.into()
}

/// The bundle identifier `bundle_id` when it is one of `base`'s own (`base.something`).
fn own_identifier<'a>(base: &str, bundle_id: &'a str) -> Option<&'a str> {
    let rest = bundle_id.strip_prefix(base)?.strip_prefix('.')?;
    (!rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')).then_some(bundle_id)
}

/// The `CFBundleIdentifier` of the app bundle whose main executable is `exe`
/// (`X.app/Contents/MacOS/<exe>`), from its XML Info.plist.
pub fn app_bundle_identifier(exe: &std::path::Path) -> Option<String> {
    let contents = exe.parent().filter(|m| m.file_name().is_some_and(|n| n == "MacOS"))?.parent()?;
    if contents.file_name()? != "Contents" || contents.parent()?.extension()? != "app" {
        return None;
    }
    plist_string(&std::fs::read_to_string(contents.join("Info.plist")).ok()?, "CFBundleIdentifier")
}

/// A top-level string value of an XML property list.
pub fn plist_string(xml: &str, key: &str) -> Option<String> {
    let after = &xml[xml.find(&format!("<key>{key}</key>"))? + key.len() + 11..];
    let value = after.trim_start().strip_prefix("<string>")?;
    let value = value[..value.find("</string>")?].trim();
    (!value.is_empty()).then(|| value.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">"))
}

/// Where this profile keeps its data (the same folder `start` uses).
pub fn data_dir() -> std::path::PathBuf {
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join(identifier())
}

static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn app() -> &'static AppHandle {
    APP.get().expect("backend started")
}

/// Runs a blocking backend call off the UI thread.
pub fn background<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> tauri::async_runtime::JoinHandle<T> {
    tauri::async_runtime::spawn_blocking(f)
}

/// Held for as long as this process runs; `None` if another winfer holds it.
pub fn acquire_instance_lock() -> Option<std::fs::File> {
    let dir = dirs::data_dir()?.join(identifier());
    std::fs::create_dir_all(&dir).ok()?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("instance.lock")).ok()?;
    lock_exclusive(&file).then_some(file)
}

/// A POSIX record lock, not flock: a flock belongs to the open file, which every forked child
/// shares until it execs, so a child stuck between fork and exec (a terminal's spawn can hang
/// there) would hold it after this process quits and keep the next start, an update's restart
/// too, out. A record lock belongs to this process alone. Released when the file is closed, so
/// the instance lock file must be opened only here (each caller is its own process).
#[cfg(unix)]
fn lock_exclusive(file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    // Versions before took a flock, which Linux keeps apart from record locks: one of them still
    // running (or quitting into this update) holds it. Only tried, never kept.
    if file.try_lock().is_err() {
        return false;
    }
    let _ = file.unlock();
    // SAFETY: a zeroed flock is valid; l_len 0 locks the whole file.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    // SAFETY: the fd is open for writing for the call's duration.
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) == 0 }
}

#[cfg(not(unix))]
fn lock_exclusive(file: &std::fs::File) -> bool {
    file.try_lock().is_ok()
}

pub fn start() -> Result<(), String> {
    let app = AppHandle::new(&identifier());
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    // A server has no keychain: its secrets (phones' pairing keys, the push key) go to a private
    // file in its data folder. Set before any thread starts.
    if profile().server && std::env::var_os("WINFER_VAULT_FILE").is_none() {
        // SAFETY: nothing else runs yet.
        unsafe { std::env::set_var("WINFER_VAULT_FILE", data_dir.join("vault.json")) };
    }
    diagnostics::install_panic_hook(data_dir.join("logs"));
    std::thread::spawn(|| {
        env::login_env();
    });
    app.manage(pty::PtyManager::default());
    app.manage(browser::BrowserManager::default());
    app.manage(android::AndroidManager::default());
    app.manage(realtime::LiveBrowser::default());
    app.manage(chatgpt_voice::ChatgptVoice::default());
    std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
    diagnostics::init(&data_dir);
    if let Some(h) = crate::hooks::get() {
        h.started(&data_dir);
    }
    diagnostics::breadcrumb("app setup".to_string());
    if let Err(e) = transfer::apply_pending(&data_dir) {
        diagnostics::error("import", &format!("import failed: {e}"));
    }
    plugins::init(&data_dir);
    // Windows lets go of a quitting copy's files one by one: an update's restart can have its
    // instance lock before its databases, and ended with "disk I/O error" on opening them.
    let limit = std::time::Duration::from_secs(if cfg!(windows) { 15 } else { 0 });
    app.manage(store::open_when_free(limit, || store::Store::open(&data_dir.join("winfer.db"))).map_err(|e| e.to_string())?);
    app.manage(store::open_when_free(limit, || usage_history::UsageHistory::open(&data_dir.join("usage.db"))).map_err(|e| e.to_string())?);
    usage_history::start(&app);
    hooks::start(app.clone(), &data_dir).map_err(|e| e.to_string())?;
    mobile::start(app.clone(), &data_dir);
    crate::connect::start(app.clone(), &data_dir);
    if !profile().server {
        crate::teams::start(app.clone(), &data_dir);
    }
    browser::kill_orphans(&app);
    // Development aid: where a test client can reach the hook server.
    #[cfg(debug_assertions)]
    if let (Ok(path), Some(server)) = (std::env::var("WINFER_NATIVE_HOOK_FILE"), hooks::server()) {
        let _ = std::fs::write(path, format!("{} {}", server.addr, server.token));
    }
    APP.set(app).map_err(|_| "backend already started".to_string())
}

pub fn shutdown() {
    let app = app();
    diagnostics::mark_clean_exit();
    app.state::<realtime::LiveBrowser>().shutdown();
    app.state::<browser::BrowserManager>().shutdown();
    app.state::<android::AndroidManager>().shutdown();
    harness::bg::stop_all();
    crate::watchers::shutdown();
    if let Some(h) = crate::hooks::get() {
        h.stopping();
    }
}

#[cfg(all(test, unix))]
mod lock_tests {
    use super::lock_exclusive;

    /// Runs `f` in a forked child (only system calls: the test runner has other threads) and
    /// returns its answer.
    fn in_child(f: impl FnOnce() -> bool) -> bool {
        // SAFETY: the child makes system calls only, then _exits.
        unsafe {
            let pid = libc::fork();
            if pid == 0 {
                libc::_exit(f() as i32);
            }
            let mut status = 0;
            libc::waitpid(pid, &mut status, 0);
            libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 1
        }
    }

    #[test]
    fn only_this_process_holds_the_instance_lock() {
        let path = std::env::temp_dir().join(format!("wf-instance-lock-{}", std::process::id()));
        let open = || std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).unwrap();
        let (held, other) = (open(), open());
        assert!(lock_exclusive(&held));
        assert!(!in_child(|| lock_exclusive(&other)), "another process took a held lock");
        // A child that forked and never exec'd (a hung terminal spawn) shares the open file.
        // SAFETY: the child only sleeps, then _exits.
        let sleeper = unsafe {
            let pid = libc::fork();
            if pid == 0 {
                libc::sleep(30);
                libc::_exit(0);
            }
            pid
        };
        drop(held);
        let free = in_child(|| lock_exclusive(&other));
        // SAFETY: our own child.
        unsafe {
            libc::kill(sleeper, libc::SIGKILL);
            libc::waitpid(sleeper, std::ptr::null_mut(), 0);
        }
        let _ = std::fs::remove_file(&path);
        assert!(free, "a forked child kept the lock after its parent let go");
    }
}

#[cfg(test)]
mod identifier_tests {
    use super::*;

    #[test]
    fn a_dev_bundle_has_its_own_identifier() {
        assert_eq!(own_identifier("dev.winfer.native", "dev.winfer.native.dev"), Some("dev.winfer.native.dev"));
        assert_eq!(own_identifier("dev.winfer.native", "dev.winfer.native"), None);
        assert_eq!(own_identifier("dev.winfer.native", "dev.winfer.nativex"), None);
        assert_eq!(own_identifier("dev.winfer.native", "dev.winfer.native."), None);
        assert_eq!(own_identifier("dev.winfer.native", "dev.winfer.native.a/../b"), None);
        assert_eq!(own_identifier("dev.winfer.native", "com.other"), None);
    }

    #[test]
    fn reads_the_bundle_identifier_of_an_app() {
        let dir = std::env::temp_dir().join(format!("wf-plist-{}", std::process::id()));
        let macos = dir.join("winfer-dev.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(dir.join("winfer-dev.app/Contents/Info.plist"), "<plist><dict>\n  <key>CFBundleName</key><string>winfer dev</string>\n  <key>CFBundleIdentifier</key>\n  <string>dev.winfer.native.dev</string>\n</dict></plist>").unwrap();
        assert_eq!(app_bundle_identifier(&macos.join("winfer")).as_deref(), Some("dev.winfer.native.dev"));
        assert_eq!(app_bundle_identifier(&dir.join("winfer")), None);
        assert_eq!(plist_string("<key>A</key><string>x &amp; y</string>", "A").as_deref(), Some("x & y"));
        assert_eq!(plist_string("<key>A</key><true/>", "A"), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
