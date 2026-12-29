//! A pane's header (port of `PaneFrame.tsx`, `GlassPaneHeader.tsx`, `PaneMenu.tsx`, the context
//! meter in `UsageMeter.tsx` and `TaskCostChip.tsx`): title and rename, progress, context use,
//! cost, branch, model, dev server link, the "…" menu and the pane buttons.

use crate::theme::{T_MD, T_SM, T_XS};
use super::model_badge::pane_mark;
use super::super::code_view::dot_spinner;
use super::commands::{Command, PaneRef};
use super::home::{HomeTask, TaskMode};
use super::menu::{MENU_WIDTH, MenuItem, arrange};
use super::orchestration::{format_cost, format_tokens};
use super::review::DiffStats;
use super::thread_overview::thread_merge_targets;
use super::threads::ThreadItem;
use super::*;
use crate::model::Overlay;
use crate::model::layout::SplitDir;
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use serde_json::Value;
use winfer_backend::{usage as usage_backend, usage_history};

/// How the `×` close button behaves in a pane/thread header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderCloseKind {
    /// Direct pane close (`Command::Close` on a standalone pane or drilled-in sub-thread).
    Pane,
    /// Closing a thread tile on Main: must confirm with the sidebar's close-thread dialog.
    ThreadConfirm,
    /// Close control is unavailable (e.g. already-settled thread).
    None,
}

/// How the Archive/Restore control behaves in a pane/thread header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderArchiveKind {
    /// Standard pane archive/restore (standalone pane or drilled-in sub-thread).
    Pane { archived: bool },
    /// Archiving a thread's main pane: confirms before archiving live pane(s) without cancelling
    /// the task or killing hidden sub-threads.
    ThreadConfirm,
    /// Not applicable (no live backing pane — e.g. Fork orchestrator or offline/pending remote).
    None,
}

/// Pure capability flags for a thread tile's header controls so unavailable actions (remote,
/// unopened, orchestrator-only, settled) are hidden instead of rendered dead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadHeaderCapabilities {
    pub can_diff: bool,
    pub can_note: bool,
    pub can_open_editor: bool,
    pub can_change_model: bool,
    pub can_rename: bool,
    pub can_split: bool,
    pub can_zoom: bool,
    pub archive: HeaderArchiveKind,
    pub close: HeaderCloseKind,
}

/// Computes which pane header controls are active for an Overview thread tile.
#[allow(clippy::too_many_arguments)]
pub fn thread_header_capabilities(
    mode: TaskMode,
    task_open: bool,
    drilled: bool,
    has_active_pane: bool,
    active_is_remote: bool,
    active_archived: bool,
    has_diff_pane: bool,
    has_local_folder: bool,
    provider_has_model_arg: bool,
) -> ThreadHeaderCapabilities {
    let is_remote = active_is_remote || (!drilled && mode == TaskMode::Remote);
    let can_diff = has_diff_pane;
    // `pane_notes` only persists keys in `AppState::all_panes()`; skip non-pane/ephemeral-remote tiles.
    let can_note = has_active_pane && !active_is_remote;
    let can_open_editor = if drilled {
        has_active_pane && !active_is_remote
    } else {
        !is_remote && (has_active_pane || has_local_folder)
    };
    let can_change_model = has_active_pane && !active_is_remote && provider_has_model_arg;
    let can_rename = if drilled { has_active_pane && !active_is_remote } else { true };
    let can_split = !is_remote;
    let can_zoom = true;
    let archive = if drilled {
        if has_active_pane {
            HeaderArchiveKind::Pane { archived: active_archived }
        } else {
            HeaderArchiveKind::None
        }
    } else if !has_active_pane {
        HeaderArchiveKind::None
    } else if active_archived {
        HeaderArchiveKind::Pane { archived: true }
    } else {
        HeaderArchiveKind::ThreadConfirm
    };
    let close = if drilled {
        if has_active_pane { HeaderCloseKind::Pane } else { HeaderCloseKind::None }
    } else if task_open {
        HeaderCloseKind::ThreadConfirm
    } else {
        HeaderCloseKind::None
    };
    ThreadHeaderCapabilities {
        can_diff,
        can_note,
        can_open_editor,
        can_change_model,
        can_rename,
        can_split,
        can_zoom,
        archive,
        close,
    }
}

/// Confirmation message for closing a thread from its Overview tile header (matches sidebar).
pub fn close_thread_confirm_detail(title: &str, sub_count: usize) -> String {
    if sub_count > 0 {
        format!(
            "Close thread “{title}” and stop its running agents (including {sub_count} sub-agent{})? Worktrees stay on disk.",
            if sub_count == 1 { "" } else { "s" }
        )
    } else {
        format!("Close thread “{title}” and stop its running agents? Worktrees stay on disk.")
    }
}

/// Confirmation message for archiving a thread from its Overview tile header.
pub fn archive_thread_confirm_detail(title: &str, sub_count: usize, remote_machine: Option<&str>) -> String {
    if let Some(machine) = remote_machine {
        format!("Archive “{title}” on {machine}? It keeps running in Archive there and can be restored anytime.")
    } else if sub_count > 0 {
        format!(
            "Archive “{title}” and its {sub_count} sub-agent{}? Agents keep running in Archive and the thread won't be cancelled.",
            if sub_count == 1 { "" } else { "s" }
        )
    } else {
        format!("Archive “{title}”? Its agent keeps running in Archive and can be restored anytime.")
    }
}

/// Data passed from Overview thread tiles to reuse the real Single Spatial Island pane header.
pub(super) struct ThreadHeaderData<'a> {
    pub tile_id: &'a str,
    pub task: &'a HomeTask,
    pub item: &'a ThreadItem,
    pub active_pane: Option<&'a Pane>,
    pub drilled: bool,
    pub sub_count: usize,
    pub provider: &'a str,
    pub status: AgentStatus,
    pub diff_pane_id: Option<String>,
    pub diff_stats: Option<DiffStats>,
    pub bg_pane_id: Option<String>,
    pub remote_machine: Option<&'a str>,
}

enum HeaderSubject<'a> {
    Pane(&'a Pane),
    Thread(ThreadHeaderData<'a>),
}

#[derive(Clone, Debug)]
pub(super) struct BgTask {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub cmd: String,
    pub status: String,
    pub log: Option<String>,
    pub started_at: u64,
}

#[derive(Clone)]
struct HeaderBgItem {
    id: String,
    title: String,
    description: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    last: Option<String>,
    recent_lines: Vec<String>,
    started_at: u64,
    log_file: Option<String>,
    from_code: bool,
    /// A watcher winfer keeps (see `watchers`): outlives the pane and restarts with winfer.
    persistent: bool,
    /// Running on another machine, for that machine's pane shown here: (peer, its pane id).
    remote: Option<(String, String)>,
    /// The paired machine whose disk has `log_file`: it can't be read here.
    host: Option<String>,
    /// The end of that log, as the machine last sent it ([`Cmd::TaskTail`], or `bg.tail` for
    /// what runs for its pane there).
    host_tail: Option<String>,
}

impl HeaderBgItem {
    /// The last `n` lines of its log, from this disk or as its machine sent them.
    fn log_lines(&self, n: usize) -> Vec<String> {
        match (&self.host, &self.log_file) {
            (Some(_), _) => self.host_tail.as_deref().map(|t| tail_lines(t, n)).unwrap_or_default(),
            (None, Some(path)) => bg_log_tail(path, n),
            (None, None) => Vec::new(),
        }
    }

    /// What its expanded row shows: the log's end, else the last lines it reported.
    fn output_lines(&self) -> Vec<String> {
        let lines = self.log_lines(BG_OUTPUT_LINES);
        if !lines.is_empty() {
            return lines;
        }
        self.recent_lines.iter().rev().take(BG_OUTPUT_LINES).rev().cloned().collect()
    }
}

/// A machine's answer to `bg.tail`: the output's end and its log's path there, or why there's none.
pub(super) type BgTail = Result<(String, Option<String>), String>;

fn bg_tail_answer(answer: Result<Value, String>, machine: &str) -> BgTail {
    match answer {
        Ok(m) if m["t"] == "ack" && m["ok"] == true => Ok((m["tail"].as_str().unwrap_or_default().to_string(), m["log"].as_str().map(str::to_string))),
        Ok(m) => Err(m["error"].as_str().unwrap_or("It didn't work.").to_string()),
        // An older winfer drops the request without a word.
        Err(_) => Err(format!("No answer from {machine}. Its winfer may need an update.")),
    }
}

/// Lines of output an expanded background row shows.
const BG_OUTPUT_LINES: usize = 12;

fn pane_header_cursor(archived: bool, dragging: bool) -> Option<CursorStyle> {
    (!archived).then_some(if dragging { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
}

/// The last `n` non-empty lines of a log's text as a terminal would show them: color codes
/// dropped, and a line a progress bar redrew (`\r`) only as it ended.
fn tail_lines(text: &str, n: usize) -> Vec<String> {
    let mut out: Vec<String> = text
        .lines()
        .rev()
        .map(|l| strip_ansi(l.rsplit('\r').find(|part| !part.trim().is_empty()).unwrap_or("")).trim_end().to_string())
        .filter(|l| !l.trim().is_empty())
        .take(n)
        .collect();
    out.reverse();
    out
}

/// `text` without ANSI escape sequences (colors, cursor moves).
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            // Parameters, then one final letter (or ~).
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() || c == '~' {
                    break;
                }
            }
        } else {
            chars.next();
        }
    }
    out
}

/// The last `n` lines of a background shell's or watcher's log file (reads only its final 16 KB).
fn bg_log_tail(path: &str, n: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return Vec::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    if f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024))).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    tail_lines(&String::from_utf8_lossy(&buf), n)
}

/// `WINFER_NATIVE_BG_DEMO`: the value, when the development aid is on.
#[cfg(debug_assertions)]
fn bg_demo() -> Option<String> {
    std::env::var("WINFER_NATIVE_BG_DEMO").ok()
}

/// Made-up running tasks for [`bg_demo`] (`shell`: only one shell).
#[cfg(debug_assertions)]
fn bg_demo_items() -> Vec<HeaderBgItem> {
    let now = crate::code::state::now_ms();
    let item = |id: &str, title: &str, ago_ms: u64| HeaderBgItem {
        id: id.into(), title: title.into(), description: None, agent: None, model: None, last: None, recent_lines: Vec::new(),
        started_at: now.saturating_sub(ago_ms), log_file: None, from_code: false, persistent: false, remote: None, host: None, host_tail: None,
    };
    let mut out = Vec::new();
    let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    out.push(HeaderBgItem {
        recent_lines: lines(&["   Compiling winfer-core v0.9.0", "   Compiling winfer-app v0.9.0", "    Finished `dev` profile in 38.2s", "warning: 2 warnings emitted"]),
        ..item("demo-shell-1", "cargo build -p winfer-app", 72_000)
    });
    if bg_demo().as_deref() == Some("shell") {
        out[0].title = "cd \"/Users/rickyperlick/Coding/winfer\" && cargo build".into();
        out[0].started_at = now.saturating_sub(8_000);
        out[0].recent_lines = Vec::new();
        return out;
    }
    out.push(HeaderBgItem { last: Some("ready in 412 ms".into()), ..item("demo-shell-2", "pnpm dev --port 5173", 843_000) });
    out.push(HeaderBgItem {
        agent: Some("claude".into()), model: Some("claude-sonnet-5-5".into()), from_code: true,
        recent_lines: lines(&["Reading native/crates/winfer-app/src/ui/settings.rs"]),
        ..item("demo-agent-1", "Explore settings page", 161_000)
    });
    out.push(HeaderBgItem { agent: Some("codex".into()), from_code: true, ..item("demo-agent-2", "Review diff", 4_000) });
    out.push(HeaderBgItem { persistent: true, last: Some("gh run watch 1482".into()), ..item("demo-watch-1", "Nebula release run", 380_000) });
    out
}

fn bg_clock(ms: u64) -> String {
    let s = ms / 1000;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    if h > 0 { format!("{h}:{m:02}:{:02}", s % 60) } else { format!("{m}:{:02}", s % 60) }
}

#[derive(Default)]
pub(super) struct PaneMeters {
    /// How full each pane's context window is (`Context` in usage.ts).
    pub context: HashMap<String, Value>,
    /// What a pane's agent says it spent this session (winfer code).
    pub spend: HashMap<String, Value>,
    /// Logged spend by worktree folder and by agent session.
    pub by_dir: HashMap<String, Value>,
    pub by_session: HashMap<String, Value>,
    seconds: u64,
}

/// "Opus 5.5: $1.20 · 1.4M tokens" lines, for a tooltip.
pub fn cost_breakdown(usage: &Value, place: &str) -> String {
    let mut lines = vec![format!("At API prices, {} model calls {place}:", usage["calls"])];
    for m in usage["models"].as_array().into_iter().flatten() {
        let tokens: f64 = ["input", "output", "cacheRead", "cacheWrite"].iter().filter_map(|k| m[*k].as_f64()).sum();
        let cost = if m["priced"] == false { "no known price".to_string() } else { format_cost(m["cost"].as_f64().unwrap_or(0.0)) };
        lines.push(format!("{}: {cost} · {} tokens", m["model"].as_str().unwrap_or_default(), format_tokens(tokens)));
    }
    lines.join("\n")
}

/// A ring filling clockwise with the used share of the context window and its percent (no sign) inside.
pub(crate) fn context_ring(fraction: f64, color: Hsla, text: Hsla, size: f32, mono: SharedString, c: Colors) -> Div {
    let fraction = fraction.clamp(0.0, 1.0) as f32;
    let track = c.border_strong;
    let stroke = (size / 10.0).max(2.0);
    let arcs = canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let center = bounds.center();
        let radius = (bounds.size.width.min(bounds.size.height) - px(stroke)) / 2.0;
        // The track (a full circle), then the used arc from 12 o'clock, clockwise.
        let mut arc = |to: f32, color: Hsla| {
            let steps = ((to * 64.0).ceil() as usize).max(2);
            let mut path = PathBuilder::stroke(px(stroke));
            for i in 0..=steps {
                let angle = to * i as f32 / steps as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                let p = point(center.x + radius * angle.cos(), center.y + radius * angle.sin());
                if i == 0 { path.move_to(p) } else { path.line_to(p) }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        };
        arc(1.0, track);
        if fraction > 0.0 {
            arc(fraction, color);
        }
    }).absolute().size_full();
    // The number spans the ring's full width and is centered by text alignment (on its exact shaped
    // width) rather than as a flex item, whose box width gets rounded to whole pixels and shifts the
    // glyph off the ring's center.
    div().relative().size(px(size)).flex_shrink_0()
        .child(arcs)
        .child(div().absolute().inset_0().flex().flex_col().justify_center().text_center().font_family(mono).text_size(px(size / 3.0)).font_weight(FontWeight::SEMIBOLD).text_color(text).child(format!("{}", (fraction * 100.0).round())))
}

fn norm_dir(dir: &str) -> String {
    let d = dir.replace('\\', "/");
    if d.len() > 1 { d.trim_end_matches('/').to_string() } else { d }
}

impl Root {
    /// Context and spend from a `usage://report` (the status line, winfer code).
    pub(super) fn note_pane_report(&mut self, payload: &Value) {
        let Some(pane) = payload["paneId"].as_str() else { return };
        if payload["report"]["context"].is_object() {
            self.meters.context.insert(pane.to_string(), payload["report"]["context"].clone());
        }
        if payload["report"]["spend"].is_object() {
            self.meters.spend.insert(pane.to_string(), payload["report"]["spend"].clone());
        }
    }

    /// Every second: Codex and OpenCode context, read from their logs; pane costs while shown.
    pub(super) fn tick_meters(&mut self, cx: &mut Context<Self>) {
        self.meters.seconds += 1;
        let t = self.meters.seconds;
        let s = self.state.read(cx);
        let panes: Vec<Pane> = s.all_panes().cloned().collect();
        let show_cost = s.show_pane_cost;
        for pane in &panes {
            let poll = match pane.provider.as_str() {
                "codex" => t == 3 || (t % 30 == 0 && pane.status == AgentStatus::Working),
                "opencode" => t == 3 || t % 20 == 0,
                _ => false,
            };
            if poll {
                self.refresh_context(pane.clone(), cx);
            }
            if show_cost && pane.provider != "winfer" && !self.meters.spend.contains_key(&pane.id) && (t == 2 || (t % 30 == 0 && pane.status == AgentStatus::Working)) {
                self.refresh_cost(pane, cx);
            }
        }
    }

    /// A pane's agent changed status: its numbers likely moved.
    pub(super) fn on_meter_status(&mut self, pane: &str, cx: &mut Context<Self>) {
        let Some(pane) = self.state.read(cx).pane(pane).cloned() else { return };
        if pane.provider == "codex" {
            let p = pane.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                let _ = this.update(cx, |this, cx| this.refresh_context(p, cx));
            })
            .detach();
        }
        if self.state.read(cx).show_pane_cost {
            self.refresh_cost(&pane, cx);
        }
    }

    fn refresh_context(&mut self, pane: Pane, cx: &mut Context<Self>) {
        let id = pane.id.clone();
        cx.spawn(async move |this, cx| {
            let found = match pane.provider.as_str() {
                "codex" => tauri::async_runtime::spawn(usage_backend::usage_codex_context(pane.session_id.clone(), pane.cwd.clone())).await.ok().flatten(),
                _ => tauri::async_runtime::spawn(usage_backend::usage_opencode_context(pane.cwd.clone())).await.ok().flatten(),
            };
            let Some(context) = found.and_then(|c| serde_json::to_value(c).ok()) else { return };
            let _ = this.update(cx, |this, cx| {
                this.meters.context.insert(id, context);
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_cost(&mut self, pane: &Pane, cx: &mut Context<Self>) {
        let dir = pane.worktree.as_ref().map(|t| norm_dir(&t.path));
        let session = pane.session_id.clone().filter(|_| dir.is_none());
        if dir.is_none() && session.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let app = backend::app().clone();
            let found = match (&dir, &session) {
                (Some(d), _) => tauri::async_runtime::spawn(usage_history::usage_dirs(app, vec![d.clone()])).await,
                (_, Some(s)) => tauri::async_runtime::spawn(usage_history::usage_sessions(app, vec![s.clone()])).await,
                _ => return,
            };
            let Some(usage) = found.ok().and_then(Result::ok).and_then(|v| serde_json::to_value(v).ok()).and_then(|v| v.as_array()?.first().cloned()) else { return };
            let _ = this.update(cx, |this, cx| {
                match (dir, session) {
                    (Some(d), _) => this.meters.by_dir.insert(d, usage),
                    (_, Some(s)) => this.meters.by_session.insert(s, usage),
                    _ => None,
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// A pane's cost in its header, when turned on in Settings → Usage.
    fn pane_cost(&self, pane: &Pane, c: Colors, cx: &App) -> Option<AnyElement> {
        if !self.state.read(cx).show_pane_cost {
            return None;
        }
        let mono = crate::fonts::mono(cx);
        let chip = |id: String, text: String, sub: String, tip: String| {
            div().id(SharedString::from(id)).flex().flex_shrink_0().items_center().gap_1().font_family(mono.clone()).text_size(T_XS).text_color(c.muted)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(Icon::new(IconName::Coins).size(px(11.0)).text_color(c.subtle))
                .child(text)
                .child(div().text_color(c.subtle).child(sub))
                .into_any_element()
        };
        if let Some(spend) = self.meters.spend.get(&pane.id) {
            let (input, output, cached) = (spend["input"].as_f64().unwrap_or(0.0), spend["output"].as_f64().unwrap_or(0.0), spend["cached"].as_f64().unwrap_or(0.0));
            let cost = spend["cost"].as_f64();
            if input + output == 0.0 && cost.unwrap_or(0.0) == 0.0 {
                return None;
            }
            let estimated = spend["estimated"] == true;
            let mut tip = vec![
                format!("This session{}", if cost.is_some() { ", at API prices:" } else { ":" }),
                format!("{} in ({} cached) · {} out", format_tokens(input), format_tokens(cached), format_tokens(output)),
                cost.map_or("No price reported (billed to your plan)".to_string(), |v| format!("Cost: {} (your plan may cover it)", format_cost(v))),
            ];
            if estimated {
                tip.push(format!("Estimated at {}'s API prices; other models and service tiers may differ.", spend["model"].as_str().unwrap_or_default()));
            }
            let text = cost.map_or("—".to_string(), |v| format!("{}{}", if estimated { "≈" } else { "" }, format_cost(v)));
            return Some(chip(format!("cost-{}", pane.id), text, format!("· {}", format_tokens(input + output)), tip.join("\n")));
        }
        if pane.provider == "winfer" {
            return None;
        }
        let (usage, place) = match (&pane.worktree, &pane.session_id) {
            (Some(t), _) => (self.meters.by_dir.get(&norm_dir(&t.path)), "in this worktree"),
            (None, Some(s)) => (self.meters.by_session.get(s), "in this session"),
            _ => return None,
        };
        let usage = usage.filter(|u| u["calls"].as_u64().unwrap_or(0) > 0)?;
        let cost = usage["cost"].as_f64().unwrap_or(0.0);
        let text = if usage["priced"] == true || cost > 0.0 { format_cost(cost) } else { "—".into() };
        Some(chip(format!("cost-{}", pane.id), text, format!("· {}", format_tokens(usage["tokens"].as_f64().unwrap_or(0.0))), cost_breakdown(usage, place)))
    }

    /// Confirms closing a thread from an Overview tile (same guard as sidebar close).
    pub(super) fn confirm_close_thread(
        &self,
        task_id: &str,
        title: &str,
        sub_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tid = task_id.to_string();
        let worktrees = self.thread_worktrees(task_id, cx);
        if worktrees.is_empty() && sub_count == 0 {
            let detail = close_thread_confirm_detail(title, sub_count);
            self.confirm("Close thread", detail, "Close thread", window, cx, move |this, cx| {
                this.close_task_with(&tid, false, cx);
            });
            return;
        }
        // One close for every thread; its agents and worktrees are asked about in the same dialog.
        let mut detail = format!("Close thread “{title}”.");
        if sub_count > 0 {
            detail.push_str(&format!(" Its {sub_count} other agent{} can close with it or keep running.", if sub_count == 1 { "" } else { "s" }));
        }
        if !worktrees.is_empty() {
            let what = match worktrees.as_slice() {
                [w] => format!("its worktree {} and the branch {}{}", w.path, w.branch, w.machine.as_ref().map_or_else(String::new, |m| format!(" on {m}"))),
                many => format!("its {} worktrees and their branches{}", many.len(), super::home::worktree_machines(many)),
            };
            detail.push_str(&format!(" Remove {what} too? Unmerged work in a removed worktree is lost."));
        }
        // (label, keep agents, remove worktrees)
        let mut options: Vec<(&str, bool, bool)> = Vec::new();
        match (sub_count > 0, !worktrees.is_empty()) {
            (false, _) => {
                options.push(("Close, keep worktree", false, false));
                options.push(("Close and remove worktree", false, true));
            }
            (true, false) => {
                options.push(("Close thread and agents", false, false));
                options.push(("Close thread, keep agents", true, false));
            }
            (true, true) => {
                options.push(("Close all, keep worktrees", false, false));
                options.push(("Close all and remove worktrees", false, true));
                options.push(("Close thread, keep agents", true, false));
            }
        }
        let mut buttons: Vec<PromptButton> = options
            .iter()
            .enumerate()
            .map(|(i, (label, _, _))| if i == 0 { PromptButton::Ok((*label).into()) } else { PromptButton::Other((*label).into()) })
            .collect();
        buttons.push(PromptButton::Cancel("Cancel".into()));
        let answer = window.prompt(PromptLevel::Warning, "Close thread", Some(&detail), &buttons, cx);
        cx.spawn(async move |this, cx| {
            if let Some(&(_, keep_agents, remove)) = answer.await.ok().and_then(|i| options.get(i)) {
                let _ = this.update(cx, |this, cx| this.close_thread_with(&tid, keep_agents, remove, cx).detach());
            }
        })
        .detach();
    }

    /// Confirms archiving a thread's main pane(s) from Overview without cancelling the task or
    /// killing hidden sub-threads (agents remain alive in Archive and return on Restore).
    pub(super) fn confirm_archive_thread(
        &self,
        task_id: &str,
        title: &str,
        sub_count: usize,
        remote_pane: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tid = task_id.to_string();
        let detail = archive_thread_confirm_detail(title, sub_count, remote_pane.as_ref().map(|(_, m)| m.as_str()));
        self.confirm("Archive thread", detail, "Archive", window, cx, move |this, cx| {
            if let Some((mirror_pid, _)) = remote_pane {
                if let Some(remote) = this.state.read(cx).pane(&mirror_pid).and_then(|p| p.remote.clone()) {
                    this.remote_archive(&remote.peer, &remote.pane, false, cx);
                }
                return;
            }
            if let Some((peer, rpane)) = this.task(&tid).and_then(|t| {
                (t.mode == TaskMode::Remote).then(|| t.machine.clone().zip(t.remote_pane.clone())).flatten()
            }) {
                this.remote_archive(&peer, &rpane, false, cx);
                return;
            }
            let live_ids: Vec<(String, String, String)> = {
                let s = this.state.read(cx);
                this.task(&tid)
                    .map(|t| {
                        t.panes
                            .iter()
                            .filter_map(|pid| s.pane(pid).filter(|p| !p.archived))
                            .map(|p| (p.id.clone(), p.workspace_id.clone(), p.provider.clone()))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            if live_ids.is_empty() {
                return;
            }
            this.update_state(cx, |s| {
                for (pid, ws_id, provider) in &live_ids {
                    let name = s.provider_name(provider);
                    s.archive_pane(pid);
                    s.log_activity(ws_id, format!("Archived {name}"), Some(provider.clone()));
                }
            });
        });
    }

    /// A new session right next to an Overview thread tile (a chat: a new thread beside it).
    fn split_from_thread_tile(&mut self, tile_id: &str, workspace_id: Option<&str>, dir: SplitDir, window: &mut Window, cx: &mut Context<Self>) {
        let (ws_id, provider) = {
            let s = self.state.read(cx);
            let ws = workspace_id.filter(|wid| s.workspaces.iter().any(|w| w.id == *wid && w.is_user_workspace())).map(str::to_string);
            (ws, s.default_provider_id())
        };
        let beside = super::thread_first::Beside { tile: tile_id.to_string(), dir };
        self.open_session(&provider, crate::model::AddPane { workspace_id: ws_id, ..Default::default() }, Some(beside), window, cx);
    }

    /// The "…" menu's actions for a normal pane.
    fn header_menu(&self, pane: &Pane, cx: &App) -> Vec<MenuItem> {
        let target = PaneRef::Id(pane.id.clone());
        let rename = pane.id.clone();
        let mut items = vec![MenuItem::run("Rename…", move |this, window, cx| {
            this.start_rename(&rename, window, cx);
            this.sidebar.rename_in_header = true;
        })];
        if let Some(wt) = &pane.worktree {
            let path = wt.path.clone();
            items.push(MenuItem::command("Show changes", Command::ShowChanges(target.clone())));
            items.push(MenuItem::command(format!("Merge into {}", wt.base), Command::MergeWorktree(target.clone())));
            items.push(MenuItem::run(if cfg!(target_os = "macos") { "Reveal worktree in Finder" } else { "Show worktree in Explorer" }, move |_, _, _| sidebar::reveal_path(&path)));
            items.push(MenuItem::command("Discard worktree", Command::DiscardWorktree(target.clone())).danger());
        }
        items.push(MenuItem::command("Open in code editor", Command::EditorOpen { target: Some(target.clone()), editor: None }));
        items.push(MenuItem::commands("Change model…", vec![Command::Focus(target.clone()), Command::Overlay { overlay: Overlay::Model, provider: None }]));
        items.extend(self.convert_step(pane, cx));
        let archived = pane.remote.as_ref().and_then(|r| self.remote_pane_archived(r)).unwrap_or(pane.archived);
        if archived {
            items.push(MenuItem::command("Restore from archive", Command::Archive { target: target.clone(), restore: true }));
        } else {
            items.push(MenuItem::command("Zoom", Command::Zoom(target.clone())));
            items.push(MenuItem::commands("Split right", vec![Command::Focus(target.clone()), Command::Split { dir: SplitDir::Row }]));
            let note = pane.id.clone();
            items.push(MenuItem::run("Pane note…", move |this, window, cx| {
                let at = window.mouse_position();
                this.toggle_pane_note(&note, at, window, cx)
            }));
            if self.can_fold_back(pane) {
                let fold = pane.id.clone();
                items.push(MenuItem::run("Fold back into thread", move |this, _, cx| this.fold_back_pane(&fold, cx)));
            }
            items.push(MenuItem::command("Archive", Command::Archive { target: target.clone(), restore: false }));
        }
        items.push(MenuItem::command("Close", Command::Close(target)).danger());
        items
    }

    /// The "…" menu's actions for an Overview thread tile, wired to the thread's main pane (or the
    /// drilled-in sub-thread's pane) with capability filtering and confirmation for destructive Main actions.
    fn thread_header_menu(
        &self,
        task_id: &str,
        tile_id: &str,
        title: &str,
        workspace_id: Option<&str>,
        active_pane: Option<&Pane>,
        drilled: bool,
        sub_count: usize,
        diff_pane_id: Option<&str>,
        local_folder: Option<&str>,
        remote_machine: Option<&str>,
        caps: ThreadHeaderCapabilities,
        zoomed: bool,
        cx: &App,
    ) -> Vec<MenuItem> {
        let mut items = Vec::new();
        let focus_tid = task_id.to_string();
        items.push(MenuItem::run("Open full thread", move |this, _, cx| {
            this.focus_thread_from_overview(&focus_tid, cx);
        }));
        if drilled {
            let back_tid = task_id.to_string();
            items.push(MenuItem::run("Back to Main", move |this, _, cx| {
                this.exit_overview_sub_thread(&back_tid, cx);
            }));
        }
        items.push(MenuItem::Separator);

        if caps.can_rename {
            if drilled && let Some(p) = active_pane {
                let pid = p.id.clone();
                items.push(MenuItem::run("Rename…", move |this, window, cx| {
                    this.start_rename(&pid, window, cx);
                    this.sidebar.rename_in_header = true;
                }));
            } else {
                let tid = task_id.to_string();
                let main_pid = active_pane.filter(|p| p.remote.is_none()).map(|p| p.id.clone());
                items.push(MenuItem::run("Rename…", move |this, window, cx| {
                    this.start_rename_task(&tid, main_pid.clone(), window, cx);
                }));
            }
        }

        // The shown agent's worktree, and on Main the other agents' too.
        if let Some(task) = self.task(task_id) {
            let shown = active_pane.map(|p| p.id.as_str());
            for (id, label) in thread_merge_targets(self.state.read(cx), task, shown) {
                items.push(MenuItem::command(label, Command::MergeWorktree(PaneRef::Id(id))));
            }
        }
        if let Some(p) = active_pane.filter(|p| p.remote.is_none())
            && let Some(wt) = &p.worktree
        {
            let target = PaneRef::Id(p.id.clone());
            let path = wt.path.clone();
            items.push(MenuItem::command("Show changes", Command::ShowChanges(target.clone())));
            items.push(MenuItem::run(
                if cfg!(target_os = "macos") { "Reveal worktree in Finder" } else { "Show worktree in Explorer" },
                move |_, _, _| sidebar::reveal_path(&path),
            ));
            items.push(MenuItem::command("Discard worktree", Command::DiscardWorktree(target)).danger());
        } else if caps.can_diff && let Some(dpid) = diff_pane_id {
            items.push(MenuItem::command("Show changes", Command::ShowChanges(PaneRef::Id(dpid.to_string()))));
        }

        if caps.can_open_editor {
            if let Some(p) = active_pane.filter(|p| p.remote.is_none()) {
                items.push(MenuItem::command(
                    "Open in code editor",
                    Command::EditorOpen { target: Some(PaneRef::Id(p.id.clone())), editor: None },
                ));
            } else if let Some(path) = local_folder {
                let path = path.to_string();
                items.push(MenuItem::run("Open in code editor", move |this, _, cx| {
                    let editor = this.state.read(cx).editor.clone();
                    this.open_in_editor(path.clone(), editor, cx);
                }));
            }
        }

        if caps.can_change_model {
            let tile_ref = PaneRef::Id(tile_id.to_string());
            items.push(MenuItem::commands(
                "Change model…",
                vec![Command::Focus(tile_ref), Command::Overlay { overlay: Overlay::Model, provider: None }],
            ));
        }

        items.extend(active_pane.and_then(|p| self.convert_step(p, cx)));

        if caps.can_zoom {
            items.push(MenuItem::command(
                if zoomed { "Restore tile" } else { "Zoom" },
                Command::Zoom(PaneRef::Id(tile_id.to_string())),
            ));
        }
        if caps.can_split {
            let split_tile = tile_id.to_string();
            let split_ws = workspace_id.map(str::to_string);
            items.push(MenuItem::run("Split right", move |this, window, cx| {
                this.split_from_thread_tile(&split_tile, split_ws.as_deref(), SplitDir::Row, window, cx);
            }));
        }
        if caps.can_note && let Some(p) = active_pane {
            let note = p.id.clone();
            items.push(MenuItem::run("Pane note…", move |this, window, cx| {
                let at = window.mouse_position();
                this.toggle_pane_note(&note, at, window, cx);
            }));
        }

        if drilled && let Some(p) = active_pane {
            let pid = p.id.clone();
            if p.headless && !p.archived {
                items.push(MenuItem::run("Pop out into pane", move |this, window, cx| {
                    this.pop_out_pane(&pid, window, cx);
                }));
            } else if self.can_fold_back(p) {
                items.push(MenuItem::run("Fold back into thread", move |this, _, cx| {
                    this.fold_back_pane(&pid, cx);
                }));
            }
        }

        match caps.archive {
            HeaderArchiveKind::Pane { archived } => {
                if let Some(p) = active_pane {
                    let pid = p.id.clone();
                    let back_tid = task_id.to_string();
                    if archived {
                        items.push(MenuItem::command(
                            "Restore from archive",
                            Command::Archive { target: PaneRef::Id(pid), restore: true },
                        ));
                    } else {
                        items.push(MenuItem::run(
                            if drilled { "Archive sub-agent" } else { "Archive" },
                            move |this, window, cx| {
                                this.execute(Command::Archive { target: PaneRef::Id(pid.clone()), restore: false }, window, cx);
                                if drilled {
                                    this.exit_overview_sub_thread(&back_tid, cx);
                                }
                            },
                        ));
                    }
                }
            }
            HeaderArchiveKind::ThreadConfirm => {
                let tid = task_id.to_string();
                let tname = title.to_string();
                let remote_info = active_pane
                    .filter(|p| p.remote.is_some())
                    .map(|p| (p.id.clone(), remote_machine.unwrap_or("remote machine").to_string()));
                items.push(MenuItem::run("Archive thread…", move |this, window, cx| {
                    this.confirm_archive_thread(&tid, &tname, sub_count, remote_info.clone(), window, cx);
                }));
            }
            HeaderArchiveKind::None => {}
        }

        match caps.close {
            HeaderCloseKind::Pane => {
                if let Some(p) = active_pane {
                    let pid = p.id.clone();
                    let back_tid = task_id.to_string();
                    items.push(
                        MenuItem::run(if drilled { "Close sub-agent" } else { "Close" }, move |this, window, cx| {
                            this.execute(Command::Close(PaneRef::Id(pid.clone())), window, cx);
                            if drilled {
                                this.exit_overview_sub_thread(&back_tid, cx);
                            }
                        })
                        .danger(),
                    );
                }
            }
            HeaderCloseKind::ThreadConfirm => {
                let tid = task_id.to_string();
                let tname = title.to_string();
                items.push(MenuItem::Separator);
                items.push(
                    MenuItem::run("Close thread…", move |this, window, cx| {
                        this.confirm_close_thread(&tid, &tname, sub_count, window, cx);
                    })
                    .danger(),
                );
            }
            HeaderCloseKind::None => {}
        }

        items
    }

    /// The Single Spatial Island pane header for a normal pane tile.
    pub(super) fn render_header(&self, pane: &Pane, width: f32, zoomed: bool, c: &Colors, cx: &mut Context<Self>) -> AnyElement {
        self.render_header_subject(HeaderSubject::Pane(pane), width, zoomed, c, cx)
    }

    /// The Single Spatial Island pane header reused identically for an Overview thread tile.
    pub(super) fn render_thread_header(
        &self,
        data: ThreadHeaderData<'_>,
        width: f32,
        zoomed: bool,
        c: &Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_header_subject(HeaderSubject::Thread(data), width, zoomed, c, cx)
    }

    /// Shared Single Spatial Island pane header: one floating frosted capsule inset 8px from the top,
    /// left, and right edges of the tile. Left: provider badge + live status dot and a two-line
    /// identity/metadata stack. Right: live bg tasks, dev server launch, telemetry pill, divider,
    /// and action icons.
    fn render_header_subject(
        &self,
        subject: HeaderSubject<'_>,
        width: f32,
        zoomed: bool,
        c: &Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = *c;
        // A subagent's chat open in this header's view, or a thread's drilled sub-thread, turns
        // the title into a breadcrumb.
        let sub_view = match &subject {
            HeaderSubject::Pane(pane) => self.code_views.get(&pane.id).cloned(),
            HeaderSubject::Thread(t) => self.overview_tile_active_code_view(&t.task.id, cx),
        };
        if let Some(v) = &sub_view {
            v.update(cx, |v, _| v.host_header = true);
        }
        let sub_crumb = sub_view.as_ref().and_then(|v| v.read(cx).sub_crumb(c, cx).map(|s| (v.clone(), s)));
        // A thread another one split off (split_threads.rs): "from <that thread>", a link to it.
        let split_from = match &subject {
            HeaderSubject::Thread(t) => self.split_from_link(t.task, c, cx),
            HeaderSubject::Pane(_) => None,
        };
        // The logo of the model it runs on now (`thread_mark`): the shown pane's, else the thread's.
        let mark = match &subject {
            HeaderSubject::Pane(pane) => pane_mark(pane).to_string(),
            HeaderSubject::Thread(t) => t.active_pane.map(|p| pane_mark(p).to_string())
                .or_else(|| t.item.models.first().map(|m| m.mark.clone()))
                .unwrap_or_else(|| t.provider.to_string()),
        };
        let root = cx.entity();
        // Collapse by tile width: <340 secondary actions go to the "…" menu, <230 the title and the
        // rest of the actions too, <150 nothing more: avatar, "…" and close stay.
        let (compact, narrow) = (width < 340.0, width < 230.0);
        let s = self.state.read(cx);
        let keys = |cmd: Command| commands::keys_for(&cmd, s).map_or(String::new(), |k| format!(" ({k})"));
        let (zoom_keys, split_keys, close_keys) = (
            keys(Command::Zoom(PaneRef::Focused)),
            keys(Command::Split { dir: SplitDir::Row }),
            keys(Command::Close(PaneRef::Focused)),
        );
        let mono = crate::fonts::mono(cx);
        let pill_bg = if c.light { Hsla { a: 0.055, ..c.fg } } else { Hsla { a: 0.07, ..c.fg } };

        // Extract unified header model from either a normal Pane or an Overview Thread tile.
        let (
            id,
            rename_key,
            label,
            provider,
            status,
            focused,
            archived_drag_lock,
            workspace_name,
            remote_badge,
            progress,
            active_pane,
            diff_pane_id,
            diff_stats,
            bg_pane_id,
            caps,
            thread_ctx,
        ) = match &subject {
            HeaderSubject::Pane(pane) => {
                let id = pane.id.clone();
                let label = s.pane_label(pane);
                let workspace_name = (s.view() == View::Overview)
                    .then(|| s.workspaces.iter().find(|w| w.id == pane.workspace_id && !w.is_no_project()).map(|w| w.name.clone()))
                    .flatten();
                let focused = s.focused_pane_id.as_deref() == Some(&pane.id);
                let progress = (pane.provider != "shell")
                    .then(|| s.progress.get(&pane.id).filter(|p| p.percent.is_some()).cloned())
                    .flatten();
                let archived = pane.remote.as_ref().and_then(|r| self.remote_pane_archived(r)).unwrap_or(pane.archived);
                let caps = ThreadHeaderCapabilities {
                    can_diff: pane.remote.is_none() && pane.worktree.is_some(),
                    can_note: true,
                    can_open_editor: true,
                    can_change_model: true,
                    can_rename: true,
                    can_split: true,
                    can_zoom: true,
                    archive: HeaderArchiveKind::Pane { archived },
                    close: HeaderCloseKind::Pane,
                };
                (
                    id.clone(),
                    id.clone(),
                    label,
                    pane.provider.clone(),
                    pane.status,
                    focused,
                    pane.archived,
                    workspace_name,
                    None,
                    progress,
                    Some(*pane),
                    (pane.remote.is_none() && pane.worktree.is_some()).then(|| pane.id.clone()),
                    None,
                    Some(pane.id.clone()),
                    caps,
                    None,
                )
            }
            HeaderSubject::Thread(t) => {
                let id = t.tile_id.to_string();
                let rename_key = if t.drilled {
                    t.active_pane.map(|p| p.id.clone()).unwrap_or_else(|| id.clone())
                } else {
                    id.clone()
                };
                let label = if t.drilled
                    && let Some(p) = t.active_pane
                {
                    s.pane_label(p)
                } else {
                    t.item.title.clone()
                };
                let workspace_name = (!t.item.is_no_project() && !t.item.workspace.is_empty()).then(|| t.item.workspace.clone());
                let focused = s.focused_pane_id.as_deref() == Some(t.tile_id);
                let progress = t
                    .active_pane
                    .filter(|p| p.provider != "shell")
                    .and_then(|p| s.progress.get(&p.id).filter(|pr| pr.percent.is_some()).cloned());
                let active_is_remote = t.active_pane.is_some_and(|p| p.remote.is_some());
                let active_archived = t
                    .active_pane
                    .map(|p| p.remote.as_ref().and_then(|r| self.remote_pane_archived(r)).unwrap_or(p.archived))
                    .unwrap_or(false);
                let local_folder = t
                    .task
                    .worktrees
                    .iter()
                    .find(|w| std::path::Path::new(w).exists())
                    .cloned()
                    .or_else(|| {
                        t.task
                            .workspace_id
                            .as_deref()
                            .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid && w.is_user_workspace()))
                            .map(|w| w.root_dir.clone())
                    });
                let provider_has_model_arg = t
                    .active_pane
                    .and_then(|p| s.providers.iter().find(|pr| pr.id == p.provider))
                    .is_some_and(|pr| pr.model_arg.is_some());
                let caps = thread_header_capabilities(
                    t.task.mode,
                    t.task.stage.open(),
                    t.drilled,
                    t.active_pane.is_some(),
                    active_is_remote,
                    active_archived,
                    t.diff_pane_id.is_some(),
                    local_folder.is_some(),
                    provider_has_model_arg,
                );
                let thread_ctx = Some((
                    t.task.id.clone(),
                    t.item.title.clone(),
                    t.task.workspace_id.clone(),
                    t.drilled,
                    t.sub_count,
                    t.item.branch.clone(),
                    t.item.is_no_project(),
                    local_folder,
                    t.remote_machine.map(str::to_string),
                ));
                (
                    id,
                    rename_key,
                    label,
                    t.provider.to_string(),
                    t.status,
                    focused,
                    false,
                    workspace_name,
                    t.remote_machine.map(str::to_string),
                    progress,
                    t.active_pane,
                    t.diff_pane_id.clone(),
                    t.diff_stats.clone(),
                    t.bg_pane_id.clone(),
                    caps,
                    thread_ctx,
                )
            }
        };

        let name = s.provider_name(&provider);
        let renaming = self
            .sidebar
            .renaming
            .as_ref()
            .filter(|(r, _)| *r == rename_key && self.sidebar.rename_in_header)
            .map(|(_, i)| i.clone());
        let is_renaming = renaming.is_some();

        let drilled_task = thread_ctx.as_ref().filter(|x| x.3).map(|x| x.0.clone());
        let crumbs = (sub_crumb.is_some() || drilled_task.is_some()).then(|| {
            let main = thread_ctx.as_ref().map_or_else(|| label.clone(), |x| x.1.clone());
            let room = (width * 0.3).clamp(60.0, 260.0);
            let (view, back_task) = (sub_view.clone(), drilled_task.clone());
            let to_main = move |window: &mut Window, cx: &mut App| {
                if let Some(v) = &view {
                    v.update(cx, |v, cx| v.open_sub(None, window, cx));
                }
                if let Some(task) = &back_task {
                    root.update(cx, |this, cx| this.exit_overview_sub_thread(task, cx));
                }
            };
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(T_MD)
                .child(crate::ui::code_view::crumb_link(SharedString::from(format!("crumb-main-{id}")), main, c, to_main))
                // The drilled sub-thread: the end, or a link while one of its subagents is open.
                .when(drilled_task.is_some(), |d| match &sub_crumb {
                    Some((v, _)) => {
                        let v = v.clone();
                        d.child(div().text_color(c.subtle).child("/")).child(crate::ui::code_view::crumb_link(SharedString::from(format!("crumb-sub-{id}")), label.clone(), c, move |window, cx| v.update(cx, |v, cx| v.open_sub(None, window, cx))))
                    }
                    None => d.child(crate::ui::code_view::crumb_end(label.clone(), String::new(), room, c)),
                })
                .children(sub_crumb.as_ref().map(|(v, s)| crate::ui::code_view::sub_segments(v, s, room, c)))
                .when(!compact, |d| d.child(div().flex_1()).children(sub_crumb.as_ref().map(|(v, s)| crate::ui::code_view::sub_status(v, s, c))))
                .into_any_element()
        });
        let title = match renaming {
            Some(input) => div()
                .flex_1()
                .min_w_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Input::new(&input))
                .into_any_element(),
            None if crumbs.is_some() => crumbs.unwrap_or_else(|| div().into_any_element()),
            None => {
                let is_thread = thread_ctx.is_some();
                let title_tip = if is_thread {
                    format!("{label}\nDouble-click to open full thread")
                } else {
                    format!("{}\nDouble-click to rename", if label == name { name.clone() } else { format!("{name}: {label}") })
                };
                let rename_id = rename_key.clone();
                let mut el = div()
                    .id(SharedString::from(format!("title-{id}")))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(T_MD)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.fg)
                    .tooltip(move |window, cx| Tooltip::new(title_tip.clone()).build(window, cx));
                if !is_thread {
                    el = el.on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        if e.click_count() == 2 {
                            this.start_rename(&rename_id, window, cx);
                            this.sidebar.rename_in_header = true;
                        }
                    }));
                }
                el.child(super::title_swap::title("head", &id, &label)).into_any_element()
            }
        };

        let button = move |key: String, icon: IconName, tip: String| {
            div()
                .id(SharedString::from(key))
                .size(crate::theme::H_BTN_SM)
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .text_color(c.subtle)
                .cursor_pointer()
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Icon::new(icon).size(crate::theme::ICON_SM))
        };

        let cost = if compact { None } else { active_pane.and_then(|p| self.pane_cost(p, c, cx)) };

        // Branch / worktree subtitle (same pill style as normal panes).
        let remote_branch = active_pane.and_then(|p| {
            p.remote.as_ref().map(|r| {
                self.connect
                    .mirrors
                    .get(&r.peer)
                    .and_then(|m| m.panes.iter().find(|mp| mp.id == r.pane))
                    .and_then(|mp| mp.branch.clone())
            })
        });
        let local_wt = active_pane
            .filter(|p| p.remote.is_none())
            .and_then(|p| p.worktree.as_ref().map(|t| (t.branch.trim_start_matches("winfer/").to_string(), t.path.clone())));
        let thread_branch = thread_ctx.as_ref().and_then(|(_, _, _, _, _, b, _, _, _)| b.clone());
        let is_no_project = thread_ctx.as_ref().is_some_and(|(_, _, _, _, _, _, np, _, _)| *np);
        let teal = crate::theme::hex(if c.light { "#0f766e" } else { "#5eead4" });

        let branch_el: Option<AnyElement> = match (remote_branch, local_wt) {
            (Some(remote), _) => {
                let b = remote.or(thread_branch);
                let (b_label, tip) = match b {
                    Some(b) => (b.trim_start_matches("winfer/").to_string(), "Its own worktree on that machine"),
                    None => ("shared folder".to_string(), "Works in the project folder there, not its own worktree"),
                };
                Some(
                    div()
                        .id(SharedString::from(format!("remote-branch-{id}")))
                        .flex()
                        .max_w(px(176.0))
                        .items_center()
                        .gap_1()
                        .text_size(T_XS)
                        .font_family(mono.clone())
                        .text_color(if b_label == "shared folder" { c.subtle } else { teal })
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .child(Icon::new(IconName::GitBranch).size(crate::theme::ICON_XS).flex_shrink_0())
                        .child(div().min_w_0().truncate().child(b_label))
                        .into_any_element(),
                )
            }
            (None, Some((b, path))) => {
                let dtarget = PaneRef::Id(diff_pane_id.clone().unwrap_or_else(|| id.clone()));
                Some(
                    div()
                        .id(SharedString::from(format!("branch-{id}")))
                        .flex()
                        .max_w(px(176.0))
                        .items_center()
                        .gap_1()
                        .rounded_full()
                        .bg(Hsla { a: 0.11, ..teal })
                        .px_1p5()
                        .py(px(0.5))
                        .font_family(mono.clone())
                        .text_size(T_XS)
                        .text_color(teal)
                        .cursor_pointer()
                        .hover(move |d| d.bg(Hsla { a: 0.20, ..teal }))
                        .tooltip(move |window, cx| Tooltip::new(format!("{path}\nClick to show changes")).build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.execute(Command::ShowChanges(dtarget.clone()), window, cx);
                        }))
                        .child(Icon::new(IconName::FolderGit2).size(crate::theme::ICON_XS).flex_shrink_0())
                        .child(div().min_w_0().truncate().child(b))
                        .into_any_element(),
                )
            }
            (None, None) => {
                if let Some(dpid) = diff_pane_id.clone()
                    && let Some(b) = thread_branch.as_deref()
                {
                    let clean = b.trim_start_matches("winfer/").to_string();
                    let dtarget = PaneRef::Id(dpid);
                    Some(
                        div()
                            .id(SharedString::from(format!("branch-{id}")))
                            .flex()
                            .max_w(px(176.0))
                            .items_center()
                            .gap_1()
                            .rounded_full()
                            .bg(Hsla { a: 0.11, ..teal })
                            .px_1p5()
                            .py(px(0.5))
                            .font_family(mono.clone())
                            .text_size(T_XS)
                            .text_color(teal)
                            .cursor_pointer()
                            .hover(move |d| d.bg(Hsla { a: 0.20, ..teal }))
                            .tooltip(|window, cx| Tooltip::new("Click to show changes").build(window, cx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.execute(Command::ShowChanges(dtarget.clone()), window, cx);
                            }))
                            .child(Icon::new(IconName::FolderGit2).size(crate::theme::ICON_XS).flex_shrink_0())
                            .child(div().min_w_0().truncate().child(clean))
                            .into_any_element(),
                    )
                } else if let Some(b) = thread_branch {
                    let clean = b.trim_start_matches("winfer/").to_string();
                    Some(
                        div()
                            .id(SharedString::from(format!("branch-{id}")))
                            .flex()
                            .max_w(px(176.0))
                            .items_center()
                            .gap_1()
                            .font_family(mono.clone())
                            .text_size(T_XS)
                            .text_color(c.subtle)
                            .child(Icon::new(IconName::GitBranch).size(crate::theme::ICON_XS).flex_shrink_0())
                            .child(div().min_w_0().truncate().child(clean))
                            .into_any_element(),
                    )
                } else if is_no_project {
                    Some(
                        div()
                            .id(SharedString::from(format!("shared-{id}")))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .font_family(mono.clone())
                            .text_size(T_XS)
                            .text_color(c.subtle)
                            .child("~")
                            .into_any_element(),
                    )
                } else {
                    Some(
                        div()
                            .id(SharedString::from(format!("shared-{id}")))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .text_size(T_XS)
                            .text_color(c.subtle)
                            .tooltip(|window, cx| Tooltip::new("Works in the project folder, not its own worktree").build(window, cx))
                            .child(Icon::new(IconName::GitBranch).size(crate::theme::ICON_XS).flex_shrink_0())
                            .child("shared folder")
                            .into_any_element(),
                    )
                }
            }
        };

        let url_el = active_pane.and_then(|p| Some((p.id.clone(), p.dev_url.clone()?))).map(|(pane, u)| {
            let open = u.clone();
            div()
                .id(SharedString::from(format!("url-{id}")))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .h(px(24.0))
                .rounded_full()
                .border_1()
                .border_color(Hsla { a: 0.28, ..c.accent })
                .bg(Hsla { a: 0.14, ..c.accent })
                .px_2()
                .text_size(T_XS)
                .font_weight(FontWeight::MEDIUM)
                .text_color(c.accent)
                .cursor_pointer()
                .hover(move |d| d.bg(Hsla { a: 0.22, ..c.accent }))
                .tooltip(move |window, cx| Tooltip::new(format!("Open {u} in the browser panel")).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.browse_from_pane(&pane, open.clone(), crate::ui::browser::OpenMode::ReuseSite, window, cx);
                }))
                .when(compact, |d| d.px_0().w(px(24.0)).justify_center())
                .when(!compact, |d| d.child("Launch"))
                .child(Icon::new(IconName::ExternalLink).size(px(10.0)))
        });

        // Menu button ("…")
        let menu_button = match &subject {
            HeaderSubject::Pane(pane) => {
                let menu_pane = (*pane).clone();
                button(format!("menu-{id}"), IconName::Ellipsis, "More".into()).on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let items = arrange(this.header_menu(&menu_pane, cx));
                    let at = point(e.position().x - px(MENU_WIDTH), e.position().y + px(10.0));
                    this.open_menu(at, None, items, cx);
                }))
            }
            HeaderSubject::Thread(_) => {
                let (m_tid, m_title, m_ws, m_drilled, m_subs, _, _, m_folder, m_remote) = thread_ctx.clone().unwrap();
                let m_tile = id.clone();
                let m_active = active_pane.cloned();
                let m_diff = diff_pane_id.clone();
                button(format!("menu-{id}"), IconName::Ellipsis, "More".into()).on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let items = this.thread_header_menu(
                        &m_tid,
                        &m_tile,
                        &m_title,
                        m_ws.as_deref(),
                        m_active.as_ref(),
                        m_drilled,
                        m_subs,
                        m_diff.as_deref(),
                        m_folder.as_deref(),
                        m_remote.as_deref(),
                        caps,
                        zoomed,
                        cx,
                    );
                    let at = point(e.position().x - px(MENU_WIDTH), e.position().y + px(10.0));
                    this.open_menu(at, None, arrange(items), cx);
                }))
            }
        };

        // Right-side action icons (exact same width collapse order as normal panes:
        // <340 hides note & archive; <230 also hides zoom & split; menu + close always stay).
        let workspace = workspace_name.clone();
        let restore_tip = format!("Put back into {}", workspace.clone().unwrap_or_else(|| "its workspace".into()));
        let actions: Vec<AnyElement> = if matches!(caps.archive, HeaderArchiveKind::Pane { archived: true })
            && let Some(p) = active_pane
        {
            let restore_target = PaneRef::Id(p.id.clone());
            vec![
                div()
                    .id(SharedString::from(format!("restore-{id}")))
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(24.0))
                    .rounded_full()
                    .border_1()
                    .border_color(c.border)
                    .bg(pill_bg)
                    .px_2p5()
                    .text_size(T_XS)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.fg)
                    .cursor_pointer()
                    .hover(move |d| d.bg(c.hover))
                    .tooltip(move |window, cx| Tooltip::new(restore_tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.execute(Command::Archive { target: restore_target.clone(), restore: true }, window, cx);
                    }))
                    .child(Icon::new(IconName::ArchiveRestore).size(px(11.5)))
                    .child("Restore")
                    .into_any_element(),
            ]
        } else {
            let mut v: Vec<AnyElement> = Vec::new();
            // Its agent, on another machine, has a private screen there now.
            if !narrow
                && let Some(r) = active_pane.and_then(|p| p.remote.clone())
                && self.connect.mirrors.get(&r.peer).is_some_and(|m| m.panes.iter().any(|p| p.id == r.pane && p.screen))
            {
                v.push(
                    button(format!("screen-{id}"), IconName::Monitor, "Watch and use this agent's screen".into())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.watch_screen(r.peer.clone(), r.pane.clone(), window, cx);
                        }))
                        .into_any_element(),
                );
            }
            if !compact && caps.can_note && let Some(p) = active_pane {
                let note_pane = p.id.clone();
                let has_note = s.pane_notes.contains_key(&note_pane);
                v.push(
                    button(format!("note-{id}"), IconName::StickyNote, if has_note { "Edit pane note".into() } else { "Add pane note".into() })
                        .when(has_note, |d| d.text_color(c.accent))
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.toggle_pane_note(&note_pane, e.position(), window, cx);
                        }))
                        .into_any_element(),
                );
            }
            if !compact {
                match caps.archive {
                    HeaderArchiveKind::Pane { archived: false } => {
                        if let Some(p) = active_pane {
                            let arch_target = PaneRef::Id(p.id.clone());
                            let drilled_tid = thread_ctx.as_ref().filter(|x| x.3).map(|x| x.0.clone());
                            v.push(
                                button(format!("archive-{id}"), IconName::Archive, "Archive: keep it running, out of the way".into())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.execute(Command::Archive { target: arch_target.clone(), restore: false }, window, cx);
                                        if let Some(tid) = drilled_tid.as_deref() {
                                            this.exit_overview_sub_thread(tid, cx);
                                        }
                                    }))
                                    .into_any_element(),
                            );
                        }
                    }
                    HeaderArchiveKind::ThreadConfirm => {
                        if let Some((tid, ttitle, _, _, sub_count, _, _, _, r_machine)) = thread_ctx.clone() {
                            let remote_info = active_pane
                                .filter(|p| p.remote.is_some())
                                .map(|p| (p.id.clone(), r_machine.unwrap_or_else(|| "remote machine".into())));
                            v.push(
                                button(format!("archive-{id}"), IconName::Archive, "Archive thread…".into())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.confirm_archive_thread(&tid, &ttitle, sub_count, remote_info.clone(), window, cx);
                                    }))
                                    .into_any_element(),
                            );
                        }
                    }
                    HeaderArchiveKind::Pane { archived: true } | HeaderArchiveKind::None => {}
                }
            }
            if !narrow && caps.can_zoom {
                let zoom_target = PaneRef::Id(id.clone());
                v.push(
                    button(
                        format!("zoom-{id}"),
                        if zoomed { IconName::Minimize2 } else { IconName::Maximize2 },
                        format!("{}{zoom_keys}", if zoomed { "Restore" } else { "Zoom" }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.execute(Command::Zoom(zoom_target.clone()), window, cx);
                    }))
                    .into_any_element(),
                );
            }
            if !narrow && caps.can_split {
                if let Some((_, _, ws_id, _, _, _, _, _, _)) = thread_ctx.clone() {
                    let split_tile = id.clone();
                    v.push(
                        button(format!("split-{id}"), IconName::Plus, format!("Split right{split_keys}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.split_from_thread_tile(&split_tile, ws_id.as_deref(), SplitDir::Row, window, cx);
                            }))
                            .into_any_element(),
                    );
                } else {
                    let split_target = PaneRef::Id(id.clone());
                    v.push(
                        button(format!("split-{id}"), IconName::Plus, format!("Split right{split_keys}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.execute(Command::Focus(split_target.clone()), window, cx);
                                this.execute(Command::Split { dir: SplitDir::Row }, window, cx);
                            }))
                            .into_any_element(),
                    );
                }
            }
            v
        };

        let close: Option<AnyElement> = match caps.close {
            HeaderCloseKind::Pane => {
                let close_id = active_pane.map(|p| p.id.clone()).unwrap_or_else(|| id.clone());
                let drilled_tid = thread_ctx.as_ref().filter(|x| x.3).map(|x| x.0.clone());
                let tip = if drilled_tid.is_some() {
                    "Close sub-agent".to_string()
                } else {
                    format!("Close{close_keys}")
                };
                Some(
                    div()
                        .id(SharedString::from(format!("close-{id}")))
                        .size(crate::theme::H_BTN_SM)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .text_color(c.subtle)
                        .cursor_pointer()
                        .hover(move |d| d.bg(Hsla { a: 0.14, ..c.danger }).text_color(c.danger))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            match drilled_tid.as_deref() {
                                Some(tid) => {
                                    this.execute(Command::Close(PaneRef::Id(close_id.clone())), window, cx);
                                    this.exit_overview_sub_thread(tid, cx);
                                }
                                None => this.close_pane_interactive(&close_id, window, cx),
                            }
                        }))
                        .child(Icon::new(IconName::X).size(crate::theme::ICON_SM))
                        .into_any_element(),
                )
            }
            HeaderCloseKind::ThreadConfirm => {
                thread_ctx.as_ref().map(|(tid, ttitle, _, _, sub_count, _, _, _, _)| {
                    let tid = tid.clone();
                    let ttitle = ttitle.clone();
                    let sub_count = *sub_count;
                    div()
                        .id(SharedString::from(format!("close-{id}")))
                        .size(crate::theme::H_BTN_SM)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .text_color(c.subtle)
                        .cursor_pointer()
                        .hover(move |d| d.bg(Hsla { a: 0.14, ..c.danger }).text_color(c.danger))
                        .tooltip(move |window, cx| Tooltip::new(format!("Close thread…{close_keys}")).build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.confirm_close_thread(&tid, &ttitle, sub_count, window, cx);
                        }))
                        .child(Icon::new(IconName::X).size(crate::theme::ICON_SM))
                        .into_any_element()
                })
            }
            HeaderCloseKind::None => None,
        };

        let drag_id = id.clone();
        let workspace_chip = workspace_name.map(|w| {
            div()
                .max_w(px(120.0))
                .flex_shrink_0()
                .truncate()
                .text_size(T_XS)
                .font_weight(FontWeight::MEDIUM)
                .text_color(c.muted)
                .child(w)
        });
        let bar = progress.as_ref().map(|p| {
            // Inset past the rounded corners so the line sits on the header's bottom edge, not around it.
            div()
                .absolute()
                .left(crate::theme::SP_5)
                .right(crate::theme::SP_5)
                .bottom_0()
                .h(px(2.0))
                .child(progress::progress_bar(Some(p), status, &c).h_full().bg(Hsla { a: if c.light { 0.08 } else { 0.10 }, ..c.fg }))
        });
        let fill = match status {
            AgentStatus::NeedsInput => crate::theme::blend(c.raised, c.warning, if c.light { 0.14 } else { 0.13 }),
            AgentStatus::Error => crate::theme::blend(c.raised, c.danger, if c.light { 0.12 } else { 0.13 }),
            _ => c.raised,
        };
        let diff_chip: Option<AnyElement> = (!compact)
            .then(|| diff_stats.filter(|d| d.adds > 0 || d.dels > 0))
            .flatten()
            .map(|st| {
                let chip = div()
                    .id(SharedString::from(format!("diff-stat-{id}")))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded_md()
                    .font_family(mono.clone())
                    .text_size(T_XS)
                    .child(div().text_color(c.success).child(format!("+{}", st.adds)))
                    .child(div().text_color(c.danger).child(format!("-{}", st.dels)));
                if caps.can_diff && let Some(dpid) = diff_pane_id.clone() {
                    chip.cursor_pointer()
                        .hover(move |d| d.bg(c.hover))
                        .tooltip(|window, cx| Tooltip::new("Show worktree changes").build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.execute(Command::ShowChanges(PaneRef::Id(dpid.clone())), window, cx);
                        }))
                        .into_any_element()
                } else {
                    chip.into_any_element()
                }
            });

        // The machine a remote thread runs on: plain text in the info line, not a chip.
        let machine_name = remote_badge.clone();
        let machine_el = || {
            machine_name.as_deref().map(|m| {
                super::machines::machine_line(c, m, 11.0).max_w(px(180.0)).text_color(c.muted)
            })
        };
        let meta_row = match status {
            AgentStatus::NeedsInput => div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_2()
                .overflow_hidden()
                .text_size(T_XS)
                .children(machine_el())
                .children(workspace_chip)
                .child(div().min_w_0().truncate().font_family(mono.clone()).text_size(T_XS).text_color(c.warning).child("Waiting for your input")),
            AgentStatus::Error => div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_2()
                .overflow_hidden()
                .text_size(T_XS)
                .children(machine_el())
                .children(workspace_chip)
                .child(div().min_w_0().truncate().font_family(mono.clone()).text_size(T_XS).text_color(c.danger).child("The process stopped with an error")),
            _ => div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_2()
                .overflow_hidden()
                .text_size(T_XS)
                .text_color(c.subtle)
                .children(machine_el())
                .children(workspace_chip)
                .children(split_from)
                .children(branch_el)
                .children(diff_chip)
                .children(cost),
        };

        let bg_chip = bg_pane_id.as_deref().filter(|_| !compact).and_then(|pid| self.render_bg_chip(pid, c, cx));
        // The divider only separates the live pills from the actions.
        let has_pills = bg_chip.is_some() || url_el.is_some();
        let group_id = SharedString::from(format!("hdr-grp-{id}"));
        let always_show_actions = matches!(caps.archive, HeaderArchiveKind::Pane { archived: true });
        let dragging = matches!(&self.drag, Some(Drag::Pane { id: drag_id, .. }) if *drag_id == id);
        let focus_on_drag = thread_ctx.is_some();
        let dbl_focus_tid = (!is_renaming).then(|| thread_ctx.as_ref().map(|x| x.0.clone())).flatten();

        div()
            .id(SharedString::from(format!("header-{id}")))
            .group(group_id.clone())
            .on_hover(cx.listener({
                let id = id.clone();
                move |this, hovered: &bool, _, cx| {
                    let now = if *hovered { Some(id.clone()) } else { this.hovered_header.clone().filter(|h| *h != id) };
                    if now != this.hovered_header {
                        this.hovered_header = now;
                        cx.notify();
                    }
                }
            }))
            .relative()
            .flex_shrink_0()
            .mx(crate::theme::SP_3)
            .mt(crate::theme::SP_3)
            .mb_0()
            .flex()
            .items_center()
            .gap(crate::theme::SP_5)
            .px(crate::theme::SP_3)
            .py(crate::theme::SP_3)
            .rounded(crate::theme::R_MD)
            .bg(fill)
            .border_1()
            .border_color(c.border)
            .when_some(pane_header_cursor(archived_drag_lock, dragging), |d, cursor| d.cursor(cursor))
            .when(!archived_drag_lock, |d| {
                d.on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    gpui_kit::base::GlobalState::suppress_text_selection(cx);
                    if focus_on_drag {
                        this.update_state(cx, |s| s.focus_pane(&drag_id));
                    }
                    this.drag = Some(Drag::Pane { id: drag_id.clone(), start: e.position, at: e.position, active: false });
                    cx.notify();
                }))
            })
            .when(archived_drag_lock, |d| {
                d.on_mouse_down(MouseButton::Left, |_, _, cx| {
                    gpui_kit::base::GlobalState::suppress_text_selection(cx);
                })
            })
            .when_some(dbl_focus_tid, |d, tid| {
                d.on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    if e.click_count() >= 2 {
                        cx.stop_propagation();
                        this.focus_thread_from_overview(&tid, cx);
                    }
                }))
            })
            .children(bar)
            // Left: provider tile (neutral surface, brand mark) + live status dot ringed by the header fill
            .child(
                div()
                    .relative()
                    .size(px(30.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::theme::R_MD)
                    .bg(c.active)
                    .child(crate::ui::code_pickers::mark(c, &mark, crate::theme::ICON / px(1.0), 1.0))
                    .child(
                        div()
                            .absolute()
                            .right(px(-3.0))
                            .bottom(px(-3.0))
                            .rounded_full()
                            .bg(fill)
                            .p(crate::theme::SP_1)
                            .child(match status {
                                AgentStatus::Working => dot_spinner(status_color(status, &c), 8.0, SharedString::from(format!("head-sp-{id}"))).into_any_element(),
                                _ => div().size(px(8.0)).rounded_full().bg(status_color(status, &c)).into_any_element(),
                            }),
                    ),
            )
            // Center: Identity two-line stack (title + remote chip, then workspace + branch/alert)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    // The title and folder line always stay: narrow tiles move actions into "…" instead.
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap_1p5()
                            .line_height(px(16.0))
                            .min_w(px(40.0))
                            .child(title),
                    )
                    .child(meta_row.line_height(px(14.0))),
            )
            // Right: Live bg tasks, dev launch, diff/cost telemetry, divider, actions
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .children(bg_chip)
                    .children(url_el)
                    .when(has_pills, |d| d.child(div().w(px(1.0)).h(px(16.0)).bg(c.border)))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(1.0))
                            .when(!focused, |d| d.opacity(0.55).group_hover(group_id.clone(), |d| d.opacity(1.0)))
                            .child(menu_button)
                            // Note, archive, zoom and split show on hover or focus; the "…" menu has them all.
                            .child(
                                div()
                                    .id(SharedString::from(format!("hdr-actions-{id}")))
                                    .items_center()
                                    .gap(px(1.0))
                                    // Not `hidden()` with a `group_hover` showing it: the pointer reaching the
                                    // header between a frame's prepaint and paint (as on restoring a zoomed
                                    // tile beneath it) painted buttons never prepainted, a GPUI panic.
                                    .when(always_show_actions || focused || self.hovered_header.as_deref() == Some(id.as_str()), |d| d.flex())
                                    .when(!(always_show_actions || focused || self.hovered_header.as_deref() == Some(id.as_str())), |d| d.hidden())
                                    .children(actions),
                            )
                            .children(close),
                    ),
            )
            .into_any_element()
    }

    /// Updates MCP `bg` task tracking for a pane from `"bg://task"` backend events.
    pub(super) fn on_bg_task(&mut self, payload: &Value, cx: &mut Context<Self>) {
        let pane_id = payload["paneId"].as_str().unwrap_or_default().to_string();
        let id = payload["id"].as_str().unwrap_or_default().to_string();
        let status = payload["status"].as_str().unwrap_or_default().to_string();
        if pane_id.is_empty() || id.is_empty() {
            return;
        }
        let list = self.bg_tasks.entry(pane_id.clone()).or_default();
        if let Some(existing) = list.iter_mut().find(|t| t.id == id) {
            existing.status = status.clone();
            if let Some(t) = payload["title"].as_str().filter(|s| !s.is_empty()) {
                existing.title = t.to_string();
            }
            if let Some(d) = payload["description"].as_str().filter(|s| !s.is_empty()) {
                existing.description = Some(d.to_string());
            }
            if let Some(l) = payload["log"].as_str().filter(|s| !s.is_empty()) {
                existing.log = Some(l.to_string());
            }
        } else if status == "running" {
            list.push(BgTask {
                id,
                title: payload["title"].as_str().unwrap_or("background task").to_string(),
                description: payload["description"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
                cmd: payload["cmd"].as_str().unwrap_or_default().to_string(),
                status,
                log: payload["log"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
                started_at: crate::code::state::now_ms(),
            });
        }
        list.retain(|t| t.status == "running");
        self.mobile_bg_changed(&pane_id, cx);
        if self.bg_popover.as_ref().is_some_and(|(p, _)| *p == pane_id) && self.running_bg_items(&pane_id, cx).is_empty() {
            self.bg_popover = None;
        }
        cx.notify();
    }

    pub(super) fn close_bg_popover(&mut self, cx: &mut Context<Self>) -> bool {
        if self.bg_popover.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// The winfer code chat behind a pane: an agent pane's, or a Home orchestrator's (hidden, no pane of its own).
    pub(super) fn chat_model(&self, pane_id: &str) -> Option<Entity<crate::code::session::CodeModel>> {
        self.code_models.get(pane_id).cloned().or_else(|| self.home_model(pane_id))
    }

    pub(super) fn has_bg_items(&self, pane_id: &str, cx: &App) -> bool {
        !self.running_bg_items(pane_id, cx).is_empty()
    }

    /// Running subagents and background shells for a pane (from both `winfer code` and winfer's MCP `bg` tool).
    fn running_bg_items(&self, pane_id: &str, cx: &App) -> Vec<HeaderBgItem> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(model) = self.chat_model(pane_id) {
            let model = model.read(cx);
            let (st, host) = (&model.state, model.remote_peer.clone());
            for t in &st.tasks {
                if t.ev.status.as_deref() != Some("running") {
                    continue;
                }
                seen.insert(t.ev.id.clone());
                let title = t.ev.title.clone().or_else(|| t.ev.description.clone()).unwrap_or_else(|| t.ev.id.clone());
                out.push(HeaderBgItem {
                    id: t.ev.id.clone(),
                    title,
                    description: t.ev.description.clone(),
                    agent: t.ev.agent.clone(),
                    model: t.ev.model.clone(),
                    last: t.ev.last.clone(),
                    recent_lines: t.recent_lines.clone(),
                    started_at: t.started_at,
                    log_file: t.ev.output_file.clone(),
                    from_code: true,
                    persistent: false,
                    remote: None,
                    host: host.clone(),
                    host_tail: st.bg_tails.get(&t.ev.id).cloned(),
                });
            }
        }
        if let Some(tasks) = self.bg_tasks.get(pane_id) {
            for t in tasks {
                if t.status != "running" || !seen.insert(t.id.clone()) {
                    continue;
                }
                out.push(HeaderBgItem {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    description: t.description.clone(),
                    agent: None,
                    model: None,
                    last: (!t.cmd.is_empty()).then(|| t.cmd.clone()),
                    recent_lines: Vec::new(),
                    started_at: t.started_at,
                    log_file: t.log.clone(),
                    from_code: false,
                    persistent: false,
                    remote: None,
                    host: None,
                    host_tail: None,
                });
            }
        }
        if let Some(supervisor) = winfer_core::watchers::get() {
            out.extend(self.watchers_of(pane_id, cx).into_iter().map(|w| HeaderBgItem {
                title: w.label(),
                log_file: Some(supervisor.log_path(&w.id).to_string_lossy().into_owned()),
                description: Some(w.description).filter(|d| !d.is_empty()),
                agent: None,
                model: None,
                last: Some(w.cmd),
                recent_lines: Vec::new(),
                started_at: w.created_at.max(0) as u64,
                from_code: false,
                persistent: true,
                remote: None,
                host: None,
                host_tail: None,
                id: w.id,
            }));
        }
        // Another machine's pane: what runs for it there (its sub-agents also come with its chat).
        if let Some(r) = self.state.read(cx).pane(pane_id).and_then(|p| p.remote.clone())
            && let Some(there) = self.connect.mirrors.get(&r.peer).and_then(|m| m.panes.iter().find(|p| p.id == r.pane))
        {
            for t in &there.background {
                let Some(id) = t["id"].as_str().filter(|id| seen.insert(id.to_string())) else { continue };
                let text = |k: &str| t[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
                let agent = (t["kind"] == "agent").then(|| text("label").unwrap_or_else(|| "agent".into()));
                let (host_tail, log_file) = match self.connect.bg_tails.get(&(r.peer.clone(), r.pane.clone(), id.to_string())) {
                    Some(Ok((tail, log))) => (Some(tail.clone()), log.clone()),
                    _ => (None, None),
                };
                out.push(HeaderBgItem {
                    id: id.to_string(),
                    title: text("title").unwrap_or_else(|| id.to_string()),
                    description: if agent.is_some() { None } else { text("detail") },
                    model: None,
                    last: text("detail"),
                    recent_lines: Vec::new(),
                    started_at: t["startedAt"].as_u64().unwrap_or_else(crate::code::state::now_ms),
                    log_file,
                    from_code: false,
                    persistent: t["label"] == "persistent",
                    remote: Some((r.peer.clone(), r.pane.clone())),
                    host: Some(r.peer.clone()),
                    host_tail,
                    agent,
                });
            }
        }
        #[cfg(debug_assertions)]
        if pane_id == crate::voice::CONDUCTOR && bg_demo().is_some() {
            out.extend(bg_demo_items());
        }
        out
    }

    /// Development aid (`WINFER_NATIVE_BG_DEMO=1`, `=shell` for a single shell): Home's chip shows
    /// made-up running tasks and its popover starts open, a shell's output expanded.
    #[cfg(debug_assertions)]
    pub(super) fn bg_popover_demo(&mut self, window: &Window) {
        if bg_demo().is_some() {
            let w = window.viewport_size().width / px(1.0);
            self.bg_popover = Some((crate::voice::CONDUCTOR.to_string(), point(px(w - 90.0), px(62.0))));
            self.bg_expanded.insert("demo-shell-1".to_string());
        }
    }

    /// Asks for the end of each output the popover shows open that's on another machine, whose
    /// files can't be read here: its chat there, or for what runs for its pane there, the machine.
    fn poll_bg_tails(&mut self, cx: &mut Context<Self>) {
        let Some((pane_id, _)) = self.bg_popover.clone() else { return };
        let model = self.chat_model(&pane_id);
        for t in self.running_bg_items(&pane_id, cx) {
            if !self.bg_expanded.contains(&t.id) {
                continue;
            }
            if let Some((peer, there)) = t.remote {
                self.ask_bg_tail(peer, there, t.id, cx);
            } else if t.from_code && t.agent.is_none() && t.host.is_some() && t.log_file.is_some()
                && let Some(model) = &model
            {
                model.update(cx, |m, cx| m.send(crate::code::protocol::Cmd::TaskTail(t.id), cx));
            }
        }
    }

    fn ask_bg_tail(&mut self, peer: String, there: String, id: String, cx: &mut Context<Self>) {
        let msg = serde_json::json!({"t": "bg.tail", "paneId": there, "taskId": id});
        let (from, key) = (peer.clone(), (peer.clone(), there, id));
        self.ask_peer(&peer, msg, std::time::Duration::from_secs(10), Box::new(move |this, answer, cx| {
            let machine = crate::connect::peer_name(&from).unwrap_or_else(|| "the other machine".into());
            let tail = bg_tail_answer(answer, &machine);
            // One missed answer doesn't wipe the output already shown.
            if tail.is_err() && this.connect.bg_tails.get(&key).is_some_and(Result::is_ok) {
                return;
            }
            this.connect.bg_tails.insert(key, tail);
            cx.notify();
        }), cx);
    }

    /// A background item's output as its row shows it here, and its log's path, for a machine
    /// that mirrors this pane (`bg.tail`); None when it isn't running.
    pub(super) fn bg_output_of(&self, pane_id: &str, id: &str, cx: &App) -> Option<(String, Option<String>)> {
        let item = self.running_bg_items(pane_id, cx).into_iter().find(|t| t.id == id)?;
        let tail = item.output_lines().join("\n");
        // Only a log on this disk: one on a third machine can't be opened through this one.
        Some((tail, item.log_file.filter(|_| item.host.is_none())))
    }

    /// Stops a running subagent (`winfer code` task) or background shell (MCP `bg` task) of a pane.
    pub(super) fn stop_bg_item(&mut self, pane_id: &str, id: &str, from_code: bool, cx: &mut Context<Self>) {
        // Another machine's: that machine stops it, and its next status drops it from the list.
        if let Some((peer, there)) = self.running_bg_items(pane_id, cx).into_iter().find(|t| t.id == id).and_then(|t| t.remote) {
            let machine = crate::connect::peer_name(&peer).unwrap_or_else(|| "the other machine".into());
            self.connect_request(&peer, serde_json::json!({"t": "bg.stop", "paneId": there, "taskId": id}), Some(format!("Couldn't stop it on {machine}")));
            self.bg_popover = None;
            cx.notify();
            return;
        }
        if from_code {
            if let Some(model) = self.chat_model(pane_id) {
                let id = id.to_string();
                model.update(cx, |m, cx| m.send(crate::code::protocol::Cmd::StopTask(id), cx));
            }
        } else {
            if winfer_core::watchers::get().and_then(|w| w.stop(id)).is_none() {
                let _ = winfer_backend::harness::bg::stop(id);
            }
            if let Some(list) = self.bg_tasks.get_mut(pane_id) {
                list.retain(|t| t.id != id);
            }
            if self.running_bg_items(pane_id, cx).is_empty() {
                self.bg_popover = None;
            }
            self.mobile_bg_changed(pane_id, cx);
        }
        cx.notify();
    }

    /// Stops a pane's background item by id, as the phone asks; false when it isn't running.
    pub(super) fn stop_bg_item_by_id(&mut self, pane_id: &str, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(from_code) = self.running_bg_items(pane_id, cx).into_iter().find(|t| t.id == id).map(|t| t.from_code) else { return false };
        self.stop_bg_item(pane_id, id, from_code, cx);
        true
    }

    /// The header's running subagents and background shells, for the phones (the pane snapshot's `background`).
    pub(super) fn mobile_bg_items(&self, pane_id: &str, cx: &App) -> Vec<Value> {
        self.running_bg_items(pane_id, cx)
            .into_iter()
            .map(|t| {
                let kind = if t.agent.is_some() { "agent" } else { "shell" };
                let label = match (&t.agent, &t.model) {
                    (Some(a), Some(m)) => format!("{a} · {}", crate::code::names::model_name(m, None)),
                    (Some(a), None) => a.clone(),
                    (None, _) if t.persistent => "persistent".to_string(),
                    (None, _) => "shell".to_string(),
                };
                let detail = if t.agent.is_some() { t.recent_lines.last().cloned().or(t.last) } else { t.description.clone().or(t.last) };
                serde_json::json!({ "id": t.id, "kind": kind, "title": t.title, "label": label, "detail": detail, "startedAt": t.started_at })
            })
            .collect()
    }

    /// The pane header's chip for running subagents, background shells and watchers: a quiet
    /// raised button (live dot, a glyph and count per kind), the accent ring while its popover is open.
    pub(super) fn render_bg_chip(&self, pane_id: &str, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::ui::kit::{self, Look, Size};
        let items = self.running_bg_items(pane_id, cx);
        if items.is_empty() {
            return None;
        }
        let agents = items.iter().filter(|t| t.agent.is_some()).count();
        let watchers = items.iter().filter(|t| t.persistent).count();
        let shells = items.len() - agents - watchers;
        let open = self.bg_popover.as_ref().is_some_and(|(p, _)| p == pane_id);
        let mut parts = Vec::new();
        if agents > 0 {
            parts.push(format!("{agents} sub-agent{}", if agents == 1 { "" } else { "s" }));
        }
        if shells > 0 {
            parts.push(format!("{shells} background shell{}", if shells == 1 { "" } else { "s" }));
        }
        let watcher_word = if watchers == 1 { "watcher" } else { "watchers" };
        if watchers > 0 {
            parts.push(format!("{watchers} persistent {watcher_word}{}", if pane_id == super::schedule::ORPHANS { " without a pane" } else { "" }));
        }
        let tip = format!("{} running\nClick for details", parts.join(" · "));
        let pid = pane_id.to_string();
        let mono = crate::fonts::mono(cx);
        // Green while something runs; amber when only watchers do (they outlive the thread).
        let live = if agents + shells > 0 { c.success } else { c.warning };
        let kind = |icon: IconName, n: usize, word: &'static str| {
            div().flex().items_center().gap(px(5.0))
                .child(Icon::new(icon).size(px(12.0)))
                .child(div().flex().items_center().gap_1()
                    .child(div().font_family(mono.clone()).text_color(c.fg).child(n.to_string()))
                    .child(word))
        };
        let mut kinds = Vec::new();
        if agents > 0 {
            kinds.push(kind(IconName::Bot, agents, if agents == 1 { "agent" } else { "agents" }));
        }
        if shells > 0 {
            kinds.push(kind(IconName::SquareTerminal, shells, if shells == 1 { "shell" } else { "shells" }));
        }
        if watchers > 0 {
            kinds.push(kind(IconName::Eye, watchers, watcher_word));
        }
        let mut chip = kit::btn(c, SharedString::from(format!("bg-chip-{pane_id}")), Look::Line, Size::Sm, true)
            .gap(px(6.0))
            .pl(px(9.0))
            .pr(px(8.0))
            .text_color(if open { c.fg } else { c.muted })
            .when(open, |d| d.border_color(c.accent).shadow(kit::ring(c)).bg(c.raised))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                if this.bg_popover.as_ref().is_some_and(|(p, _)| *p == pid) {
                    this.bg_popover = None;
                } else {
                    this.bg_popover = Some((pid.clone(), e.position()));
                }
                cx.notify();
            }))
            .child(bg_live_dot(live, SharedString::from(format!("bg-live-{pane_id}"))));
        for (i, k) in kinds.into_iter().enumerate() {
            if i > 0 {
                chip = chip.child(div().w(px(1.0)).h(px(11.0)).flex_shrink_0().bg(c.border_strong));
            }
            chip = chip.child(k);
        }
        chip = chip.child(Icon::new(if open { IconName::ChevronUp } else { IconName::ChevronDown }).size(px(12.0)).text_color(c.subtle));
        Some(chip.into_any_element())
    }

    /// A popover row's output, shown under it: the log's last lines (live, the popover redraws
    /// every second), then explicit actions: "Open log" (the file viewer) and, for a chat's
    /// task, "Show in chat".
    fn render_bg_output(&self, pane_id: &str, item: &HeaderBgItem, c: Colors, mono: SharedString, cx: &mut Context<Self>) -> Div {
        use crate::ui::kit::{self, Look, Size};
        let lines = item.output_lines();
        // No height cap: the tail is already short, and in a capped flex column the clipped lines
        // shrink below their text height. The popover's list scrolls instead.
        let mut out = div().flex().flex_col().rounded_lg().bg(c.app).border_1().border_color(c.border).px_2p5().py_2()
            .font_family(mono).text_size(px(11.0)).line_height(px(16.0)).text_color(c.muted);
        if lines.is_empty() {
            let empty = match (&item.remote, &item.host) {
                (Some((peer, there)), _) => match self.connect.bg_tails.get(&(peer.clone(), there.clone(), item.id.clone())) {
                    None => "Loading…".into(),
                    Some(Err(why)) => why.clone(),
                    Some(Ok(_)) => "No output yet".into(),
                },
                (None, Some(_)) if item.log_file.is_some() && item.host_tail.is_none() => "Loading…".into(),
                _ => "No output yet".into(),
            };
            out = out.child(div().text_color(c.subtle).child(empty));
        }
        for line in lines {
            out = out.child(div().flex_shrink_0().whitespace_nowrap().overflow_hidden().child(line));
        }
        let mut actions = div().flex().items_center().gap_1p5().pt_2();
        if let Some(path) = item.log_file.clone() {
            let host = item.host.clone();
            actions = actions.child(kit::labeled(c, SharedString::from(format!("bg-open-log-{}", item.id)), Some(IconName::FileText), "Open log", Look::Line, Size::Sm, true)
                .tooltip(|window, cx| Tooltip::new("Open the whole log in the file viewer").build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bg_popover = None;
                    this.viewer.update(cx, |v, cx| match &host {
                        Some(peer) => v.open_remote(peer, path.clone(), None, false, cx),
                        None => v.open(path.clone(), None, false, cx),
                    });
                    this.reveal_panel(SidePanel::Viewer, cx);
                })));
        }
        if item.from_code {
            let (pid, id) = (pane_id.to_string(), item.id.clone());
            actions = actions.child(kit::labeled(c, SharedString::from(format!("bg-in-chat-{}", item.id)), Some(IconName::MessageSquareText), "Show in chat", Look::Ghost, Size::Sm, true)
                .tooltip(|window, cx| Tooltip::new("Show its output in the chat").build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bg_popover = None;
                    if let Some(model) = this.chat_model(&pid) {
                        let id = id.clone();
                        model.update(cx, |m, cx| {
                            m.state.open_task_log(&id);
                            m.flush(cx);
                            cx.notify();
                        });
                    }
                    cx.notify();
                })));
        }
        div().flex().flex_col().ml(px(33.0)).mt_2().child(out).child(actions)
    }

    /// One popover row: a two-line header (title, then a status/last-output line) with the kind's
    /// icon on the left and elapsed time, Stop and a chevron on the right; the output opens under it.
    fn render_bg_row(&self, pane_id: &str, item: HeaderBgItem, c: Colors, mono: SharedString, now: u64, cx: &mut Context<Self>) -> Div {
        use crate::ui::kit::{self, Look, Size};
        let is_agent = item.agent.is_some();
        let (icon, tint) = if is_agent {
            (IconName::Bot, c.accent)
        } else if item.persistent {
            (IconName::Eye, c.warning)
        } else {
            (IconName::SquareTerminal, c.success)
        };
        let kind_label = match (&item.agent, &item.model) {
            (Some(a), Some(m)) => Some(format!("{a} · {}", crate::code::names::model_name(m, None))),
            (Some(a), None) => Some(a.clone()),
            _ => None,
        };
        let elapsed = bg_clock(now.saturating_sub(item.started_at));
        let last = if is_agent {
            item.recent_lines.last().cloned().or_else(|| item.last.clone()).unwrap_or_else(|| "starting…".into())
        } else {
            // Another machine's log is only fetched while its row is open: older text would look current.
            (item.host.is_none() || self.bg_expanded.contains(&item.id)).then(|| item.log_lines(1).pop()).flatten()
                .or_else(|| item.description.clone())
                .or_else(|| item.last.clone())
                .unwrap_or_default()
        };
        let (stop_pid, stop_id, stop_code) = (pane_id.to_string(), item.id.clone(), item.from_code);
        let expanded = self.bg_expanded.contains(&item.id);
        let tip = item.description.clone().map(|d| format!("{d}\nClick to {} its output", if expanded { "hide" } else { "show" })).unwrap_or_else(|| format!("Click to {} its output", if expanded { "hide" } else { "show" }));
        // Keyed by id, not position: the list re-renders every second and shifts as items
        // start and end, and a click must stay on the row it began on.
        let key = item.id.clone();
        let toggle = item.id.clone();
        // Shells say it runs in their second line (dot, "running", the last output); agents and
        // watchers show their last output or command alone.
        let sub = if is_agent || item.persistent {
            div().truncate().font_family(mono.clone()).text_size(px(11.0)).text_color(c.subtle).child(last)
        } else {
            div().flex().items_center().gap(px(5.0)).font_family(mono.clone()).text_size(px(11.0)).text_color(c.subtle)
                .child(div().size(px(5.0)).flex_shrink_0().rounded_full().bg(c.success))
                .child(div().truncate().child(if last.is_empty() { "running · shell".to_string() } else { format!("running · shell · {last}") }))
        };
        let title = div().truncate().text_size(if is_agent || item.persistent { T_MD } else { T_SM }).font_weight(FontWeight::MEDIUM).text_color(c.fg)
            .when(!is_agent && !item.persistent, |d| d.font_family(mono.clone()))
            .child(item.title.clone());
        let header = div().id(SharedString::from(format!("bg-row-{key}"))).flex().items_center().gap(px(9.0)).min_h(px(26.0)).cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            // Shows or hides its output right here; the full log only opens from "Open log".
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.bg_expanded.remove(&toggle) {
                    this.bg_expanded.insert(toggle.clone());
                }
                this.poll_bg_tails(cx);
                cx.notify();
            }))
            .child(div().size(px(24.0)).flex_shrink_0().flex().items_center().justify_center().rounded_md().bg(c.hover).border_1().border_color(c.border).text_color(tint)
                .child(Icon::new(icon).size(px(13.0))))
            .child(div().flex_1().min_w_0().flex().flex_col().child(title).child(sub))
            .when_some(kind_label, |d, l| d.child(div().flex_shrink_0().h(px(18.0)).flex().items_center().px_1p5().rounded(px(5.0)).border_1().border_color(c.border).text_size(px(10.5)).text_color(c.subtle).child(l)))
            .child(div().flex_shrink_0().min_w(px(38.0)).flex().justify_end().font_family(mono.clone()).text_size(px(11.0)).text_color(c.subtle).child(elapsed))
            .child(
                kit::labeled(c, SharedString::from(format!("bg-stop-{key}")), Some(IconName::Square), "Stop", Look::Danger, Size::Sm, true)
                    .tooltip(|window, cx| Tooltip::new("Stop this background task").build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.stop_bg_item(&stop_pid, &stop_id, stop_code, cx);
                    })),
            )
            .child(Icon::new(if expanded { IconName::ChevronUp } else { IconName::ChevronDown }).size(px(12.0)).flex_shrink_0().text_color(c.subtle));
        let mut row = div().flex().flex_col().rounded_lg().p_2().child(header);
        if expanded {
            row = row.bg(c.hover).child(self.render_bg_output(pane_id, &item, c, mono, cx));
        } else {
            row = row.hover(move |d| d.bg(c.hover));
        }
        row
    }

    /// Anchored popover listing all running subagents, background shells and watchers for a pane,
    /// grouped by kind (labelled only when more than one kind runs), with log viewer and stop actions.
    pub(super) fn render_bg_popover(&mut self, c: &Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (pane_id, anchor) = self.bg_popover.clone()?;
        let items = self.running_bg_items(&pane_id, cx);
        if items.is_empty() {
            self.bg_popover = None;
            return None;
        }
        // Re-render every second while open so elapsed time and shell output stay live.
        if !self.bg_ticking {
            self.bg_ticking = true;
            cx.spawn(async move |this, cx| for tick in 1u32.. {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let keep = this.update(cx, |this, cx| {
                    let open = this.bg_popover.is_some();
                    if open {
                        if tick % 2 == 0 {
                            this.poll_bg_tails(cx);
                        }
                        cx.notify();
                    } else {
                        this.bg_ticking = false;
                    }
                    open
                });
                if !keep.unwrap_or(false) {
                    break;
                }
            })
            .detach();
        }
        let c = *c;
        let mono = crate::fonts::mono(cx);
        let now = crate::code::state::now_ms();
        let (agents, rest): (Vec<_>, Vec<_>) = items.into_iter().partition(|t| t.agent.is_some());
        let (watchers, shells): (Vec<_>, Vec<_>) = rest.into_iter().partition(|t| t.persistent);
        let kinds = [!agents.is_empty(), !shells.is_empty(), !watchers.is_empty()].iter().filter(|k| **k).count();
        let win_w = window.viewport_size().width / px(1.0);
        let width = 420.0_f32.min((win_w - 16.0).max(240.0));
        let left = (anchor.x / px(1.0) - width + 40.0).clamp(8.0, (win_w - width - 8.0).max(8.0));
        let top = (anchor.y / px(1.0) + 14.0).max(40.0);

        // Counts by kind: coloured like the row icons when several kinds run, a quiet hairline pill otherwise.
        let pill = |icon: IconName, n: usize, color: Hsla| {
            let (fg, bg) = if kinds > 1 { (color, Hsla { a: 0.13, ..color }) } else { (c.muted, c.hover) };
            div().flex().items_center().gap_1().h(px(18.0)).px_1p5().rounded(px(5.0)).bg(bg).text_size(px(11.0)).font_family(mono.clone()).text_color(fg)
                .when(kinds <= 1, |d| d.border_1().border_color(c.border))
                .child(Icon::new(icon).size(px(11.0)))
                .child(n.to_string())
        };
        let mut head = div().flex().items_center().gap_2().px_3p5().pt_2p5().pb_2()
            .child(div().flex_1().text_size(T_MD).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("In the background"));
        if !agents.is_empty() {
            head = head.child(pill(IconName::Bot, agents.len(), c.accent));
        }
        if !shells.is_empty() {
            head = head.child(pill(IconName::SquareTerminal, shells.len(), c.success));
        }
        if !watchers.is_empty() {
            head = head.child(pill(IconName::Eye, watchers.len(), c.warning));
        }

        let mut body = div().id("bg-pop-list").flex().flex_col().pb_1p5().px_1p5().max_h(px(560.0)).overflow_y_scroll();
        let mut first = true;
        for (label, group) in [("SUB-AGENTS", agents), ("SHELLS", shells), ("PERSISTENT WATCHERS", watchers)] {
            if group.is_empty() {
                continue;
            }
            if kinds > 1 {
                if !first {
                    body = body.child(div().h(px(1.0)).mx_2().my_1().bg(c.border));
                }
                body = body.child(div().px_2().pt_2().pb_1().text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.subtle).child(label));
            }
            first = false;
            for item in group {
                body = body.child(self.render_bg_row(&pane_id, item, c, mono.clone(), now, cx));
            }
        }

        Some(
            div().id("bg-popover-backdrop").absolute().top_0().left_0().size_full().occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.bg_popover = None;
                    cx.notify();
                }))
                .child(
                    div().id("bg-popover").absolute().left(px(left)).top(px(top)).w(px(width)).overflow_hidden().rounded_xl().bg(c.float).border_1().border_color(c.border_strong).shadow_lg().occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(head)
                        .child(body),
                )
                .into_any_element(),
        )
    }
}

/// The chip's "live" dot: a small pulsing circle. Only a mounted one asks for frames.
fn bg_live_dot(color: Hsla, id: SharedString) -> impl IntoElement {
    div().size(px(6.0)).flex_shrink_0().rounded_full().bg(color).with_animation(
        id,
        Animation::new(Duration::from_millis(1800)).repeat().with_max_fps(20.0),
        |d, t| d.opacity(0.35 + 0.65 * (0.5 + 0.5 * (t * std::f32::consts::TAU).cos())),
    )
}

#[cfg(test)]
mod tests {
    use super::super::home::TaskMode;
    use super::{
        HeaderArchiveKind, HeaderCloseKind, archive_thread_confirm_detail, bg_log_tail, bg_tail_answer, close_thread_confirm_detail, cost_breakdown, pane_header_cursor, strip_ansi,
        tail_lines, thread_header_capabilities,
    };

    #[test]
    fn thread_header_capabilities_gate_destructive_remote_and_unopened_controls() {
        // Local Light thread on Main with live worktree pane: close & archive require confirmation.
        let light = thread_header_capabilities(TaskMode::Light, true, false, true, false, false, true, true, true);
        assert!(light.can_diff);
        assert!(light.can_note);
        assert!(light.can_open_editor);
        assert!(light.can_change_model);
        assert!(light.can_rename);
        assert!(light.can_split);
        assert!(light.can_zoom);
        assert_eq!(light.archive, HeaderArchiveKind::ThreadConfirm);
        assert_eq!(light.close, HeaderCloseKind::ThreadConfirm);

        // Fork orchestrator on Main (no backing pane): note/archive/model hidden, close still confirms.
        let fork = thread_header_capabilities(TaskMode::Fork, true, false, false, false, false, true, true, false);
        assert!(fork.can_diff);
        assert!(!fork.can_note);
        assert!(fork.can_open_editor);
        assert!(!fork.can_change_model);
        assert!(fork.can_rename);
        assert!(fork.can_split);
        assert!(fork.can_zoom);
        assert_eq!(fork.archive, HeaderArchiveKind::None);
        assert_eq!(fork.close, HeaderCloseKind::ThreadConfirm);

        // Remote thread online (mirror pane attached): local-only controls hidden; archive/close confirm.
        let remote_on = thread_header_capabilities(TaskMode::Remote, true, false, true, true, false, false, false, true);
        assert!(!remote_on.can_diff);
        assert!(!remote_on.can_note);
        assert!(!remote_on.can_open_editor);
        assert!(!remote_on.can_change_model);
        assert!(!remote_on.can_split);
        assert!(remote_on.can_zoom);
        assert_eq!(remote_on.archive, HeaderArchiveKind::ThreadConfirm);
        assert_eq!(remote_on.close, HeaderCloseKind::ThreadConfirm);

        // Remote thread offline/pending (no pane yet): archive hidden too, no dead controls.
        let remote_off = thread_header_capabilities(TaskMode::Remote, true, false, false, false, false, false, false, false);
        assert!(!remote_off.can_diff);
        assert!(!remote_off.can_note);
        assert!(!remote_off.can_open_editor);
        assert!(!remote_off.can_split);
        assert_eq!(remote_off.archive, HeaderArchiveKind::None);
        assert_eq!(remote_off.close, HeaderCloseKind::ThreadConfirm);

        // Drilled into local sub-thread: archive/close operate on that sub-thread pane directly.
        let sub = thread_header_capabilities(TaskMode::Fork, true, true, true, false, false, true, true, false);
        assert!(sub.can_diff);
        assert!(sub.can_note);
        assert!(sub.can_open_editor);
        assert!(!sub.can_change_model);
        assert!(sub.can_rename);
        assert!(sub.can_split);
        assert_eq!(sub.archive, HeaderArchiveKind::Pane { archived: false });
        assert_eq!(sub.close, HeaderCloseKind::Pane);

        // Settled task on Main: close hidden.
        let settled = thread_header_capabilities(TaskMode::Light, false, false, false, false, false, false, false, false);
        assert_eq!(settled.close, HeaderCloseKind::None);
        assert_eq!(settled.archive, HeaderArchiveKind::None);
    }

    #[test]
    fn thread_confirmation_copy_mentions_sub_threads_and_remote_machine() {
        assert_eq!(
            close_thread_confirm_detail("Auth fix", 0),
            "Close thread “Auth fix” and stop its running agents? Worktrees stay on disk."
        );
        assert_eq!(
            close_thread_confirm_detail("Auth fix", 2),
            "Close thread “Auth fix” and stop its running agents (including 2 sub-agents)? Worktrees stay on disk."
        );
        assert!(archive_thread_confirm_detail("Auth fix", 1, None).contains("1 sub-agent"));
        assert!(archive_thread_confirm_detail("Auth fix", 0, Some("Studio")).contains("on Studio"));
    }

    #[test]
    fn a_background_rows_output_is_the_logs_tail_as_a_terminal_shows_it() {
        let log = "start\n\n\u{1b}[32mok\u{1b}[0m 3 tests\ndownloading 10%\rdownloading 55%\rdownloading 100%\n  \nwaiting for build\n";
        assert_eq!(tail_lines(log, 3), vec!["ok 3 tests", "downloading 100%", "waiting for build"]);
        assert_eq!(tail_lines(log, 10).first().map(String::as_str), Some("start"));
        assert!(tail_lines("", 5).is_empty());
        assert_eq!(strip_ansi("\u{1b}[1;31merror\u{1b}[0m: \u{1b}[2Kdone"), "error: done");
    }

    #[test]
    fn another_machines_output_or_why_there_is_none() {
        let ok = serde_json::json!({ "t": "ack", "ok": true, "tail": "a\nb", "log": "/w/w1.log" });
        assert_eq!(bg_tail_answer(Ok(ok), "Studio"), Ok(("a\nb".to_string(), Some("/w/w1.log".to_string()))));
        let gone = serde_json::json!({ "t": "ack", "ok": false, "error": "That task isn't running anymore." });
        assert_eq!(bg_tail_answer(Ok(gone), "Studio"), Err("That task isn't running anymore.".to_string()));
        assert_eq!(bg_tail_answer(Err("timeout".into()), "Studio"), Err("No answer from Studio. Its winfer may need an update.".to_string()));
    }

    #[test]
    fn a_watchers_log_is_read_from_its_end() {
        let dir = std::env::temp_dir().join(format!("winfer-bg-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("w1.log");
        let body: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&path, body).unwrap();
        let path = path.to_string_lossy().into_owned();
        assert_eq!(bg_log_tail(&path, 2), vec!["line 4998", "line 4999"]);
        assert!(bg_log_tail("/nonexistent/w9.log", 3).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
    use gpui_kit::CursorStyle;
    use serde_json::json;

    #[test]
    fn cost_tooltips_list_models() {
        let usage = json!({ "calls": 3, "models": [{ "model": "opus", "priced": true, "cost": 1.2, "input": 1000, "output": 400, "cacheRead": 0, "cacheWrite": 0 }, { "model": "x", "priced": false, "cost": 0, "input": 10, "output": 0, "cacheRead": 0, "cacheWrite": 0 }] });
        assert_eq!(cost_breakdown(&usage, "in this worktree"), "At API prices, 3 model calls in this worktree:\nopus: $1.20 · 1.4K tokens\nx: no known price · 10 tokens");
    }

    #[test]
    fn header_cursor_shows_open_and_closed_hand() {
        assert_eq!(pane_header_cursor(false, false), Some(CursorStyle::OpenHand));
        assert_eq!(pane_header_cursor(false, true), Some(CursorStyle::ClosedHand));
        assert_eq!(pane_header_cursor(true, false), None);
        assert_eq!(pane_header_cursor(true, true), None);
    }
}

#[cfg(test)]
mod drag_selection_tests {
    use gpui_kit::base::{GlobalState, TextSelection};
    use gpui_kit::component::text::TextView;
    use gpui_kit::prelude::FluentBuilder;
    use gpui_kit::{
        AppContext, Context, CursorStyle, InteractiveElement, IntoElement, Modifiers, MouseButton,
        MouseDownEvent, MouseUpEvent, ParentElement, Render, SharedString, Styled, TestAppContext,
        Window, div, point, px,
    };

    struct TwoPaneHarness {
        dragging: bool,
    }

    impl Render for TwoPaneHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let dragging = self.dragging;
            div()
                .relative()
                .size_full()
                .flex()
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.dragging = false;
                        cx.notify();
                    }),
                )
                .child(
                    div().w(px(300.0)).h_full().flex().flex_col().child(
                        div()
                            .id("header-p1")
                            .h(px(40.0))
                            .cursor(if dragging { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                    GlobalState::suppress_text_selection(cx);
                                    this.dragging = true;
                                    cx.notify();
                                }),
                            )
                            .child("Pane 1"),
                    ),
                )
                .child(
                    div().w(px(300.0)).h_full().flex().flex_col().child(
                        TextView::markdown(
                            SharedString::from("pane-2-body"),
                            SharedString::from("Selectable text in the second pane"),
                        )
                        .selectable(true),
                    ),
                )
                .when(dragging, |d| {
                    d.child(
                        div()
                            .id("drag-shield")
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .occlude()
                            .cursor(CursorStyle::ClosedHand)
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    this.dragging = false;
                                    cx.notify();
                                }),
                            ),
                    )
                })
        }
    }

    #[gpui_kit::test]
    fn dragging_pane_header_does_not_select_other_pane_text(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, vcx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| TwoPaneHarness { dragging: false });
            gpui_kit::component::Root::new(view, window, cx)
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // Sanity check: dragging directly inside pane 2 selects text.
        vcx.simulate_mouse_down(point(px(305.0), px(12.0)), MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_move(point(px(480.0), px(12.0)), Some(MouseButton::Left), Modifiers::default());
        vcx.simulate_mouse_up(point(px(480.0), px(12.0)), MouseButton::Left, Modifiers::default());
        vcx.run_until_parked();
        assert!(vcx.update(|window, cx| TextSelection::has_selection(window, cx)));

        // Dragging from pane 1's header across pane 2 must NOT select text in pane 2.
        vcx.simulate_mouse_down(point(px(100.0), px(20.0)), MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_move(point(px(320.0), px(12.0)), Some(MouseButton::Left), Modifiers::default());
        vcx.simulate_mouse_move(point(px(480.0), px(12.0)), Some(MouseButton::Left), Modifiers::default());
        vcx.simulate_mouse_up(point(px(480.0), px(12.0)), MouseButton::Left, Modifiers::default());
        vcx.run_until_parked();
        assert!(!vcx.update(|window, cx| TextSelection::has_selection(window, cx)));
        assert!(vcx.update(|window, cx| TextSelection::selected_text(window, cx)).is_empty());
    }
}

/// ⌘F: the scrollback search box of a pane.
pub(super) struct SearchBox {
    pane: String,
    input: Entity<gpui_kit::component::input::InputState>,
    result: Option<(usize, usize)>,
}

impl Root {
    pub(super) fn sync_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::input::{InputEvent, InputState};
        let wanted = self.state.read(cx).search_pane_id.clone();
        if self.search.as_ref().map(|s| &s.pane) == wanted.as_ref() {
            return;
        }
        if let Some(old) = self.search.take()
            && let Some(session) = SESSIONS.get(&old.pane)
        {
            session.search("", true);
        }
        self.focused_view = None;
        let Some(pane) = wanted else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search scrollback"));
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
            let Some(search) = this.search.as_mut() else { return };
            let query = input.read(cx).value().to_string();
            let Some(session) = SESSIONS.get(&search.pane) else { return };
            match event {
                InputEvent::Change => {
                    session.search("", true);
                    search.result = session.search(&query, true);
                }
                InputEvent::PressEnter { shift, .. } => search.result = session.search(&query, !shift),
                _ => return,
            }
            cx.notify();
        })
        .detach();
        input.update(cx, |i, cx| i.focus(window, cx));
        self.search = Some(SearchBox { pane, input, result: None });
    }

    fn step_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else { return };
        let query = search.input.read(cx).value().to_string();
        if let Some(session) = SESSIONS.get(&search.pane) {
            search.result = session.search(&query, forward);
        }
        cx.notify();
    }

    pub(super) fn close_search(&mut self, cx: &mut Context<Self>) -> bool {
        if self.state.read(cx).search_pane_id.is_none() {
            return false;
        }
        self.update_state(cx, |s| s.search_pane_id = None);
        true
    }

    pub(super) fn render_search(&self, pane: &str, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let search = self.search.as_ref().filter(|s| s.pane == pane)?;
        let mono = crate::fonts::mono(cx);
        let has_query = !search.input.read(cx).value().is_empty();
        let count = match (has_query, search.result) {
            (true, Some((i, n))) if n > 0 => format!("{}/{n}", i + 1),
            (true, Some(_)) => "0/0".into(),
            _ => String::new(),
        };
        let button = |id: &'static str, icon: IconName, tip: &'static str| {
            div().id(id).rounded_sm().p_0p5().text_color(c.subtle).cursor_pointer().hover(move |d| d.text_color(c.fg))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(Icon::new(icon).size(px(13.0)))
        };
        Some(
            div().absolute().top(px(36.0)).right(px(12.0)).flex().items_center().gap_1().rounded_md().border_1().border_color(c.edge).bg(c.raised).px_2().py_1().occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().w(px(176.0)).child(Input::new(&search.input).appearance(false)))
                .child(div().min_w(px(40.0)).text_right().font_family(mono).text_size(T_XS).text_color(c.subtle).child(count))
                .child(button("search-prev", IconName::ChevronUp, "Previous (Shift+Enter)").on_click(cx.listener(|this, _, _, cx| this.step_search(false, cx))))
                .child(button("search-next", IconName::ChevronDown, "Next (Enter)").on_click(cx.listener(|this, _, _, cx| this.step_search(true, cx))))
                .child(button("search-close", IconName::X, "Close (Esc)").on_click(cx.listener(|this, _, _, cx| {
                    this.close_search(cx);
                })))
                .into_any_element(),
        )
    }
}
