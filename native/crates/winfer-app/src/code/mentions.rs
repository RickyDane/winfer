//! `@` mentions in the composer. Every chat offers the paired machines after `@` (beside the
//! project's files); Home's chat also the workspaces of every machine and the models task agents
//! can run on. A message that mentions some goes to the model with a note saying exactly which
//! machine, workspace or model spec each one is, so it needn't list or guess them.

use crate::code::names::{BACKENDS, ModelPick, backend_of, find_model, is_fast, model_name};
use crate::code::protocol::ModelInfo;
use crate::code::state::{MACHINE_NOTE, MENTION_NOTE, MODEL_NOTE};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionKind {
    Workspace,
    Model,
    Machine,
}

/// A machine, workspace or model the user can mention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub kind: MentionKind,
    /// What follows the `@`: "api", "mac-mini/web" for another machine's workspace, "opus".
    pub token: String,
    /// Other spellings that count when typed (a model's spec), not offered as rows of their own.
    pub alt: Vec<String>,
    /// The popup's second column: "this machine · 2 agents".
    pub detail: String,
    /// What the model is told it stands for.
    pub note: String,
    /// A paired machine: its name as paired and whether it's online.
    pub machine: Option<MachineRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineRef {
    pub name: String,
    pub online: bool,
}

/// What can run a mentioned model on a task, so the note never asks for something that fails.
#[derive(Clone, Copy, Debug)]
pub struct TaskRunner<'a> {
    /// Settings → Home's task agent as (id, name, takes a model); None: the orchestrator picks.
    pub agent: Option<(&'a str, &'a str, bool)>,
    /// WinferCode, which runs every listed model, is installed.
    pub winfer: bool,
}

/// How to hand `spec` to start_task and set_task_model with that task agent.
fn model_use(spec: &str, runner: TaskRunner) -> String {
    let (backend, own) = spec.split_once('/').unwrap_or((spec, spec));
    let switch = format!("set_task_model (an existing task's WinferCode agents) takes model: \"{spec}\"");
    match runner.agent {
        Some(("winfer", ..)) => format!("Pass model: \"{spec}\" to start_task, or to set_task_model for an existing task."),
        Some((id, name, true)) if id == backend => format!("Tasks run as {name}: pass model: \"{own}\" (its own id for it) to start_task; {switch}."),
        Some((_, name, _)) if runner.winfer => format!("Tasks run as {name}, which can't run it: as the user chose this model, pass provider: \"winfer\" and model: \"{spec}\" to start_task; {switch}."),
        Some((_, name, _)) => format!("Tasks run as {name}, which can't run it, and WinferCode isn't installed: tell the user instead of using another model."),
        None if runner.winfer => format!("Pass provider: \"winfer\" and model: \"{spec}\" to start_task; {switch}."),
        None => format!("Pass provider: \"{backend}\" and model: \"{own}\" to start_task."),
    }
}

/// The listed models as mentions, in the model picker's order and with its filtering (known
/// backends, no fast twins). A token is the model's name ("opus", "gpt-6.1-sol"); one that a
/// workspace or another backend's copy already has is qualified ("agy/gpt-6.1-sol"). Of copies,
/// the one `find_model` takes the name to mean keeps it.
pub fn model_mentions(models: &[ModelInfo], workspaces: &[Mention], runner: TaskRunner) -> Vec<Mention> {
    // (info, backend, name, path): "opencode/anthropic/x" is (opencode, x, anthropic/x).
    let mut list: Vec<(&ModelInfo, &str, String, String)> = Vec::new();
    for (backend, _) in BACKENDS {
        for m in models.iter().filter(|m| backend_of(&m.spec).is_some_and(|b| b.0 == backend) && !is_fast(&m.spec)) {
            let Some((_, tail)) = m.spec.split_once('/') else { continue };
            let name = slug(tail.rsplit('/').next().unwrap_or(tail));
            let path = tail.split('/').map(slug).collect::<Vec<_>>().join("/");
            if !name.is_empty() && !list.iter().any(|(x, ..)| x.spec == m.spec) {
                list.push((m, backend, name, path));
            }
        }
    }
    let mut used: HashSet<String> = workspaces.iter().map(|w| w.token.to_lowercase()).collect();
    // Bare names first, so a qualified one never depends on the order of the list.
    let mut tokens: Vec<Option<String>> = vec![None; list.len()];
    for i in 0..list.len() {
        let name = &list[i].2;
        let copies: Vec<usize> = (0..list.len()).filter(|&j| list[j].2 == *name).collect();
        // `find_model` settles a plain tie by the list's order: only a real preference counts.
        let meant = |order: &[usize]| match find_model(&order.iter().map(|&j| (list[j].0.spec.as_str(), "")).collect::<Vec<_>>(), name) {
            ModelPick::Found(k) => Some(order[k]),
            _ => None,
        };
        let owner = match copies[..] {
            [only] => Some(only),
            _ => meant(&copies).filter(|&k| meant(&copies.iter().rev().copied().collect::<Vec<_>>()) == Some(k)),
        };
        if owner == Some(i) && used.insert(name.clone()) {
            tokens[i] = Some(name.clone());
        }
    }
    for (i, (_, backend, name, path)) in list.iter().enumerate() {
        if tokens[i].is_none() {
            tokens[i] = [format!("{backend}/{name}"), format!("{backend}/{path}"), format!("model/{backend}/{path}")].into_iter().find(|t| used.insert(t.clone()));
        }
    }
    let mut out = Vec::new();
    for ((info, backend, name, _), token) in list.into_iter().zip(tokens) {
        let Some(token) = token else { continue };
        let spec = info.spec.as_str();
        let alt: Vec<String> = [spec.to_lowercase(), format!("{backend}/{name}")].into_iter().filter(|a| *a != token && used.insert(a.clone())).collect();
        let shown = if info.label.is_empty() { model_name(spec, None) } else { info.label.clone() };
        out.push(Mention {
            kind: MentionKind::Model,
            token,
            alt,
            detail: format!("model · {shown} · {spec}"),
            note: format!("model {spec} ({shown}). {}", model_use(spec, runner)),
            machine: None,
        });
    }
    out
}

/// A paired machine, as far as its mention needs it.
#[derive(Clone, Debug)]
pub struct MachinePeer {
    pub name: String,
    pub server: bool,
    pub up: bool,
}

/// The paired machines as mentions: the name as token ("mac-mini"), qualified when `known`
/// already has it ("machine/mac-mini").
pub fn machine_mentions(peers: &[MachinePeer], known: &[Mention]) -> Vec<Mention> {
    let mut used: HashSet<String> = known.iter().flat_map(|m| std::iter::once(&m.token).chain(&m.alt)).map(|t| t.to_lowercase()).collect();
    let mut out = Vec::new();
    for p in peers {
        let name = slug(&p.name);
        if name.is_empty() {
            continue;
        }
        // Two machines of one name: "mac-mini", "machine/mac-mini", "machine/mac-mini-2", …
        let Some(token) = [name.clone(), format!("machine/{name}")].into_iter().chain((2..=peers.len()).map(|n| format!("machine/{name}-{n}"))).find(|t| used.insert(t.clone())) else {
            continue;
        };
        let kind = if p.server { "server" } else { "desktop" };
        let up = if p.up { "online" } else { "offline" };
        out.push(Mention {
            kind: MentionKind::Machine,
            token,
            alt: Vec::new(),
            detail: format!("paired {kind} · {up}"),
            note: format!("paired machine \"{0}\" ({kind}, {up}). Pass machine: \"{0}\" to list_remote_panes and spawn_remote_agent; its panes are \"{0}:N\".", p.name),
            machine: Some(MachineRef { name: p.name.clone(), online: p.up }),
        });
    }
    out
}

/// What the popup offers for what's typed after `@`: the exact token, then the tokens starting
/// with it, then the mentions containing it anywhere in a spelling (e.g. "web" finds
/// "mac-mini/web", "neon" finds "gemini-4-neon"); each group in the list's order.
pub fn matching<'a>(known: &'a [Mention], query: &str) -> Vec<&'a Mention> {
    let q = query.to_lowercase();
    let rank = |m: &Mention| {
        let token = m.token.to_lowercase();
        if token == q {
            Some(0)
        } else if token.starts_with(&q) {
            Some(1)
        } else {
            (token.contains(&q) || m.alt.iter().any(|a| a.contains(&q))).then_some(2)
        }
    };
    let mut hits: Vec<(u8, &Mention)> = known.iter().filter_map(|m| rank(m).map(|r| (r, m))).collect();
    hits.sort_by_key(|(r, _)| *r);
    hits.into_iter().map(|(_, m)| m).collect()
}

/// A name as a mention token: lowercase, spaces and other separators as `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '.') {
            out.extend(ch.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Where each known mention stands in `text`: `(start, end, mention)` of every `@token`, in
/// order. `@token` counts when it starts the text or follows whitespace or an opening bracket,
/// and ends the text or is followed by whitespace or punctuation.
fn occurrences<'a>(text: &str, known: &'a [Mention]) -> Vec<(usize, usize, &'a Mention)> {
    let lower = text.to_lowercase();
    let mut found: Vec<(usize, usize, &Mention)> = Vec::new();
    // Longest first, so "@mac-mini/web" isn't taken for a shorter "@mac-mini".
    let mut by_len: Vec<(&str, &Mention)> = known.iter().flat_map(|m| std::iter::once(&m.token).chain(&m.alt).map(move |t| (t.as_str(), m))).collect();
    by_len.sort_by_key(|(t, _)| std::cmp::Reverse(t.len()));
    let mut taken: Vec<std::ops::Range<usize>> = Vec::new();
    for (token, m) in by_len {
        let needle = format!("@{}", token.to_lowercase());
        let mut from = 0;
        while let Some(i) = lower[from..].find(&needle).map(|i| i + from) {
            let end = i + needle.len();
            let before_ok = lower[..i].chars().next_back().is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\''));
            let mut after = lower[end..].chars();
            let after_ok = match after.next() {
                None => true,
                // A full stop, not the dot of "@gpt-6.1".
                Some('.') => !after.next().is_some_and(char::is_alphanumeric),
                Some(c) => c.is_whitespace() || matches!(c, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '"' | '\''),
            };
            if before_ok && after_ok && !taken.iter().any(|r| r.start < end && i < r.end) {
                taken.push(i..end);
                found.push((i, end, m));
            }
            from = end;
        }
    }
    found.sort_by_key(|(i, ..)| *i);
    found
}

/// The known mentions in `text`, in the order they first appear (each once).
pub fn mentioned<'a>(text: &str, known: &'a [Mention]) -> Vec<&'a Mention> {
    let mut out: Vec<&Mention> = Vec::new();
    for (.., m) in occurrences(text, known) {
        if !out.iter().any(|f| f.token == m.token) {
            out.push(m);
        }
    }
    out
}

/// Where a message's text links a machine mention: drawn as the machine's pill (`MachinePills`).
pub const PILL_URL: &str = "winfer-machine://pill";

/// `text` with each `@machine` as a link to its pill, labelled with the machine's name.
pub fn pill_markdown(text: &str, known: &[Mention]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut at = 0;
    for (start, end, m) in occurrences(text, known) {
        let Some(machine) = &m.machine else { continue };
        // Lowercasing can change byte lengths (rare: "İ"): then offsets no longer fit `text`.
        if end > text.len() || start < at || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        out.push_str(&text[at..start]);
        let label: String = machine.name.chars().flat_map(|c| if matches!(c, '[' | ']' | '\\' | '`' | '*' | '_') { vec!['\\', c] } else { vec![c] }).collect();
        out.push_str(&format!("[{label}]({PILL_URL})"));
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// The note for a message's mentions, or None when it mentions none: a part each for the
/// machines, the workspaces and the models. A "[winfer] …" app event isn't the user choosing a model.
pub fn note_for(text: &str, known: &[Mention]) -> Option<String> {
    let hits = mentioned(text, known);
    let part = |kind: MentionKind, header: &str, about: &str| {
        let lines: Vec<String> = hits.iter().filter(|m| m.kind == kind).map(|m| format!("- @{} = {}", m.token, m.note)).collect();
        // Starts like `header` (after the blank line), so restored transcripts leave it out.
        (!lines.is_empty()).then(|| format!("{} ({about}):\n{}", header.trim_start(), lines.join("\n")))
    };
    let event = text.starts_with(winfer_core::code::home_event::PREFIX);
    let parts: Vec<String> = [
        part(MentionKind::Machine, MACHINE_NOTE, "you don't run on them: work there only through winfer's machine tools"),
        part(MentionKind::Workspace, MENTION_NOTE, "no need to look them up"),
        part(MentionKind::Model, MODEL_NOTE, "their explicit choice, over your model guide; use them as given, without list_models").filter(|_| !event),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(token: &str) -> Mention {
        Mention { kind: MentionKind::Workspace, token: token.into(), alt: Vec::new(), detail: String::new(), note: format!("workspace {token}"), machine: None }
    }

    const WINFER: TaskRunner = TaskRunner { agent: Some(("winfer", "WinferCode", true)), winfer: true };

    fn models(specs: &[&str]) -> Vec<ModelInfo> {
        specs.iter().map(|s| ModelInfo { spec: s.to_string(), ..Default::default() }).collect()
    }

    fn offered(specs: &[&str], workspaces: &[Mention]) -> Vec<Mention> {
        model_mentions(&models(specs), workspaces, WINFER)
    }

    fn tokens(list: &[Mention]) -> Vec<&str> {
        list.iter().map(|m| m.token.as_str()).collect()
    }

    #[test]
    fn names_become_tokens() {
        assert_eq!(slug("My App"), "my-app");
        assert_eq!(slug("Mac Studio von Ricky"), "mac-studio-von-ricky");
        assert_eq!(slug(" winfer.app_2 "), "winfer.app_2");
        assert_eq!(slug("a / b"), "a-b");
    }

    #[test]
    fn mentions_are_found_whole() {
        let known = [m("api"), m("web"), m("mac-mini/web"), m("api-v2")];
        let tokens = |t: &str| mentioned(t, &known).iter().map(|m| m.token.clone()).collect::<Vec<_>>();
        assert_eq!(tokens("fix the login in @api, then @mac-mini/web."), ["api", "mac-mini/web"]);
        // Not part of a longer token, an email or a path.
        assert_eq!(tokens("@api-v2 and me@api and x/@web"), ["api-v2"]);
        // Case doesn't matter; repeats count once; order of first appearance.
        assert_eq!(tokens("(@WEB) vs @api vs @web"), ["web", "api"]);
        assert!(tokens("no mentions here").is_empty());
    }

    #[test]
    fn the_note_lists_each_mention() {
        let known = [m("api")];
        assert_eq!(note_for("hi", &known), None);
        let note = note_for("look at @api", &known).unwrap();
        assert!(note.ends_with("- @api = workspace api"), "{note}");
    }

    #[test]
    fn models_get_friendly_tokens_in_picker_order() {
        let list = offered(&["agy/gemini-4-neon", "claude/opus", "claude/sonnet", "claude/haiku", "codex/gpt-6.1-sol", "codex/gpt-6.1-sol-fast", "local/qwen3:8b", "mystery/x"], &[]);
        assert_eq!(tokens(&list), ["opus", "sonnet", "haiku", "gpt-6.1-sol", "gemini-4-neon", "qwen3-8b"]);
        assert_eq!(list[0].detail, "model · Opus 5.5 · claude/opus");
        assert_eq!(list[0].alt, ["claude/opus"]);
        assert_eq!(list[5].alt, ["local/qwen3:8b", "local/qwen3-8b"]);
    }

    #[test]
    fn copies_and_workspaces_are_qualified() {
        // The model's own backend keeps the bare name.
        let list = offered(&["chatgpt/gpt-6.1-sol", "codex/gpt-6.1-sol", "opencode/openai/gpt-6.1-sol", "opencode/openrouter/gpt-6.1-sol"], &[]);
        assert_eq!(tokens(&list), ["chatgpt/gpt-6.1-sol", "gpt-6.1-sol", "opencode/gpt-6.1-sol", "opencode/openrouter/gpt-6.1-sol"]);
        // Neither is its own: both qualified.
        assert_eq!(tokens(&offered(&["cursor/grok-5", "pi/grok-5"], &[])), ["cursor/grok-5", "pi/grok-5"]);
        // A workspace keeps its token, also against a qualified one.
        let workspaces = [m("opus"), m("claude/opus")];
        let list = offered(&["claude/opus"], &workspaces);
        assert_eq!(tokens(&list), ["model/claude/opus"]);
        let all: Vec<Mention> = workspaces.iter().cloned().chain(list).collect();
        let found = |t: &str| mentioned(t, &all).iter().map(|m| (m.kind, m.token.as_str())).collect::<Vec<_>>();
        assert_eq!(found("@opus @claude/opus"), [(MentionKind::Workspace, "opus"), (MentionKind::Workspace, "claude/opus")]);
        assert_eq!(found("@model/claude/opus"), [(MentionKind::Model, "model/claude/opus")]);
    }

    #[test]
    fn versions_are_not_cut_at_their_dots() {
        let list = offered(&["codex/gpt-6", "codex/gpt-6.1-sol", "claude/opus"], &[]);
        let found = |t: &str| mentioned(t, &list).iter().map(|m| m.token.clone()).collect::<Vec<_>>();
        assert_eq!(found("use @gpt-6.1-sol."), ["gpt-6.1-sol"]);
        assert_eq!(found("use @gpt-6. Then @opus..."), ["gpt-6", "opus"]);
        assert!(found("@gpt-6.1 @gpt-6.1-sol-fast @gpt-6.x me@opus").is_empty());
        // The spec counts too, once.
        assert_eq!(found("@claude/opus and @opus"), ["opus"]);
    }

    #[test]
    fn typing_finds_both_groups() {
        let mut list = vec![m("solar"), m("api")];
        list.extend(offered(&["claude/opus", "claude/sonnet", "codex/gpt-6.1-sol", "agy/gemini-4-neon"], &list));
        let found = |q: &str| matching(&list, q).iter().map(|m| m.token.clone()).collect::<Vec<_>>();
        assert_eq!(found(""), ["solar", "api", "opus", "sonnet", "gpt-6.1-sol", "gemini-4-neon"]);
        assert_eq!(found("neon"), ["gemini-4-neon"]);
        assert_eq!(found("OPUS"), ["opus"]);
        assert_eq!(found("sol"), ["solar", "gpt-6.1-sol"]);
        assert_eq!(found("so"), ["solar", "sonnet", "gpt-6.1-sol"]);
        assert_eq!(found("claude"), ["opus", "sonnet"]);
    }

    #[test]
    fn the_model_note_fits_the_task_agent() {
        let note = |spec: &str, agent: Option<(&str, &str, bool)>, winfer: bool| model_mentions(&models(&[spec]), &[], TaskRunner { agent, winfer }).remove(0).note;
        let codex = Some(("codex", "Codex", true));
        assert_eq!(note("claude/opus", WINFER.agent, true), "model claude/opus (Opus 5.5). Pass model: \"claude/opus\" to start_task, or to set_task_model for an existing task.");
        assert!(note("codex/gpt-6.1-sol", codex, true).contains("pass model: \"gpt-6.1-sol\" (its own id for it) to start_task"));
        assert!(note("claude/opus", codex, true).contains("pass provider: \"winfer\" and model: \"claude/opus\""));
        assert!(note("claude/opus", codex, false).contains("tell the user"));
        assert!(note("claude/opus", None, true).contains("Pass provider: \"winfer\""));
        assert!(note("claude/opus", None, false).contains("provider: \"claude\" and model: \"opus\""));
    }

    #[test]
    fn paired_machines_are_mentions() {
        let peer = |name: &str, up| MachinePeer { name: name.into(), server: true, up };
        // A workspace keeps its token; a second machine of that name is told apart.
        let known = [m("web")];
        let list = machine_mentions(&[peer("Mac mini", true), peer("web", false), peer("mac-mini", true), peer(" ", true)], &known);
        assert_eq!(tokens(&list), ["mac-mini", "machine/web", "machine/mac-mini"]);
        assert_eq!(list[0].detail, "paired server · online");
        assert_eq!(list[1].detail, "paired server · offline");
        let note = note_for("run it on @mac-mini.", &list).unwrap();
        assert!(note.starts_with("[winfer] The user mentioned these machines"), "{note}");
        assert!(note.contains("- @mac-mini = paired machine \"Mac mini\" (server, online). Pass machine: \"Mac mini\""), "{note}");
        assert_eq!(crate::code::state::without_note(format!("run it on @mac-mini.\n\n{note}")), "run it on @mac-mini.");
        assert_eq!(list[0].machine.as_ref().map(|m| (m.name.as_str(), m.online)), Some(("Mac mini", true)));
        // The bubble draws the machine as a pill; other text and mentions stay.
        let known: Vec<Mention> = known.iter().cloned().chain(list).collect();
        assert_eq!(pill_markdown("run it on @mac-mini. not me@mac-mini, @web ok", &known), format!("run it on [Mac mini]({PILL_URL}). not me@mac-mini, @web ok"));
        assert_eq!(pill_markdown("plain", &known), "plain");
    }

    #[test]
    fn workspaces_and_models_get_their_own_parts() {
        let mut list = vec![m("api")];
        list.extend(offered(&["claude/opus"], &list));
        let note = note_for("@opus fix @api", &list).unwrap();
        let (workspaces, model) = note.split_once("\n\n").unwrap();
        assert!(workspaces.starts_with("[winfer] The user mentioned these workspaces") && workspaces.ends_with("- @api = workspace api"), "{note}");
        assert!(model.starts_with("[winfer] The user mentioned these models") && model.contains("- @opus = model claude/opus"), "{note}");
        for text in ["@opus fix @api", "@opus go", "look at @api"] {
            let sent = format!("{text}\n\n{}", note_for(text, &list).unwrap());
            assert_eq!(crate::code::state::without_note(sent), text);
        }
        assert_eq!(note_for("[winfer] Task 2 (web): try @opus", &list), None);
    }
}
