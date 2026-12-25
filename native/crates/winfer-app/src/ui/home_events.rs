//! Home's app events ("[winfer] Task 7 · …") in its orchestrators' chats: two-line rows instead of
//! user bubbles (clicking one opens it in the file viewer), runs of 3+ folded into one summary row, the app's own prompts as muted dividers, and "[silent]" answers hidden
//! (their event shows "handled"). Only the rendering changes: the orchestrator got the raw text.

use crate::theme::{T_SM, T_XS};
use super::code_view::{DisplayRow, Env, OpenLink, ROW_GAP, ROW_ICON, ROW_INDENT, enter, hover_chev, icon_col, link_chips, md_style, toggle_body, toggle_chevron};
use super::root::home_nav::{RowStatus, TaskInfo, one_line};
use super::root::model_badge;
use std::rc::Rc;
use std::sync::Arc;
use crate::code::home_event::{self, EventKind, HomeEvent};
use crate::code::state::Item;
use crate::theme::Colors;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use winfer_core::change_summary::{ChangeCard, shorten_path};

/// Runs this many events or more fold into one summary row.
const FOLD: usize = 3;

/// The events of a message Home sent, if `item` is one.
pub(super) fn events_of(item: &Item) -> Option<Vec<HomeEvent>> {
    match item {
        Item::User { text, .. } => home_event::parse_message(text).filter(|e| !e.is_empty()),
        _ => None,
    }
}

fn is_silent_row(row: &DisplayRow, items: &[Item]) -> bool {
    matches!(row, DisplayRow::Item(i) if matches!(items.get(*i), Some(Item::Text { text, streaming: false, .. }) if home_event::is_silent(text)))
}

/// Whether a turn's rows still show something once its "[silent]" texts are gone.
fn says_something(rows: &[DisplayRow], items: &[Item]) -> bool {
    rows.iter().any(|r| match r {
        DisplayRow::Item(i) => matches!(items.get(*i), Some(Item::Text { .. } | Item::Notice { .. } | Item::Compaction { .. } | Item::Handoff { .. })) && !is_silent_row(r, items),
        DisplayRow::Report { .. } | DisplayRow::Changes { .. } | DisplayRow::SubThreads { .. } | DisplayRow::Setup { .. } | DisplayRow::Tail { .. } | DisplayRow::Working => true,
        DisplayRow::WorkGroup { active, .. } => *active,
        DisplayRow::Events { .. } | DisplayRow::Turn { .. } => true,
    })
}

/// Rewrites a Home chat's rows: event messages become `Events` rows (consecutive ones merged),
/// turns that only answered "[silent]" disappear into their event, other "[silent]" texts go.
pub(super) fn fold(items: &[Item], rows: Vec<DisplayRow>) -> Vec<DisplayRow> {
    // Split into turns: a user message (or nothing, at the top) and the rows after it.
    let mut turns: Vec<(Option<DisplayRow>, Vec<DisplayRow>)> = vec![(None, Vec::new())];
    for r in rows {
        let user = matches!(&r, DisplayRow::Item(i) if matches!(items.get(*i), Some(Item::User { .. })));
        if user {
            turns.push((Some(r), Vec::new()));
        } else {
            turns.last_mut().expect("a turn").1.push(r);
        }
    }
    let mut out = Vec::new();
    let mut run: Vec<(usize, bool)> = Vec::new();
    let flush = |run: &mut Vec<(usize, bool)>, out: &mut Vec<DisplayRow>| {
        if let Some((first, _)) = run.first() {
            out.push(DisplayRow::Events { key: format!("ev-{}", items[*first].key()), events: std::mem::take(run) });
        }
    };
    for (head, body) in turns {
        let event = match &head {
            Some(DisplayRow::Item(i)) => events_of(&items[*i]).map(|evs| (*i, evs.iter().all(HomeEvent::is_divider))),
            _ => None,
        };
        let had_silent = body.iter().any(|r| is_silent_row(r, items));
        let body: Vec<DisplayRow> = body.into_iter().filter(|r| !is_silent_row(r, items)).collect();
        match event {
            Some((ix, false)) => {
                let quiet = !says_something(&body, items);
                run.push((ix, quiet && had_silent));
                if !quiet {
                    flush(&mut run, &mut out);
                    out.extend(body);
                }
            }
            Some((ix, true)) => {
                flush(&mut run, &mut out);
                out.push(DisplayRow::Events { key: format!("ev-{}", items[ix].key()), events: vec![(ix, false)] });
                out.extend(body);
            }
            None => {
                flush(&mut run, &mut out);
                out.extend(head);
                out.extend(body);
            }
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Puts each change card after the turn of the last message containing its anchor.
pub(super) fn place_changes(items: &[Item], mut rows: Vec<DisplayRow>, cards: &[Rc<ChangeCard>]) -> Vec<DisplayRow> {
    for card in cards.iter().filter(|c| !c.anchor.is_empty()) {
        let user = |i: &Item| matches!(i, Item::User { .. });
        let Some(from) = items.iter().rposition(|i| matches!(i, Item::User { text, .. } if text.contains(&card.anchor))) else { continue };
        let end = items.iter().skip(from + 1).position(user).map_or(items.len(), |n| from + 1 + n);
        let at = rows.iter().position(|r| match r {
            DisplayRow::Item(i) => *i >= end,
            DisplayRow::Events { events, .. } => events.first().is_some_and(|e| e.0 >= end),
            DisplayRow::WorkGroup { start, .. } => *start >= end,
            DisplayRow::Report { items, .. } => items.first().is_some_and(|i| *i >= end),
            DisplayRow::Changes { .. } | DisplayRow::SubThreads { .. } | DisplayRow::Turn { .. } | DisplayRow::Setup { .. } | DisplayRow::Tail { .. } | DisplayRow::Working => false,
        });
        rows.insert(at.unwrap_or(rows.len()), DisplayRow::Changes { key: format!("chg-{}", card.id), card: card.clone() });
    }
    rows
}

/// Longest file path a change card shows before cutting its front.
const PATH_CHARS: usize = 44;

fn counts(env: &Env, added: u64, deleted: u64) -> Div {
    div().flex().flex_shrink_0().gap_1()
        .child(div().text_color(env.c.success).child(format!("+{added}")))
        .child(div().text_color(env.c.danger).child(format!("−{deleted}")))
}

/// A task's "what changed" card: one line, and its biggest files and the full diff on demand.
pub(super) fn changes_card(env: &Env, key: &str, card: &ChangeCard) -> AnyElement {
    let c = env.c;
    let s = &card.summary;
    let open = env.open(key, false);
    let toggled = env.toggled.get(key).copied();
    let (view, k) = (env.view.clone(), key.to_string());
    let files = s.files();
    let head = div().w_full().flex().items_center().gap_2().px_2p5().pt_2()
        .child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(c.success))
        .child(link(env, format!("{key}-task"), format!("Task {}", card.task), format!("winfer://task/{}", card.task), true))
        .child(div().min_w_0().truncate().text_color(c.fg).child(card.title.clone()))
        .child(div().flex_1())
        .child(div().flex().flex_shrink_0().gap_1().text_size(px(11.5 * env.scale)).text_color(c.muted)
            .child(format!("{files} file{} ·", if files == 1 { "" } else { "s" }))
            .child(counts(env, s.insertions, s.deletions)));
    let disclosure = div().id(SharedString::from(format!("{key}-more"))).w_full().flex().items_center().gap_1p5().px_2p5().pt_1().pb_2().cursor_pointer().text_size(px(11.5 * env.scale)).text_color(c.subtle).hover(move |d| d.text_color(c.muted))
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
        })
        .child(toggle_chevron(key, open, toggled, c.subtle))
        .child(format!("{} edited · {} added · {} deleted — {} files", s.edited, s.added, s.deleted, if open { "hide" } else { "show" }));
    let wrap = div().w_full().flex().flex_col().rounded_xl().border_1().border_color(c.edge).bg(c.raised).overflow_hidden().text_size(px(12.5 * env.scale))
        .child(head)
        .child(disclosure);
    let wrap = wrap.when(open || matches!(toggled, Some((_, false))), |d| {
        let rows = s.top.iter().map(|f| {
            div().w_full().flex().gap_2()
                .child(div().min_w_0().truncate().text_color(c.muted).child(shorten_path(&f.path, PATH_CHARS)))
                .child(div().flex_1())
                .child(match f.lines {
                    Some((a, d)) => counts(env, a, d),
                    None => div().flex_shrink_0().text_color(c.subtle).child("bin"),
                })
        });
        let more = files.saturating_sub(s.top.len());
        let body = div().w_full().flex().flex_col().gap_0p5().pl(px(28.0)).pr_2p5().pb_2().text_size(px(11.5 * env.scale))
            .child(div().w_full().flex().flex_col().gap_0p5().font_family(env.mono.clone()).children(rows))
            .when(more > 0, |d| d.child(div().text_color(c.subtle).child(format!("+ {more} more"))))
            .children(card.patch.clone().map(|p| div().flex().pt_1().child(link(env, format!("{key}-diff"), "Open full diff →".into(), p, false))));
        d.child(toggle_body(key, toggled, body))
    });
    enter(env, key, div().w_full().py_1().child(wrap))
}

/// "2 done · 1 needs input · 1 error" for a folded run.
pub(super) fn summary(evs: &[&HomeEvent]) -> String {
    let n = |k: &[EventKind]| evs.iter().filter(|e| k.contains(&e.kind)).count();
    let parts = [
        (n(&[EventKind::Finished, EventKind::Report, EventKind::BgExit]), "done"),
        (n(&[EventKind::NeedsInput]), "needs input"),
        (n(&[EventKind::Error]), "error"),
        (n(&[EventKind::Quota]), "out of quota"),
        (n(&[EventKind::Info]), "note"),
    ];
    let mut s = format!("{} events", evs.len());
    for (count, what) in parts.into_iter().filter(|(c, _)| *c > 0) {
        let what = if what == "error" && count > 1 { "errors" } else if what == "note" && count > 1 { "notes" } else { what };
        s.push_str(&format!(" · {count} {what}"));
    }
    s
}

fn hhmm(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let secs = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    unsafe { libc::localtime_r(&secs, &mut tm) };
    #[cfg(windows)]
    unsafe { libc::localtime_s(&mut tm, &secs) };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

fn kind_style(c: Colors, e: &HomeEvent) -> (IconName, Hsla) {
    match e.kind {
        EventKind::Finished => (IconName::Check, c.success),
        EventKind::NeedsInput => (IconName::CircleQuestionMark, c.warning),
        EventKind::Error => (IconName::CircleAlert, c.danger),
        EventKind::Quota => (IconName::TriangleAlert, c.warning),
        EventKind::Report => (IconName::FileText, c.success),
        EventKind::BgExit => (IconName::SquareTerminal, if e.bg.as_ref().is_some_and(|b| b.failed()) { c.danger } else { c.accent }),
        EventKind::Opened => (IconName::LayoutDashboard, c.subtle),
        EventKind::Mention => (IconName::Users, c.subtle),
        EventKind::ModelMention => (IconName::Cpu, c.subtle),
        EventKind::Info => (IconName::Info, c.subtle),
    }
}

/// An accent link that opens `href` through the chat's link handling (winfer://task/7, …).
fn link(env: &Env, id: String, label: String, href: String, bold: bool) -> Stateful<Div> {
    let (c, view) = (env.c, env.view.clone());
    div().id(SharedString::from(id)).flex_shrink_0().cursor_pointer().text_color(c.accent).when(bold, |d| d.font_weight(FontWeight::SEMIBOLD)).hover(|d| d.underline())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            let href = href.clone();
            let _ = view.update(cx, |_, cx| cx.emit(OpenLink(href)));
        })
        .child(label)
}

fn task_href(task: &str) -> String {
    format!("winfer://task/{}", task.trim_start_matches("Task ").trim())
}

/// Longest title taken from a goal or a report.
const TITLE_CHARS: usize = 60;

/// A line of markdown that reads as prose: not a fence, a table row or a rule.
fn prose(line: &str) -> bool {
    let l = line.trim();
    !(l.is_empty() || l.starts_with("```") || l.starts_with("~~~") || l.starts_with('|') || l.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | ' ')))
}

/// The first sentence of a line of plain text ("e.g. this" stays whole).
fn first_sentence(text: &str) -> &str {
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?') && matches!(chars.peek(), Some((_, ' '))) {
            let next = text[i + 1..].trim_start().chars().next();
            if next.is_some_and(|n| n.is_uppercase()) {
                return &text[..=i];
            }
        }
    }
    text
}

/// The first sentence of `md` as plain text, headings skipped unless there's nothing else.
fn report_summary(md: &str) -> String {
    let heading = |l: &&str| l.trim_start().starts_with('#');
    let line = md.lines().filter(|l| prose(l) && !heading(l)).chain(md.lines().filter(|l| prose(l))).map(one_line).find(|l| !l.is_empty()).unwrap_or_default();
    first_sentence(&line).to_string()
}

fn short(text: &str) -> String {
    let text = text.trim().trim_end_matches(['.', ':']);
    if text.chars().count() <= TITLE_CHARS {
        return text.to_string();
    }
    let cut: String = text.chars().take(TITLE_CHARS).collect();
    format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head).trim_end_matches([',', ';', ':']))
}

/// What one event's row says.
struct RowText {
    /// "Task 7", linking to the task.
    task: Option<String>,
    title: String,
    /// Muted, after the title: the workspace or where the agent runs.
    place: Option<String>,
    summary: String,
}

fn row_text(e: &HomeEvent, info: Option<&TaskInfo>) -> RowText {
    let named = info.map(|i| short(&i.title)).filter(|t| !t.is_empty());
    let place = e.workspace.clone().or_else(|| info.map(|i| i.workspace.clone())).filter(|w| !w.is_empty());
    let place = match (e.kind, &e.place) {
        (EventKind::Report, _) => place,
        (_, Some(p)) => Some(p.clone()),
        _ => place,
    };
    let note = e.raw.strip_prefix(home_event::PREFIX).unwrap_or(&e.raw);
    let (title, summary) = match e.kind {
        EventKind::Report => {
            let first = e.detail.lines().find(|l| prose(l)).unwrap_or_default();
            // A title taken from the report isn't repeated as its summary.
            match named {
                Some(t) => (t, report_summary(&e.detail)),
                None => {
                    let line = one_line(first);
                    let rest = e.detail.replacen(first, "", 1);
                    let head = first_sentence(&line);
                    let after = line[head.len()..].trim();
                    (short(head), if after.is_empty() { report_summary(&rest) } else { first_sentence(after).to_string() })
                }
            }
        }
        EventKind::BgExit => {
            let name = e.bg.as_ref().map(|b| if b.name.is_empty() { b.cmd.lines().next().unwrap_or("").to_string() } else { b.name.clone() }).unwrap_or_default();
            let exit = match e.bg.as_ref().map(|b| (b.code, b.secs)) {
                Some((Some(code), Some(secs))) => format!("Exited with code {code} after {secs}s"),
                _ => "Stopped".into(),
            };
            let last = e.detail.lines().rev().map(one_line).find(|l| !l.is_empty());
            (named.unwrap_or_else(|| short(if name.is_empty() { "Background task" } else { &name })), last.map_or(exit.clone(), |l| format!("{exit}: {l}")))
        }
        EventKind::Info => {
            let line = one_line(note.lines().next().unwrap_or_default());
            let kind = ["Reminder", "Watcher"].into_iter().find(|k| note.starts_with(k));
            let summary = match kind {
                Some(k) => line[k.len()..].trim_start_matches([':', ' ']).to_string(),
                None => line.clone(),
            };
            (named.unwrap_or_else(|| kind.unwrap_or("Note").to_string()), summary)
        }
        _ => {
            let agent = e.agent.clone().unwrap_or_else(|| "Agent".into());
            let what = match e.kind {
                EventKind::NeedsInput => "needs input",
                EventKind::Error => "hit an error",
                EventKind::Quota => "stopped at its quota",
                _ => "finished",
            };
            let mut summary = report_summary(&e.detail);
            if summary.is_empty() {
                summary = format!("{agent} {what}");
                if let Some(b) = &e.branch {
                    summary.push_str(&format!(" on {b}"));
                }
            }
            (named.unwrap_or_else(|| format!("{agent} {what}")), summary)
        }
    };
    RowText { task: e.task.clone(), title, place, summary }
}

/// The row's status. `latest`: no later event of its task, so the task's state is this row's.
fn row_status(e: &HomeEvent, handled: bool, latest: bool, task: Option<RowStatus>) -> RowStatus {
    let task = task.filter(|_| latest);
    match e.kind {
        EventKind::Report if matches!(task, Some(RowStatus::NeedsYou | RowStatus::Failed)) => task.unwrap_or(RowStatus::Ready),
        _ if handled => RowStatus::Handled,
        EventKind::Report => task.unwrap_or(RowStatus::Ready),
        EventKind::NeedsInput => RowStatus::NeedsYou,
        EventKind::Error | EventKind::Quota => RowStatus::Failed,
        EventKind::BgExit if e.bg.as_ref().is_some_and(|b| b.failed()) => RowStatus::Failed,
        _ => RowStatus::Ready,
    }
}

/// The agent id behind an event's agent name ("Claude Code", "WinferCode") or a task's agent.
fn agent_id(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    [("winfer", "winfer"), ("wincode", "winfer"), ("claude", "claude"), ("codex", "codex"), ("antigravity", "agy"), ("gemini", "agy"), ("agy", "agy"), ("grok", "grok"), ("cursor", "cursor"), ("opencode", "opencode"), ("pi", "pi"), ("muse", "muse")]
        .into_iter().find(|(prefix, _)| name.starts_with(prefix)).map(|(_, id)| id)
}

/// The row's logo (`model_badge::thread_mark`); None when no agent or model is known.
fn row_mark(agent: Option<&str>, info: Option<&TaskInfo>) -> Option<&'static str> {
    let model = info.and_then(|i| i.model.as_deref());
    let agent = agent.or_else(|| info.and_then(|i| i.provider.as_deref())).and_then(agent_id).or(model.map(|_| "winfer"))?;
    Some(match agent {
        "winfer" => model_badge::winfer_mark(model),
        cli => cli,
    })
}

fn row_icon(env: &Env, e: &HomeEvent, info: Option<&TaskInfo>) -> AnyElement {
    if let Some(mark) = row_mark(e.agent.as_deref(), info) {
        return crate::ui::code_pickers::mark(env.c, mark, ROW_ICON / px(1.0), 1.0);
    }
    let note = e.raw.strip_prefix(home_event::PREFIX).unwrap_or(&e.raw);
    let icon = match e.kind {
        EventKind::Info if note.starts_with("Reminder") => IconName::Bell,
        EventKind::Info if note.starts_with("Watcher") => IconName::Eye,
        _ => kind_style(env.c, e).0,
    };
    Icon::new(icon).size(ROW_ICON).text_color(env.c.muted).into_any_element()
}

/// The full report as markdown, shown inline when a row is expanded.
fn report_body(e: &HomeEvent) -> String {
    let note = e.raw.strip_prefix(home_event::PREFIX).unwrap_or(&e.raw).to_string();
    match e.kind {
        EventKind::BgExit => format!("{}\n\n````text\n{}\n````", e.bg.as_ref().map_or("", |b| b.cmd.as_str()), e.detail),
        EventKind::Info => note,
        _ if e.detail.trim().is_empty() => note,
        _ => e.detail.clone(),
    }
}

/// One event as a two-line row; clicking it expands the full report inline.
fn report_row(env: &Env, id: &str, e: &HomeEvent, handled: bool, latest: bool, at: u64) -> AnyElement {
    let c = env.c;
    let info = e.task.as_deref().and_then(|t| t.strip_prefix("Task ")?.trim().parse::<u32>().ok()).and_then(|n| env.refs.as_ref()?.info.iter().find(|i| i.number == n));
    let text = row_text(e, info);
    let status = row_status(e, handled, latest, info.map(|i| i.status));
    let dot = match status {
        RowStatus::Running => c.accent,
        RowStatus::Ready | RowStatus::Handled => c.success,
        RowStatus::NeedsYou => c.warning,
        RowStatus::Failed => c.danger,
    };
    let needs = status == RowStatus::NeedsYou;
    let key = format!("evx-{id}");
    let open = env.open(&key, false);
    let toggled = env.toggled.get(&key).copied();
    let show = open || matches!(toggled, Some((_, false)));
    let (view, k) = (env.view.clone(), key.clone());
    let icon = div().relative().flex_shrink_0().w(ROW_ICON).h(px(22.0)).flex().items_center().justify_center()
        .child(row_icon(env, e, info))
        .child(div().absolute().right(px(-4.0)).bottom(px(2.0)).size(px(9.0)).rounded_full().border_2().border_color(c.panel).bg(dot));
    let title = div().flex().items_center().gap_1().min_w_0().text_size(px(13.0 * env.scale)).text_color(c.fg).font_weight(FontWeight::SEMIBOLD)
        .children(text.task.as_ref().map(|t| link(env, format!("evt-{id}"), t.clone(), task_href(t), true).text_color(c.fg)))
        .when(text.task.is_some(), |d| d.child(div().flex_shrink_0().child("·")))
        .child(div().min_w_0().truncate().child(text.title.clone()))
        .children(text.place.as_ref().map(|p| div().flex_shrink_0().max_w(px(220.0)).truncate().font_weight(FontWeight::NORMAL).text_color(c.muted).child(format!("· {p}"))));
    let group = SharedString::from(format!("grp-evr-{id}"));
    let lines = div().min_w_0().flex().flex_col().gap_0p5()
        .child(title)
        .when(!show, |d| d.child(div().min_w_0().truncate().text_size(px(12.5 * env.scale)).child(text.summary.clone())));
    // Answer: the agent's pane ("api/2" → winfer://pane/api/2).
    let answer = e.place.as_deref().filter(|p| needs && e.kind == EventKind::NeedsInput && p.contains('/') && e.machine().is_none())
        .map(|p| link(env, format!("eva-{id}"), "Answer".into(), format!("winfer://pane/{p}"), false).text_size(T_SM));
    let time = div().flex_shrink_0().w(px(40.0)).flex().justify_end().font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)]))).child(hhmm(at));
    // No fill: the icon, text and chevron are the click target (and brighten on hover); the status
    // and time stay at the right edge.
    let toggle = div().id(SharedString::from(format!("evr-{id}"))).group(group.clone()).max_w_full().min_w_0().flex().items_center().gap(ROW_GAP).py(px(8.0)).cursor_pointer().text_color(c.muted).hover(move |d| d.text_color(c.fg))
        .tab_index(0)
        // The focus ring's 1px is pulled back so the icon stays on the transcript's icon column.
        .ml(px(-1.0))
        .border_1().border_color(transparent_black())
        .focus_visible(move |d| d.border_color(c.accent))
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
        })
        .child(icon)
        .child(lines)
        .child(hover_chev(&group, &key, open, toggled, c));
    let head = div().w_full().flex().items_center().gap_3()
        .when(status == RowStatus::Handled && !show, |d| d.opacity(0.55))
        .child(toggle)
        .children(answer)
        .child(div().flex_1())
        .child(div().flex_shrink_0().flex().items_center().gap_3().text_size(px(12.5 * env.scale)).text_color(c.muted)
            .child(div().when(needs, |d| d.text_color(c.warning).font_weight(FontWeight::SEMIBOLD)).child(status.label()))
            .child(time));
    let wrap = div().w_full().flex().flex_col().child(head);
    wrap.when(show, |d| {
        let body = report_body(e);
        let body = match env.refs.as_deref() {
            Some(refs) => super::root::home_nav::link_refs(&body, refs),
            None => body,
        };
        let md = TextView::markdown(SharedString::from(format!("evb-{id}")), SharedString::from(body));
        let md = link_chips(env, &key, md);
        let view = env.view.clone();
        let md = md.style(md_style(c)).selectable(true).on_link_click(move |href, _, _, cx| {
            let href = href.to_string();
            let _ = view.update(cx, |_, cx| cx.emit(OpenLink(href)));
        });
        let body = div().ml(ROW_INDENT).mr_2().mb_1().py_1p5().text_size(px(13.0 * env.scale)).line_height(relative(1.55)).text_color(c.fg).child(md);
        d.child(toggle_body(&key, toggled, body))
    }).into_any_element()
}

/// An app prompt ("The user opened Home …"): a muted divider; hovering shows the full text.
fn divider(env: &Env, id: &str, e: &HomeEvent) -> AnyElement {
    let c = env.c;
    let (icon, _) = kind_style(c, e);
    let raw = e.raw.clone();
    div().w_full().flex().items_center().gap_3().py_1p5().text_size(T_XS).text_color(c.subtle)
        .child(div().h(px(1.0)).flex_1().bg(c.border))
        .child(div().id(SharedString::from(format!("evd-{id}"))).flex().items_center().gap_1().child(Icon::new(icon).size(px(11.0)).text_color(c.subtle)).child(e.summary())
            .tooltip(move |window, cx| Tooltip::new(raw.chars().take(600).collect::<String>()).build(window, cx)))
        .child(div().h(px(1.0)).flex_1().bg(c.border))
        .into_any_element()
}

fn one(env: &Env, id: &str, e: &HomeEvent, handled: bool, latest: bool, at: u64) -> AnyElement {
    if e.is_divider() { divider(env, id, e) } else { report_row(env, id, e, handled, latest, at) }
}

/// An `Events` row: its events one per line, or (3 or more) folded behind a summary row.
pub(super) fn events_row(env: &Env, items: &[Item], key: &str, entries: &[(usize, bool)]) -> AnyElement {
    let c = env.c;
    let mut evs: Vec<(String, HomeEvent, bool, u64)> = Vec::new();
    // Tasks that have an event after this row: their rows here no longer show their state.
    let after = entries.last().map_or(items.len(), |(ix, _)| ix + 1);
    let later: Vec<String> = items.iter().skip(after).filter_map(events_of).flatten().filter_map(|e| e.task).collect();
    for (ix, handled) in entries {
        let Some(item) = items.get(*ix) else { continue };
        let at = if let Item::User { at, .. } = item { *at } else { 0 };
        for (n, e) in events_of(item).unwrap_or_default().into_iter().enumerate() {
            evs.push((format!("{}-{n}", item.key()), e, *handled, at));
        }
    }
    let lines = |evs: &[(String, HomeEvent, bool, u64)]| {
        evs.iter().enumerate().map(|(n, (id, e, h, at))| {
            let latest = e.task.as_ref().is_some_and(|t| !later.contains(t) && !evs[n + 1..].iter().any(|(_, next, ..)| next.task.as_ref() == Some(t)));
            one(env, id, e, *h, latest, *at)
        }).collect::<Vec<_>>()
    };
    let counted = evs.iter().filter(|(_, e, ..)| !e.is_divider()).count();
    let wrap = div().w_full().flex().flex_col().gap(px(2.0)).py_1();
    if counted < FOLD {
        return enter(env, key, wrap.children(lines(&evs)));
    }
    let open = env.open(key, false);
    let toggled = env.toggled.get(key).copied();
    let (view, k) = (env.view.clone(), key.to_string());
    let refs: Vec<&HomeEvent> = evs.iter().map(|(_, e, ..)| e).collect();
    let dots = div().flex().items_center().gap(px(3.0)).children(refs.iter().take(8).map(|e| div().size(px(6.0)).rounded_full().bg(kind_style(c, e).1)));
    let urgent = refs.iter().filter(|e| matches!(e.kind, EventKind::NeedsInput | EventKind::Error | EventKind::Quota)).count();
    let times = (hhmm(evs.first().map_or(0, |e| e.3)), hhmm(evs.last().map_or(0, |e| e.3)));
    let span = if times.0 == times.1 { times.0 } else { format!("{}–{}", times.0, times.1) };
    // No fill: only the chevron and summary are the click target; the time span sits at the right.
    let group = SharedString::from(format!("grp-evg-{key}"));
    let toggle = div().id(SharedString::from(format!("evg-{key}"))).group(group.clone()).max_w_full().min_w_0().min_h(px(26.0)).flex().items_center().gap(ROW_GAP).cursor_pointer().text_size(px(12.0 * env.scale)).text_color(c.muted).hover(move |d| d.text_color(c.fg))
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
        })
        .child(icon_col(hover_chev(&group, key, open, toggled, c)))
        .child(dots)
        .child(div().min_w_0().truncate().when(urgent > 0, |d| d.text_color(c.fg)).child(summary(&refs)));
    let head = div().w_full().flex().items_center().gap_2().child(toggle).child(div().flex_1()).child(div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child(span));
    let show = open || matches!(toggled, Some((_, false)));
    enter(env, key, wrap.child(head).when(show, |d| {
        let body = div().ml(ROW_INDENT).flex().flex_col().gap(px(3.0)).children(lines(&evs));
        d.child(toggle_body(key, toggled, body))
    }))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui_kit's `test` attribute would shadow the std one.
    use super::{DisplayRow, HomeEvent, Item, Rc, RowStatus, fold, home_event, report_body, report_summary, row_status, row_text, summary};

    fn user(k: &str, text: &str) -> Item {
        Item::User { key: k.into(), text: text.into(), at: 1, images: Vec::new() }
    }
    fn said(k: &str, text: &str) -> Item {
        Item::Text { key: k.into(), text: text.into(), streaming: false }
    }
    fn tool(k: &str) -> Item {
        Item::Tool { key: k.into(), name: "read_pane".into(), title: String::new(), input: serde_json::Value::Null, output: String::new(), ok: Some(true), diff: None, started: 1, ended: Some(2) }
    }
    fn rows(items: &[Item]) -> Vec<DisplayRow> {
        fold(items, super::super::code_view::build_display_rows(items, false, true))
    }

    #[test]
    fn change_cards_follow_their_turn() {
        let items = [user("u0", "[winfer] Task 1 · a/1 (c) finished."), said("t0", "done"), user("u1", "thanks"), said("t1", "sure")];
        let card = |anchor: &str| Rc::new(winfer_core::change_summary::ChangeCard { id: anchor.into(), anchor: anchor.into(), ..Default::default() });
        let out = super::place_changes(&items, rows(&items), &[card("Task 1 · a/1 (c) finished."), card("gone")]);
        let at = out.iter().position(|r| matches!(r, DisplayRow::Changes { .. })).expect("placed");
        assert_eq!(out.iter().filter(|r| matches!(r, DisplayRow::Changes { .. })).count(), 1);
        assert_eq!(out[at + 1], DisplayRow::Item(2));
    }

    #[test]
    fn silent_turns_fold_into_their_event() {
        let items = [
            user("u0", "hi"),
            said("t0", "hello"),
            user("e1", "[winfer] Task 1 · a/1 (c) finished."),
            tool("x1"),
            said("t1", "[silent]"),
            user("e2", "[winfer] Task 2 · a/2 (c) needs input: Go?"),
            said("t2", "Task 2 asks whether to go."),
        ];
        assert_eq!(
            rows(&items),
            vec![
                DisplayRow::Item(0),
                DisplayRow::Item(1),
                DisplayRow::Events { key: "ev-e1".into(), events: vec![(2, true), (5, false)] },
                DisplayRow::Item(6),
            ]
        );
    }

    #[test]
    fn real_messages_split_runs_and_silent_text_hides() {
        let items = [user("e1", "[winfer] x:1 (c) finished."), said("t1", "[silent]"), user("u", "next"), said("t", "[silent]")];
        assert_eq!(rows(&items), vec![DisplayRow::Events { key: "ev-e1".into(), events: vec![(0, true)] }, DisplayRow::Item(2)]);
    }

    #[test]
    fn prompts_are_dividers_of_their_own() {
        let items = [user("e1", "[winfer] a:1 (c) finished."), user("p", "[winfer] The user opened Home. Brief."), said("t", "- a")];
        assert_eq!(
            rows(&items),
            vec![DisplayRow::Events { key: "ev-e1".into(), events: vec![(0, false)] }, DisplayRow::Events { key: "ev-p".into(), events: vec![(1, false)] }, DisplayRow::Item(2)]
        );
    }

    #[test]
    fn summary_counts_kinds() {
        let evs: Vec<HomeEvent> = ["[winfer] a:1 (c) finished.", "[winfer] Task 2 (w): r", "[winfer] Task 3 · a/3 (c) needs input: q", "[winfer] a:2 (c) hit an error.", "[winfer] b:1 (c) hit an error."]
            .iter()
            .map(|t| home_event::parse(t).unwrap())
            .collect();
        assert_eq!(summary(&evs.iter().collect::<Vec<_>>()), "5 events · 2 done · 1 needs input · 2 errors");
    }

    #[test]
    fn rows_summarize_reports_as_plain_text() {
        assert_eq!(report_summary("## Result\n\n**All** `tests` pass, e.g. the [log](x). Next: merge."), "All tests pass, e.g. the log.");
        assert_eq!(report_summary("# Only a heading"), "Only a heading");
        let e = home_event::parse("[winfer] Task 2 (web): ## Page mockups ready\n\nApprove the screens. Then more.").unwrap();
        let text = row_text(&e, None);
        assert_eq!((text.title.as_str(), text.place.as_deref(), text.summary.as_str()), ("Page mockups ready", Some("web"), "Approve the screens."));
        let one = home_event::parse("[winfer] Task 2 (web): Model fixed. Both tests pass.").unwrap();
        let text = row_text(&one, None);
        assert_eq!((text.title.as_str(), text.summary.as_str()), ("Model fixed", "Both tests pass."));
    }

    #[test]
    fn row_status_follows_the_task_only_for_its_latest_event() {
        let report = home_event::parse("[winfer] Task 2 (web): Done.").unwrap();
        assert_eq!(row_status(&report, false, true, Some(RowStatus::Running)), RowStatus::Running);
        assert_eq!(row_status(&report, true, true, Some(RowStatus::Running)), RowStatus::Handled);
        assert_eq!(row_status(&report, true, true, Some(RowStatus::NeedsYou)), RowStatus::NeedsYou);
        assert_eq!(row_status(&report, false, false, Some(RowStatus::NeedsYou)), RowStatus::Ready);
        let error = home_event::parse("[winfer] a:1 (c) hit an error.").unwrap();
        assert_eq!(row_status(&error, false, false, None), RowStatus::Failed);
    }

    #[test]
    fn report_body_per_kind() {
        let report = home_event::parse("[winfer] Task 2 (web): Done.\n\n- one\n- two").unwrap();
        assert!(report_body(&report).contains("- one"));
        let empty = HomeEvent { detail: "  ".into(), ..report.clone() };
        assert_eq!(report_body(&empty), empty.raw.strip_prefix(home_event::PREFIX).unwrap_or(&empty.raw));
        let info = home_event::parse("[winfer] Reminder: stand up").unwrap();
        assert_eq!(report_body(&info), "Reminder: stand up");
        let bg = HomeEvent { kind: super::EventKind::BgExit, detail: "line".into(), ..report };
        assert!(report_body(&bg).ends_with("````text\nline\n````"));
    }
}
