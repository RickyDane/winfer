//! Browser keyboard shortcuts, key mapping, AltGr handling, and conflict resolution with app-wide
//! bindings.

use gpui_kit::{Keystroke, Modifiers};
use serde_json::{Value, json};

pub const MAC: bool = cfg!(target_os = "macos");

pub fn cdp_modifiers(m: &Modifiers) -> u32 {
    (m.alt as u32) | ((m.control as u32) << 1) | ((m.platform as u32) << 2) | ((m.shift as u32) << 3)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Shortcut {
    Copy,
    Paste,
    /// A Chromium editing command (`selectAll`, `cut`, `undo`, `redo`).
    Edit(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavAction {
    Back,
    Forward,
    Reload,
    HardReload,
    Stop,
    FocusAddress,
    /// Save the page as a bookmark, or remove it.
    Bookmark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAction {
    NewTab,
    CloseTab,
    ReopenTab,
    NextTab,
    PrevTab,
    /// 0-based tab index (`Cmd/Ctrl+1..8`).
    SwitchTo(usize),
    /// Switch to the last tab (`Cmd/Ctrl+9`).
    SwitchLast,
}

/// Platform tab-management shortcuts:
/// - New tab: ⌘T / Ctrl+T
/// - Reopen closed tab: ⌘⇧T / Ctrl+Shift+T
/// - Close tab: ⌘W / Ctrl+W / Ctrl+F4 (non-mac)
/// - Next/prev tab: Ctrl+Tab / Ctrl+Shift+Tab, ⌘⌥→/← & ⌘⇧]/[ (macOS), Ctrl+PageDown/PageUp (non-mac)
/// - Switch tab 1..8 / last (9): ⌘1..9 / Ctrl+1..9
pub fn tab_shortcut(key: &str, m: &Modifiers, mac: bool) -> Option<TabAction> {
    let k = key.to_ascii_lowercase();
    if primary_mod(m, mac) {
        match k.as_str() {
            "t" => return Some(if m.shift { TabAction::ReopenTab } else { TabAction::NewTab }),
            "w" if !m.shift => return Some(TabAction::CloseTab),
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" if !m.shift => {
                let idx = (k.as_bytes()[0] - b'1') as usize;
                return Some(TabAction::SwitchTo(idx));
            }
            "9" if !m.shift => return Some(TabAction::SwitchLast),
            "[" if mac && m.shift => return Some(TabAction::PrevTab),
            "]" if mac && m.shift => return Some(TabAction::NextTab),
            "pageup" if !mac && !m.shift => return Some(TabAction::PrevTab),
            "pagedown" if !mac && !m.shift => return Some(TabAction::NextTab),
            "f4" if !mac && !m.shift => return Some(TabAction::CloseTab),
            _ => {}
        }
    }
    if m.control && !m.alt && !m.platform && k == "tab" {
        return Some(if m.shift { TabAction::PrevTab } else { TabAction::NextTab });
    }
    if mac && m.platform && m.alt && !m.control && !m.shift {
        match k.as_str() {
            "left" => return Some(TabAction::PrevTab),
            "right" => return Some(TabAction::NextTab),
            _ => {}
        }
    }
    None
}

/// Platform navigation and address-bar shortcuts:
/// - macOS: ⌘R / ⌘⇧R (reload / hard reload), ⌘. (stop), ⌘[ / ⌘] (back / forward), ⌘L (address bar),
///   ⌘D (bookmark)
/// - Win/Linux: Ctrl+R / F5 / Ctrl+Shift+R / Ctrl+F5 (reload / hard reload), Alt+Left / Alt+Right
///   (back / forward), Ctrl+L / Alt+D / F6 (address bar), Ctrl+D (bookmark)
pub fn nav_shortcut(key: &str, m: &Modifiers, mac: bool) -> Option<NavAction> {
    let k = key.to_ascii_lowercase();
    if primary_mod(m, mac) {
        match k.as_str() {
            "r" => return Some(if m.shift { NavAction::HardReload } else { NavAction::Reload }),
            "l" if !m.shift => return Some(NavAction::FocusAddress),
            "d" if !m.shift => return Some(NavAction::Bookmark),
            "[" if mac && !m.shift => return Some(NavAction::Back),
            "]" if mac && !m.shift => return Some(NavAction::Forward),
            "." if mac && !m.shift => return Some(NavAction::Stop),
            _ => {}
        }
    }
    if !mac {
        if m.alt && !m.control && !m.platform && !m.shift {
            match k.as_str() {
                "left" => return Some(NavAction::Back),
                "right" => return Some(NavAction::Forward),
                "d" => return Some(NavAction::FocusAddress),
                _ => {}
            }
        }
        if !m.alt && !m.platform {
            if k == "f5" {
                return Some(if m.control || m.shift { NavAction::HardReload } else { NavAction::Reload });
            }
            if k == "f6" && !m.control && !m.shift {
                return Some(NavAction::FocusAddress);
            }
        }
    }
    None
}

/// True when the primary browser modifier is held (⌘ on macOS, Ctrl elsewhere) and NOT AltGr
/// (Ctrl+Alt on non-macOS).
pub fn primary_mod(m: &Modifiers, mac: bool) -> bool {
    if mac {
        m.platform && !m.control && !m.alt
    } else {
        m.control && !m.alt && !m.platform
    }
}

/// True when a keystroke is Windows/Linux AltGr typing (Ctrl+Alt with a produced character).
pub fn is_alt_gr(m: &Modifiers, typed: Option<&str>, mac: bool) -> bool {
    !mac && m.control && m.alt && typed.is_some()
}

/// The clipboard or editing shortcut a key press is: ⌘ on macOS, Ctrl elsewhere (never with
/// Alt, which is AltGr typing). Case-insensitive so Caps Lock / Shift don't miss it.
pub fn edit_shortcut(key: &str, m: &Modifiers, mac: bool) -> Option<Shortcut> {
    if !primary_mod(m, mac) {
        return None;
    }
    let k = key.to_ascii_lowercase();
    // Ctrl+Shift+C and the like are other things off macOS.
    let plain = mac || !m.shift;
    Some(match k.as_str() {
        "c" if plain => Shortcut::Copy,
        "v" => Shortcut::Paste,
        "a" if plain => Shortcut::Edit("selectAll"),
        "x" if plain => Shortcut::Edit("cut"),
        "z" => Shortcut::Edit(if m.shift { "redo" } else { "undo" }),
        "y" if !mac && !m.shift => Shortcut::Edit("redo"),
        _ => return None,
    })
}

/// Builds the CDP `Input.dispatchKeyEvent` params for a Chromium editing shortcut (`selectAll`,
/// `cut`, `undo`, `redo`).
///
/// Always includes `commands` on macOS OR when driving a remote server (which might be macOS even
/// when the desktop is Windows/Linux; the server normalizes `commands` for its own OS, and old
/// macOS servers need `commands` directly).
pub fn edit_command_params(key: &str, command: &'static str, m: &Modifiers, mac: bool, remote: bool) -> Value {
    let (cdp_k, code, vk) = cdp_key(&key.to_ascii_lowercase(), None);
    let mut params = json!({
        "type": "rawKeyDown",
        "key": cdp_k,
        "code": code,
        "windowsVirtualKeyCode": vk,
        "modifiers": cdp_modifiers(m),
    });
    if mac || remote {
        params["commands"] = json!([command]);
    }
    params
}

/// Whether `Root::handle_shortcut` should let a keystroke pass through to the focused browser
/// panel instead of firing a pane/terminal shortcut.
pub fn browser_owns_keystroke(k: &Keystroke, mac: bool) -> bool {
    let m = k.modifiers;
    // Never steal AltGr typing.
    if is_alt_gr(&m, k.key_char.as_deref(), mac) {
        return true;
    }
    edit_shortcut(&k.key, &m, mac).is_some()
        || super::zoom::zoom_shortcut(&k.key, &m, mac).is_some()
        || super::find::is_find_shortcut(&k.key, &m, mac)
        || nav_shortcut(&k.key, &m, mac).is_some()
        || tab_shortcut(&k.key, &m, mac).is_some()
}

/// CDP `key`, `code` and virtual-key code for a GPUI key name.
pub fn cdp_key(key: &str, typed: Option<&str>) -> (String, String, u32) {
    let named = |k: &str, code: &str, vk: u32| (k.to_string(), code.to_string(), vk);
    match key {
        "enter" => named("Enter", "Enter", 13),
        "tab" => named("Tab", "Tab", 9),
        "backspace" => named("Backspace", "Backspace", 8),
        "escape" => named("Escape", "Escape", 27),
        "space" => (" ".into(), "Space".into(), 32),
        "pageup" => named("PageUp", "PageUp", 33),
        "pagedown" => named("PageDown", "PageDown", 34),
        "end" => named("End", "End", 35),
        "home" => named("Home", "Home", 36),
        "left" => named("ArrowLeft", "ArrowLeft", 37),
        "up" => named("ArrowUp", "ArrowUp", 38),
        "right" => named("ArrowRight", "ArrowRight", 39),
        "down" => named("ArrowDown", "ArrowDown", 40),
        "insert" => named("Insert", "Insert", 45),
        "delete" => named("Delete", "Delete", 46),
        "f1" => named("F1", "F1", 112),
        "f2" => named("F2", "F2", 113),
        "f3" => named("F3", "F3", 114),
        "f4" => named("F4", "F4", 115),
        "f5" => named("F5", "F5", 116),
        "f6" => named("F6", "F6", 117),
        "f7" => named("F7", "F7", 118),
        "f8" => named("F8", "F8", 119),
        "f9" => named("F9", "F9", 120),
        "f10" => named("F10", "F10", 121),
        "f11" => named("F11", "F11", 122),
        "f12" => named("F12", "F12", 123),
        k => {
            let shown = typed.unwrap_or(k).to_string();
            let c = k.chars().next().unwrap_or(' ').to_ascii_lowercase();
            let (code, vk) = match c {
                'a'..='z' => (format!("Key{}", c.to_ascii_uppercase()), c.to_ascii_uppercase() as u32),
                '0'..='9' => (format!("Digit{c}"), c as u32),
                ';' => ("Semicolon".into(), 186),
                '=' => ("Equal".into(), 187),
                ',' => ("Comma".into(), 188),
                '-' => ("Minus".into(), 189),
                '.' => ("Period".into(), 190),
                '/' => ("Slash".into(), 191),
                '`' => ("Backquote".into(), 192),
                '[' => ("BracketLeft".into(), 219),
                '\\' => ("Backslash".into(), 220),
                ']' => ("BracketRight".into(), 221),
                '\'' => ("Quote".into(), 222),
                _ => (String::new(), 0),
            };
            (shown, code, vk)
        }
    }
}

/// Builds a CDP `Input.dispatchKeyEvent` payload for a regular key press/release, properly handling
/// AltGr on Windows/Linux, Option-composed characters on macOS, and Ctrl shortcuts without
/// accidentally inserting literal characters when Ctrl is held.
pub fn dispatch_key_params(down: bool, stroke: &Keystroke, mac: bool) -> Value {
    let m = stroke.modifiers;
    let typed = stroke.key_char.as_deref();
    let (key, code, vk) = cdp_key(&stroke.key, typed);
    let alt_gr = is_alt_gr(&m, typed, mac);
    // Strip Ctrl+Alt for AltGr typing (or AltGr keyUp where control+alt are still held).
    let modifiers = cdp_modifiers(&m) & if alt_gr || (!down && !mac && m.control && m.alt) { !3 } else { !0 };
    let mut params = json!({
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": vk,
        "modifiers": modifiers,
    });
    if !down {
        params["type"] = "keyUp".into();
    } else if key == "Enter" {
        params["type"] = "keyDown".into();
        params["text"] = "\r".into();
    } else if key.chars().count() == 1 && (!m.control || alt_gr) && !m.platform {
        // Printable character (including macOS Option-composed chars like "@" and Windows/Linux
        // AltGr chars like "@" / "€"): strip Alt so Chrome doesn't drop the text as a menu shortcut.
        params["type"] = "keyDown".into();
        params["modifiers"] = (modifiers & !1).into();
        params["text"] = key.into();
    } else {
        params["type"] = "rawKeyDown".into();
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_shortcuts_handle_case_and_alt_gr() {
        let ctrl = Modifiers { control: true, ..Default::default() };
        let cmd = Modifiers { platform: true, ..Default::default() };
        let alt_gr = Modifiers { control: true, alt: true, ..Default::default() };
        // Uppercase key names (Caps Lock / Shift) still match.
        assert_eq!(edit_shortcut("C", &ctrl, false), Some(Shortcut::Copy));
        assert_eq!(edit_shortcut("V", &cmd, true), Some(Shortcut::Paste));
        assert_eq!(edit_shortcut("Z", &Modifiers { shift: true, ..ctrl }, false), Some(Shortcut::Edit("redo")));
        // AltGr never triggers an edit shortcut.
        assert_eq!(edit_shortcut("c", &alt_gr, false), None);
        assert_eq!(edit_shortcut("a", &alt_gr, false), None);
        // Ctrl+Cmd on macOS is not a plain Cmd shortcut.
        assert_eq!(edit_shortcut("c", &Modifiers { control: true, ..cmd }, true), None);
    }

    #[test]
    fn remote_non_mac_client_attaches_edit_commands() {
        let ctrl = Modifiers { control: true, ..Default::default() };
        let local = edit_command_params("a", "selectAll", &ctrl, false, false);
        assert!(local.get("commands").is_none());
        let remote = edit_command_params("a", "selectAll", &ctrl, false, true);
        assert_eq!(remote["commands"], json!(["selectAll"]));
        let mac_local = edit_command_params("a", "selectAll", &Modifiers { platform: true, ..Default::default() }, true, false);
        assert_eq!(mac_local["commands"], json!(["selectAll"]));
    }

    #[test]
    fn alt_gr_typing_strips_ctrl_alt_and_inserts_text() {
        let stroke = Keystroke {
            modifiers: Modifiers { control: true, alt: true, ..Default::default() },
            key: "q".into(),
            key_char: Some("@".into()),
        };
        let p = dispatch_key_params(true, &stroke, false);
        assert_eq!(p["type"], "keyDown");
        assert_eq!(p["key"], "@");
        assert_eq!(p["text"], "@");
        assert_eq!(p["modifiers"], 0);
        // KeyUp with Ctrl+Alt also strips Ctrl+Alt on non-mac.
        let up = dispatch_key_params(false, &stroke, false);
        assert_eq!(up["type"], "keyUp");
        assert_eq!(up["modifiers"], 0);
    }

    #[test]
    fn ctrl_non_alt_gr_key_does_not_insert_literal_text() {
        let stroke = Keystroke {
            modifiers: Modifiers { control: true, ..Default::default() },
            key: "d".into(),
            key_char: None,
        };
        let p = dispatch_key_params(true, &stroke, false);
        assert_eq!(p["type"], "rawKeyDown");
        assert!(p.get("text").is_none());
    }

    #[test]
    fn browser_owns_its_shortcuts_without_stealing_app_shortcuts() {
        let ks = |key: &str, modifiers: Modifiers| Keystroke { modifiers, key: key.into(), key_char: None };
        let cmd = Modifiers { platform: true, ..Default::default() };
        let ctrl = Modifiers { control: true, ..Default::default() };
        // Owned by browser
        assert!(browser_owns_keystroke(&ks("c", cmd), true));
        assert!(browser_owns_keystroke(&ks("v", cmd), true));
        assert!(browser_owns_keystroke(&ks("x", cmd), true));
        assert!(browser_owns_keystroke(&ks("a", cmd), true));
        assert!(browser_owns_keystroke(&ks("z", cmd), true));
        assert!(browser_owns_keystroke(&ks("c", ctrl), false));
        assert!(browser_owns_keystroke(&ks("v", ctrl), false));
        // App shortcuts stay with Root
        assert!(!browser_owns_keystroke(&ks("k", cmd), true));
        assert!(!browser_owns_keystroke(&ks("b", Modifiers { shift: true, ..cmd }), true));
        assert!(!browser_owns_keystroke(&ks("u", Modifiers { shift: true, ..cmd }), true));
        assert!(!browser_owns_keystroke(&ks(",", cmd), true));
    }

    #[test]
    fn nav_shortcuts_match_platform_conventions() {
        let cmd = Modifiers { platform: true, ..Default::default() };
        let ctrl = Modifiers { control: true, ..Default::default() };
        let alt = Modifiers { alt: true, ..Default::default() };
        let plain = Modifiers::default();
        assert_eq!(nav_shortcut("r", &cmd, true), Some(NavAction::Reload));
        assert_eq!(nav_shortcut("r", &Modifiers { shift: true, ..cmd }, true), Some(NavAction::HardReload));
        assert_eq!(nav_shortcut("[", &cmd, true), Some(NavAction::Back));
        assert_eq!(nav_shortcut("]", &cmd, true), Some(NavAction::Forward));
        assert_eq!(nav_shortcut(".", &cmd, true), Some(NavAction::Stop));
        assert_eq!(nav_shortcut("l", &cmd, true), Some(NavAction::FocusAddress));
        assert_eq!(nav_shortcut("d", &cmd, true), Some(NavAction::Bookmark));
        assert_eq!(nav_shortcut("d", &ctrl, false), Some(NavAction::Bookmark));
        assert_eq!(nav_shortcut("d", &alt, false), Some(NavAction::FocusAddress));

        assert_eq!(nav_shortcut("r", &ctrl, false), Some(NavAction::Reload));
        assert_eq!(nav_shortcut("f5", &plain, false), Some(NavAction::Reload));
        assert_eq!(nav_shortcut("f5", &ctrl, false), Some(NavAction::HardReload));
        assert_eq!(nav_shortcut("left", &alt, false), Some(NavAction::Back));
        assert_eq!(nav_shortcut("right", &alt, false), Some(NavAction::Forward));
        assert_eq!(nav_shortcut("d", &alt, false), Some(NavAction::FocusAddress));
        assert_eq!(nav_shortcut("f6", &plain, false), Some(NavAction::FocusAddress));
        assert_eq!(nav_shortcut("l", &ctrl, false), Some(NavAction::FocusAddress));
    }

    #[test]
    fn tab_shortcuts_cover_all_platforms() {
        let cmd = Modifiers { platform: true, ..Default::default() };
        let ctrl = Modifiers { control: true, ..Default::default() };
        assert_eq!(tab_shortcut("t", &cmd, true), Some(TabAction::NewTab));
        assert_eq!(tab_shortcut("t", &Modifiers { shift: true, ..cmd }, true), Some(TabAction::ReopenTab));
        assert_eq!(tab_shortcut("w", &cmd, true), Some(TabAction::CloseTab));
        assert_eq!(tab_shortcut("1", &cmd, true), Some(TabAction::SwitchTo(0)));
        assert_eq!(tab_shortcut("9", &cmd, true), Some(TabAction::SwitchLast));
        assert_eq!(tab_shortcut("tab", &ctrl, true), Some(TabAction::NextTab));
        assert_eq!(tab_shortcut("tab", &Modifiers { shift: true, ..ctrl }, true), Some(TabAction::PrevTab));
        assert_eq!(tab_shortcut("right", &Modifiers { alt: true, ..cmd }, true), Some(TabAction::NextTab));
        assert_eq!(tab_shortcut("left", &Modifiers { alt: true, ..cmd }, true), Some(TabAction::PrevTab));

        assert_eq!(tab_shortcut("t", &ctrl, false), Some(TabAction::NewTab));
        assert_eq!(tab_shortcut("w", &ctrl, false), Some(TabAction::CloseTab));
        assert_eq!(tab_shortcut("pagedown", &ctrl, false), Some(TabAction::NextTab));
        assert_eq!(tab_shortcut("pageup", &ctrl, false), Some(TabAction::PrevTab));
        assert_eq!(tab_shortcut("4", &ctrl, false), Some(TabAction::SwitchTo(3)));
    }
}
