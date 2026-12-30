//! The winfer code chat pane: transcript, approvals, plan, composer and footer
//! (port of `features/code/CodePane.tsx`, `Transcript.tsx` and `Composer.tsx`).
//! Panels that open over the transcript live in `code_sheets.rs`.

use crate::theme::{ICON, ICON_XS, R_LG, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, SP_7, T_LG, T_MD, T_SM, T_XL, T_XS};
use crate::code::bg_note::BgNote;
use crate::code::commands::{self, Effect};
use crate::code::names::{backend_of, model_name};
use crate::code::protocol::*;
use crate::code::session::{CodeEvent, CodeModel};
use crate::code::state::{Attachment, Item, Sheet, now_ms, plan_counts, plan_summary};
use crate::code::toolbody::{self, Section};
use crate::fonts;
use crate::model::AppState;
use crate::theme::{self, Colors};
use super::zoom_image::{self, ZoomImage};
use winfer_core::setup::ThreadSetup;
use base64::Engine;
use gpui_kit::assets::IconName;
use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::{Icon, Sizable, Size as KitSize};
use gpui_kit::component::input::{Enter as InputEnter, Escape as InputEscape, IndentInline, InputEvent, MoveDown, MoveEnd, MoveHome, MovePageDown, MovePageUp, MoveUp, OutdentInline, Position, Textarea, TextareaState};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarAxis};
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Takes a clicked file or URL somewhere.
pub(super) type OpenWith = Rc<dyn Fn(String, &mut App)>;

/// What an item's renderer needs from the view: a snapshot taken at render time.
#[derive(Clone)]
pub(super) struct Env {
    pub c: Colors,
    pub mono: SharedString,
    pub scale: f32,
    pub compact: bool,
    pub view: WeakEntity<CodeView>,
    pub flipped: Rc<HashSet<String>>,
    /// Rows currently animating an open (`true`) or close (`false`) toggle, with a monotonic id.
    pub toggled: Rc<HashMap<String, (u64, bool)>>,
    pub expand_thinking: bool,
    pub expand_shell: bool,
    pub images: Rc<RefCell<HashMap<String, Vec<Arc<Image>>>>>,
    pub wg_scrolls: Rc<RefCell<HashMap<String, ScrollHandle>>>,
    pub now: u64,
    pub cwd: Option<String>,
    /// Another machine's chat: that machine (Winfer Connect peer).
    pub remote: Option<String>,
    /// When each row first appeared (ms), to play its entrance once.
    pub born: Rc<HashMap<String, u64>>,
    /// Width of a transcript row's content, in px.
    pub width: f32,
    /// Height of the code pane, in px.
    pub height: f32,
    /// In Home: the task numbers and machine names its text links.
    pub refs: Option<Rc<super::root::home_nav::Refs>>,
    /// Outside a chat (a desktop card): where a clicked picture or page goes.
    pub open: Option<OpenWith>,
    /// The chat's transcript list, for pages shown live in it.
    pub viewport: Option<ListState>,
    /// The chat's parsed messages (`code_md`); without it a message parses its own text.
    pub md: Option<super::code_md::MdStates>,
    /// The paired machines a user's `@machine` can name, drawn as pills in its bubble.
    pub machines: Rc<Vec<crate::code::mentions::Mention>>,
}

impl Env {
    fn fresh(&self, key: &str) -> bool {
        self.born.get(key).is_some_and(|b| *b > 0 && self.now.saturating_sub(*b) < 600)
    }

    fn text(&self) -> Pixels {
        px(13.0 * self.scale)
    }

    fn small(&self) -> Pixels {
        px(11.5 * self.scale)
    }

    pub(super) fn open(&self, key: &str, default: bool) -> bool {
        // Debug aid: the `rows` demo shows its turn, group, one thought and one edit open.
        if cfg!(debug_assertions) && !self.flipped.contains(key) && rows_demo() && (key.starts_with("turn-") || key.starts_with("wg-") || key == "r2" || key == "t2") {
            return true;
        }
        default != self.flipped.contains(key)
    }
}

fn rows_demo() -> bool {
    static ROWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ROWS.get_or_init(|| std::env::var("WINFER_NATIVE_CODE_DEMO").is_ok_and(|v| v == "rows"))
}

/// A push-to-talk dictation in progress: what the draft was and where the words go.
struct Dictating {
    base: String,
    at: usize,
    started: u64,
    stopping: bool,
    /// Something was heard or went wrong; else a held press that ends says it heard nothing.
    heard: bool,
    /// The wake phrase listener lets go of the microphone meanwhile.
    _wake: crate::wake::Pause,
}

/// The most lines the step rail shows at once; it scrolls to the others.
const STEPS_SHOWN: usize = 25;
/// The height of a line's click area on the step rail.
const STEP_H: f32 = 14.0;
/// Space above and below the step rail's lines, inside its hover background.
const STEP_RAIL_PAD: f32 = 6.0;

/// The height of the step rail's lines in a transcript this tall.
fn step_rail_height(count: usize, transcript: f32) -> f32 {
    let room = (transcript - 48.0 - 2.0 * STEP_RAIL_PAD).max(STEP_H);
    (count.min(STEPS_SHOWN) as f32 * STEP_H).min(room)
}

/// Where the step rail scrolls to so line `n` shows, with two more lines around it: no further
/// than needed from `top`.
fn step_rail_top(n: usize, count: usize, height: f32, top: f32) -> f32 {
    let margin = (2.0 * STEP_H).min((height - STEP_H).max(0.0) / 2.0);
    let (start, end) = (n as f32 * STEP_H - margin, (n + 1) as f32 * STEP_H + margin);
    let top = if start < top { start } else { top.max(end - height) };
    top.clamp(0.0, (count as f32 * STEP_H - height).max(0.0))
}

/// The opacity of the step rail's line `n`: dimmer in the last two lines before an end that has more.
fn step_fade(n: usize, top: f32, height: f32, hidden: f32) -> f32 {
    let mid = (n as f32 + 0.5) * STEP_H - top;
    let edge = |distance: f32| (distance / (2.5 * STEP_H)).clamp(0.2, 1.0);
    let above = if top > 0.5 { edge(mid) } else { 1.0 };
    let below = if top < hidden - 0.5 { edge(height - mid) } else { 1.0 };
    above.min(below)
}

/// The padding beside the transcript's rows, and with the step rail, whose lines end 22 px in.
const ROW_PAD: f32 = 16.0;
const ROW_PAD_STEPS: f32 = 28.0;

/// A user message on the step rail.
#[derive(Clone)]
struct Step {
    key: String,
    /// The first line, cut short: the tick's tooltip.
    label: String,
    /// Its index in the full row list; the list index is this minus the hidden rows (plus the
    /// "Load more" row), and it isn't in the list while hidden.
    row: usize,
}

pub struct CodeView {
    dictation: Option<Dictating>,
    /// Voice mode's strip on the composer, with the shortcut shown on its button.
    voice: Option<(super::root::voice_strip::Strip, Option<String>)>,
    pub(super) model: Entity<CodeModel>,
    pub(super) app: Entity<AppState>,
    list: ListState,
    rows: Rc<Vec<DisplayRow>>,
    sigs: Vec<u64>,
    input: Entity<TextareaState>,
    seen_rev: u64,
    flipped: HashSet<String>,
    /// The swarm view's opened folds and long messages.
    pub(super) swarm_folds: HashSet<String>,
    /// The finished swarm (board id) whose receipt the user dismissed.
    pub(super) swarm_dismissed: Option<String>,
    toggled: HashMap<String, (u64, bool)>,
    toggle_seq: u64,
    /// A card was opened at the bottom: scroll to the end once it is laid out so the whole body shows.
    scroll_end_pending: bool,
    pub(super) pane_size: Size<Pixels>,
    /// Ctrl/⌘ + wheel distance not yet turned into a text size step.
    zoom_accum: Pixels,
    images: Rc<RefCell<HashMap<String, Vec<Arc<Image>>>>>,
    wg_scrolls: Rc<RefCell<HashMap<String, ScrollHandle>>>,
    popup: usize,
    popup_scroll: ScrollHandle,
    popup_closed_at: Option<usize>,
    /// Per approval id and question: the picked option indexes.
    picks: HashMap<String, Vec<Vec<usize>>>,
    /// A question in the composer: which of its questions is shown, per approval id.
    ask_steps: HashMap<String, usize>,
    /// Typed answers ("Or type your own answer…") per question, per approval id.
    ask_other: HashMap<String, Vec<String>>,
    /// The composer's hint before a question took it over (restored after).
    ask_prev_hint: Option<Option<String>>,
    asked_files: bool,
    ticking: bool,
    born: HashMap<String, u64>,
    seeded: bool,
    pub(super) picker: super::code_pickers::PickerState,
    pub(super) usage_sheet: super::code_usage_sheet::UsageSheetState,
    pub(super) task_log_scroll: super::code_sheets::TaskLogScroll,
    /// An image open full size.
    preview: Option<Entity<ZoomImage>>,
    /// Key of the newest user message; a new one snaps the transcript back to the bottom.
    last_user: Option<String>,
    /// Row cap the composer currently grows to (follows the pane height).
    composer_rows: usize,
    /// How many of the newest rows are shown; older ones hide behind a "Load more" row.
    visible: usize,
    /// Rows currently hidden above the "Load more" row (0 = no such row).
    hidden: usize,
    /// Item count last frame: any change is new activity and re-caps the transcript.
    seen_items: usize,
    /// "Load more" was clicked: keep the reader's place when the rows are prepended.
    load_pending: bool,
    /// Pane-level focus handle used while a blocking sheet/lightbox is open so keys don't hit the composer.
    focus: FocusHandle,
    restore_composer_focus: bool,
    /// `plan_done_at` a hide timer is already running for.
    plan_hide_armed: Option<u64>,
    /// In Home: the task numbers and machine names its text links (see `home_nav::link_refs`).
    refs: Option<Rc<super::root::home_nav::Refs>>,
    /// Home's change cards, shown after the turns they belong to.
    changes: Vec<Rc<winfer_core::change_summary::ChangeCard>>,
    /// The thread's sub-thread panes, shown inside the conversation with the latest turn's subagents.
    sub_threads: Option<Rc<super::root::thread_view::SubThreadsCard>>,
    /// The host's last row, with a number that changes when it does.
    tail: Option<(u64, Tail)>,
    /// The subagent whose read-only chat is shown instead of the conversation.
    sub: Option<String>,
    /// The host's header shows the subagent breadcrumb, so this view needn't.
    pub(super) host_header: bool,
    /// Where the conversation was left for it (None: at the end), with the rows it showed.
    main_place: Option<(Option<ListOffset>, usize, usize)>,
    scroll_restore: Option<ListOffset>,
    /// The step rail: one tick per user message, to jump to its start (`render_steps`).
    steps: Vec<Step>,
    /// A clicked step whose rows aren't loaded yet: scrolled to once they are.
    step_jump: Option<String>,
    /// A clicked step stays current, even where it can't reach the top (near the end), until the
    /// reader scrolls.
    step_pin: Option<String>,
    /// The step rail's scroll position, and the step it last scrolled to.
    step_scroll: ScrollHandle,
    step_followed: Option<String>,
    /// The padding beside the transcript's rows as last drawn (`row_pad`).
    row_pad: f32,
    /// The parsed markdown of the messages shown (`code_md`), kept while their rows are in the list.
    md: super::code_md::MdStates,
    /// The composer hint set by `set_placeholder` (None: the default one).
    hint: Option<String>,
    /// When hosted inside an Overview thread tile (`"thread:<task_id>"`), focusing the composer
    /// focuses that tile instead of the underlying (possibly headless) pane id.
    host_tile_id: Option<String>,
}

/// How long a fully completed plan stays docked above the composer.
const PLAN_HIDE_MS: u64 = 15_000;

/// Rows shown initially and added per "Load more".
const PAGE_ROWS: usize = 30;

/// Draws what the host shows as the conversation's last row.
pub(super) type Tail = Rc<dyn Fn(&mut App) -> Option<AnyElement>>;

/// A link clicked in the transcript: a web address or a file path (with `:line`).
pub struct OpenLink(pub String);

impl EventEmitter<OpenLink> for CodeView {}

/// A click in the voice strip on this chat's composer (only Home's chat has one).
pub struct VoiceAction(pub super::root::voice_strip::Action);

impl EventEmitter<VoiceAction> for CodeView {}
impl EventEmitter<super::root::thread_view::SubThreadEvent> for CodeView {}
impl EventEmitter<super::setup_view::SetupActionEvent> for CodeView {}
impl EventEmitter<super::root::server_card::ServerCardEvent> for CodeView {}

impl Focusable for CodeView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        // A subagent's chat has no composer to hold the keyboard.
        if self.sub.is_some() { self.focus.clone() } else { self.input.read(cx).focus_handle(cx) }
    }
}

/// winfer code's text scale moved by `by`, clamped to 80–150% and rounded to 5% steps.
pub(crate) fn text_scale_step(scale: f64, by: f64) -> f64 {
    (((scale + by).clamp(0.8, 1.5) / 0.05).round() * 0.05 * 100.0).round() / 100.0
}

pub(super) fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let t: SharedString = text.into();
    move |window, cx| Tooltip::new(t.clone()).build(window, cx)
}

/// Gives a transcript at its bottom (which has no anchor) its current top as the anchor, so
/// `scroll_by` moves from there.
pub(super) fn pin_top(list: &ListState) {
    if list.logical_scroll_top().item_ix >= list.item_count() {
        let top = -list.scroll_px_offset_for_scrollbar().y;
        list.scroll_to_end();
        let end = -list.scroll_px_offset_for_scrollbar().y;
        list.scroll_by(top - end);
    }
}

pub(super) fn elapsed(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, s % 3600 / 60)
    }
}

pub(super) fn tokens(n: u64) -> String {
    if n >= 1_000_000 { format!("{:.1}M", n as f64 / 1e6) } else if n >= 1000 { format!("{:.1}k", n as f64 / 1e3) } else { n.to_string() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DisplayRow {
    Item(usize),
    /// Home's app events (messages it sent, by item index) with whether the orchestrator answered
    /// "[silent]"; drawn by `home_events`.
    Events { key: String, events: Vec<(usize, bool)> },
    WorkGroup {
        key: String,
        start: usize,
        end: usize,
        active: bool,
    },
    /// `visualize` calls made in a row (only work between them), drawn as one report.
    Report { key: String, items: Vec<usize> },
    /// Home's "what changed" card for a task, placed by `home_events`.
    Changes { key: String, card: Rc<winfer_core::change_summary::ChangeCard> },
    /// Inline collapsible sub-threads card inside a focused thread's Main conversation.
    SubThreads { key: String, card: Rc<super::root::thread_view::SubThreadsCard> },
    /// The thread's worktree/setup progress, its first message; `sig` changes with its height.
    Setup { sig: u64 },
    /// What the host shows after the last message (`Tail`).
    Tail { sig: u64 },
    Working,
    /// Everything between a user message and the final answer of a finished turn, folded into one
    /// header row; `body` holds the folded rows while it is expanded (drawn inside it, capped like a
    /// work group), and is empty while it is folded.
    Turn { key: String, ms: Option<u64>, steps: usize, body: Vec<DisplayRow> },
}

impl DisplayRow {
    fn key<'a>(&'a self, items: &'a [Item]) -> &'a str {
        match self {
            DisplayRow::Item(ix) => items.get(*ix).map_or("", Item::key),
            DisplayRow::WorkGroup { key, .. } | DisplayRow::Report { key, .. } | DisplayRow::Events { key, .. } | DisplayRow::Changes { key, .. } | DisplayRow::SubThreads { key, .. } | DisplayRow::Turn { key, .. } => key.as_str(),
            DisplayRow::Setup { .. } => "cw-setup",
            DisplayRow::Tail { .. } => "cw-tail",
            DisplayRow::Working => "cw-working",
        }
    }
}

fn is_work_item(item: &Item) -> bool {
    matches!(item, Item::Tool { .. } | Item::Reasoning { .. }) && !is_chart(item) && !matches!(item, Item::Tool { name, ok, .. } if *ok != Some(false) && crate::code::media::is_media(name))
}

/// A `visualize` call drawn as a chart, or a server's setup as its card: its own row, never folded
/// into a work group.
fn is_chart(item: &Item) -> bool {
    is_server(item) || matches!(item, Item::Tool { name, input, ok, .. } if crate::code::viz::report_of(name, input, *ok).is_some())
}

fn is_server(item: &Item) -> bool {
    super::root::server_card::of(item).is_some()
}

/// Puts each sub-threads row right after what started it, so it scrolls with the transcript; under
/// the fold row when that is folded away. One whose start isn't known goes at the end of its turn,
/// or last, above the working row. Those that end up in one place are one row.
fn place_sub_rows(items: &[Item], rows: Vec<DisplayRow>, cards: Vec<super::root::thread_view::TurnCard>) -> Vec<DisplayRow> {
    if cards.is_empty() {
        return rows;
    }
    let user = |i: usize| items.get(i).filter(|it| matches!(it, Item::User { .. })).map(Item::key);
    let starts = |r: &DisplayRow, key: Option<&str>| match r {
        DisplayRow::Item(i) => user(*i).is_some_and(|k| key.is_none_or(|want| want == k)),
        DisplayRow::Events { events, .. } => events.iter().any(|e| user(e.0).is_some_and(|k| key.is_none_or(|want| want == k))),
        _ => false,
    };
    let first_item = |r: &DisplayRow| match r {
        DisplayRow::Item(i) => Some(*i),
        DisplayRow::WorkGroup { start, .. } => Some(*start),
        DisplayRow::Report { items, .. } => items.first().copied(),
        DisplayRow::Events { events, .. } => events.first().map(|e| e.0),
        _ => None,
    };
    let end = rows.len() - matches!(rows.last(), Some(DisplayRow::Working)) as usize;
    let calls: HashSet<String> = cards.iter().filter_map(|c| c.after.clone()).collect();
    // By the row each goes before.
    let mut placed: std::collections::BTreeMap<usize, super::root::thread_view::TurnCard> = Default::default();
    for card in cards {
        let after = card.after.as_deref().and_then(|k| items.iter().position(|i| i.key() == k)).map(|mut i| {
            // Agents started by calls in a row belong together, after the last of them.
            while items.get(i + 1).is_some_and(|next| calls.contains(next.key())) {
                i += 1;
            }
            let row = rows.iter().rposition(|r| first_item(r).is_some_and(|first| first <= i));
            row.map_or(0, |r| r + 1 + matches!(rows.get(r + 1), Some(DisplayRow::Turn { .. })) as usize)
        });
        let at = after.unwrap_or_else(|| {
            let start = card.turn.as_deref().and_then(|k| rows.iter().position(|r| starts(r, Some(k))));
            start.and_then(|s| rows[s + 1..].iter().position(|r| starts(r, None)).map(|n| s + 1 + n)).unwrap_or(end)
        });
        match placed.entry(at) {
            std::collections::btree_map::Entry::Occupied(mut e) => e.get_mut().absorb(card),
            std::collections::btree_map::Entry::Vacant(e) => { e.insert(card); }
        }
    }
    let mut out = Vec::with_capacity(rows.len() + placed.len());
    let row = |c: super::root::thread_view::TurnCard| DisplayRow::SubThreads { key: c.key, card: Rc::new(c.card) };
    for (i, r) in rows.into_iter().enumerate() {
        out.extend(placed.remove(&i).map(row));
        out.push(r);
    }
    out.extend(placed.into_values().map(row));
    out
}

/// Adds item `k` as a row of its own. A chart joins the report still `open` (one with only work
/// since it); anything else closes that report.
fn push_row(rows: &mut Vec<DisplayRow>, items: &[Item], k: usize, open: &mut Option<usize>) {
    if !is_chart(&items[k]) {
        *open = None;
        rows.push(DisplayRow::Item(k));
        return;
    }
    if let Some(DisplayRow::Report { items: charts, .. }) = open.and_then(|r| rows.get_mut(r))
        && is_server(&items[charts[0]]) == is_server(&items[k])
    {
        charts.push(k);
        return;
    }
    *open = Some(rows.len());
    rows.push(DisplayRow::Report { key: format!("rep-{}", items[k].key()), items: vec![k] });
}

/// The last thing in the transcript is a running compaction, whose row shows the work itself.
fn compacting(items: &[Item]) -> bool {
    matches!(items.last(), Some(Item::Compaction { c, .. }) if c.running())
}

pub(super) fn build_display_rows(items: &[Item], busy: bool, compact_tools: bool) -> Vec<DisplayRow> {
    if !compact_tools {
        let (mut out, mut open) = (Vec::new(), None);
        for k in 0..items.len() {
            push_row(&mut out, items, k, &mut open);
        }
        if busy && !compacting(items) {
            out.push(DisplayRow::Working);
        }
        return out;
    }

    let mut rows = Vec::new();
    let mut open: Option<usize>;
    let mut i = 0;
    while i < items.len() {
        if matches!(items[i], Item::User { .. }) {
            rows.push(DisplayRow::Item(i));
            i += 1;
            if i == items.len() && busy {
                rows.push(DisplayRow::Working);
            }
            continue;
        }

        let turn_start = i;
        open = None;
        while i < items.len() && !matches!(items[i], Item::User { .. }) {
            i += 1;
        }
        let turn_end = i;
        let is_last_turn = turn_end == items.len();

        // Each run of work between text, notices and charts gets its own group. A finished run of
        // one step shows that step directly.
        let mut k = turn_start;
        while k < turn_end {
            if !is_work_item(&items[k]) {
                push_row(&mut rows, items, k, &mut open);
                k += 1;
                continue;
            }
            let start = k;
            while k < turn_end && is_work_item(&items[k]) {
                k += 1;
            }
            let active = busy && is_last_turn && k == turn_end;
            // Not `push_row`: work between charts keeps their report open.
            rows.push(if k - start == 1 && !active {
                DisplayRow::Item(start)
            } else {
                DisplayRow::WorkGroup { key: format!("wg-{}", items[start].key()), start, end: k - 1, active }
            });
        }
        if is_last_turn && busy {
            let live_group = matches!(rows.last(), Some(DisplayRow::WorkGroup { active: true, .. }));
            let streaming_text = matches!(items.get(turn_end.wrapping_sub(1)), Some(Item::Text { streaming: true, .. }));
            if !live_group && !streaming_text && !compacting(items) {
                rows.push(DisplayRow::Working);
            }
        }
    }

    rows
}

/// Folds each finished turn: of the rows after a user message, only the final assistant text,
/// errors and any notices after that text stay; the rest goes under one `Turn` row, which holds
/// them in its `body` when its key is in `expanded`. `times` holds the finished turns; a
/// running turn (including what was steered into it) is left as it is.
pub(super) fn collapse_turns(items: &[Item], rows: Vec<DisplayRow>, busy: bool, times: &HashMap<String, Option<u64>>, expanded: &HashSet<String>) -> Vec<DisplayRow> {
    // A turn starts at a user message, or at Home's `Events` row standing in for app messages.
    let is_user = |r: &DisplayRow| match r {
        DisplayRow::Item(i) => matches!(items.get(*i), Some(Item::User { .. })),
        DisplayRow::Events { events, .. } => !events.is_empty(),
        _ => false,
    };
    let last_user = items.iter().rposition(|i| matches!(i, Item::User { .. }));
    let mut out = Vec::with_capacity(rows.len());
    let mut rows = rows.into_iter().peekable();
    while let Some(row) = rows.next() {
        let user = match &row {
            DisplayRow::Item(i) => match items.get(*i) {
                Some(Item::User { key, at, .. }) => Some((*i, key, *at)),
                _ => None,
            },
            DisplayRow::Events { events, .. } => match events.last().and_then(|e| items.get(e.0).map(|it| (e.0, it))) {
                Some((i, Item::User { key, at, .. })) => Some((i, key, *at)),
                _ => None,
            },
            _ => None,
        };
        out.push(row);
        let Some((ix, key, at)) = user else { continue };
        let mut body = Vec::new();
        while let Some(r) = rows.next_if(|r| !is_user(r)) {
            body.push(r);
        }
        let settled = times.get(key);
        if busy && (Some(ix) == last_user || (settled.is_none() && at > 0)) {
            out.extend(body);
            continue;
        }
        let item = |r: &DisplayRow| match r {
            DisplayRow::Item(i) => items.get(*i),
            _ => None,
        };
        let answer = body.iter().rposition(|r| matches!(item(r), Some(Item::Text { text, .. }) if !text.trim().is_empty()));
        // Where the turn's own work ends: a compaction after it isn't part of it.
        let end = body.iter().rposition(|r| !matches!(item(r), Some(Item::Notice { .. } | Item::Compaction { .. } | Item::Handoff { .. }))).map_or(0, |j| j + 1);
        let stays: Vec<bool> = body.iter().enumerate().map(|(j, r)| {
            Some(j) == answer
                || (j >= end && matches!(item(r), Some(Item::Compaction { .. })))
                || matches!(item(r), Some(Item::Notice { error: true, .. }))
                || (answer.is_some_and(|a| j > a) && matches!(item(r), Some(Item::Notice { .. } | Item::Compaction { .. } | Item::Handoff { .. })))
        }).collect();
        // Charts, pages and images the user asked for stay out of the fold, in place.
        let visual = |r: &DisplayRow| match r {
            DisplayRow::Report { .. } => true,
            DisplayRow::Item(i) => items.get(*i).is_some_and(|it| is_chart(it) || matches!(it, Item::Tool { name, ok, .. } if *ok != Some(false) && crate::code::media::is_media(name))),
            _ => false,
        };
        let stays: Vec<bool> = body.iter().zip(stays).map(|(r, s)| s || visual(r)).collect();
        let (mut folded, mut steps) = (0, 0);
        for (r, _) in body.iter().zip(&stays).filter(|(_, stays)| !**stays) {
            let covered: Vec<usize> = match r {
                DisplayRow::Item(i) => vec![*i],
                DisplayRow::WorkGroup { start, end, .. } => (*start..=*end).collect(),
                DisplayRow::Report { items, .. } => items.clone(),
                _ => Vec::new(),
            };
            folded += covered.len().max(matches!(r, DisplayRow::Changes { .. }) as usize);
            steps += covered.iter().filter(|i| matches!(items.get(**i), Some(Item::Tool { .. } | Item::Reasoning { .. }))).count();
        }
        if folded == 0 {
            out.extend(body);
            continue;
        }
        let turn = format!("turn-{key}");
        let open = expanded.contains(&turn) || (cfg!(debug_assertions) && rows_demo());
        let ms = settled.copied().flatten();
        let (kept, inner): (Vec<_>, Vec<_>) = body.into_iter().zip(stays).partition(|(_, stays)| *stays);
        let inner = if open { inner.into_iter().map(|(r, _)| r).collect() } else { Vec::new() };
        out.push(DisplayRow::Turn { key: turn, ms, steps: if steps > 0 { steps } else { folded }, body: inner });
        out.extend(kept.into_iter().map(|(r, _)| r));
    }
    out
}

/// A subagent chat's place and state, for the header above it.
pub(super) struct SubCrumb {
    /// The subagent that started this one, if one did: its id and name.
    pub parent: Option<(String, String)>,
    pub name: String,
    /// The kind of agent, where the name doesn't already say it.
    pub role: String,
    state: &'static str,
    color: Hsla,
    time: String,
    /// Set while it runs: what Stop stops.
    stop: Option<String>,
}

/// A breadcrumb segment that goes somewhere.
pub(super) fn crumb_link(id: impl Into<ElementId>, label: String, c: Colors, go: impl Fn(&mut Window, &mut App) + 'static) -> Stateful<Div> {
    let id = id.into();
    div().id(id).min_w_0().truncate().px_1().rounded_md().cursor_pointer().text_color(c.muted)
        .hover(move |d| d.text_color(c.fg))
        .tooltip(tip("Back to Main (⌘[ or Esc)"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            go(window, cx);
        })
        .child(label)
}

/// The breadcrumb's last part: ` / name role`. It keeps its room (`room` px at most); the
/// segments before it give way.
pub(super) fn crumb_end(name: String, role: String, room: f32, c: Colors) -> Div {
    div().flex_shrink_0().flex().items_center().gap_1p5()
        .child(div().text_color(c.subtle).child("/"))
        .child(div().max_w(px(room)).truncate().font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(name))
        .when(!role.is_empty(), |d| d.child(div().max_w(px(room * 0.5)).truncate().font_weight(FontWeight::NORMAL).text_color(c.subtle).child(role)))
}

/// The open subagent's segments after the thread's: `[/ parent] / name role`.
pub(super) fn sub_segments(view: &Entity<CodeView>, crumb: &SubCrumb, room: f32, c: Colors) -> Div {
    let target = view.clone();
    div().flex().items_center().gap_1p5().min_w_0().debug_selector(|| "sub-crumb".to_string())
        .when_some(crumb.parent.clone(), |d, (id, name)| {
            d.child(div().flex_shrink_0().text_color(c.subtle).child("/"))
                .child(crumb_link("sub-crumb-parent", name, c, move |window, cx| target.update(cx, |v, cx| v.open_sub(Some(id.clone()), window, cx))))
        })
        .child(crumb_end(crumb.name.clone(), crumb.role.clone(), room, c))
}

/// The open subagent's state, time and Stop.
pub(super) fn sub_status(view: &Entity<CodeView>, crumb: &SubCrumb, c: Colors) -> Div {
    let target = view.clone();
    div().flex_shrink_0().flex().items_center().gap_2().text_size(px(11.5))
        .child(div().text_color(crumb.color).child(crumb.state))
        .when(!crumb.time.is_empty(), |d| d.child(div().text_color(c.subtle).child(crumb.time.clone())))
        .when_some(crumb.stop.clone(), |d, id| {
            d.child(
                div().id("cw-sub-stop").debug_selector(|| "cw-sub-stop".to_string()).flex_shrink_0().flex().items_center().gap_1().px_1p5().h(px(22.0)).rounded_md().border_1().border_color(alpha(c.danger, 0.4)).cursor_pointer().text_color(c.danger)
                    .hover(move |d| d.bg(alpha(c.danger, 0.14)))
                    .tooltip(tip("Stop this sub-agent"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        target.update(cx, |v, cx| v.send(Cmd::StopTask(id.clone()), cx));
                    })
                    .child(Icon::new(IconName::CircleStop).size(px(12.0)))
                    .child("Stop"),
            )
        })
}

fn turn_label(ms: Option<u64>, steps: usize) -> String {
    let unit = if steps == 1 { "step" } else { "steps" };
    match ms {
        Some(ms) => format!("Worked for {} · {steps} {unit}", elapsed(ms.max(1000))),
        None => format!("Worked · {steps} {unit}"),
    }
}

fn turn_row(env: &Env, items: &[Item], key: &str, ms: Option<u64>, steps: usize, rows: &[DisplayRow]) -> AnyElement {
    let c = env.c;
    let open = env.open(key, false);
    let toggled = env.toggled.get(key).copied();
    let (view, k) = (env.view.clone(), key.to_string());
    let selector = key.to_string();
    let pad = if env.compact { 1.5 } else { 3.0 };
    let group = SharedString::from(format!("grp-{key}"));
    let head = div()
        .id(SharedString::from(key.to_string()))
        .group(group.clone())
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .gap(ROW_GAP)
        .h(px(ROW_H))
        .cursor_pointer()
        .text_size(px(12.0 * env.scale))
        .text_color(c.muted)
        .hover(move |d| d.text_color(c.fg))
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
        })
        // Mockup `.tcol`: "› Worked for 18m 04s  13 steps", the count dimmer.
        .child(icon_col(hover_chev(&group, key, open, toggled, c)))
        .map(|d| match turn_label(ms, steps).split_once(" · ") {
            Some((head, meta)) => d.child(head.to_string()).child(div().ml(SP_2).text_size(px(11.0 * env.scale)).text_color(c.subtle).child(meta.to_string())),
            None => d.child(turn_label(ms, steps)),
        });
    let mut wrap = div().w_full().flex().flex_col().py(px(pad)).child(div().w_full().flex().child(head));
    if !rows.is_empty() {
        // Capped at 40% of the pane like an expanded work group; the groups inside open to their
        // full height, so there is one scroll, not one in another.
        let inner_env = Env { height: 1.0e7, ..env.clone() };
        let children: Vec<AnyElement> = rows.iter().map(|r| render_row(&inner_env, items, r, false)).collect();
        let list = WorkGroupScroll {
            id: ElementId::Name(SharedString::from(format!("turn-scroll-{key}"))),
            max_h: px(work_group_max_h(env.height)),
            fade_color: if env.refs.is_some() { c.panel } else { c.app },
            handle: env.wg_scrolls.borrow_mut().entry(key.to_string()).or_default().clone(),
            view: env.view.clone(),
            children,
        };
        let dbg = key.to_string();
        let body = div().flex().flex_col().pt_1().debug_selector(move || format!("turn-body-{dbg}")).child(list);
        wrap = wrap.child(toggle_body(key, toggled, body));
    }
    enter(env, key, wrap)
}

/// The items a row draws as messages (`text_row`, `user_row`): itself, a work group's, or an open
/// turn's.
fn markdown_items(row: &DisplayRow, out: &mut Vec<usize>) {
    match row {
        DisplayRow::Item(ix) => out.push(*ix),
        DisplayRow::WorkGroup { start, end, .. } => out.extend(*start..=*end),
        DisplayRow::Turn { body, .. } => body.iter().for_each(|r| markdown_items(r, out)),
        _ => {}
    }
}

/// One transcript row (all but the setup row, which needs the app); `first` is the list's first row.
fn render_row(env: &Env, items: &[Item], row: &DisplayRow, first: bool) -> AnyElement {
    match row {
        DisplayRow::Setup { .. } | DisplayRow::Tail { .. } => div().into_any_element(),
        DisplayRow::Working => working_row(env),
        DisplayRow::Turn { key, ms, steps, body } => turn_row(env, items, key, *ms, *steps, body),
        DisplayRow::Events { key, events } => super::home_events::events_row(env, items, key, events),
        DisplayRow::Changes { key, card } => super::home_events::changes_card(env, key, card),
        DisplayRow::SubThreads { key, card } => super::root::thread_view::render_inline_sub_threads_card(env, key, card),
        DisplayRow::Report { key, items: charts } => report_row(env, key, charts.iter().filter_map(|ix| items.get(*ix))),
        DisplayRow::WorkGroup { key, start, end, active } => work_group_row(env, items, key, *start, *end, *active),
        DisplayRow::Item(item_ix) => {
            let (prev, next) = (item_ix.checked_sub(1).and_then(|i| items.get(i)), items.get(item_ix + 1));
            match items.get(*item_ix) {
                Some(item) => render_item(env, item, first, prev, next),
                None => div().into_any_element(),
            }
        }
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    let clean: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max {
        clean
    } else {
        let mut out: String = clean.chars().take(max.saturating_sub(1)).collect();
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
        out
    }
}

fn file_label(raw: &str) -> String {
    let first = raw.split_whitespace().next().unwrap_or("");
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    truncate_chars(base, 36)
}

/// `file_label` for an edit's title, which lists every file of a batch: "server.js +1".
fn edit_label(title: &str) -> String {
    let mut files = title.split(", ");
    let first = file_label(files.next().unwrap_or(""));
    match files.count() {
        0 => first,
        more => format!("{first} +{more}"),
    }
}

fn is_edit(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "edit" | "multiedit" | "notebookedit")
}

fn host_label(raw: &str) -> String {
    let s = raw.trim();
    let stripped = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).unwrap_or(s);
    let stripped = stripped.strip_prefix("www.").unwrap_or(stripped);
    let host = stripped.split('/').next().unwrap_or(stripped);
    truncate_chars(host, 36)
}

fn capitalize_first(s: String) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => s,
    }
}

/// Short, subtle status description for the active compact row (no raw tool chrome).
fn describe_step(step: Option<&Item>) -> String {
    capitalize_first(describe_step_raw(step))
}

fn describe_step_raw(step: Option<&Item>) -> String {
    match step {
        None => "Working…".into(),
        Some(Item::Reasoning { streaming: true, .. }) => "Thinking…".into(),
        Some(Item::Reasoning { streaming: false, .. }) => "Working…".into(),
        Some(Item::Tool { name, title, input, .. }) => {
            let desc = input.get("description").and_then(|v| v.as_str()).map(str::trim).unwrap_or("");
            let title = crate::code::tool_summary::display_title(name, input, title);
            let title = title.as_str();
            let lower = name.to_ascii_lowercase();
            match lower.as_str() {
                "read" | "ls" | "list" => {
                    let f = file_label(title);
                    if f.is_empty() { "Reading file".into() } else { format!("Reading {f}") }
                }
                "edit" | "multiedit" | "notebookedit" => {
                    let f = edit_label(title);
                    if f.is_empty() { "Editing file".into() } else { format!("Editing {f}") }
                }
                "write" => {
                    let f = file_label(title);
                    if f.is_empty() { "Writing file".into() } else { format!("Writing {f}") }
                }
                "grep" => if title.is_empty() { "Searching files".into() } else { format!("Searching {}", truncate_chars(title, 36)) },
                "glob" | "find" => if title.is_empty() { "Finding files".into() } else { format!("Finding {}", truncate_chars(title, 36)) },
                "bash" | "shell" | "powershell" => {
                    if !desc.is_empty() {
                        truncate_chars(desc, 48)
                    } else {
                        let cmd = title.lines().next().map(str::trim).unwrap_or("");
                        if cmd.is_empty() { "Running command".into() } else { format!("Running {}", truncate_chars(cmd, 40)) }
                    }
                }
                "agent" | "task" => {
                    if !desc.is_empty() {
                        truncate_chars(desc, 48)
                    } else if !title.is_empty() {
                        format!("Running agent · {}", truncate_chars(title, 34))
                    } else {
                        "Running sub-agent".into()
                    }
                }
                "websearch" | "codesearch" => if title.is_empty() { "Searching the web".into() } else { format!("Searching web · {}", truncate_chars(title, 34)) },
                "webfetch" | "fetch" => {
                    let h = host_label(title);
                    if h.is_empty() { "Fetching page".into() } else { format!("Fetching {h}") }
                }
                "todowrite" | "updateplan" | "todos" | "taskcreate" | "taskupdate" => "Updating plan".into(),
                "askuserquestion" | "question" => "Asking a question".into(),
                "exitplanmode" => "Presenting plan".into(),
                "background" => if title.is_empty() { "Managing background task".into() } else { truncate_chars(title, 48) },
                n if winfer_backend::media::is_show_image(n) => "Showing an image".into(),
                n if winfer_backend::media::is_show_html(n) => if title.is_empty() { "Rendering a page".into() } else { format!("Rendering {}", truncate_chars(title, 36)) },
                n if n.ends_with(" · visualize") || n == "visualize" => {
                    if !title.is_empty() {
                        format!("Visualizing {}", truncate_chars(title, 36))
                    } else {
                        "Creating visualization".into()
                    }
                }
                _ => {
                    if !desc.is_empty() {
                        truncate_chars(desc, 48)
                    } else if !title.is_empty() {
                        truncate_chars(title, 48)
                    } else if !name.is_empty() {
                        format!("Running {}", truncate_chars(name, 36))
                    } else {
                        "Working…".into()
                    }
                }
            }
        }
        _ => "Working…".into(),
    }
}

/// Maximum height of an expanded compacted work group: 40% of the pane height.
fn work_group_max_h(pane_h: f32) -> f32 {
    let h = if pane_h <= 1.0 { 600.0 } else { pane_h };
    (h * 0.4).max(80.0).round()
}

/// winfer's own notices while it waits out a usage limit (the harness's `LimitWait`).
const PAUSED_NOTE: &str = "Out of usage. Paused:";
const QUEUED_NOTES: [&str; 2] = ["Queued until the usage limit resets", "Queued behind the messages sent while out of usage"];

fn is_note(item: &Item, prefixes: &[&str]) -> bool {
    matches!(item, Item::Notice { text, error: false, .. } if prefixes.iter().any(|p| text.starts_with(p)))
}

/// What the provider said about the limit in the turn that ends in the pause notice at `pause`.
fn limit_replies(items: &[Item], pause: usize) -> impl Iterator<Item = (usize, &str)> {
    let from = items[..pause].iter().rposition(|i| matches!(i, Item::User { .. })).map_or(0, |u| u + 1);
    (from..pause).filter_map(move |ix| match &items[ix] {
        Item::Text { text, streaming: false, .. } | Item::Notice { text, error: true, .. } if super::root::limit_reply(text) => Some((ix, text.as_str())),
        _ => None,
    })
}

/// A usage limit is said once. While it holds the session (`paused`, or messages still `queued`)
/// the block above the composer says it, so what repeats it leaves the transcript. Once the pause
/// is over the provider's reply is the record and the pause notice (stale by then) stays out,
/// unless it is the only trace of the limit. Other errors are never touched.
fn without_limit_repeats(mut items: Vec<Item>, paused: bool, queued: bool) -> Vec<Item> {
    let live = items.iter().rposition(|i| is_note(i, &[PAUSED_NOTE])).filter(|_| paused);
    let mut out = HashSet::new();
    for (ix, item) in items.iter().enumerate() {
        if is_note(item, &[PAUSED_NOTE]) {
            let replies: Vec<usize> = limit_replies(&items, ix).map(|r| r.0).collect();
            if Some(ix) == live {
                out.extend(replies);
                out.insert(ix);
            } else if !replies.is_empty() {
                out.insert(ix);
            }
        } else if (paused || queued) && is_note(item, &QUEUED_NOTES) {
            out.insert(ix);
        }
    }
    let mut ix = 0;
    items.retain(|_| {
        ix += 1;
        !out.contains(&(ix - 1))
    });
    items
}

/// The limit block's title, and whether the provider named no reset time.
fn limit_facts(items: &[Item]) -> (&'static str, bool) {
    let Some(pause) = items.iter().rposition(|i| is_note(i, &[PAUSED_NOTE])) else { return ("Out of usage", false) };
    let said = limit_replies(items, pause).map(|r| r.1.to_lowercase()).collect::<String>();
    let title = if said.contains("5-hour") {
        "Stopped at the 5h limit"
    } else if said.contains("weekly") {
        "Stopped at the weekly limit"
    } else {
        "Out of usage"
    };
    (title, matches!(&items[pause], Item::Notice { text, .. } if text.contains("reset time isn't known")))
}

/// Changes whenever the setup row's height can: its phase, what's open, and each step's text.
fn setup_signature(setup: &ThreadSetup) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (std::mem::discriminant(&setup.phase), setup.collapsed, setup.details_open, &setup.note).hash(&mut h);
    for step in &setup.steps {
        (std::mem::discriminant(&step.status), step.output.len(), step.output_truncated).hash(&mut h);
    }
    h.finish()
}

fn row_signature(row: &DisplayRow, items: &[Item], env_flipped: &HashSet<String>, env_toggled: &HashMap<String, (u64, bool)>, now: u64, wg_max_h: u32) -> u64 {
    match row {
        DisplayRow::Item(ix) => items.get(*ix).map_or(0, |i| signature(i, env_flipped, env_toggled, now)),
        DisplayRow::Setup { sig } | DisplayRow::Tail { sig } => *sig,
        DisplayRow::Working => u64::MAX,
        DisplayRow::Turn { key, ms, steps, body } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (key, ms, steps, env_flipped.contains(key), env_toggled.get(key)).hash(&mut h);
            if !body.is_empty() {
                wg_max_h.hash(&mut h);
                for r in body {
                    row_signature(r, items, env_flipped, env_toggled, now, wg_max_h).hash(&mut h);
                }
            }
            h.finish()
        }
        DisplayRow::Changes { key, card } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (key, &card.title, card.summary.files(), card.summary.insertions, card.summary.deletions, env_flipped.contains(key), env_toggled.get(key)).hash(&mut h);
            h.finish()
        }
        DisplayRow::SubThreads { key, card } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (key, card.as_ref(), env_flipped.contains(key), env_toggled.get(key)).hash(&mut h);
            h.finish()
        }
        DisplayRow::Events { key, events } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (key, events, env_flipped.contains(key), env_toggled.get(key)).hash(&mut h);
            for (ix, _) in events {
                if let Some(i) = items.get(*ix) {
                    signature(i, env_flipped, env_toggled, now).hash(&mut h);
                    for n in 0..4 {
                        let k = format!("evrep-{}-{n}", i.key());
                        (env_flipped.contains(&k), env_toggled.get(&k)).hash(&mut h);
                    }
                }
            }
            h.finish()
        }
        DisplayRow::Report { key, items: charts } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            key.hash(&mut h);
            for ix in charts {
                items.get(*ix).map(|i| signature(i, env_flipped, env_toggled, now)).hash(&mut h);
            }
            h.finish()
        }
        DisplayRow::WorkGroup { key, start, end, active } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            key.hash(&mut h);
            (*start, *end, *active).hash(&mut h);
            let open = env_flipped.contains(key);
            open.hash(&mut h);
            env_toggled.get(key).hash(&mut h);
            if open || env_toggled.contains_key(key) {
                wg_max_h.hash(&mut h);
                for it in items.get(*start..=*end).unwrap_or(&[]) {
                    signature(it, env_flipped, env_toggled, now).hash(&mut h);
                }
            } else {
                let slice = items.get(*start..=*end).unwrap_or(&[]);
                let mut tool_count = 0usize;
                let mut last_work: Option<&Item> = None;
                for it in slice {
                    match it {
                        Item::Tool { .. } => {
                            tool_count += 1;
                            last_work = Some(it);
                        }
                        Item::Reasoning { .. } => {
                            last_work = Some(it);
                        }
                        _ => {}
                    }
                }
                tool_count.hash(&mut h);
                if *active {
                    describe_step(last_work).hash(&mut h);
                }
            }
            h.finish()
        }
    }
}

fn signature(item: &Item, env_flipped: &HashSet<String>, env_toggled: &HashMap<String, (u64, bool)>, now: u64) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    item.key().hash(&mut h);
    env_flipped.contains(item.key()).hash(&mut h);
    env_toggled.get(item.key()).hash(&mut h);
    match item {
        Item::User { text, images, .. } => (text.len(), images.len()).hash(&mut h),
        Item::Text { text, streaming, .. } => (text.len(), *streaming).hash(&mut h),
        Item::Reasoning { text, streaming, ended, .. } => {
            (text.len(), *streaming, ended.is_some()).hash(&mut h);
            if *streaming {
                (now / 1000).hash(&mut h);
            }
        }
        Item::Tool { name, title, input, output, ok, diff, ended, .. } => {
            let desc = input.get("description").and_then(|v| v.as_str()).unwrap_or("");
            let input_keys = input.as_object().map_or(0, serde_json::Map::len);
            (name.as_str(), title.as_str(), desc, input_keys, output.len(), *ok, diff.as_ref().map(String::len), ended.is_some()).hash(&mut h);
            // A page's snapshot arriving changes its height.
            if crate::code::media::is_media(name) {
                super::media::revision().hash(&mut h);
            }
            if super::root::server_card::is_cloud(name) {
                super::root::server_card::revision().hash(&mut h);
                if let Some(s) = super::root::server_card::of(item) {
                    let steps = format!("steps-{}", s.id);
                    (env_flipped.contains(&steps), env_toggled.get(&steps)).hash(&mut h);
                }
            }
            if ended.is_none() {
                (now / 1000).hash(&mut h);
            }
        }
        Item::Notice { text, .. } => text.len().hash(&mut h),
        // One line high whatever it says, until its summary is open under it.
        Item::Compaction { c, .. } => (c.phase, c.ended.is_some(), if c.running() { 0 } else { c.summary.len() }).hash(&mut h),
        Item::Handoff { from_model, from_actual, to_model, .. } => {
            (from_model.as_str(), from_actual.as_deref(), to_model.as_str(), model_name(from_model, from_actual.as_deref()), model_name(to_model, None)).hash(&mut h);
        }
    }
    h.finish()
}

pub(super) fn data_image(url: &str) -> Option<Arc<Image>> {
    let (head, body) = url.split_once(',')?;
    let format = match head.strip_prefix("data:")?.split(';').next()? {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(body).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

fn encode_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).ok()?;
    Some(out)
}

pub(super) fn attachment_from_path(path: &std::path::Path) -> Option<Attachment> {
    if path.is_dir() {
        return None;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty())?;
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
    let direct_mime = match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        _ => None,
    };
    if let Some(mime) = direct_mime {
        let bytes = std::fs::read(path).ok()?;
        return Some(Attachment { data: base64::engine::general_purpose::STANDARD.encode(bytes), mime: mime.into(), name, path: None });
    }
    if matches!(ext.as_deref(), Some("bmp" | "tif" | "tiff")) {
        if let Ok(raw) = std::fs::read(path) {
            if let Some(png) = encode_png(&raw) {
                return Some(Attachment { data: base64::engine::general_purpose::STANDARD.encode(png), mime: "image/png".into(), name, path: None });
            }
        }
    }
    Some(Attachment { data: String::new(), mime: String::new(), name, path: Some(path.to_string_lossy().into_owned()) })
}

pub(super) fn attachment_from_clipboard_image(img: &Image, existing: usize) -> Option<Attachment> {
    let (mime, ext, bytes) = match img.format {
        ImageFormat::Png => ("image/png", "png", img.bytes.clone()),
        ImageFormat::Jpeg => ("image/jpeg", "jpg", img.bytes.clone()),
        ImageFormat::Gif => ("image/gif", "gif", img.bytes.clone()),
        ImageFormat::Webp => ("image/webp", "webp", img.bytes.clone()),
        _ => ("image/png", "png", encode_png(&img.bytes)?),
    };
    if bytes.is_empty() {
        return None;
    }
    let name = if existing == 0 { format!("pasted-image.{ext}") } else { format!("pasted-image-{}.{ext}", existing + 1) };
    Some(Attachment { data: base64::engine::general_purpose::STANDARD.encode(bytes), mime: mime.into(), name, path: None })
}

impl CodeView {
    pub fn new(model: Entity<CodeModel>, app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (home, initial_draft, initial_rev) = {
            let m = model.read(cx);
            (crate::voice::home_pane(&m.pane_id) == Some(crate::voice::HomePane::Conductor), m.draft.clone(), m.draft_rev)
        };
        let placeholder = if home { "Ask Home…  (@ for workspaces, / for commands)" } else { "Message WinferCode…  (/ for commands, @ for files)" };
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 3).soft_wrap(true).submit_on_enter(true).placeholder(placeholder));
        if !initial_draft.is_empty() {
            input.update(cx, |s, cx| s.set_value(initial_draft, window, cx));
        }
        let view_id = cx.entity_id();
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Focus => {
                if let Some(tile_id) = this.host_tile_id.clone() {
                    this.app.update(cx, |s, cx| {
                        if s.focused_pane_id.as_deref() != Some(tile_id.as_str()) {
                            s.focus_pane(&tile_id);
                            cx.notify();
                        }
                    });
                    return;
                }
                let pane_id = this.model.read(cx).pane_id.clone();
                // Home's chats run under ids no workspace lists: claiming the pane focus for one
                // would make Root's focus sync hand the keyboard to a terminal for that id.
                if crate::voice::is_orchestrator(&pane_id) {
                    return;
                }
                this.app.update(cx, |s, cx| {
                    let switch_ws = s.pane(&pane_id).is_some_and(|p| p.workspace_id != crate::model::NO_PROJECT_WORKSPACE_ID && p.workspace_id != s.active_workspace_id);
                    if s.focused_pane_id.as_deref() != Some(pane_id.as_str()) || switch_ws {
                        s.focus_pane(&pane_id);
                        cx.notify();
                    }
                });
            }
            InputEvent::PressEnter { shift: false, secondary: false } => this.enter(window, cx),
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                this.model.update(cx, |m, cx| m.set_draft_from(text.clone(), Some(view_id), cx));
                this.popup = 0;
                this.popup_closed_at = None;
                this.popup_scroll.set_offset(point(px(0.0), px(0.0)));
                if text.contains('@') && !this.asked_files {
                    this.asked_files = true;
                    this.model.update(cx, |m, cx| m.send(Cmd::Files, cx));
                }
                cx.notify();
            }
            _ => {}
        })
        .detach();
        let mut seen_clears = model.read(cx).state.clears;
        cx.observe(&model, move |this, model, cx| {
            // A cleared chat starts empty: the finished setup row goes with its messages. One
            // still running or failed stays, it has buttons to act on.
            let (clears, pane) = { let m = model.read(cx); (m.state.clears, m.pane_id.clone()) };
            if clears != seen_clears {
                seen_clears = clears;
                this.app.update(cx, |s, cx| {
                    if s.pane_setups.get(&pane).is_some_and(|st| st.phase == winfer_core::setup::SetupPhase::Done) {
                        s.pane_setups.remove(&pane);
                        cx.notify();
                    }
                });
            }
            this.arm_plan_hide(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&model, |_, _, _: &CodeEvent, _| {}).detach();
        let list = ListState::new(0, ListAlignment::Bottom, px(800.0));
        list.set_follow_mode(FollowMode::Tail);
        let me = cx.entity_id();
        cx.on_release(move |_, _| super::live_html::forget(me)).detach();
        Self { step_scroll: ScrollHandle::new(), step_followed: None, row_pad: ROW_PAD, dictation: None, voice: None, model, app, list, rows: Rc::new(Vec::new()), sigs: Vec::new(), input, seen_rev: initial_rev, flipped: if cfg!(debug_assertions) && std::env::var("WINFER_NATIVE_CODE_DEMO").is_ok_and(|v| v == "diff") { ["t1", "t2", "t3", "t4"].map(String::from).into() } else { HashSet::new() }, swarm_folds: HashSet::new(), swarm_dismissed: None, toggled: HashMap::new(), toggle_seq: 0, scroll_end_pending: false, pane_size: Size::default(), zoom_accum: Pixels::ZERO, images: Rc::new(RefCell::new(HashMap::new())), wg_scrolls: Rc::new(RefCell::new(HashMap::new())), popup: 0, popup_scroll: ScrollHandle::new(), popup_closed_at: None, picks: HashMap::new(), ask_steps: HashMap::new(), ask_other: HashMap::new(), ask_prev_hint: None, asked_files: false, ticking: false, born: HashMap::new(), seeded: false, picker: Default::default(), usage_sheet: Default::default(), task_log_scroll: Default::default(), preview: None, last_user: None, composer_rows: 3, visible: PAGE_ROWS, hidden: 0, seen_items: 0, load_pending: false, focus: cx.focus_handle(), restore_composer_focus: false, plan_hide_armed: None, refs: None, changes: Vec::new(), sub_threads: None, tail: None, sub: None, host_header: false, main_place: None, scroll_restore: None, hint: None, host_tile_id: None, steps: Vec::new(), step_jump: None, step_pin: None, md: Default::default() }
    }

    /// Once the plan is complete, re-render after `PLAN_HIDE_MS` so `render_plan` drops it.
    fn arm_plan_hide(&mut self, cx: &mut Context<Self>) {
        let Some(done_at) = self.model.read(cx).state.plan_done_at else {
            self.plan_hide_armed = None;
            return;
        };
        if self.plan_hide_armed == Some(done_at) {
            return;
        }
        self.plan_hide_armed = Some(done_at);
        let wait = (done_at + PLAN_HIDE_MS).saturating_sub(now_ms()) + 50;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(wait)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// True when a full-pane modal sheet or image lightbox is covering the chat.
    fn has_blocking_modal(&self, cx: &App) -> bool {
        let st = &self.model.read(cx).state;
        self.preview.is_some() || (st.swarm_view.is_some() && self.sub.is_none()) || st.sheet.is_some_and(|s| !matches!(s, Sheet::Model | Sheet::Effort | Sheet::Mode))
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        if self.has_blocking_modal(cx) || self.sub.is_some() {
            self.focus.focus(window, cx);
            return;
        }
        // `TextareaState::focus` also (re)starts the caret blink; focusing the bare handle of a
        // freshly created pane can leave the caret hidden.
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        // Before the chat says what it runs as, the next mode would be a guess.
        if self.model.read(cx).state.loading() {
            return;
        }
        let cur = self.model.read(cx).state.mode;
        let next = Mode::ALL[(Mode::ALL.iter().position(|m| *m == cur).unwrap_or(0) + 1) % Mode::ALL.len()];
        self.send(Cmd::SetMode(next), cx);
    }

    fn draft(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Nothing typed in the composer (Home's Esc goes back only then).
    pub(super) fn composer_empty(&self, cx: &App) -> bool {
        self.draft(cx).is_empty()
    }

    /// Home's task numbers and machine names, linked in this chat's text.
    pub(super) fn set_refs(&mut self, refs: super::root::home_nav::Refs, cx: &mut Context<Self>) {
        if self.refs.as_deref() != Some(&refs) {
            self.refs = Some(Rc::new(refs));
            cx.notify();
        }
    }

    pub(super) fn set_voice(&mut self, voice: Option<(super::root::voice_strip::Strip, Option<String>)>, cx: &mut Context<Self>) {
        if self.voice != voice {
            self.voice = voice;
            cx.notify();
        }
    }

    pub(super) fn set_changes(&mut self, changes: &[winfer_core::change_summary::ChangeCard], cx: &mut Context<Self>) {
        if !self.changes.iter().map(|c| &**c).eq(changes) {
            self.changes = changes.iter().cloned().map(Rc::new).collect();
            cx.notify();
        }
    }

    pub(super) fn set_sub_threads(&mut self, card: Option<super::root::thread_view::SubThreadsCard>, cx: &mut Context<Self>) {
        if self.sub_threads.as_deref() != card.as_ref() {
            self.sub_threads = card.map(Rc::new);
            cx.notify();
        }
    }

    pub(super) fn set_tail(&mut self, tail: Option<(u64, Tail)>, cx: &mut Context<Self>) {
        if self.tail.as_ref().map(|t| t.0) != tail.as_ref().map(|t| t.0) {
            cx.notify();
        }
        self.tail = tail;
    }

    /// The composer's hint, e.g. who it talks to when Home shows a task's agent.
    pub(super) fn set_placeholder(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.hint.as_deref() != Some(text) {
            self.hint = Some(text.to_string());
            let text = text.to_string();
            self.input.update(cx, |i, cx| i.set_placeholder(text, window, cx));
        }
    }

    /// Restores the default composer hint when a view returns to a standalone pane tile.
    pub(super) fn reset_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hint.take().is_some() {
            let home = crate::voice::home_pane(&self.model.read(cx).pane_id) == Some(crate::voice::HomePane::Conductor);
            let placeholder = if home { "Ask Home…  (@ for workspaces, / for commands)" } else { "Message WinferCode…  (/ for commands, @ for files)" };
            self.input.update(cx, |i, cx| i.set_placeholder(placeholder, window, cx));
        }
    }

    /// Associates this view with a host Overview thread tile (`"thread:<task_id>"`) so focusing
    /// the composer keeps tile focus on the thread tile rather than a headless pane id.
    pub(super) fn set_host_tile(&mut self, tile_id: Option<String>) {
        self.host_tile_id = tile_id;
    }

    fn set_input(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        let line = text.matches('\n').count() as u32;
        let col = text.rsplit('\n').next().map_or(0, |s| s.encode_utf16().count()) as u32;
        self.popup = 0;
        self.popup_closed_at = None;
        self.popup_scroll.set_offset(point(px(0.0), px(0.0)));
        self.input.update(cx, |s, cx| {
            s.set_value(text.clone(), window, cx);
            if !text.is_empty() {
                s.set_cursor_position(Position::new(line, col), window, cx);
            }
        });
    }

    /// The composer's Enter: completes a half-typed command, answers a question, or sends.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft(cx);
        let t = text.trim().to_string();
        if t.starts_with('/') && !t.contains(char::is_whitespace) {
            let skills = self.model.read(cx).state.skills.clone();
            let matches = commands::matching_with_skills(&t, &skills);
            if let Some((c, _)) = matches.get(self.popup.min(matches.len().saturating_sub(1))) {
                if *c != t {
                    self.set_input(&format!("{c} "), window, cx);
                    return;
                }
            }
        }
        let mentions = self.mention_matches(&text, cx);
        if let Some((path, ..)) = mentions.get(self.popup.min(mentions.len().saturating_sub(1))) {
            let at = text.rfind('@').unwrap_or(0);
            self.set_input(&format!("{}@{path} ", &text[..at]), window, cx);
            return;
        }
        let model = self.model.clone();
        // A question in the composer: Enter takes the typed text as this question's answer and moves on.
        if let Some(a) = self.composer_ask(cx) {
            self.ask_advance(&a, window, cx);
            return;
        }
        // One asked from elsewhere (a subagent's chat) still takes the typed text as its answer.
        let question = model.read(cx).state.approvals.iter().find(|a| !a.questions.is_empty()).cloned();
        if let (Some(a), false) = (question, t.is_empty()) {
            model.update(cx, |m, cx| m.send(Cmd::Answer { id: a.id.clone(), answers: vec![t.clone()] }, cx));
            self.set_input("", window, cx);
            return;
        }
        if t.is_empty() && model.read(cx).attachments.is_empty() {
            return;
        }
        // Cleared first: a message that can't go yet (its files still uploading) comes back into it.
        self.set_input("", window, cx);
        let view_id = cx.entity_id();
        self.model.update(cx, |m, cx| m.set_draft_from(String::new(), Some(view_id), cx));
        let effect = model.update(cx, |m, cx| m.run(&t, cx));
        if let Some(Effect::Copy(text)) = effect {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.model.update(cx, |m, cx| {
                m.state.notice("Copied the last reply.");
                cx.notify();
            });
        } else if let Some(Effect::Sidebar(on)) = effect {
            self.model.update(cx, |m, cx| {
                m.plan_sidebar = on.unwrap_or(!m.plan_sidebar);
                let on = m.plan_sidebar;
                m.state.notice(if on { "Plan sidebar on (shows when the pane is wide enough)" } else { "Plan sidebar off" });
                cx.notify();
            });
        }
        self.after_command(cx);
    }

    /// Runs a command picked from the help sheet.
    pub(super) fn run_from_sheet(&mut self, cmd: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_input(cmd, window, cx);
        self.enter(window, cx);
    }

    fn after_command(&mut self, cx: &mut Context<Self>) {
        let sheet = self.model.read(cx).state.sheet;
        match sheet {
            Some(Sheet::Usage) => {
                self.usage_sheet.open(super::code_usage_sheet::UsageTab::Overview);
                let tokens = self.model.read(cx).state.usage.context;
                if tokens > 0 {
                    self.model.update(cx, |m, cx| m.send(Cmd::ContextBreakdown { tokens }, cx));
                }
            }
            Some(Sheet::Compaction) => {
                self.usage_sheet.open(super::code_usage_sheet::UsageTab::Compaction);
                let tokens = self.model.read(cx).state.usage.context;
                if tokens > 0 {
                    self.model.update(cx, |m, cx| m.send(Cmd::ContextBreakdown { tokens }, cx));
                }
            }
            _ => {}
        }
    }

    /// `@mention` being typed at the end of the text: `(at_offset, query)`.
    fn mention_at(text: &str) -> Option<(usize, &str)> {
        let at = text.rfind('@')?;
        let query = &text[at + 1..];
        if query.contains(char::is_whitespace) || (at > 0 && !text[..at].ends_with(char::is_whitespace)) {
            return None;
        }
        Some((at, query))
    }

    /// What `@` offers: the paired machines, then the project's files; in Home's chat its
    /// workspaces and models instead of files. `(token, detail)`.
    fn mention_matches(&self, text: &str, cx: &App) -> Vec<(String, String, Option<bool>)> {
        let Some((at, query)) = Self::mention_at(text) else { return Vec::new() };
        if self.popup_closed_at == Some(at) {
            return Vec::new();
        }
        let q = query.to_lowercase();
        let m = self.model.read(cx);
        let known = m.known_mentions();
        let mut rows: Vec<(String, String, Option<bool>)> = crate::code::mentions::matching(&known, &q).into_iter().map(|x| (x.token.clone(), x.detail.clone(), x.machine.as_ref().map(|m| m.online))).collect();
        if m.mentions.is_empty()
            && let Some(files) = &m.state.files
        {
            rows.extend(files.iter().filter(|p| p.to_lowercase().contains(&q)).take(200).map(|p| (p.clone(), String::new(), None)));
        }
        rows
    }

    /// `(label, hint, text to insert, online)`; online only for a paired machine (its status dot).
    fn popup_rows(&self, text: &str, cx: &App) -> Vec<(String, String, String, Option<bool>)> {
        let t = text.trim_start();
        if t.starts_with('/') && !t.contains(char::is_whitespace) {
            let skills = &self.model.read(cx).state.skills;
            return commands::matching_with_skills(t, skills)
                .into_iter()
                .map(|(cmd, d)| {
                    let insert = format!("{cmd} ");
                    (cmd, d, insert, None)
                })
                .collect();
        }
        if let Some((at, _)) = Self::mention_at(text) {
            let prefix = &text[..at];
            return self
                .mention_matches(text, cx)
                .into_iter()
                .map(|(f, detail, online)| {
                    let insert = format!("{prefix}@{f} ");
                    (f, detail, insert, online)
                })
                .collect();
        }
        Vec::new()
    }

    /// PageUp/PageDown/Home/End scroll the transcript. Home/End only do so while the composer is
    /// empty, so they still move the caret in a draft (on macOS they always scroll, as in Cocoa).
    /// Shows a subagent's read-only chat (None: back to the conversation, where it was left).
    pub(super) fn open_sub(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if id == self.sub {
            return;
        }
        if self.sub.is_none() {
            let place = (!self.list.is_following_tail()).then(|| self.list.logical_scroll_top());
            self.main_place = Some((place, self.visible, self.seen_items));
        }
        self.sub = id;
        self.sigs.clear();
        self.list.reset(0);
        self.hidden = 0;
        self.load_pending = false;
        (self.visible, self.seen_items) = (PAGE_ROWS, 0);
        self.scroll_end_pending = true;
        match self.sub.clone() {
            Some(id) => {
                self.model.update(cx, |m, cx| {
                    m.state.load_sub(&id);
                    m.flush(cx);
                });
                self.popup = 0;
                self.focus.focus(window, cx);
            }
            None => {
                if let Some((place, visible, seen)) = self.main_place.take() {
                    (self.visible, self.seen_items) = (visible, seen);
                    self.scroll_end_pending = place.is_none();
                    self.scroll_restore = place;
                }
                self.focus_composer(window, cx);
            }
        }
        cx.notify();
    }

    /// One step back from a subagent's chat: to the one that started it, else the conversation.
    pub(super) fn sub_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.sub_parent(cx).map(|(id, _)| id);
        self.open_sub(parent, window, cx);
    }

    /// Approves a subagent's request from its row: only the very request the row showed, and only
    /// one that needs no closer look. Anything else opens the subagent to show it.
    pub(super) fn approve_sub(&mut self, task: &str, approval_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let safe = self.model.read(cx).state.sub_approval(task).is_some_and(|a| a.id == approval_id && a.questions.is_empty() && !super::root::thread_view::is_destructive_approval(a));
        if safe {
            self.send(Cmd::Approve { id: approval_id.to_string(), decision: Decision::Allow }, cx);
        } else {
            self.open_sub(Some(task.to_string()), window, cx);
        }
    }

    /// Answers a subagent's one-choice question from its row, if it still asks that question.
    pub(super) fn answer_sub(&mut self, task: &str, ask_key: &str, answer: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = self
            .model
            .read(cx)
            .state
            .sub_approval(task)
            .filter(|a| format!("chat:{}:0", a.id) == ask_key && matches!(&a.questions[..], [q] if !q.multi && q.options.iter().any(|o| o.label == answer)))
            .map(|a| a.id.clone());
        match id {
            Some(id) => self.send(Cmd::Answer { id, answers: vec![answer.to_string()] }, cx),
            None => self.open_sub(Some(task.to_string()), window, cx),
        }
    }

    /// The shown subagent's parent, with its name.
    fn sub_parent(&self, cx: &App) -> Option<(String, String)> {
        let st = &self.model.read(cx).state;
        let id = self.sub.as_deref()?;
        let parent = st.tasks.iter().find(|t| t.ev.id == id)?.ev.parent.as_deref()?;
        st.tasks.iter().find(|t| t.ev.id == parent && t.ev.id != id).map(|t| (t.ev.id.clone(), t.ev.description.clone().or_else(|| t.ev.agent.clone()).unwrap_or_default()))
    }

    /// A subagent's chat is open here and has the keyboard.
    pub(super) fn sub_focused(&self, window: &Window, cx: &App) -> bool {
        self.sub.is_some() && self.focus.contains_focused(window, cx)
    }

    /// Esc or ⌘[ in a subagent's chat steps back; an open sheet or image closes first.
    pub(super) fn back_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let k = &e.keystroke;
        let cmd_bracket = k.key == "[" && k.modifiers.platform && !k.modifiers.shift && !k.modifiers.alt && !k.modifiers.control;
        let esc = k.key == "escape" && !k.modifiers.modified();
        if self.sub.is_none() || !(cmd_bracket || esc) || self.preview.is_some() || self.model.read(cx).state.sheet.is_some() {
            return false;
        }
        self.sub_back(window, cx);
        true
    }

    /// What a header says about the subagent chat open here.
    pub(super) fn sub_crumb(&self, c: Colors, cx: &App) -> Option<SubCrumb> {
        let id = self.sub.clone()?;
        let st = &self.model.read(cx).state;
        let task = st.tasks.iter().find(|t| t.ev.id == id);
        let kind = task.and_then(|t| t.ev.agent.clone()).unwrap_or_default();
        let name = task.and_then(|t| t.ev.description.clone().or_else(|| t.ev.title.clone())).filter(|n| !n.is_empty()).unwrap_or_else(|| kind.clone());
        let running = task.is_some_and(|t| t.active());
        let (state, color) = match task.and_then(|t| t.ev.status.as_deref()) {
            _ if st.sub_approval(&id).is_some() => ("asks", c.warning),
            _ if running => ("running", c.accent),
            Some("failed") => ("failed", c.danger),
            Some("stopped") => ("stopped", c.subtle),
            _ => ("done", c.success),
        };
        let time = task.map(|t| t.elapsed_ms(now_ms())).filter(|ms| running || *ms >= 1000).map(elapsed).unwrap_or_default();
        let role = if name == kind { String::new() } else { kind };
        Some(SubCrumb { parent: self.sub_parent(cx), role, name, state, color, time, stop: running.then_some(id) })
    }

    /// The header for a chat whose host has none to show the breadcrumb in.
    fn render_sub_header(view: &Entity<CodeView>, crumb: SubCrumb, c: Colors) -> AnyElement {
        let back = crumb.parent.as_ref().map_or_else(|| "Main".to_string(), |(_, name)| name.clone());
        let target = view.clone();
        div().w_full().flex_shrink_0().flex().items_center().gap_2().px_3().h(px(34.0)).border_b_1().border_color(c.border).text_size(T_SM)
            .child(
                div().id("cw-sub-back").debug_selector(|| "cw-sub-back".to_string()).flex_shrink_0().max_w(relative(0.35)).flex().items_center().gap_1().px_1p5().h(px(22.0)).rounded_md().cursor_pointer().text_color(c.muted)
                    .hover(move |d| d.text_color(c.fg))
                    .tooltip(tip("Back (⌘[ or Esc)"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| target.update(cx, |v, cx| v.sub_back(window, cx)))
                    .child(Icon::new(IconName::ArrowLeft).size(px(13.0)))
                    .child(div().min_w_0().truncate().child(back)),
            )
            .child(div().text_color(c.subtle).child("/"))
            .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(crumb.name.clone()))
            .child(div().flex_shrink_0().text_color(c.subtle).child(crumb.role.clone()))
            .child(div().flex_1())
            .child(sub_status(view, &crumb, c))
            .into_any_element()
    }

    /// Back to the end of the chat, where what it asks is.
    pub(super) fn show_latest(&mut self, cx: &mut Context<Self>) {
        self.list.scroll_to_end();
        cx.notify();
    }

    /// The step that's current: the last user message whose start is above a line near the top of
    /// the transcript, the last one at the end, or the one just clicked.
    fn active_step(&self) -> Option<usize> {
        if let Some(n) = self.step_pin.as_ref().and_then(|k| self.steps.iter().position(|s| &s.key == k)) {
            return Some(n);
        }
        let lm = (self.hidden > 0) as usize;
        let vb = self.list.viewport_bounds();
        let line = vb.top() + (vb.size.height * 0.3).min(px(120.0));
        let at_end = self.list.is_scrolled_to_end() == Some(true);
        let mut current = (!self.steps.is_empty()).then_some(0);
        for (n, s) in self.steps.iter().enumerate() {
            // Hidden rows are above everything shown.
            let above = s.row < self.hidden || at_end || {
                let ix = s.row - self.hidden + lm;
                match self.list.bounds_for_item(ix) {
                    Some(b) => b.top() <= line,
                    None => self.list.item_is_above_viewport(ix) == Some(true),
                }
            };
            if !above {
                break;
            }
            current = Some(n);
        }
        current
    }

    fn jump_step(&mut self, key: String, cx: &mut Context<Self>) {
        self.step_pin = Some(key.clone());
        self.step_jump = Some(key);
        cx.notify();
    }

    /// Scrolls the step rail so the current step is in sight, when another one became current: in
    /// between, the reader can scroll the rail freely.
    fn follow_step(&mut self, active: Option<usize>) {
        let height = self.list.viewport_bounds().size.height / px(1.0);
        let key = active.and_then(|n| self.steps.get(n)).map(|s| s.key.clone());
        if key == self.step_followed || height <= 0.0 {
            return;
        }
        self.step_followed = key;
        if let Some(n) = active {
            let top = -self.step_scroll.offset().y / px(1.0);
            let top = step_rail_top(n, self.steps.len(), step_rail_height(self.steps.len(), height), top);
            self.step_scroll.set_offset(point(px(0.0), px(-top)));
        }
    }

    /// The step rail on the transcript's left edge: a short line per user message, the current one
    /// longer and brighter; a click jumps to the start of that message, hovering shows its text.
    /// It shows up to [`STEPS_SHOWN`] lines and scrolls to the others.
    fn render_steps(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let active = self.active_step();
        self.follow_step(active);
        let count = self.steps.len();
        let height = step_rail_height(count, self.list.viewport_bounds().size.height / px(1.0));
        let hidden = (count as f32 * STEP_H - height).max(0.0);
        let top = (-self.step_scroll.offset().y / px(1.0)).clamp(0.0, hidden);
        let ticks = self.steps.iter().enumerate().map(|(n, s)| {
            let on = active == Some(n);
            let key = s.key.clone();
            let group: SharedString = format!("cw-step-{n}").into();
            div()
                .id(("cw-step", n))
                .group(group.clone())
                .w_full()
                .h(px(STEP_H))
                .flex_shrink_0()
                .flex()
                .items_center()
                .pl(px(8.0))
                .cursor_pointer()
                .tooltip(tip(s.label.clone()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| this.jump_step(key.clone(), cx)))
                .child(
                    div()
                        .h(px(2.0))
                        .rounded(px(1.0))
                        .w(px(if on { 10.0 } else { 6.0 }))
                        .bg(if on { c.fg } else { alpha(c.subtle, 0.55) })
                        // Lines fade out toward an end with more behind it.
                        .opacity(if on { 1.0 } else { step_fade(n, top, height, hidden) })
                        .when(!on, |d| d.group_hover(group, move |d| d.w(px(9.0)).bg(c.muted))),
                )
        });
        div()
            .absolute()
            .top(px(24.0))
            .bottom(px(24.0))
            .left(px(4.0))
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div().w(px(30.0)).flex_shrink_0().py(px(STEP_RAIL_PAD)).rounded(R_MD).hover(move |d| d.bg(c.hover)).child(
                    div()
                        .id("cw-steps")
                        .debug_selector(|| "cw-steps".into())
                        .h(px(height))
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .track_scroll(&self.step_scroll)
                        // The wheel scrolls the lines here, not the transcript behind them.
                        .when(hidden > 0.0, |d| d.occlude())
                        .children(ticks),
                ),
            )
            .into_any_element()
    }

    fn scroll_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        self.step_pin = None;
        let state = &self.model.read(cx).state;
        if state.items.is_empty() || state.sheet.is_some() || self.preview.is_some() {
            return false;
        }
        let page = (self.list.viewport_bounds().size.height - px(48.0)).max(px(48.0));
        match key {
            "pageup" => self.list.scroll_by(-page),
            "pagedown" => self.list.scroll_by(page),
            "home" | "end" if !cfg!(target_os = "macos") && !self.draft(cx).is_empty() => return false,
            "home" => self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) }),
            "end" => self.list.scroll_to_end(),
            _ => return false,
        }
        cx.notify();
        true
    }

    fn move_popup(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let len = self.popup_rows(&self.draft(cx), cx).len();
        if len == 0 {
            return false;
        }
        let cur = self.popup.min(len - 1);
        self.popup = if down { (cur + 1) % len } else { (cur + len - 1) % len };
        self.popup_scroll.scroll_to_item(self.popup);
        cx.notify();
        true
    }

    fn accept_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let rows = self.popup_rows(&self.draft(cx), cx);
        if rows.is_empty() {
            return false;
        }
        let selected = self.popup.min(rows.len() - 1);
        let insert = rows[selected].2.clone();
        self.set_input(&insert, window, cx);
        self.focus_composer(window, cx);
        true
    }

    fn accept_popup_on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let text = self.draft(cx);
        let t = text.trim();
        if t.starts_with('/') && !t.contains(char::is_whitespace) {
            let skills = self.model.read(cx).state.skills.clone();
            let matches = commands::matching_with_skills(t, &skills);
            if let Some((c, _)) = matches.get(self.popup.min(matches.len().saturating_sub(1))) {
                if c != t {
                    self.set_input(&format!("{c} "), window, cx);
                    return true;
                }
            }
            return false;
        }
        let mentions = self.mention_matches(&text, cx);
        if let Some((path, ..)) = mentions.get(self.popup.min(mentions.len().saturating_sub(1))) {
            let at = text.rfind('@').unwrap_or(0);
            self.set_input(&format!("{}@{path} ", &text[..at]), window, cx);
            return true;
        }
        false
    }

    fn dismiss_mention_popup(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let text = self.draft(cx);
        if let Some((at, _)) = Self::mention_at(&text) {
            if !self.mention_matches(&text, cx).is_empty() {
                self.popup_closed_at = Some(at);
                cx.notify();
                return true;
            }
        }
        false
    }

    pub(super) fn set_sheet(&mut self, sheet: Option<Sheet>, cx: &mut Context<Self>) {
        if matches!(sheet, Some(Sheet::Model | Sheet::Effort | Sheet::Mode)) && self.model.read(cx).state.loading() {
            return;
        }
        self.model.update(cx, |m, cx| {
            m.state.set_sheet(sheet);
            cx.notify();
        });
        if matches!(sheet, Some(Sheet::Usage | Sheet::Compaction)) {
            self.after_command(cx);
        }
        if matches!(sheet, Some(Sheet::Model | Sheet::SubagentModel)) && self.model.read(cx).state.models.is_empty() {
            // The process lists models on its own; nothing to ask for.
        }
    }

    pub(super) fn send(&mut self, cmd: Cmd, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.send(cmd, cx));
    }

    pub(super) fn toggle(&mut self, key: &str, was_open: bool, cx: &mut Context<Self>) {
        if !self.flipped.remove(key) {
            self.flipped.insert(key.to_string());
        }
        let opening = !was_open;
        let at_end = self.list.is_following_tail() || self.list.is_scrolled_to_end() == Some(true) || self.list.logical_scroll_top().item_ix >= self.list.item_count();
        self.scroll_end_pending = opening && at_end;
        if opening {
            if let Some(handle) = self.wg_scrolls.borrow().get(key) {
                handle.set_offset(point(px(0.0), px(0.0)));
            }
        }
        // At the bottom the bottom-aligned list has no anchor and lays out from the end, so a growing
        // card would push everything above it up. Pin the current top so it pushes content below it down.
        pin_top(&self.list);
        self.list.pause_following_tail();
        self.toggle_seq = self.toggle_seq.wrapping_add(1);
        let seq = self.toggle_seq;
        let k = key.to_string();
        self.toggled.insert(k.clone(), (seq, opening));
        cx.notify();
        let wait = if opening { 230 } else { 175 };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(wait)).await;
            let _ = this.update(cx, |this, cx| {
                if this.toggled.get(&k).is_some_and(|(s, _)| *s == seq) {
                    this.toggled.remove(&k);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn attach_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let mut added = false;
        for path in paths {
            if let Some(attachment) = attachment_from_path(&path) {
                self.model.update(cx, |m, _| m.attachments.push(attachment));
                added = true;
            }
        }
        if added {
            cx.notify();
        }
    }

    /// Attaches copied files/documents or clipboard images from `item` to the composer.
    /// Returns `true` if clipboard media/files were attached (so the textarea shouldn't also paste text).
    fn paste_clipboard_item(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut paths = Vec::new();
        let mut images = Vec::new();
        for entry in &item.entries {
            match entry {
                ClipboardEntry::ExternalPaths(ext) => paths.extend(ext.paths().iter().cloned()),
                ClipboardEntry::Image(img) => images.push(img),
                ClipboardEntry::String(_) => {}
            }
        }
        if !paths.is_empty() {
            let before = self.model.read(cx).attachments.len();
            self.attach_paths(paths, cx);
            return self.model.read(cx).attachments.len() > before;
        }
        if !images.is_empty() {
            let mut added = false;
            for img in images {
                let count = self.model.read(cx).attachments.iter().filter(|a| a.name.starts_with("pasted-image")).count();
                if let Some(att) = attachment_from_clipboard_image(img, count) {
                    self.model.update(cx, |m, _| m.attachments.push(att));
                    added = true;
                }
            }
            if added {
                cx.notify();
                return true;
            }
        }
        false
    }

    /// Pastes copied files/documents or clipboard images into the composer's attachments.
    /// Returns `true` if clipboard media/files were attached (so the textarea shouldn't also paste text).
    fn paste_attachments(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else { return false };
        self.paste_clipboard_item(&item, cx)
    }

    /// Mic button pressed: listen, and show what's heard in the composer as it comes.
    fn start_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dictation.is_some() || !crate::dictation::supported() {
            return;
        }
        let base = self.draft(cx);
        let at = base.chars().count();
        self.dictation = Some(Dictating { base, at, started: now_ms(), stopping: false, heard: false, _wake: crate::wake::pause() });
        let (tx, rx) = async_channel::unbounded();
        let setting = |key: &str| self.app.read(cx).rest.get("voice").and_then(|v| v[key].as_str()).map(str::trim).unwrap_or_default();
        let device = Some(setting("inputDevice")).filter(|d| !d.is_empty());
        crate::dictation::start(crate::dictation::language(setting("language")), device, tx);
        self.tick(cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let ended = ev == crate::dictation::Event::Ended;
                if this.update_in(cx, |this, window, cx| this.on_dictation(ev, window, cx)).is_err() {
                    crate::dictation::cancel();
                    break;
                }
                if ended {
                    break;
                }
            }
        })
        .detach();
    }

    /// Mic button released (or the pointer let go elsewhere): finish and keep the text.
    fn stop_dictation(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.dictation.as_mut().filter(|d| !d.stopping) {
            d.stopping = true;
            crate::dictation::stop();
            cx.notify();
        }
    }

    fn on_dictation(&mut self, ev: crate::dictation::Event, window: &mut Window, cx: &mut Context<Self>) {
        use crate::dictation::Event;
        match ev {
            Event::Text { text, .. } => {
                if let Some(d) = self.dictation.as_mut() {
                    d.heard |= !text.trim().is_empty();
                    let (draft, _) = crate::dictation::insert(&d.base, d.at, &text);
                    self.set_input(&draft, window, cx);
                }
            }
            Event::Error(msg) | Event::MicDenied(msg) => {
                if let Some(d) = self.dictation.as_mut() {
                    d.heard = true;
                }
                self.model.update(cx, |m, cx| {
                    m.state.notice(format!("Dictation: {msg}"));
                    cx.notify();
                });
            }
            Event::Ended => {
                // A quick tap is likely a miss; a real hold that caught nothing gets a hint.
                if self.dictation.take().is_some_and(|d| !d.heard && now_ms().saturating_sub(d.started) > 1200) {
                    self.model.update(cx, |m, cx| {
                        m.state.notice("Dictation: didn't hear anything. Check the microphone in System Settings → Sound → Input.");
                        cx.notify();
                    });
                }
                self.focus_composer(window, cx);
            }
        }
        cx.notify();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update(cx, |this, cx| this.attach_paths(paths, cx));
            }
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this.update(cx, |this, cx| {
                    let busy = this.live(cx);
                    if busy {
                        this.poll_task_log(cx);
                        cx.notify();
                    } else {
                        this.ticking = false;
                    }
                    busy
                });
                if !keep.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Something on screen counts time: a running turn, a subagent still running in the background, or dictation.
    fn live(&self, cx: &App) -> bool {
        let st = &self.model.read(cx).state;
        let tree = if st.swarm_board().is_some() { st.tree_agents(now_ms()) } else { Vec::new() };
        let tree_needs_tick = (!tree.is_empty() && !tree.iter().all(|t| t.waiting())) || st.swarm_board().is_some_and(|b| b.active());
        st.busy || st.tasks.iter().any(|t| t.ev.agent.is_some() && t.running()) || st.live_log_task().is_some() || self.dictation.is_some() || tree_needs_tick
    }

    /// Asks again for the tail of a running task whose output sheet is open (called each tick).
    fn poll_task_log(&mut self, cx: &mut Context<Self>) {
        let id = self.model.read(cx).state.live_log_task().map(|t| t.ev.id.clone());
        if let Some(id) = id {
            self.model.update(cx, |m, cx| m.send(Cmd::TaskLog(id), cx));
        }
    }

    fn prefs(&self, cx: &App) -> (f32, bool, bool, bool, bool, bool, bool, bool, bool) {
        let s = self.app.read(cx);
        let get = |k: &str, d: bool| s.rest.get("codeWeb").and_then(|v| v[k].as_bool()).unwrap_or(d);
        let scale = s.rest.get("codeWeb").and_then(|v| v["textScale"].as_f64()).unwrap_or(1.0) as f32;
        (scale, get("compact", false), get("expandThinking", false), get("expandShell", false), get("showCost", true), get("showContext", true), get("showRate", true), get("showPlan", true), get("showBgNotes", true))
    }

    /// Steps `codeWeb.textScale` (Settings → winfer code → Text size) by 5% per wheel notch.
    fn zoom_by_wheel(&mut self, delta: Pixels, cx: &mut Context<Self>) {
        const NOTCH: f32 = 20.0;
        self.zoom_accum += delta;
        let steps = (self.zoom_accum / px(NOTCH)).trunc();
        if steps == 0.0 {
            return;
        }
        self.zoom_accum -= px(steps * NOTCH);
        let scale = self.prefs(cx).0 as f64;
        let next = text_scale_step(scale, steps as f64 * 0.05);
        if next == scale {
            return;
        }
        self.app.update(cx, |s, cx| {
            let entry = s.rest.entry("codeWeb".to_string()).or_insert_with(|| serde_json::json!({}));
            if !entry.is_object() {
                *entry = serde_json::json!({});
            }
            entry["textScale"] = serde_json::json!(next);
            cx.notify();
        });
    }

    fn compact_tools(&self, cx: &App) -> bool {
        if cfg!(debug_assertions) && std::env::var("WINFER_NATIVE_CODE_DEMO").is_ok_and(|v| v == "diff") {
            return false;
        }
        self.app.read(cx).rest.get("codeWeb").and_then(|v| v["compactTools"].as_bool()).unwrap_or(true)
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        self.visible += PAGE_ROWS;
        self.load_pending = true;
        cx.notify();
    }

    /// Keeps the parsed markdown of the messages in the shown rows (`code_md`): a message's parse
    /// starts when its row appears, not when the row is first drawn, and a parse that lands
    /// measures the row again.
    fn sync_markdown(&mut self, items: &[Item], env: &Env, cx: &mut Context<Self>) {
        let lm = (self.hidden > 0) as usize;
        let rows = self.rows.clone();
        self.md.borrow_mut().begin(markdown_ctx(env));
        let mut found = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            found.clear();
            markdown_items(row, &mut found);
            for &ix in &found {
                match items.get(ix) {
                    Some(Item::Text { key, text, .. }) => {
                        super::code_md::ensure(&self.md, &self.list, &format!("cw-md-{key}"), text.len(), r + lm, || text_markdown(env, text), cx);
                    }
                    Some(Item::User { key, text, .. }) if !display_user_text(text).is_empty() => {
                        super::code_md::ensure(&self.md, &self.list, &format!("cw-user-{key}"), text.len(), r + lm, || user_markdown(display_user_text(text), &env.machines), cx);
                    }
                    _ => {}
                }
            }
        }
        self.md.borrow_mut().end();
    }

    /// Splices what changed since the last frame into the list state.
    #[allow(clippy::too_many_arguments)]
    fn sync_list(&mut self, items: &[Item], busy: bool, compact_tools: bool, now: u64, home: bool, turn_times: &HashMap<String, Option<u64>>, cards: Vec<super::root::thread_view::TurnCard>, setup: Option<&ThreadSetup>) {
        let mut rows = build_display_rows(items, busy, compact_tools);
        // Once a thread has its first message it starts there: the setup and the notices from
        // starting up are gone. Home's chat and a sub-agent's keep everything.
        let first_user = (!home && self.sub.is_none()).then(|| items.iter().position(|i| matches!(i, Item::User { .. }))).flatten();
        if let Some(first) = first_user {
            rows.retain(|r| match r {
                DisplayRow::Item(i) => *i >= first,
                DisplayRow::WorkGroup { start, .. } => *start >= first,
                DisplayRow::Report { items, .. } => items.first().is_none_or(|i| *i >= first),
                _ => true,
            });
        }
        if home {
            rows = super::home_events::fold(items, rows);
            rows = super::home_events::place_changes(items, rows, &self.changes);
            if compact_tools {
                rows = collapse_turns(items, rows, busy, turn_times, &self.flipped);
            }
        } else {
            rows = collapse_turns(items, rows, busy, turn_times, &self.flipped);
        }
        rows = place_sub_rows(items, rows, cards);
        // One still running or failed stays, it has buttons to act on.
        if let Some(setup) = setup.filter(|s| first_user.is_none() || s.phase != winfer_core::setup::SetupPhase::Done) {
            rows.insert(0, DisplayRow::Setup { sig: setup_signature(setup) });
        }
        if let Some((sig, _)) = self.tail.as_ref().filter(|_| self.sub.is_none()) {
            rows.push(DisplayRow::Tail { sig: *sig });
        }
        if items.len() != self.seen_items {
            self.seen_items = items.len();
            self.visible = PAGE_ROWS;
            self.load_pending = false;
        }
        self.steps = rows.iter().enumerate().filter_map(|(r, row)| match row {
            DisplayRow::Item(i) => match items.get(*i) {
                Some(Item::User { key, text, images, .. }) => {
                    let line = text.trim().lines().next().unwrap_or("").trim();
                    let label = if line.is_empty() && !images.is_empty() { "Image".to_string() } else { truncate_chars(line, 90) };
                    Some(Step { key: key.clone(), label, row: r })
                }
                _ => None,
            },
            _ => None,
        }).collect();
        // A clicked step in the hidden rows: show everything from it on.
        if let Some(step) = self.step_jump.as_ref().and_then(|k| self.steps.iter().find(|s| &s.key == k)) {
            let need = rows.len() - step.row;
            if need > self.visible {
                self.visible = need;
                self.load_pending = true;
            }
        }
        let (old_hidden, old_lm) = (self.hidden, (self.hidden > 0) as usize);
        let hidden = rows.len().saturating_sub(self.visible);
        rows.drain(..hidden);
        self.hidden = hidden;
        let lm = (hidden > 0) as usize;
        let wg_max_h = work_group_max_h(self.pane_size.height / px(1.0)) as u32;
        let mut sigs: Vec<u64> = Vec::with_capacity(rows.len() + lm);
        if hidden > 0 {
            sigs.push(0x10AD_0000_0000_0000 ^ hidden as u64);
        }
        sigs.extend(rows.iter().map(|r| row_signature(r, items, &self.flipped, &self.toggled, now, wg_max_h)));
        let first = sigs.iter().zip(&self.sigs).position(|(a, b)| a != b).unwrap_or(sigs.len().min(self.sigs.len()));
        if first < self.sigs.len() || sigs.len() != self.sigs.len() {
            // Only re-measure the rows that changed, so rows after a toggled card keep their heights.
            let max_suffix = sigs.len().min(self.sigs.len()) - first;
            let suffix = sigs.iter().rev().zip(self.sigs.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
            let old_range = first..self.sigs.len() - suffix;
            let top = self.list.logical_scroll_top();
            let count = sigs.len() - suffix - first;
            self.list.splice(old_range.clone(), count);
            // `splice` resets the anchor to the top of a replaced row; when rows were only re-rendered in place,
            // keep the offset within it instead.
            if old_range.contains(&top.item_ix) && old_range.len() == count {
                self.list.scroll_to(top);
            }
            if std::mem::take(&mut self.load_pending) && old_hidden > hidden {
                // Older rows were prepended: stay on the row that was at the top.
                let shift = old_hidden - hidden;
                let at_lm = top.item_ix < old_lm;
                self.list.scroll_to(ListOffset { item_ix: top.item_ix.saturating_sub(old_lm) + shift + lm, offset_in_item: if at_lm { px(0.0) } else { top.offset_in_item } });
            }
        }
        // Rows present on the first frame (a resumed session) don't animate in.
        let stamp = if self.seeded || items.is_empty() { now } else { 0 };
        for i in items {
            self.born.entry(i.key().to_string()).or_insert(stamp);
        }
        for r in &rows {
            let k = r.key(items);
            if !k.is_empty() {
                self.born.entry(k.to_string()).or_insert(stamp);
            }
        }
        self.seeded |= !items.is_empty();
        self.rows = Rc::new(rows);
        self.sigs = sigs;
    }
}

/// The centered column's width, and the sheets' (`code_sheets`).
pub(super) const COLUMN: f32 = 780.0;
/// The wide column's width.
pub(super) const COLUMN_WIDE: f32 = 960.0;

/// How wide the transcript and the composer are, set in Settings → WinferCode (`codeWeb.viewWidth`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ViewWidth {
    /// The whole pane.
    #[default]
    Full,
    /// One column of `COLUMN` px.
    Centered,
    /// One column of `COLUMN_WIDE` px.
    Wide,
}

impl ViewWidth {
    pub(super) const ALL: [ViewWidth; 3] = [ViewWidth::Full, ViewWidth::Centered, ViewWidth::Wide];

    /// An unknown or missing value is full width.
    pub(super) fn parse(s: Option<&str>) -> Self {
        match s {
            Some("centered") => Self::Centered,
            Some("wide") => Self::Wide,
            _ => Self::Full,
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Centered => "centered",
            Self::Wide => "wide",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Full => "Full width",
            Self::Centered => "Centered",
            Self::Wide => "Wide",
        }
    }

    pub(super) fn sub(self) -> &'static str {
        match self {
            Self::Full => "Pane width",
            Self::Centered => "780px",
            Self::Wide => "960px",
        }
    }

    pub(super) fn max_width(self) -> Option<f32> {
        match self {
            Self::Full => None,
            Self::Centered => Some(COLUMN),
            Self::Wide => Some(COLUMN_WIDE),
        }
    }

    /// The width a row's content really gets: the pane less its padding (never under 240), capped
    /// at the column. A narrow pane fills itself.
    pub(super) fn content_width(self, pane: f32, pad: f32) -> f32 {
        let avail = (pane - pad).max(240.0);
        self.max_width().map_or(avail, |m| avail.min(m))
    }

    pub(super) fn from_settings(rest: &serde_json::Map<String, serde_json::Value>) -> Self {
        Self::parse(rest.get("codeWeb").and_then(|v| v["viewWidth"].as_str()))
    }
}

pub(super) fn alpha(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}

pub(super) fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(4)
}

/// 0..1 breathing curve for a repeating animation's progress.
fn breathe(t: f32) -> f32 {
    0.5 + 0.5 * (t * std::f32::consts::TAU).sin()
}

/// Fades an element in and lifts it into place, `delay` ms after it mounts.
pub(super) fn rise<E: Styled + IntoElement + 'static>(el: E, id: impl Into<ElementId>, delay: u64, lift: f32) -> AnimationElement<E> {
    const MS: f32 = 380.0;
    let total = delay as f32 + MS;
    el.with_animation(id, Animation::new(Duration::from_millis(total as u64)), move |d, t| {
        let e = ease_out(((t * total - delay as f32) / MS).clamp(0.0, 1.0));
        d.opacity(e).relative().top(px(lift * (1.0 - e)))
    })
}

pub(super) fn spinner(color: Hsla, size: f32, id: impl Into<ElementId>) -> AnimationElement<Icon> {
    Icon::new(IconName::LoaderCircle).size(px(size)).text_color(color)
        .with_animation(id, Animation::new(Duration::from_millis(900)).repeat().with_max_fps(30.0), |i, t| i.rotate(radians(t * std::f32::consts::TAU)))
}

/// A status dot that is busy: a three-quarter arc spinning in the dot's own size and color. Only
/// a mounted one asks for frames, so nothing redraws once the work is over.
pub(super) fn dot_spinner(color: Hsla, size: f32, id: impl Into<ElementId>) -> impl IntoElement {
    div().size(px(size)).flex_shrink_0().with_animation(id, Animation::new(Duration::from_millis(900)).repeat().with_max_fps(30.0), move |d, t| {
        d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
            const STROKE: f32 = 1.5;
            const STEPS: usize = 32;
            let (center, radius) = (bounds.center(), px((size - STROKE) / 2.0));
            let mut path = PathBuilder::stroke(px(STROKE));
            for i in 0..=STEPS {
                let angle = (t + 0.75 * i as f32 / STEPS as f32) * std::f32::consts::TAU;
                let p = point(center.x + radius * angle.cos(), center.y + radius * angle.sin());
                if i == 0 { path.move_to(p) } else { path.line_to(p) }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }).size_full())
    })
}

/// A padded, centered wrapper (the width cap is applied by the caller's column).
fn col(el: impl IntoElement) -> Div {
    col_inset(el, false)
}

fn col_inset(el: impl IntoElement, tight: bool) -> Div {
    let wrap = div().w_full().min_w_0().flex().justify_center();
    let wrap = if tight { wrap.px_2() } else { wrap.px_4() };
    wrap.child(div().w_full().min_w_0().child(el))
}

/// Edge-aligned dock wrapper so the composer (and its attached strips) matches left/right/bottom pane margins.
pub(super) fn dock_inset(el: impl IntoElement, tight: bool) -> Div {
    let edge = if tight { px(6.0) } else { px(8.0) };
    div().w_full().min_w_0().px(edge).child(el)
}

pub(super) fn pill(c: Colors, id: impl Into<ElementId>, icon: Option<AnyElement>, label: Option<SharedString>, h: f32) -> Stateful<Div> {
    let icon_only = label.is_none();
    // Mockup `.chip`: 26px, 6px corners, muted until hovered or open. Hover is `active`: `hover` all but vanishes on the composer's raised card.
    let mut d = div().id(id).h(px(h)).flex().items_center().justify_center().rounded(R_SM).text_size(T_SM).text_color(c.muted).cursor_pointer().hover(move |d| d.bg(c.active).text_color(c.fg));
    d = if icon_only { d.px(px(7.0)) } else { d.gap(SP_3).px(px(9.0)) };
    if let Some(i) = icon {
        d = d.child(i);
    }
    if let Some(text) = label {
        // Fixed line box + 1px nudge: glyphs without descenders ("Sonnet") otherwise ride high next to the icon.
        d = d.child(div().min_w_0().truncate().line_height(px(14.0)).pt(px(1.0)).child(text));
    }
    d
}

/// Chevron that smoothly rotates 0 ↔ 90° when a row is toggled open or closed.
/// Transcript row grid: every row's icon (or chevron) sits in a `ROW_ICON` wide column at the
/// row's left edge, its label starts `ROW_GAP` after it, and children step in by `ROW_INDENT`,
/// which puts their icons right under the parent's label.
pub(super) const ROW_ICON: Pixels = px(12.0);
pub(super) const ROW_GAP: Pixels = SP_4;
pub(super) const ROW_INDENT: Pixels = px(20.0);
/// Rows are this tall; the connector segments reach to 2px short of the icon centred in it.
pub(super) const ROW_H: f32 = 28.0;

/// The row's icon column: `el` centred in `ROW_ICON` width.
pub(super) fn icon_col(el: impl IntoElement) -> Div {
    div().w(ROW_ICON).flex_shrink_0().flex().items_center().justify_center().child(el)
}

/// A header's chevron: dim at rest, full strength while the header's `group` is hovered. Headers
/// have no fill; only their text (label and chevron) reacts.
pub(super) fn hover_chev(group: &SharedString, key: &str, open: bool, toggled: Option<(u64, bool)>, c: Colors) -> Div {
    div().flex_shrink_0().flex().items_center().opacity(0.55).group_hover(group.clone(), |d| d.opacity(1.0)).child(toggle_chevron(key, open, toggled, c.fg))
}

pub(super) fn toggle_chevron(key: &str, open: bool, toggled: Option<(u64, bool)>, color: Hsla) -> AnyElement {
    let icon = Icon::new(IconName::ChevronRight).size(px(11.0)).text_color(color);
    if let Some((seq, opening)) = toggled {
        let dur = if opening { 200 } else { 160 };
        let id = SharedString::from(format!("ch-{key}-{seq}"));
        icon.with_animation(id, Animation::new(Duration::from_millis(dur)), move |i, t| {
            let e = ease_out(t);
            let frac = if opening { e } else { 1.0 - e };
            i.rotate(radians(frac * std::f32::consts::FRAC_PI_2))
        })
        .into_any_element()
    } else if open {
        icon.rotate(radians(std::f32::consts::FRAC_PI_2)).into_any_element()
    } else {
        icon.into_any_element()
    }
}

/// Subtle fade + vertical glide for a tool/reasoning body opening or closing.
pub(super) fn toggle_body(key: &str, toggled: Option<(u64, bool)>, body: Div) -> AnyElement {
    if let Some((seq, opening)) = toggled {
        let dur = if opening { 210 } else { 160 };
        let id = SharedString::from(format!("tb-{key}-{seq}"));
        let animated = body.with_animation(id, Animation::new(Duration::from_millis(dur)), move |d, t| {
            let e = ease_out(t);
            if opening {
                d.opacity(e).relative().top(px(-5.0 * (1.0 - e)))
            } else {
                d.opacity(1.0 - e).relative().top(px(-4.0 * e))
            }
        });
        div().overflow_hidden().child(animated).into_any_element()
    } else {
        body.into_any_element()
    }
}

/// Responsive layout flags for the composer as the pane shrinks horizontally or vertically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ComposerLayout {
    tight_x: bool,
    show_branch: bool,
    show_meter: bool,
    show_labels: bool,
    show_model_label: bool,
    show_cost: bool,
    show_token_metrics: bool,
    show_rate_inline: bool,
    show_usage: bool,
    compact_v: bool,
    ultra_v: bool,
    single_row: bool,
}

fn composer_layout(w: f32, h: f32) -> ComposerLayout {
    let w = if w <= 1.0 { 800.0 } else { w };
    let h = if h <= 1.0 { 600.0 } else { h };
    let compact_v = h < 380.0;
    let ultra_v = h < 270.0;
    let single_row = ultra_v && w >= 420.0;
    ComposerLayout {
        tight_x: w < 440.0,
        show_branch: w >= 620.0 && !ultra_v,
        show_meter: w >= 540.0 && !ultra_v,
        show_labels: w >= 500.0 && !ultra_v,
        show_model_label: w >= 360.0 && !single_row,
        show_cost: w >= 420.0 && !ultra_v,
        show_token_metrics: w >= 560.0 && !ultra_v,
        show_rate_inline: w >= 660.0 && !ultra_v,
        show_usage: w >= 260.0 && !single_row,
        compact_v,
        ultra_v,
        single_row,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct WelcomeLayout {
    compact: bool,
    suggestions: usize,
    two_col: bool,
    compact_cards: bool,
    show_hint: bool,
}

fn welcome_layout(w: f32, h: f32) -> WelcomeLayout {
    let w = if w <= 1.0 { 800.0 } else { w };
    let h = if h <= 1.0 { 600.0 } else { h };
    let two_col = w >= 540.0;
    let compact = w < 440.0 || h < 520.0;
    let compact_cards = !two_col || h < 560.0;
    let suggestions = if w < 220.0 || h < 360.0 {
        0
    } else if two_col {
        if h >= 410.0 { 4 } else { 0 }
    } else if h >= 500.0 {
        4
    } else if h >= 410.0 {
        2
    } else {
        0
    };
    WelcomeLayout {
        compact,
        suggestions,
        two_col,
        compact_cards,
        show_hint: w >= 420.0 && h >= 520.0,
    }
}

/// Plays the entrance animation on rows that appeared in the last moment.
pub(super) fn enter(env: &Env, key: &str, el: Div) -> AnyElement {
    if env.fresh(key) { rise(el, SharedString::from(format!("in-{key}")), 0, 10.0).into_any_element() } else { el.into_any_element() }
}

impl CodeView {
    pub(super) fn show_preview(&mut self, image: Arc<Image>, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let preview = cx.new(|cx| ZoomImage::new(app, zoom_image::Source::Data(image), 24.0, false, cx).closable());
        cx.subscribe(&preview, |this, _, _: &zoom_image::Dismiss, cx| {
            this.preview = None;
            cx.notify();
        })
        .detach();
        self.preview = Some(preview);
        cx.notify();
    }

    pub(super) fn notice(&mut self, text: String, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            m.state.notice(text);
            cx.notify();
        });
    }
}

/// Marks the local "✓ Answered N questions" line left in the thread after a composer takeover.
pub(super) const ANSWERED_PREFIX: &str = "\u{2063}answered:";

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// An option's label without a trailing "(Recommended)", and whether it had one.
fn ask_option_label(label: &str) -> (&str, bool) {
    match label.trim_end().strip_suffix("(Recommended)") {
        Some(rest) => (rest.trim_end(), true),
        None => (label, false),
    }
}

fn user_row(env: &Env, text: &str, images: &[String], key: &str, first: bool) -> AnyElement {
    let c = env.c;
    let decoded: Vec<Arc<Image>> = {
        let mut cache = env.images.borrow_mut();
        cache.entry(key.to_string()).or_insert_with(|| images.iter().filter_map(|u| data_image(u)).collect()).clone()
    };
    let top = if first { 0.0 } else if env.compact { 10.0 } else { 22.0 };
    let spoken = text.starts_with(crate::voice::stream::VOICE_PREFIX);
    let text_len = text.len();
    let text = display_user_text(text);
    let full = list_wraps(text, 13.0 * env.scale, env.width * 0.78 - 28.0);
    let dbg_key = key.to_string();
    enter(env, key, div().debug_selector(move || format!("cw-user-{dbg_key}")).w_full().flex().flex_col().items_end().pt(px(top)).pb(px(6.0)).child(
        // Mockup `.u`: a raised bubble with a hairline edge, its bottom-right corner tucked in.
        div().max_w(relative(0.78)).when(full, |d| d.w(relative(0.78))).flex().flex_col().gap_2()
            .rounded_tl(px(14.0)).rounded_tr(px(14.0)).rounded_bl(px(14.0)).rounded_br(px(4.0))
            .bg(c.raised).border_1().border_color(c.border).px(px(13.0)).py(px(9.0)).text_size(env.text()).line_height(relative(1.5)).text_color(c.fg)
            // Only add the image row when there are images: an empty row still takes a flex gap and pushes the text down.
            .when(!decoded.is_empty(), |d| d.child(div().flex().flex_row().flex_wrap().items_start().gap_1p5().children(decoded.into_iter().enumerate().map(|(i, image)| {
                let (view, full) = (env.view.clone(), image.clone());
                div().id(("user-img", i)).max_w(px(300.0)).max_h(px(220.0)).rounded_lg().overflow_hidden().cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let full = full.clone();
                        let _ = view.update(cx, |v, cx| v.show_preview(full, cx));
                    })
                    .child(gpui_kit::img(image).max_h(px(220.0)))
            }))))
            .when(!text.is_empty(), |d| {
                // Selectable like assistant text (mark, then ⌘/Ctrl+C). Keep the user's line breaks.
                let id = format!("cw-user-{key}");
                let said = match env.md.as_ref().and_then(|m| m.borrow().get(&id, text_len)) {
                    Some(state) => TextView::new(&state),
                    None => TextView::markdown(SharedString::from(id.clone()), SharedString::from(user_markdown(text, &env.machines))),
                };
                let said = if env.machines.is_empty() { said } else { said.plugin(super::root::home_nav::MachinePills { key: key.to_string(), colors: c }) };
                let said = said.selectable(true);
                if !spoken {
                    return d.child(said);
                }
                // A request that was spoken carries a small wave.
                d.child(div().flex().items_start().gap(SP_3)
                    .child(div().pt(px(4.0 * env.scale)).flex_shrink_0().text_color(c.subtle).child(Icon::new(IconName::AudioLines).size(px(12.0))))
                    .child(div().min_w_0().when(full, |d| d.flex_1()).child(said)))
            }),
    ))
}

/// A user bubble's markdown: the shown text with the user's line breaks kept.
fn user_markdown(shown: &str, machines: &[crate::code::mentions::Mention]) -> String {
    crate::code::mentions::pill_markdown(shown, machines).replace('\n', "  \n")
}

/// The text a user bubble shows: the request as typed, without the `User (via voice):` marker that
/// Home's chat carries for voice requests (the stored text and what the model gets keep it).
fn display_user_text(text: &str) -> &str {
    text.strip_prefix(crate::voice::stream::VOICE_PREFIX).map_or(text, str::trim_start)
}

/// Whether a user message has a markdown list that will wrap in a bubble `inner` px wide (text `font` px).
/// A shrink-to-fit bubble sizes a wrapping list without its bullet column, so the text runs past the
/// bubble's edge; such a bubble takes its full width instead. Width is estimated generously per character.
fn list_wraps(text: &str, font: f32, inner: f32) -> bool {
    let is_item = |l: &str| {
        let l = l.trim_start();
        let digits = l.len() - l.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        ["- ", "* ", "+ "].iter().any(|m| l.starts_with(m)) || (digits > 0 && (l[digits..].starts_with(". ") || l[digits..].starts_with(") ")))
    };
    if !text.lines().any(is_item) {
        return false;
    }
    let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
    longest * font * 0.6 + font * 2.8 >= inner * 0.8
}

/// Markdown tables in the app's palette: no fill of their own, the card edge, and a header tinted like hovered rows.
pub(super) fn md_style(c: Colors) -> TextViewStyle {
    let mut table = StyleRefinement::default().bg(gpui::transparent_black());
    table.border_color = Some(c.edge);
    let mut head = StyleRefinement::default().bg(c.hover).text_color(c.muted);
    head.text.font_weight = Some(FontWeight::MEDIUM);
    TextViewStyle::default().table(table).table_head(head)
}

/// Draws a Home chat's winfer:// links as chips (other chats keep text links).
pub(super) fn link_chips(env: &Env, key: &str, md: TextView) -> TextView {
    if env.refs.is_none() {
        return md;
    }
    let view = env.view.clone();
    let open = Arc::new(move |href, cx: &mut App| {
        let _ = view.update(cx, |_, cx| cx.emit(OpenLink(href)));
    });
    md.plugin(super::root::home_nav::LinkChips { key: key.to_string(), colors: env.c, open })
}

/// An answer's markdown: its paths and URLs linked, and in Home its task numbers.
fn text_markdown(env: &Env, text: &str) -> String {
    let body = if env.remote.is_some() {
        crate::code::links::linkify_remote(text)
    } else {
        crate::code::links::linkify(text, env.cwd.as_deref())
    };
    // In Home: "Task 3" drills in and winfer:// links are chips.
    match env.refs.as_deref() {
        Some(refs) => super::root::home_nav::link_refs(&body, refs),
        None => body,
    }
}

/// What `text_markdown` and `user_markdown` depend on besides the item, for `code_md`.
fn markdown_ctx(env: &Env) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (env.cwd.as_deref(), env.remote.is_some(), env.refs.as_ref().map(|r| Rc::as_ptr(r) as usize)).hash(&mut h);
    env.machines.iter().for_each(|m| (&m.token, m.machine.as_ref().map(|m| &m.name)).hash(&mut h));
    h.finish()
}

/// A message's Markdown, with the chat's links and pictures.
pub(super) fn markdown(env: &Env, key: &str, text: &str) -> TextView {
    let id = format!("cw-md-{key}");
    let md = match env.md.as_ref().and_then(|m| m.borrow().get(&id, text.len())) {
        Some(state) => TextView::new(&state),
        None => TextView::markdown(SharedString::from(id), SharedString::from(text_markdown(env, text))),
    };
    let cwd = env.cwd.clone();
    let md = link_chips(env, key, md).image_source(move |uri| super::media::markdown_image(uri, cwd.as_deref()));
    md.style(md_style(env.c)).selectable(true).on_link_click({
        let view = env.view.clone();
        move |href, _, _, cx| {
            let href = href.to_string();
            let _ = view.update(cx, |_, cx| cx.emit(OpenLink(href)));
        }
    })
}

fn text_row(env: &Env, key: &str, text: &str, _streaming: bool) -> AnyElement {
    enter(env, key, div().w_full().py(px(if env.compact { 4.0 } else { 8.0 })).px_0p5().text_size(px(13.5 * env.scale)).line_height(relative(1.62)).text_color(env.c.fg)
        .child(markdown(env, key, text)))
}

/// Whether a thinking row shows its text (open, or still closing).
fn reasoning_body_shown(env: &Env, key: &str, streaming: bool) -> bool {
    env.open(key, streaming || env.expand_thinking) || matches!(env.toggled.get(key), Some((_, false)))
}

fn reasoning_row(env: &Env, key: &str, text: &str, streaming: bool, started: u64, ended: Option<u64>, link_up: bool, link_down: bool) -> AnyElement {
    let c = env.c;
    let open = env.open(key, streaming || env.expand_thinking);
    let toggled = env.toggled.get(key).copied();
    let show_body = reasoning_body_shown(env, key, streaming);
    let link_down = link_down && !show_body;
    let group = SharedString::from(format!("grp-r-{key}"));
    let secs = ended.unwrap_or(env.now).saturating_sub(started);
    let label = if streaming { "Thinking…".to_string() } else { format!("Thought for {}", elapsed(secs)) };
    let label = if started == 0 && !streaming { "Thought".to_string() } else { label };
    let (view, k) = (env.view.clone(), key.to_string());
    let icon = Icon::new(IconName::Brain).size(ROW_ICON).text_color(if streaming { c.accent } else { c.subtle });
    let name = div().text_size(env.small()).when(streaming, |d| d.text_color(c.accent)).child(label);
    let head = div().id(SharedString::from(format!("r-{key}"))).group(group.clone()).flex().items_center().gap(ROW_GAP).h(px(ROW_H)).cursor_pointer().text_color(c.muted).hover(move |d| d.text_color(c.fg))
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
        })
        .child(icon_col(if streaming { icon.with_animation(SharedString::from(format!("rp-{key}")), Animation::new(Duration::from_millis(1600)).repeat().with_max_fps(30.0), |i, t| i.opacity(0.45 + 0.55 * breathe(t))).into_any_element() } else { icon.into_any_element() }))
        .child(if streaming { name.with_animation(SharedString::from(format!("rn-{key}")), Animation::new(Duration::from_millis(1600)).repeat().with_max_fps(30.0), |d, t| d.opacity(0.55 + 0.45 * breathe(t))).into_any_element() } else { name.into_any_element() })
        .child(hover_chev(&group, key, open, toggled, c));
    let pad = if env.compact { 1.0 } else { 1.5 };
    enter(env, key, div().relative().w_full().flex().flex_col().py(px(pad)).child(div().flex().child(head))
        .when(show_body, |d| {
            let body = div().ml(ROW_INDENT).mb_1().text_size(env.small()).line_height(relative(1.6)).text_color(c.muted).whitespace_normal().child(text.trim().to_string());
            d.child(toggle_body(key, toggled, body))
        })
        .when(link_up, |d| d.child(link_seg(c, pad).top_0()))
        .when(link_down, |d| d.child(link_seg(c, pad).bottom_0())))
}

/// Connector between two consecutive icon rows: a hairline centred under their icons, from a row's
/// edge to just short of its icon.
fn link_seg(c: Colors, pad: f32) -> Div {
    div().absolute().left(px(5.5)).w(px(1.0)).h(px(pad + (ROW_H - 12.0) / 2.0 - 2.0)).bg(c.border_strong)
}

/// The file whose changes start at line `i` of a unified diff: its "---" and "+++" lines (a
/// removed "-- comment" looks like the first of them on its own).
fn diff_file<'a>(lines: &[&'a str], i: usize) -> Option<&'a str> {
    let old = lines[i].strip_prefix("--- ")?;
    let new = lines.get(i + 1)?.strip_prefix("+++ ")?;
    let path = if new.starts_with("/dev/null") { old.strip_prefix("a/").unwrap_or(old) } else { new.strip_prefix("b/").unwrap_or(new) };
    Some(path.split('\t').next().unwrap_or(path).trim_end())
}

fn diff_block(env: &Env, diff: &str, max: usize) -> Div {
    let c = env.c;
    let mut block = div().flex().flex_col().rounded_lg().border_1().border_color(c.edge).bg(c.app).overflow_hidden().py_1().font_family(env.mono.clone()).text_size(env.small());
    let (mut o, mut n) = (0usize, 0usize);
    let mut shown = 0;
    let lines: Vec<&str> = diff.split('\n').collect();
    // A diff of several files names each one above its changes.
    let several = (0..lines.len()).filter_map(|i| diff_file(&lines, i)).collect::<std::collections::HashSet<_>>().len() > 1;
    let mut file = "";
    let mut skip = false;
    for (i, line) in lines.iter().enumerate() {
        if std::mem::take(&mut skip) {
            continue;
        }
        if shown >= max {
            break;
        }
        if let Some(path) = diff_file(&lines, i) {
            skip = true;
            if several && path != file {
                block = block.child(div().w_full().px_3().py_1().when(!file.is_empty(), |d| d.mt_1().border_t_1().border_color(c.border)).text_color(c.fg).whitespace_nowrap().overflow_hidden().child(path.to_string()));
            }
            file = path;
            continue;
        }
        let (bg, fg, sign, num) = if let Some(h) = line.strip_prefix("@@") {
            let nums: Vec<usize> = h.split(|ch: char| !ch.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
            if nums.len() >= 2 {
                o = nums[0];
                n = if nums.len() >= 3 { nums[2] } else { nums[1] };
            }
            (alpha(c.accent, 0.08), c.accent, "", String::new())
        } else if line.starts_with('+') {
            n += 1;
            (alpha(c.success, 0.14), c.fg, "+", (n - 1).to_string())
        } else if line.starts_with('-') {
            o += 1;
            (alpha(c.danger, 0.14), c.fg, "−", (o - 1).to_string())
        } else {
            o += 1;
            n += 1;
            (transparent_black(), c.muted, "", (n - 1).to_string())
        };
        let sign_color = if sign == "+" { c.success } else if sign == "−" { c.danger } else { fg };
        let body = if line.starts_with("@@") { line.to_string() } else { line.chars().skip(1).collect() };
        block = block.child(
            div().flex().w_full().bg(bg).child(div().w(px(40.0)).flex_shrink_0().pr_2().text_right().text_color(c.subtle).child(num)).child(div().w(px(14.0)).flex_shrink_0().text_color(sign_color).child(sign))
                .child(div().flex_1().min_w_0().whitespace_nowrap().overflow_hidden().pr_2().text_color(fg).child(if body.is_empty() { " ".to_string() } else { body })),
        );
        shown += 1;
    }
    if lines.len() > max {
        block = block.child(div().px_3().py_1().text_color(c.subtle).child(format!("… {} more lines", lines.len() - max)));
    }
    block
}

fn diff_counts(diff: &str) -> (usize, usize) {
    let add = diff.lines().filter(|l| l.starts_with('+') && !l.starts_with("+++")).count();
    let del = diff.lines().filter(|l| l.starts_with('-') && !l.starts_with("---")).count();
    (add, del)
}

/// Output (and the command that made it) as a terminal: the last 200 lines.
fn terminal_block(env: &Env, command: Option<&str>, output: &str) -> Div {
    let c = env.c;
    let out = output.trim_end();
    let shown: String = if out.len() > 6000 { format!("…{}", out[out.len() - 6000..].trim_start_matches(|ch: char| !ch.is_ascii())) } else { out.to_string() };
    let lines: Vec<String> = shown.lines().map(str::to_string).collect();
    let skip = lines.len().saturating_sub(200);
    div().rounded_lg().border_1().border_color(c.edge).bg(c.app).px_3().py_2().flex().flex_col().font_family(env.mono.clone()).text_size(env.small()).line_height(relative(1.5)).text_color(c.muted)
        .when_some(command, |d, cmd| d.child(div().whitespace_normal().text_color(c.fg).child(format!("$ {cmd}"))))
        .when(skip > 0, |d| d.child(div().text_color(c.subtle).child(format!("… {skip} earlier lines"))))
        .children(lines.into_iter().skip(skip).map(|l| div().whitespace_normal().child(if l.is_empty() { " ".to_string() } else { l })))
}

/// File contents with line numbers.
fn code_block(env: &Env, text: &str, max: usize) -> Div {
    let c = env.c;
    let lines: Vec<&str> = text.lines().collect();
    let width = lines.len().min(max).to_string().len().max(2);
    div().rounded_lg().border_1().border_color(c.edge).bg(c.app).py_1p5().flex().flex_col().overflow_hidden().font_family(env.mono.clone()).text_size(env.small()).line_height(relative(1.5))
        .children(lines.iter().take(max).enumerate().map(|(i, l)| {
            div().flex().gap_3().px_3()
                .child(div().w(px(8.0 * width as f32)).flex_shrink_0().text_color(c.subtle).child(format!("{:>width$}", i + 1)))
                .child(div().flex_1().min_w_0().whitespace_normal().text_color(c.fg).child(if l.is_empty() { " ".to_string() } else { l.to_string() }))
        }))
        .when(lines.len() > max, |d| d.child(div().px_3().text_color(c.subtle).child(format!("… {} more lines", lines.len() - max))))
}

/// `name  value` rows: a tool's arguments.
fn fields_block(env: &Env, rows: Vec<(String, String)>) -> Div {
    let c = env.c;
    div().rounded_lg().border_1().border_color(c.edge).bg(c.app).px_3().py_2().flex().flex_col().gap_1().text_size(env.small())
        .children(rows.into_iter().map(|(k, v)| {
            div().flex().gap_3().items_start()
                .child(div().w(px(84.0)).flex_shrink_0().text_color(c.subtle).child(k))
                .child(div().flex_1().min_w_0().whitespace_normal().font_family(env.mono.clone()).text_color(c.fg).child(v))
        }))
}

/// The send button: a small painted nebula (`ui::nebula`) in a round, glowing frame; ember-red while
/// it can interrupt, dim when there's nothing to send.
pub(crate) fn nebula_send(c: Colors, stop: bool, ready: bool, animate: bool, icon: IconName, sz: f32) -> Stateful<Div> {
    use super::nebula::{self, Kind};
    let live = ready || stop;
    let light = c.light;
    let kind = if stop { Kind::Stop } else if ready { Kind::Ready } else { Kind::Idle };
    let glow = if stop { theme::hex(theme::brand::FX_ROSE) } else if light { theme::hex(theme::brand::FX_PERIWINKLE) } else { theme::hex(theme::brand::FX_VIOLET) };
    let mut shadows = vec![BoxShadow {
        color: alpha(gpui_kit::white(), if light { if live { 0.35 } else { 0.6 } } else if live { 0.14 } else { 0.05 }),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(1.0),
        spread_radius: px(0.0),
        inset: true,
    }];
    if live {
        shadows.push(BoxShadow {
            color: alpha(glow, 0.18),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(8.0),
            spread_radius: px(0.0),
            inset: false,
        });
    }
    // While the session works the clouds drift: a loop of pre-painted frames, each faded into the
    // next so the motion is smooth at 60 fps.
    let face: AnyElement = if stop && animate {
        div().absolute().top_0().left_0().size_full().rounded_full().overflow_hidden()
            .with_animation("send-drift", Animation::new(Duration::from_millis(6000)).repeat().with_max_fps(60.0), move |d, t| {
                let frames = nebula::working_frames(light);
                let pos = (t * frames.len() as f32).min(frames.len() as f32 - 0.001);
                let (i, mix) = (pos as usize, pos.fract());
                d.child(gpui_kit::img(frames[i].clone()).size_full().rounded_full().object_fit(ObjectFit::Cover))
                    .child(gpui_kit::img(frames[(i + 1) % frames.len()].clone()).absolute().top_0().left_0().size_full().rounded_full().object_fit(ObjectFit::Cover).opacity(mix))
            })
            .into_any_element()
    } else {
        gpui_kit::img(nebula::image(kind, light)).absolute().top_0().left_0().size_full().rounded_full().object_fit(ObjectFit::Cover).into_any_element()
    };
    let icon_sz = (sz * 0.44).clamp(11.0, 14.0);
    let icon_color = if live { gpui_kit::white() } else if light { c.muted } else { c.subtle };
    div().id("cw-send").relative().size(px(sz)).flex_shrink_0().flex().items_center().justify_center().rounded_full()
        .when(light && !live, |d| d.border_1().border_color(alpha(c.border_strong, 0.7)))
        .shadow(shadows)
        .child(face)
        .child(Icon::new(icon).size(px(icon_sz)).text_color(icon_color))
        .when(live, |d| d.cursor_pointer().hover(|d| d.opacity(0.9)))
}

fn tool_tint(c: Colors, name: &str) -> Hsla {
    match name {
        "Read" | "Grep" | "Glob" => c.accent,
        "Edit" | "Write" => c.success,
        "Bash" => c.warning,
        "Agent" => c.claude,
        "WebFetch" | "WebSearch" => c.accent,
        _ => c.muted,
    }
}

fn tool_row(env: &Env, key: &str, name: &str, title: &str, input: &serde_json::Value, output: &str, ok: Option<bool>, diff: Option<&str>, started: u64, ended: Option<u64>, link_up: bool, link_down: bool) -> AnyElement {
    let c = env.c;
    let running = ended.is_none() && ok.is_none();
    let default_open = running && name == "Bash" && env.expand_shell;
    let open = env.open(key, default_open);
    let toggled = env.toggled.get(key).copied();
    let show_body = tool_body_shown(env, key, name, ok, ended);
    let link_down = link_down && !show_body;
    let tint = if ok == Some(false) { c.danger } else { tool_tint(c, name) };
    let status: AnyElement = match ok {
        Some(true) => Icon::new(IconName::Check).size(px(12.0)).text_color(c.success).into_any_element(),
        Some(false) => Icon::new(IconName::X).size(px(12.0)).text_color(c.danger).into_any_element(),
        None => spinner(c.accent, 12.0, SharedString::from(format!("sp-{key}"))).into_any_element(),
    };
    let right = match (ended, started) {
        (Some(e), s) if s > 0 && e >= s => Some(elapsed(e - s)),
        (None, s) if s > 0 => Some(elapsed(env.now.saturating_sub(s))),
        _ => None,
    };
    let counts = diff.map(diff_counts).filter(|(a, d)| a + d > 0);
    let (view, k) = (env.view.clone(), key.to_string());
    let dbg_k = key.to_string();
    // Mockup `.tci`: status icon, the tool in the foreground, what it ran in mono, counts and time after it.
    // No fill: only the text is the click target, and only the text reacts to the pointer.
    let group = SharedString::from(format!("grp-t-{key}"));
    let head = div().id(SharedString::from(format!("t-{key}"))).group(group.clone()).debug_selector(move || format!("t-{dbg_k}")).max_w_full().min_w_0().flex().items_center().gap(ROW_GAP).h(px(ROW_H)).cursor_pointer().text_color(c.muted).hover(move |d| d.text_color(c.fg))
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
        })
        .child(icon_col(status))
        .child(div().min_w(px(42.0)).flex_shrink_0().text_size(env.small()).font_weight(FontWeight::MEDIUM).text_color(if ok == Some(false) { tint } else { c.fg }).child(name.to_string()))
        .child(div().min_w_0().truncate().font_family(env.mono.clone()).text_size(px(12.0 * env.scale)).child(crate::code::tool_summary::display_title(name, input, title)))
        .when_some(counts, |d, (a, r)| d.child(div().flex().flex_shrink_0().gap_1().text_size(T_XS).font_family(env.mono.clone()).child(div().text_color(c.success).child(format!("+{a}"))).child(div().text_color(c.danger).child(format!("−{r}")))))
        .when_some(right, |d, r| d.child(div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child(r)))
        .child(hover_chev(&group, key, open, toggled, c));
    let mut card = div().w_full().child(div().w_full().flex().child(head));
    if show_body {
        let secs = toolbody::sections(name, input, output, diff);
        // The details line up with the label column.
        let mut body = div().ml(ROW_INDENT).pb_1().flex().flex_col().gap_2();
        if secs.is_empty() {
            body = body.child(div().py_0p5().text_size(env.small()).text_color(c.subtle).child(if running { "Waiting for output…" } else { "No details for this call." }));
        }
        let mut it = secs.into_iter().peekable();
        while let Some(sec) = it.next() {
            body = body.child(match sec {
                Section::Diff(d) => diff_block(env, &d, 400).into_any_element(),
                Section::Code(t) => code_block(env, &t, 300).into_any_element(),
                Section::Fields(f) => fields_block(env, f).into_any_element(),
                Section::Command(cmd) => {
                    // The command and its output read as one terminal.
                    let out = it.next_if(|s| matches!(s, Section::Output(_)));
                    let out = out.and_then(|s| if let Section::Output(o) = s { Some(o) } else { None });
                    terminal_block(env, Some(&cmd), out.as_deref().unwrap_or("")).into_any_element()
                }
                Section::Output(o) => terminal_block(env, None, &o).into_any_element(),
            });
        }
        card = card.child(toggle_body(key, toggled, body));
    }
    let card: AnyElement = if running {
        let id = SharedString::from(format!("glow-{key}"));
        card.with_animation(id, Animation::new(Duration::from_millis(1800)).repeat().with_max_fps(30.0), move |d, _t| d).into_any_element()
    } else {
        card.into_any_element()
    };
    // Connector segments from the row's edges to the status icon.
    let pad = if env.compact { 1.0 } else { 1.5 };
    enter(env, key, div().relative().w_full().py(px(pad)).child(card)
        .when(link_up, |d| d.child(link_seg(c, pad).top_0()))
        .when(link_down, |d| d.child(link_seg(c, pad).bottom_0())))
}

/// `visualize` calls as the one report they make up.
fn report_row<'a>(env: &Env, key: &str, charts: impl Iterator<Item = &'a Item>) -> AnyElement {
    let charts: Vec<&Item> = charts.collect();
    let servers: Vec<_> = charts.iter().filter_map(|it| super::root::server_card::of(it)).collect();
    if !servers.is_empty() {
        return super::root::server_card::row(env, key, servers);
    }
    let reports: Vec<_> = charts
        .into_iter()
        .filter_map(|it| match it {
            Item::Tool { name, input, ok, .. } => crate::code::viz::report_of(name, input, *ok),
            _ => None,
        })
        .collect();
    let view = env.view.clone();
    let (theme, all) = (super::viz::file_theme(&env.c), reports.clone());
    let on_export: Rc<dyn Fn(crate::code::viz_svg::Format, &mut App)> = Rc::new(move |format, cx| {
        let view = view.clone();
        super::viz::export(all.clone(), theme.clone(), format, cx, move |result, cx| {
            let text = match result {
                Ok(path) => format!("Saved the report to {}", path.display()),
                Err(e) => format!("Couldn't export the report: {e}"),
            };
            let _ = view.update(cx, |v, cx| v.model.update(cx, |m, cx| {
                m.state.notice(text);
                cx.notify();
            }));
        });
    });
    let (view, theme, all) = (env.view.clone(), super::viz::file_theme(&env.c), reports.clone());
    let on_copy: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
        let view = view.clone();
        super::viz::copy_image(all.clone(), theme.clone(), cx, move |result, cx| {
            let text = match result {
                Ok(()) => "Copied the report as an image".to_string(),
                Err(e) => format!("Couldn't copy the report: {e}"),
            };
            let _ = view.update(cx, |v, cx| v.model.update(cx, |m, cx| {
                m.state.notice(text);
                cx.notify();
            }));
        });
    });
    let style = super::viz::Style { c: env.c, mono: env.mono.clone(), scale: env.scale, width: env.width, on_export: Some(on_export), on_copy: Some(on_copy) };
    enter(env, key, super::viz::report(&style, key, &reports))
}

/// A finished/stopped background task: one line, click for its command and output.
fn bg_note_row(env: &Env, key: &str, note: &BgNote) -> AnyElement {
    let c = env.c;
    let open = env.open(key, false);
    let toggled = env.toggled.get(key).copied();
    let show_body = open || matches!(toggled, Some((_, false)));
    let (icon, color) = if note.failed() { (IconName::X, c.danger) } else if note.code.is_none() { (IconName::Info, c.subtle) } else { (IconName::Check, c.success) };
    let (view, k) = (env.view.clone(), key.to_string());
    let group = SharedString::from(format!("grp-bg-{key}"));
    let head = div().id(SharedString::from(format!("bg-{key}"))).group(group.clone()).flex().items_center().gap(ROW_GAP).h(px(ROW_H)).cursor_pointer().text_color(c.muted).hover(move |d| d.text_color(c.fg))
        .on_click(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
        })
        .child(icon_col(Icon::new(icon).size(ROW_ICON).text_color(color)))
        .child(div().text_size(env.small()).when(note.failed(), |d| d.text_color(c.danger)).child(note.title()))
        .child(hover_chev(&group, key, open, toggled, c));
    let body = div().flex().flex_col().gap_1().mb_1().px_3().py_1p5().rounded_lg().border_1().border_color(c.edge).bg(c.raised).font_family(env.mono.clone()).text_size(env.small()).text_color(c.muted).whitespace_normal()
        .child(div().text_color(c.subtle).child(note.cmd.clone()))
        .when(!note.output.is_empty(), |d| d.child(note.output.clone()));
    enter(env, key, div().w_full().flex().flex_col().items_start().py(px(2.0)).child(head)
        .when(show_body, |d| d.child(div().ml(ROW_INDENT).max_w(relative(0.9)).child(toggle_body(key, toggled, body)))))
}

fn notice_row(env: &Env, key: &str, text: &str, error: bool) -> AnyElement {
    if !error {
        if let Some(note) = crate::code::bg_note::parse(text) {
            return bg_note_row(env, key, &note);
        }
    }
    let c = env.c;
    if let Some(rest) = text.strip_prefix(ANSWERED_PREFIX) {
        // Mockup `.qdone`: "✓ Answered 3 questions  Logos: Brand colour · Icon size: 16 px".
        let (line, summary) = rest.split_once('\n').unwrap_or((rest, ""));
        // In place of an icon, a small arrow bending from the question above into this line.
        return enter(env, key, div().relative().w_full().flex().items_center().gap(ROW_GAP).h(px(ROW_H)).text_size(env.small()).text_color(c.muted)
            .child(answer_arrow(c.muted))
            .child(div().w(ROW_ICON).flex_shrink_0())
            .child(div().flex_shrink_0().child(line.to_string()))
            .when(!summary.is_empty(), |d| d.child(div().min_w_0().truncate().text_size(T_XS).text_color(c.subtle).child(summary.to_string()))));
    }
    // Mockup `.inl` / `.sysl`: an inline line, not a card. Errors lead with their first line in the
    // foreground and keep the rest as a log hanging off a hairline (`.elog`).
    let (first, rest) = if error { text.split_once('\n').map_or((text, ""), |(a, b)| (a, b.trim_end())) } else { (text, "") };
    let (icon, color) = if error { (IconName::X, c.danger) } else { (IconName::Info, c.subtle) };
    enter(env, key, div().w_full().flex().flex_col().gap(SP_3).py(px(4.0)).text_size(env.small()).line_height(relative(1.5))
        .child(div().flex().items_start().gap(ROW_GAP).text_color(if error { c.fg } else { c.subtle })
            .child(icon_col(Icon::new(icon).size(ROW_ICON).text_color(color)).mt(px(3.0)))
            .child(div().min_w_0().whitespace_normal().child(first.to_string())))
        .when(!rest.is_empty(), |d| d.child(div().ml(ROW_INDENT).font_family(env.mono.clone()).text_size(T_XS).text_color(c.muted).whitespace_normal().max_h(px(160.0)).overflow_hidden().child(rest.to_string()))))
}

/// The answered line's arrow, in the icon column: a short stem down, a rounded bend, then right
/// to a small arrowhead short of the label.
fn answer_arrow(color: Hsla) -> impl IntoElement {
    const STROKE: f32 = 1.0;
    const BEND: f32 = 3.0;
    const HEAD: f32 = 2.0;
    let (x, mid) = (6.0, ROW_H / 2.0);
    let (top, tip) = (mid - 7.0, x + 8.0);
    canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let at = |dx: f32, dy: f32| point(bounds.origin.x + px(dx), bounds.origin.y + px(dy));
        let mut path = PathBuilder::stroke(px(STROKE));
        path.move_to(at(x, top));
        path.line_to(at(x, mid - BEND));
        path.curve_to(at(x + BEND, mid), at(x, mid));
        path.line_to(at(tip, mid));
        path.move_to(at(tip - HEAD, mid - HEAD));
        path.line_to(at(tip, mid));
        path.line_to(at(tip - HEAD, mid + HEAD));
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    })
    .absolute()
    .left_0()
    .top_0()
    .w(px(tip + STROKE))
    .h(px(ROW_H))
}

fn handoff_row(env: &Env, key: &str, from_model: &str, from_actual: Option<&str>, to_model: &str) -> AnyElement {
    let c = env.c;
    let from_backend = crate::code::names::backend_of(from_model).map(|b| b.0);
    let to_backend = crate::code::names::backend_of(to_model).map(|b| b.0);
    let from_label = model_name(from_model, from_actual);
    let to_label = model_name(to_model, None);
    let from_color = from_backend.map_or(c.fg, |b| super::code_pickers::backend_color(c, b));
    let to_color = to_backend.map_or(c.fg, |b| super::code_pickers::backend_color(c, b));
    let label_size = px(11.5 * env.scale);
    let icon_size = 13.0 * env.scale;
    let mut from_chip = div().flex().items_center().gap_1().text_color(from_color).font_weight(FontWeight::MEDIUM);
    if let Some(b) = from_backend {
        from_chip = from_chip.child(super::code_pickers::mark(c, b, icon_size, 1.0));
    }
    from_chip = from_chip.child(from_label.clone());
    let mut to_chip = div().flex().items_center().gap_1().text_color(to_color).font_weight(FontWeight::MEDIUM);
    if let Some(b) = to_backend {
        to_chip = to_chip.child(super::code_pickers::mark(c, b, icon_size, 1.0));
    }
    to_chip = to_chip.child(to_label.clone());
    let tooltip_text = format!("Conversation context handed off from {from_label} to {to_label}");
    enter(
        env,
        key,
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .py_2()
            .text_size(label_size)
            .text_color(c.muted)
            .child(div().h(px(1.0)).flex_1().bg(c.border))
            .child(
                div()
                    .id(SharedString::from(format!("cw-handoff-{key}")))
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .tooltip(tip(tooltip_text))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(Icon::new(IconName::ArrowRightLeft).size(px(12.0 * env.scale)).text_color(c.muted))
                            .child("Context handoff"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(from_chip)
                            .child(Icon::new(IconName::ArrowRight).size(px(11.0 * env.scale)).text_color(c.subtle))
                            .child(to_chip),
                    ),
            )
            .child(div().h(px(1.0)).flex_1().bg(c.border)),
    )
}

fn working_row(env: &Env) -> AnyElement {
    let pad = if env.compact { 1.5 } else { 3.0 };
    div()
        .w_full()
        .py(px(pad))
        .flex()
        .items_center()
        .gap(ROW_GAP)
        .h(px(ROW_H))
        .child(icon_col(spinner(env.c.muted, 12.0, "cw-working-sp")))
        .child(
            div()
                .text_size(px(12.5 * env.scale))
                .text_color(env.c.muted)
                .child("Working…")
                .with_animation("cw-working-pulse", Animation::new(Duration::from_millis(1800)).repeat().with_max_fps(30.0), |d, t| {
                    d.opacity(0.48 + 0.52 * breathe(t))
                }),
        )
        .into_any_element()
}

/// Height of the soft edge fade on an expanded compacted work group, in px.
const WORK_GROUP_FADE_H: f32 = 64.0;
/// Scroll distance (px) over which an edge fade ramps from invisible to full strength.
const WORK_GROUP_FADE_RAMP: f32 = 32.0;

/// Returns `(top_strength, bottom_strength)` in `0.0..=1.0` for a vertical scroll container.
/// `offset_y` is `<= 0.0` (`0` at the top, `-max_offset_y` at the bottom) and `max_offset_y >= 0.0`.
fn scroll_edge_fade_strengths(offset_y: f32, max_offset_y: f32) -> (f32, f32) {
    if max_offset_y <= 0.5 {
        return (0.0, 0.0);
    }
    let scrolled_top = (-offset_y).clamp(0.0, max_offset_y);
    let remaining_bottom = (max_offset_y - scrolled_top).max(0.0);
    (
        (scrolled_top / WORK_GROUP_FADE_RAMP).clamp(0.0, 1.0),
        (remaining_bottom / WORK_GROUP_FADE_RAMP).clamp(0.0, 1.0),
    )
}

fn paint_scroll_edge_fades(bounds: Bounds<Pixels>, handle: &ScrollHandle, color: Hsla, window: &mut Window) {
    paint_scroll_edge_fades_with(bounds, handle, color, EdgeFade { height: WORK_GROUP_FADE_H, max_share: 0.42, alphas: [1.0, 0.80, 0.48, 0.16, 0.0] }, window);
}

/// How tall and strong [`paint_edge_fades`] / [`paint_scroll_edge_fades_with`] paints: at most
/// `height` px or `max_share` of the box, with `alphas` from the clipped edge inwards.
#[derive(Clone, Copy)]
pub(crate) struct EdgeFade {
    pub height: f32,
    pub max_share: f32,
    pub alphas: [f32; 5],
}

/// Paint eased 4-band top and/or bottom edge fades inside `bounds` with strengths in `0.0..=1.0`.
pub(crate) fn paint_edge_fades(bounds: Bounds<Pixels>, top_strength: f32, bottom_strength: f32, color: Hsla, fade: EdgeFade, window: &mut Window) {
    let h = bounds.size.height / px(1.0);
    if h <= 4.0 {
        return;
    }
    let fade_h = fade.height.min(h * fade.max_share).round();
    if fade_h <= 1.0 {
        return;
    }
    // 4-band eased falloff (outer clipped edge -> inner clear edge) for a tall, soft feathered dissolve.
    let ys = [0.0, (fade_h * 0.22).round(), (fade_h * 0.48).round(), (fade_h * 0.76).round(), fade_h];
    #[allow(non_snake_case)]
    let ALPHAS = fade.alphas;

    if top_strength > 0.001 {
        let top_y = bounds.origin.y / px(1.0);
        for i in 0..4 {
            let (y0, y1) = (top_y + ys[i], top_y + ys[i + 1]);
            if y1 <= y0 {
                continue;
            }
            let band = Bounds::new(point(bounds.origin.x, px(y0)), size(bounds.size.width, px(y1 - y0)));
            window.paint_quad(fill(
                band,
                linear_gradient(
                    180.0,
                    linear_color_stop(alpha(color, ALPHAS[i] * top_strength), 0.0),
                    linear_color_stop(alpha(color, ALPHAS[i + 1] * top_strength), 1.0),
                ),
            ));
        }
    }

    if bottom_strength > 0.001 {
        let bot_y = (bounds.origin.y + bounds.size.height) / px(1.0);
        for i in 0..4 {
            let (y0, y1) = (bot_y - ys[i + 1], bot_y - ys[i]);
            if y1 <= y0 {
                continue;
            }
            let band = Bounds::new(point(bounds.origin.x, px(y0)), size(bounds.size.width, px(y1 - y0)));
            window.paint_quad(fill(
                band,
                linear_gradient(
                    180.0,
                    linear_color_stop(alpha(color, ALPHAS[i + 1] * bottom_strength), 0.0),
                    linear_color_stop(alpha(color, ALPHAS[i] * bottom_strength), 1.0),
                ),
            ));
        }
    }
}

pub(crate) fn paint_scroll_edge_fades_with(bounds: Bounds<Pixels>, handle: &ScrollHandle, color: Hsla, fade: EdgeFade, window: &mut Window) {
    let (top_s, bot_s) = scroll_edge_fade_strengths(handle.offset().y / px(1.0), handle.max_offset().y / px(1.0));
    paint_edge_fades(bounds, top_s, bot_s, color, fade, window);
}

/// Vertically scrollable body for an expanded compacted work group: caps at `max_h`,
/// shows a vertical scrollbar, and paints soft scroll-reactive top/bottom edge fades.
#[derive(IntoElement)]
struct WorkGroupScroll {
    id: ElementId,
    max_h: Pixels,
    fade_color: Hsla,
    handle: ScrollHandle,
    view: WeakEntity<CodeView>,
    children: Vec<AnyElement>,
}

/// Whether a wheel delta over an expanded work group should scroll the transcript instead:
/// the group overflows but already sits at the end the wheel pushes toward. `ScrollBounce`
/// would otherwise keep the whole gesture (bouncing) until the pointer leaves the group.
fn wheel_passes_work_group(offset_y: f32, max_y: f32, dy: f32) -> bool {
    if max_y <= 0.5 {
        return false; // Not scrollable: the group doesn't claim the wheel, the list gets it already.
    }
    if dy > 0.0 {
        offset_y >= -0.5
    } else if dy < 0.0 {
        offset_y <= -max_y + 0.5
    } else {
        false
    }
}

impl RenderOnce for WorkGroupScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let root_id = self.id;
        let handle = self.handle;
        let fade_handle = handle.clone();
        let fade_color = self.fade_color;
        let (edge_handle, view) = (handle.clone(), self.view);

        // Registered before the ScrollBounce paints, so in the capture phase it runs before the
        // group claims the wheel: at the group's start or end the transcript list scrolls on.
        let edge_pass = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || e.modifiers.control || e.modifiers.platform || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    let d = e.delta.pixel_delta(window.line_height());
                    if d.x.abs() > d.y.abs() || !wheel_passes_work_group(edge_handle.offset().y / px(1.0), edge_handle.max_offset().y / px(1.0), d.y / px(1.0)) {
                        return;
                    }
                    cx.stop_propagation();
                    let _ = view.update(cx, |v, cx| {
                        // Scrollbar coordinates clamp, and reaching the end resumes following the tail.
                        let y = v.list.scroll_px_offset_for_scrollbar().y + d.y;
                        v.list.set_offset_from_scrollbar(point(px(0.0), y));
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .inset_0();

        let content = div()
            .id((root_id.clone(), "content"))
            .flex_none()
            .w_full()
            .h_auto()
            .min_h_full()
            .flex()
            .flex_col()
            .pr_2()
            .children(self.children);

        let scroll_area = div()
            .id((root_id.clone(), "area"))
            .size_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .lock_scroll_axis()
            .track_scroll(&handle)
            .child(content);

        let fade_overlay = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                paint_scroll_edge_fades(bounds, &fade_handle, fade_color, window);
            },
        )
        .absolute()
        .inset_0();

        div()
            .id(root_id.clone())
            .size_full()
            .max_h(self.max_h)
            .overflow_hidden()
            .relative()
            .flex()
            .flex_col()
            .child(edge_pass)
            .child(gpui_kit::base::ScrollBounce::new((root_id.clone(), "bounce"), &handle, scroll_area))
            .child(fade_overlay)
            .when(!window.is_inspector_picking(cx), |d| {
                d.child(
                    div().absolute().inset_0().child(
                        Scrollbar::new(&handle)
                            .id((root_id, "scrollbar"))
                            .axis(ScrollbarAxis::Vertical)
                            .viewport_from_layout(),
                    ),
                )
            })
    }
}

fn work_group_row(env: &Env, items: &[Item], key: &str, start: usize, end: usize, active: bool) -> AnyElement {
    let c = env.c;
    let open = env.open(key, false);
    let toggled = env.toggled.get(key).copied();
    let show_body = open || matches!(toggled, Some((_, false)));
    let slice = items.get(start..=end).unwrap_or(&[]);

    let mut tool_count = 0usize;
    let mut step_count = 0usize;
    let mut last_step: Option<&Item> = None;
    for it in slice {
        match it {
            Item::Tool { .. } => {
                tool_count += 1;
                step_count += 1;
                last_step = Some(it);
            }
            Item::Reasoning { .. } => {
                step_count += 1;
                last_step = Some(it);
            }
            _ => {}
        }
    }

    let (view, k) = (env.view.clone(), key.to_string());
    let group = SharedString::from(format!("wg-grp-{key}"));
    let chev = hover_chev(&group, key, open, toggled, c);
    let head: AnyElement = if active {
        let label = div()
            .min_w_0()
            .truncate()
            .child(describe_step(last_step))
            .with_animation(SharedString::from(format!("wg-live-{key}")), Animation::new(Duration::from_millis(1800)).repeat().with_max_fps(30.0), |d, t| {
                d.opacity(0.52 + 0.48 * breathe(t))
            });
        div()
            .w_full()
            .flex()
            .child(
                div()
                    .id(SharedString::from(format!("wg-{key}")))
                    .group(group.clone())
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(ROW_GAP)
                    .h(px(ROW_H))
                    .cursor_pointer()
                    .text_size(px(12.5 * env.scale))
                    .text_color(c.muted)
                    .hover(move |d| d.text_color(c.fg))
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
                    })
                    // Nudged up 1px: the label's glyphs sit above its line box's centre, so a
                    // box-centred spinner reads low next to them.
                    .child(icon_col(div().relative().top(px(-1.0)).flex().items_center().child(spinner(c.fg, 12.0, SharedString::from(format!("wg-sp-{key}"))))).opacity(0.6).group_hover(group, |d| d.opacity(1.0)))
                    .child(label)
                    .child(chev),
            )
            .into_any_element()
    } else {
        let count = if tool_count > 0 { tool_count } else { step_count };
        let unit = match (tool_count > 0, count == 1) {
            (true, true) => "tool call",
            (true, false) => "tool calls",
            (false, true) => "step",
            (false, false) => "steps",
        };
        let label = format!("{count} {unit}");
        // Mockup `.tc`: "› 3 tool calls  Read theme.rs · Grep px(" — chevron first, a dim preview after.
        let preview = work_group_preview(slice);
        div()
            .w_full()
            .flex()
            .child(
                div()
                    .id(SharedString::from(format!("wg-{key}")))
                    .group(group)
                    .max_w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(ROW_GAP)
                    .h(px(ROW_H))
                    .cursor_pointer()
                    .text_size(px(12.0 * env.scale))
                    .text_color(c.subtle)
                    .hover(move |d| d.text_color(c.muted))
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.toggle(&k, open, cx));
                    })
                    .child(icon_col(chev))
                    .child(div().flex_shrink_0().child(label))
                    .when(!preview.is_empty(), |d| d.child(div().min_w_0().truncate().ml(SP_2).text_size(px(11.0 * env.scale)).text_color(c.idle).child(preview))),
            )
            .into_any_element()
    };

    let pad = if env.compact { 1.5 } else { 3.0 };
    let mut wrap = div().w_full().flex().flex_col().py(px(pad)).child(head);
    if show_body {
        let cap = work_group_max_h(env.height);
        let handle = env.wg_scrolls.borrow_mut().entry(key.to_string()).or_default().clone();
        let children: Vec<AnyElement> = (start..=end)
            .filter_map(|ix| {
                let item = items.get(ix)?;
                let prev = if ix > start { items.get(ix - 1) } else { None };
                let next = if ix < end { items.get(ix + 1) } else { None };
                Some(render_item(env, item, false, prev, next))
            })
            .collect();
        let list = WorkGroupScroll {
            id: ElementId::Name(SharedString::from(format!("wg-scroll-{key}"))),
            max_h: px(cap),
            // Home's chat sits on the panel, a pane's on the app colour.
            fade_color: if env.refs.is_some() { c.panel } else { c.app },
            handle,
            view: env.view.clone(),
            children,
        };
        let dbg_wg = key.to_string();
        // The calls step in one level, their icons under the header's label.
        let body = div().flex().flex_col().pt_1().ml(ROW_INDENT).debug_selector(move || format!("wg-body-{dbg_wg}")).child(list);
        wrap = wrap.child(toggle_body(key, toggled, body));
    }
    enter(env, key, wrap)
}

/// What a finished work group ran, for its one-line preview: the first three calls as
/// "Read theme.rs · Grep px(", with "· +N" for the rest.
fn work_group_preview(slice: &[Item]) -> String {
    let calls: Vec<String> = slice
        .iter()
        .filter_map(|it| match it {
            Item::Tool { name, title, input, .. } => {
                let t = crate::code::tool_summary::display_title(name, input, title);
                let f = if name.eq_ignore_ascii_case("bash") { String::new() } else if is_edit(name) { edit_label(&t) } else { file_label(&t) };
                let short = if f.is_empty() { t.chars().take(24).collect::<String>() } else { f };
                let name = name.rsplit(" · ").next().unwrap_or(name);
                Some(if short.is_empty() { name.to_string() } else { format!("{name} {short}") })
            }
            _ => None,
        })
        .collect();
    let mut out = calls.iter().take(3).cloned().collect::<Vec<_>>().join(" · ");
    if calls.len() > 3 {
        out.push_str(&format!(" · +{}", calls.len() - 3));
    }
    out
}

/// Whether a tool row currently shows its body (open, or animating closed).
fn tool_body_shown(env: &Env, key: &str, name: &str, ok: Option<bool>, ended: Option<u64>) -> bool {
    let running = ended.is_none() && ok.is_none();
    let open = env.open(key, running && name == "Bash" && env.expand_shell);
    open || matches!(env.toggled.get(key), Some((_, false)))
}

/// Rows that lead with a status icon (thinking and plain tool calls) and so join in a connector.
fn icon_row(env: &Env, item: &Item) -> bool {
    match item {
        Item::Reasoning { .. } => true,
        Item::Tool { name, input, output, ok, .. } => {
            !is_chart(item)
                && crate::code::media::image_of(name, input, output, *ok, env.cwd.as_deref()).is_none()
                && super::media::page_of(env.remote.as_deref(), name, input, output, *ok).is_none()
        }
        _ => false,
    }
}

/// Whether the icon row's own details are open under it (that breaks the connector).
fn body_shown(env: &Env, item: &Item) -> bool {
    match item {
        Item::Reasoning { key, streaming, .. } => reasoning_body_shown(env, key, *streaming),
        Item::Tool { key, name, ok, ended, .. } => tool_body_shown(env, key, name, *ok, *ended),
        _ => false,
    }
}

pub(super) fn render_item(env: &Env, item: &Item, first: bool, prev: Option<&Item>, next: Option<&Item>) -> AnyElement {
    // Consecutive tool calls get a line joining their icons; an expanded body breaks it.
    let link_up = prev.is_some_and(|p| icon_row(env, p) && !body_shown(env, p));
    let link_down = next.is_some_and(|n| icon_row(env, n));
    match item {
        Item::User { key, text, images, .. } => user_row(env, text, images, key, first),
        Item::Text { key, text, streaming } => text_row(env, key, text, *streaming),
        Item::Reasoning { key, text, streaming, started, ended } => reasoning_row(env, key, text, *streaming, *started, *ended, link_up, link_down),
        Item::Tool { key, .. } if is_chart(item) => report_row(env, key, std::iter::once(item)),
        Item::Tool { key, name, input, output, ok, .. } if let Some(shown) = crate::code::media::image_of(name, input, output, *ok, env.cwd.as_deref()) => super::media::image_row(env, key, &shown),
        Item::Tool { key, name, input, output, ok, ended, .. } if let Some(page) = super::media::page_of(env.remote.as_deref(), name, input, output, *ok) => match page {
            super::media::Page::Ready(spec) => super::media::html_row(env, key, &spec, *ok == Some(true) || ended.is_some()),
            super::media::Page::Fetching => super::media::fetching_row(env, key, env.remote.as_deref().unwrap_or_default(), "the page", None),
        },
        Item::Tool { key, name, title, input, output, ok, diff, started, ended } => tool_row(env, key, name, title, input, output, *ok, diff.as_deref(), *started, *ended, link_up, link_down),
        Item::Notice { key, text, error, .. } => notice_row(env, key, text, *error),
        Item::Compaction { key, c } => super::compaction::row(env, key, c, next.is_none()),
        Item::Handoff { key, from_model, from_actual, to_model } => handoff_row(env, key, from_model, from_actual.as_deref(), to_model),
    }
}

/// Home's orchestrator starts from what's going on, not from a project.
const HOME_SUGGESTIONS: [(IconName, &str, &str); 4] = [
    (IconName::Bell, "What needs me?", "What needs me right now across my workspaces and machines: agents waiting, reviews ready, open tasks, usage left?"),
    (IconName::Diff, "What changed today?", "Summarize what changed today in each workspace: commits, merged work and what the agents did."),
    (IconName::Sparkles, "Build something", "I want to build something. Ask me what and where, then start it as a task."),
    (IconName::ListTodo, "Status of my tasks", "Give me the status of every open task and what's next for each."),
];

impl CodeView {
    /// A chat with no rows: nothing, except that it's starting (why it stopped shows above the
    /// composer). Home's also offers what to ask it.
    fn welcome(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let lay = welcome_layout(self.pane_size.width / px(1.0), self.pane_size.height / px(1.0));
        let m = self.model.read(cx);
        let home = crate::voice::home_pane(&m.pane_id) == Some(crate::voice::HomePane::Conductor);
        let st = &m.state;
        let ready = st.session.is_some() && st.exited.is_none();
        let has_setup = self.app.read(cx).pane_setups.get(&m.pane_id).is_some_and(|s| s.should_display());
        let starting = (st.session.is_none() && st.exited.is_none() && !has_setup).then(|| "Starting…".to_string());
        let note_line = |text: String| div().w_full().min_w_0().text_center().truncate().text_size(if lay.compact { T_SM } else { T_MD }).child(text);
        if !home {
            return div().size_full().overflow_hidden().flex().items_end().justify_center().px_4().pb_3().text_color(c.subtle).children(starting.map(note_line)).into_any_element();
        }
        let spec = &st.model;
        let name = if spec.is_empty() { "…".to_string() } else { model_name(spec, st.actual_model.as_deref()) };
        let backend = backend_of(spec).map_or("", |b| b.1);
        let status = st.exited.clone().or(starting).unwrap_or_else(|| {
            if lay.compact || backend.is_empty() {
                format!("{name} · {}", st.mode.label())
            } else {
                format!("{name} · {backend} · {}", st.mode.label())
            }
        });

        let suggestions = (lay.suggestions > 0).then(|| {
            let mut grid = div()
                .w_full()
                .max_w(px(if lay.two_col { 520.0 } else { 300.0 }))
                .flex()
                .when(!lay.compact, |d| d.mt(SP_3))
                .when(lay.two_col, |d| d.flex_wrap().justify_center().gap(SP_4))
                .when(!lay.two_col, |d| d.flex_col().items_center().gap_1p5());
            for (i, (icon, title, prompt)) in HOME_SUGGESTIONS.into_iter().take(lay.suggestions).enumerate() {
                let card = div()
                    .id(("cw-suggest", i))
                    .when(lay.two_col, |d| d.w(px(256.0)))
                    .when(!lay.two_col, |d| d.w_full())
                    .min_w_0()
                    .h(px(if lay.compact_cards { 32.0 } else { 44.0 }))
                    .flex()
                    .items_center()
                    .gap(SP_5)
                    .px(if lay.compact_cards { SP_5 } else { SP_7 })
                    .rounded(R_MD)
                    .bg(c.hover)
                    .cursor_pointer()
                    .text_size(if lay.compact_cards { T_SM } else { T_MD })
                    .text_color(c.fg)
                    .hover(move |d| d.bg(c.active))
                    .when(!ready, |d| d.opacity(0.5))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !ready {
                            return;
                        }
                        this.set_input(prompt, window, cx);
                        this.enter(window, cx);
                    }))
                    .child(Icon::new(icon).size(if lay.compact_cards { ICON_XS } else { ICON }).flex_shrink_0().text_color(c.muted))
                    .child(div().flex_1().min_w_0().truncate().child(title));
                grid = grid.child(rise(card, SharedString::from(format!("sg-{i}")), 220 + i as u64 * 70, 10.0));
            }
            grid
        });

        let header_block = rise(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(SP_3)
                .child(div().w_full().text_center().text_size(if lay.compact { T_LG } else { T_XL }).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child("What's next?"))
                .child(note_line(status).text_color(c.muted)),
            "wl-title",
            80,
            8.0,
        );

        let hint = lay.show_hint.then(|| {
            let key = |k: &'static str| div().px(SP_2).rounded(px(4.0)).border_1().border_color(c.border_strong).text_size(T_XS).text_color(c.muted).child(k);
            let line = div().flex().items_center().justify_center().gap(SP_2).text_size(T_SM).when(!lay.compact, |d| d.mt(SP_1))
                .child("Type below ·").child(key("/")).child("commands ·").child(key("@")).child("files");
            rise(line, "wl-hint", 560, 4.0)
        });

        div()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(if lay.compact { SP_5 } else { SP_7 })
            .px(px(if lay.compact { 12.0 } else { 16.0 }))
            .py(px(if lay.compact { 8.0 } else { 16.0 }))
            .text_color(c.subtle)
            .child(header_block)
            .children(suggestions)
            .children(hint)
            .into_any_element()
    }

    fn render_plan(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.model.read(cx);
        let st = &m.state;
        if st.todos.is_empty() || st.plan_done_at.is_some_and(|at| now_ms().saturating_sub(at) >= PLAN_HIDE_MS) {
            return None;
        }
        let (done, total) = plan_counts(&st.todos);
        let open = !self.flipped.contains("plan");
        // Inline like the limit block: no card, the step icons line up under the header icon.
        let mut list = div().flex().flex_col().gap_1p5().px(SP_2).pb_2().pt_0p5();
        // Several steps can be in progress at once, so each spinner is keyed by its place.
        for (i, t) in st.todos.iter().enumerate() {
            let (icon, color) = match t.status.as_str() {
                "completed" => (IconName::CircleCheck, c.success),
                "in_progress" => (IconName::LoaderCircle, c.accent),
                "skipped" => (IconName::CircleSlash, c.subtle),
                "failed" => (IconName::CircleX, c.danger),
                _ => (IconName::CircleDashed, c.subtle),
            };
            let glyph: AnyElement = if t.status == "in_progress" { spinner(color, 13.0, SharedString::from(format!("plan-sp-{i}"))).into_any_element() } else { Icon::new(icon).size(px(13.0)).text_color(color).into_any_element() };
            list = list.child(div().flex().items_start().gap_2().text_size(px(12.5)).line_height(relative(1.45)).text_color(if matches!(t.status.as_str(), "completed" | "skipped") { c.subtle } else { c.fg })
                .child(div().mt(px(2.0)).child(glyph))
                .child(div().flex_1().whitespace_normal().child(t.content.clone())));
        }
        let frac = if total == 0 { 0.0 } else { done as f32 / total as f32 };
        // No fill: the header's text (not the row) is the click target and brightens on hover.
        let group = SharedString::from("grp-plan");
        let head = div().id("cw-plan-head").group(group.clone()).max_w_full().flex().items_center().gap_2().h(px(30.0)).cursor_pointer().text_size(T_SM).text_color(c.muted).hover(move |d| d.text_color(c.fg))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle("plan", open, cx)))
            .child(Icon::new(IconName::ListTodo).size(px(13.0)).text_color(c.accent))
            .child(div().text_color(c.fg).child("Plan"))
            .child(div().w(px(56.0)).h(px(3.0)).rounded_full().bg(c.border).overflow_hidden().child(div().h_full().w(relative(frac)).rounded_full().bg(c.success)))
            .child(div().min_w_0().truncate().child(plan_summary(&st.todos)))
            .child(div().flex_shrink_0().flex().items_center().opacity(0.55).group_hover(group, |d| d.opacity(1.0)).child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronUp }).size(px(12.0)).text_color(c.fg)));
        Some(dock_inset(div().mb_2().child(div().w_full().flex().child(head)).when(open, |d| d.child(list)), false).into_any_element())
    }

    /// Out of usage, above the composer: when the session continues by itself and how many
    /// messages wait to go after it, with a button that stops waiting (like Esc).
    fn render_limit_wait(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let st = &self.model.read(cx).state;
        if st.paused_until.is_none() && st.queued == 0 {
            return None;
        }
        let (title, detail) = match st.paused_until {
            Some(at) => {
                let (title, unknown) = limit_facts(&st.items);
                let when = super::root::usage::short_when(at as f64, now_ms() as f64);
                (title, if unknown { format!("reset time unknown · tries again {when}") } else { format!("continues {when}") })
            }
            None => ("Sending queued messages", String::new()),
        };
        let queued = match st.queued {
            0 => String::new(),
            1 => "1 message queued".to_string(),
            n => format!("{n} messages queued"),
        };
        let info = [detail, queued].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        // Mockup `.inl`: the reason with when it resumes, and its actions as quiet links below.
        let link = |id: &'static str, label: &'static str, pri: bool| div().id(id).cursor_pointer().text_color(if pri { c.fg } else { c.muted }).hover(move |d| d.text_color(c.fg).underline()).child(label);
        let dot = || div().px(SP_5).text_color(c.subtle).child("·");
        let stop = link("cw-limit-stop", if st.paused_until.is_some() { "Stop waiting" } else { "Drop queue" }, true)
            .tooltip(tip(if st.paused_until.is_some() { "Stop waiting and drop the queued messages (Esc)" } else { "Drop the queued messages (Esc)" }))
            .on_click(cx.listener(|this, _, _, cx| this.send(Cmd::Interrupt, cx)));
        let switch = st.paused_until.is_some().then(|| link("cw-limit-model", "Switch model", false).on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Sheet::Model, cx))));
        let line = div().flex().items_center().gap(SP_4).text_size(T_MD).text_color(c.fg)
            .child(Icon::new(IconName::Clock).size(px(14.0)).text_color(c.warning))
            .child(div().flex_shrink_0().child(title))
            .child(div().min_w_0().truncate().text_size(T_XS).text_color(c.subtle).child(info));
        let esc = if st.paused_until.is_some() { "Esc stops waiting" } else { "Esc drops the queue" };
        let links = div().flex().items_center().pl(px(22.0)).text_size(T_SM).child(stop).when_some(switch, |d, s| d.child(dot()).child(s))
            .child(dot()).child(div().min_w_0().truncate().text_color(c.subtle).child(esc));
        Some(dock_inset(div().mb_2().px(SP_2).flex().flex_col().gap(SP_3).child(line).child(links), false).into_any_element())
    }

    fn render_approval(&mut self, a: &Approval, c: Colors, mono: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let (id, model) = (a.id.clone(), self.model.clone());
        let decide = |label: &'static str, key_hint: &'static str, decision: Decision, primary: bool, key: String, model: Entity<CodeModel>, id: String| {
            crate::ui::kit::btn(c, SharedString::from(key), if primary { crate::ui::kit::Look::Primary } else { crate::ui::kit::Look::Line }, crate::ui::kit::Size::Lg, true)
                .on_click(move |_, _, cx| {
                    let (id, decision) = (id.clone(), decision.clone());
                    model.update(cx, |m, cx| m.send(Cmd::Approve { id, decision }, cx));
                })
                .child(label)
                .child(div().text_size(T_XS).font_weight(FontWeight::NORMAL).opacity(0.55).child(key_hint))
        };
        let head = div().flex().items_center().gap_2().text_size(px(12.5)).text_color(c.warning).child(Icon::new(IconName::ShieldQuestionMark).size(px(15.0))).child(if a.questions.is_empty() { format!("{} wants to run", a.tool) } else { "WinferCode is asking".to_string() });
        let mut body = div().flex().flex_col().gap_2();
        let actions;
        if a.questions.is_empty() {
            body = body.child(div().rounded_lg().bg(c.app).border_1().border_color(c.edge).px_3().py_2().font_family(mono.clone()).text_size(T_SM).text_color(c.fg).whitespace_normal().child(a.title.clone()));
            if !a.detail.trim().is_empty() && a.detail != a.title {
                body = body.child(div().font_family(mono.clone()).text_size(px(11.5)).text_color(c.muted).max_h(px(140.0)).overflow_hidden().whitespace_normal().child(a.detail.clone()));
            }
            if let Some(d) = a.diff.as_deref().filter(|d| !d.trim().is_empty()) {
                let env = Env { c, mono: mono.clone(), scale: 1.0, compact: true, view: cx.entity().downgrade(), flipped: Rc::new(HashSet::new()), toggled: Rc::new(HashMap::new()), expand_thinking: false, expand_shell: false, images: self.images.clone(), wg_scrolls: self.wg_scrolls.clone(), now: 0, cwd: None, remote: None, born: Rc::new(HashMap::new()), width: 600.0, height: self.pane_size.height / px(1.0), refs: None, open: None, viewport: None, md: None, machines: Rc::default() };
                body = body.child(diff_block(&env, d, 400));
            }
            actions = div().flex().gap_2().child(decide("Allow", "Y", Decision::Allow, true, format!("allow-{id}"), model.clone(), id.clone())).child(decide("Always allow", "A", Decision::Always, false, format!("always-{id}"), model.clone(), id.clone())).child(decide("Deny", "N", Decision::Deny, false, format!("deny-{id}"), model.clone(), id.clone()));
        } else {
            let picks = self.picks.entry(a.id.clone()).or_insert_with(|| vec![Vec::new(); a.questions.len()]).clone();
            for (qi, q) in a.questions.iter().enumerate() {
                let mut options = div().flex().flex_wrap().gap_2();
                for (oi, o) in q.options.iter().enumerate() {
                    let on = picks.get(qi).is_some_and(|p| p.contains(&oi));
                    let (aid, multi) = (a.id.clone(), q.multi);
                    options = options.child(div().id(SharedString::from(format!("q-{}-{qi}-{oi}", a.id))).debug_selector(move || format!("cw-q-{qi}-{oi}")).flex().flex_col().gap_0p5().rounded_lg().border_1().px_3().py_1p5().cursor_pointer().text_size(px(12.5))
                        .when(on, |d| d.bg(alpha(c.accent, 0.14)).text_color(c.fg))
                        .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = this.picks.get_mut(&aid).and_then(|p| p.get_mut(qi)) {
                                if let Some(at) = p.iter().position(|x| *x == oi) {
                                    p.remove(at);
                                } else if multi {
                                    p.push(oi);
                                } else {
                                    *p = vec![oi];
                                }
                            }
                            cx.notify();
                        }))
                        .child(o.label.clone())
                        .when(!o.description.is_empty(), |d| d.child(div().min_w_0().whitespace_normal().text_size(T_XS).text_color(c.subtle).child(o.description.clone()))));
                }
                body = body.child(div().flex().flex_col().gap_1p5().child(div().text_size(px(10.5)).text_color(c.subtle).child(q.header.to_uppercase())).child(div().text_size(T_MD).text_color(c.fg).whitespace_normal().child(q.question.clone())).child(options));
            }
            let ready = a.questions.iter().enumerate().all(|(i, _)| picks.get(i).is_some_and(|p| !p.is_empty()));
            let (aid, qs) = (a.id.clone(), a.questions.clone());
            actions = div().flex().items_center().gap_3()
                .child(crate::ui::kit::btn(c, SharedString::from(format!("answer-{}", a.id)), crate::ui::kit::Look::Primary, crate::ui::kit::Size::Lg, ready).debug_selector(|| "cw-answer".to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !ready { return; }
                        let picks = this.picks.remove(&aid).unwrap_or_default();
                        let answers: Vec<String> = qs.iter().enumerate().map(|(i, q)| picks.get(i).map_or(String::new(), |p| p.iter().filter_map(|o| q.options.get(*o).map(|o| o.label.clone())).collect::<Vec<_>>().join(", "))).collect();
                        let id = aid.clone();
                        this.send(Cmd::Answer { id, answers }, cx);
                    }))
                    .child("Answer"))
                .child(div().text_size(T_XS).text_color(c.subtle).child("or type an answer below"));
        }
        // Keep the card compact: content scrolls within a height cap tied to the pane, actions stay pinned.
        let cap = (self.pane_size.height / px(1.0) * 0.4).clamp(120.0, 320.0);
        let scroll = div().id(SharedString::from(format!("appr-scroll-{}", a.id))).min_h_0().max_h(px(cap)).overflow_y_scroll().child(body);
        let card = div().debug_selector(|| "cw-approval".to_string()).w_full().flex().flex_col().gap_2().mb_2().p_3().min_w_0().rounded_xl().border_1().border_color(alpha(c.warning, 0.55)).bg(c.raised).shadow_md().child(head).child(scroll).child(actions);
        dock_inset(rise(card, SharedString::from(format!("appr-{}", a.id)), 0, 14.0), false).into_any_element()
    }

    /// The question that takes over the composer: the main chat's shown approval when it asks
    /// questions (a subagent's read-only chat keeps its card).
    pub(super) fn composer_ask(&self, cx: &App) -> Option<Approval> {
        if self.sub.is_some() {
            return None;
        }
        self.model.read(cx).state.shown_approval(None).filter(|a| !a.questions.is_empty()).cloned()
    }

    fn ask_step(&self, a: &Approval) -> usize {
        self.ask_steps.get(&a.id).copied().unwrap_or(0).min(a.questions.len().saturating_sub(1))
    }

    /// Keeps what is typed as the shown question's own answer, then shows question `to` with its own.
    fn ask_goto(&mut self, a: &Approval, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let n = a.questions.len();
        let cur = self.ask_step(a);
        let typed = self.draft(cx).trim().to_string();
        let other = self.ask_other.entry(a.id.clone()).or_insert_with(|| vec![String::new(); n]);
        if let Some(o) = other.get_mut(cur) {
            *o = typed;
        }
        let next = other.get(to).cloned().unwrap_or_default();
        self.ask_steps.insert(a.id.clone(), to.min(n.saturating_sub(1)));
        self.set_input(&next, window, cx);
        cx.notify();
    }

    /// Picks option `oi` of the shown question (toggles it on multi-select); a pick replaces a typed answer.
    fn ask_pick(&mut self, a: &Approval, oi: usize, window: &mut Window, cx: &mut Context<Self>) {
        let step = self.ask_step(a);
        let Some(q) = a.questions.get(step) else { return };
        if oi >= q.options.len() {
            return;
        }
        let picks = self.picks.entry(a.id.clone()).or_insert_with(|| vec![Vec::new(); a.questions.len()]);
        if let Some(p) = picks.get_mut(step) {
            if let Some(at) = p.iter().position(|x| *x == oi) {
                p.remove(at);
            } else if q.multi {
                p.push(oi);
            } else {
                *p = vec![oi];
            }
        }
        if let Some(o) = self.ask_other.get_mut(&a.id).and_then(|o| o.get_mut(step)) {
            o.clear();
        }
        self.set_input("", window, cx);
        cx.notify();
    }

    /// Next (or ✓ on the last question): keeps the typed answer, then moves on or sends them all.
    fn ask_advance(&mut self, a: &Approval, window: &mut Window, cx: &mut Context<Self>) {
        let step = self.ask_step(a);
        if step + 1 < a.questions.len() {
            self.ask_goto(a, step + 1, window, cx);
        } else {
            self.ask_goto(a, step, window, cx);
            self.ask_submit(a, window, cx);
        }
    }

    /// Skip: leaves the shown question unanswered and moves on.
    fn ask_skip(&mut self, a: &Approval, window: &mut Window, cx: &mut Context<Self>) {
        let step = self.ask_step(a);
        if let Some(p) = self.picks.get_mut(&a.id).and_then(|p| p.get_mut(step)) {
            p.clear();
        }
        self.set_input("", window, cx);
        self.ask_advance(a, window, cx);
    }

    /// The answers in order (a typed one wins over picks; "" for a skipped question).
    fn ask_answers(&self, a: &Approval) -> Vec<String> {
        let picks = self.picks.get(&a.id);
        let other = self.ask_other.get(&a.id);
        a.questions.iter().enumerate().map(|(i, q)| {
            match other.and_then(|o| o.get(i)).filter(|o| !o.trim().is_empty()) {
                Some(o) => o.trim().to_string(),
                None => picks.and_then(|p| p.get(i)).map_or(String::new(), |p| p.iter().filter_map(|o| q.options.get(*o).map(|o| ask_option_label(&o.label).0.to_string())).collect::<Vec<_>>().join(", ")),
            }
        }).collect()
    }

    /// Sends every answer and leaves one "✓ Answered N questions" line in the thread.
    fn ask_submit(&mut self, a: &Approval, window: &mut Window, cx: &mut Context<Self>) {
        let answers = self.ask_answers(a);
        let answered = answers.iter().filter(|x| !x.is_empty()).count();
        let summary = a.questions.iter().zip(&answers).filter(|(_, x)| !x.is_empty()).map(|(q, x)| if q.header.is_empty() { x.clone() } else { format!("{}: {x}", q.header) }).collect::<Vec<_>>().join(" · ");
        self.picks.remove(&a.id);
        self.ask_steps.remove(&a.id);
        self.ask_other.remove(&a.id);
        self.set_input("", window, cx);
        self.send(Cmd::Answer { id: a.id.clone(), answers }, cx);
        let line = if answered == 0 {
            format!("{ANSWERED_PREFIX}Skipped {}", plural(a.questions.len(), "question"))
        } else {
            format!("{ANSWERED_PREFIX}Answered {}\n{summary}", plural(answered, "question"))
        };
        self.model.update(cx, |m, cx| {
            m.state.notice(line);
            cx.notify();
        });
    }

    /// The composer takeover for questions (mockup "question UI v3"): the step's name, "2 of 3"
    /// dashes, ×; the question; compact option rows with number keys; the composer's own text field
    /// as "Or type your own answer…"; Back / Skip / Next or ✓.
    fn render_ask_panel(&mut self, a: &Approval, field: AnyElement, c: Colors, cx: &mut Context<Self>) -> Div {
        let n = a.questions.len();
        let step = self.ask_step(a);
        let q = a.questions[step].clone();
        let picks = self.picks.entry(a.id.clone()).or_insert_with(|| vec![Vec::new(); n]).get(step).cloned().unwrap_or_default();
        let typed = !self.draft(cx).trim().is_empty();
        let last = step + 1 == n;
        let mono = fonts::mono(cx);
        let mut segs = div().flex().items_center().gap(px(3.0)).ml(SP_2);
        for k in 0..n {
            let a2 = a.clone();
            segs = segs.child(div().id(("cw-q-seg", k)).w(px(14.0)).h(px(3.0)).rounded(px(2.0)).cursor_pointer()
                .bg(if k == step { c.fg } else if k < step { c.muted } else { c.border_strong })
                .tooltip(tip(a.questions[k].header.clone()))
                .on_click(cx.listener(move |this, _, window, cx| this.ask_goto(&a2, k, window, cx))));
        }
        let a_x = a.clone();
        // Same grid as the options below: a 16px mark column, then the labels 10px after it.
        let head = div().flex().items_center().gap(SP_5).text_size(T_SM)
            .child(div().w(px(16.0)).flex_shrink_0().flex().items_center().justify_center().child(Icon::new(IconName::MessageCircleQuestionMark).size(ROW_ICON).text_color(c.subtle)))
            .child(div().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(if q.header.is_empty() { "Question".to_string() } else { q.header.clone() }))
            .when(n > 1, |d| d.child(div().text_size(T_XS).text_color(c.subtle).child(format!("{} of {n}", step + 1))).child(segs))
            .child(div().flex_1())
            .child(super::kit::icon_button(c, "cw-q-dismiss", true).tooltip(tip("Dismiss: skip all questions")).on_click(cx.listener(move |this, _, window, cx| {
                for k in 0..a_x.questions.len() {
                    if let Some(p) = this.picks.get_mut(&a_x.id).and_then(|p| p.get_mut(k)) {
                        p.clear();
                    }
                }
                this.ask_other.remove(&a_x.id);
                this.set_input("", window, cx);
                this.ask_submit(&a_x, window, cx);
            })).child(Icon::new(IconName::X).size(px(14.0))));
        let question = div().ml(px(26.0)).text_size(T_MD).line_height(relative(1.45)).text_color(c.fg).whitespace_normal().child(q.question.clone())
            .when(q.multi, |d| d.child(div().text_size(T_XS).text_color(c.subtle).child("Pick any")));
        let mut opts = div().flex().flex_col().gap(px(4.0));
        for (oi, o) in q.options.iter().enumerate() {
            let sel = picks.contains(&oi) && !typed;
            let (label, recommended) = ask_option_label(&o.label);
            let a2 = a.clone();
            // v2: round number badge | title (+ "Recommended" pill, ✓ when picked) over a wrapping
            // description. Selected row: accent tint + soft ring; others dim, hover tint.
            let tint = c.accent.opacity(0.16);
            let ring = c.accent.opacity(0.4);
            let pill_bg = c.accent.opacity(0.2);
            opts = opts.child(div().id(("cw-q-opt", oi)).debug_selector(move || format!("cw-q-{step}-{oi}")).w_full().flex().items_start().gap(px(12.0)).px(px(12.0)).py(px(9.0)).rounded(px(10.0)).border_1().cursor_pointer().text_size(T_SM).min_w_0()
                .when(sel, move |d| d.bg(tint).border_color(ring).text_color(c.fg))
                .when(!sel, |d| d.border_color(gpui::transparent_black()).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                .on_click(cx.listener(move |this, _, window, cx| this.ask_pick(&a2, oi, window, cx)))
                .child(div().size(px(20.0)).mt(px(1.0)).flex_shrink_0().flex().items_center().justify_center().rounded_full().when(sel, |d| d.bg(c.accent)).when(!sel, |d| d.bg(c.hover)).font_family(mono.clone()).text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(if sel { c.on_accent } else { c.subtle }).child(if oi < 9 { format!("{}", oi + 1) } else { String::new() }))
                .when(q.multi, |d| d.child(div().size(px(14.0)).mt(px(4.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(4.0))
                    .when(sel, |d| d.bg(c.fg).child(Icon::new(IconName::Check).size(px(10.0)).text_color(c.app)))
                    .when(!sel, |d| d.border_1().border_color(c.border_strong))))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0))
                    .child(div().flex().items_center().gap(px(8.0)).min_h(px(22.0))
                        .child(div().line_height(px(20.0)).when(sel, |d| d.font_weight(FontWeight::SEMIBOLD)).child(label.to_string()))
                        .when(recommended, |d| d.child(div().px(px(7.0)).h(px(16.0)).flex().items_center().rounded(px(8.0)).bg(pill_bg).text_size(px(10.0)).font_weight(FontWeight::SEMIBOLD).text_color(if sel { c.fg } else { c.muted }).child("Recommended"))))
                    .when(!o.description.is_empty(), |d| d.child(div().min_w_0().line_height(px(17.0)).whitespace_normal().text_size(T_XS).text_color(if sel { c.muted } else { c.subtle }).child(o.description.clone()))))
                .when(sel && !q.multi, |d| d.child(Icon::new(IconName::Check).size(px(14.0)).mt(px(3.0)).text_color(c.accent))));
        }
        let kbd = |k: String| div().px(px(5.0)).py(px(1.0)).rounded(px(4.0)).bg(c.hover).text_size(px(10.0)).text_color(c.subtle).child(k);
        let (a_back, a_skip, a_next) = (a.clone(), a.clone(), a.clone());
        let foot = div().flex().items_center().gap(SP_3)
            .when(step > 0, |d| d.child(super::kit::button(c, "cw-q-back", super::kit::Look::Ghost).child(Icon::new(IconName::ArrowLeft).size(px(14.0))).child("Back")
                .on_click(cx.listener(move |this, _, window, cx| { let s = this.ask_step(&a_back); this.ask_goto(&a_back, s.saturating_sub(1), window, cx); }))))
            .child(div().flex_1())
            .when(!q.options.is_empty(), |d| d.child(div().flex().items_center().gap(SP_1).mr(SP_2).text_size(T_XS).text_color(c.subtle)
                .child(kbd("1".into())).when(q.options.len() > 1, |d| d.child("–").child(kbd(q.options.len().min(9).to_string()))).child(div().ml(SP_1).child("pick"))))
            .child(super::kit::button(c, "cw-q-skip", super::kit::Look::Ghost).child("Skip").on_click(cx.listener(move |this, _, window, cx| this.ask_skip(&a_skip, window, cx))))
            .child(div().id("cw-q-next").debug_selector(|| "cw-answer".to_string()).size(px(28.0)).flex_shrink_0().flex().items_center().justify_center().rounded_full().bg(c.accent).text_color(c.on_accent).cursor_pointer().hover(|d| d.opacity(0.9))
                .tooltip(tip(if last { "Submit · ↵" } else { "Next · ↵" }))
                .on_click(cx.listener(move |this, _, window, cx| this.ask_advance(&a_next, window, cx)))
                .child(Icon::new(if last { IconName::Check } else { IconName::ArrowUp }).size(px(14.0))));
        div().debug_selector(|| "cw-ask".to_string()).flex().flex_col().gap(SP_5).pt(SP_6).pb(SP_4).pl(px(14.0)).pr(SP_4)
            .child(head)
            .child(question)
            .when(!q.options.is_empty(), |d| d.child(opts))
            .child(div().border_t_1().border_color(c.border).mt(px(2.0)).child(field))
            .child(foot)
    }

    fn render_popup(&mut self, text: &str, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rows = self.popup_rows(text, cx);
        if rows.is_empty() {
            return None;
        }
        let selected = self.popup.min(rows.len() - 1);
        let mut list = div()
            .id("cw-popup-list")
            .flex()
            .flex_col()
            .max_h(px(236.0))
            .overflow_y_scroll()
            .track_scroll(&self.popup_scroll)
            .p_1();
        for (i, (label, hint, insert, online)) in rows.into_iter().enumerate() {
            list = list.child(
                div()
                    .id(("cw-pop", i))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2p5()
                    .h(px(28.0))
                    .flex_shrink_0()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .when(i == selected, |d| d.bg(alpha(c.accent, 0.14)))
                    .hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_input(&insert, window, cx);
                        this.focus_composer(window, cx);
                    }))
                    // A paired machine: green when online, red when offline.
                    .when_some(online, |d, up| d.child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(if up { c.success } else { c.danger })))
                    .child(
                        div()
                            .font_family(fonts::mono(cx))
                            .text_color(if i == selected { c.accent } else { c.fg })
                            .when(hint.is_empty(), |d| d.flex_1().min_w_0().truncate())
                            .child(label),
                    )
                    .when(!hint.is_empty(), |d| {
                        d.child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(c.subtle).child(hint))
                    }),
            );
        }
        Some(dock_inset(rise(div().mb_2().rounded_xl().border_1().border_color(c.edge).bg(c.raised).shadow_md().overflow_hidden().child(list), "cw-popup", 0, 6.0), false).into_any_element())
    }

    /// While dictating, in the composer instead of the text (mockup `.crec`): a pulsing red dot, a
    /// live wave, the time, and how to finish.
    fn render_dictation(&self, c: Colors, cx: &App) -> Option<AnyElement> {
        let d = self.dictation.as_ref()?;
        let dot = div().size(px(8.0)).flex_shrink_0().rounded_full().bg(c.danger)
            .with_animation("cw-dictate-dot", Animation::new(Duration::from_millis(1000)).repeat(), |d, t| d.opacity(0.3 + 0.7 * breathe(t)));
        let wave = div().flex().items_center().gap(px(2.0)).h(px(22.0)).min_w_0().overflow_hidden().children((0..40usize).map(|i| {
            let base = 6.0 + (i as f32 * 1.7).sin().abs() * 16.0;
            let phase = (i % 7) as f32 / 7.0;
            div().w(px(2.0)).h(px(base)).flex_shrink_0().rounded(px(1.0)).bg(c.muted)
                .with_animation(("cw-dictate-wave", i), Animation::new(Duration::from_millis(900)).repeat(), move |d, t| {
                    let k = 0.3 + 0.7 * breathe((t + phase).fract());
                    d.h(px((base * k).max(2.0)))
                })
        }));
        let row = div().h(px(32.0)).flex().items_center().gap(SP_5).px(SP_3).mb(SP_4)
            .child(dot)
            .child(if d.stopping { div().text_size(T_SM).text_color(c.muted).child("Finishing…").into_any_element() } else { wave.into_any_element() })
            .child(div().flex_shrink_0().font_family(fonts::mono(cx)).text_size(T_SM).text_color(c.fg).child(elapsed(now_ms().saturating_sub(d.started))))
            .child(div().flex_1())
            .when(!d.stopping, |r| r.child(div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child("Release to insert")));
        Some(row.into_any_element())
    }

    /// Spinner row above the composer while a turn runs: elapsed time, token in/out, cached %, tok/s.
    fn render_status(&self, c: Colors, cx: &App) -> Option<AnyElement> {
        let (_, _, _, _, _, _, show_rate, ..) = self.prefs(cx);
        let st = &self.model.read(cx).state;
        // Voice mode has the strip, and Esc ends it rather than the turn.
        // A compaction between turns has its own row, which this one coming and going would move.
        if !st.busy || st.only_compacting() || self.voice.is_some() {
            return None;
        }
        let lay = composer_layout(self.pane_size.width / px(1.0), self.pane_size.height / px(1.0));
        // Within a turn it has the time too, and nothing else counts up meanwhile.
        if st.compacting() {
            let row = div().h(px(24.0)).flex().items_center().justify_end().px(px(if lay.tight_x { 8.0 } else { 12.0 })).font_family(fonts::mono(cx)).text_size(T_XS).text_color(c.subtle)
                .child(if lay.tight_x { "esc" } else { "esc to interrupt" });
            return Some(dock_inset(rise(row, "cw-status", 0, 4.0), lay.compact_v || lay.tight_x).into_any_element());
        }
        let mono = fonts::mono(cx);
        let secs = st.turn_started.map(|s| elapsed(now_ms().saturating_sub(s)));
        let turn_in = st.turn_input();
        let turn_cached = st.turn_cached();
        let turn_out = st.turn_output();
        let rate = st.tokens_per_second();
        let cache_pct = if turn_in > 0 && turn_cached > 0 { Some((((turn_cached as f64 / turn_in as f64) * 100.0).round() as u64).min(100)) } else { None };
        // "Working" itself trails the transcript; this row starts with the elapsed time.
        let pad_x = if lay.tight_x { px(8.0) } else { px(12.0) };
        let row = div().h(px(24.0)).flex().items_center().gap_1p5().px(pad_x).font_family(mono.clone()).text_size(T_XS).text_color(c.subtle)
            .when_some(secs.clone(), |d, s| d.child(div().font_family(mono.clone()).child(s)))
            .when(turn_in > 0, |d| {
                let in_label = if let (Some(pct), false) = (cache_pct, lay.tight_x) {
                    format!("↑ {} in ({pct}% cached)", tokens(turn_in))
                } else {
                    format!("↑ {} in", tokens(turn_in))
                };
                d.when(secs.is_some(), |d| d.child("·")).child(div().font_family(mono.clone()).child(in_label))
            })
            .when(secs.is_some() || turn_in > 0, |d| d.child("·"))
            .child(div().font_family(mono.clone()).child(format!("↓ {} out", tokens(turn_out))))
            .when(show_rate, |d| d.when_some(rate, |d, r| d.child("·").child(div().font_family(mono.clone()).text_color(c.muted).child(format!("{r:.0} tok/s")))))
            .child(div().flex_1())
            .child(div().flex_shrink_0().text_color(c.subtle).child(if lay.tight_x { "esc" } else { "esc to interrupt" }));
        Some(dock_inset(rise(row, "cw-status", 0, 4.0), lay.compact_v || lay.tight_x).into_any_element())
    }

    fn render_composer(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let (_, _, _, _, show_cost, show_context, show_rate, ..) = self.prefs(cx);
        let m = self.model.read(cx);
        let st = &m.state;
        let busy = st.busy;
        let attachments = m.attachments.clone();
        let uploading = m.uploading.map(|(sent, total)| {
            let machine = m.remote_peer.as_deref().and_then(crate::connect::peer_name).unwrap_or_else(|| "the other machine".into());
            (machine, if total > 0 { (sent as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 })
        });
        let animate_send = self.app.read(cx).rest.get("codeWeb").and_then(|v| v["sendAnimation"].as_bool()).unwrap_or(true);
        // Fast mode: the model's fast twin, on the backends that list one (Codex, Cursor, Anthropic API).
        // Codex lists a twin only for models with a fast tier; the button still shows on every Codex
        // model (dimmed when unlisted), since Codex maps any `-fast` model to its fast service tier.
        // Always show the toggle when already on a `-fast` model so it can be turned off before the list arrives.
        let fast = crate::code::names::fast_spec(&st.model, &st.models)
            .map(|twin| (twin, true))
            .or_else(|| crate::code::names::is_fast(&st.model).then(|| (st.model.clone(), true)))
            .or_else(|| crate::code::names::fast_twin(&st.model).map(|t| (t, false)))
            .map(|(twin, listed)| {
                let on = crate::code::names::is_fast(&st.model);
                (on, listed, if on { crate::code::names::base_spec(&st.model) } else { twin })
            });
        // Until the chat says what it runs as, none of the defaults are shown as if they were it.
        let unknown = st.loading();
        let model_label = if unknown { "Loading…".to_string() } else if st.model.is_empty() { "model".to_string() } else { model_name(&st.model, st.actual_model.as_deref()) };
        // Right after a compaction the meter runs down with the count in its row.
        let drained = super::compaction::draining(&st.items, now_ms());
        let (mode, branch, cost, pct, window_tokens, context, total_in, total_cached, total_out) = (
            st.mode,
            st.branch.clone(),
            st.usage.cost,
            drained.map_or_else(|| st.context_fraction(), |n| (n as f32 / st.usage.window.max(1) as f32).clamp(0.0, 1.0)),
            st.usage.window,
            drained.unwrap_or(st.usage.context),
            st.usage.input,
            st.usage.cached,
            st.usage.output,
        );
        // The context meter only means something once the session has started (the agent reported usage).
        let show_context = show_context && context > 0;
        let done_rate = (!busy).then_some(st.last_rate).flatten();
        let has_done_metrics = !busy && (total_in > 0 || total_out > 0);
        let draft_empty = self.draft(cx).trim().is_empty();
        let stop = busy && draft_empty;
        let can_send = !draft_empty || !attachments.is_empty();
        let v = cx.entity();
        let open = |sheet: Sheet| { let v = v.clone(); move |_: &ClickEvent, _: &mut Window, cx: &mut App| { let _ = v.update(cx, |this, cx| this.set_sheet(Some(sheet), cx)); } };
        let model_backend = crate::code::names::backend_of(&st.model).map(|b| b.0);
        let ultra_supported = crate::code::names::supports_ultracode(&st.model);
        let ultra_on = st.ultracode && ultra_supported;
        let ultra_ignite_seq = ultra_on.then(|| self.ultra_igniting()).flatten();
        let ultra_cool_seq = (!ultra_on && ultra_supported).then(|| self.ultra_cooling()).flatten();
        let effort_id = if st.effort.is_empty() { "default".to_string() } else { st.effort.clone() };
        let open_sheet = st.sheet;
        let model_pop = (open_sheet == Some(Sheet::Model)).then(|| self.model_popover(c, cx));
        let effort_pop = (open_sheet == Some(Sheet::Effort)).then(|| self.effort_popover(c, cx));
        let mode_pop = (open_sheet == Some(Sheet::Mode)).then(|| self.mode_popover(c, cx));
        let mode_color = if matches!(mode, Mode::Autopilot | Mode::AutopilotPlan) { c.warning } else { c.fg };

        let lay = composer_layout(self.pane_size.width / px(1.0), self.pane_size.height / px(1.0));
        let pill_h = if lay.ultra_v { 22.0 } else if lay.compact_v { 24.0 } else { 26.0 };
        let send_sz = if lay.ultra_v { 24.0 } else if lay.compact_v { 26.0 } else { 28.0 };
        let attach_sz = if lay.ultra_v { 22.0 } else { 24.0 };
        // Mockup `.btn.i.sm`: a 24px "+" (attach), muted until hovered.
        let attach_btn = div().id("cw-attach").size(px(attach_sz)).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).cursor_pointer().text_color(c.muted).hover(move |d| d.bg(c.active).text_color(c.fg)).tooltip(tip("Attach files or images")).on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))).child(Icon::new(IconName::Plus).size(px(if lay.ultra_v { 13.0 } else { 14.0 })));
        // Icon only (the decision): the mode's name is in the tooltip.
        let mode_btn = div().relative().flex_shrink_0().when(unknown, |d| d.opacity(0.4)).children(mode_pop).child(
            pill(c, "cw-mode", Some(super::code_pickers::mode_glyph(mode_color, mode, 14.0)), None, pill_h)
                .text_color(mode_color)
                .tooltip(tip(if unknown { "Loading the chat…".to_string() } else { format!("Mode: {} · Shift+Tab to cycle", mode.label()) }))
                .when(open_sheet == Some(Sheet::Mode), |d| d.bg(c.active).text_color(c.fg))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Sheet::Mode, cx))),
        );
        // Mockup: "Sonnet 5.5 · High" in one chip; the effort is picked in the model picker's Effort column.
        let effort_short = super::code_pickers::effort_label(&effort_id);
        let model_tip = if unknown { "Loading the chat…".to_string() } else { format!("Model: {model_label} · Effort: {effort_short}{}", if ultra_on { " · Ultracode on" } else { "" }) };
        let ultra_tint = if c.light { theme::hex(theme::brand::FX_PURPLE) } else { theme::hex(theme::brand::FX_MAUVE) };
        // /effort opens its list from the model chip, which now shows the effort.
        let model_btn = div().relative().min_w_0().children(model_pop).children(effort_pop).child(
            pill(c, "cw-model", model_backend.map(|b| super::code_pickers::mark(c, b, 14.0, 1.0)), None, pill_h)
                .gap(SP_3)
                .px(px(9.0))
                .max_w(px(if lay.show_labels { 240.0 } else { 150.0 }))
                .when(lay.show_model_label, |d| d.child(div().min_w_0().truncate().line_height(px(14.0)).pt(px(1.0)).child(model_label.clone())))
                .when(ultra_on, |d| d.child(Icon::new(IconName::Sparkles).size(px(12.0)).flex_shrink_0().text_color(ultra_tint)))
                .when(lay.show_labels && !unknown && effort_id != "default", |d| d.child(div().flex_shrink_0().line_height(px(14.0)).pt(px(1.0)).text_color(c.subtle).child(format!("· {effort_short}"))))
                .tooltip(tip(model_tip))
                .when(open_sheet == Some(Sheet::Model), |d| d.bg(c.active).text_color(c.fg))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Sheet::Model, cx))),
        );
        let fast_speed = if model_backend == Some("local") { "up to 2.5x speed" } else { "about 2x speed" };
        let fast_btn = fast.map(|(on, listed, target)| {
            pill(c, "cw-fast", Some(Icon::new(IconName::Zap).size(px(13.0)).text_color(if on { c.warning } else { c.subtle }).into_any_element()), lay.show_labels.then(|| SharedString::from("Fast")), pill_h)
                .flex_shrink_0()
                .when(on, |d| d.text_color(c.warning).bg(alpha(c.warning, 0.12)))
                .when(!on && !listed, |d| d.opacity(0.6))
                .tooltip(tip(if on { format!("Fast mode is on: {fast_speed}, higher usage. Click to turn off") } else if listed { format!("Turn on fast mode: {fast_speed}, higher usage") } else { "Try fast mode. Codex doesn't list a fast tier for this model, so it may not apply".to_string() }))
                .on_click(cx.listener(move |this, _, window, cx| this.pick_model(&target, window, cx)))
        });
        // Voice mode owns the microphone.
        let voice_up = cx.try_global::<super::root::voice_strip::VoiceOn>().is_some_and(|v| v.0);
        let mic_btn = crate::dictation::supported().then(|| {
            let on = self.dictation.as_ref().is_some_and(|d| !d.stopping);
            let mic_sz = attach_sz;
            let button = div().id("cw-mic").size(px(mic_sz)).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM)
                .child(Icon::new(IconName::Mic).size(px(if lay.ultra_v { 13.0 } else { 14.0 })));
            if voice_up {
                return button.text_color(c.muted).opacity(0.35).tooltip(tip("Dictation is off while voice mode is on"));
            }
            button.cursor_pointer()
                .when(!on, |d| d.text_color(c.muted).hover(move |d| d.bg(c.active).text_color(c.fg)))
                .when(on, |d| d.text_color(c.danger).bg(alpha(c.danger, 0.16)))
                .tooltip(tip(if on { "Listening · release to insert" } else { "Hold to dictate" }))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.start_dictation(window, cx);
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.stop_dictation(cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.stop_dictation(cx)))
        });
        let send_btn = nebula_send(c, stop, can_send, animate_send, if stop { IconName::Square } else { IconName::ArrowUp }, send_sz)
            .tooltip(tip(if stop { "Interrupt (Esc)" } else if busy { "Steer the running turn (Enter)" } else { "Send (Enter)" }))
            .on_click(cx.listener(move |this, _, window, cx| if stop { this.send(Cmd::Interrupt, cx) } else { this.enter(window, cx) }));

        // Mockup `.composer`: a raised card with a `--line-2` edge and 12px corners, no drop shadow
        // (Ultracode keeps its soft violet glow).
        let composer_inner_r = R_LG - px(1.0);
        let mut card = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .debug_selector(|| "cw-composer-card".to_string())
            .bg(c.raised)
            .border_color(if ultra_on { alpha(theme::hex(theme::brand::FX_VIOLET), if c.light { 0.30 } else { 0.34 }) } else { c.border_strong })
            .when(ultra_on, |d| d.shadow(vec![gpui::BoxShadow { color: alpha(theme::hex(theme::brand::FX_VIOLET), if c.light { 0.12 } else { 0.20 }), offset: gpui::point(px(0.0), px(0.0)), blur_radius: px(20.0), spread_radius: px(-2.0), inset: false }]))
            .when(ultra_on || ultra_cool_seq.is_some(), |d| {
                d.child(super::code_pickers::ultracode_composer_aurora(
                    c.light,
                    composer_inner_r,
                    ultra_ignite_seq,
                    ultra_cool_seq,
                ))
            })
            .when_some(ultra_ignite_seq, |d, seq| d.child(super::code_pickers::ultracode_composer_ignite(seq, c.light, composer_inner_r)))
            .drag_over::<ExternalPaths>(move |d, _, _, _| d.border_color(c.accent).bg(alpha(c.accent, 0.08)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.attach_paths(paths.paths().to_vec(), cx);
                this.focus_composer(window, cx);
                cx.stop_propagation();
            }));
        card = card.border_1().rounded(R_LG);
        if let Some((strip, keys)) = &self.voice {
            let view = cx.weak_entity();
            let on: super::root::voice_strip::OnAction = Rc::new(move |action, _, cx| {
                let _ = view.update(cx, |_, cx| cx.emit(VoiceAction(action)));
            });
            card = card.child(super::root::voice_strip::render_strip(c, strip, keys.clone(), on));
        }
        if let Some((machine, done)) = uploading {
            // The last message's files on their way to the machine the chat runs on.
            card = card.child(
                div().w_full().px_3().pt_2().flex().flex_col().gap_1().debug_selector(|| "cw-uploading".to_string())
                    .child(div().text_xs().text_color(c.muted).child(format!("Sending files to {machine}… {}%", (done * 100.0).round() as u32)))
                    .child(div().h(px(3.0)).w_full().rounded_full().bg(c.hover).child(div().h_full().rounded_full().bg(c.accent).w(relative(done)))),
            );
        }
        if !attachments.is_empty() {
            // Mockup `.att`: one 40px chip per attachment, a 32px thumbnail or file glyph, the name over a
            // short detail, and a round ×. Images open their preview on click.
            let chip_max = if lay.tight_x { 180.0 } else { 240.0 };
            let mut chips = div().w_full().min_w_0().flex().flex_wrap().items_center().gap(SP_3).px(SP_4).pt(SP_5).debug_selector(|| "cw-attachments".to_string());
            for (i, a) in attachments.iter().enumerate() {
                let decoded = if a.mime.starts_with("image/") && !a.data.is_empty() {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    a.mime.hash(&mut h);
                    a.data.hash(&mut h);
                    let key = format!("att-{:x}", h.finish());
                    let mut cache = self.images.borrow_mut();
                    cache
                        .entry(key)
                        .or_insert_with(|| {
                            let url = format!("data:{};base64,{}", a.mime, a.data);
                            data_image(&url).into_iter().collect()
                        })
                        .first()
                        .cloned()
                } else {
                    None
                };
                let detail = match a.path.as_deref().and_then(|p| std::path::Path::new(p).parent()).and_then(|d| d.file_name()) {
                    Some(dir) => format!("…/{}", dir.to_string_lossy()),
                    None if a.mime.starts_with("image/") => "Image".to_string(),
                    None => a.mime.rsplit('/').next().unwrap_or("File").to_uppercase(),
                };
                let lead: AnyElement = match decoded.clone() {
                    Some(image) => div().size(px(32.0)).flex_shrink_0().rounded(R_SM).overflow_hidden().bg(c.active).child(gpui_kit::img(image).size(px(32.0)).object_fit(ObjectFit::Cover)).into_any_element(),
                    None => div().size(px(32.0)).flex_shrink_0().rounded(R_SM).bg(c.active).flex().items_center().justify_center().text_color(c.muted)
                        .child(Icon::new(if a.mime.starts_with("image/") { IconName::Image } else { IconName::FileText }).size(px(14.0))).into_any_element(),
                };
                let tip_text = a.path.clone().unwrap_or_else(|| a.name.clone());
                chips = chips.child(
                    div()
                        .id(("cw-att", i))
                        .h(px(40.0))
                        .max_w(px(chip_max))
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(SP_4)
                        .pl(SP_2)
                        .pr(SP_3)
                        .rounded(R_MD)
                        .bg(c.app)
                        .border_1()
                        .border_color(c.border)
                        .tooltip(tip(tip_text))
                        .when_some(decoded, |d, full| {
                            d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.show_preview(full.clone(), cx)))
                        })
                        .child(lead)
                        .child(div().min_w_0().flex_1().flex().flex_col()
                            .child(div().min_w_0().truncate().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(a.name.clone()))
                            .child(div().min_w_0().truncate().text_size(T_XS).text_color(c.muted).child(detail)))
                        .child(
                            div()
                                .id(("cw-att-x", i))
                                .size(px(18.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .text_color(c.subtle)
                                .cursor_pointer()
                                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                                .tooltip(tip("Remove"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.model.update(cx, |m, _| {
                                        if i < m.attachments.len() {
                                            m.attachments.remove(i);
                                        }
                                    });
                                    cx.notify();
                                }))
                                .child(Icon::new(IconName::X).size(px(11.0))),
                        ),
                );
            }
            card = card.child(chips);
        }
        let view_for_paste = cx.entity();
        // Composer text follows the web UI text scale (Settings → winfer code), like the transcript.
        let scale = self.prefs(cx).0;
        // Textarea sizes its own text from `Size` (Size::Size(s) renders at s * 0.875), so the parent's text size is ignored.
        // Cap the rows to what the pane fits instead of clipping a taller textarea: a clipped third row
        // can't be scrolled to (the textarea itself isn't overflowing).
        let rows = if lay.ultra_v { 1 } else if lay.compact_v { 2 } else { 3 };
        if rows != self.composer_rows {
            self.composer_rows = rows;
            self.input.update(cx, |s, cx| s.set_auto_grow(1, rows, cx));
        }
        let composer_input = Textarea::new(&self.input).with_size(KitSize::Size(px(13.5 * scale / 0.875))).appearance(false).on_paste(move |item, _, cx| {
            view_for_paste.update(cx, |this, cx| this.paste_clipboard_item(item, cx))
        });
        if let Some(a) = self.composer_ask(cx) {
            // The question takes the composer over: its panel with the text field inside, a warm ring.
            let field = div().pt(SP_3).child(composer_input).into_any_element();
            let panel = self.render_ask_panel(&a, field, c, cx);
            let card = card.border_color(c.border_strong).shadow(vec![gpui::BoxShadow { color: alpha(c.warning, 0.08), offset: gpui::point(px(0.0), px(0.0)), blur_radius: px(0.0), spread_radius: px(3.0), inset: false }]).child(panel);
            let tight = lay.compact_v || lay.tight_x;
            return dock_inset(div().pt(px(4.0)).pb(if tight { px(6.0) } else { px(8.0) }).child(card), tight).flex_shrink_0().into_any_element();
        }
        if lay.single_row && attachments.is_empty() {
            // Very short pane with horizontal room: input and compact icon controls share one row.
            card = card.child(
                div().flex().items_end().gap_0p5().px_1p5().py_1()
                    .child(attach_btn)
                    .child(div().flex_1().min_w_0().max_h(px(46.0)).overflow_hidden().px_1().child(composer_input))
                    .child(mode_btn)
                    .child(model_btn)
                    .children(fast_btn)
                    .children(mic_btn)
                    .child(send_btn),
            );
        } else {
            // Line the text up with the paperclip glyph below: toolbar inset (6) + the icon's inset in
            // its button, minus the textarea's own 10px left padding, plus a little breathing room.
            const EXTRA: f32 = 3.0;
            let clip_sz = if lay.ultra_v { 13.0 } else { 15.0 };
            let input_pl = px((6.0 + (attach_sz - clip_sz) / 2.0 - 10.0f32).max(0.0) + EXTRA);
            // The textarea's own 8px plus the line's leading already roughly matches the left
            // inset, so the top gets the same extra room plus 5px to look even.
            let input_wrap = div().pl(input_pl).pt(px(EXTRA + 5.0));
            let input_wrap = if lay.ultra_v {
                input_wrap.pr_2p5().pb_0p5()
            } else if lay.compact_v {
                input_wrap.pr_2p5().pb_0p5()
            } else {
                input_wrap.pr_3().pb_1()
            };
            // Dictating takes the text's place (the draft comes back when it ends).
            card = match self.render_dictation(c, cx) {
                Some(rec) => card.child(div().pt(SP_5).px(SP_2).child(rec)),
                None => card.child(input_wrap.child(composer_input)),
            };
            let bar_h = if lay.ultra_v { 28.0 } else if lay.compact_v { 31.0 } else { 36.0 };
            let send_pb = if lay.ultra_v { 3.5 } else if lay.compact_v { 4.0 } else { 5.0 };
            let controls_pb = if lay.compact_v { 3.0 } else { 4.0 };
            let controls = div().flex_1().min_w_0().flex().items_center().gap_0p5().pb(px(controls_pb))
                .child(attach_btn)
                .child(mode_btn)
                .child(model_btn)
                .children(fast_btn)
                .when(lay.show_branch, |d| d.when_some(branch, |d, b| d.child(div().id("cw-branch").h(px(pill_h)).max_w(px(160.0)).flex().items_center().gap_1p5().px_2().rounded_lg().text_size(T_SM).text_color(c.subtle)
                    .tooltip(tip(format!("Branch {b}")))
                    .child(Icon::new(IconName::GitBranch).size(px(13.0)).flex_shrink_0())
                    .child(div().min_w_0().truncate().child(b)))))
                .child(div().flex_1())
                .when(lay.show_usage && ((show_cost && lay.show_cost && cost.is_some()) || show_context || has_done_metrics), |d| {
                    let mono = fonts::mono(cx);
                    let mut tip_parts = vec![format!("Context: {} / {} tokens", tokens(context), tokens(window_tokens))];
                    if has_done_metrics {
                        let cached_s = if total_cached > 0 { format!(" ({} cached)", tokens(total_cached)) } else { String::new() };
                        tip_parts.push(format!("Session: ↑ {} in{cached_s} · ↓ {} out", tokens(total_in), tokens(total_out)));
                    }
                    if let Some(r) = done_rate {
                        tip_parts.push(format!("Speed: {r:.0} tok/s"));
                    }
                    let usage_tip = tip_parts.join("\n");
                    d.child(
                        div().id("cw-usage").h(px(pill_h)).flex_shrink_0().flex().items_center().gap_1p5().px(px(if lay.show_labels { 8.0 } else { 5.0 })).mr_0p5().rounded_lg().cursor_pointer().text_size(T_XS).text_color(c.subtle).hover(move |d| d.bg(c.hover))
                            .tooltip(tip(usage_tip))
                            .on_click(open(Sheet::Usage))
                            .when(has_done_metrics && lay.show_token_metrics, |d| {
                                d.child(div().font_family(mono.clone()).text_size(px(10.5)).child(format!("↑{} ↓{}", tokens(total_in), tokens(total_out))))
                            })
                            .when(!busy && show_rate && lay.show_rate_inline, |d| {
                                d.when_some(done_rate, |d, r| d.child(div().font_family(mono.clone()).text_size(px(10.5)).child(format!("{r:.0} t/s"))))
                            })
                            .when(show_cost && lay.show_cost, |d| d.when_some(cost, |d, cost| d.child(format!("${cost:.2}"))))
                            .when(show_context, |d| d.child(super::root::pane_header::context_ring(
                                pct as f64,
                                if pct > 0.85 { c.danger } else if pct > 0.65 { c.warning } else { c.accent },
                                if pct > 0.65 { if pct > 0.85 { c.danger } else { c.warning } } else { c.fg },
                                22.0, mono.clone(), c,
                            ))),
                    )
                });
            let toolbar = div().flex().items_end().gap_0p5().px_1p5().h(px(bar_h))
                .child(controls)
                .when_some(mic_btn, |d, mic| d.child(div().flex_shrink_0().pb(px(controls_pb)).child(mic)))
                .child(div().flex_shrink_0().pb(px(send_pb)).child(send_btn));
            card = card.child(toolbar);
        }
        let tight = lay.compact_v || lay.tight_x;
        let edge = if tight { px(6.0) } else { px(8.0) };
        dock_inset(div().pt(if lay.compact_v { px(2.0) } else { px(4.0) }).pb(edge).child(card), tight).flex_shrink_0().into_any_element()
    }
}

impl Render for CodeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A question in the composer turns its text field into "Or type your own answer…".
        match (self.composer_ask(cx).is_some(), self.ask_prev_hint.is_some()) {
            (true, false) => {
                self.ask_prev_hint = Some(self.hint.clone());
                self.set_placeholder("Or type your own answer…", window, cx);
            }
            (false, true) => match self.ask_prev_hint.take().flatten() {
                Some(h) => self.set_placeholder(&h, window, cx),
                None => self.reset_placeholder(window, cx),
            },
            _ => {}
        }
        let theme_id = self.app.read(cx).theme.clone();
        let c = theme::colors(&theme_id);
        let mono = fonts::mono(cx);
        let (scale, compact, expand_thinking, expand_shell, _, _, _, show_plan, _) = self.prefs(cx);
        let now = now_ms();
        // Text typed from outside (send_to_pane, broadcast, or a sibling CodeView on the same model)
        // shows up in the composer without disturbing the view that initiated the edit.
        let (rev, draft, source) = { let m = self.model.read(cx); (m.draft_rev, m.draft.clone(), m.draft_source) };
        if rev != self.seen_rev {
            self.seen_rev = rev;
            if source != Some(cx.entity_id()) {
                self.set_input(&draft, window, cx);
            }
        }
        if self.sub.as_ref().is_some_and(|id| { let st = &self.model.read(cx).state; !st.subs.contains_key(id) && !st.tasks.iter().any(|t| t.ev.id == *id) }) {
            self.open_sub(None, window, cx);
        }
        if let Some(card) = self.sub_threads.clone() {
            self.model.update(cx, |m, _| m.state.place_panes(card.rows.iter().map(|r| r.pane_id.as_str())));
        }
        let shown_sub = self.sub.clone();
        let (items, approvals, busy, exited, sheet, cards) = {
            let st = &self.model.read(cx).state;
            let (items, busy, cards) = match &shown_sub {
                Some(id) => (st.sub_transcript(id), st.tasks.iter().any(|t| t.ev.id == *id && t.running()), super::root::thread_view::nested_cards(st, id, now)),
                None => (st.items.clone(), st.busy && !st.only_compacting(), super::root::thread_view::turn_cards(st, self.sub_threads.as_deref(), now)),
            };
            (items, st.approvals.clone(), busy, st.exited.clone(), st.sheet, cards)
        };
        if !self.picks.is_empty() {
            self.picks.retain(|id, _| approvals.iter().any(|a| a.id == *id));
            self.ask_steps.retain(|id, _| approvals.iter().any(|a| a.id == *id));
            self.ask_other.retain(|id, _| approvals.iter().any(|a| a.id == *id));
        }
        if self.live(cx) {
            self.tick(cx);
        }
        self.ensure_picker(window, cx);
        let modal_open = self.has_blocking_modal(cx);
        if modal_open {
            if self.input.read(cx).focus_handle(cx).is_focused(window) {
                self.restore_composer_focus = true;
                self.focus.focus(window, cx);
            }
        } else if std::mem::take(&mut self.restore_composer_focus) && self.focus.is_focused(window) {
            self.focus_composer(window, cx);
        }
        let compact_tools = self.compact_tools(cx);
        let view_width = ViewWidth::from_settings(&self.app.read(cx).rest);
        let items = if shown_sub.is_none() {
            let st = &self.model.read(cx).state;
            without_limit_repeats(items, st.paused_until.is_some(), st.queued > 0)
        } else {
            items
        };
        // Rows index into this list, so the transcript draws from it too, not from the model's.
        let items = Rc::new(if self.prefs(cx).8 { items } else { items.into_iter().filter(|i| !matches!(i, Item::Notice { text, error: false, .. } if crate::code::bg_note::parse(text).is_some())).collect() });
        let home = shown_sub.is_none() && crate::voice::home_pane(&self.model.read(cx).pane_id).is_some();
        let st = &self.model.read(cx).state;
        let turn_times = match &shown_sub {
            Some(id) => st.sub_turn_times(id),
            None => st.turn_times.clone(),
        };
        let pane_id = self.model.read(cx).pane_id.clone();
        let setup = shown_sub.is_none().then(|| self.app.read(cx).pane_setups.get(&pane_id).filter(|s| s.should_display()).cloned()).flatten();
        self.sync_list(&items, busy, compact_tools, now, home, &turn_times, cards, setup.as_ref());
        // A newly sent message resumes following the bottom, even when scrolled up.
        let last_user = items.iter().rev().find(|i| matches!(i, Item::User { .. })).map(|i| i.key().to_string());
        if last_user != self.last_user {
            if last_user.is_some() {
                self.list.scroll_to_end();
                self.step_pin = None;
            }
            self.last_user = last_user;
        }
        if std::mem::take(&mut self.scroll_end_pending) {
            self.list.scroll_to_end();
        }
        if let Some(at) = self.scroll_restore.take() {
            self.list.scroll_to(at);
        }
        if let Some(key) = self.step_jump.take() {
            match self.steps.iter().find(|s| s.key == key) {
                Some(s) if s.row >= self.hidden => {
                    let lm = (self.hidden > 0) as usize;
                    self.list.scroll_to(ListOffset { item_ix: s.row - self.hidden + lm, offset_in_item: px(0.0) });
                }
                // Not shown yet: the next frame has its rows.
                Some(_) => self.step_jump = Some(key),
                None => self.step_pin = None,
            }
        }
        // Beside the step rail the text keeps clear of its lines. Only a pane too narrow for the column's
        // own margins gets narrower rows, which are measured again.
        let row_pad = if self.steps.len() > 1 { ROW_PAD_STEPS } else { ROW_PAD };
        if row_pad != self.row_pad {
            let pane = self.pane_size.width / px(1.0);
            if view_width.content_width(pane, 2.0 * row_pad) != view_width.content_width(pane, 2.0 * self.row_pad) {
                self.list.remeasure();
            }
            self.row_pad = row_pad;
        }
        let away = !items.is_empty() && !self.list.is_following_tail() && self.list.is_scrolled_to_end() == Some(false);
        let remote = self.app.read(cx).pane(&pane_id).and_then(|p| p.remote.as_ref()).map(|r| r.peer.clone());
        // The machines a user message mentions (only looked up when some message has an `@`).
        let machines: Vec<_> = if items.iter().any(|i| matches!(i, Item::User { text, .. } if text.contains('@'))) {
            self.model.read(cx).known_mentions().into_iter().filter(|m| m.machine.is_some()).collect()
        } else {
            Vec::new()
        };
        let env = Env { c, mono: mono.clone(), scale, compact, view: cx.entity().downgrade(), flipped: Rc::new(self.flipped.clone()), toggled: Rc::new(self.toggled.clone()), expand_thinking, expand_shell, images: self.images.clone(), wg_scrolls: self.wg_scrolls.clone(), now, cwd: self.model.read(cx).state.cwd.clone(), remote, born: Rc::new(self.born.clone()), width: view_width.content_width(self.pane_size.width / px(1.0), 2.0 * row_pad), height: self.pane_size.height / px(1.0), refs: self.refs.clone(), open: None, viewport: Some(self.list.clone()), md: Some(self.md.clone()), machines: Rc::new(machines) };
        self.sync_markdown(&items, &env, cx);
        if let Some(peer) = env.remote.clone() {
            self.request_remote_media(&items, &peer, env.cwd.clone().as_deref(), cx);
        }
        self.request_snapshots(&items, env.remote.as_deref(), env.width, super::media::page_theme(&c, &fonts::sans(cx), &mono), cx);
        let covered = self.has_blocking_modal(cx) || self.popup != 0;
        super::live_html::set_state(cx.entity_id(), covered, self.list.viewport_bounds());
        let rows = self.rows.clone();
        let transcript: AnyElement = if rows.is_empty() && items.is_empty() {
            self.welcome(c, cx)
        } else {
            let list_env = env.clone();
            let max_w = view_width.max_width();
            let hidden = self.hidden;
            let lm = (hidden > 0) as usize;
            let count = rows.len() + lm;
            let items = items.clone();
            let compact_setup = self.host_tile_id.is_some() || (self.pane_size.width > px(1.0) && self.pane_size.width < px(520.0));
            let (setup, setup_pane) = (setup.clone(), pane_id.clone());
            let tail = self.tail.as_ref().map(|t| t.1.clone());
            list(self.list.clone(), move |ix, _, cx| {
                if lm == 1 && ix == 0 {
                    let (view, c) = (list_env.view.clone(), list_env.c);
                    let label = format!("Load more… ({hidden} older hidden)");
                    return div().w_full().flex().justify_center().pt_4().pb_2().child(
                        div().id("cw-load-more").h(px(28.0)).px_3().flex().items_center().rounded_full().cursor_pointer().border_1().border_color(c.border).bg(c.raised).text_size(T_SM).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| { let _ = view.update(cx, |v, cx| v.load_more(cx)); })
                            .child(label),
                    ).into_any_element();
                }
                let ix = ix - lm;
                let items: &[Item] = &items;
                let Some(row) = rows.get(ix) else {
                    return div().into_any_element();
                };
                let inner: AnyElement = match row {
                    DisplayRow::Setup { .. } => setup.as_ref()
                        .and_then(|s| list_env.view.update(cx, |_, cx| super::setup_view::setup_content(&setup_pane, s, list_env.c, list_env.mono.clone(), compact_setup, px(0.0), cx)).ok().flatten())
                        .map(|el| div().w_full().pb_1().child(el).into_any_element())
                        .unwrap_or_else(|| div().into_any_element()),
                    // Clicks and typing in it aren't for the conversation (Esc would stop the agent).
                    DisplayRow::Tail { .. } => div().w_full()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_key_down(|e: &KeyDownEvent, _, cx| {
                            if !e.keystroke.modifiers.platform && !e.keystroke.modifiers.control {
                                cx.stop_propagation();
                            }
                        })
                        .children(tail.as_ref().and_then(|t| t(cx)))
                        .into_any_element(),
                    row => render_row(&list_env, items, row, ix == 0 && lm == 0),
                };
                div().w_full().flex().justify_center().px(px(row_pad)).debug_selector(move || format!("cw-row-{ix}")).child(div().w_full().when_some(max_w, |d, m| d.max_w(px(m))).pt(px(if ix == 0 && lm == 0 { 16.0 } else { 0.0 })).pb(px(if ix + lm + 1 == count { 12.0 } else { 0.0 })).child(inner)).into_any_element()
            }).size_full().into_any_element()
        };
        let jump = away.then(|| {
            div().absolute().bottom(px(12.0)).left_0().right_0().flex().justify_center().child(
                div()
                    .id("cw-jump")
                    .size(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(c.raised)
                    .border_1()
                    .border_color(c.border)
                    .shadow(vec![BoxShadow { color: c.shadow, offset: point(px(0.0), px(6.0)), blur_radius: px(18.0), spread_radius: px(0.0), inset: false }])
                    .hover(move |d| d.bg(c.hover))
                    .tooltip(tip("Jump to latest"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.list.scroll_to_end();
                        this.step_pin = None;
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::ArrowDown).size(px(16.0)).text_color(c.fg))
                    .with_animation("cw-jump-in", Animation::new(Duration::from_millis(180)), |d, t| d.opacity(ease_out(t)).mt(px(6.0 * (1.0 - ease_out(t))))),
            )
        });
        let steps_rail = (self.steps.len() > 1).then(|| self.render_steps(c, cx));
        let text = self.draft(cx);
        let popup = self.render_popup(&text, c, cx);
        let plan = if show_plan { self.render_plan(c, cx) } else { None };
        let agent_tree = self.render_swarm_dock(c, mono.clone(), cx);
        let limit_wait = self.render_limit_wait(c, cx);
        let shown = self.model.read(cx).state.shown_approval(shown_sub.as_deref()).cloned();
        // A question in the main chat moves into the composer; the thread keeps one waiting line.
        let ask_in_composer = shown_sub.is_none() && shown.as_ref().is_some_and(|a| !a.questions.is_empty());
        let approval_cards: Vec<AnyElement> = if ask_in_composer {
            let n = shown.as_ref().map_or(0, |a| a.questions.len());
            vec![dock_inset(div().flex().items_center().gap(SP_4).px(SP_2).pb(SP_3).text_size(T_SM).text_color(c.fg)
                .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(c.warning))
                .child("Waiting for your answers")
                .child(div().min_w_0().truncate().text_size(T_XS).text_color(c.subtle).child(format!("{} · in the composer below", plural(n, "question")))), false).into_any_element()]
        } else {
            shown.iter().map(|a| self.render_approval(a, c, mono.clone(), cx)).collect()
        };
        // A server this chat wants to order on its own machine: the user can say so from here.
        let there = self.app.read(cx).pane(&pane_id).and_then(|p| p.remote.clone()).filter(|_| shown_sub.is_none());
        let approval_cards: Vec<AnyElement> = approval_cards.into_iter()
            .chain(there.and_then(|r| super::root::server_card::there(&env, &r.peer, &r.pane)).map(|card| dock_inset(card, false).into_any_element()))
            .collect();
        let more_approvals = approvals.len().saturating_sub(1);
        let status = self.render_status(c, cx);
        let composer = shown_sub.is_none().then(|| self.render_composer(c, cx));
        // A subagent's chat is read only: what it asks stays answerable, nothing else sits below.
        let this = cx.entity();
        let sub_header = self.sub_crumb(c, cx).filter(|_| !self.host_header).map(|crumb| Self::render_sub_header(&this, crumb, c));
        let in_main = shown_sub.is_none();
        let swarm_view = if in_main { self.render_swarm_view(c, mono.clone(), window, cx) } else { None };
        let preview = self.preview.clone().map(|image| {
            div()
                .id("cw-lightbox")
                .absolute()
                .inset_0()
                .size_full()
                .rounded_b(px(15.0))
                .flex()
                .bg(alpha(black(), 0.82))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(image)
                .with_animation("cw-lightbox-in", Animation::new(Duration::from_millis(180)), |d, t| d.opacity(ease_out(t)))
        });
        if sheet != Some(Sheet::TaskLog) {
            self.task_log_scroll.reset();
        }
        let sheet_el = sheet.filter(|s| !matches!(s, Sheet::Model | Sheet::Effort | Sheet::Mode)).map(|s| self.render_sheet(s, c, mono.clone(), window, cx));
        let exited_note = exited.map(|e| col(div().mb_2().rounded_xl().border_1().border_color(alpha(c.danger, 0.5)).bg(alpha(c.danger, 0.08)).px_3().py_2().text_size(px(12.5)).text_color(c.danger).child(e)));
        let view_for_size = cx.entity();
        let view_for_zoom = cx.entity();
        let measure = canvas(
            move |bounds, window, cx| {
                view_for_size.update(cx, |this, cx| {
                    let prev = (
                        composer_layout(this.pane_size.width / px(1.0), this.pane_size.height / px(1.0)),
                        welcome_layout(this.pane_size.width / px(1.0), this.pane_size.height / px(1.0)),
                    );
                    let next = (
                        composer_layout(bounds.size.width / px(1.0), bounds.size.height / px(1.0)),
                        welcome_layout(bounds.size.width / px(1.0), bounds.size.height / px(1.0)),
                    );
                    let prev_wg_h = work_group_max_h(this.pane_size.height / px(1.0));
                    let next_wg_h = work_group_max_h(bounds.size.height / px(1.0));
                    let has_open_wg = this.rows.iter().any(|r| {
                        matches!(r, DisplayRow::WorkGroup { key, .. } | DisplayRow::Turn { key, .. } if this.flipped.contains(key) || this.toggled.contains_key(key))
                    });
                    let task_log_open = this.model.read(cx).state.sheet == Some(Sheet::TaskLog);
                    let size_changed = (this.pane_size.width - bounds.size.width).abs() > px(0.5)
                        || (this.pane_size.height - bounds.size.height).abs() > px(0.5);
                    this.pane_size = bounds.size;
                    if prev != next || (prev_wg_h != next_wg_h && has_open_wg) || (task_log_open && size_changed) {
                        cx.notify();
                    }
                });
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |_, hitbox, window, _| {
                // Ctrl/⌘ + wheel steps the text size; capture phase so the transcript doesn't scroll.
                // Checking the hitbox instead of raw bounds ensures occluding modals block zoom too.
                let view = view_for_zoom.clone();
                window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !(e.modifiers.control || e.modifiers.platform) || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    cx.stop_propagation();
                    view.update(cx, |this, cx| this.zoom_by_wheel(e.delta.pixel_delta(px(20.0)).y, cx));
                });
            },
        )
        .absolute()
        .size_full();
        div().id("code-pane").relative().size_full().rounded_b(px(15.0)).flex().flex_col().text_color(c.fg).font_family(fonts::sans(cx))
            .track_focus(&self.focus)
            .child(measure)
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let m = e.keystroke.modifiers;
                let primary = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
                if !this.has_blocking_modal(cx) && this.sub.is_none() && primary && !m.alt && !m.shift && e.keystroke.key.eq_ignore_ascii_case("v") && this.paste_attachments(cx) {
                    cx.stop_propagation();
                }
            }))
            // The composer Textarea binds shift-tab to OutdentInline and up/down/tab/escape to
            // input actions, which run before on_key_down, so intercept them in the capture phase.
            .capture_action(cx.listener(|this, _: &OutdentInline, _, cx| {
                if this.model.read(cx).state.sheet.is_none() && this.preview.is_none() {
                    this.cycle_mode(cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if this.move_popup(true, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.move_popup(false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| {
                if this.scroll_key("pageup", cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| {
                if this.scroll_key("pagedown", cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveHome, window, cx| {
                // cmd-left/right and ctrl-a/e map to the same action: only the bare key scrolls.
                if !window.modifiers().modified() && this.scroll_key("home", cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveEnd, window, cx| {
                // cmd-left/right and ctrl-a/e map to the same action: only the bare key scrolls.
                if !window.modifiers().modified() && this.scroll_key("end", cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.accept_popup(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, e: &InputEnter, window, cx| {
                if !e.shift && !e.secondary && this.accept_popup_on_enter(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                if this.dismiss_mention_popup(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = e.keystroke.key.as_str();
                let digit = k.parse::<usize>().ok().filter(|n| (1..=9).contains(n));
                if let (true, Some(n)) = (e.keystroke.modifiers.platform && !e.keystroke.modifiers.shift && !e.keystroke.modifiers.alt && !e.keystroke.modifiers.control && this.model.read(cx).state.sheet == Some(Sheet::Model), digit) {
                    if this.pick_nth(n - 1, window, cx) {
                        cx.stop_propagation();
                    }
                } else if k == "escape" && this.preview.take().is_some() {
                    cx.notify();
                } else if k == "escape" && this.sub.is_none() && this.model.read(cx).state.sheet.is_none() && this.model.read(cx).state.swarm_view.is_some() {
                    this.model.update(cx, |m, cx| {
                        m.state.swarm_view = None;
                        cx.notify();
                    });
                    cx.stop_propagation();
                    cx.notify();
                } else if let (Some(preview), "+" | "=" | "-" | "0") = (this.preview.clone(), k) {
                    cx.stop_propagation();
                    preview.update(cx, |p, cx| match k {
                        "-" => p.zoom_by(1.0 / zoom_image::STEP, None, cx),
                        "0" => p.reset(cx),
                        _ => p.zoom_by(zoom_image::STEP, None, cx),
                    });
                } else if this.back_key(e, window, cx) {
                    cx.stop_propagation();
                } else if k == "escape" {
                    if this.model.read(cx).state.sheet.is_some() {
                        this.set_sheet(None, cx);
                    } else if this.dismiss_mention_popup(window, cx) {
                        cx.stop_propagation();
                    } else if !this.draft(cx).is_empty() && this.draft(cx).trim_start().starts_with('/') {
                        this.set_input("", window, cx);
                    } else if { let st = &this.model.read(cx).state; st.busy || st.paused_until.is_some() || st.queued > 0 } {
                        // While out of usage, Esc stops waiting (and drops the queued messages).
                        this.send(Cmd::Interrupt, cx);
                    }
                } else if !e.keystroke.modifiers.modified() && matches!(k, "pageup" | "pagedown" | "home" | "end") {
                    // Focus outside the composer (e.g. after clicking the transcript).
                    if this.scroll_key(k, cx) {
                        cx.stop_propagation();
                    }
                } else if k == "tab" && e.keystroke.modifiers.shift && this.model.read(cx).state.sheet.is_none() && this.preview.is_none() {
                    this.cycle_mode(cx);
                } else if k == "tab" && !e.keystroke.modifiers.modified() && this.model.read(cx).state.sheet == Some(Sheet::Effort) && crate::code::names::supports_ultracode(&this.model.read(cx).state.model) {
                    this.toggle_ultracode(cx);
                    cx.stop_propagation();
                } else if let (Some(n), Some(a)) = (digit.filter(|_| !e.keystroke.modifiers.modified()), this.composer_ask(cx).filter(|_| this.model.read(cx).state.sheet.is_none() && this.preview.is_none() && this.draft(cx).is_empty())) {
                    // Number keys pick the shown question's options while its own-answer field is empty.
                    this.ask_pick(&a, n - 1, window, cx);
                    cx.stop_propagation();
                } else if let (true, Some(a)) = (k == "enter" && !e.keystroke.modifiers.modified() && !e.is_held, this.composer_ask(cx).filter(|_| this.model.read(cx).state.sheet.is_none() && this.preview.is_none() && !this.input.read(cx).focus_handle(cx).is_focused(window))) {
                    // Enter confirms the pick from anywhere in the pane, like the number keys that made it
                    // (the composer's own Enter comes through `enter`).
                    this.ask_advance(&a, window, cx);
                    cx.stop_propagation();
                } else if this.model.read(cx).state.sheet.is_none() && this.preview.is_none() && this.draft(cx).is_empty() {
                    let first = this.model.read(cx).state.shown_approval(this.sub.as_deref()).filter(|a| a.questions.is_empty()).map(|a| a.id.clone());
                    if let Some(id) = first {
                        let decision = match k { "y" => Some(Decision::Allow), "a" => Some(Decision::Always), "n" => Some(Decision::Deny), _ => None };
                        if let Some(decision) = decision {
                            this.send(Cmd::Approve { id, decision }, cx);
                            cx.stop_propagation();
                        }
                    }
                }
            }))
            .drag_over::<ExternalPaths>(move |d, _, _, _| d.border_2().border_color(alpha(c.accent, 0.55)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if this.has_blocking_modal(cx) || this.sub.is_some() {
                    return;
                }
                this.attach_paths(paths.paths().to_vec(), cx);
                this.focus_composer(window, cx);
            }))
            .children(sub_header)
            .child(div().flex_1().min_h_0().relative().overflow_hidden().debug_selector(|| "cw-transcript".to_string())
                // Scrolling moves off a clicked step, and the rail follows what's on screen.
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.step_pin = None;
                    cx.notify();
                }))
                .child(transcript)
                // After the rows: pages whose rows weren't laid out this frame (scrolled away) are hidden.
                .child({
                    let pane = cx.entity_id();
                    canvas(move |_, window, _| super::live_html::end_frame(pane, window.window_handle().window_id()), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
                })
                .children(steps_rail)
                .children(jump))
            // The composer and the strips attached to it share the transcript's column.
            .child(div().w_full().flex_shrink_0().flex().justify_center().child(
                div().w_full().min_w_0().when_some(view_width.max_width(), |d, m| d.max_w(px(m + 16.0))).flex().flex_col()
                    .children(status.filter(|_| in_main))
                    .children(plan.filter(|_| in_main))
                    .children(agent_tree.filter(|_| in_main))
                    .children(limit_wait.filter(|_| in_main))
                    .children(approval_cards)
                    .when(more_approvals > 0, |d| d.child(col(div().pb_2().px_1().text_size(T_XS).text_color(c.subtle).child(format!("{more_approvals} more waiting")))))
                    .children(exited_note)
                    .children(popup.filter(|_| in_main))
                    .children(composer),
            ))
            .children(swarm_view)
            .children(sheet_el)
            .children(preview)
    }
}

#[cfg(test)]
mod tests {
    use super::{attachment_from_clipboard_image, attachment_from_path, composer_layout, display_user_text, welcome_layout, ViewWidth};
    use gpui_kit::{Image, ImageFormat};

    #[::core::prelude::v1::test]
    fn edits_of_several_files_are_told_apart() {
        assert_eq!(super::edit_label("src/server.js"), "server.js");
        assert_eq!(super::edit_label("src/server.js, src/os.css, a.txt"), "server.js +2");
        let diff = "--- a/x.sql\n+++ b/x.sql\n@@ -1,2 +1 @@\n--- a comment\n a\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-b\n";
        let lines: Vec<&str> = diff.split('\n').collect();
        let files: Vec<(usize, &str)> = (0..lines.len()).filter_map(|i| super::diff_file(&lines, i).map(|f| (i, f))).collect();
        assert_eq!(files, [(0, "x.sql"), (5, "gone")]);
    }

    #[::core::prelude::v1::test]
    fn view_width_parses_defaults_and_caps() {
        assert_eq!(ViewWidth::parse(None), ViewWidth::Full);
        assert_eq!(ViewWidth::parse(Some("bogus")), ViewWidth::Full);
        assert_eq!(ViewWidth::parse(Some("centered")), ViewWidth::Centered);
        assert_eq!(ViewWidth::parse(Some("wide")), ViewWidth::Wide);
        for w in ViewWidth::ALL {
            assert_eq!(ViewWidth::parse(Some(w.key())), w);
        }
        assert_eq!(ViewWidth::Full.max_width(), None);
        assert_eq!(ViewWidth::Centered.max_width(), Some(780.0));
        assert_eq!(ViewWidth::Wide.max_width(), Some(960.0));
        // Wide pane: capped to the column; narrow pane: fills itself.
        assert_eq!(ViewWidth::Full.content_width(1400.0, 32.0), 1368.0);
        assert_eq!(ViewWidth::Centered.content_width(1400.0, 32.0), 780.0);
        assert_eq!(ViewWidth::Wide.content_width(1400.0, 32.0), 960.0);
        assert_eq!(ViewWidth::Wide.content_width(700.0, 32.0), 668.0);
        assert_eq!(ViewWidth::Centered.content_width(100.0, 32.0), 240.0);
        let mut rest = serde_json::Map::new();
        assert_eq!(ViewWidth::from_settings(&rest), ViewWidth::Full);
        rest.insert("codeWeb".into(), serde_json::json!({ "viewWidth": "wide" }));
        assert_eq!(ViewWidth::from_settings(&rest), ViewWidth::Wide);
    }

    #[::core::prelude::v1::test]
    fn voice_marker_is_hidden_from_user_bubbles_only() {
        use crate::voice::stream::{origin, Origin, VOICE_PREFIX};
        let voice = format!("{VOICE_PREFIX} Yes, please fix");
        assert_eq!(display_user_text(&voice), "Yes, please fix");
        assert_eq!(display_user_text("plain typed message"), "plain typed message");
        assert_eq!(display_user_text("  leading space kept"), "  leading space kept");
        assert_eq!(display_user_text(&format!("{VOICE_PREFIX}\nline two")), "line two");
        // The stored text still says where it came from.
        assert_eq!(origin(&voice), Origin::Voice);
    }

    #[::core::prelude::v1::test]
    fn attachments_handle_images_documents_and_skip_dirs() {
        let dir = std::env::temp_dir().join(format!("winfer-att-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(attachment_from_path(&dir).is_none());

        let doc = dir.join("very_long_document_name_for_testing_truncation.pdf");
        std::fs::write(&doc, b"%PDF-1.4").unwrap();
        let doc_att = attachment_from_path(&doc).expect("document attaches by path");
        assert!(doc_att.mime.is_empty());
        assert_eq!(doc_att.path.as_deref(), Some(doc.to_string_lossy().as_ref()));

        let png_path = dir.join("shot.png");
        let png_bytes = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        std::fs::write(&png_path, png_bytes).unwrap();
        let img_att = attachment_from_path(&png_path).expect("png attaches inline");
        assert_eq!(img_att.mime, "image/png");
        assert!(img_att.path.is_none());
        assert!(!img_att.data.is_empty());

        let clip = Image::from_bytes(ImageFormat::Png, png_bytes.to_vec());
        let pasted = attachment_from_clipboard_image(&clip, 0).expect("clipboard image attaches");
        assert_eq!(pasted.name, "pasted-image.png");
        assert_eq!(pasted.mime, "image/png");
        let pasted2 = attachment_from_clipboard_image(&clip, 1).expect("second clipboard image numbered");
        assert_eq!(pasted2.name, "pasted-image-2.png");

        let mut tiff_bytes = Vec::new();
        image::DynamicImage::new_rgba8(2, 2)
            .write_to(&mut std::io::Cursor::new(&mut tiff_bytes), image::ImageFormat::Tiff)
            .unwrap();
        let tiff_clip = Image::from_bytes(ImageFormat::Tiff, tiff_bytes);
        let pasted_tiff = attachment_from_clipboard_image(&tiff_clip, 0).expect("tiff clipboard image converts to png");
        assert_eq!(pasted_tiff.name, "pasted-image.png");
        assert_eq!(pasted_tiff.mime, "image/png");
        assert!(!pasted_tiff.data.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[::core::prelude::v1::test]
    fn composer_compacts_when_narrow_or_short() {
        let wide = composer_layout(760.0, 620.0);
        assert!(wide.show_branch && wide.show_labels && wide.show_model_label && wide.show_meter && wide.show_cost && !wide.compact_v && !wide.single_row);

        let mid = composer_layout(460.0, 620.0);
        assert!(!mid.show_branch && !mid.show_labels && !mid.show_meter && mid.show_model_label && mid.show_cost);

        let narrow = composer_layout(320.0, 620.0);
        assert!(narrow.tight_x && !narrow.show_labels && !narrow.show_model_label && !narrow.show_cost && narrow.show_usage);

        let short_wide = composer_layout(600.0, 240.0);
        assert!(short_wide.compact_v && short_wide.ultra_v && short_wide.single_row && !short_wide.show_labels && !short_wide.show_model_label);

        let short_narrow = composer_layout(340.0, 240.0);
        assert!(short_narrow.compact_v && short_narrow.ultra_v && !short_narrow.single_row && !short_narrow.show_labels && !short_narrow.show_model_label);
    }

    #[::core::prelude::v1::test]
    fn welcome_compacts_when_narrow_or_short() {
        let wide = welcome_layout(720.0, 640.0);
        assert!(!wide.compact && wide.two_col && wide.suggestions == 4 && !wide.compact_cards && wide.show_hint);

        let narrow_tall = welcome_layout(250.0, 640.0);
        assert!(narrow_tall.compact && !narrow_tall.two_col && narrow_tall.compact_cards && narrow_tall.suggestions == 4 && !narrow_tall.show_hint);

        let narrow_mid = welcome_layout(250.0, 440.0);
        assert!(narrow_mid.compact && narrow_mid.suggestions == 2 && narrow_mid.compact_cards);

        let short = welcome_layout(500.0, 320.0);
        assert!(short.compact && short.suggestions == 0 && !short.show_hint);

        let tiny = welcome_layout(240.0, 220.0);
        assert!(tiny.compact && tiny.suggestions == 0 && !tiny.show_hint);
    }

    #[test]
    fn a_chart_stands_apart_from_the_work_groups_around_it() {
        use super::{DisplayRow, build_display_rows};
        use crate::code::state::Item;
        use serde_json::{Value, json};

        let tool = |k: &str, name: &str, input: Value, ok: Option<bool>| Item::Tool { key: k.into(), name: name.into(), title: String::new(), input, output: String::new(), ok, diff: None, started: 1, ended: Some(2) };
        let chart = json!({ "blocks": [{ "type": "text", "markdown": "hi" }] });
        let items = vec![
            Item::User { key: "u".into(), text: "hi".into(), at: 1, images: vec![] },
            tool("t1", "Bash", Value::Null, Some(true)),
            tool("v", "winfer · visualize", chart.clone(), Some(true)),
            tool("t2", "Bash", Value::Null, Some(true)),
        ];
        let rows = build_display_rows(&items, false, true);
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(rows[1], DisplayRow::Item(1));
        assert_eq!(rows[2], DisplayRow::Report { key: "rep-v".into(), items: vec![2] });
        assert_eq!(rows[3], DisplayRow::Item(3));
        // Charts with only work between them become one report; text between them splits it.
        let text = |k: &str| Item::Text { key: k.into(), text: "x".into(), streaming: false };
        let merged = vec![items[0].clone(), tool("v1", "winfer · visualize", chart.clone(), Some(true)), tool("t1", "Bash", Value::Null, Some(true)), tool("v2", "winfer · visualize", chart.clone(), Some(true)), text("a"), tool("v3", "winfer · visualize", chart.clone(), Some(true))];
        let rows = build_display_rows(&merged, false, true);
        assert_eq!(rows[1], DisplayRow::Report { key: "rep-v1".into(), items: vec![1, 3] });
        assert_eq!(rows[2], DisplayRow::Item(2));
        assert_eq!(rows[3], DisplayRow::Item(4));
        assert_eq!(rows[4], DisplayRow::Report { key: "rep-v3".into(), items: vec![5] });
        // Without compact tools only charts right next to each other merge.
        let adjacent = vec![items[0].clone(), tool("v1", "winfer · visualize", chart.clone(), Some(true)), tool("v2", "winfer · visualize", chart.clone(), Some(true))];
        assert_eq!(build_display_rows(&adjacent, false, false)[1], DisplayRow::Report { key: "rep-v1".into(), items: vec![1, 2] });
        // A call that failed is an ordinary tool row again, so the error shows in its group.
        let failed = vec![items[0].clone(), items[1].clone(), tool("v", "winfer · visualize", chart, Some(false))];
        assert_eq!(build_display_rows(&failed, false, true).len(), 2);
    }

    #[test]
    fn pictures_and_pages_stand_apart_from_work() {
        use super::{DisplayRow, build_display_rows, describe_step};
        use crate::code::state::Item;
        use serde_json::{Value, json};

        let tool = |k: &str, name: &str, input: Value, ok: Option<bool>| Item::Tool { key: k.into(), name: name.into(), title: "Pipeline".into(), input, output: String::new(), ok, diff: None, started: 1, ended: Some(2) };
        let items = vec![
            Item::User { key: "u".into(), text: "hi".into(), at: 1, images: vec![] },
            tool("t1", "Bash", Value::Null, Some(true)),
            tool("t2", "Bash", Value::Null, Some(true)),
            tool("i", "winfer · show_image", json!({ "path": "/tmp/a.png" }), Some(true)),
            tool("t3", "Bash", Value::Null, Some(true)),
            tool("t4", "Bash", Value::Null, Some(true)),
            tool("h", "mcp__winfer__show_html", json!({ "html": "<b>x</b>" }), Some(true)),
        ];
        let rows = build_display_rows(&items, false, true);
        assert_eq!(rows[2], DisplayRow::Item(3), "{rows:?}");
        assert_eq!(rows[4], DisplayRow::Item(6), "{rows:?}");
        assert!(matches!(rows[1], DisplayRow::WorkGroup { start: 1, end: 2, .. }) && matches!(rows[3], DisplayRow::WorkGroup { start: 4, end: 5, .. }));
        // A failed call is ordinary work again, so its error shows in the group.
        let failed = vec![items[0].clone(), items[1].clone(), tool("i", "winfer · show_image", json!({ "path": "/x.png" }), Some(false))];
        assert!(matches!(build_display_rows(&failed, false, true)[1], DisplayRow::WorkGroup { start: 1, end: 2, .. }));
        assert_eq!(describe_step(Some(&items[6])), "Rendering Pipeline");
        assert_eq!(describe_step(Some(&items[3])), "Showing an image");
    }

    #[::core::prelude::v1::test]
    fn finished_turns_collapse_into_one_row() {
        use super::{DisplayRow, build_display_rows, collapse_turns, turn_label};
        use crate::code::state::Item;
        use serde_json::Value;
        use std::collections::{HashMap, HashSet};

        let user = |k: &str| Item::User { key: k.into(), text: "hi".into(), at: 1000, images: vec![] };
        let text = |k: &str| Item::Text { key: k.into(), text: "hello".into(), streaming: false };
        let tool = |k: &str| Item::Tool { key: k.into(), name: "Bash".into(), title: "ls".into(), input: Value::Null, output: String::new(), ok: Some(true), diff: None, started: 1, ended: Some(2) };
        let notice = |k: &str, error: bool| Item::Notice { key: k.into(), text: "note".into(), error };
        let ends: HashMap<String, Option<u64>> = [("u1".to_string(), Some(134_000))].into();
        let rows = |items: &[Item], busy: bool, open: &[&str]| {
            let open: HashSet<String> = open.iter().map(|k| k.to_string()).collect();
            collapse_turns(items, build_display_rows(items, busy, true), busy, &ends, &open)
        };
        let turn = |k: &str, ms: Option<u64>, steps: usize| DisplayRow::Turn { key: format!("turn-{k}"), ms, steps, body: vec![] };
        use DisplayRow::Item as Row;

        let done = [user("u1"), tool("t1"), tool("t2"), text("a1"), tool("t3"), text("a2")];
        assert_eq!(rows(&done, false, &[]), vec![Row(0), turn("u1", Some(134_000), 3), Row(5)]);
        assert_eq!(turn_label(Some(134_000), 3), "Worked for 2m 14s · 3 steps");
        // Expanded: the whole middle goes inside the row, groups still groups; the answer follows.
        let open = rows(&done, false, &["turn-u1"]);
        let DisplayRow::Turn { body, .. } = &open[1] else { panic!("expected a turn row, got {:?}", open[1]) };
        assert_eq!(body[0], DisplayRow::WorkGroup { key: "wg-t1".into(), start: 1, end: 2, active: false });
        assert_eq!(body[1..], [Row(3), Row(4)]);
        assert_eq!(open[2..], [Row(5)]);

        // Running: unchanged.
        assert_eq!(rows(&done, true, &[]), build_display_rows(&done, true, true));
        // No middle: no row.
        assert_eq!(rows(&[user("u1"), text("a1")], false, &[]), vec![Row(0), Row(1)]);
        // No assistant text: the row only.
        assert_eq!(rows(&[user("u1"), tool("t1")], false, &[]), vec![Row(0), turn("u1", Some(134_000), 1)]);
        // Errors stay visible; other notices fold unless they follow the answer.
        let noted = [user("u1"), tool("t1"), notice("n1", false), notice("e1", true), text("a1"), notice("n2", false)];
        assert_eq!(rows(&noted, false, &[]), vec![Row(0), turn("u1", Some(134_000), 1), Row(3), Row(4), Row(5)]);
        // Older turns stay folded while a new one runs; each shows its own recorded time.
        let two = [user("u0"), tool("t0"), text("a0"), user("u1"), tool("t1"), text("a1"), user("u2"), tool("t2")];
        let ends: HashMap<String, Option<u64>> = [("u0".to_string(), Some(2000)), ("u1".to_string(), Some(3000))].into();
        let live = collapse_turns(&two, build_display_rows(&two, true, true), true, &ends, &HashSet::new());
        assert_eq!(live[..6], [Row(0), turn("u0", Some(2000), 1), Row(2), Row(3), turn("u1", Some(3000), 1), Row(5)]);
        assert!(!live[6..].iter().any(|r| matches!(r, DisplayRow::Turn { .. })));
        // A message steered into the running turn keeps what came before it live.
        let steered = [user("u8"), tool("t1"), text("a1"), user("u9"), tool("t2")];
        assert_eq!(rows(&steered, true, &[]), build_display_rows(&steered, true, true));
        assert_eq!(turn_label(None, 1), "Worked · 1 step");
        use crate::code::compaction::{Compaction, Phase, Report};
        // A compaction shows its own progress, and stays when it came after the turn's work.
        let compaction = |k: &str, phase| Item::Compaction { key: k.into(), c: Compaction::new(Report { state: phase, ..Default::default() }) };
        assert_eq!(build_display_rows(&[user("u1"), text("a1"), compaction("c1", Phase::Running)], true, true), vec![Row(0), Row(1), Row(2)]);
        assert_eq!(build_display_rows(&[user("u1"), text("a1"), compaction("c1", Phase::Done)], true, true).last(), Some(&DisplayRow::Working));
        assert_eq!(rows(&[user("u1"), tool("t1"), compaction("c1", Phase::Running)], false, &[]), vec![Row(0), turn("u1", Some(134_000), 1), Row(2)]);
        assert_eq!(rows(&[user("u1"), tool("t1"), compaction("c1", Phase::Done), tool("t2"), text("a1"), compaction("c2", Phase::Done)], false, &[]), vec![Row(0), turn("u1", Some(134_000), 2), Row(4), Row(5)]);
        // Finished without a recorded time (or restored): folded, and no time is made up.
        for times in [HashMap::from([("u1".to_string(), None)]), HashMap::new()] {
            let out = collapse_turns(&done, build_display_rows(&done, false, true), false, &times, &HashSet::new());
            assert_eq!(out[1], turn("u1", None, 3));
        }

        // Charts and images stay visible after the row, in order; a turn of only those has no row.
        let viz = Item::Tool { key: "v1".into(), name: "mcp__winfer__visualize".into(), title: "T".into(), input: serde_json::json!({"blocks": [{"type": "text", "markdown": "x"}]}), output: String::new(), ok: Some(true), diff: None, started: 1, ended: Some(2) };
        let img = Item::Tool { key: "i1".into(), name: "mcp__winfer__show_image".into(), title: "p".into(), input: Value::Null, output: String::new(), ok: Some(true), diff: None, started: 1, ended: Some(2) };
        let vis = [user("u1"), tool("t1"), viz.clone(), tool("t2"), img.clone(), text("a1")];
        let out = rows(&vis, false, &[]);
        assert!(out.iter().any(|r| matches!(r, DisplayRow::Report { .. })) && out.contains(&Row(4)) && out.contains(&Row(5)));
        assert_eq!(out.iter().filter(|r| matches!(r, DisplayRow::Turn { .. })).count(), 1);
        assert!(!out.iter().any(|r| matches!(r, DisplayRow::WorkGroup { .. })));
        assert_eq!(rows(&[user("u1"), viz, img], false, &[]).iter().filter(|r| matches!(r, DisplayRow::Turn { .. })).count(), 0);

        // Home: an app-event turn starts at its `Events` row, which stays; its work folds.
        let home = [user("u0"), tool("t0"), text("a0"), user("e1"), tool("t1"), text("a1")];
        let ends: HashMap<String, Option<u64>> = [("u0".to_string(), Some(2000)), ("e1".to_string(), Some(4000))].into();
        let mut hr = build_display_rows(&home, false, true);
        hr[3] = DisplayRow::Events { key: "ev-e1".into(), events: vec![(3, false)] };
        let out = collapse_turns(&home, hr, false, &ends, &HashSet::new());
        let ev = DisplayRow::Events { key: "ev-e1".into(), events: vec![(3, false)] };
        assert_eq!(out, vec![Row(0), turn("u0", Some(2000), 1), Row(2), ev, turn("e1", Some(4000), 1), Row(5)]);
    }

    #[::core::prelude::v1::test]
    fn display_rows_compact_tools_into_updating_work_group() {
        use super::{DisplayRow, build_display_rows};
        use crate::code::state::Item;
        use serde_json::Value;

        let user = |k: &str| Item::User { key: k.into(), text: "hi".into(), at: 1, images: vec![] };
        let text = |k: &str, streaming: bool| Item::Text { key: k.into(), text: "ok".into(), streaming };
        let reason = |k: &str, started: u64, ended: Option<u64>| Item::Reasoning { key: k.into(), text: "hmm".into(), streaming: ended.is_none(), started, ended };
        let tool = |k: &str, ok: Option<bool>, started: u64, ended: Option<u64>| Item::Tool { key: k.into(), name: "Bash".into(), title: "ls".into(), input: Value::Null, output: String::new(), ok, diff: None, started, ended };
        let notice = |k: &str| Item::Notice { key: k.into(), text: "note".into(), error: false };

        // Right after sending a message while busy: "Working…"
        assert_eq!(build_display_rows(&[user("u1")], true, true), vec![DisplayRow::Item(0), DisplayRow::Working]);

        // Text splits a turn's work: each run gets its own group, the trailing one live.
        let live = vec![user("u1"), reason("r1", 1000, Some(2000)), tool("t1", Some(true), 2000, Some(3000)), text("a1", false), tool("t2", None, 3000, None)];
        assert_eq!(
            build_display_rows(&live, true, true),
            vec![
                DisplayRow::Item(0),
                DisplayRow::WorkGroup { key: "wg-r1".into(), start: 1, end: 2, active: false },
                DisplayRow::Item(3),
                DisplayRow::WorkGroup { key: "wg-t2".into(), start: 4, end: 4, active: true },
            ]
        );

        // Between finished text and the next step, "Working…" keeps the turn visibly alive.
        assert_eq!(build_display_rows(&live[..4], true, true).last(), Some(&DisplayRow::Working));

        // Finished turn: a one-step run shows directly.
        let done = vec![user("u1"), reason("r1", 1000, Some(2000)), tool("t1", Some(true), 2000, Some(4000)), text("a1", false), tool("t2", Some(true), 4000, Some(8000)), text("a2", false)];
        assert_eq!(
            build_display_rows(&done, false, true),
            vec![
                DisplayRow::Item(0),
                DisplayRow::WorkGroup { key: "wg-r1".into(), start: 1, end: 2, active: false },
                DisplayRow::Item(3),
                DisplayRow::Item(4),
                DisplayRow::Item(5),
            ]
        );

        // Notice stays outside work groups
        let with_notice = vec![user("u1"), tool("t1", Some(true), 1000, Some(2000)), tool("t2", Some(true), 2000, Some(3000)), notice("n1"), text("a2", false)];
        assert_eq!(
            build_display_rows(&with_notice, false, true),
            vec![
                DisplayRow::Item(0),
                DisplayRow::WorkGroup { key: "wg-t1".into(), start: 1, end: 2, active: false },
                DisplayRow::Item(3),
                DisplayRow::Item(4),
            ]
        );

        // Handoff divider stays outside work groups too
        let handoff = Item::Handoff { key: "h1".into(), from_model: "claude/fable".into(), from_actual: Some("claude-fable-5-2".into()), to_model: "agy/gemini-4-neon".into() };
        let with_handoff = vec![user("u1"), text("a1", false), handoff, user("u2"), text("a2", false)];
        assert_eq!(
            build_display_rows(&with_handoff, false, true),
            vec![DisplayRow::Item(0), DisplayRow::Item(1), DisplayRow::Item(2), DisplayRow::Item(3), DisplayRow::Item(4)]
        );

        // Compact disabled preserves flat rows
        assert_eq!(build_display_rows(&with_notice, false, false).len(), 5);

        // Active compact row uses short subtle descriptions rather than full tool cards
        use super::describe_step;
        assert_eq!(describe_step(None), "Working…");
        assert_eq!(describe_step(Some(&reason("r1", 1000, None))), "Thinking…");
        assert_eq!(describe_step(Some(&reason("r1", 1000, Some(2000)))), "Working…");
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t1".into(), name: "Read".into(), title: "src/ui/code_view.rs".into(), input: Value::Null, output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Reading code_view.rs"
        );
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t2".into(), name: "Bash".into(), title: "cargo test".into(), input: serde_json::json!({ "description": "Run unit tests" }), output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Run unit tests"
        );
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t3".into(), name: "WebFetch".into(), title: "https://docs.rs/gpui".into(), input: Value::Null, output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Fetching docs.rs"
        );
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t4".into(), name: "Bash".into(), title: "ls".into(), input: serde_json::json!({ "description": "list project files" }), output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "List project files"
        );
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t5".into(), name: "winfer · bg".into(), title: "start web-os static server".into(), input: Value::Null, output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Start web-os static server"
        );
        // Streaming tool with empty title yet, lowercase backend names, and visualize / todos.
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t6".into(), name: "Write".into(), title: "".into(), input: Value::Null, output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Writing file"
        );
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t7".into(), name: "write".into(), title: "src/app.rs".into(), input: Value::Null, output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Writing app.rs"
        );
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t8".into(), name: "winfer · visualize".into(), title: "Perf Report".into(), input: Value::Null, output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Visualizing Perf Report"
        );
        assert_eq!(
            describe_step(Some(&Item::Tool { key: "t9".into(), name: "Todos".into(), title: "update todos".into(), input: Value::Null, output: String::new(), ok: None, diff: None, started: 1, ended: None })),
            "Updating plan"
        );
    }

    #[::core::prelude::v1::test]
    fn user_bubble_takes_full_width_only_for_wrapping_lists() {
        use super::list_wraps;
        let long = "- Please create the trip yourself with the linde dev cosmos db connection.\n- No historical PDFs\n1. If local.TripReportURL is empty, don't show a QR-Code";
        assert!(list_wraps(long, 13.0, 400.0), "a long list wraps");
        assert!(!list_wraps("- a\n- b", 13.0, 400.0), "a short list keeps its own width");
        assert!(!list_wraps(&"a long paragraph ".repeat(20), 13.0, 400.0), "paragraphs size themselves fine");
        assert!(list_wraps("12) numbered item that is quite long and keeps on going past the edge", 13.0, 400.0));
    }

    /// An orchestrator's questions take the composer over (mockup "question UI v3"): picking an
    /// option, Next, a multi-select step and ✓ answer them all and leave one "Answered" line.
    #[gpui_kit::test]
    fn an_orchestrators_questions_take_over_the_composer(cx: &mut gpui_kit::TestAppContext) {
        use super::{ANSWERED_PREFIX, CodeView};
        use crate::code::protocol::{Approval, Question, QuestionOption};
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::{AppContext, Modifiers};

        cx.update(gpui_kit::init);
        let opt = |l: &str| QuestionOption { label: l.into(), description: String::new() };
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.pane_id = crate::voice::task_pane("t2");
                m.state.approvals = vec![Approval { id: "oq".into(), questions: vec![
                    Question { header: "Export scope".into(), question: "What should Export include?".into(), options: vec![opt("Current filters (Recommended)"), opt("Whole report")], multi: false },
                    Question { header: "Columns".into(), question: "Which columns?".into(), options: vec![opt("Date"), opt("Amount"), opt("Note")], multi: true },
                ], ..Default::default() }];
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(vcx);
        draw(vcx);
        assert!(vcx.debug_bounds("cw-approval").is_none(), "no card above the composer");
        let panel = vcx.debug_bounds("cw-ask").expect("the questions are in the composer");
        let composer = vcx.debug_bounds("cw-composer-card").expect("composer drawn");
        assert!(panel.top() >= composer.top() && panel.bottom() <= composer.bottom(), "inside the composer: {panel:?} vs {composer:?}");
        let click = |vcx: &mut gpui_kit::VisualTestContext, sel: &'static str| {
            let at = vcx.debug_bounds(sel).unwrap_or_else(|| panic!("{sel} drawn"));
            vcx.simulate_click(at.center(), Modifiers::default());
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        click(vcx, "cw-q-0-1");
        assert_eq!(vcx.read(|cx| view.read(cx).picks.get("oq").cloned()), Some(vec![vec![1], vec![]]));
        click(vcx, "cw-answer");
        // Step 2 is multi-select: both picks stay.
        click(vcx, "cw-q-1-0");
        click(vcx, "cw-q-1-2");
        assert_eq!(vcx.read(|cx| view.read(cx).picks.get("oq").cloned()), Some(vec![vec![1], vec![0, 2]]));
        click(vcx, "cw-answer");
        vcx.run_until_parked();
        assert!(vcx.read(|cx| view.read(cx).model.read(cx).state.approvals.is_empty()), "answering clears the questions");
        let line = vcx.read(|cx| view.read(cx).model.read(cx).state.items.iter().rev().find_map(|i| match i { Item::Notice { text, .. } => Some(text.clone()), _ => None }));
        assert_eq!(line.as_deref(), Some(format!("{ANSWERED_PREFIX}Answered 2 questions\nExport scope: Whole report · Columns: Date, Note").as_str()));
    }

    #[gpui_kit::test]
    fn number_keys_pick_and_enter_confirms_a_question(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::protocol::{Approval, Question, QuestionOption};
        use crate::code::session::CodeModel;
        use crate::model::AppState;
        use gpui_kit::AppContext;

        cx.update(gpui_kit::init);
        let question = |h: &str| Question { header: h.into(), question: "Which?".into(), options: vec![QuestionOption { label: "A".into(), description: String::new() }, QuestionOption { label: "B".into(), description: String::new() }], multi: false };
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.state.approvals = vec![Approval { id: "q".into(), questions: vec![question("One"), question("Two"), question("Three")], ..Default::default() }];
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let step = |vcx: &mut gpui_kit::VisualTestContext| vcx.read(|cx| view.read(cx).ask_steps.get("q").copied().unwrap_or(0));
        draw(vcx);

        // Focus on the composer.
        vcx.update(|window, cx| view.update(cx, |v, cx| v.focus_composer(window, cx)));
        draw(vcx);
        vcx.simulate_keystrokes("2");
        draw(vcx);
        vcx.simulate_keystrokes("enter");
        draw(vcx);
        assert_eq!(step(vcx), 1, "enter in the composer confirms, once");

        // Focus on the pane itself, as after a click in the transcript.
        vcx.update(|window, cx| view.update(cx, |v, cx| v.focus.clone().focus(window, cx)));
        draw(vcx);
        vcx.simulate_keystrokes("1");
        draw(vcx);
        vcx.simulate_keystrokes("enter");
        draw(vcx);
        assert_eq!(step(vcx), 2, "enter outside the composer confirms too");
        vcx.simulate_keystrokes("2 enter");
        draw(vcx);
        assert!(vcx.read(|cx| view.read(cx).model.read(cx).state.approvals.is_empty()), "enter on the last question sends the answers");
    }

    #[gpui_kit::test]
    fn popup_arrow_keys_and_scroll_work_for_slash_skills_and_mentions(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::protocol::COMMANDS;
        use crate::code::session::CodeModel;
        use crate::model::AppState;
        use gpui_kit::{AppContext, px};

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.state.skills = vec!["deploy".into(), "zebra-skill".into()];
                m.state.files = Some((0..20).map(|i| format!("src/file_{i:02}.rs")).collect());
                m
            });
            CodeView::new(model, app, window, cx)
        });
        vcx.run_until_parked();

        // 1. `/` popup: arrow keys navigate commands + skills, scroll the popup, and Tab inserts the selection.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.focus_composer(window, cx);
                v.set_input("/", window, cx);
            });
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();

        // Total rows = COMMANDS.len() + 2 skills; pressing Up wraps to the last item ("/zebra-skill") and scrolls down.
        vcx.simulate_keystrokes("up");
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();

        let (popup_ix, scroll_y) = vcx.read(|cx| {
            let v = view.read(cx);
            (v.popup, v.popup_scroll.offset().y)
        });
        assert_eq!(popup_ix, COMMANDS.len() + 1, "Up from 0 wraps to the last skill");
        assert!(scroll_y < px(0.0), "popup scroll should move to reveal the bottom skill, got {scroll_y:?}");

        vcx.simulate_keystrokes("tab");
        vcx.run_until_parked();
        assert_eq!(vcx.read(|cx| view.read(cx).draft(cx)), "/zebra-skill ");

        // 2. `@` popup: shows >8 files, arrow keys move past 8 and scroll, Enter picks the selected file.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.focus_composer(window, cx);
                v.set_input("look at @", window, cx);
            });
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();

        for _ in 0..12 {
            vcx.simulate_keystrokes("down");
        }
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();

        let (mention_ix, mention_scroll_y) = vcx.read(|cx| {
            let v = view.read(cx);
            (v.popup, v.popup_scroll.offset().y)
        });
        assert_eq!(mention_ix, 12, "Down 12 times selects the 13th file");
        assert!(mention_scroll_y < px(0.0), "mention popup should scroll past the first 8 items, got {mention_scroll_y:?}");

        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        assert_eq!(vcx.read(|cx| view.read(cx).draft(cx)), "look at @src/file_12.rs ");

        // 3. Escape dismisses an open `@` popup without clearing the draft.
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.focus_composer(window, cx);
                v.set_input("check @src", window, cx);
            });
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
        assert!(!vcx.read(|cx| view.read(cx).popup_rows("check @src", cx).is_empty()));

        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert_eq!(vcx.read(|cx| view.read(cx).draft(cx)), "check @src");
        assert!(vcx.read(|cx| view.read(cx).popup_rows("check @src", cx).is_empty()));
    }

    #[gpui_kit::test]
    fn expanded_turn_caps_at_40_percent_height_and_scrolls_inside(cx: &mut gpui_kit::TestAppContext) {
        use super::{CodeView, scroll_edge_fade_strengths, wheel_passes_work_group, work_group_max_h};
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::{AppContext, ScrollDelta, ScrollEvent, point, px};
        use serde_json::Value;

        assert_eq!(work_group_max_h(0.0), 240.0);
        assert_eq!(work_group_max_h(1000.0), 400.0);
        assert_eq!(work_group_max_h(750.0), 300.0);
        assert_eq!(work_group_max_h(100.0), 80.0);

        // Edge fade strength math: no overflow -> (0, 0), top -> (0, 1), mid -> (1, 1), bottom -> (1, 0), partial ramp.
        assert_eq!(scroll_edge_fade_strengths(0.0, 0.0), (0.0, 0.0));
        assert_eq!(scroll_edge_fade_strengths(0.0, 300.0), (0.0, 1.0));
        assert_eq!(scroll_edge_fade_strengths(-16.0, 300.0), (0.5, 1.0));
        assert_eq!(scroll_edge_fade_strengths(-100.0, 300.0), (1.0, 1.0));
        assert_eq!(scroll_edge_fade_strengths(-284.0, 300.0), (1.0, 0.5));
        assert_eq!(scroll_edge_fade_strengths(-300.0, 300.0), (1.0, 0.0));

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                let mut items = vec![Item::User { key: "u0".into(), text: "earlier turn".into(), at: 1, images: vec![] }];
                // Filler turns so the outer transcript list itself is scrollable.
                for i in 0..10 {
                    items.push(Item::Text {
                        key: format!("fill-{i}"),
                        text: format!("Filler paragraph {i}\n\nLine two of filler paragraph {i}."),
                        streaming: false,
                    });
                }
                items.push(Item::User { key: "u1".into(), text: "do 22 tools".into(), at: 2, images: vec![] });
                for i in 0..22 {
                    items.push(Item::Tool {
                        key: format!("t{i}"),
                        name: "Read".into(),
                        title: format!("src/file_{i}.rs"),
                        input: Value::Null,
                        output: String::new(),
                        ok: Some(true),
                        diff: None,
                        started: 1000 + i as u64 * 1000,
                        ended: Some(2000 + i as u64 * 1000),
                    });
                }
                items.push(Item::Text { key: "a1".into(), text: "Done with 22 tools.".into(), streaming: false });
                // Short 2-tool group to verify it doesn't pad out to 40%.
                items.push(Item::User { key: "u2".into(), text: "do 2 tools".into(), at: 3, images: vec![] });
                for i in 0..2 {
                    items.push(Item::Tool {
                        key: format!("s{i}"),
                        name: "Read".into(),
                        title: format!("src/short_{i}.rs"),
                        input: Value::Null,
                        output: String::new(),
                        ok: Some(true),
                        diff: None,
                        started: 30_000 + i as u64 * 1000,
                        ended: Some(31_000 + i as u64 * 1000),
                    });
                }
                m.state.items = items;
                m
            });
            CodeView::new(model, app, window, cx)
        });

        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };

        draw(vcx);
        draw(vcx);

        let pane_h = vcx.read(|cx| view.read(cx).pane_size.height / px(1.0));
        let expected_cap = work_group_max_h(pane_h);
        assert!(pane_h > 100.0, "pane should be measured, got {pane_h}");

        // Open both the 22-tool group ("turn-u1") and the 2-tool group ("turn-u2").
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.flipped.extend(["turn-u0", "turn-u1", "turn-u2"].map(String::from));
                v.flipped.insert("wg-t0".into());
                v.flipped.insert("wg-s0".into());
                cx.notify();
            });
        });
        draw(vcx);
        draw(vcx);

        // 1. The 2-tool group stays at its natural content height (< 40% cap) and shows neither edge fade.
        let short_bounds = vcx.debug_bounds("turn-body-turn-u2").expect("short work group body rendered");
        assert!(
            short_bounds.size.height < px(expected_cap),
            "short 2-tool group should stay shorter than 40% cap ({expected_cap}), got {:?}",
            short_bounds.size.height
        );
        let fade_for = |vcx: &mut gpui_kit::VisualTestContext, key: &str| {
            vcx.read(|cx| {
                let h = view.read(cx).wg_scrolls.borrow().get(key).expect("scroll handle").clone();
                scroll_edge_fade_strengths(h.offset().y / px(1.0), h.max_offset().y / px(1.0))
            })
        };
        assert_eq!(fade_for(vcx, "turn-u2"), (0.0, 0.0), "non-overflowing group must show no fades");

        // 2. The finished turn holding the 22-tool group is capped at ~40% of the pane height (+4px pt_1), NOT ~880px.
        // Initially at the top, only the bottom edge fades.
        let long_bounds = vcx.debug_bounds("turn-body-turn-u1").expect("22-tool work group body rendered");
        assert!(
            (long_bounds.size.height - px(expected_cap + 4.0)).abs() <= px(2.0),
            "22-tool group body should cap at 40% pane height ({expected_cap} + 4px pt_1), got {:?}",
            long_bounds.size.height
        );
        assert_eq!(fade_for(vcx, "turn-u1"), (0.0, 1.0), "initially at top: only bottom edge should fade");

        // 3. Scrolling inside the 22-tool group moves its tool rows without scrolling the outer transcript list,
        // and brings in the top edge fade while keeping the bottom fade.
        let list_offset_before = vcx.read(|cx| view.read(cx).list.scroll_px_offset_for_scrollbar());
        let first_top_before = vcx.debug_bounds("t-t0").expect("first tool rendered").top();

        vcx.simulate_event(ScrollEvent {
            position: long_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
            ..Default::default()
        });
        draw(vcx);

        let first_top_after = vcx.debug_bounds("t-t0").expect("first tool still laid out").top();
        let list_offset_after = vcx.read(|cx| view.read(cx).list.scroll_px_offset_for_scrollbar());
        assert!(
            first_top_after < first_top_before - px(50.0),
            "inner tool rows should scroll up inside the work group: before={first_top_before:?}, after={first_top_after:?}"
        );
        assert_eq!(
            list_offset_after, list_offset_before,
            "outer transcript list must not scroll while scrolling inside the work group"
        );
        assert_eq!(fade_for(vcx, "turn-u1"), (1.0, 1.0), "mid-scroll: both top and bottom edges should fade");

        // 4. Scrolling all the way to the bottom clears the bottom edge fade while keeping the top fade.
        vcx.simulate_event(ScrollEvent {
            position: long_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-2000.0))),
            ..Default::default()
        });
        draw(vcx);
        assert_eq!(fade_for(vcx, "turn-u1"), (1.0, 0.0), "at bottom: only top edge should fade");

        // 5. At the group's ends the wheel scrolls the transcript instead of staying with the group.
        assert!(wheel_passes_work_group(0.0, 300.0, 10.0) && wheel_passes_work_group(-300.0, 300.0, -10.0));
        assert!(!wheel_passes_work_group(0.0, 300.0, -10.0) && !wheel_passes_work_group(-300.0, 300.0, 10.0));
        assert!(!wheel_passes_work_group(-150.0, 300.0, 10.0) && !wheel_passes_work_group(0.0, 0.0, 10.0));
        let list_y = |vcx: &mut gpui_kit::VisualTestContext| vcx.read(|cx| view.read(cx).list.scroll_px_offset_for_scrollbar().y);
        let group_y = |vcx: &mut gpui_kit::VisualTestContext| vcx.read(|cx| view.read(cx).wg_scrolls.borrow()["turn-u1"].offset().y);
        // Move the transcript up from its end, then push past the group's bottom.
        let at = |vcx: &mut gpui_kit::VisualTestContext| vcx.debug_bounds("turn-body-turn-u1").expect("group body").center();
        vcx.update(|_, cx| view.update(cx, |v, cx| {
            let y = v.list.scroll_px_offset_for_scrollbar().y + px(150.0);
            v.list.set_offset_from_scrollbar(point(px(0.0), y));
            cx.notify();
        }));
        draw(vcx);
        let before = (list_y(vcx), group_y(vcx));
        let pos = at(vcx);
        vcx.simulate_event(ScrollEvent { position: pos, delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))), ..Default::default() });
        draw(vcx);
        let (list_after, group_after) = (list_y(vcx), group_y(vcx));
        assert_eq!(group_after, before.1, "group already at its end must not move");
        assert!(list_after < before.0, "transcript should scroll down past the group's end: {:?} -> {list_after:?}", before.0);
        // Back to the group's top, then one more upward packet scrolls the transcript up.
        let pos = at(vcx);
        vcx.simulate_event(ScrollEvent { position: pos, delta: ScrollDelta::Pixels(point(px(0.0), px(5000.0))), ..Default::default() });
        draw(vcx);
        assert_eq!(group_y(vcx), px(0.0), "group scrolled back to its top");
        let top_before = list_y(vcx);
        let pos = at(vcx);
        vcx.simulate_event(ScrollEvent { position: pos, delta: ScrollDelta::Pixels(point(px(0.0), px(60.0))), ..Default::default() });
        draw(vcx);
        assert!(list_y(vcx) > top_before, "transcript should scroll up past the group's start: {top_before:?} -> {:?}", list_y(vcx));
    }

    #[gpui_kit::test]
    fn swarm_dock_opens_its_timeline_over_the_conversation(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::protocol::parse_line;
        use crate::code::session::CodeModel;
        use crate::code::state::{SwarmPick, now_ms};
        use crate::model::AppState;
        use gpui_kit::{AppContext, Modifiers};
        use serde_json::json;

        cx.update(gpui_kit::init);
        let t0 = now_ms() as i64 - 10 * 60_000;
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                for line in [
                    json!({"type":"user","text":"/swarm build it"}),
                    json!({"type":"task","id":"swarm-board:s1","agent":"swarm-board","title":"Web OS","description":"Build it, then verify.","tools":4,"status":"running"}),
                    json!({"type":"task","id":"w1","agent":"shell","title":"shell","status":"running","last":"Edit Desktop.tsx"}),
                    json!({"type":"task","id":"w2","agent":"verifier","title":"verifier","status":"waiting"}),
                    json!({"type":"task_log","id":"swarm-board:s1","posts":[
                        {"seq":1,"agent":"coordinator","kind":"brief","text":"@shell You own the shell.","time":"12:30:00","at":t0},
                        {"seq":2,"agent":"coordinator","kind":"brief","text":"@verifier You are QA. WAIT for `[ready-for-verify]` from @shell.","time":"12:30:01","at":t0 + 1000},
                        {"seq":3,"agent":"shell","text":"@verifier [ready-for-verify] Scaffold builds.","time":"12:34:00","at":t0 + 4 * 60_000},
                        {"seq":4,"agent":"verifier","text":"@shell Is the taskbar meant to wrap?","time":"12:36:00","at":t0 + 6 * 60_000},
                    ]}),
                ] {
                    m.state.apply(parse_line(&line.to_string()).expect("an event"));
                }
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        draw(vcx);
        let dock = vcx.debug_bounds("sw-dock").expect("the swarm's line above the composer");
        assert!(vcx.debug_bounds("sw-view").is_none());
        vcx.simulate_click(dock.center(), Modifiers::default());
        draw(vcx);
        let card = vcx.debug_bounds("sw-view").expect("the timeline opens as a window over the conversation");
        let scrim = vcx.debug_bounds("sw-scrim").unwrap();
        assert!(scrim.size.width > card.size.width && scrim.size.height > card.size.height, "the conversation shows around it");
        assert!(vcx.debug_bounds("cw-transcript").is_some() && vcx.debug_bounds("sw-dock").is_some(), "the conversation stays behind it");
        for lane in ["sw-lane-coordinator", "sw-lane-shell", "sw-lane-verifier"] {
            assert!(vcx.debug_bounds(lane).is_some(), "{lane}");
        }
        let dot = vcx.debug_bounds("sw-dot-3").expect("the handoff's dot");
        vcx.simulate_click(dot.center(), Modifiers::default());
        draw(vcx);
        let pick = view.update(vcx, |v, cx| v.model.read(cx).state.swarm_view.clone().and_then(|v| v.pick));
        assert_eq!(pick, Some(SwarmPick::Post(3)));
        let lane = vcx.debug_bounds("sw-lane-verifier").unwrap();
        vcx.simulate_click(lane.center(), Modifiers::default());
        draw(vcx);
        let pick = view.update(vcx, |v, cx| v.model.read(cx).state.swarm_view.clone().and_then(|v| v.pick));
        assert_eq!(pick, Some(SwarmPick::Member("verifier".into())));
        let close = vcx.debug_bounds("sw-close").unwrap();
        vcx.simulate_click(close.center(), Modifiers::default());
        draw(vcx);
        assert!(vcx.debug_bounds("sw-view").is_none() && vcx.debug_bounds("sw-dock").is_some(), "back to the conversation");
        // Esc and a click beside the window close it too.
        vcx.simulate_click(dock.center(), Modifiers::default());
        draw(vcx);
        vcx.simulate_keystrokes("escape");
        draw(vcx);
        assert!(vcx.debug_bounds("sw-view").is_none(), "Esc closes it");
        vcx.simulate_click(dock.center(), Modifiers::default());
        draw(vcx);
        let scrim = vcx.debug_bounds("sw-scrim").unwrap();
        vcx.simulate_click(scrim.origin + gpui_kit::point(gpui_kit::px(4.0), gpui_kit::px(4.0)), Modifiers::default());
        draw(vcx);
        assert!(vcx.debug_bounds("sw-view").is_none(), "a click beside it closes it");

        // Finished, the line is a receipt until dismissed.
        // Notified, as the session's events are: GPUI Fast (Windows) redraws only views that changed.
        view.update(vcx, |v, cx| {
            v.model.update(cx, |m, cx| {
                for line in [json!({"type":"task","id":"w1","status":"completed"}), json!({"type":"task","id":"w2","status":"completed"}), json!({"type":"task","id":"swarm-board:s1","status":"completed"})] {
                    m.state.apply(parse_line(&line.to_string()).expect("an event"));
                }
                cx.notify();
            });
            cx.notify();
        });
        draw(vcx);
        let x = vcx.debug_bounds("sw-dock-x").expect("a finished swarm's receipt can be dismissed");
        vcx.simulate_click(x.center(), Modifiers::default());
        draw(vcx);
        assert!(vcx.debug_bounds("sw-dock").is_none());
    }

    #[gpui_kit::test]
    fn the_hosts_card_is_the_conversations_last_row(cx: &mut gpui_kit::TestAppContext) {
        use super::{CodeView, DisplayRow, Tail};
        use crate::code::protocol::parse_line;
        use crate::code::session::CodeModel;
        use crate::model::AppState;
        use gpui_kit::{AppContext, InteractiveElement, IntoElement, ParentElement, Styled};
        use serde_json::json;

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                for line in [json!({"type":"user","text":"one"}), json!({"type":"text","id":"m1","text":"Drafted it"})] {
                    m.state.apply(parse_line(&line.to_string()).expect("an event"));
                }
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        let clicked = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = clicked.clone();
        let tail: Tail = std::rc::Rc::new(move |_| {
            let count = count.clone();
            Some(gpui_kit::div().id("card").debug_selector(|| "card".into()).h(gpui_kit::px(80.0)).child("Send")
                .on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, _| count.set(count.get() + 1)).into_any_element())
        });
        view.update(vcx, |v, cx| v.set_tail(Some((1, tail)), cx));
        draw(vcx);
        assert!(view.update(vcx, |v, _| matches!(v.rows.last(), Some(DisplayRow::Tail { sig: 1 })) && v.rows.len() > 1));
        let card = vcx.debug_bounds("card").expect("it's drawn");
        assert!(card.top() >= vcx.debug_bounds("cw-row-0").unwrap().bottom(), "below the messages, not over them");
        vcx.simulate_click(card.center(), gpui_kit::Modifiers::default());
        assert_eq!(clicked.get(), 1);
        view.update(vcx, |v, cx| v.set_tail(None, cx));
        draw(vcx);
        assert!(vcx.debug_bounds("card").is_none());
    }

    #[gpui_kit::test]
    fn swarm_messages_tab_scrolls_when_posts_overflow(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::protocol::parse_line;
        use crate::code::session::CodeModel;
        use crate::code::state::now_ms;
        use crate::model::AppState;
        use gpui_kit::{AppContext, Modifiers, ScrollDelta, ScrollEvent, point, px};
        use serde_json::json;

        cx.update(gpui_kit::init);
        let t0 = now_ms() as i64 - 4 * 60_000;
        let long_body = "line one\nline two\nline three\nline four";
        let mut posts = vec![json!({"seq":1,"agent":"coordinator","kind":"brief","text":"@shell You own the shell.","time":"12:30:00","at":t0})];
        for seq in 2..=14 {
            posts.push(json!({
                "seq": seq,
                "agent": if seq % 2 == 0 { "shell" } else { "verifier" },
                "text": format!("Post {seq}\n{long_body}"),
                "time": format!("12:30:{seq:02}"),
                "at": t0 + seq * 1000,
            }));
        }
        let (_view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                for line in [
                    json!({"type":"user","text":"/swarm scroll test"}),
                    json!({"type":"task","id":"swarm-board:s1","agent":"swarm-board","title":"Scroll Test","description":"Verify messages scroll.","tools":1,"status":"running"}),
                    json!({"type":"task","id":"w1","agent":"shell","title":"shell","status":"running"}),
                    json!({"type":"task","id":"w2","agent":"verifier","title":"verifier","status":"waiting"}),
                    json!({"type":"task_log","id":"swarm-board:s1","posts": posts}),
                ] {
                    m.state.apply(parse_line(&line.to_string()).expect("an event"));
                }
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        draw(vcx);
        let dock = vcx.debug_bounds("sw-dock").expect("swarm dock");
        vcx.simulate_click(dock.center(), Modifiers::default());
        draw(vcx);
        let tab = vcx.debug_bounds("sw-tab-messages").expect("Messages tab");
        vcx.simulate_click(tab.center(), Modifiers::default());
        draw(vcx);
        let msgs = vcx.debug_bounds("sw-msgs").expect("Messages scroll container");
        let before = vcx.debug_bounds("sw-more-2").expect("first overflowing post More button").origin.y;
        vcx.simulate_event(ScrollEvent { position: msgs.center(), delta: ScrollDelta::Pixels(point(px(0.0), px(-240.0))), ..Default::default() });
        draw(vcx);
        let after = vcx.debug_bounds("sw-more-2").expect("first overflowing post More button after scroll").origin.y;
        assert!(after < before, "sw-msgs should scroll down when posts overflow: {before:?} -> {after:?}");
    }

    #[gpui_kit::test]
    fn subagents_are_one_row_per_turn_that_opens_a_read_only_chat(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::protocol::parse_line;
        use crate::code::session::CodeModel;
        use crate::model::AppState;
        use gpui_kit::AppContext;
        use serde_json::json;

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                for line in [
                    json!({"type":"user","text":"one"}),
                    json!({"type":"task","id":"a1","agent":"Explore","description":"Map the repo","prompt":"Map it","status":"running","tools":3}),
                    json!({"type":"task","id":"a2","agent":"Explore","parent":"a1","description":"Read the docs","status":"done"}),
                    json!({"type":"text","id":"m1","text":"Started them"}),
                    json!({"type":"user","text":"two"}),
                    json!({"type":"task","id":"b1","agent":"general","description":"Fix it","status":"done"}),
                    json!({"type":"sub","task":"a1","event":{"type":"text","id":"s1","text":"Looking around"}}),
                ] {
                    m.state.apply(parse_line(&line.to_string()).expect("an event"));
                }
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        draw(vcx);
        let turns: Vec<String> = view.update(vcx, |v, _| v.rows.iter().filter_map(|r| match r {
            super::DisplayRow::SubThreads { key, card } => Some(format!("{key}:{}", card.rows.len())),
            _ => None,
        }).collect());
        assert_eq!(turns.len(), 2, "one row per turn that has subagents: {turns:?}");
        assert!(turns[0].ends_with(":2") && turns[1].ends_with(":1"), "{turns:?}");
        let rows = view.update(vcx, |v, _| v.rows.iter().map(|r| matches!(r, super::DisplayRow::SubThreads { .. })).collect::<Vec<_>>());
        assert!(rows.iter().position(|sub| *sub).unwrap() < rows.len() - 2, "the first turn's row stays with its turn: {rows:?}");
        assert!(vcx.debug_bounds("cw-agents-head").is_none(), "no second card above the composer");
        assert!(vcx.debug_bounds("sub-row-a1").is_none(), "collapsed until the user opens it");

        let first = turns[0].rsplit_once(':').unwrap().0.to_string();
        view.update(vcx, |v, cx| v.toggle(&first, false, cx));
        draw(vcx);
        assert!(vcx.debug_bounds("sub-row-a1").is_some() && vcx.debug_bounds("sub-row-a2").is_some());
        assert!(vcx.debug_bounds("sub-stop-a1").is_some() && vcx.debug_bounds("sub-stop-a2").is_none(), "only a running one stops");

        // What a subagent asks shows on its row; only the very request it showed is approved there.
        let ask = |vcx: &mut gpui_kit::VisualTestContext, id: &str, tool: &str, title: &str| {
            let line = json!({"type":"approval","id":id,"tool":tool,"title":title,"detail":title,"task":"a1"}).to_string();
            view.update(vcx, |v, cx| v.model.update(cx, |m, cx| { m.state.apply(parse_line(&line).expect("an event")); cx.notify(); }));
        };
        let pending = |vcx: &mut gpui_kit::VisualTestContext| view.update(vcx, |v, cx| v.model.read(cx).state.approvals.len());
        ask(vcx, "p1", "Read", "a.rs");
        draw(vcx);
        assert!(vcx.debug_bounds("sub-approve-a1").is_some());
        view.update_in(vcx, |v, window, cx| v.approve_sub("a1", "gone", window, cx));
        assert_eq!((pending(vcx), view.update(vcx, |v, _| v.sub.clone())), (1, Some("a1".to_string())), "a stale click approves nothing, it shows what is asked");
        view.update_in(vcx, |v, window, cx| v.open_sub(None, window, cx));
        view.update_in(vcx, |v, window, cx| v.approve_sub("a1", "p1", window, cx));
        assert_eq!(pending(vcx), 0);
        ask(vcx, "p2", "Bash", "rm -rf build");
        view.update_in(vcx, |v, window, cx| v.approve_sub("a1", "p2", window, cx));
        assert_eq!((pending(vcx), view.update(vcx, |v, _| v.sub.clone())), (1, Some("a1".to_string())), "a destructive one needs the full card");
        view.update(vcx, |v, cx| v.model.update(cx, |m, cx| { m.state.approvals.clear(); cx.notify(); }));
        view.update_in(vcx, |v, window, cx| v.open_sub(None, window, cx));

        view.update_in(vcx, |v, window, cx| v.open_sub(Some("a1".into()), window, cx));
        draw(vcx);
        assert!(vcx.debug_bounds("cw-sub-back").is_some() && vcx.debug_bounds("cw-sub-stop").is_some());
        assert!(view.update_in(vcx, |v, window, cx| v.sub_focused(window, cx)), "keys go to the subagent's chat");
        let nested = view.update(vcx, |v, _| v.rows.iter().any(|r| matches!(r, super::DisplayRow::SubThreads { card, .. } if card.rows.len() == 1)));
        assert!(nested, "the ones it started are listed inside it");

        // In a host with a breadcrumb the chat has no header of its own, and says what to show.
        view.update(vcx, |v, cx| { v.host_header = true; cx.notify(); });
        draw(vcx);
        assert!(vcx.debug_bounds("cw-sub-back").is_none() && vcx.debug_bounds("cw-sub-stop").is_none());
        let crumb = view.update(vcx, |v, cx| v.sub_crumb(crate::theme::colors("dark"), cx).map(|s| (s.parent, s.name.is_empty())));
        assert_eq!(crumb, Some((None, false)));
        view.update(vcx, |v, cx| { v.host_header = false; cx.notify(); });

        view.update_in(vcx, |v, window, cx| v.open_sub(Some("a2".into()), window, cx));
        draw(vcx);
        assert!(vcx.debug_bounds("cw-sub-stop").is_none(), "a finished one has nothing to stop");
        let parent = view.update(vcx, |v, cx| v.sub_crumb(crate::theme::colors("dark"), cx).and_then(|s| s.parent));
        assert_eq!(parent.map(|p| p.0), Some("a1".to_string()), "a nested one's breadcrumb names its parent");
        vcx.simulate_keystrokes("escape");
        assert_eq!(view.update(vcx, |v, _| v.sub.clone()), Some("a1".to_string()), "back to its parent first");
        vcx.simulate_keystrokes("escape");
        draw(vcx);
        assert_eq!(view.update(vcx, |v, _| v.sub.clone()), None);
        assert!(vcx.debug_bounds("cw-sub-back").is_none());
    }

    /// The rows of a chat: `S2` a sub-threads row of two, `turn` a fold, else the item's key.
    fn rows_with_subs(st: &crate::code::state::CodeState, panes: Option<&crate::ui::root::thread_view::SubThreadsCard>, compact: bool) -> Vec<String> {
        let rows = super::build_display_rows(&st.items, st.busy, compact);
        let rows = super::collapse_turns(&st.items, rows, st.busy, &st.turn_times, &Default::default());
        super::place_sub_rows(&st.items, rows, crate::ui::root::thread_view::turn_cards(st, panes, 10_000)).iter().map(|r| match r {
            super::DisplayRow::SubThreads { card, .. } => format!("S{}", card.rows.len()),
            super::DisplayRow::Turn { .. } => "turn".into(),
            super::DisplayRow::Item(i) if matches!(st.items[*i], crate::code::state::Item::User { .. }) => "user".into(),
            r => r.key(&st.items).to_string(),
        }).collect()
    }

    #[test]
    fn a_sub_agents_row_stays_where_it_started() {
        use crate::code::{protocol::parse_line, state::CodeState};
        use serde_json::json;
        let mut st = CodeState::default();
        let feed = |st: &mut CodeState, v: serde_json::Value| { st.apply(parse_line(&v.to_string()).expect("an event")); };
        feed(&mut st, json!({"type":"user","text":"go"}));
        st.busy = true;
        for id in ["t1", "t2"] {
            feed(&mut st, json!({"type":"tool_start","id":id,"name":"Task","title":id}));
        }
        for (id, tool) in [("a", "t1"), ("b", "t2")] {
            feed(&mut st, json!({"type":"task","id":id,"tool_id":tool,"agent":"Explore","status":"running"}));
        }
        assert_eq!(rows_with_subs(&st, None, true), ["user", "wg-t1", "S2"]);
        feed(&mut st, json!({"type":"text","id":"m1","text":"Meanwhile"}));
        feed(&mut st, json!({"type":"tool_start","id":"t3","name":"Bash","title":"ls"}));
        assert_eq!(rows_with_subs(&st, None, true), ["user", "wg-t1", "S2", "m1", "wg-t3"], "the transcript goes on below it");
        assert_eq!(rows_with_subs(&st, None, false)[..5], ["user", "t1", "t2", "S2", "m1"], "calls in a row share one row");
        feed(&mut st, json!({"type":"text","id":"m2","text":"One more"}));
        feed(&mut st, json!({"type":"task","id":"c","agent":"Explore","status":"running"}));
        feed(&mut st, json!({"type":"text","id":"m3","text":"Done"}));
        assert_eq!(rows_with_subs(&st, None, true), ["user", "wg-t1", "S2", "m1", "t3", "m2", "S1", "m3", "cw-working"], "a later one gets its own row");
        st.busy = false;
        assert_eq!(rows_with_subs(&st, None, true), ["user", "turn", "S3", "m3"], "a folded turn keeps them in one row under its fold");
    }

    #[test]
    fn a_sub_agent_panes_row_stays_where_it_started() {
        use crate::code::{protocol::parse_line, state::CodeState};
        use crate::model::AgentStatus;
        use crate::ui::root::thread_view::{SubThreadRow, SubThreadsCard};
        use serde_json::json;
        let row = |id: &str| SubThreadRow { pane_id: id.into(), name: id.into(), model_name: String::new(), mark: String::new(), status: AgentStatus::Working, detail: String::new(), asks: false, diff: None, action: None, sub: None, machine: None };
        let card = SubThreadsCard { task_id: "t".into(), rows: vec![row("p1"), row("p2")], elapsed: String::new(), waiting_line: None, has_asks: false, working_count: 2 };
        let mut st = CodeState::default();
        let feed = |st: &mut CodeState, v: serde_json::Value| { st.apply(parse_line(&v.to_string()).expect("an event")); };
        st.place_panes(["p1"].into_iter());
        assert!(st.pane_spots.is_empty(), "not before the chat has loaded");
        feed(&mut st, json!({"type":"user","text":"go"}));
        feed(&mut st, json!({"type":"text","id":"m1","text":"Starting one"}));
        st.pane_started("p1");
        feed(&mut st, json!({"type":"user","text":"more"}));
        feed(&mut st, json!({"type":"text","id":"m2","text":"Sure"}));
        st.place_panes(["p1", "p2"].into_iter());
        feed(&mut st, json!({"type":"user","text":"and now"}));
        assert_eq!(rows_with_subs(&st, Some(&card), true), ["user", "m1", "S1", "user", "m2", "S1", "user"]);
    }

    #[gpui_kit::test]
    fn the_sub_threads_card_is_collapsed_until_clicked_and_stays_as_left(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::model::{AgentStatus, AppState};
        use crate::ui::root::thread_view::{SubThreadRow, SubThreadsCard};
        use gpui_kit::AppContext;

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| CodeModel::for_test(app.clone()));
            CodeView::new(model, app, window, cx)
        });
        let row = |id: &str, status: AgentStatus, asks: bool| SubThreadRow { pane_id: id.into(), name: id.into(), model_name: String::new(), mark: String::new(), status, detail: String::new(), asks, diff: None, action: None, sub: None, machine: None };
        let card = |rows: Vec<SubThreadRow>| SubThreadsCard { task_id: "t1".into(), rows, elapsed: "5s".into(), waiting_line: None, has_asks: false, working_count: 1 };
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        view.update(vcx, |v, cx| v.set_sub_threads(Some(card(vec![row("a", AgentStatus::Working, false), row("b", AgentStatus::NeedsInput, true)])), cx));
        draw(vcx);
        draw(vcx);
        assert!(vcx.debug_bounds("sub-threads-t1-head").is_some(), "header");
        assert!(vcx.debug_bounds("sub-threads-t1-row-0").is_none(), "collapsed, though one is working and one asks");
        view.update(vcx, |v, cx| v.toggle("sub-threads-t1", false, cx));
        draw(vcx);
        assert!(vcx.debug_bounds("sub-threads-t1-row-1").is_some(), "opened by the user");
        view.update(vcx, |v, cx| v.set_sub_threads(Some(card(vec![row("a", AgentStatus::Done, false), row("b", AgentStatus::Working, false), row("c", AgentStatus::Working, false)])), cx));
        draw(vcx);
        assert!(vcx.debug_bounds("sub-threads-t1-row-2").is_some(), "stays open while it changes");
        view.update(vcx, |v, cx| v.toggle("sub-threads-t1", true, cx));
        view.update(vcx, |v, cx| v.set_sub_threads(Some(card(vec![row("a", AgentStatus::Working, false), row("b", AgentStatus::NeedsInput, true)])), cx));
        draw(vcx);
        assert!(vcx.debug_bounds("sub-threads-t1-row-0").is_none(), "a new status doesn't open it");
    }

    #[gpui_kit::test]
    fn a_long_replayed_history_keeps_frames_short_while_it_fills_in(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::{CodeModel, replayed_history};
        use crate::model::AppState;
        use gpui_kit::AppContext;
        use std::time::{Duration, Instant};

        cx.update(gpui_kit::init);
        // Painted once per process the first time a chat works (seconds unoptimized): not the replay's.
        let _ = (crate::ui::nebula::working_frames(false), crate::ui::nebula::working_frames(true));
        let mut model = None;
        let (_view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let m = cx.new(|_| CodeModel::for_test(app.clone()));
            model = Some(m.clone());
            CodeView::new(m, app, window, cx)
        });
        let model = model.unwrap();
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            let started = Instant::now();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            started.elapsed()
        };
        draw(vcx);
        // A remote chat's whole past arriving at once (a host that doesn't send it in parts).
        let history = replayed_history(150);
        let started = Instant::now();
        vcx.update(|_, cx| model.update(cx, |m, cx| m.feed_for_test(history, cx)));
        let mut frames = vec![started.elapsed() + draw(vcx)];
        let mut shown = vec![model.read_with(vcx, |m, _| m.state.items.len())];
        while vcx.update(|_, cx| model.update(cx, |m, _| m.replaying())) {
            let started = Instant::now();
            vcx.executor().advance_clock(Duration::from_millis(4));
            vcx.run_until_parked();
            let slice = started.elapsed();
            frames.push(slice + draw(vcx));
            shown.push(model.read_with(vcx, |m, _| m.state.items.len()));
            assert!(frames.len() < 10_000);
        }
        let longest = *frames.iter().max().unwrap();
        let total: Duration = frames.iter().sum();
        println!("in slices: {} frames (slice + draw), longest {longest:?}, all {total:?}; items shown per frame: {shown:?}; frames {frames:?}", frames.len());
        assert!(frames.len() > 3, "filled in over several frames");
        assert!(shown.windows(2).all(|w| w[0] <= w[1]), "only grows");
        assert!(shown[0] > 0 && shown[0] < *shown.last().unwrap(), "the first frame shows some of it");
        // Unoptimized test build: generous, but far from the seconds it froze before.
        assert!(longest < Duration::from_millis(250), "longest frame {longest:?}");
        assert!(vcx.debug_bounds("cw-composer-card").is_some());

        // The same history applied in one go (as before): one frame for all of it.
        let mut again = None;
        let (_view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let m = cx.new(|_| CodeModel::for_test(app.clone()));
            again = Some(m.clone());
            CodeView::new(m, app, window, cx)
        });
        let again = again.unwrap();
        draw(vcx);
        let started = Instant::now();
        vcx.update(|_, cx| again.update(cx, |m, cx| {
            m.feed_for_test(replayed_history(150), cx);
            m.apply_all_for_test(cx);
        }));
        let at_once = started.elapsed() + draw(vcx);
        println!("applied at once: one frame of {at_once:?}");
        assert_eq!(again.read_with(vcx, |m, _| m.state.items.len()), *shown.last().unwrap());
    }

    #[gpui_kit::test]
    fn a_new_chat_is_docked_with_its_setup_as_the_first_message(cx: &mut gpui_kit::TestAppContext) {
        use super::{CodeView, DisplayRow};
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::{AppContext, px};
        use winfer_core::setup::{SetupPhase, ThreadSetup};

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| CodeModel::for_test(app.clone()));
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        draw(vcx);
        let height = vcx.update(|window, _| window.viewport_size().height);
        let docked = |vcx: &mut gpui_kit::VisualTestContext| {
            let card = vcx.debug_bounds("cw-composer-card").expect("composer card rendered");
            assert!(card.bottom() > height - px(40.0), "docked: {card:?} in {height:?}");
        };
        docked(vcx);
        assert!(vcx.debug_bounds("cw-row-0").is_none(), "no setup, no rows");

        let set = |vcx: &mut gpui_kit::VisualTestContext, setup: ThreadSetup| {
            view.update(vcx, |v, cx| {
                let pane = v.model.read(cx).pane_id.clone();
                v.app.update(cx, |s, cx| { s.pane_setups.insert(pane, setup); cx.notify(); });
                cx.notify();
            });
        };
        let mut setup = ThreadSetup::new_worktree("/r/quizzy", 0);
        setup.phase = SetupPhase::Done;
        setup.collapsed = true;
        set(vcx, setup.clone());
        draw(vcx);
        docked(vcx);
        let transcript = vcx.debug_bounds("cw-transcript").expect("transcript");
        let first = vcx.debug_bounds("cw-row-0").expect("the setup row");
        assert!(transcript.bottom() - first.bottom() < px(2.0), "messages start from the bottom: {first:?} in {transcript:?}");
        assert!(view.update(vcx, |v, _| matches!(v.rows.as_slice(), [DisplayRow::Setup { .. }])));

        // The first message takes the finished setup and the start-up notices with it.
        view.update(vcx, |v, cx| v.model.update(cx, |m, cx| {
            m.state.items.push(Item::Text { key: "n".into(), text: "Starting up".into(), streaming: false });
            m.state.items.push(Item::User { key: "u".into(), text: "hi".into(), at: 1, images: vec![] });
            cx.notify();
        }));
        draw(vcx);
        assert!(view.update(vcx, |v, _| matches!(v.rows.as_slice(), [DisplayRow::Item(1)])));
        view.update(vcx, |v, cx| v.model.update(cx, |m, cx| {
            m.state.items.clear();
            cx.notify();
        }));
        draw(vcx);

        // /clear takes the finished setup with it.
        view.update(vcx, |v, cx| v.model.update(cx, |m, cx| {
            m.state.clears += 1;
            cx.notify();
        }));
        draw(vcx);
        assert!(view.update(vcx, |v, cx| v.app.read(cx).pane_setups.is_empty()));
        assert!(vcx.debug_bounds("cw-row-0").is_none(), "cleared: no setup row");

        // Failed and expanded it is taller; messages follow it.
        setup.phase = SetupPhase::Failed;
        setup.collapsed = false;
        set(vcx, setup);
        view.update(vcx, |v, cx| v.model.update(cx, |m, cx| {
            m.state.items.push(Item::Text { key: "t".into(), text: "Hello".into(), streaming: false });
            cx.notify();
        }));
        draw(vcx);
        let card = vcx.debug_bounds("cw-row-0").expect("the setup row");
        assert!(card.size.height > first.size.height, "{card:?} / {first:?}");
        assert!(vcx.debug_bounds("cw-row-1").expect("the message").top() >= card.bottom() - px(1.0));
        docked(vcx);
    }

    #[test]
    fn a_usage_limit_is_said_once() {
        use super::{limit_facts, without_limit_repeats};
        use crate::code::state::Item;

        let user = |k: &str| Item::User { key: k.into(), text: "go".into(), images: Vec::new(), at: 0 };
        let said = |k: &str, text: &str| Item::Text { key: k.into(), text: text.into(), streaming: false };
        let note = |k: &str, text: &str, error: bool| Item::Notice { key: k.into(), text: text.into(), error };
        let keys = |items: Vec<Item>| items.iter().map(|i| i.key().to_string()).collect::<Vec<_>>();
        let items = vec![
            user("u"),
            said("work", "Looking."),
            said("reply", "You've hit your 5-hour limit · resets 11:30pm"),
            note("pause", "Out of usage. Paused: the limit resets in 1h 40m, then this session continues.", false),
            note("queued", "Queued until the usage limit resets (1 waiting).", false),
            note("other", "API Error: 500", true),
        ];
        assert_eq!(keys(without_limit_repeats(items.clone(), true, true)), ["u", "work", "other"], "the block says it");
        assert_eq!(keys(without_limit_repeats(items.clone(), false, false)), ["u", "work", "reply", "queued", "other"], "afterwards the reply is the record");
        assert_eq!(limit_facts(&items), ("Stopped at the 5h limit", false));

        // No reply to stand for it: once over, the notice is the only record.
        let bare = vec![user("u"), note("pause", "Out of usage. Paused: the limit's reset time isn't known, so winfer tries again in 5m.", false)];
        assert_eq!(keys(without_limit_repeats(bare.clone(), true, false)), ["u"]);
        assert_eq!(keys(without_limit_repeats(bare.clone(), false, false)), ["u", "pause"]);
        assert_eq!(limit_facts(&bare), ("Out of usage", true));

        // A limit with no block (not waiting for it) keeps its error.
        let error = vec![user("u"), note("err", "You've hit your weekly limit", true)];
        assert_eq!(keys(without_limit_repeats(error, false, false)), ["u", "err"]);
    }

    #[gpui_kit::test]
    fn composer_attachments_grow_composer_and_shift_transcript_without_overlap(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::code::state::{Attachment, Item};
        use crate::model::AppState;
        use base64::Engine;
        use gpui_kit::{AppContext, px};

        let mut png_bytes = Vec::new();
        image::DynamicImage::new_rgba8(4, 4)
            .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                let mut items = vec![Item::Text { key: "u0".into(), text: "earlier text".into(), streaming: false }];
                for i in 0..14 {
                    items.push(Item::Text {
                        key: format!("fill-{i}"),
                        text: format!("Filler message {i}\n\nSecond paragraph of filler message {i}."),
                        streaming: false,
                    });
                }
                items.push(Item::Text {
                    key: "last".into(),
                    text: "Final assistant message right above the composer.".into(),
                    streaming: false,
                });
                m.state.items = items;
                m
            });
            CodeView::new(model, app, window, cx)
        });

        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };

        draw(vcx);
        draw(vcx);

        let card_0 = vcx.debug_bounds("cw-composer-card").expect("composer card rendered");
        let tr_0 = vcx.debug_bounds("cw-transcript").expect("transcript rendered");
        let last_0 = vcx.debug_bounds("cw-row-15").expect("last transcript row rendered");
        assert!(tr_0.bottom() <= card_0.top(), "initial transcript bottom should sit above composer");
        assert!(last_0.bottom() <= card_0.top(), "initial last row should sit above composer");

        // 1. Attach one image: composer grows in-flow, transcript shrinks, last row shifts up without overlap.
        let one = png_b64.clone();
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, _| {
                    m.attachments.push(Attachment { data: one, mime: "image/png".into(), name: "shot-0.png".into(), path: None });
                });
                cx.notify();
            });
        });
        draw(vcx);
        draw(vcx);

        let card_1 = vcx.debug_bounds("cw-composer-card").expect("composer card rendered with 1 attachment");
        let att_1 = vcx.debug_bounds("cw-attachments").expect("attachments container rendered");
        let tr_1 = vcx.debug_bounds("cw-transcript").expect("transcript rendered with 1 attachment");
        let last_1 = vcx.debug_bounds("cw-row-15").expect("last row rendered with 1 attachment");

        let delta_1 = card_1.size.height - card_0.size.height;
        assert!(delta_1 >= px(48.0), "composer should grow by at least 48px for image thumbnail, got {delta_1:?}");
        assert!(
            att_1.top() >= card_1.top() && att_1.bottom() <= card_1.bottom(),
            "attachments must be contained inside composer card: att={att_1:?}, card={card_1:?}"
        );
        let tr_shrink_1 = tr_0.size.height - tr_1.size.height;
        assert!(
            (tr_shrink_1 - delta_1).abs() <= px(1.0),
            "transcript should shrink by composer growth: delta={delta_1:?}, shrink={tr_shrink_1:?}"
        );
        assert!(tr_1.bottom() <= card_1.top(), "transcript must not overlap composer: tr={tr_1:?}, card={card_1:?}");
        assert!(
            last_1.bottom() < last_0.bottom() - px(40.0),
            "last row should shift upward: before={last_0:?}, after={last_1:?}"
        );
        assert!(last_1.bottom() <= card_1.top(), "last row must stay above composer: last={last_1:?}, card={card_1:?}");

        // 2. Attach enough images to wrap onto multiple rows: composer grows again, transcript shrinks with no overlap.
        let total_to_wrap = (f32::from(card_1.size.width) / 48.0).ceil() as usize + 4;
        let more = png_b64.clone();
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, _| {
                    for i in 1..total_to_wrap {
                        m.attachments.push(Attachment { data: more.clone(), mime: "image/png".into(), name: format!("shot-{i}.png"), path: None });
                    }
                });
                cx.notify();
            });
        });
        draw(vcx);
        draw(vcx);

        let card_2 = vcx.debug_bounds("cw-composer-card").expect("composer card rendered with wrapped attachments");
        let att_2 = vcx.debug_bounds("cw-attachments").expect("wrapped attachments container rendered");
        let tr_2 = vcx.debug_bounds("cw-transcript").expect("transcript rendered with wrapped attachments");
        let last_2 = vcx.debug_bounds("cw-row-15").expect("last row rendered with wrapped attachments");

        let delta_2 = card_2.size.height - card_1.size.height;
        assert!(delta_2 >= px(48.0), "wrapping onto another row should grow composer further, got {delta_2:?}");
        assert!(
            att_2.top() >= card_2.top() && att_2.bottom() <= card_2.bottom(),
            "wrapped attachments must stay inside composer card: att={att_2:?}, card={card_2:?}"
        );
        let tr_shrink_2 = tr_1.size.height - tr_2.size.height;
        assert!(
            (tr_shrink_2 - delta_2).abs() <= px(1.0),
            "transcript should shrink by wrapped composer growth: delta={delta_2:?}, shrink={tr_shrink_2:?}"
        );
        assert!(tr_2.bottom() <= card_2.top(), "transcript must not overlap wrapped composer: tr={tr_2:?}, card={card_2:?}");
        assert!(
            last_2.bottom() < last_1.bottom() - px(40.0),
            "last row should shift upward further on wrapped attachments: before={last_1:?}, after={last_2:?}"
        );
        assert!(last_2.bottom() <= card_2.top(), "last row must stay above wrapped composer: last={last_2:?}, card={card_2:?}");

        // 3. Clearing attachments restores composer and transcript heights.
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, _| m.attachments.clear());
                cx.notify();
            });
        });
        draw(vcx);
        draw(vcx);

        let card_3 = vcx.debug_bounds("cw-composer-card").expect("composer card rendered after clear");
        let tr_3 = vcx.debug_bounds("cw-transcript").expect("transcript rendered after clear");
        assert!(
            (card_3.size.height - card_0.size.height).abs() <= px(1.0),
            "composer height should restore after clearing attachments: before={card_0:?}, after={card_3:?}"
        );
        assert!(
            (tr_3.size.height - tr_0.size.height).abs() <= px(1.0),
            "transcript height should restore after clearing attachments: before={tr_0:?}, after={tr_3:?}"
        );
        assert!(vcx.debug_bounds("cw-attachments").is_none());
    }

    #[gpui_kit::test]
    fn ultracode_aurora_animates_distinct_frames_inside_parent_view(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::code::state::Sheet;
        use crate::model::AppState;
        use crate::ui::nebula;
        use gpui_kit::{AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div};
        use std::collections::HashSet;
        use std::time::{Duration, Instant};

        struct Host {
            child: Entity<CodeView>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.child.clone())
            }
        }

        cx.update(gpui_kit::init);
        nebula::warm_ultracode(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        while nebula::ultracode_sequence(false).frame_count() < nebula::ULTRA_FRAMES {
            assert!(Instant::now() < deadline, "ultracode sequence bake timed out");
            std::thread::sleep(Duration::from_millis(5));
        }

        let (host, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.state.session = Some("s".into());
                m.state.model = "claude/sonnet".into();
                m.state.ultracode = false;
                m
            });
            let child = cx.new(|cx| CodeView::new(model, app, window, cx));
            Host { child }
        });
        vcx.run_until_parked();

        let view = vcx.read(|cx| host.read(cx).child.clone());
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.set_sheet(Some(Sheet::Effort), cx);
                v.toggle_ultracode(cx);
            });
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();

        let _ = super::super::code_pickers::take_ultra_paint_log();
        let mut composer_frames = HashSet::new();
        let mut card_frames = HashSet::new();
        for _ in 0..12 {
            vcx.background_executor.advance_clock(Duration::from_millis(50));
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            for (id, frame_idx, bounds) in super::super::code_pickers::take_ultra_paint_log() {
                assert!(
                    f32::from(bounds.size.width) > 20.0 && f32::from(bounds.size.height) > 10.0,
                    "aurora bounds for {id} must be non-zero, got {bounds:?}"
                );
                if id.as_ref() == "ultra-composer-aurora" {
                    composer_frames.insert(frame_idx);
                } else if id.as_ref() == "ultra-card-aurora-effort" {
                    card_frames.insert(frame_idx);
                }
            }
        }
        assert!(
            composer_frames.len() >= 8,
            "ultracode composer aurora must advance through many distinct frames (not stuck on 1-2), saw {:?}",
            composer_frames
        );
        assert!(
            card_frames.len() >= 8,
            "ultracode card aurora must advance through many distinct frames (not stuck on 1-2), saw {:?}",
            card_frames
        );

        // Wait past the 420ms elastic knob animation and verify the settled handle is evenly centered
        // vertically and horizontally inside the switch track.
        vcx.background_executor.advance_clock(Duration::from_millis(600));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let sw = vcx.debug_bounds("ultra-switch-effort").expect("ultracode switch rendered");
        let kn = vcx.debug_bounds("ultra-knob-effort").expect("ultracode knob rendered");
        let top_gap = f32::from(kn.top() - sw.top());
        let bot_gap = f32::from(sw.bottom() - kn.bottom());
        let right_gap = f32::from(sw.right() - kn.right());
        assert!(
            (top_gap - bot_gap).abs() <= 0.5,
            "switch knob must be vertically centered: top_gap={top_gap}, bot_gap={bot_gap} (sw={sw:?}, kn={kn:?})"
        );
        assert!(
            (right_gap - top_gap).abs() <= 0.5,
            "switch knob right margin must match vertical margin: right_gap={right_gap}, top_gap={top_gap} (sw={sw:?}, kn={kn:?})"
        );
    }

    #[gpui_kit::test]
    fn clicking_a_file_link_in_the_transcript_emits_open_link(cx: &mut gpui_kit::TestAppContext) {
        use super::{CodeView, OpenLink};
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::{AppContext, Modifiers, point, px};
        use std::{cell::RefCell, rc::Rc};

        let dir = std::env::temp_dir().join(format!("winfer-linkclick-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn a() {}").unwrap();
        let cwd = dir.to_str().unwrap().to_string();

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.state.cwd = Some(cwd.clone());
                m.state.items = vec![Item::Text { key: "a0".into(), text: "`src/a.rs:3` see".into(), streaming: false }];
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let got = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = got.clone();
        vcx.update(|_, cx| {
            cx.subscribe(&view, move |_, OpenLink(h), _| sink.borrow_mut().push(h.clone())).detach();
        });
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        let size = vcx.update(|window, _| window.viewport_size());
        let mut hit = None;
        let mut y = 4.0;
        while y < size.height / px(1.0) && hit.is_none() {
            let mut x = 8.0;
            while x < 400.0 && hit.is_none() {
                vcx.simulate_click(point(px(x), px(y)), Modifiers::default());
                if !got.borrow().is_empty() {
                    hit = Some(point(px(x), px(y)));
                }
                x += 6.0;
            }
            y += 6.0;
        }
        let hit = hit.expect("no OpenLink emitted by any click");
        // The way a real click goes: the view re-renders between the press and the release
        // (pressing focuses the pane, which refocuses the composer).
        got.borrow_mut().clear();
        vcx.simulate_mouse_down(hit, gpui_kit::MouseButton::Left, Modifiers::default());
        vcx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        for _ in 0..2 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        vcx.simulate_mouse_up(hit, gpui_kit::MouseButton::Left, Modifiers::default());
        assert!(!got.borrow().is_empty(), "a re-render between press and release swallowed the click");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[gpui_kit::test]
    fn sent_message_shows_with_background_notes_hidden(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::AppContext;

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| {
                let mut s = AppState::new();
                s.rest.insert("codeWeb".into(), serde_json::json!({ "showBgNotes": false }));
                s
            });
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                for i in 0..3 {
                    let text = format!("Background task bg{i} (`npm test`) exited with code 0 after 1s. No new output.");
                    m.state.items.push(Item::Notice { key: format!("n{i}"), text, error: false });
                }
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let model = vcx.read(|cx| view.read(cx).model.clone());
        vcx.update(|_, cx| model.update(cx, |m, cx| m.submit("hello", None, cx)));
        for _ in 0..2 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        let key = vcx.read(|cx| model.read(cx).state.items.last().expect("the sent message").key().to_string());
        let selector: &'static str = format!("cw-user-{key}").leak();
        assert!(vcx.debug_bounds(selector).is_some(), "the sent message isn't drawn");
    }

    #[gpui_kit::test]
    fn modal_sheet_blocks_scroll_zoom_and_composer_actions_behind_it(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::code::state::{Item, Sheet};
        use crate::model::AppState;
        use gpui_kit::{AppContext, Focusable, Modifiers, ScrollDelta, ScrollEvent, point, px};

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                for i in 0..24 {
                    m.state.items.push(Item::User { key: format!("u{i}"), text: format!("User message {i}"), images: Vec::new(), at: 0 });
                    m.state.items.push(Item::Text {
                        key: format!("a{i}"),
                        text: format!("Assistant reply {i}\n\nMore detail on line two for message {i}."),
                        streaming: false,
                    });
                }
                let long_log = (0..120).map(|i| format!("log line {i}: running background shell step")).collect::<Vec<_>>().join("\n");
                m.state.log_task = Some("bg-1".into());
                m.state.task_log = Some(("bg-1".into(), Some(long_log), None));
                m
            });
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        draw(vcx);

        let list_y = |vcx: &mut gpui_kit::VisualTestContext| vcx.read(|cx| view.read(cx).list.scroll_px_offset_for_scrollbar().y);
        let size = vcx.update(|window, _| window.viewport_size());
        let center = point(size.width * 0.5, size.height * 0.5);

        // Sanity check: before opening the modal, scrolling the chat pane moves the transcript.
        vcx.update(|window, cx| view.update(cx, |v, cx| v.focus_composer(window, cx)));
        draw(vcx);
        assert!(vcx.update(|window, cx| view.read(cx).input.read(cx).focus_handle(cx).is_focused(window)), "composer starts focused");
        let y_start = list_y(vcx);
        vcx.simulate_event(ScrollEvent { position: center, delta: ScrollDelta::Pixels(point(px(0.0), px(200.0))), ..Default::default() });
        draw(vcx);
        let y_scrolled = list_y(vcx);
        assert_ne!(y_scrolled, y_start, "transcript should scroll when no modal is open");

        // Open the background task/shell log modal (`Sheet::TaskLog`).
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_sheet(Some(Sheet::TaskLog), cx)));
        draw(vcx);

        // Focus must move out of the composer while the blocking modal is open.
        assert!(
            !vcx.update(|window, cx| view.read(cx).input.read(cx).focus_handle(cx).is_focused(window)),
            "composer must not stay focused behind a blocking modal sheet"
        );

        // Scroll past both ends of the task log body AND over the scrim corner: transcript must not move.
        let y_modal_open = list_y(vcx);
        for dy in [-3000.0, -3000.0, 5000.0, 5000.0] {
            vcx.simulate_event(ScrollEvent { position: center, delta: ScrollDelta::Pixels(point(px(0.0), px(dy))), ..Default::default() });
            draw(vcx);
            assert_eq!(list_y(vcx), y_modal_open, "transcript behind TaskLog modal must not scroll (dy={dy})");
        }
        let scrim_corner = point(px(12.0), px(12.0));
        vcx.simulate_event(ScrollEvent { position: scrim_corner, delta: ScrollDelta::Pixels(point(px(0.0), px(400.0))), ..Default::default() });
        draw(vcx);
        assert_eq!(list_y(vcx), y_modal_open, "scrolling on the modal scrim must not scroll the transcript behind it");

        // Ctrl/⌘ + wheel over the open modal must not zoom the chat behind it.
        let scale_before = vcx.read(|cx| view.read(cx).prefs(cx).0);
        vcx.simulate_event(ScrollEvent {
            position: center,
            delta: ScrollDelta::Pixels(point(px(0.0), px(120.0))),
            modifiers: Modifiers { platform: true, control: true, ..Default::default() },
            ..Default::default()
        });
        draw(vcx);
        assert_eq!(vcx.read(|cx| view.read(cx).prefs(cx).0), scale_before, "zoom wheel must not pass through a modal");

        // Pressing Escape closes the modal and restores composer focus.
        vcx.simulate_keystrokes("escape");
        draw(vcx);
        assert_eq!(vcx.read(|cx| view.read(cx).model.read(cx).state.sheet), None, "Escape should close TaskLog sheet");
        assert!(
            vcx.update(|window, cx| view.read(cx).input.read(cx).focus_handle(cx).is_focused(window)),
            "closing the modal should restore focus to the composer"
        );
    }

    #[gpui_kit::test]
    fn image_preview_zooms_drags_and_closes(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::model::AppState;
        use gpui_kit::{AppContext, Image, ImageFormat, Modifiers, MouseButton, ScrollDelta, ScrollEvent, point, px};

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| CodeModel::for_test(app.clone()));
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..3 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2000, 1500).write_to(&mut png, image::ImageFormat::Png).unwrap();
        draw(vcx);
        vcx.update(|window, cx| view.update(cx, |v, cx| v.focus_composer(window, cx)));
        vcx.update(|_, cx| view.update(cx, |v, cx| v.show_preview(std::sync::Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner())), cx)));
        draw(vcx);
        let bounds = vcx.debug_bounds("zoom-image").expect("the preview is shown");
        let center = bounds.center();
        let shown = |vcx: &mut gpui_kit::VisualTestContext| vcx.read(|cx| view.read(cx).preview.as_ref().map(|p| p.read(cx).shown()));

        vcx.simulate_event(ScrollEvent { position: center, delta: ScrollDelta::Lines(point(0.0, 3.0)), ..Default::default() });
        draw(vcx);
        let (zoom, pan) = shown(vcx).unwrap();
        assert!(zoom > 1.9, "the wheel zooms in: {zoom}");
        assert_eq!(pan, (0.0, 0.0));

        vcx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
        draw(vcx);
        let to = point(center.x + px(40.0), center.y + px(30.0));
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        draw(vcx);
        assert_eq!(shown(vcx).unwrap().1, (40.0, 30.0), "dragging moves the picture, and keeps it open");

        vcx.simulate_event(ScrollEvent { position: center, delta: ScrollDelta::Pixels(point(px(-10.0), px(-10.0))), ..Default::default() });
        assert_eq!(shown(vcx).unwrap().1, (30.0, 20.0), "a trackpad scrolls");

        vcx.simulate_keystrokes("0");
        draw(vcx);
        assert_eq!(shown(vcx).unwrap(), (1.0, (0.0, 0.0)));

        vcx.simulate_click(point(bounds.origin.x + px(4.0), bounds.origin.y + px(4.0)), Modifiers::default());
        draw(vcx);
        assert!(shown(vcx).is_none(), "a click beside the picture closes it");
    }

    #[gpui_kit::test]
    fn task_log_modal_starts_at_bottom_follows_new_output_and_shows_jump_button(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::protocol::Ev;
        use crate::code::session::CodeModel;
        use crate::code::state::Sheet;
        use crate::model::AppState;
        use gpui_kit::{AppContext, Modifiers, ScrollDelta, ScrollEvent, point, px};

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let model = cx.new(|_| CodeModel::for_test(app.clone()));
            CodeView::new(model, app, window, cx)
        });
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        let scroll_state = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.read(|cx| {
                let h = &view.read(cx).task_log_scroll.handle;
                (h.offset().y / px(1.0), h.max_offset().y / px(1.0))
            })
        };
        let make_log = |n: usize| (0..n).map(|i| format!("log line {i}: running background shell step")).collect::<Vec<_>>().join("\n");

        // 1. Open while log is still loading, then deliver initial long output: must land at the bottom.
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, cx| {
                    m.state.open_task_log("bg-1");
                    cx.notify();
                });
            });
        });
        draw(vcx);
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, cx| {
                    m.state.apply(Ev::TaskLog { id: "bg-1".into(), text: Some(make_log(120)), file: None, posts: None, tail: false });
                    cx.notify();
                });
            });
        });
        draw(vcx);

        let (y0, max0) = scroll_state(vcx);
        assert!(max0 > 100.0, "expected overflowing task log, got max_offset={max0}");
        assert!((y0 + max0).abs() <= 1.0, "task log must open at bottom: offset_y={y0}, max_y={max0}");
        assert!(vcx.debug_bounds("cw-task-log-jump").is_none(), "jump button must stay hidden at bottom");

        // 2. While pinned to the bottom, new log lines auto-scroll to the new bottom.
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, cx| {
                    m.state.apply(Ev::TaskLog { id: "bg-1".into(), text: Some(make_log(160)), file: None, posts: None, tail: false });
                    cx.notify();
                });
            });
        });
        draw(vcx);

        let (y1, max1) = scroll_state(vcx);
        assert!(max1 > max0 + 50.0, "appending lines should increase scroll height: {max0} -> {max1}");
        assert!((y1 + max1).abs() <= 1.0, "new log lines must auto-scroll to bottom: offset_y={y1}, max_y={max1}");
        assert!(vcx.debug_bounds("cw-task-log-jump").is_none(), "jump button stays hidden while following");

        // 3. Scrolling upwards detaches from bottom and shows the centered bottom jump button.
        let body = vcx.debug_bounds("cw-task-log-body").expect("task log body rendered");
        let body_center = body.center();
        vcx.simulate_event(ScrollEvent { position: body_center, delta: ScrollDelta::Pixels(point(px(0.0), px(300.0))), ..Default::default() });
        draw(vcx);

        let (y_up, max_up) = scroll_state(vcx);
        assert!(y_up > -max_up + 50.0, "scrolling up should move away from bottom: offset_y={y_up}, max_y={max_up}");
        let jump = vcx.debug_bounds("cw-task-log-jump").expect("jump button must appear when scrolled up");
        let body_cx = f32::from(body.center().x);
        let jump_cx = f32::from(jump.center().x);
        assert!((body_cx - jump_cx).abs() <= 2.0, "jump button must be centered horizontally: body_cx={body_cx}, jump_cx={jump_cx}");
        assert!(jump.bottom() <= body.bottom() && jump.top() >= body.bottom() - px(60.0), "jump button must sit at bottom of body: body={body:?}, jump={jump:?}");

        // 4. While scrolled upwards, new log lines must NOT pull the scroll position back down.
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, cx| {
                    m.state.apply(Ev::TaskLog { id: "bg-1".into(), text: Some(make_log(200)), file: None, posts: None, tail: false });
                    cx.notify();
                });
            });
        });
        draw(vcx);

        let (y_after_append, max_after_append) = scroll_state(vcx);
        assert!(max_after_append > max_up + 50.0, "expected taller log after append: {max_up} -> {max_after_append}");
        assert!((y_after_append - y_up).abs() <= 1.0, "scroll position must stay put while scrolled up: before={y_up}, after={y_after_append}");
        assert!(vcx.debug_bounds("cw-task-log-jump").is_some(), "jump button must remain visible while scrolled up");

        // 5. Clicking the jump button snaps back to the bottom, hides the button, and resumes auto-scroll.
        let jump = vcx.debug_bounds("cw-task-log-jump").expect("jump button clickable");
        vcx.simulate_click(jump.center(), Modifiers::default());
        draw(vcx);

        let (y_snapped, max_snapped) = scroll_state(vcx);
        assert!((y_snapped + max_snapped).abs() <= 1.0, "clicking jump must scroll to bottom: offset_y={y_snapped}, max_y={max_snapped}");
        assert!(vcx.debug_bounds("cw-task-log-jump").is_none(), "jump button must hide after jumping to bottom");

        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, cx| {
                    m.state.apply(Ev::TaskLog { id: "bg-1".into(), text: Some(make_log(230)), file: None, posts: None, tail: false });
                    cx.notify();
                });
            });
        });
        draw(vcx);
        let (y_resumed, max_resumed) = scroll_state(vcx);
        assert!(max_resumed > max_snapped + 30.0);
        assert!((y_resumed + max_resumed).abs() <= 1.0, "auto-scroll must resume after clicking jump: offset_y={y_resumed}, max_y={max_resumed}");

        // 6. Scroll up again, close and reopen the modal: reopening must start at the bottom again.
        vcx.simulate_event(ScrollEvent { position: body_center, delta: ScrollDelta::Pixels(point(px(0.0), px(400.0))), ..Default::default() });
        draw(vcx);
        assert!(vcx.debug_bounds("cw-task-log-jump").is_some());

        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_sheet(None, cx)));
        draw(vcx);
        vcx.update(|_, cx| view.update(cx, |v, cx| v.set_sheet(Some(Sheet::TaskLog), cx)));
        draw(vcx);

        let (y_reopen, max_reopen) = scroll_state(vcx);
        assert!((y_reopen + max_reopen).abs() <= 1.0, "reopening task log must start at bottom: offset_y={y_reopen}, max_y={max_reopen}");
        assert!(vcx.debug_bounds("cw-task-log-jump").is_none(), "jump button must be hidden on reopen");

        // 7. Enough height: the header stays put above the log. Short window: it scrolls with the log.
        assert!(vcx.debug_bounds("cw-task-log-header").is_none());
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.model.update(cx, |m, cx| {
                    m.state.apply(Ev::TaskLog { id: "bg-1".into(), text: Some(make_log(230)), file: Some("/tmp/bg-1.log".into()), posts: None, tail: false });
                    cx.notify();
                });
            });
        });
        vcx.simulate_resize(gpui_kit::size(px(900.0), px(800.0)));
        draw(vcx);
        draw(vcx);
        let fixed = vcx.debug_bounds("cw-task-log-header-fixed").expect("header pinned in a tall window");
        let body = vcx.debug_bounds("cw-task-log-body").expect("task log body rendered");
        assert!(fixed.bottom() <= body.top() + px(1.0), "pinned header sits above the log: header={fixed:?}, body={body:?}");

        vcx.simulate_resize(gpui_kit::size(px(900.0), px(280.0)));
        draw(vcx);
        draw(vcx);
        assert!(vcx.debug_bounds("cw-task-log-header-scroll").is_some(), "header scrolls with the log in a short window");
        let (y_short, max_short) = scroll_state(vcx);
        assert!((y_short + max_short).abs() <= 1.0, "log keeps following in a short window: offset_y={y_short}, max_y={max_short}");
    }

    #[gpui_kit::test]
    fn home_composer_focus_leaves_the_focused_pane_alone(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::model::AppState;
        use gpui_kit::AppContext;

        cx.update(gpui_kit::init);
        for (pane_id, expect) in [(crate::voice::CONDUCTOR, "agent-pane"), ("chat-pane", "chat-pane")] {
            let mut app_ref = None;
            let (view, vcx) = cx.add_window_view(|window, cx| {
                let app = cx.new(|_| {
                    let mut s = AppState::new();
                    s.focused_pane_id = Some("agent-pane".into());
                    s
                });
                app_ref = Some(app.clone());
                let model = cx.new(|_| {
                    let mut m = CodeModel::for_test(app.clone());
                    m.pane_id = pane_id.into();
                    m
                });
                CodeView::new(model, app, window, cx)
            });
            let app = app_ref.unwrap();
            // GPUI delivers focus events only for an active window.
            vcx.update(|window, _| window.activate_window());
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                view.update(cx, |v, cx| v.focus_composer(window, cx));
                let _ = window.draw(cx);
            });
            vcx.run_until_parked();
            // Home's chats aren't panes: making one the focused pane would have Root focus a terminal for it.
            assert_eq!(vcx.update(|_, cx| app.read(cx).focused_pane_id.clone()).as_deref(), Some(expect), "{pane_id}");
        }
    }

    /// Scrolling up through a long answer, past the next user message, keeps going into the answer
    /// above it: the list used to take a long answer measured on its way into the overdraw as ~0 px
    /// tall (its markdown, over 4 KiB, still parsing) and jumped to its start, or above it.
    #[gpui_kit::test]
    fn scrolling_up_past_a_message_does_not_skip_the_long_answer_above(cx: &mut gpui_kit::TestAppContext) {
        scroll_up_past_the_last_message(cx, 120, false);
    }

    /// The same with a short last answer: the long one above is in the list's overdraw from the
    /// first frame, measured before its parse lands, and is measured again once it does.
    #[gpui_kit::test]
    fn a_long_answer_measured_before_its_parse_lands_is_measured_again(cx: &mut gpui_kit::TestAppContext) {
        scroll_up_past_the_last_message(cx, 30, false);
    }

    /// The same with a long pasted request above instead of an answer.
    #[gpui_kit::test]
    fn scrolling_up_past_a_message_does_not_skip_a_long_request_above(cx: &mut gpui_kit::TestAppContext) {
        scroll_up_past_the_last_message(cx, 30, true);
    }

    /// Scrolls up from the bottom of [user, long answer (or a long user message), user, answer of
    /// `last_paras` paragraphs] until the second user message leaves the viewport at the bottom,
    /// checking it moves with the content and the long message then fills the viewport.
    fn scroll_up_past_the_last_message(cx: &mut gpui_kit::TestAppContext, last_paras: usize, long_request: bool) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::{AppContext, Pixels, ScrollDelta, ScrollEvent, point, px, size};

        let paras = |tag: &str, n: usize| -> String {
            (0..n).map(|i| format!("{tag} paragraph {i}: the quick brown fox jumps over the lazy dog, again and again.")).collect::<Vec<_>>().join("\n\n")
        };
        let (q, a) = (paras("Earlier", 120), paras("Latest", last_paras));
        assert!(q.len() > 4096, "the earlier message parses in the background");
        let earlier = if long_request {
            Item::User { key: "q".into(), text: q, at: 2, images: vec![] }
        } else {
            Item::Text { key: "q".into(), text: q, streaming: false }
        };
        cx.update(gpui_kit::init);
        let mut model = None;
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let m = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.state.items = vec![Item::User { key: "u0".into(), text: "first question".into(), at: 1, images: vec![] }];
                m
            });
            model = Some(m.clone());
            CodeView::new(m, app, window, cx)
        });
        let model = model.expect("model");
        vcx.simulate_resize(size(px(900.0), px(700.0)));
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        draw(vcx);
        draw(vcx);
        // The rest arrives once the pane has its size, as in a chat: a width change would measure
        // every row again anyway.
        vcx.update(|_, cx| {
            model.update(cx, |m, cx| {
                m.state.items.extend([
                    earlier,
                    Item::User { key: "u1".into(), text: "second question".into(), at: 3, images: vec![] },
                    Item::Text { key: "a".into(), text: a, streaming: false },
                ]);
                cx.notify();
            })
        });
        draw(vcx);
        // The second user message's list row, and where the transcript is.
        let (prompt_ix, viewport) = vcx.read(|cx| {
            let v = view.read(cx);
            let step = v.steps.iter().find(|s| s.key == "u1").expect("u1 on the step rail");
            (step.row - v.hidden + (v.hidden > 0) as usize, v.list.viewport_bounds())
        });
        assert!(viewport.size.height > px(200.0), "the transcript is laid out: {viewport:?}");
        assert_eq!(vcx.read(|cx| view.read(cx).md.borrow().len()), 4, "every message shown keeps its parsed markdown");
        let prompt_top = |vcx: &mut gpui_kit::VisualTestContext| vcx.read(|cx| view.read(cx).list.bounds_for_item(prompt_ix).map(|b| b.top() - viewport.top()));

        let mut last: Option<Pixels> = None;
        let mut seen_prompt = false;
        for step in 0..600 {
            vcx.simulate_event(ScrollEvent { position: viewport.center(), delta: ScrollDelta::Pixels(point(px(0.0), px(40.0))), ..Default::default() });
            draw(vcx);
            let top = prompt_top(vcx);
            if let (Some(before), Some(now)) = (last, top) {
                // On screen, the message moves down with the content, 40 px a step.
                if before > px(-80.0) && before < viewport.size.height {
                    assert!((now - before - px(40.0)).abs() <= px(1.0), "step {step}: the user message jumped from {before:?} to {now:?}");
                }
            }
            seen_prompt |= top.is_some_and(|t| t >= px(0.0) && t < viewport.size.height);
            if top.is_some_and(|t| t > viewport.size.height) {
                break;
            }
            last = top;
        }
        assert!(seen_prompt, "the user message scrolled through the viewport");
        let top = vcx.read(|cx| view.read(cx).list.logical_scroll_top());
        assert_eq!(top.item_ix, prompt_ix - 1, "the earlier message fills the viewport, not what's above it: {top:?}");
        assert!(top.offset_in_item > px(1000.0), "near the end of the earlier message, not its start: {top:?}");
    }

    #[test]
    fn the_step_rail_shows_25_lines_and_keeps_the_current_one_in_sight() {
        use super::{STEP_H, step_fade, step_rail_height, step_rail_top};
        assert_eq!(step_rail_height(8, 900.0), 8.0 * STEP_H);
        assert_eq!(step_rail_height(90, 900.0), 25.0 * STEP_H);
        assert_eq!(step_rail_height(90, 260.0), 200.0, "a short pane shows fewer");
        let h = step_rail_height(90, 900.0);
        assert_eq!(step_rail_top(0, 90, h, 300.0), 0.0);
        assert_eq!(step_rail_top(89, 90, h, 0.0), 65.0 * STEP_H, "the last line ends the rail");
        assert_eq!(step_rail_top(40, 90, h, 30.0 * STEP_H), 30.0 * STEP_H, "a line in sight doesn't move the rail");
        assert_eq!(step_rail_top(40, 90, h, 0.0), 18.0 * STEP_H, "two more lines show below it");
        assert_eq!(step_rail_top(5, 8, step_rail_height(8, 900.0), 0.0), 0.0);
        assert_eq!(step_fade(0, 0.0, h, 65.0 * STEP_H), 1.0, "nothing above the first line");
        assert!(step_fade(24, 0.0, h, 65.0 * STEP_H) < 0.5, "more below");
    }

    /// The wheel over a long rail scrolls its lines, not the transcript.
    #[gpui_kit::test]
    fn a_long_step_rail_scrolls_by_itself(cx: &mut gpui_kit::TestAppContext) {
        use super::{CodeView, STEP_H};
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::{AppContext, ScrollDelta, ScrollEvent, point, px, size};

        cx.update(gpui_kit::init);
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let m = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.state.items = (0..90).map(|n| Item::User { key: format!("u{n}"), text: format!("question {n}"), at: n + 1, images: vec![] }).collect();
                m
            });
            CodeView::new(m, app, window, cx)
        });
        vcx.simulate_resize(size(px(900.0), px(800.0)));
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..4 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        draw(vcx);
        let rail = vcx.debug_bounds("cw-steps").expect("the step rail");
        assert_eq!(rail.size.height, px(25.0 * STEP_H));
        let at = |vcx: &mut gpui_kit::VisualTestContext| vcx.read(|cx| (view.read(cx).step_scroll.offset().y, view.read(cx).list.logical_scroll_top().item_ix));
        let (end, chat) = at(vcx);
        assert_eq!(end, px(-65.0 * STEP_H), "at the chat's end the rail shows its last lines");
        vcx.simulate_event(ScrollEvent { position: rail.center(), delta: ScrollDelta::Pixels(point(px(0.0), px(140.0))), ..Default::default() });
        draw(vcx);
        assert_eq!(at(vcx), (end + px(140.0), chat), "the rail moved and stays there, the chat didn't");
    }

    /// A message's parsed markdown follows its item: streamed text extends it, and it's let go once
    /// the message leaves the transcript.
    #[gpui_kit::test]
    fn message_markdown_follows_its_item(cx: &mut gpui_kit::TestAppContext) {
        use super::CodeView;
        use crate::code::session::CodeModel;
        use crate::code::state::Item;
        use crate::model::AppState;
        use gpui_kit::AppContext;

        cx.update(gpui_kit::init);
        let mut model = None;
        let (view, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|_| AppState::new());
            let m = cx.new(|_| {
                let mut m = CodeModel::for_test(app.clone());
                m.state.items = vec![
                    Item::User { key: "u0".into(), text: "hello\nthere".into(), at: 1, images: vec![] },
                    Item::Text { key: "t0".into(), text: "Partial".into(), streaming: true },
                ];
                m
            });
            model = Some(m.clone());
            CodeView::new(m, app, window, cx)
        });
        let model = model.expect("model");
        let draw = |vcx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..2 {
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        };
        let rendered = |vcx: &mut gpui_kit::VisualTestContext, id: &str, len: usize| {
            vcx.read(|cx| view.read(cx).md.borrow().get(id, len).map(|s| s.read(cx).rendered_text().source().to_string()))
        };
        draw(vcx);
        assert_eq!(rendered(vcx, "cw-user-u0", "hello\nthere".len()).as_deref(), Some("hello  \nthere"), "a user message keeps its line breaks");
        assert_eq!(rendered(vcx, "cw-md-t0", "Partial".len()).as_deref(), Some("Partial"));

        vcx.update(|_, cx| {
            model.update(cx, |m, cx| {
                m.state.items[1] = Item::Text { key: "t0".into(), text: "Partial answer, done.".into(), streaming: false };
                cx.notify();
            })
        });
        draw(vcx);
        assert_eq!(rendered(vcx, "cw-md-t0", "Partial answer, done.".len()).as_deref(), Some("Partial answer, done."), "streamed text extends the same state");

        vcx.update(|_, cx| {
            model.update(cx, |m, cx| {
                m.state.items.truncate(1);
                cx.notify();
            })
        });
        draw(vcx);
        assert_eq!(vcx.read(|cx| view.read(cx).md.borrow().len()), 1, "a message that left the transcript lets go of its state");
    }
}
