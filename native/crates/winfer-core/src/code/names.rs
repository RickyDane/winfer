//! Model names as the pane headers show them (port of `features/code/names.ts` and `lib/modelName.ts`).

#[cfg(not(test))]
use parking_lot::Mutex;
use std::collections::HashMap;
#[cfg(not(test))]
use std::sync::LazyLock;

/// winfer code's backends: their spec prefix and name (see `harness::backend::Kind`).
pub const BACKENDS: [(&str, &str); 10] = [
    ("chatgpt", "ChatGPT"),
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("agy", "Antigravity"),
    ("grok", "Grok Build"),
    ("cursor", "Cursor"),
    ("opencode", "OpenCode"),
    ("pi", "Pi"),
    ("muse", "Muse Code"),
    ("local", "Custom / local API"),
];

/// The backend a spec runs on (`opencode/anthropic/claude-sonnet` → opencode).
pub fn backend_of(spec: &str) -> Option<(&'static str, &'static str)> {
    BACKENDS.into_iter().find(|(id, _)| spec.starts_with(&format!("{id}/")) || spec == *id)
}

/// A `backend/model` spec, as opposed to a model id that contains a slash.
pub fn is_spec(s: &str) -> bool {
    backend_of(s).is_some()
}

/// Whether a model spec belongs to a backend that supports Ultracode (Claude Code, Codex, or Antigravity).
pub fn supports_ultracode(spec: &str) -> bool {
    matches!(backend_of(spec).map(|(id, _)| id), Some("claude" | "codex" | "agy"))
}

fn tail(spec: &str) -> &str {
    if backend_of(spec).is_some() { spec.split_once('/').map_or(spec, |(_, t)| t) } else { spec }
}

#[cfg(not(test))]
static RESOLVED: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// What aliases resolved to. Per thread in tests, which run in parallel and resolve differently.
fn resolved<R>(f: impl FnOnce(&mut HashMap<String, String>) -> R) -> R {
    #[cfg(not(test))]
    return f(&mut RESOLVED.lock());
    #[cfg(test)]
    {
        thread_local! { static LOCAL: std::cell::RefCell<HashMap<String, String>> = Default::default(); }
        LOCAL.with(|m| f(&mut m.borrow_mut()))
    }
}

/// Remembers what an alias (claude/opus) resolved to, so the picker shows versions for every one seen.
pub fn remember_resolved(spec: &str, actual: &str) {
    if actual.is_empty() || actual == tail(spec) {
        return;
    }
    resolved(|m| m.insert(spec.to_string(), actual.to_string()));
}

fn alias(spec: &str) -> Option<&'static str> {
    Some(match spec {
        "claude/fable" => "claude-fable-5-1",
        "claude/opus" => "claude-opus-5-5",
        "claude/sonnet" => "claude-sonnet-5-5",
        "claude/haiku" => "claude-haiku-5-5",
        _ => return None,
    })
}

/// `claude/opus` (resolved to claude-opus-5-5) → "Opus 5.5"; `codex/gpt-6.1-sol-fast` → "GPT 6.1 Sol".
pub fn model_name(spec: &str, actual: Option<&str>) -> String {
    if let Some(a) = actual.filter(|a| !a.is_empty()) {
        return display_model_name(a);
    }
    if let Some(r) = resolved(|m| m.get(spec).cloned()) {
        return display_model_name(&r);
    }
    display_model_name(alias(spec).unwrap_or_else(|| tail(spec)))
}

const SUFFIXES: [&str; 10] = ["fast", "minimal", "low", "medium", "high", "xhigh", "max", "latest", "preview", "thinking"];

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn dotted(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(all_digits)
}

/// Human-friendly model name: drops the provider and speed/effort/date suffixes.
pub fn display_model_name(model: &str) -> String {
    let base = model.rsplit('/').next().unwrap_or(model);
    let mut stripped = String::new();
    let mut depth = 0;
    for ch in base.chars() {
        match ch {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            c if depth == 0 => stripped.push(c),
            _ => {}
        }
    }
    let mut tokens: Vec<String> = stripped.split(|c: char| c == '-' || c == '_' || c.is_whitespace()).filter(|t| !t.is_empty()).map(String::from).collect();
    while tokens.len() > 1 {
        let last = tokens[tokens.len() - 1].to_lowercase();
        if SUFFIXES.contains(&last.as_str()) || (last.len() >= 6 && all_digits(&last)) {
            tokens.pop();
        } else {
            break;
        }
    }
    let starts_digit = |t: &String| t.chars().next().is_some_and(|c| c.is_ascii_digit());
    if tokens.first().is_some_and(|t| t.eq_ignore_ascii_case("claude")) && tokens.iter().skip(1).any(|t| !starts_digit(t)) {
        tokens.remove(0);
        if let Some(name) = tokens.iter().position(|t| !starts_digit(t)) {
            if name > 0 {
                let t = tokens.remove(name);
                tokens.insert(0, t);
            }
        }
    }
    let mut words: Vec<String> = Vec::new();
    for t in tokens {
        let numeric = all_digits(&t);
        if numeric && words.last().is_some_and(|p| dotted(p)) {
            let last = words.last_mut().unwrap();
            last.push('.');
            last.push_str(&t);
        } else if matches!(t.to_lowercase().as_str(), "gpt" | "glm") {
            words.push(t.to_uppercase());
        } else {
            let mut cs = t.chars();
            let first = cs.next().unwrap();
            let o_version = first == 'o' && cs.clone().next().is_some_and(|c| c.is_ascii_digit());
            if first.is_ascii_lowercase() && !o_version {
                words.push(first.to_ascii_uppercase().to_string() + cs.as_str());
            } else {
                words.push(t);
            }
        }
    }
    if words.is_empty() { model.to_string() } else { words.join(" ") }
}

const FAST: &str = "-fast";

/// A backend's fast-tier twin of a model (`codex/gpt-6.1-sol-fast`).
pub fn is_fast(spec: &str) -> bool {
    spec.ends_with(FAST) && tail(spec) != FAST
}

pub fn base_spec(spec: &str) -> String {
    if is_fast(spec) { spec[..spec.len() - FAST.len()].to_string() } else { spec.to_string() }
}

/// The context window of a Codex model whose size is known. It wins over the size the backend
/// reports, which falls back to a default (272k) for models it doesn't know.
pub fn context_window(spec: &str) -> Option<u64> {
    if backend_of(spec)?.0 != "codex" {
        return None;
    }
    match tail(&base_spec(spec)) {
        "gpt-6.2-sol" => Some(475_000),
        "gpt-6.2-astra" => Some(258_400),
        _ => None,
    }
}

/// The fast twin's spec whether or not the backend lists it (Codex maps any `-fast` model to its
/// fast service tier), for the backends that have one.
pub fn fast_twin(spec: &str) -> Option<String> {
    spec.starts_with("codex/").then(|| format!("{}{FAST}", base_spec(spec)))
}

/// The spec of a model's fast twin, when the backend lists one.
pub fn fast_spec(spec: &str, models: &[super::protocol::ModelInfo]) -> Option<String> {
    let f = format!("{}{FAST}", base_spec(spec));
    models.iter().any(|m| m.spec == f).then_some(f)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelTier {
    Fast,
    Balanced,
    Frontier,
}

fn has_word(text: &str, words: &[&str]) -> bool {
    text.split(|c: char| !c.is_alphanumeric()).any(|w| words.contains(&w))
}

const FAST_WORDS: [&str; 10] = ["haiku", "mini", "nano", "flash", "lite", "small", "spark", "instant", "fast", "fastest"];
const FRONTIER_WORDS: [&str; 11] = ["fable", "mythos", "opus", "pro", "max", "ultra", "frontier", "flagship", "complex", "deep", "hardest"];

/// What a model is for, from its name and the backend's description of it.
pub fn model_tier(spec: &str, detail: &str) -> ModelTier {
    let base = base_spec(spec);
    let name = base.split('/').skip(1).collect::<Vec<_>>().join(" ").to_lowercase();
    let d = detail.to_lowercase();
    if has_word(&name, &FAST_WORDS) || has_word(&name, &["cheap"]) {
        return ModelTier::Fast;
    }
    if has_word(&name, &FRONTIER_WORDS) || name.contains("most capable") {
        return ModelTier::Frontier;
    }
    if has_word(&d, &FAST_WORDS) || has_word(&d, &["cheap"]) {
        return ModelTier::Fast;
    }
    if has_word(&d, &FRONTIER_WORDS) || d.contains("most capable") {
        return ModelTier::Frontier;
    }
    ModelTier::Balanced
}


/// Reasoning efforts, lowest first.
pub const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// Matches a model spec in `models`, also falling back to stripping any legacy trailing effort
/// suffix (`agy/gemini-4-neon-xhigh` → `agy/gemini-4-neon`).
pub fn match_model<'a>(models: &'a [crate::code::protocol::ModelInfo], spec: &str) -> Option<&'a crate::code::protocol::ModelInfo> {
    let target = base_spec(spec);
    models.iter().find(|i| base_spec(&i.spec) == target).or_else(|| {
        let stripped = ["-minimal", "-low", "-medium", "-high", "-xhigh", "-extra-high", "-max"]
            .iter()
            .find_map(|s| target.strip_suffix(s))?;
        models.iter().find(|i| base_spec(&i.spec) == stripped)
    })
}

/// What a model name someone said ("haiku", "claude haiku", "gemini neon") points at among
/// `(spec or id, label)` options; indexes into them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelPick {
    Found(usize),
    Ambiguous(Vec<usize>),
    Unknown,
}

/// Lowercase alphanumeric words ("gpt-6.1-sol" → gpt 6 1 sol).
fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Words people add around a model's name.
const FILLER: [&str; 6] = ["model", "the", "a", "to", "use", "on"];

/// The backend that makes a model family: Claude's models on claude, GPT on codex, Gemini on agy.
fn native_backend(tail: &[String]) -> Option<&'static str> {
    let has = |list: &[&str]| tail.iter().any(|w| list.contains(&w.as_str()));
    if has(&["claude", "opus", "sonnet", "haiku", "fable", "mythos"]) {
        Some("claude")
    } else if has(&["gpt", "o3", "o4", "codex"]) || tail.first().is_some_and(|w| w.starts_with("gpt")) {
        Some("codex")
    } else if has(&["gemini"]) {
        Some("agy")
    } else {
        None
    }
}

fn numbers(ws: &[String]) -> Vec<u64> {
    ws.iter().filter_map(|w| w.parse().ok()).collect()
}

/// Finds the model meant by `query`: an exact spec, else an exact label or shown name, else an
/// exact model part of the spec ("haiku" → claude/haiku), else the options having every word said.
/// Among several: a fast twin gives way to its base, a backend's own model to another backend's
/// copy (claude/haiku over agy/claude-haiku-…), the closest name to longer ones, and versions of
/// one model to the newest.
pub fn find_model(options: &[(&str, &str)], query: &str) -> ModelPick {
    let q = query.trim();
    let qw: Vec<String> = words(q).into_iter().filter(|w| !FILLER.contains(&w.as_str())).collect();
    if q.is_empty() || qw.is_empty() {
        return ModelPick::Unknown;
    }
    let shown = |spec: &str| if is_spec(spec) { model_name(spec, None) } else { display_model_name(spec) };
    let pick = |hits: Vec<usize>| if hits.is_empty() { None } else { Some(hits) };
    // 1. The spec itself (or with a legacy effort suffix).
    if let Some(i) = options.iter().position(|(s, _)| s.eq_ignore_ascii_case(q)) {
        return ModelPick::Found(i);
    }
    let infos: Vec<super::protocol::ModelInfo> = options.iter().map(|(s, _)| super::protocol::ModelInfo { spec: s.to_lowercase(), label: String::new(), detail: String::new(), efforts: None }).collect();
    if let Some(m) = match_model(&infos, &q.to_lowercase()) {
        return infos.iter().position(|i| i.spec == m.spec).map_or(ModelPick::Unknown, ModelPick::Found);
    }
    // 2. Its label or the name winfer shows for it.
    let hits = pick((0..options.len()).filter(|&i| words(options[i].1) == qw || words(&shown(options[i].0)) == qw).collect())
        // 3. The model part of the spec.
        .or_else(|| pick((0..options.len()).filter(|&i| words(tail(options[i].0)) == qw).collect()))
        // 4. Every word said is in its spec, label, shown name or backend.
        .or_else(|| {
            pick((0..options.len())
                .filter(|&i| {
                    let (spec, label) = options[i];
                    let mut all = words(spec);
                    all.extend(words(label));
                    all.extend(words(&shown(spec)));
                    if let Some((id, name)) = backend_of(spec) {
                        all.extend(words(id));
                        all.extend(words(name));
                    }
                    qw.iter().all(|w| all.contains(w))
                })
                .collect())
        });
    let Some(mut hits) = hits else { return ModelPick::Unknown };
    if hits.len() > 1 && !qw.iter().any(|w| w == "fast") {
        let bases: Vec<String> = hits.iter().filter(|&&i| !is_fast(options[i].0)).map(|&i| options[i].0.to_string()).collect();
        hits.retain(|&i| !is_fast(options[i].0) || !bases.contains(&base_spec(options[i].0)));
    }
    if hits.len() > 1 {
        let native: Vec<usize> = hits.iter().copied().filter(|&i| native_backend(&words(tail(options[i].0))).is_some_and(|b| backend_of(options[i].0).is_some_and(|(id, _)| id == b))).collect();
        if !native.is_empty() {
            hits = native;
        }
    }
    if hits.len() > 1 {
        // What the model part has beyond the words said: none, then fewest non-numeric ones.
        let extra = |i: usize| -> (usize, usize) {
            let t = words(tail(options[i].0));
            let rest: Vec<&String> = t.iter().filter(|w| !qw.contains(w)).collect();
            (rest.iter().filter(|w| w.parse::<u64>().is_err()).count(), rest.len())
        };
        if hits.iter().any(|&i| extra(i).1 == 0) {
            hits.retain(|&i| extra(i).1 == 0);
        } else {
            let fewest = hits.iter().map(|&i| extra(i).0).min().unwrap_or(0);
            hits.retain(|&i| extra(i).0 == fewest);
        }
    }
    if hits.len() > 1 {
        // Versions of one model (same words but the numbers): the newest.
        let letters = |i: usize| words(tail(options[i].0)).into_iter().filter(|w| w.parse::<u64>().is_err()).collect::<Vec<_>>();
        let first = letters(hits[0]);
        if hits.iter().all(|&i| letters(i) == first) {
            let newest = hits.iter().copied().max_by_key(|&i| numbers(&words(tail(options[i].0)))).unwrap_or(hits[0]);
            hits = vec![newest];
        }
    }
    match hits[..] {
        [one] => ModelPick::Found(one),
        _ => ModelPick::Ambiguous(hits),
    }
}

/// Options as a speakable list: "Haiku 5.5 (claude/haiku), Opus 5.5 (claude/opus), …".
pub fn model_choices(options: &[(&str, &str)], which: Option<&[usize]>, max: usize) -> String {
    let all: Vec<usize> = which.map_or_else(|| (0..options.len()).collect(), <[usize]>::to_vec);
    let name = |i: usize| {
        let (spec, label) = options[i];
        let shown = if !label.is_empty() { label.to_string() } else if is_spec(spec) { model_name(spec, None) } else { display_model_name(spec) };
        if shown.eq_ignore_ascii_case(spec) { spec.to_string() } else { format!("{shown} ({spec})") }
    };
    let mut out: Vec<String> = all.iter().take(max).map(|&i| name(i)).collect();
    if all.len() > max {
        out.push(format!("and {} more", all.len() - max));
    }
    out.join(", ")
}

/// The levels a model offers, "default" first.
pub fn effort_levels(offered: Option<Vec<String>>) -> Vec<String> {
    match offered {
        Some(l) if !l.is_empty() => std::iter::once("default".to_string()).chain(l).collect(),
        Some(_) => vec!["default".to_string()],
        None => std::iter::once("default").chain(EFFORTS).map(String::from).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_context_windows_per_model() {
        assert_eq!(context_window("codex/gpt-6.2-sol"), Some(475_000));
        assert_eq!(context_window("codex/gpt-6.2-sol-fast"), Some(475_000));
        assert_eq!(context_window("codex/gpt-6.2-astra"), Some(258_400));
        assert_eq!(context_window("codex/gpt-6-luna"), None);
        assert_eq!(context_window("claude/gpt-6.2-sol"), None);
    }

    #[test]
    fn friendly_names() {
        assert_eq!(display_model_name("codex/gpt-6.1-sol-fast"), "GPT 6.1 Sol");
        assert_eq!(display_model_name("local/claude-opus-4-6-fast"), "Opus 4.6");
        assert_eq!(display_model_name("local/claude-opus-5-5-fast"), "Opus 5.5");
        assert_eq!(display_model_name("local/claude-opus-5-5-20261001-fast"), "Opus 5.5");
        assert_eq!(display_model_name("local/claude-fable-5-2-fast"), "Fable 5.2");
        assert_eq!(display_model_name("claude-opus-4-7"), "Opus 4.7");
        assert_eq!(display_model_name("claude-3-5-haiku"), "Haiku 3.5");
        assert_eq!(display_model_name("claude-opus-5-5-20261001"), "Opus 5.5");
        assert_eq!(display_model_name("o3-mini"), "o3 Mini");
        assert_eq!(display_model_name("opus[1m]"), "Opus");
    }

    #[test]
    fn specs_and_names() {
        assert!(is_spec("claude/opus"));
        assert!(!is_spec("anthropic/claude-sonnet"));
        assert_eq!(model_name("claude/opus", None), "Opus 5.5");
        assert_eq!(model_name("claude/opus", Some("claude-opus-5-6")), "Opus 5.6");
        assert_eq!(model_name("opencode/anthropic/claude-sonnet-4-5", None), "Sonnet 4.5");
    }

    #[test]
    fn fast_twins_and_tiers() {
        assert!(is_fast("codex/gpt-6.1-sol-fast"));
        assert!(is_fast("local/claude-opus-4-6-fast"));
        assert_eq!(base_spec("codex/gpt-6.1-sol-fast"), "codex/gpt-6.1-sol");
        assert_eq!(base_spec("local/claude-opus-4-6-fast"), "local/claude-opus-4-6");
        let models = vec![
            super::super::protocol::ModelInfo { spec: "local/claude-opus-4-6".into(), label: "claude-opus-4-6".into(), detail: String::new(), efforts: None },
            super::super::protocol::ModelInfo { spec: "local/claude-opus-4-6-fast".into(), label: "claude-opus-4-6 (Fast)".into(), detail: String::new(), efforts: None },
        ];
        assert_eq!(fast_spec("local/claude-opus-4-6", &models).as_deref(), Some("local/claude-opus-4-6-fast"));
        assert_eq!(fast_spec("local/claude-opus-4-6-fast", &models).as_deref(), Some("local/claude-opus-4-6-fast"));
        assert_eq!(fast_twin("codex/gpt-6-luna").as_deref(), Some("codex/gpt-6-luna-fast"));
        assert_eq!(fast_twin("codex/gpt-6-luna-fast").as_deref(), Some("codex/gpt-6-luna-fast"));
        assert_eq!(fast_twin("claude/opus"), None);
        assert_eq!(model_tier("claude/haiku", ""), ModelTier::Fast);
        assert_eq!(model_tier("claude/opus", ""), ModelTier::Frontier);
        assert_eq!(model_tier("local/claude-opus-4-6-fast", "Anthropic · up to 2.5x speed, higher usage"), ModelTier::Frontier);
        assert_eq!(model_tier("local/claude-mythos-5-2-fast", "Anthropic · up to 2.5x speed, higher usage"), ModelTier::Frontier);
        assert_eq!(model_tier("codex/gpt-6.1-sol", "Latest workhorse"), ModelTier::Balanced);
        assert_eq!(model_tier("muse/wonder", "most capable"), ModelTier::Frontier);
    }

    /// WinferCode's model list, as it reports it.
    const CODE: [(&str, &str); 12] = [
        ("claude/fable", "Fable"),
        ("claude/opus", "Opus"),
        ("claude/sonnet", "Sonnet"),
        ("claude/haiku", "Haiku"),
        ("codex/gpt-6.1-sol", "GPT 6.1 Sol"),
        ("codex/gpt-6.1-sol-fast", "GPT 6.1 Sol (fast)"),
        ("codex/gpt-6-luna", "GPT 6 Luna"),
        ("codex/gpt-6-luna-fast", "GPT 6 Luna (fast)"),
        ("agy/gemini-4-neon", "Gemini 4 Neon"),
        ("agy/gemini-3.8-flash", "Gemini 3.8 Flash"),
        ("agy/claude-opus-4-6-thinking", "Claude Opus 4.6 (Thinking)"),
        ("agy/claude-haiku-4-5", "Claude Haiku 4.5"),
    ];

    fn spec_of(options: &[(&str, &str)], query: &str) -> Option<String> {
        match find_model(options, query) {
            ModelPick::Found(i) => Some(options[i].0.to_string()),
            _ => None,
        }
    }

    #[test]
    fn friendly_model_names_find_their_spec() {
        for (said, spec) in [
            ("haiku", "claude/haiku"),
            ("Haiku", "claude/haiku"),
            ("claude haiku", "claude/haiku"),
            ("Claude Haiku", "claude/haiku"),
            ("the haiku model", "claude/haiku"),
            ("opus", "claude/opus"),
            ("Opus 5.5", "claude/opus"),
            ("sonnet", "claude/sonnet"),
            ("gemini neon", "agy/gemini-4-neon"),
            ("Gemini 4 Neon", "agy/gemini-4-neon"),
            ("gpt luna", "codex/gpt-6-luna"),
            ("luna fast", "codex/gpt-6-luna-fast"),
            ("gpt 6.1 sol", "codex/gpt-6.1-sol"),
            ("claude/haiku", "claude/haiku"),
            ("CLAUDE/OPUS", "claude/opus"),
            ("agy/gemini-4-neon-xhigh", "agy/gemini-4-neon"),
            ("gemini flash", "agy/gemini-3.8-flash"),
            ("antigravity opus", "agy/claude-opus-4-6-thinking"),
        ] {
            assert_eq!(spec_of(&CODE, said).as_deref(), Some(spec), "{said}");
        }
    }

    #[test]
    fn unknown_and_ambiguous_names_say_so() {
        assert_eq!(find_model(&CODE, "haiku-99"), ModelPick::Unknown);
        assert_eq!(find_model(&CODE, "llama"), ModelPick::Unknown);
        assert_eq!(find_model(&CODE, "  "), ModelPick::Unknown);
        assert_eq!(find_model(&[], "haiku"), ModelPick::Unknown);
        // "claude" alone is any of four.
        let ModelPick::Ambiguous(list) = find_model(&CODE, "claude") else { panic!("claude should be ambiguous") };
        assert_eq!(list.len(), 4);
        let ModelPick::Ambiguous(list) = find_model(&CODE, "gpt") else { panic!("gpt should be ambiguous") };
        assert!(list.iter().all(|&i| !CODE[i].0.ends_with("-fast")), "fast twins give way: {list:?}");
        assert!(model_choices(&CODE, Some(&list), 10).contains("GPT 6 Luna (codex/gpt-6-luna)"));
    }

    #[test]
    fn terminal_model_lists_resolve_too() {
        // Claude Code's own aliases, and a CLI's listed ids with labels.
        let claude = [("fable", "Fable"), ("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku")];
        assert_eq!(spec_of(&claude, "claude haiku"), None, "no claude word in a bare alias");
        assert_eq!(spec_of(&claude, "Haiku").as_deref(), Some("haiku"));
        let agy = [("gemini-3.8-flash-high", "Gemini 3.8 Flash (High)"), ("gemini-4-neon", "Gemini 4 Neon"), ("claude-opus-4-6-thinking", "Claude Opus 4.6 (Thinking)")];
        assert_eq!(spec_of(&agy, "gemini neon").as_deref(), Some("gemini-4-neon"));
        assert_eq!(spec_of(&agy, "opus").as_deref(), Some("claude-opus-4-6-thinking"));
        let versions = [("gemini-4-neon", ""), ("gemini-4-5-neon", "")];
        assert_eq!(spec_of(&versions, "gemini neon").as_deref(), Some("gemini-4-5-neon"), "the newest version");
    }

    #[test]
    fn qualified_local_endpoint_specs_disambiguate_cleanly() {
        let opts = [
            ("local/@openrouter/qwen/qwen3.8-27b", "qwen/qwen3.8-27b"),
            ("local/@ollama/qwen/qwen3.8-27b", "qwen/qwen3.8-27b"),
        ];
        assert_eq!(display_model_name(opts[0].0), "Qwen3.8 27b");
        assert_eq!(spec_of(&opts, "local/@openrouter/qwen/qwen3.8-27b").as_deref(), Some("local/@openrouter/qwen/qwen3.8-27b"));
        assert_eq!(spec_of(&opts, "openrouter qwen3.8").as_deref(), Some("local/@openrouter/qwen/qwen3.8-27b"));
        assert_eq!(spec_of(&opts, "ollama qwen3.8").as_deref(), Some("local/@ollama/qwen/qwen3.8-27b"));
        let ModelPick::Ambiguous(amb) = find_model(&opts, "qwen/qwen3.8-27b") else {
            panic!("identical model across two endpoints should be ambiguous");
        };
        assert_eq!(amb, vec![0, 1]);
    }
}
