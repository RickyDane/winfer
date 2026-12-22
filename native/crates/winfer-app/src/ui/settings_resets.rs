//! Which settings can be reset, and whether each differs from its default. Rows show a mark and
//! a reset button for their entry, the menu dots pages that have changes, and "Reset page"
//! resets them all. The Tauri app has the same list (`src/features/settings/resets.ts`).

use crate::model::{AppState, BROWSER_SETTINGS_GROUP, DEFAULT_ACCENT, DEFAULT_BROWSER_QUALITY, DEFAULT_ICON_SET, DEFAULT_TERMINAL_FONT_SIZE};
use serde_json::{Value, json};

pub struct Reset {
    pub id: &'static str,
    /// The settings page it's on.
    pub page: &'static str,
    pub label: &'static str,
    pub changed: fn(&AppState) -> bool,
    pub reset: fn(&mut AppState),
}

const DEFAULT_PROGRESS_INTERVAL: u64 = 60;

fn rest_get<'a>(s: &'a AppState, group: &str, key: &str) -> Option<&'a Value> {
    s.rest.get(group).and_then(|g| g.get(key))
}

fn rest_set(s: &mut AppState, group: &str, key: &str, value: Value) {
    let entry = s.rest.entry(group.to_string()).or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    entry[key] = value;
}

pub const RESETS: &[Reset] = &[
    Reset { id: "terminal.size", page: "general", label: "Text size", changed: |s| s.terminal_font_size != DEFAULT_TERMINAL_FONT_SIZE, reset: |s| s.set_terminal_font_size(DEFAULT_TERMINAL_FONT_SIZE) },
    Reset { id: "editor", page: "general", label: "Code editor", changed: |s| s.editor.is_some(), reset: |s| s.editor = None },
    Reset { id: "shortcuts", page: "general", label: "Keyboard shortcuts", changed: |s| !s.shortcuts.is_empty(), reset: |s| s.shortcuts.clear() },
    Reset {
        id: "theme",
        page: "theme",
        label: "Light or dark",
        changed: |s| s.theme != "dark" || s.theme_mode != "manual" || s.theme_picks.get("light").is_some() || s.theme_picks.get("dark").is_some_and(|p| p != "dark"),
        reset: |s| {
            s.theme = "dark".into();
            s.theme_mode = "manual".into();
            s.theme_picks.clear();
        },
    },
    Reset { id: "accent", page: "theme", label: "Accent colour", changed: |s| s.accent != DEFAULT_ACCENT, reset: |s| s.accent = DEFAULT_ACCENT.into() },
    Reset { id: "iconSet", page: "theme", label: "Icons", changed: |s| s.icon_set != DEFAULT_ICON_SET, reset: |s| s.icon_set = DEFAULT_ICON_SET.into() },
    Reset { id: "usageRing.style", page: "theme", label: "Usage ring", changed: |s| rest_get(s, "usageRing", "style").is_some_and(|v| v != "double"), reset: |s| rest_set(s, "usageRing", "style", json!("double")) },
    Reset { id: "usageRing.size", page: "theme", label: "Ring size", changed: |s| rest_get(s, "usageRing", "size").is_some_and(|v| v != 26), reset: |s| rest_set(s, "usageRing", "size", json!(26)) },
    Reset { id: "usageRing.used", page: "theme", label: "Ring fill", changed: |s| rest_get(s, "usageRing", "used") == Some(&Value::Bool(true)), reset: |s| rest_set(s, "usageRing", "used", Value::Bool(false)) },
    Reset { id: "themeAccent", page: "theme", label: "Keep each theme's own accent", changed: |s| !s.theme_accent, reset: |s| s.theme_accent = true },
    Reset { id: "agents.default", page: "agents", label: "Default agent", changed: |s| s.default_provider.as_deref().is_some_and(|p| p != "winfer"), reset: |s| s.default_provider = None },
    Reset { id: "agents.models", page: "agents", label: "Models", changed: |s| !s.agent_models.is_empty(), reset: |s| s.agent_models.clear() },
    Reset { id: "agents.autoApprove", page: "agents", label: "Auto-approve", changed: |s| !s.auto_approve.is_empty(), reset: |s| s.auto_approve.clear() },
    Reset { id: "agents.prompt", page: "agents", label: "System prompt", changed: |s| s.system_prompt.is_some(), reset: |s| s.system_prompt = None },
    Reset { id: "agents.tools", page: "agents", label: "Optional tools", changed: |s| !s.enabled_tools.is_empty(), reset: |s| s.enabled_tools.clear() },
    Reset { id: "worktrees.autoClean", page: "agents", label: "Auto-clean merged worktrees", changed: |s| rest_get(s, "worktrees", "autoClean") == Some(&Value::Bool(false)), reset: |s| rest_set(s, "worktrees", "autoClean", Value::Bool(true)) },
    Reset { id: "review.tests", page: "agents", label: "Run tests when an agent finishes", changed: |s| rest_get(s, "review", "autoTests") == Some(&Value::Bool(true)), reset: |s| rest_set(s, "review", "autoTests", Value::Bool(false)) },
    Reset { id: "review.screenshots", page: "agents", label: "Screenshot the dev server", changed: |s| rest_get(s, "review", "screenshots") == Some(&Value::Bool(false)), reset: |s| rest_set(s, "review", "screenshots", Value::Bool(true)) },
    Reset { id: "progress.enabled", page: "agents", label: "Estimate how far working agents are", changed: |s| rest_get(s, "progress", "enabled") == Some(&Value::Bool(true)), reset: |s| rest_set(s, "progress", "enabled", Value::Bool(false)) },
    Reset {
        id: "progress.interval",
        page: "agents",
        label: "Check every",
        changed: |s| rest_get(s, "progress", "intervalSec").and_then(Value::as_u64).is_some_and(|n| n != DEFAULT_PROGRESS_INTERVAL),
        reset: |s| rest_set(s, "progress", "intervalSec", json!(DEFAULT_PROGRESS_INTERVAL)),
    },
    Reset { id: "voice.endPause", page: "voice", label: "Pause before sending", changed: |s| rest_get(s, "voice", "endPause").is_some_and(|v| !v.is_null()), reset: |s| rest_set(s, "voice", "endPause", Value::Null) },
    Reset { id: "voice.spokenUpdates", page: "voice", label: "Spoken updates", changed: |s| rest_get(s, "voice", "spokenUpdates") == Some(&Value::Bool(true)), reset: |s| rest_set(s, "voice", "spokenUpdates", Value::Bool(false)) },
    Reset { id: "voice.tts", page: "voice", label: "Voice engine", changed: |s| rest_get(s, "voice", "tts").and_then(Value::as_str) == Some("local"), reset: |s| rest_set(s, "voice", "tts", Value::Null) },
    Reset { id: "voice.fishVoice", page: "voice", label: "Fish Audio voice", changed: |s| rest_get(s, "voice", "fishVoice").is_some_and(|v| !v.is_null()), reset: |s| rest_set(s, "voice", "fishVoice", Value::Null) },
    Reset { id: "voice.fishVoiceEn", page: "voice", label: "English voice", changed: |s| rest_get(s, "voice", "fishVoiceEn").is_some_and(|v| !v.is_null()), reset: |s| rest_set(s, "voice", "fishVoiceEn", Value::Null) },
    Reset { id: "voice.fishVoiceDe", page: "voice", label: "German voice", changed: |s| rest_get(s, "voice", "fishVoiceDe").is_some_and(|v| !v.is_null()), reset: |s| rest_set(s, "voice", "fishVoiceDe", Value::Null) },
    Reset { id: "voice.language", page: "voice", label: "Speech language", changed: |s| rest_get(s, "voice", "language").and_then(Value::as_str).is_some_and(|l| crate::dictation::language(l) != crate::dictation::AUTO), reset: |s| rest_set(s, "voice", "language", Value::Null) },
    Reset { id: "voice.fishModel", page: "voice", label: "Fish Audio model", changed: |s| rest_get(s, "voice", "fishModel").is_some_and(|v| !v.is_null()), reset: |s| rest_set(s, "voice", "fishModel", Value::Null) },
    Reset { id: "voice.stt", page: "voice", label: "Speech to text", changed: |s| rest_get(s, "voice", "stt").is_some_and(|v| !v.is_null()), reset: |s| rest_set(s, "voice", "stt", Value::Null) },
    Reset {
        id: "voice.listening",
        page: "voice",
        label: "Listening",
        changed: |s| crate::listen::Prefs::read(s.rest.get(crate::listen::GROUP)).mode(rest_get(s, "voice", "wakeWord") == Some(&Value::Bool(true)), true) != crate::listen::Mode::Push,
        reset: |s| {
            rest_set(s, crate::listen::GROUP, "mode", json!("push"));
            rest_set(s, "voice", "wakeWord", Value::Bool(false));
        },
    },
    Reset {
        id: "sidebar.grouping",
        page: "theme",
        label: "Group threads by",
        changed: |s| crate::model::ThreadGrouping::read(s) != crate::model::ThreadGrouping::Lifecycle,
        reset: |s| crate::model::ThreadGrouping::Lifecycle.write(s),
    },
    Reset {
        id: "sidebar.threadDensity",
        page: "theme",
        label: "Thread rows",
        changed: |s| crate::model::ThreadDensity::read(s) != crate::model::ThreadDensity::Comfortable,
        reset: |s| crate::model::ThreadDensity::Comfortable.write(s),
    },
    Reset {
        id: "sidebar.subThreadsAsPanes",
        page: "theme",
        label: "Open sub-agents as panes",
        changed: |s| s.open_sub_threads_as_panes(),
        reset: |s| s.set_open_sub_threads_as_panes(false),
    },
    Reset { id: "sidebar.autoSettle", page: "general", label: "Settle idle threads", changed: |s| !s.auto_settle, reset: |s| s.auto_settle = true },
    Reset { id: "sidebar.autoSettleHours", page: "general", label: "Settle after", changed: |s| s.auto_settle_hours != winfer_core::settle::DEFAULT_HOURS, reset: |s| s.auto_settle_hours = winfer_core::settle::DEFAULT_HOURS },
    Reset { id: "usage.cost", page: "usage", label: "Show task cost on panes", changed: |s| s.show_pane_cost, reset: |s| s.show_pane_cost = false },
    Reset { id: "plugins.icons", page: "plugins", label: "Hide names on plugin tabs", changed: |s| s.page_tab_icons_only, reset: |s| s.page_tab_icons_only = false },
    Reset { id: "browser.maxFps", page: "browser", label: "Frame rate", changed: |s| s.browser_settings().max_fps != 0, reset: |s| rest_set(s, BROWSER_SETTINGS_GROUP, "maxFps", json!(0)) },
    Reset { id: "browser.quality", page: "browser", label: "Image quality", changed: |s| s.browser_settings().quality != DEFAULT_BROWSER_QUALITY, reset: |s| rest_set(s, BROWSER_SETTINGS_GROUP, "quality", json!(DEFAULT_BROWSER_QUALITY)) },
    Reset { id: "browser.scale", page: "browser", label: "Resolution", changed: |s| s.browser_settings().scale != 0.0, reset: |s| rest_set(s, BROWSER_SETTINGS_GROUP, "scale", json!(0.0)) },
    Reset { id: "browser.remoteQuality", page: "browser", label: "Remote quality", changed: |s| s.browser_settings().remote_quality.is_some(), reset: |s| rest_set(s, BROWSER_SETTINGS_GROUP, "remoteQuality", Value::Null) },
    Reset { id: "browser.hardwareAcceleration", page: "browser", label: "Hardware acceleration", changed: |s| !s.browser_settings().hardware_acceleration, reset: |s| rest_set(s, BROWSER_SETTINGS_GROUP, "hardwareAcceleration", Value::Bool(true)) },
];

pub fn find(id: &str) -> Option<&'static Reset> {
    RESETS.iter().find(|r| r.id == id)
}

/// The entries on `page` that differ from their defaults.
pub fn changed_on(s: &AppState, page: &str) -> Vec<&'static Reset> {
    RESETS.iter().filter(|r| r.page == page && (r.changed)(s)).collect()
}

/// Resets every changed setting on `page`; returns how many.
pub fn reset_page(s: &mut AppState, page: &str) -> usize {
    let entries = changed_on(s, page);
    for r in &entries {
        (r.reset)(s);
    }
    entries.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_pages_known() {
        let mut ids: Vec<&str> = RESETS.iter().map(|r| r.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), RESETS.len());
        for r in RESETS {
            assert!(["general", "theme", "browser", "agents", "voice", "usage", "plugins"].contains(&r.page), "{}", r.id);
        }
    }

    #[test]
    fn a_fresh_state_has_nothing_changed() {
        let s = AppState::new();
        for r in RESETS {
            assert!(!(r.changed)(&s), "{} counts as changed by default", r.id);
        }
    }

    #[test]
    fn reset_page_puts_changed_settings_back_and_leaves_other_pages() {
        let mut s = AppState::new();
        s.default_provider = Some("codex".into());
        s.agent_models.insert("claude".into(), "opus".into());
        rest_set(&mut s, "review", "autoTests", Value::Bool(true));
        rest_set(&mut s, "progress", "intervalSec", json!(300));
        s.show_pane_cost = true;
        assert_eq!(changed_on(&s, "agents").len(), 4);
        assert_eq!(reset_page(&mut s, "agents"), 4);
        assert!(s.default_provider.is_none() && s.agent_models.is_empty());
        assert_eq!(rest_get(&s, "review", "autoTests"), Some(&Value::Bool(false)));
        assert!(s.show_pane_cost);
        assert!(changed_on(&s, "agents").is_empty());
    }

    #[test]
    fn the_default_interval_is_not_a_change() {
        let mut s = AppState::new();
        rest_set(&mut s, "progress", "intervalSec", json!(60));
        assert!(!(find("progress.interval").unwrap().changed)(&s));
    }

    #[test]
    fn theme_reset_clears_picks_and_system_mode() {
        let mut s = AppState::new();
        s.theme_mode = "system".into();
        s.pick_theme("github-light", false);
        assert_eq!(s.theme, "github-light");
        assert!((find("theme").unwrap().changed)(&s));
        reset_page(&mut s, "theme");
        assert_eq!((s.theme.as_str(), s.theme_mode.as_str(), s.theme_picks.len()), ("dark", "manual", 0));
    }

    #[test]
    fn following_the_system_uses_the_pick_for_its_mode() {
        let mut s = AppState::new();
        s.theme_mode = "system".into();
        s.pick_theme("github-dark", true);
        s.pick_theme("github-light", true); // a light pick while the system is dark leaves the theme alone
        assert_eq!(s.theme, "github-dark");
        assert_eq!(s.theme_for_system(true), "github-dark");
        assert_eq!(s.theme_for_system(false), "github-light");
        assert_eq!(AppState::new().theme_for_system(false), crate::theme::theme_by_id("dark").pair);
    }

    #[test]
    fn browser_resets_restore_defaults() {
        let mut s = AppState::new();
        rest_set(&mut s, BROWSER_SETTINGS_GROUP, "maxFps", json!(30));
        rest_set(&mut s, BROWSER_SETTINGS_GROUP, "quality", json!(60));
        rest_set(&mut s, BROWSER_SETTINGS_GROUP, "scale", json!(1.0));
        rest_set(&mut s, BROWSER_SETTINGS_GROUP, "remoteQuality", json!(45));
        rest_set(&mut s, BROWSER_SETTINGS_GROUP, "hardwareAcceleration", Value::Bool(false));
        assert_eq!(changed_on(&s, "browser").len(), 5);
        assert_eq!(reset_page(&mut s, "browser"), 5);
        assert!(changed_on(&s, "browser").is_empty());
        assert_eq!(s.browser_settings(), crate::model::BrowserSettings::default());
    }

    #[test]
    fn sidebar_grouping_reset_uses_lifecycle_and_handles_legacy_values() {
        let mut s = AppState::new();
        let reset = find("sidebar.grouping").unwrap();
        assert!(!(reset.changed)(&s));
        // Legacy "agents" and "tasks" values map cleanly to Lifecycle default.
        rest_set(&mut s, crate::model::SIDEBAR_GROUP, "grouping", json!("agents"));
        assert!(!(reset.changed)(&s));
        crate::model::ThreadGrouping::Workspace.write(&mut s);
        assert!((reset.changed)(&s));
        (reset.reset)(&mut s);
        assert_eq!(crate::model::ThreadGrouping::read(&s), crate::model::ThreadGrouping::Lifecycle);
        assert!(!(reset.changed)(&s));
    }
}
