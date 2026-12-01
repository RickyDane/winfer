//! Observation's filtered look at the screen (plan 4.2, 4.3), the part without a screen: what is
//! refused before anything is read, which window is looked at, and what of it may leave the
//! helper. The exclusions apply at the capture itself: a skipped window is never read, and the
//! text is taken from a picture of that one window, which never leaves the helper.

use winfer_core::jarvis_policy::{NeverTouchList, is_browser, parse_url};
use winfer_core::memory::SecretFilter;
use winfer_core::observe::log::kept_text;
use winfer_core::observe::{Outcome, Privacy, Seen, Skip, browser_privacy};

use crate::computer::{Frame, WindowInfo};

const MAX_LINES: usize = 300;

/// The system's state, read without looking at any window.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct System {
    pub locked: bool,
    /// The screensaver runs or the display sleeps.
    pub screensaver: bool,
    /// `IsSecureEventInputEnabled`: someone may be typing a password.
    pub secure_input: bool,
    pub shared: bool,
    /// The interface language (`de-DE`).
    pub language: String,
    pub front_pid: i32,
    pub front_bundle: Option<String>,
    pub front_app: Option<String>,
}

/// The front app's focused window as Accessibility has it.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct Details {
    pub window_id: Option<u32>,
    pub frame: Option<Frame>,
    pub title: Option<String>,
    /// The window's document or the page's address.
    pub url: Option<String>,
    /// Labels of the window's own controls, nothing of a web page.
    pub controls: Vec<String>,
    /// It has (or may have) a password field.
    pub password_field: bool,
    /// The window was too big to search for password fields completely.
    pub unsearched: bool,
}

/// What the screen answers (macOS, or a test).
pub trait Probe {
    fn system(&mut self) -> System;
    /// On-screen windows, front to back.
    fn windows(&mut self) -> Vec<WindowInfo>;
    fn details(&mut self, pid: i32) -> Details;
    /// The text in a picture of exactly this window.
    fn text(&mut self, window: u32) -> Result<Vec<String>, String>;
}

fn system_allows(s: &System) -> Result<(), Skip> {
    match s {
        _ if s.locked => Err(Skip::Locked),
        _ if s.screensaver => Err(Skip::Screensaver),
        _ if s.secure_input => Err(Skip::SecureInput),
        _ if s.shared => Err(Skip::ScreenSharing),
        _ => Ok(()),
    }
}

/// A never-touch app in front, or one with a panel of some size over the other windows (a
/// password manager's quick access).
fn blocked_app(s: &System, windows: &[WindowInfo], list: &NeverTouchList) -> bool {
    let winfer = |w: &WindowInfo| w.is_winfer();
    list.check_app(s.front_bundle.as_deref(), s.front_app.as_deref()).is_some()
        || windows.iter().any(|w| w.layer > 0 && !winfer(w) && w.frame.w >= 150.0 && w.frame.h >= 100.0 && list.check_app(w.bundle_id.as_deref(), w.app_name.as_deref()).is_some())
}

/// The window looked at, and what may be said about it without its text.
fn look(s: &System, windows: &[WindowInfo], d: &Details, list: &NeverTouchList) -> Result<(u32, Seen), Skip> {
    // The focused window as both the window server and Accessibility have it.
    let own = |w: &&WindowInfo| w.pid == s.front_pid && w.layer == 0 && !w.frame.is_empty();
    let window = match d.window_id {
        Some(id) => windows.iter().find(|w| own(w) && w.id == id),
        None => windows.iter().find(|w| own(w) && d.frame == Some(w.frame)),
    }
    .ok_or(Skip::NoWindow)?;
    let mut target = window.target();
    target.bundle_id = target.bundle_id.or_else(|| s.front_bundle.clone());
    target.app_name = target.app_name.or_else(|| s.front_app.clone());
    let browser = is_browser(&target);
    let title = d.title.clone().or_else(|| window.title.clone()).filter(|t| !t.trim().is_empty());
    let controls: &[String] = if browser { &d.controls } else { &[] };
    let marked = |title: Option<&str>| browser_privacy(target.bundle_id.as_deref(), title, controls, &s.language);
    let privacy = marked(d.title.as_deref());
    if privacy == Privacy::Private || marked(window.title.as_deref()) == Privacy::Private {
        return Err(Skip::PrivateWindow);
    }
    if browser && privacy != Privacy::Normal {
        return Err(Skip::UnsureBrowser);
    }
    target.window_title = title.clone();
    target.url = d.url.clone();
    if let Some(b) = list.blocks_window(&target) {
        return Err(match b.kind {
            winfer_core::jarvis_policy::BlockKind::UnreadableUrl => Skip::UnsureBrowser,
            winfer_core::jarvis_policy::BlockKind::PrivateWindow => Skip::PrivateWindow,
            _ => Skip::NeverTouch,
        });
    }
    if d.password_field {
        return Err(Skip::PasswordField);
    }
    let url = d.url.as_deref().and_then(parse_url);
    let host = url.as_ref().filter(|_| browser).filter(|u| u.scheme.starts_with("http")).and_then(|u| u.host.clone());
    let document = (!browser).then(|| d.url.as_deref().and_then(file_path)).flatten();
    let secrets = SecretFilter::default();
    let keep = |t: String| kept_text(&t, &secrets);
    let seen = Seen {
        app: target.app_name.clone().or_else(|| target.bundle_id.clone()).unwrap_or_default(),
        bundle_id: target.bundle_id.clone(),
        title: title.and_then(keep),
        document: document.and_then(keep),
        host,
        lines: Vec::new(),
        language: s.language.clone(),
    };
    Ok((window.id, seen))
}

/// `file:///a%20b` → `/a b`.
fn file_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let bytes = path.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| path.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).ok()
}

fn check(probe: &mut dyn Probe, list: &NeverTouchList) -> Result<(u32, Seen, bool), Skip> {
    let system = probe.system();
    system_allows(&system)?;
    let windows = probe.windows();
    // Before the app is asked anything. winfer's own events tell what happens in winfer.
    if system.front_bundle.as_deref().is_some_and(|b| b == "dev.winfer" || b.starts_with("dev.winfer.")) || system.front_app.as_deref() == Some("winfer") {
        return Err(Skip::Winfer);
    }
    if blocked_app(&system, &windows, list) {
        return Err(Skip::NeverTouch);
    }
    let details = probe.details(system.front_pid);
    let (window, seen) = look(&system, &windows, &details, list)?;
    Ok((window, seen, details.unsearched))
}

/// One look: the front window's metadata, and with `text` its recognized text. Everything is
/// checked again after reading: if anything changed meanwhile, what was read is thrown away.
pub fn observe(probe: &mut dyn Probe, list: &NeverTouchList, text: bool) -> Result<Outcome, String> {
    let (window, mut seen, unsearched) = match check(probe, list) {
        Ok(found) => found,
        Err(why) => return Ok(Outcome::Skipped { why }),
    };
    // A window that couldn't be searched for password fields is never read.
    if text && !unsearched {
        let lines = probe.text(window)?;
        match check(probe, list) {
            Ok((now, after, false)) if now == window && after == seen => {}
            Ok(_) => return Ok(Outcome::Skipped { why: Skip::Changed }),
            Err(why) => return Ok(Outcome::Skipped { why }),
        }
        let secrets = SecretFilter::default();
        seen.lines = lines.iter().filter_map(|l| kept_text(l, &secrets)).take(MAX_LINES).collect();
    }
    Ok(Outcome::Seen(seen))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct Fake {
        system: System,
        windows: Vec<WindowInfo>,
        details: Details,
        /// Applied once the text was read.
        then: Option<Box<Fake>>,
        asked: usize,
        read: Vec<u32>,
    }

    impl Probe for Fake {
        fn system(&mut self) -> System {
            self.system.clone()
        }
        fn windows(&mut self) -> Vec<WindowInfo> {
            self.windows.clone()
        }
        fn details(&mut self, _: i32) -> Details {
            self.asked += 1;
            self.details.clone()
        }
        fn text(&mut self, window: u32) -> Result<Vec<String>, String> {
            self.read.push(window);
            if let Some(next) = self.then.take() {
                (self.system, self.windows, self.details) = (next.system, next.windows, next.details);
            }
            Ok(vec!["Hello  world".into(), "token ghp_a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8".into()])
        }
    }

    fn app(bundle: &str, name: &str, title: &str) -> Fake {
        let frame = Frame { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };
        Fake {
            system: System { front_pid: 7, front_bundle: Some(bundle.into()), front_app: Some(name.into()), language: "de-DE".into(), ..Default::default() },
            windows: vec![WindowInfo { id: 42, pid: 7, bundle_id: Some(bundle.into()), app_name: Some(name.into()), frame, ..Default::default() }],
            details: Details { window_id: Some(42), frame: Some(frame), title: Some(title.into()), controls: vec!["Back".into()], ..Default::default() },
            then: None,
            asked: 0,
            read: Vec::new(),
        }
    }

    fn browser(title: &str, url: &str) -> Fake {
        let mut f = app("com.google.Chrome", "Google Chrome", title);
        f.details.url = Some(url.into());
        f
    }

    fn run(f: &mut Fake, text: bool) -> Outcome {
        observe(f, &NeverTouchList::with_defaults(), text).unwrap()
    }

    /// Skipped, and nothing of the screen was read.
    fn skipped(mut f: Fake, why: Skip) {
        for text in [false, true] {
            assert_eq!(run(&mut f, text), Outcome::Skipped { why }, "{why:?}");
        }
        assert!(f.read.is_empty(), "{why:?} was read");
    }

    #[test]
    fn metadata_without_text_and_text_only_when_asked() {
        let mut f = app("com.apple.dt.Xcode", "Xcode", "Reader — main.swift");
        f.details.url = Some("file:///Users/a/My%20Code/Reader/main.swift".into());
        let Outcome::Seen(s) = run(&mut f, false) else { panic!() };
        assert_eq!((s.app.as_str(), s.title.as_deref(), s.document.as_deref()), ("Xcode", Some("Reader — main.swift"), Some("/Users/a/My Code/Reader/main.swift")));
        assert!(s.lines.is_empty() && f.read.is_empty());
        let Outcome::Seen(s) = run(&mut f, true) else { panic!() };
        assert_eq!((s.lines, f.read), (vec!["Hello world".to_string()], vec![42]), "that window only, secrets dropped");
    }

    #[test]
    fn nothing_while_locked_sharing_or_typing_a_password() {
        let base = app("com.apple.TextEdit", "TextEdit", "Notes");
        for (why, set) in [
            (Skip::Locked, System { locked: true, ..base.system.clone() }),
            (Skip::Screensaver, System { screensaver: true, ..base.system.clone() }),
            (Skip::SecureInput, System { secure_input: true, ..base.system.clone() }),
            (Skip::ScreenSharing, System { shared: true, ..base.system.clone() }),
        ] {
            let f = Fake { system: set, ..base.clone() };
            let mut probe = f.clone();
            run(&mut probe, true);
            assert_eq!(probe.asked, 0, "{why:?}: no window was even asked about");
            skipped(f, why);
        }
        let mut f = base;
        f.details.password_field = true;
        skipped(f, Skip::PasswordField);
    }

    #[test]
    fn never_touch_apps_sites_and_panels_are_not_observed() {
        let mut one = app("com.1password.1password", "1Password", "Vault");
        run(&mut one, true);
        assert_eq!(one.asked, 0, "a blocked app isn't asked for its title");
        skipped(one, Skip::NeverTouch);
        skipped(browser("PayPal", "https://www.paypal.com/home"), Skip::NeverTouch);
        let mut panel = app("com.apple.TextEdit", "TextEdit", "Notes");
        panel.windows.insert(0, WindowInfo { id: 1, pid: 9, bundle_id: Some("com.1password.1password".into()), layer: 3, frame: Frame { x: 0.0, y: 0.0, w: 400.0, h: 300.0 }, ..Default::default() });
        skipped(panel.clone(), Skip::NeverTouch);
        // Its menu bar icon is no panel.
        panel.windows[0].frame = Frame { x: 0.0, y: 0.0, w: 30.0, h: 24.0 };
        assert!(matches!(run(&mut panel, false), Outcome::Seen(_)));
        skipped(app("dev.winfer.native", "winfer", "winfer"), Skip::Winfer);
    }

    #[test]
    fn browsers_only_when_surely_not_private() {
        let mut ok = browser("Rust docs - Google Chrome", "https://doc.rust-lang.org/std/?q=secret");
        let Outcome::Seen(s) = run(&mut ok, false) else { panic!() };
        assert_eq!((s.host.as_deref(), s.document), (Some("doc.rust-lang.org"), None), "the host, never the address");
        skipped(browser("News - Google Chrome (Incognito)", "https://example.com"), Skip::PrivateWindow);
        let mut badge = browser("News", "https://example.com");
        badge.details.controls = vec!["Inkognito".into()];
        skipped(badge, Skip::PrivateWindow);
        let mut unread = browser("News", "https://example.com");
        unread.details.controls.clear();
        skipped(unread, Skip::UnsureBrowser);
        let mut no_url = browser("News", "https://example.com");
        no_url.details.url = None;
        skipped(no_url, Skip::UnsureBrowser);
        let mut safari = app("com.apple.Safari", "Safari", "News");
        safari.details.url = Some("https://example.com".into());
        skipped(safari, Skip::UnsureBrowser);
    }

    #[test]
    fn what_changed_while_reading_is_thrown_away() {
        let start = app("com.apple.TextEdit", "TextEdit", "Notes");
        let mut locked = start.clone();
        locked.system.locked = true;
        let mut other = start.clone();
        other.details.title = Some("Another".into());
        for (next, why) in [(locked, Skip::Locked), (app("com.1password.1password", "1Password", "Vault"), Skip::NeverTouch), (other, Skip::Changed)] {
            let mut f = Fake { then: Some(Box::new(next)), ..start.clone() };
            assert_eq!(run(&mut f, true), Outcome::Skipped { why });
        }
        let mut big = start.clone();
        big.details.unsearched = true;
        let Outcome::Seen(s) = run(&mut big, true) else { panic!() };
        assert!(s.lines.is_empty() && big.read.is_empty(), "not searched for password fields: not read");
        let mut gone = start;
        gone.details.window_id = Some(5);
        skipped(gone, Skip::NoWindow);
    }
}
