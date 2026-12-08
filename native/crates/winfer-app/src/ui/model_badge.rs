//! The badge on a sidebar agent tile: the logo of the model the session runs on right now.

use super::*;
use crate::code::names::{backend_of, model_name};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Claude,
    OpenAi,
    Gemini,
    MiniMax,
    Grok,
    Muse,
    Cursor,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelBadge {
    pub family: Family,
    /// The full name, for tooltips ("Claude Sonnet 5.5").
    pub name: String,
}

/// The badge for a pane's model. `current`: what its chat reports running; `chosen`: the model it
/// was set to. None when neither is known, which includes an agent CLI on its own default.
pub fn model_badge(provider: &str, current: Option<&str>, chosen: Option<&str>) -> Option<ModelBadge> {
    let model = [current, chosen].into_iter().flatten().map(str::trim).find(|m| !m.is_empty() && *m != "default")?;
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
    let family = family(&spec, &name);
    if family == Family::Claude && !name.starts_with("Claude") {
        name = format!("Claude {name}");
    }
    Some(ModelBadge { family, name })
}

/// Who makes the model: by its name first (Antigravity also serves Claude), else by its backend.
fn family(spec: &str, name: &str) -> Family {
    let text = format!("{} {name}", spec.rsplit('/').next().unwrap_or(spec)).to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if has(&["claude", "opus", "sonnet", "haiku", "fable", "mythos"]) {
        Family::Claude
    } else if has(&["o1", "o3", "o4", "codex"]) || words.iter().any(|w| w.starts_with("gpt")) {
        Family::OpenAi
    } else if has(&["gemini"]) {
        Family::Gemini
    } else if has(&["minimax"]) {
        Family::MiniMax
    } else if has(&["grok"]) {
        Family::Grok
    } else {
        match backend_of(spec).map(|(id, _)| id) {
            Some("claude") => Family::Claude,
            Some("codex" | "chatgpt") => Family::OpenAi,
            Some("agy") => Family::Gemini,
            Some("muse") => Family::Muse,
            Some("cursor") => Family::Cursor,
            _ => Family::Other,
        }
    }
}

/// The logo (`providers/<file>.svg`) and its colour for an agent ("claude", "Claude Code") and its
/// model; None when neither names a maker we have a logo for.
pub(in crate::ui) fn mark(c: Colors, provider: Option<&str>, model: Option<&str>) -> Option<(Hsla, &'static str)> {
    let provider = provider.map(|p| p.to_lowercase());
    let name = provider.as_deref().unwrap_or("");
    let of_agent = [("claude", Family::Claude), ("codex", Family::OpenAi), ("gemini", Family::Gemini), ("antigravity", Family::Gemini), ("agy", Family::Gemini), ("grok", Family::Grok), ("cursor", Family::Cursor)]
        .into_iter().find(|(id, _)| name.starts_with(id)).map(|(_, f)| f);
    let family = model.and_then(|m| model_badge(name, None, Some(m))).map(|b| b.family).filter(|f| *f != Family::Other).or(of_agent)?;
    let (hex, mono) = (crate::theme::hex, c.fg);
    Some(match family {
        Family::Claude => (hex(crate::theme::brand::CLAUDE), "claude"),
        Family::OpenAi => (mono, "openai"),
        Family::Gemini => (hex(crate::theme::brand::GEMINI), "agy"),
        Family::Grok => (mono, "grok"),
        Family::Muse => (hex(crate::theme::brand::MUSE), "muse"),
        Family::Cursor => (hex(crate::theme::brand::CURSOR), "cursor"),
        Family::MiniMax | Family::Other => return None,
    })
}

/// The 15px disc in the model maker's colour, ringed by `ring` (what the row sits on).
pub(super) fn disc(c: Colors, family: Family, ring: Hsla) -> Div {
    sized_disc(c, family, ring, 15.0)
}

/// [`disc`] at another size: `size` across, inside a 2px ring.
pub(super) fn sized_disc(c: Colors, family: Family, ring: Hsla, size: f32) -> Div {
    let hex = crate::theme::hex;
    let dark = c.ink;
    let (fill, file) = match family {
        Family::Claude => (hex(crate::theme::brand::CLAUDE), Some("claude")),
        // Near-white would vanish on a light sidebar: inverted there.
        Family::OpenAi => (c.fg, Some("openai")),
        Family::Gemini => (hex(crate::theme::brand::GEMINI), Some("agy")),
        Family::MiniMax => (hex(crate::theme::brand::MINIMAX), None),
        Family::Grok => (c.fg, Some("grok")),
        Family::Muse => (hex(crate::theme::brand::MUSE), Some("muse")),
        Family::Cursor => (hex(crate::theme::brand::CURSOR), Some("cursor")),
        Family::Other => (hex(crate::theme::brand::LOCAL), Some("local")),
    };
    let glyph = if c.light && matches!(family, Family::OpenAi | Family::Grok) { gpui_kit::white() } else { dark };
    let inner = div().size(px(size)).rounded_full().bg(fill).flex().items_center().justify_center();
    let inner = match file {
        Some(f) => inner.child(svg().path(SharedString::from(format!("providers/{f}.svg"))).size(px(size * 0.6)).flex_shrink_0().text_color(glyph)),
        None => inner.text_size(px(size * 0.63)).line_height(px(size * 0.73)).font_weight(FontWeight::EXTRA_BOLD).text_color(glyph).child("M"),
    };
    div().size(px(size + 4.0)).rounded_full().bg(ring).flex().items_center().justify_center().child(inner)
}

/// Calm theme-derived circular provider disc (dark raised fill + subtle border + thin cutout ring
/// in `ring`) with the provider mark inside — avoids loud solid bright circles in dark & light themes.
pub(in crate::ui) fn calm_disc(c: Colors, family: Family, ring: Hsla, size: f32) -> Div {
    let hex = crate::theme::hex;
    let mono = c.fg;
    let (glyph_color, file) = match family {
        Family::Claude => (hex(crate::theme::brand::CLAUDE), Some("claude")),
        Family::OpenAi => (mono, Some("openai")),
        Family::Gemini => (hex(crate::theme::brand::GEMINI), Some("agy")),
        Family::MiniMax => (c.muted, None),
        Family::Grok => (mono, Some("grok")),
        Family::Muse => (hex(crate::theme::brand::MUSE), Some("muse")),
        Family::Cursor => (hex(crate::theme::brand::CURSOR), Some("cursor")),
        Family::Other => (c.muted, Some("local")),
    };
    let inner = div()
        .size(px(size))
        .rounded_full()
        .bg(c.raised)
        .border_1()
        .border_color(c.border)
        .flex()
        .items_center()
        .justify_center();
    let inner = match file {
        Some(f) => inner.child(svg().path(SharedString::from(format!("providers/{f}.svg"))).size(px(size * 0.56)).flex_shrink_0().text_color(glyph_color)),
        None => inner.text_size(px(size * 0.52)).line_height(px(size * 0.62)).font_weight(FontWeight::BOLD).text_color(glyph_color).child("M"),
    };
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
    use super::{Family, model_badge};

    fn badge(provider: &str, current: Option<&str>, chosen: Option<&str>) -> Option<(Family, String)> {
        model_badge(provider, current, chosen).map(|b| (b.family, b.name))
    }

    #[test]
    fn models_map_to_their_maker_and_full_name() {
        for (spec, family, name) in [
            ("claude/sonnet", Family::Claude, "Claude Sonnet 5.5"),
            ("agy/claude-opus-4-6-thinking", Family::Claude, "Claude Opus 4.6"),
            ("codex/gpt-6.1-sol-fast", Family::OpenAi, "GPT 6.1 Sol"),
            ("agy/gemini-4-neon", Family::Gemini, "Gemini 4 Neon"),
            ("local/MiniMax-M4", Family::MiniMax, "MiniMax M4"),
            ("local/@openrouter/minimax/minimax-m4", Family::MiniMax, "MiniMax M4"),
            ("local/qwen3.8-27b", Family::Other, "Qwen3.8 27b"),
        ] {
            assert_eq!(badge("winfer", Some(spec), None), Some((family, name.to_string())), "{spec}");
        }
    }

    #[test]
    fn the_current_model_wins_and_unknown_or_default_shows_none() {
        assert_eq!(badge("winfer", Some("claude/sonnet"), Some("local/minimax-m4")).unwrap().0, Family::Claude);
        assert_eq!(badge("winfer", Some(""), Some("local/minimax-m4")).unwrap().0, Family::MiniMax);
        assert_eq!(badge("claude", None, None), None, "the CLI's default");
        assert_eq!(badge("winfer", None, Some("local")), None);
        assert_eq!(badge("shell", None, Some("opus")), None);
        assert_eq!(badge("claude", None, Some("opus")), Some((Family::Claude, "Claude Opus 5.5".into())));
        assert_eq!(badge("codex", None, Some("gpt-6-luna")).unwrap().0, Family::OpenAi);
    }
}
