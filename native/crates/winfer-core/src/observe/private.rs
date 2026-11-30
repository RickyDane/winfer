//! Private browser windows (plan 4.3): never observed, and neither is a browser window where
//! "not private" can't be told for sure. Told from the window's accessibility title and the
//! labels of the browser's own controls (toolbar, tab strip — never the page's).

/// What a browser window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privacy {
    Normal,
    Private,
    /// Can't be told: treated like private.
    Unsure,
}

/// Browsers whose private windows say so in their title or controls, in German and English.
/// Safari, Arc, Dia, Orion, Vivaldi, Opera, Zen and others aren't here: not observed.
const MARKING: &[&str] = &[
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.canary",
    "org.chromium.Chromium",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
];

/// Browsers that only have private windows.
const ALWAYS_PRIVATE: &[&str] = &["org.torproject.torbrowser"];

/// Anywhere in a title or a control's label.
const MARKERS: &[&str] = &[
    "incognito", "inkognito", "inprivate", "private browsing", "privates surfen", "privater modus", "privatmodus", "private window", "privates fenster", "(private)", "(privat)", "— private", "— privat", "(guest)", "(gast)",
];

/// A control labelled just this (Brave's badge).
const EXACT: &[&str] = &["private", "privat", "guest", "gast"];

/// `ax_title`: the window's title from Accessibility; `controls`: the labels of the browser's own
/// controls; `language`: the user's interface language (`de-DE`, `en`).
pub fn browser_privacy(bundle_id: Option<&str>, ax_title: Option<&str>, controls: &[String], language: &str) -> Privacy {
    let is = |list: &[&str]| bundle_id.is_some_and(|b| list.iter().any(|x| x.eq_ignore_ascii_case(b)));
    if is(ALWAYS_PRIVATE) {
        return Privacy::Private;
    }
    let marked = |s: &str| {
        let s = s.to_lowercase();
        MARKERS.iter().any(|m| s.contains(m))
    };
    let exact = |s: &str| EXACT.iter().any(|m| s.trim().to_lowercase() == *m);
    if ax_title.is_some_and(marked) || controls.iter().any(|c| marked(c) || exact(c)) {
        return Privacy::Private;
    }
    let lang = language.to_ascii_lowercase();
    // The markers are only known in these languages, and only a window that was really read
    // (title and controls) can be called normal.
    let known_language = lang.starts_with("de") || lang.starts_with("en");
    if is(MARKING) && known_language && ax_title.is_some_and(|t| !t.trim().is_empty()) && !controls.is_empty() { Privacy::Normal } else { Privacy::Unsure }
}
