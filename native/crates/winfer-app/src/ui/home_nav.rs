//! Home's drill-in navigation (which chat a task card opens) and the task / machine references
//! Home's chats turn into links. Pure, so it's tested without a window.

use super::home::{HomeTask, TaskMode};
use crate::code::protocol::Approval;
use crate::code::state::Item;
use crate::theme::Colors;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::text::{InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast};
use gpui_kit::*;
use std::sync::Arc;

/// The task still on Home (open or settled) that owns `pane`, preferring an open task over a
/// settled one and newest `updated` on ties. `remote`: for a tile of another machine's pane,
/// `(peer, pane there)`.
pub fn owning_task<'a>(tasks: &'a [HomeTask], pane: &str, remote: Option<(&str, &str)>) -> Option<&'a str> {
    let has = |t: &&HomeTask| {
        t.panes.iter().any(|p| p == pane)
            || (t.mode == TaskMode::Remote && remote.is_some_and(|(peer, there)| t.machine.as_deref() == Some(peer) && t.remote_pane.as_deref() == Some(there)))
    };
    tasks.iter().filter(has).max_by_key(|t| (t.stage.open(), t.updated)).map(|t| t.id.as_str())
}

/// Where a click on a waiting agent goes: the task whose chat Home shows it in, or None to focus
/// its pane. `remote`: for a tile of another machine's pane, (peer, pane there). An open task wins
/// over a finished one that had the same agent.
pub fn waiting_target<'a>(home_open: bool, tasks: &'a [HomeTask], pane: &str, remote: Option<(&str, &str)>) -> Option<&'a str> {
    if !home_open {
        return None;
    }
    owning_task(tasks, pane, remote)
}

/// What a task's chat in Home shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    /// A forked task's orchestrator (a Home session).
    Orchestrator,
    /// An agent pane here: a light task's agent, a fork's agent, or the tile of a remote
    /// task's orchestrator.
    Pane(String),
    /// A remote task's orchestrator with no tile here yet: (peer, its pane there).
    Remote(String, String),
    /// Nothing to show: its panes are gone.
    Nothing,
}

/// The chat a task opens: the agent picked before if it's still open, else the task's main one.
/// `panes`: its agent panes here; `open`: whether one still is; `tile`: the local tile of a
/// remote task's orchestrator; `remote`: that orchestrator (peer, pane).
pub fn who(mode: TaskMode, picked: Option<&str>, panes: &[String], open: impl Fn(&str) -> bool, tile: Option<String>, remote: Option<(String, String)>) -> Who {
    if let Some(p) = picked.filter(|p| panes.iter().any(|x| x == p) && open(p)) {
        return Who::Pane(p.to_string());
    }
    match mode {
        TaskMode::Fork => Who::Orchestrator,
        TaskMode::Light => panes.iter().find(|p| open(p)).map_or(Who::Nothing, |p| Who::Pane(p.clone())),
        TaskMode::Remote => match (tile, remote) {
            (Some(t), _) => Who::Pane(t),
            (None, Some((peer, pane))) => Who::Remote(peer, pane),
            _ => Who::Nothing,
        },
    }
}

/// Home's replies after the first `seen` items: the "n new" on the way back.
#[allow(dead_code)]
pub fn new_replies(items: &[Item], seen: usize) -> usize {
    items.iter().skip(seen).filter(|i| matches!(i, Item::Text { text, .. } if !text.trim().is_empty())).count()
}

/// Home's latest reply as one short line, for the strip above a task's chat.
#[cfg(test)]
pub fn latest_reply(items: &[Item]) -> Option<String> {
    let text = items.iter().rev().find_map(|i| match i {
        Item::Text { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })?;
    let plain = one_line(text);
    if plain.is_empty() {
        return None;
    }
    Some(if plain.chars().count() > 160 { format!("{}…", plain.chars().take(159).collect::<String>().trim_end()) } else { plain })
}

/// What an approval asks, in a line: its first question, or the command it wants to run.
pub fn ask_text(a: &Approval) -> String {
    match a.questions.first() {
        Some(q) if !q.question.is_empty() => one_line(&q.question),
        Some(q) => one_line(&q.header),
        None => format!("wants to run {}", if a.title.is_empty() { &a.tool } else { &a.title }),
    }
}

/// One agent of a task, for the needs-you banner: its pane (None: the task's main chat, e.g. a
/// fork's orchestrator or a remote task's), name, first pending approval, and whether its pane
/// says it needs input.
/// The line under a thread in a task's thread list, and whether it asks for the user: what it
/// asks, else what it does, else its status.
pub fn thread_sub(ask: Option<&str>, step: Option<&str>, status: crate::model::AgentStatus) -> (String, bool) {
    use crate::model::AgentStatus;
    if let Some(a) = ask.map(str::trim).filter(|a| !a.is_empty()) {
        return (a.to_string(), true);
    }
    if status == AgentStatus::NeedsInput {
        return ("needs your input".into(), true);
    }
    if let Some(s) = step.map(one_line).filter(|s| !s.is_empty()) {
        return (s, false);
    }
    let what = match status {
        AgentStatus::Working => "working",
        AgentStatus::Done => "done",
        AgentStatus::Error => "stopped with an error",
        _ => "idle",
    };
    (what.into(), false)
}

/// A sub-agent on another machine as the thread shows it: while that machine is offline its
/// state is unknown (never done, never asking), not the last one seen.
pub const OFFLINE: &str = "offline · status unknown";

pub fn remote_sub_state(online: bool, status: crate::model::AgentStatus, sub: String, asks: bool) -> (crate::model::AgentStatus, String, bool) {
    if online {
        (status, sub, asks)
    } else {
        (crate::model::AgentStatus::Idle, OFFLINE.into(), false)
    }
}

pub struct Asker<'a> {
    pub pane: Option<String>,
    pub name: String,
    pub approval: Option<&'a Approval>,
    pub needs_input: bool,
}

/// What waits for the user in one task: (the agent pane to open, None for its main chat; the
/// line the banner shows). `needs_you`: the task's stage says so (with its summary), shown when
/// none of its agents asks anything.
pub fn task_waiting(title: &str, askers: &[Asker], needs_you: Option<&str>) -> Vec<(Option<String>, String)> {
    let mut out: Vec<(Option<String>, String)> = askers
        .iter()
        .filter_map(|a| match (a.approval, a.needs_input) {
            (Some(ap), _) => Some((a.pane.clone(), format!("{title} · {}: {}", a.name, ask_text(ap)))),
            (None, true) => Some((a.pane.clone(), format!("{title} · {} needs input", a.name))),
            (None, false) => None,
        })
        .collect();
    if out.is_empty()
        && let Some(why) = needs_you
    {
        out.push((None, format!("{title}: {}", if why.is_empty() { "needs you" } else { why })));
    }
    out
}

/// What Home's chats link: the numbers of its tasks and the names of the paired machines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refs {
    pub tasks: Vec<u32>,
    pub machines: Vec<String>,
    /// What its event rows show about each task.
    pub info: Vec<TaskInfo>,
}

/// The status word of an event row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStatus {
    Running,
    Ready,
    Handled,
    NeedsYou,
    Failed,
}

impl RowStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Ready => "Ready",
            Self::Handled => "Handled",
            Self::NeedsYou => "Needs you",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskInfo {
    pub number: u32,
    /// Its short name, else its goal.
    pub title: String,
    pub workspace: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub status: RowStatus,
}

impl Refs {
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.machines.is_empty()
    }
}

/// Turns "Task 3" and a paired machine's name into links (drawn as chips, see `LinkChips`).
/// Code, existing links and their targets stay as they are.
pub fn link_refs(text: &str, refs: &Refs) -> String {
    if refs.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 32);
    let mut fenced = false;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            out.push_str(line);
            continue;
        }
        if fenced || line.starts_with("    ") || line.starts_with('\t') {
            out.push_str(line);
            continue;
        }
        link_line(line, refs, &mut out);
    }
    out
}

fn link_line(line: &str, refs: &Refs, out: &mut String) {
    let b = line.as_bytes();
    let mut i = 0;
    let mut plain = 0; // start of text not yet copied
    while i < b.len() {
        match b[i] {
            // Inline code: skip to its closing run of backticks.
            b'`' => {
                let run = b[i..].iter().take_while(|c| **c == b'`').count();
                let close = "`".repeat(run);
                i = line[i + run..].find(&close).map_or(b.len(), |e| i + run + e + run);
            }
            // A link or image already: skip its text and target.
            b'[' => {
                i = skip_link(line, i).unwrap_or(i + 1);
            }
            // A bare URL or autolink: leave it alone.
            b'<' if line[i..].starts_with("<http") => {
                i = line[i..].find('>').map_or(b.len(), |e| i + e + 1);
            }
            _ if line[i..].starts_with("http://") || line[i..].starts_with("https://") || line[i..].starts_with("winfer://") => {
                i += line[i..].find(char::is_whitespace).unwrap_or(line.len() - i);
            }
            _ if boundary_before(line, i) => {
                if let Some((len, n)) = task_at(&line[i..]).filter(|(_, n)| refs.tasks.contains(n)) {
                    out.push_str(&line[plain..i]);
                    out.push_str(&format!("[{}](winfer://task/{n})", &line[i..i + len]));
                    i += len;
                    plain = i;
                    continue;
                }
                if let Some(m) = refs.machines.iter().filter(|m| !m.is_empty() && line[i..].starts_with(m.as_str()) && boundary_after(line, i + m.len())).max_by_key(|m| m.len()) {
                    out.push_str(&line[plain..i]);
                    out.push_str(&format!("[{m}](winfer://machine/{})", encode(m)));
                    i += m.len();
                    plain = i;
                    continue;
                }
                i += line[i..].chars().next().map_or(1, char::len_utf8);
            }
            _ => i += line[i..].chars().next().map_or(1, char::len_utf8),
        }
    }
    out.push_str(&line[plain.min(line.len())..]);
}

/// The end of a `[text](target)` (or `![alt](src)`) starting at `at`, nested brackets allowed.
fn skip_link(line: &str, at: usize) -> Option<usize> {
    let b = line.as_bytes();
    let mut depth = 0;
    let mut i = at;
    while i < b.len() {
        match b[i] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if i >= b.len() {
        return None;
    }
    // `[text](target)`; a bare `[text]` is just text in brackets: only skip the bracket.
    if b.get(i + 1) == Some(&b'(') {
        return line[i + 1..].find(')').map(|e| i + 1 + e + 1);
    }
    None
}

/// "Task 12" at the start of `s`: (its length, 12).
fn task_at(s: &str) -> Option<(usize, u32)> {
    let rest = s.strip_prefix("Task ")?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 4 {
        return None;
    }
    let len = 5 + digits;
    if !boundary_after(s, len) {
        return None;
    }
    Some((len, rest[..digits].parse().ok()?))
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.')
}

fn boundary_before(s: &str, at: usize) -> bool {
    s[..at].chars().next_back().is_none_or(|c| !word(c) || c == '.')
}

fn boundary_after(s: &str, at: usize) -> bool {
    let mut next = s[at..].chars();
    match next.next() {
        None => true,
        // "Task 3." ends a sentence; "mac.local" goes on.
        Some('.') => next.next().is_none_or(|c| !word(c)),
        Some(c) => !word(c),
    }
}

fn encode(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c.to_string() } else { format!("%{:02X}", c as u32) }).collect()
}

/// The chip of a machine, task, pane or workspace: an icon and its name, tinted with the accent.
pub(in crate::ui) fn chip(icon: IconName, label: impl Into<SharedString>, c: Colors) -> Div {
    div().flex_shrink_0().flex().items_center().gap_1().px_1p5().h(px(18.0)).rounded(px(5.0)).bg(Hsla { a: 0.14, ..c.accent }).text_color(c.accent).text_size(px(10.5)).font_weight(FontWeight::MEDIUM)
        .child(Icon::new(icon).size(px(10.5)))
        .child(label.into())
}

/// The icon of a winfer:// link's chip; None for any other link (it stays a text link).
fn link_icon(url: &str) -> Option<IconName> {
    let (kind, rest) = url.strip_prefix("winfer://")?.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    match kind {
        "task" => Some(IconName::ListChecks),
        "pane" => Some(IconName::SquareTerminal),
        "workspace" => Some(IconName::FolderOpen),
        "machine" => Some(IconName::Server),
        _ => None,
    }
}

/// The text inside a link, without its markup.
fn plain_text(nodes: &[markdown_ast::Node], out: &mut String) {
    for n in nodes {
        match n {
            markdown_ast::Node::Text(t) => out.push_str(&t.value),
            markdown_ast::Node::InlineCode(t) => out.push_str(&t.value),
            n => plain_text(n.children().map_or(&[], Vec::as_slice), out),
        }
    }
}

struct Link {
    url: SharedString,
    icon: IconName,
    at: usize,
}

/// Markdown plugin: draws winfer:// links as clickable chips inline in the text.
pub(in crate::ui) struct LinkChips {
    pub key: String,
    pub colors: Colors,
    /// Gets a clicked chip's target.
    pub open: Arc<dyn Fn(String, &mut App) + Send + Sync>,
}

impl MarkdownPlugin for LinkChips {
    fn name(&self) -> &str {
        "winfer-link"
    }

    fn parse(&self, node: &markdown_ast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let markdown_ast::Node::Link(link) = node else {
            return None;
        };
        let icon = link_icon(&link.url)?;
        let mut label = String::new();
        plain_text(&link.children, &mut label);
        if label.trim().is_empty() {
            return None;
        }
        let at = cx.offset() + link.position.as_ref().map_or(0, |p| p.start.offset);
        Some(MarkdownNode::new("winfer-link", Link { url: link.url.clone().into(), icon, at }).text(label))
    }

    fn render_inline(&self, node: &MarkdownNode, _: &InlineRenderContext, _: &mut Window, _: &mut App) -> Option<InlineElement> {
        let link = node.data::<Link>()?;
        let (url, open, c) = (link.url.clone(), self.open.clone(), self.colors);
        let id = format!("wl-{}-{}", self.key, link.at);
        let selector = id.clone();
        let pill = chip(link.icon.clone(), node.as_text().to_string(), c)
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .cursor_pointer()
            .hover(move |d| d.bg(Hsla { a: 0.26, ..c.accent }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| open(url.to_string(), cx));
        // The label's baseline inside the 18px chip, so it sits on the text's.
        Some(InlineElement::new(pill).with_baseline(px(13.0)))
    }
}

/// Markdown plugin: draws the links `code::mentions::pill_markdown` makes as the machine's pill
/// (its icon, status dot and name; hovering shows its card), inline in a user's message.
pub(in crate::ui) struct MachinePills {
    pub key: String,
    pub colors: Colors,
}

#[derive(Clone, Copy)]
struct Pill {
    at: usize,
}

impl MarkdownPlugin for MachinePills {
    fn name(&self) -> &str {
        "machine-pill"
    }

    fn parse(&self, node: &markdown_ast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let markdown_ast::Node::Link(link) = node else {
            return None;
        };
        if link.url != crate::code::mentions::PILL_URL {
            return None;
        }
        let mut label = String::new();
        plain_text(&link.children, &mut label);
        if label.trim().is_empty() {
            return None;
        }
        let at = cx.offset() + link.position.as_ref().map_or(0, |p| p.start.offset);
        Some(MarkdownNode::new("machine-pill", Pill { at }).text(label))
    }

    fn render_inline(&self, node: &MarkdownNode, _: &InlineRenderContext, _: &mut Window, _: &mut App) -> Option<InlineElement> {
        let pill = node.data::<Pill>()?;
        let id = SharedString::from(format!("mp-{}-{}", self.key, pill.at));
        // The label's baseline inside the 18px pill, so it sits on the text's.
        Some(InlineElement::new(super::machines::named_pill(id, node.as_text(), self.colors)).with_baseline(px(13.0)))
    }
}

/// Markdown as one line of plain text (task cards, banner, rows): headings, quotes, list marks, emphasis,
/// code marks and link targets dropped, whitespace collapsed.
pub fn one_line(md: &str) -> String {
    let mut out = String::new();
    for line in md.lines() {
        let mut l = line.trim().trim_start_matches(['#', '>']).trim_start();
        if l.starts_with("```") {
            continue;
        }
        l = ["- ", "* ", "+ "].iter().find_map(|m| l.strip_prefix(m)).unwrap_or(l);
        // Emphasis only outside code spans (the even parts between backticks).
        let l: String = l.split('`').enumerate().map(|(i, part)| if i % 2 == 0 { strip_italics(&part.replace("**", "").replace("~~", "")) } else { part.to_string() }).collect();
        let mut rest = l.as_str();
        let mut text = String::new();
        // [text](url) → text
        while let Some((before, after)) = rest.split_once("](") {
            let Some((open, (_, tail))) = before.rfind('[').zip(after.split_once(')')) else { break };
            text.push_str(&before[..open]);
            text.push_str(&before[open + 1..]);
            rest = tail;
        }
        text.push_str(rest);
        for word in text.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
    }
    out
}

/// Drops the marks of `*italic*` and `_italic_`; a lone mark, or one inside a word, stays.
fn strip_italics(s: &str) -> String {
    let mut chars: Vec<char> = s.chars().collect();
    for mark in ['*', '_'] {
        let alone = |c: &[char], i: usize| c[i] == mark && (i == 0 || c[i - 1] != mark) && c.get(i + 1) != Some(&mark);
        let edge = |c: Option<&char>| c.is_none_or(|c| !c.is_alphanumeric() && *c != '/');
        let text = |c: Option<&char>| c.is_some_and(|c| !c.is_whitespace());
        let (mut open, mut drop) = (None, Vec::new());
        for i in 0..chars.len() {
            if !alone(&chars, i) {
                continue;
            }
            let before = i.checked_sub(1).and_then(|p| chars.get(p));
            let after = chars.get(i + 1);
            match open {
                Some(o) if text(before) && edge(after) => {
                    drop.extend([o, i]);
                    open = None;
                }
                _ if edge(before) && text(after) && after != Some(&'.') => open = Some(i),
                _ => {}
            }
        }
        for i in drop.into_iter().rev() {
            chars.remove(i);
        }
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_remote_sub_agent_of_an_offline_machine_is_unknown_not_done() {
        use crate::model::AgentStatus::*;
        assert_eq!(super::remote_sub_state(true, Done, "done".into(), false), (Done, "done".into(), false));
        assert_eq!(super::remote_sub_state(false, Done, "done".into(), false), (Idle, super::OFFLINE.into(), false));
        assert_eq!(super::remote_sub_state(false, NeedsInput, "Run it?".into(), true), (Idle, super::OFFLINE.into(), false));
    }

    use super::*;
    use core::prelude::v1::test;
    use gpui_kit::component::text::TextView;

    #[test]
    fn a_waiting_agent_opens_its_task_only_while_home_is_open() {
        use super::super::home::Stage;
        let task = |id: &str, stage, panes: &[&str]| HomeTask { id: id.into(), stage, panes: panes.iter().map(|p| p.to_string()).collect(), ..Default::default() };
        let remote = HomeTask { id: "r".into(), mode: TaskMode::Remote, machine: Some("peer".into()), remote_pane: Some("p9".into()), ..Default::default() };
        let tasks = [task("old", Stage::Merged, &["a"]), task("new", Stage::NeedsYou, &["a", "b"]), remote];
        assert_eq!(waiting_target(true, &tasks, "b", None), Some("new"));
        assert_eq!(waiting_target(true, &tasks, "a", None), Some("new"), "the open task wins");
        assert_eq!(waiting_target(true, &tasks, "tile", Some(("peer", "p9"))), Some("r"));
        assert_eq!(waiting_target(true, &tasks, "tile", Some(("other", "p9"))), None);
        assert_eq!(waiting_target(true, &tasks, "loose", None), None, "no task: focus the pane");
        assert_eq!(waiting_target(false, &tasks, "b", None), None, "outside Home: focus the pane");
    }

    #[test]
    fn a_thread_line_shows_its_ask_then_its_step_then_its_status() {
        use crate::model::AgentStatus;
        assert_eq!(thread_sub(Some("wants to run ls"), Some("Reading files"), AgentStatus::Working), ("wants to run ls".to_string(), true));
        assert_eq!(thread_sub(None, Some("Reading files"), AgentStatus::NeedsInput), ("needs your input".to_string(), true));
        assert_eq!(thread_sub(Some("  "), Some("**Reading** files"), AgentStatus::Working).1, false);
        assert_eq!(thread_sub(None, None, AgentStatus::Done), ("done".to_string(), false));
        assert_eq!(thread_sub(None, Some(""), AgentStatus::Idle), ("idle".to_string(), false));
    }

    fn refs() -> Refs {
        Refs { tasks: vec![1, 2, 12], machines: vec!["mac-studio".into(), "hetzner-01".into(), "mac".into()], ..Default::default() }
    }

    #[test]
    fn links_task_numbers_that_exist() {
        let out = link_refs("Task 2 is ready; Task 7 is gone, Task 12.", &refs());
        assert_eq!(out, "[Task 2](winfer://task/2) is ready; Task 7 is gone, [Task 12](winfer://task/12).");
    }

    #[test]
    fn leaves_links_code_and_urls_alone() {
        let r = refs();
        assert_eq!(link_refs("[Task 2](winfer://task/2)", &r), "[Task 2](winfer://task/2)");
        assert_eq!(link_refs("see `Task 2` and ``mac-studio``", &r), "see `Task 2` and ``mac-studio``");
        assert_eq!(link_refs("```\nTask 1 on mac-studio\n```\nTask 1", &r), "```\nTask 1 on mac-studio\n```\n[Task 1](winfer://task/1)");
        assert_eq!(link_refs("https://x.dev/Task 1", &r), "https://x.dev/Task 1");
    }

    #[test]
    fn needs_word_boundaries() {
        let r = refs();
        assert_eq!(link_refs("SubTask 1 and Task 12a", &r), "SubTask 1 and Task 12a");
        assert_eq!(link_refs("my-mac-studio and mac-studio2", &r), "my-mac-studio and mac-studio2");
    }

    #[test]
    fn machines_become_links_longest_name_first() {
        let out = link_refs("Started on mac-studio, and mac.", &refs());
        assert_eq!(out, "Started on [mac-studio](winfer://machine/mac-studio), and [mac](winfer://machine/mac).");
    }

    struct Chat(Arc<std::sync::Mutex<Vec<String>>>);

    impl Render for Chat {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicked = self.0.clone();
            let open = Arc::new(move |href, _: &mut App| clicked.lock().unwrap().push(href));
            let colors = crate::theme::colors("dark");
            div().w(px(400.0)).child(TextView::markdown("md", "See [Task 2](winfer://task/2) now.").selectable(true).plugin(LinkChips { key: "k".into(), colors, open }))
        }
    }

    #[gpui::test]
    fn clicking_a_chip_opens_its_target(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let clicked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (_, vcx) = cx.add_window_view(|_, _| Chat(clicked.clone()));
        // The markdown parses in the background, then the chip needs a draw.
        for _ in 0..2 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        let chip = vcx.debug_bounds("wl-k-4").expect("the chip is drawn");
        vcx.simulate_click(chip.center(), Modifiers::default());
        assert_eq!(*clicked.lock().unwrap(), ["winfer://task/2"]);
    }

    #[test]
    fn only_winfer_targets_get_chips() {
        for url in ["winfer://task/2", "winfer://pane/api/2", "winfer://workspace/api", "winfer://machine/mac"] {
            assert!(link_icon(url).is_some(), "{url}");
        }
        for url in ["https://x.dev/task/2", "winfer://localhost/x.js", "winfer://task/", "src/main.rs"] {
            assert!(link_icon(url).is_none(), "{url}");
        }
    }

    #[test]
    fn no_refs_no_change() {
        assert_eq!(link_refs("Task 1 on mac", &Refs::default()), "Task 1 on mac");
    }

    fn panes() -> Vec<String> {
        vec!["p1".into(), "p2".into()]
    }

    #[test]
    fn fork_opens_its_orchestrator_or_the_picked_agent() {
        let open = |_: &str| true;
        assert_eq!(who(TaskMode::Fork, None, &panes(), open, None, None), Who::Orchestrator);
        assert_eq!(who(TaskMode::Fork, Some("p2"), &panes(), open, None, None), Who::Pane("p2".into()));
        // An agent that closed (or isn't the task's): back to the orchestrator.
        assert_eq!(who(TaskMode::Fork, Some("p2"), &panes(), |p| p != "p2", None, None), Who::Orchestrator);
        assert_eq!(who(TaskMode::Fork, Some("zz"), &panes(), open, None, None), Who::Orchestrator);
    }

    #[test]
    fn light_opens_its_first_open_agent() {
        assert_eq!(who(TaskMode::Light, None, &panes(), |p| p == "p2", None, None), Who::Pane("p2".into()));
        assert_eq!(who(TaskMode::Light, None, &panes(), |_| false, None, None), Who::Nothing);
    }

    #[test]
    fn remote_opens_its_tile_or_asks_for_one() {
        let r = Some(("peer".to_string(), "pane9".to_string()));
        assert_eq!(who(TaskMode::Remote, None, &[], |_| true, Some("tile".into()), r.clone()), Who::Pane("tile".into()));
        assert_eq!(who(TaskMode::Remote, None, &[], |_| true, None, r), Who::Remote("peer".into(), "pane9".into()));
        assert_eq!(who(TaskMode::Remote, None, &[], |_| true, None, None), Who::Nothing);
    }

    fn text(t: &str) -> Item {
        Item::Text { key: t.into(), text: t.into(), streaming: false }
    }

    #[test]
    fn counts_and_quotes_homes_replies() {
        let items = vec![text("old"), Item::User { key: "u".into(), text: "hi".into(), at: 0, images: vec![] }, text("## **Task 3** is [ready](winfer://task/3)\nmore"), text("  ")];
        assert_eq!(new_replies(&items, 1), 1);
        assert_eq!(new_replies(&items, 0), 2);
        assert_eq!(latest_reply(&items).as_deref(), Some("Task 3 is ready more"));
        assert_eq!(latest_reply(&[]), None);
    }

    fn question(id: &str) -> Approval {
        let q = crate::code::protocol::Question { header: "Export scope".into(), question: "What should Export include?".into(), options: vec![crate::code::protocol::QuestionOption { label: "Current filters".into(), description: String::new() }], multi: false };
        Approval { id: id.into(), questions: vec![q], ..Default::default() }
    }

    #[test]
    fn an_orchestrators_question_is_listed_and_opens_its_chat() {
        let q = question("oq");
        let run = Approval { id: "ap".into(), tool: "Bash".into(), title: "pnpm add csv-stringify".into(), ..Default::default() };
        let askers = [
            Asker { pane: None, name: "Orchestrator".into(), approval: Some(&q), needs_input: false },
            Asker { pane: Some("p-backend".into()), name: "backend".into(), approval: Some(&run), needs_input: true },
            Asker { pane: Some("p-tests".into()), name: "tests".into(), approval: None, needs_input: false },
        ];
        let w = task_waiting("Task 2", &askers, Some("waiting on scope"));
        assert_eq!(w, vec![(None, "Task 2 · Orchestrator: What should Export include?".to_string()), (Some("p-backend".to_string()), "Task 2 · backend: wants to run pnpm add csv-stringify".to_string())]);
        // The banner drills into (task, None): a fork's main chat is its orchestrator.
        assert_eq!(who(TaskMode::Fork, None, &["p-backend".to_string()], |_| true, None, None), Who::Orchestrator);
    }

    #[test]
    fn a_question_with_only_a_header_and_a_bare_needs_you() {
        let mut q = question("q");
        q.questions[0].question.clear();
        assert_eq!(ask_text(&q), "Export scope");
        assert_eq!(task_waiting("Task 5", &[], Some("")), vec![(None, "Task 5: needs you".to_string())]);
        assert!(task_waiting("Task 5", &[], None).is_empty());
    }

    #[test]
    fn one_line_strips_markdown() {
        assert_eq!(one_line("## Result\n\n**Why** it `failed`:\n- see [the log](http://x/y)\n"), "Result Why it failed: see the log");
        assert_eq!(one_line("a [b] c_d 2 * 3"), "a [b] c_d 2 * 3");
        assert_eq!(one_line("*all* _green_, (**tests**) done"), "all green, (tests) done");
        assert_eq!(one_line("run `__init__ *a*` on *.rs and src/*, my_var_ 2*3"), "run __init__ *a* on *.rs and src/*, my_var_ 2*3");
    }
}
