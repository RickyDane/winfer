//! The logo a thread shows: that of the model its session runs on right now ([`thread_mark`]).

use super::*;
use crate::code::names::{backend_of, model_name};
use crate::model::Pane;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelBadge {
    /// The `code_pickers::mark` key of the model.
    pub mark: &'static str,
    /// The full name, for tooltips ("Claude Sonnet 5.5").
    pub name: String,
}

/// A model that says something: not empty, nor "whatever the default is".
fn named(model: Option<&str>) -> Option<&str> {
    model.map(str::trim).filter(|m| !m.is_empty() && *m != "default" && *m != "inherit")
}

/// The badge for a pane's model. `current`: what its chat reports running; `chosen`: the model it
/// was set to. None when neither is known, which includes an agent CLI on its own default.
pub fn model_badge(provider: &str, current: Option<&str>, chosen: Option<&str>) -> Option<ModelBadge> {
    let model = named(current).or_else(|| named(chosen))?;
    if provider == "shell" {
        return None;
    }
    // A CLI's own model id ("opus") belongs to that CLI's backend.
    let spec = match backend_of(model) {
        Some(_) => model.to_string(),
        None if provider != "winfer" && backend_of(provider).is_some() => format!("{provider}/{model}"),
        None => model.to_string(),
    };
    // A backend alone names no model.
    if backend_of(&spec).is_some_and(|(id, _)| id == spec) {
        return None;
    }
    let mut name = model_name(&spec, None).replace("Minimax", "MiniMax");
    let mark = spec_mark(&spec, &name)?;
    if mark == "claude" && !name.starts_with("Claude") {
        name = format!("Claude {name}");
    }
    Some(ModelBadge { mark, name })
}

/// The one logo of a thread, agent or sub-thread (a `code_pickers::mark` key). WinferCode shows the
/// maker of the `model` it is running (else that model's backend), and its own mark only while that
/// is unknown. An agent CLI and a shell (`provider`) keep their own, whatever they run.
pub fn thread_mark<'a>(provider: &'a str, model: Option<&str>) -> &'a str {
    if provider != "winfer" {
        return provider;
    }
    winfer_mark(model)
}

/// [`thread_mark`] of a WinferCode agent.
pub fn winfer_mark(model: Option<&str>) -> &'static str {
    named(model).and_then(|m| spec_mark(m, &model_name(m, None))).unwrap_or("winfer")
}

/// [`thread_mark`] of a pane: what its chat reports running, else what it was set to.
pub fn pane_mark(pane: &Pane) -> &str {
    thread_mark(&pane.provider, named(pane.current_model.as_deref()).or(pane.model.as_deref()))
}

/// Who makes the model: by its name first (Antigravity also serves Claude), else by its backend.
/// None: a bare id nothing is known about.
fn spec_mark(spec: &str, name: &str) -> Option<&'static str> {
    let text = format!("{} {name}", spec.rsplit('/').next().unwrap_or(spec)).to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
    Some(if has(&["claude", "opus", "sonnet", "haiku", "fable", "mythos"]) {
        "claude"
    } else if has(&["o1", "o3", "o4", "codex"]) || words.iter().any(|w| w.starts_with("gpt")) {
        "openai"
    } else if has(&["gemini"]) {
        "agy"
    } else if has(&["minimax"]) {
        "minimax"
    } else if has(&["grok"]) {
        "grok"
    } else {
        match backend_of(spec)?.0 {
            "claude" => "claude",
            "codex" | "chatgpt" => "openai",
            id => id,
        }
    })
}

/// Calm theme-derived circular provider disc (dark raised fill + subtle border + thin cutout ring
/// in `ring`) with the provider mark inside — avoids loud solid bright circles in dark & light themes.
pub(in crate::ui) fn calm_disc(c: Colors, mark: &str, ring: Hsla, size: f32) -> Div {
    let inner = div()
        .size(px(size))
        .rounded_full()
        .bg(c.raised)
        .border_1()
        .border_color(c.border)
        .flex()
        .items_center()
        .justify_center()
        .child(crate::ui::code_pickers::mark(c, mark, size * 0.56, 1.0));
    div()
        .size(px(size + 3.0))
        .rounded_full()
        .bg(ring)
        .flex()
        .items_center()
        .justify_center()
        .child(inner)
}

/// Matching calm overflow disc (`"+N"`) for stacks with more than 3 provider discs.
pub(super) fn overflow_disc(c: Colors, extra: usize, ring: Hsla, size: f32) -> Div {
    let inner = div()
        .size(px(size))
        .rounded_full()
        .bg(c.raised)
        .border_1()
        .border_color(c.border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size * 0.43).clamp(8.5, 10.5)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c.muted)
        .child(format!("+{extra}"));
    div()
        .size(px(size + 3.0))
        .rounded_full()
        .bg(ring)
        .flex()
        .items_center()
        .justify_center()
        .child(inner)
}

#[cfg(test)]
mod tests {
    use super::{model_badge, pane_mark, thread_mark};
    use crate::model::Pane;

    fn badge(provider: &str, current: Option<&str>, chosen: Option<&str>) -> Option<(&'static str, String)> {
        model_badge(provider, current, chosen).map(|b| (b.mark, b.name))
    }

    #[test]
    fn models_map_to_their_maker_and_full_name() {
        for (spec, mark, name) in [
            ("claude/sonnet", "claude", "Claude Sonnet 5.5"),
            ("agy/claude-opus-4-6-thinking", "claude", "Claude Opus 4.6"),
            ("codex/gpt-6.1-sol-fast", "openai", "GPT 6.1 Sol"),
            ("agy/gemini-4-neon", "agy", "Gemini 4 Neon"),
            ("local/MiniMax-M4", "minimax", "MiniMax M4"),
            ("local/@openrouter/minimax/minimax-m4", "minimax", "MiniMax M4"),
            ("local/qwen3.8-27b", "local", "Qwen3.8 27b"),
        ] {
            assert_eq!(badge("winfer", Some(spec), None), Some((mark, name.to_string())), "{spec}");
        }
    }

    #[test]
    fn the_current_model_wins_and_unknown_or_default_shows_none() {
        assert_eq!(badge("winfer", Some("claude/sonnet"), Some("local/minimax-m4")).unwrap().0, "claude");
        assert_eq!(badge("winfer", Some(""), Some("local/minimax-m4")).unwrap().0, "minimax");
        assert_eq!(badge("claude", None, None), None, "the CLI's default");
        assert_eq!(badge("winfer", None, Some("local")), None);
        assert_eq!(badge("shell", None, Some("opus")), None);
        assert_eq!(badge("claude", None, Some("opus")), Some(("claude", "Claude Opus 5.5".into())));
        assert_eq!(badge("codex", None, Some("gpt-6-luna")).unwrap().0, "openai");
    }

    /// The cases the phone checks too (`mobile/src/ui/mark.test.ts`).
    #[test]
    fn a_thread_shows_its_models_logo_by_the_shared_vectors() {
        let vectors: serde_json::Value = serde_json::from_str(include_str!("../../../../../docs/mobile/test-vectors.json")).unwrap();
        let marks = vectors["marks"].as_array().unwrap();
        assert!(marks.len() > 10);
        for m in marks {
            let (provider, model) = (m["provider"].as_str().unwrap(), m["model"].as_str());
            assert_eq!(thread_mark(provider, model), m["mark"].as_str().unwrap(), "{provider} on {model:?}");
        }
    }

    #[test]
    fn a_panes_logo_follows_its_model_live() {
        let mut pane = Pane { provider: "winfer".into(), ..Default::default() };
        assert_eq!(pane_mark(&pane), "winfer", "nothing known yet");
        pane.model = Some("claude/haiku".into());
        assert_eq!(pane_mark(&pane), "claude");
        // The chat reports what it runs: a handoff, the picker or set_task_model.
        pane.current_model = Some("codex/gpt-6.1-sol".into());
        assert_eq!(pane_mark(&pane), "openai");
        pane.current_model = Some("agy/gemini-4-pro".into());
        assert_eq!(pane_mark(&pane), "agy");
        pane.provider = "codex".into();
        assert_eq!(pane_mark(&pane), "codex", "a CLI keeps its own logo");
    }
}
