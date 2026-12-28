//! The settings window (port of `src/features/settings/SettingsModal.tsx`).

use crate::theme::{H_BTN, H_NAV, ICON_SM, ICON_XS, R_MD, R_SM, SP_1, alpha, SP_2, SP_3, SP_4, SP_5, T_MD, T_SM, T_XL, T_XS};
use super::commands::{BINDINGS, Binding, chord_for, event_chord, format_chord};
use super::settings_kit::{CONTENT_MAX_W, anchor_key, begin_frame, card_grid, flash_level, frame_count, take_anchor, grid_cols, kbd_key, link_row, page_col, row_chevron, rows, sect, Sect, seg_item, seg_track, srow, switch};
use super::*;
use crate::model::{
    BROWSER_QUALITY_STEP, BROWSER_SETTINGS_GROUP, MAX_BROWSER_QUALITY, MIN_BROWSER_QUALITY,
};
use crate::theme::THEMES;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use serde_json::json;
use winfer_backend::{editors, provider_updates, providers};

/// A settings page: id, label, icon and a one-line description for its header.
type Page = (&'static str, &'static str, IconName, &'static str);

/// The pages in the groups of the settings sidebar, in order. The first group shows no heading.
const GROUPS: [(&str, &[Page]); 6] = [
    ("App", &[
        ("general", "General", IconName::SlidersHorizontal, "Terminals, your code editor, idle threads and keyboard shortcuts."),
        ("theme", "Appearance", IconName::Palette, "Light or dark, and the theme for each."),
        ("browser", "Browser", IconName::Globe, "Stream quality, frame rate, resolution and GPU acceleration."),
    ]),
    ("Coding agents", &[
        ("agents", "Agents", IconName::Bot, "Your agents, new panes, the system prompt, tools and review."),
        ("winfer-code", "WinferCode", IconName::SquareTerminal, "winfer's own agent: interface, model and context."),
        ("accounts", "Accounts", IconName::Users, "Sign-ins and the accounts winfer switches between."),
        ("usage", "Usage & limits", IconName::ChartColumn, "Plan limits, spend and warnings."),
    ]),
    ("Assistant", &[
        ("home", "Home", IconName::House, "The orchestrator above every workspace: models, task agent, launch and brief."),
        ("ai", "Smart features", IconName::Sparkles, "The model winfer uses for summaries, titles and progress."),
        ("voice", "Voice", IconName::Mic, "Talk to your agents, and have them talk back."),
        ("jarvis", "Jarvis", IconName::ShieldCheck, "What Jarvis observes and never touches, its permissions and what it did."),
    ]),
    ("Add-ons", &[
        ("integrations", "Integrations", IconName::Plug, "Connect winfer to the services you work with."),
        ("plugins", "Plugins", IconName::Puzzle, "Panels, tools and agents others built for winfer."),
        ("skills", "Skills", IconName::WandSparkles, "Reusable instructions every agent can load."),
    ]),
    ("Devices", &[
        ("mobile", "Mobile", IconName::Smartphone, "Watch and steer agents from your phone."),
        ("connect", "WinferConnect", IconName::Network, "Pair your other machines and servers."),
    ]),
    ("System", &[
        ("updates", "Updates", IconName::Download, "winfer's release channel and updates."),
        ("data", "Backup & transfer", IconName::ArchiveRestore, "Move your setup to another machine."),
        ("diagnostics", "Diagnostics", IconName::Activity, "Memory, logs and crash reports."),
    ]),
];

/// The settings sidebar's width; narrower in a small window, and only icons in a very small one.
const SIDE_W: f32 = 236.0;
const SIDE_W_SMALL: f32 = 204.0;
const SIDE_W_ICONS: f32 = 48.0;
/// The space around the page's panel.
const FRAME: f32 = 8.0;

/// Every settings page: (id, label).
pub(super) fn settings_pages() -> Vec<(&'static str, &'static str)> {
    GROUPS.iter().flat_map(|(_, pages)| pages.iter().map(|p| (p.0, p.1))).collect()
}

fn page_info(id: &str) -> (&'static str, Page) {
    GROUPS.iter().find_map(|(g, pages)| pages.iter().find(|p| p.0 == id).map(|p| (*g, *p))).unwrap_or((GROUPS[0].0, GROUPS[0].1[0]))
}

/// What the search finds: page, setting and words that lead to it (the setting's hint or
/// synonyms). Shared with the Tauri app.
#[derive(serde::Deserialize)]
struct IndexEntry {
    page: String,
    label: String,
    words: String,
}

/// The index: searchIndex.generated.json (every label and hint on the pages, made by
/// `scripts/gen-settings-index.mjs`) plus searchIndex.json (words people use for a setting that
/// its page doesn't). Entries with the same page and label are merged. Shared with the Tauri app.
static SEARCH_INDEX: std::sync::LazyLock<Vec<(&'static str, &'static str, &'static str)>> = std::sync::LazyLock::new(|| {
    // The integrations are only in this app, so they aren't in the shared files.
    let mut merged: Vec<(String, String, String)> = super::settings_integrations::search_entries()
        .map(|(label, words)| (super::settings_integrations::PAGE.to_string(), label.to_string(), words.to_string()))
        .collect();
    for json in [include_str!("../../../../../src/features/settings/searchIndex.json"), include_str!("../../../../../src/features/settings/searchIndex.generated.json")] {
        let entries: Vec<IndexEntry> = serde_json::from_str(json).expect("settings search index");
        for e in entries {
            let page = e.page;
            let (label, words) = (clean_label(&e.label), clean_text(&e.words));
            match merged.iter_mut().find(|m| m.0 == page && m.1 == label) {
                Some(m) => {
                    m.2.push(' ');
                    m.2.push_str(&words);
                }
                None => merged.push((page, label, words)),
            }
        }
    }
    for (page, label, words) in [
        ("browser", "Frame rate", "fps framerate cap screencast stream throttle bandwidth cpu browser"),
        ("browser", "Image quality", "jpeg quality bitrate compression sharpness screencast local browser"),
        ("browser", "Resolution", "scale retina hidpi dpi pixel density viewport browser"),
        ("browser", "Remote quality", "paired server connect relay lan stream quality adaptive browser"),
        ("browser", "Hardware acceleration", "gpu graphics disable-gpu software rendering chromium engine restart browser"),
        ("theme", "Accent colour", "accent color colour highlight tint focus selection blue teal lime magenta mono violet custom hex"),
        ("theme", "Icons", "icon set style glyphs solar linear duotone phosphor fill hugeicons tabler iconoir lucide"),
        ("theme", "Usage ring", "usage limit rings title bar 5-hour weekly double gauge segments activity core single style"),
        ("theme", "Ring size", "usage ring size small medium large title bar"),
        ("theme", "Ring fill", "usage ring left used remaining drain fill"),
        ("theme", "Keep each theme's own accent", "accent color colour theme catppuccin nord dracula override"),
        ("theme", "Open sub-agents as panes", "headless sub-agents subagents sub-threads task agents tiles layout sidebar"),
        ("general", "Settle idle threads", "auto-settle automatic settled idle inactive stale old threads archive sidebar 24 hours"),
        ("general", "Settle after", "auto-settle duration hours days idle inactive threads settled 1h 6h 24h 3d 7d"),
        ("winfer-code", "Sub-agents", "sub-agent subagent subagents model delegate explore"),
        ("winfer-code", "Plan above the composer", "sub-agents subagents"),
    ] {
        match merged.iter_mut().find(|m| m.0 == page && m.1 == label) {
            Some(m) => {
                m.2.push(' ');
                m.2.push_str(words);
            }
            None => merged.push((page.into(), label.into(), words.into())),
        }
    }
    merged.into_iter().map(|(p, l, w)| (&*p.leak(), &*l.leak(), &*w.leak())).collect()
});

/// Index text without what the Tauri page scraper picked up besides words: HTML entities, CSS class
/// names and translation keys.
fn clean_text(text: &str) -> String {
    let text = text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&");
    let css = |t: &str| {
        matches!(t, "flex" | "grid" | "block" | "truncate" | "tran" | "transition")
            || ["items-", "gap-", "size-", "place-", "rounded", "bg-", "font-", "overflow-", "transition-", "duration-", "shrink-", "inline-", "mt-", "mb-", "ml-", "mr-", "mx-", "my-", "px-", "py-", "h-", "w-", "text-success", "text-danger", "text-warning", "text-muted", "text-subtle"].iter().any(|p| t.starts_with(p))
    };
    let key = |t: &str| ["terminal.", "ui.", "editor.", "pane.", "voice."].iter().any(|p| t.starts_with(p)) && !t.contains("..");
    let mut out: Vec<&str> = Vec::new();
    for t in text.split_whitespace() {
        if !css(t) && !key(t) && out.last() != Some(&t) {
            out.push(t);
        }
    }
    out.join(" ")
}

/// A label of the scraped index as the page shows it.
fn clean_label(label: &str) -> String {
    match clean_text(label).as_str() {
        "system Dark theme Dark themes" => "Dark theme".into(),
        "system Light theme Light themes" => "Light theme".into(),
        "winfer code" => "WinferCode".into(),
        other => other.to_string(),
    }
}

/// Lower-case words (letters and digits) of a text: "Auto-approve (yolo)" → auto, approve, yolo.
fn words_of(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Every query word starts a word of the text: "host" finds "Host / Port", "port" not "Export".
fn matches_words(text: &str, query: &[String]) -> bool {
    let hay = words_of(text);
    query.iter().all(|q| hay.iter().any(|w| w.starts_with(q.as_str())))
}

/// Settings whose label, words or page match every word of `query`; labels starting with the
/// first word come first.
fn search_settings(query: &str) -> Vec<(&'static str, &'static str, &'static str)> {
    let words = words_of(query);
    if words.is_empty() {
        return Vec::new();
    }
    let pages = GROUPS.iter().flat_map(|(_, p)| p.iter()).map(|p| (p.0, p.1, p.3));
    let mut hits: Vec<(u8, (&str, &str, &str))> = pages.chain(SEARCH_INDEX.iter().copied())
        .filter_map(|(page, label, words_of)| {
            let page_label = page_info(page).1.1;
            matches_words(&format!("{label} {words_of} {page_label}"), &words).then(|| {
                let rank = if words_of_first(label).is_some_and(|w| w.starts_with(&words[0])) { 0 } else if matches_words(label, &words) { 1 } else { 2 };
                (rank, (page, label, words_of))
            })
        })
        .collect();
    hits.sort_by_key(|h| h.0);
    let mut seen = std::collections::HashSet::new();
    hits.into_iter().map(|h| h.1).filter(|(page, label, _)| seen.insert((*page, *label))).collect()
}

fn words_of_first(text: &str) -> Option<String> {
    words_of(text).into_iter().next()
}

/// A page's icon in the sidebar: WinferCode has its own mark.
fn page_icon(c: Colors, page: &str, icon: IconName, on: bool) -> AnyElement {
    if page == "winfer-code" {
        return div().size(ICON_SM).flex_shrink_0().flex().items_center().justify_center().child(crate::ui::code_pickers::mark(c, "winfer", 13.0, if on { 1.0 } else { 0.8 })).into_any_element();
    }
    Icon::new(icon).size(ICON_SM).flex_shrink_0().text_color(if on { c.fg } else { c.subtle }).into_any_element()
}

/// The page `step` places after `page` in the sidebar, wrapping around (⌘[ and ⌘]).
fn sibling_page(page: &str, step: i32) -> &'static str {
    let pages = settings_pages();
    let i = pages.iter().position(|p| p.0 == page).unwrap_or(0) as i32;
    pages[(i + step).rem_euclid(pages.len() as i32) as usize].0
}

/// The page ⌘1–⌘6 opens: the one last open in that group, else its first.
fn page_for_group(n: usize, last: &HashMap<&'static str, &'static str>) -> Option<&'static str> {
    let (g, pages) = GROUPS.get(n)?;
    Some(last.get(g).copied().unwrap_or(pages[0].0))
}

/// Where a page's row is among the sidebar's rows and headings (to scroll it into view).
fn nav_index(page: &str) -> usize {
    let mut at = 0;
    for (i, (_, pages)) in GROUPS.iter().enumerate() {
        at += usize::from(i > 0);
        if let Some(n) = pages.iter().position(|p| p.0 == page) {
            return at + n;
        }
        at += pages.len();
    }
    0
}

/// Where search result `n` is among the results and their page headings.
fn hit_index(groups: &[(&'static str, Vec<Hit>)], n: usize) -> usize {
    let mut seen = 0;
    for (i, (_, hits)) in groups.iter().enumerate() {
        seen += hits.len();
        if n < seen {
            return n + i + 1;
        }
    }
    0
}

/// The sidebar's width in a window `w` wide. Very small windows show only icons, until searching.
fn side_width(w: f32, searching: bool) -> f32 {
    match w {
        w if w >= 960.0 => SIDE_W,
        w if w >= 760.0 || searching => SIDE_W_SMALL,
        _ => SIDE_W_ICONS,
    }
}

/// Byte ranges of `text` to highlight for the query: the start of each word of the text that a
/// query word (two letters or more) begins.
fn highlight_ranges(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let words: Vec<String> = words_of(query).into_iter().filter(|w| w.chars().count() > 1).collect();
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start: Option<usize> = None;
    let mut ends: Vec<(usize, usize)> = Vec::new();
    for (i, ch) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        if ch.is_alphanumeric() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            ends.push((s, i));
        }
    }
    for (s, e) in ends {
        let word = &text[s..e];
        let lower = word.to_lowercase();
        let best = words.iter().filter(|q| lower.starts_with(q.as_str())).map(|q| q.chars().count()).max();
        if let Some(n) = best {
            let len = word.char_indices().nth(n).map_or(word.len(), |(b, _)| b);
            out.push(s..s + len);
        }
    }
    out
}

/// A search result: a page itself, or a setting on it.
#[derive(Clone, Debug, PartialEq)]
struct Hit {
    page: &'static str,
    label: &'static str,
    words: &'static str,
    is_page: bool,
}

/// The row a picked search result points at: its anchor key (see `settings_kit::anchor_key`), or
/// None for a page (picking it just opens the page).
fn hit_anchor(label: &str, is_page: bool) -> Option<String> {
    (!is_page).then(|| anchor_key(label))
}

/// The flash of a picked search result's row (mockup `.row.flash`): the row is scrolled to the
/// middle of the page once it has laid out, then tinted and faded out.
struct Flash {
    /// The row's anchor key.
    key: String,
    started: std::time::Instant,
    /// Frames of the page drawn when it was picked: the row's bounds count only after that.
    after_frame: u64,
    /// Still to scroll to the row.
    scroll: bool,
}

impl Flash {
    fn new(key: String, now: std::time::Instant, after_frame: u64) -> Self {
        Self { key, started: now, after_frame, scroll: true }
    }

    /// The tint's share (1 → 0) at `now`.
    fn level(&self, now: std::time::Instant) -> f32 {
        flash_level(now.saturating_duration_since(self.started))
    }

    fn done(&self, now: std::time::Instant) -> bool {
        now.saturating_duration_since(self.started) >= super::settings_kit::FLASH_END
    }
}

/// How far to move the page's offset so that a row at `row` is centred in `view` (both in window
/// coordinates, `offset` the scroll offset now, `max` how far the page scrolls): the page's new
/// offset, never past its ends.
fn centred_offset(view: Bounds<Pixels>, row: Bounds<Pixels>, offset: Pixels, max: Pixels) -> Pixels {
    let shift = row.center().y - view.center().y;
    (offset - shift).clamp(-max, px(0.0))
}

/// The search results grouped by page (the sidebar's "Group › Page" headings): pages in the order
/// of their best hit, each page's own hit first.
fn search_groups(query: &str) -> Vec<(&'static str, Vec<Hit>)> {
    let mut groups: Vec<(&'static str, Vec<Hit>)> = Vec::new();
    for (page, label, words) in search_settings(query) {
        let (_, (_, page_label, _, description)) = page_info(page);
        let hit = Hit { page, label, words, is_page: label == page_label && words == description };
        match groups.iter_mut().find(|g| g.0 == page) {
            Some(g) if hit.is_page => g.1.insert(0, hit),
            Some(g) => g.1.push(hit),
            None => groups.push((page, vec![hit])),
        }
    }
    groups
}

/// The modal's size: the user's (dragged) or 1120×760, clamped to the window less 16px around and
/// to at least 640×480 where the window allows.
fn modal_size(wanted: Option<(f32, f32)>, viewport: (f32, f32)) -> (f32, f32) {
    let (w, h) = wanted.unwrap_or((1120.0, 760.0));
    let (max_w, max_h) = ((viewport.0 - 32.0).max(0.0), (viewport.1 - 32.0).max(0.0));
    (w.max(640.0).min(max_w), h.max(480.0).min(max_h))
}

/// The resize grip's drag (its preview draws nothing).
#[derive(Clone)]
struct SettingsGrip;

impl Render for SettingsGrip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub struct SettingsUi {
    /// The page's scroll position, so a link can jump to a section (the agents to install).
    pub(super) page_scroll: ScrollHandle,
    /// Where "Available to install" was last laid out (window coordinates), to scroll to it.
    pub(super) install_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    open_select: Option<String>,
    pub(super) system_prompt: Entity<TextareaState>,
    /// Which Teams messages go where, in the order of `settings_teams::texts`.
    pub(super) teams_rules: [Entity<TextareaState>; 3],
    pub(super) teams_rules_open: bool,
    pub(super) cloud: super::settings_cloud::Inputs,
    editors: Vec<(String, String)>,
    pub(super) versions: HashMap<String, Value>,
    pub(super) checking: bool,
    pub(super) updating: Vec<String>,
    pub(super) with_secrets: bool,
    pub(super) passphrase: Entity<InputState>,
    pub(super) confirm: Entity<InputState>,
    pub(super) import_passphrase: Entity<InputState>,
    pub(super) importing: Option<(String, Value)>,
    pub(super) export_result: Option<Result<String, String>>,
    pub(super) import_result: Option<Result<String, String>>,
    pub(super) busy: bool,
    pub(super) diagnostics: Option<Value>,
    pub(super) verbose: bool,
    pub(super) diagnostics_result: Option<Result<String, String>>,
    pub(super) diagnostics_polled: Option<std::time::Instant>,
    search: Entity<InputState>,
    /// The custom accent's hex (Appearance → Accent).
    accent_hex: Entity<InputState>,
    /// The open tab of each tabbed page (see `settings_kit`).
    pub(super) page_tabs: HashMap<&'static str, &'static str>,
    /// The highlighted search result (↑↓ move it, ↵ opens it).
    search_sel: usize,
    /// The search results show in place of the pages (closed by a click elsewhere, opened by typing).
    search_open: bool,
    /// The size the user dragged the window to (None: the default).
    size: Option<(f32, f32)>,
    /// The page last open in each group, for ⌘1–⌘6.
    last_page: HashMap<&'static str, &'static str>,
    /// The width of the page column (for card grids).
    pub(super) content_w: f32,
    /// The page is scrolled (its name and a line show in the bar above it).
    scrolled: bool,
    /// ⌘ is held: the pages ⌘1–⌘6 open show their shortcuts.
    cmd_held: bool,
    /// The sidebar's scroll, and the page it was last scrolled to.
    nav_scroll: ScrollHandle,
    nav_page: &'static str,
    hits_scroll: ScrollHandle,
    /// The row of the picked search result, flashing.
    flash: Option<Flash>,
}

pub(super) fn row(c: Colors, label: impl Into<SharedString>, hint: Option<String>, control: impl IntoElement) -> Div {
    row_marked(c, label, None, hint, control)
}

/// A row whose setting may differ from its default: `mark` is its Reset button
/// ([`Root::reset_mark`]); the row then also gets the changed dot.
pub(super) fn row_marked(c: Colors, label: impl Into<SharedString>, mark: Option<AnyElement>, hint: Option<String>, control: impl IntoElement) -> Div {
    let row = super::settings_kit::srow(c, label).reset(mark).control(control);
    match hint {
        Some(h) => row.desc(h),
        None => row,
    }
    .into_element()
}

/// A 28px outlined button (the mockup's `.btn.line`).
pub(super) fn plain_button(c: Colors, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    crate::ui::kit::button(c, id, crate::ui::kit::Look::Line).child(label.into())
}

/// The custom accent offered until one is typed.
const CUSTOM_ACCENT: &str = "#ff7a59";

/// The times auto-settle offers: hours, and what to call them.
const AUTO_SETTLE_PRESETS: [(u32, &'static str); 5] = [(1, "1h"), (6, "6h"), (24, "24h"), (72, "3d"), (168, "7d")];

impl Root {
    /// A page's one obvious action, beside its title (most pages have none).
    fn settings_page_action(&mut self, page: &str, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        match page {
            "connect" => Some(self.connect_header_action(c, cx)),
            _ => None,
        }
    }

    pub(super) fn settings_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let saved = self.state.read(cx).system_prompt_of();
        let system_prompt = cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true).placeholder("Optional instructions given to every agent…").default_value(saved));
        cx.subscribe(&system_prompt, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        let teams_rules = super::settings_teams::texts(super::settings_teams::saved_rules()).map(|saved| {
            let state = cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true).placeholder("Empty: the default").default_value(saved));
            cx.subscribe(&state, |_, _, _: &InputEvent, cx| cx.notify()).detach();
            state
        });
        let password = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(placeholder));
        let passphrase = password("Passphrase", window, cx);
        let confirm = password("Repeat", window, cx);
        let import_passphrase = password("Passphrase", window, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        let custom = Some(self.state.read(cx).accent.clone()).filter(|a| crate::theme::is_hex_colour(a)).unwrap_or_else(|| CUSTOM_ACCENT.into());
        let accent_hex = cx.new(|cx| InputState::new(window, cx).placeholder("#rrggbb").default_value(custom));
        // A valid colour typed in becomes the accent at once.
        cx.subscribe(&accent_hex, |this, input, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                let typed = input.read(cx).value().trim().to_lowercase();
                let typed = if typed.starts_with('#') { typed } else { format!("#{typed}") };
                if crate::theme::is_hex_colour(&typed) && this.state.read(cx).accent != typed {
                    this.update_state(cx, |s| s.accent = typed);
                }
            }
            cx.notify();
        })
        .detach();
        for input in [&passphrase, &confirm, &import_passphrase] {
            cx.subscribe(input, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        }
        // Typing (or coming back to the box) opens the results and highlights the first.
        cx.subscribe(&search, |this, _, e: &InputEvent, cx| {
            if let Some(s) = this.settings.as_mut() {
                match e {
                    InputEvent::Change => {
                        s.search_sel = 0;
                        s.search_open = true;
                        s.hits_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                    InputEvent::Focus => s.search_open = true,
                    _ => {}
                }
            }
            cx.notify();
        })
        .detach();
        self.settings = Some(SettingsUi {
            page_scroll: ScrollHandle::new(),
            install_bounds: Default::default(),
            open_select: None,
            system_prompt,
            teams_rules,
            teams_rules_open: false,
            cloud: super::settings_cloud::Inputs::new(window, cx),
            editors: Vec::new(),
            versions: HashMap::new(),
            checking: false,
            updating: Vec::new(),
            with_secrets: false,
            passphrase,
            confirm,
            import_passphrase,
            importing: None,
            export_result: None,
            import_result: None,
            busy: false,
            diagnostics: None,
            verbose: false,
            diagnostics_result: None,
            diagnostics_polled: None,
            search,
            accent_hex,
            page_tabs: HashMap::new(),
            search_sel: 0,
            search_open: false,
            size: std::env::var("WINFER_NATIVE_SETTINGS_SIZE").ok().filter(|_| cfg!(debug_assertions)).and_then(|v| {
                let (w, h) = v.split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?))
            }),
            last_page: HashMap::new(),
            content_w: CONTENT_MAX_W - 64.0,
            scrolled: false,
            cmd_held: false,
            nav_scroll: ScrollHandle::new(),
            nav_page: "",
            hits_scroll: ScrollHandle::new(),
            flash: None,
        });
        cx.spawn(async move |this, cx| {
            let list = tauri::async_runtime::spawn(async { serde_json::to_value(editors::editors_list().await).unwrap_or_default() }).await.unwrap_or_default();
            let parsed: Vec<(String, String)> = list.as_array().map(|a| a.iter().filter_map(|e| Some((e["id"].as_str()?.to_string(), e["name"].as_str()?.to_string()))).collect()).unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.editors = parsed;
                }
                cx.notify();
            });
        })
        .detach();
        self.check_versions(cx);
        self.load_all_models(cx);
        self.load_diagnostics(cx);
    }

    pub(super) fn load_all_models(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.state.read(cx).providers.iter().filter(|p| p.installed && p.model_arg.is_some() && !self.models.contains_key(&p.id)).map(|p| p.id.clone()).collect();
        for provider in ids {
            cx.spawn(async move |this, cx| {
                let id = provider.clone();
                let found = tauri::async_runtime::spawn(async move { providers::providers_models(id).await.ok().and_then(|m| serde_json::to_value(m).ok()) }).await.ok().flatten();
                let list: Vec<dialogs::ModelInfo> = found.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                let _ = this.update(cx, |this, cx| {
                    this.models.insert(provider, list);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn check_versions(&mut self, cx: &mut Context<Self>) {
        let Some(ui) = self.settings.as_mut() else { return };
        ui.checking = true;
        cx.spawn(async move |this, cx| {
            let list = tauri::async_runtime::spawn(async { serde_json::to_value(provider_updates::providers_versions().await).unwrap_or_default() }).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.checking = false;
                    if let Some(a) = list.as_array() {
                        s.versions = a.iter().filter_map(|v| Some((v["id"].as_str()?.to_string(), v.clone()))).collect();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn update_provider(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(ui) = self.settings.as_mut() else { return };
        ui.updating.push(id.clone());
        cx.spawn(async move |this, cx| {
            let target = id.clone();
            let result = tauri::async_runtime::spawn(async move { provider_updates::providers_update(target).await.map(|v| serde_json::to_value(v).unwrap_or_default()) }).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.updating.retain(|u| *u != id);
                    if let Ok(v) = &result {
                        s.versions.insert(id.clone(), v.clone());
                    }
                }
                if let Err(err) = result {
                    this.toast_err("Update failed", err, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn select_button(&self, key: &str, current: String, options: Vec<(String, String)>, c: Colors, cx: &mut Context<Self>, on_pick: impl Fn(&mut Self, String, &mut Context<Self>) + Clone + 'static) -> AnyElement {
        self.select_button_inner(key, current, options, Some(200.0), 200.0, false, None, None, c, cx, on_pick)
    }

    /// [`Self::select_button`] with a picture of each choice (by its value), in the list and on
    /// the button.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn select_button_art(&self, key: &str, current: String, options: Vec<(String, String)>, width: f32, art: &dyn Fn(&str) -> AnyElement, c: Colors, cx: &mut Context<Self>, on_pick: impl Fn(&mut Self, String, &mut Context<Self>) + Clone + 'static) -> AnyElement {
        self.select_button_inner(key, current, options, Some(width), width, false, None, Some(art), c, cx, on_pick)
    }

    /// Closes the menu of that select; false if it isn't open.
    pub(super) fn close_select(&mut self, key: &str) -> bool {
        self.settings.as_mut().is_some_and(|s| s.open_select.take_if(|open| open == key).is_some())
    }

    pub(super) fn select_button_flex(&self, key: &str, current: String, options: Vec<(String, String)>, menu_w: f32, changed: bool, c: Colors, cx: &mut Context<Self>, on_pick: impl Fn(&mut Self, String, &mut Context<Self>) + Clone + 'static) -> AnyElement {
        self.select_button_inner(key, current, options, None, menu_w, changed, None, None, c, cx, on_pick)
    }

    #[allow(clippy::too_many_arguments)]
    fn select_button_inner(
        &self,
        key: &str,
        current: String,
        options: Vec<(String, String)>,
        trigger_w: Option<f32>,
        menu_w: f32,
        changed: bool,
        recommended: Option<&str>,
        art: Option<&dyn Fn(&str) -> AnyElement>,
        c: Colors,
        cx: &mut Context<Self>,
        on_pick: impl Fn(&mut Self, String, &mut Context<Self>) + Clone + 'static,
    ) -> AnyElement {
        let open = self.settings.as_ref().is_some_and(|s| s.open_select.as_deref() == Some(key));
        let toggle_key = key.to_string();
        let border = if open { c.accent } else { c.border_strong };
        let trigger = div()
            .id(SharedString::from(format!("select-{key}")))
            .when_some(trigger_w, |d, w| d.w(px(w)))
            .when(trigger_w.is_none(), |d| d.w_full())
            .h(if art.is_some() { px(36.0) } else { H_BTN })
            .flex()
            .items_center()
            .gap(SP_4)
            .rounded(R_SM)
            .border_1()
            .border_color(border)
            .when(open, |d| d.bg(c.hover))
            .pl(SP_5)
            .pr(SP_4)
            .text_size(T_SM)
            .text_color(c.fg)
            .cursor_pointer()
            .hover(move |d| d.bg(c.hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.open_select = if s.open_select.as_deref() == Some(&toggle_key) { None } else { Some(toggle_key.clone()) };
                }
                cx.notify();
            }))
            .when(changed, |d| d.child(div().size(px(5.0)).flex_shrink_0().rounded_full().bg(c.accent)))
            .child(div().flex_1().min_w_0().truncate().child(current.clone()))
            .children(art.and_then(|art| options.iter().find(|(_, label)| *label == current).map(|(value, _)| art(value))))
            .child(Icon::new(IconName::ChevronDown).size(ICON_XS).flex_shrink_0().text_color(c.subtle));
        let mut list = div()
            .id(SharedString::from(format!("select-list-{key}")))
            .w(px(menu_w))
            .max_h(px(if art.is_some() { 360.0 } else { 300.0 }))
            .overflow_y_scroll()
            .rounded(px(10.0))
            .bg(c.float)
            .border_1()
            .border_color(c.border_strong)
            .shadow_lg()
            .p(SP_2)
            // The list can hang outside the settings window; it must block the mouse itself, or a
            // click on the part outside lands on the backdrop behind and closes Settings.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if open {
            for (i, (value, label)) in options.into_iter().enumerate() {
                let (on_pick, picked) = (on_pick.clone(), value.clone());
                let selected = label == current;
                let is_rec = recommended.is_some_and(|r| r == value);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("select-option-{key}-{i}")))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .rounded(px(5.0))
                        .h(px(if art.is_some() { 36.0 } else { 28.0 }))
                        .flex_shrink_0()
                        .px(SP_4)
                        .text_size(T_SM)
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c.active).text_color(c.fg))
                        .when(!selected, |d| d.text_color(if is_rec { c.fg } else { c.muted }).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.settings.as_mut() {
                                s.open_select = None;
                            }
                            on_pick(this, picked.clone(), cx);
                            cx.notify();
                        }))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .when(is_rec, |d| d.child(crate::ui::code_pickers::recommended_badge(c, true)))
                        .children(art.map(|art| art(&value)))
                        .when(selected, |d| d.child(Icon::new(IconName::Check).size(ICON_XS).flex_shrink_0().text_color(c.accent)))
                        // Keeps the pictures in one column.
                        .when(!selected && art.is_some(), |d| d.child(div().w(ICON_XS).flex_shrink_0())),
                );
            }
        }
        div().relative().when(trigger_w.is_none(), |d| d.w_full()).child(trigger).when(open, |d| d.child(deferred(anchored().snap_to_window_with_margin(px(8.0)).child(list)).with_priority(5))).into_any_element()
    }

    pub(super) fn toggle(&self, id: impl Into<ElementId>, on: bool, c: Colors, cx: &mut Context<Self>, flip: impl Fn(&mut Self, &mut Context<Self>) + 'static) -> AnyElement {
        div()
            .id(id)
            .flex_shrink_0()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                flip(this, cx);
                cx.notify();
            }))
            .child(switch(c, on))
            .into_any_element()
    }

    pub(super) fn rest_bool(&self, group: &str, key: &str, default: bool, cx: &App) -> bool {
        self.state.read(cx).rest.get(group).and_then(|g| g[key].as_bool()).unwrap_or(default)
    }

    pub(super) fn set_rest(&self, group: &'static str, key: &'static str, value: Value, cx: &mut Context<Self>) {
        self.update_state(cx, |s| {
            let entry = s.rest.entry(group.to_string()).or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            entry[key] = value;
        });
    }

    fn page_general(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx);
        let size = s.terminal_font_size;
        let chosen = s.editor.clone();
        let keys: Vec<(String, &'static str)> = [
            (Command::Overlay { overlay: crate::model::Overlay::NewPane, provider: None }, "New session"),
            (Command::Palette(None), "Command palette"),
            (Command::Settings(None), "Settings"),
        ]
        .into_iter()
        .filter_map(|(cmd, what)| Some((super::commands::keys_for(&cmd, s)?, what)))
        .collect();
        let ui = self.settings.as_ref().unwrap();
        let editors = ui.editors.clone();
        let current_editor = editors.iter().find(|(id, _)| Some(id) == chosen.as_ref()).or(editors.first()).map_or_else(|| "None installed".to_string(), |(_, n)| n.clone());
        let no_editors = editors.is_empty();
        let editor_select = self.select_button("editor", current_editor, editors, c, cx, |this, id, cx| this.update_state(cx, |s| s.editor = Some(id)));
        let stepper = self.stepper(
            "font",
            format!("{size:.1} px"),
            c,
            cx,
            Some(|this: &mut Self, cx: &mut Context<Self>| this.update_state(cx, |s| s.set_terminal_font_size(s.terminal_font_size - 0.5))),
            Some(|this: &mut Self, cx: &mut Context<Self>| this.update_state(cx, |s| s.set_terminal_font_size(s.terminal_font_size + 0.5))),
        );
        let kbds = div().flex().flex_wrap().gap_x(px(22.0)).gap_y(SP_3).pt(SP_1).text_size(T_XS).text_color(c.subtle)
            .children(keys.into_iter().map(|(k, what)| div().flex().items_center().gap(SP_3).child(kbd_key(c, &k)).child(what)))
            .child(div().flex().items_center().gap(SP_3).child(kbd_key(c, "⌘F")).child("Search settings"));
        // Threads nobody touches for a while settle on their own.
        let (settle_on, settle_hours) = {
            let s = self.state.read(cx);
            (s.auto_settle, s.auto_settle_hours)
        };
        let settle_toggle = self.toggle("sidebar-auto-settle", settle_on, c, cx, |this, cx| {
            this.update_state(cx, |s| s.auto_settle = !s.auto_settle);
            this.auto_settle_sweep(cx);
        });
        let settle_after = self.seg_control("auto-settle", AUTO_SETTLE_PRESETS.to_vec(), settle_hours, c, cx, |this, hours, cx| {
            this.update_state(cx, |s| s.auto_settle_hours = hours);
            this.auto_settle_sweep(cx);
        });
        page_col()
            .child(sect(c, "Terminals").child(rows(c).child(srow(c, "Text size").desc("Also ⌘= / ⌘- / ⌘0, or ⌘ + scroll over a terminal.").reset(self.reset_button("terminal.size", c, cx)).control(stepper))))
            .child(sect(c, "Code editor").child(rows(c).child(
                srow(c, "Open projects and worktrees in")
                    .desc(if no_editors { "No supported editor found on this Mac." } else { "Picked from the editors installed on this Mac." })
                    .reset(self.reset_button("editor", c, cx))
                    .control(editor_select),
            )))
            .child(sect(c, "Idle threads").child(
                rows(c)
                    .child(srow(c, "Settle idle threads").desc("A thread nobody touched for the time below (no message sent, no work by it or its sub-agents) moves to Settled, and its agents stop until it is used again. Anything working, asking, with a running sub-agent or background process, or open right now stays. Working in it again, or sending a message, brings it back.").reset(self.reset_button("sidebar.autoSettle", c, cx)).control(settle_toggle))
                    .child(srow(c, "Settle after").desc("How long a thread sits untouched first.").reset(self.reset_button("sidebar.autoSettleHours", c, cx)).control(settle_after).disabled(!settle_on, "Turn on “Settle idle threads” to change this")),
            ))
            .child(sect(c, "Keyboard")
                .child(rows(c).child(
                    link_row(c, "edit-shortcuts", srow(c, "Keyboard shortcuts").desc("See every shortcut and change any of them.").reset(self.reset_button("shortcuts", c, cx)).control(row_chevron(c)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_state(cx, |s| {
                                s.cheat_sheet_open = true;
                                s.settings_open = false;
                            });
                        })),
                ))
                .child(kbds))
    }

    fn page_browser(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let cfg = self.state.read(cx).browser_settings();
        let quality = cfg.quality;
        let fps_control = self.seg_control(
            "browser-fps",
            vec![(0u32, "Auto"), (60, "60 fps"), (30, "30 fps"), (15, "15 fps"), (10, "10 fps")],
            cfg.max_fps,
            c,
            cx,
            |this, fps, cx| this.set_rest(BROWSER_SETTINGS_GROUP, "maxFps", json!(fps), cx),
        );
        let quality_control = self.stepper(
            "browser-quality",
            format!("{quality}%"),
            c,
            cx,
            (quality > MIN_BROWSER_QUALITY).then_some(move |this: &mut Self, cx: &mut Context<Self>| {
                this.set_rest(BROWSER_SETTINGS_GROUP, "quality", json!(quality.saturating_sub(BROWSER_QUALITY_STEP).max(MIN_BROWSER_QUALITY)), cx)
            }),
            (quality < MAX_BROWSER_QUALITY).then_some(move |this: &mut Self, cx: &mut Context<Self>| {
                this.set_rest(BROWSER_SETTINGS_GROUP, "quality", json!(quality.saturating_add(BROWSER_QUALITY_STEP).min(MAX_BROWSER_QUALITY)), cx)
            }),
        );
        let scale_tenths = (cfg.scale * 10.0).round() as u8;
        let scale_control = self.seg_control("browser-scale", vec![(0u8, "Auto"), (10, "1×"), (15, "1.5×"), (20, "2×")], scale_tenths, c, cx, |this, v, cx| {
            this.set_rest(BROWSER_SETTINGS_GROUP, "scale", json!(f64::from(v) / 10.0), cx)
        });
        let remote_quality_control = self.seg_control(
            "browser-remote-quality",
            vec![(None, "Auto"), (Some(45u8), "Low"), (Some(65), "Medium"), (Some(85), "High")],
            cfg.remote_quality,
            c,
            cx,
            |this, q, cx| this.set_rest(BROWSER_SETTINGS_GROUP, "remoteQuality", q.map_or(Value::Null, |q| json!(q)), cx),
        );
        let gpu_on = cfg.hardware_acceleration;
        let gpu_control = self.toggle("browser-gpu", gpu_on, c, cx, move |this, cx| {
            this.set_rest(BROWSER_SETTINGS_GROUP, "hardwareAcceleration", json!(!gpu_on), cx);
        });
        let restart_needed = crate::backend::app().state::<winfer_backend::browser::BrowserManager>().gpu_restart_needed();
        // Pages are the app's own views, not a stream, and their Chromium lives as long as the app.
        let native = crate::ui::browser::native::active();
        let restart = restart_needed.then(|| {
            if native {
                return srow(c, "Restart required")
                    .badge(super::settings_kit::badge_icon(c.warning, IconName::Clock, "Pending"))
                    .desc("The browser is running with the previous GPU setting, until winfer restarts.")
                    .control(plain_button(c, "browser-restart", "Restart winfer").on_click(|_, _, cx| cx.restart()));
            }
            srow(c, "Restart required")
                .badge(super::settings_kit::badge_icon(c.warning, IconName::Clock, "Pending"))
                .desc("Chromium is running with the previous GPU setting. Restarting saves cookies and closes open tabs.")
                .control(plain_button(c, "browser-restart", "Restart browser").on_click(cx.listener(|_, _, _, cx| {
                    cx.spawn(async move |this, cx| {
                        tauri::async_runtime::spawn(async {
                            crate::backend::app().state::<winfer_backend::browser::BrowserManager>().restart().await;
                        })
                        .await
                        .ok();
                        let _ = this.update(cx, |this, cx| {
                            this.toast("Browser restarted", cx);
                            cx.notify();
                        });
                    })
                    .detach();
                })))
        });
        page_col()
            .when(!native, |page| page.child(sect(c, "Streaming").hint("Applied immediately to open tabs.").child(
                rows(c)
                    .child(srow(c, "Frame rate").desc("Auto follows the page's paint rate. Lower caps reduce CPU and bandwidth usage.").reset(self.reset_button("browser.maxFps", c, cx)).control(fps_control))
                    .child(srow(c, "Image quality").desc("JPEG quality for local browser frames (20–95%). Higher is sharper; lower uses less CPU.").reset(self.reset_button("browser.quality", c, cx)).control(quality_control))
                    .child(srow(c, "Resolution").desc("Display pixel scale. Auto matches your display (2× on Retina); 1× cuts pixel count by 4×.").reset(self.reset_button("browser.scale", c, cx)).control(scale_control)),
            )))
            .child(sect(c, "Paired machines").hint("Applied to remote browser tabs over Winfer Connect.").child(rows(c).child(
                srow(c, "Remote quality")
                    .desc("Auto adapts JPEG quality to LAN and relay speed (30–80%). Low (45%), Medium (65%) and High (85%) pin the quality.")
                    .reset(self.reset_button("browser.remoteQuality", c, cx))
                    .control(remote_quality_control),
            )))
            .child(sect(c, "Engine").hint("Chromium launch flags for this machine's browser.").child(
                rows(c)
                    .child(srow(c, "Hardware acceleration")
                        .desc(if native {
                            "Draw pages with the GPU. Turn off if they glitch or to reduce GPU memory. Takes effect after restarting winfer."
                        } else {
                            "Use GPU acceleration in headless Chromium. Turn off if pages glitch or to reduce GPU memory. Takes effect after restarting the browser."
                        })
                        .reset(self.reset_button("browser.hardwareAcceleration", c, cx))
                        .control(gpu_control))
                    .children(restart),
            ))
    }

    fn page_theme(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx);
        let current = s.theme.clone();
        let def = crate::theme::theme_by_id(&current);
        let system = s.theme_mode == "system";
        let dark = def.mode == "dark";
        let system_dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
        // Each mode's theme: its pick, else the current theme or its counterpart.
        let effective = |m: &str| s.theme_picks.get(m).cloned().unwrap_or_else(|| if def.mode == m { def.id.clone() } else { def.pair.clone() });
        let (dark_pick, light_pick) = (effective("dark"), effective("light"));
        // Light or dark picks that mode's theme and stops following the system.
        let choose = |want_dark: bool| move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
            this.update_state(cx, |s| {
                let cur = crate::theme::theme_by_id(&s.theme);
                let want = if want_dark { "dark" } else { "light" };
                let id = if cur.mode == want { cur.id.clone() } else { s.theme_picks.get(want).cloned().unwrap_or_else(|| cur.pair.clone()) };
                s.theme_mode = "manual".into();
                s.pick_theme(&id, want_dark);
            });
        };
        let follow = cx.listener(|this, _: &ClickEvent, window, cx| {
            let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
            this.update_state(cx, |s| {
                s.theme_mode = "system".into();
                s.theme = s.theme_for_system(dark);
            });
        });
        let mode = seg_track(c)
            .child(seg_item(c, "mode-light", !system && !dark).on_click(cx.listener(choose(false))).child(Icon::new(IconName::Sun).size(ICON_XS)).child("Light"))
            .child(seg_item(c, "mode-dark", !system && dark).on_click(cx.listener(choose(true))).child(Icon::new(IconName::Moon).size(ICON_XS)).child("Dark"))
            .child(seg_item(c, "mode-system", system).on_click(follow).child(Icon::new(IconName::Monitor).size(ICON_XS)).child("System"));
        let cols = grid_cols(self.settings.as_ref().map_or(816.0, |s| s.content_w), 128.0, 12.0);
        let grid_for = |want: &str, picked: &str, cx: &mut Context<Self>| {
            let mut grid = card_grid(cols, px(12.0)).gap_y(px(14.0));
            for t in THEMES.iter().filter(|t| t.mode == want) {
                let id = t.id.clone();
                let selected = t.id == picked;
                let hex = crate::theme::hex;
                let fg = hex(&t.ui.fg);
                let mut ansi = div().absolute().left(relative(0.3)).ml(px(8.0)).top(px(36.0)).flex().gap(px(3.0));
                for i in 1..=5 {
                    ansi = ansi.child(div().size(px(5.0)).rounded_full().bg(hex(&t.ansi[i])));
                }
                // A tiny window in the theme's colours: sidebar lines, a pane with text, the accent.
                let line = || div().h(px(3.0)).w_full().rounded_full().bg(alpha(fg, 0.35));
                let preview = div().relative().h(px(76.0)).rounded(px(9.0)).overflow_hidden().bg(hex(&t.ui.app)).border_1()
                    .border_color(if selected { c.accent } else { c.border_strong })
                    .child(div().absolute().left(px(8.0)).top(px(11.0)).w(relative(0.16)).flex().flex_col().gap(px(4.0)).child(line()).child(line()).child(line()))
                    .child(div().absolute().left(relative(0.3)).right(px(7.0)).top(px(7.0)).bottom(px(7.0)).rounded(px(5.0)).bg(hex(&t.ui.panel)))
                    .child(div().absolute().left(relative(0.3)).ml(px(8.0)).right(px(18.0)).top(px(15.0)).flex().flex_col().gap(px(4.0))
                        .child(div().h(px(3.0)).rounded_full().bg(alpha(fg, 0.3)))
                        .child(div().h(px(3.0)).w(relative(0.7)).rounded_full().bg(alpha(fg, 0.3))))
                    .child(ansi)
                    .child(div().absolute().left(relative(0.3)).ml(px(8.0)).bottom(px(14.0)).w(px(28.0)).h(px(5.0)).rounded(px(3.0)).bg(crate::theme::colors(&id).accent));
                grid = grid.child(
                    div().id(SharedString::from(format!("theme-{id}"))).min_w_0().flex().flex_col().gap(px(7.0)).cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.update_state(cx, |s| s.pick_theme(&id, system_dark))))
                        .child(preview)
                        .child(div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(if selected { c.fg } else { c.muted })
                            .child(div().flex_1().min_w_0().truncate().child(t.name.clone()))
                            .when(selected, |d| d.child(div().size(px(6.0)).rounded_full().bg(c.accent)))),
                );
            }
            grid
        };
        let mode_desc = if system { "Follows your system's light/dark setting, with the theme picked for each below." } else { "Pick a mode, or let your system decide." };
        let dark_grid = grid_for("dark", &dark_pick, cx);
        let light_grid = grid_for("light", &light_pick, cx);
        // How the threads-first sidebar groups threads.
        use crate::model::ThreadGrouping;
        let grouping = ThreadGrouping::read(self.state.read(cx));
        let grouping_picker = self.seg_control_icons(
            "sidebar-group",
            vec![(ThreadGrouping::Lifecycle, IconName::ListTodo, "Lifecycle"), (ThreadGrouping::Workspace, IconName::FolderOpen, "Workspace")],
            grouping,
            c,
            cx,
            |this, g, cx| this.update_state(cx, |s| g.write(s)),
        );
        use crate::model::ThreadDensity;
        let density = ThreadDensity::read(self.state.read(cx));
        let density_picker = self.seg_control_icons(
            "sidebar-density",
            vec![(ThreadDensity::Comfortable, IconName::Rows2, "Comfortable"), (ThreadDensity::Compact, IconName::Rows4, "Compact")],
            density,
            c,
            cx,
            |this, d, cx| this.update_state(cx, |s| d.write(s)),
        );
        let open_as_panes = self.state.read(cx).open_sub_threads_as_panes();
        let subthreads_toggle = self.toggle("sidebar-sub-threads-as-panes", open_as_panes, c, cx, |this, cx| {
            this.update_state(cx, |s| s.set_open_sub_threads_as_panes(!s.open_sub_threads_as_panes()));
        });
        let accent = self.accent_section(c, cx);
        let icons = self.icon_set_section(c, cx);
        let ring = self.usage_ring_section(c, cx);
        page_col()
            .child(sect(c, "Mode").child(rows(c).child(srow(c, "Light or dark").desc(mode_desc).hint("Also the sun/moon button in the sidebar.").reset(self.reset_button("theme", c, cx)).control(mode))))
            .child(accent)
            // Only the themes of the selected mode; System shows both, one for each.
            .when(system || dark, |d| d.child(sect(c, if system { "Dark theme" } else { "Dark themes" }).hint(if system { "Used while your Mac is dark." } else { "The theme winfer uses." }).child(div().pt(SP_4).border_t_1().border_color(c.border).child(dark_grid))))
            .when(system || !dark, |d| d.child(sect(c, if system { "Light theme" } else { "Light themes" }).hint("Also from the command palette (⌘K, “Theme:”).").child(div().pt(SP_4).border_t_1().border_color(c.border).child(light_grid))))
            .child(ring)
            .child(icons)
            .child(sect(c, "Sidebar").child(
                rows(c)
                    .child(srow(c, "Group threads by").desc("Lifecycle: Ready, Working and Settled sections with workspace filter chips. Workspace: threads grouped under each workspace, with Settled at the bottom.").reset(self.reset_button("sidebar.grouping", c, cx)).control(grouping_picker))
                    .child(srow(c, "Thread rows").desc("Comfortable: two lines per thread with its branch. Compact: one line each, so about twice as many fit. Also “Sidebar: Compact threads” in the command palette.").reset(self.reset_button("sidebar.threadDensity", c, cx)).control(density_picker))
                    .child(srow(c, "Open sub-agents as panes").desc("Off: task agents start as headless sub-agents inside their task instead of tiling into the workspace. On: open every task sub-agent as a workspace pane.").reset(self.reset_button("sidebar.subThreadsAsPanes", c, cx)).control(subthreads_toggle))
            ))
    }

    /// Appearance → Icons: the set in a dropdown, each with a sample of its glyphs.
    fn icon_set_section(&mut self, c: Colors, cx: &mut Context<Self>) -> Sect {
        const SAMPLE: [&str; 8] = ["house", "square-terminal", "bot", "folder-open", "git-branch", "search", "settings", "trash"];
        let picked = crate::icons::index_of(&self.state.read(cx).icon_set);
        let set = &crate::icons::SETS[picked];
        let options = crate::icons::SETS.iter().map(|s| (s.id.to_string(), s.name.to_string())).collect();
        // Drawn straight from each set's own paths, whichever set is in use.
        let sample = |id: &str| {
            let mut sample = div().flex().flex_shrink_0().items_center().gap(px(9.0));
            for name in SAMPLE {
                let path = crate::icons::path_in(id, &format!("icons/{name}.svg"));
                sample = sample.child(svg().path(path).size(px(16.0)).flex_shrink_0().text_color(c.fg));
            }
            sample.into_any_element()
        };
        let select = self.select_button_art("icon-set", set.name.into(), options, 380.0, &sample, c, cx, |this, id, cx| this.update_state(cx, |s| s.icon_set = id.into()));
        let row = srow(c, "Icon set").desc(set.about).reset(self.reset_button("iconSet", c, cx)).control(select);
        sect(c, "Icons").hint("The icons across the app. Brand logos stay as they are.").child(rows(c).child(row))
    }

    /// Appearance → Accent: the presets and a custom colour, and whether other themes keep theirs.
    fn accent_section(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let (accent, theme_accent) = {
            let s = self.state.read(cx);
            (s.accent.clone(), s.theme_accent)
        };
        let custom = crate::theme::is_hex_colour(&accent);
        let hex = crate::theme::hex;
        let input = self.settings.as_ref().map(|s| s.accent_hex.clone());
        // A 22px circle in a ring that shows when it is the one picked.
        let swatch = |id: &str, fill: Option<Hsla>, on: bool, tip: String| {
            let inner = div().size(px(22.0)).rounded_full()
                .when_some(fill, |d, f| d.bg(f))
                .when(fill.is_none(), |d| d.bg(linear_gradient(135.0, linear_color_stop(hex("#fbbf24"), 0.0), linear_color_stop(hex("#e070d8"), 1.0))))
                .border_1().border_color(alpha(if c.light { gpui_kit::black() } else { gpui_kit::white() }, if c.light { 0.12 } else { 0.1 }));
            div().id(SharedString::from(format!("accent-{id}"))).size(px(30.0)).flex_shrink_0().p(px(2.0)).rounded_full().border_2().cursor_pointer()
                .border_color(if on { c.accent } else { gpui_kit::transparent_black() })
                .when(!on, move |d| d.hover(move |d| d.border_color(c.border_strong)))
                .tooltip(crate::ui::code_view::tip(tip))
                .child(inner)
        };
        let mut swatches = div().flex().items_center().gap(SP_2);
        for (id, label, dark, light) in crate::theme::ACCENTS {
            let fill = if id == "mono" { c.fg } else { hex(if c.light { light } else { dark }) };
            let tip = if id == crate::model::DEFAULT_ACCENT { format!("{label} (default)") } else { label.to_string() };
            swatches = swatches.child(swatch(id, Some(fill), accent == id, tip).on_click(cx.listener(move |this, _, _, cx| this.update_state(cx, |s| s.accent = id.into()))));
        }
        let typed = input.as_ref().map(|i| i.read(cx).value().trim().to_lowercase()).filter(|t| crate::theme::is_hex_colour(t)).unwrap_or_else(|| CUSTOM_ACCENT.into());
        let custom_fill = custom.then(|| hex(&accent));
        swatches = swatches.child(swatch("custom", custom_fill, custom, "Custom colour".into()).on_click(cx.listener(move |this, _, _, cx| {
            let typed = typed.clone();
            this.update_state(cx, |s| s.accent = typed);
        })));
        let name = match crate::theme::ACCENTS.iter().find(|a| a.0 == accent) {
            Some((id, label, ..)) if *id == crate::model::DEFAULT_ACCENT => format!("{label} (default)"),
            Some((_, label, ..)) => label.to_string(),
            None if custom => format!("Custom · {accent}"),
            None => "Blue (default)".into(),
        };
        let keep = self.toggle("accent-theme-own", theme_accent, c, cx, |this, cx| this.update_state(cx, |s| s.theme_accent = !s.theme_accent));
        let mut list = rows(c)
            .child(srow(c, "Accent colour").icon(IconName::Palette).desc(format!("{name}. Marks focus, selection, links and switches; buttons stay ink.")).reset(self.reset_button("accent", c, cx)).control(swatches));
        if let (true, Some(input)) = (custom, input) {
            list = list.child(srow(c, "Custom colour").icon(IconName::Pipette).desc("Light themes get a darker shade so text on it stays readable.").control(
                super::settings_kit::field(c, 150.0).pl(SP_4).gap(SP_2)
                    .child(div().size(px(10.0)).flex_shrink_0().rounded_full().bg(c.accent))
                    .child(div().flex_1().min_w_0().font_family(crate::fonts::mono(cx)).child(Input::new(&input).appearance(false).text_size(T_SM))),
            ));
        }
        list = list.child(srow(c, "Keep each theme's own accent").icon(IconName::Layers).desc("Catppuccin, Nord, Dracula… keep theirs. Off: your accent in every theme. winfer's own themes always use yours.").reset(self.reset_button("themeAccent", c, cx)).control(keep));
        div().child(sect(c, "Accent").child(list))
    }

    pub(super) fn render_settings(&mut self, c: &Colors, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.state.read(cx).settings_open {
            self.settings = None;
            return None;
        }
        self.settings_ui(window, cx);
        let c = *c;
        let mut page = self.state.read(cx).settings_page.clone();
        // Custom APIs (formerly Local models) used to be a page of their own; they are a tab of WinferCode now.
        if page == "local-models" || page == "custom-apis" {
            page = "winfer-code".into();
            self.harness_page.ui.tab = super::settings_code::CodeTab::Local;
            self.state.update(cx, |s, _| s.settings_page = page.clone());
        }
        let (group, (id, label, page_glyph, description)) = page_info(&page);
        let viewport = window.viewport_size();
        let (w, h) = {
            let ui = self.settings.as_mut().expect("settings ui");
            ui.last_page.insert(group, id);
            modal_size(ui.size, (f32::from(viewport.width), f32::from(viewport.height)))
        };
        let (search, scroll, sel, open, scrolled, cmd_held, side_w) = {
            let ui = self.settings.as_mut().expect("settings ui");
            let side_w = side_width(w, ui.search_open);
            // The panel's width: the window without its border, the sidebar, the frame and the panel's border.
            let panel_w = w - side_w - FRAME - 4.0;
            let pad = if panel_w < 700.0 { 20.0 } else { 32.0 };
            ui.content_w = panel_w.min(CONTENT_MAX_W) - 2.0 * pad;
            if ui.nav_page != id {
                if ui.nav_scroll.bounds().size.height > px(0.0) {
                    ui.nav_page = id;
                    ui.nav_scroll.scroll_to_item(nav_index(id));
                } else if !ui.search_open {
                    // Not laid out yet: its rows have no place to scroll to before the next frame.
                    window.request_animation_frame();
                }
            }
            (ui.search.clone(), ui.page_scroll.clone(), ui.search_sel, ui.search_open, ui.scrolled, ui.cmd_held, side_w)
        };
        let icons_only = side_w == SIDE_W_ICONS;
        let pad = if w - side_w - FRAME - 4.0 < 700.0 { 20.0 } else { 32.0 };
        self.settings_flash_frame(c, &scroll, window);
        let query = search.read(cx).value().trim().to_string();
        let groups = if open { search_groups(&query) } else { Vec::new() };
        let searching = open && !query.is_empty();

        // Pages with changed settings (a quiet dot on their row, and the Reset page button).
        let changed: HashMap<&'static str, usize> = settings_pages().into_iter().map(|(p, _)| (p, super::settings_resets::changed_on(self.state.read(cx), p).len())).collect();
        let updating = self.updates.is_installing() || self.updates.is_checking();
        let update_waits = self.updates.available.is_some();
        let counts: HashMap<&'static str, usize> = [("agents", self.agents_to_update(cx).len()), ("plugins", self.plugin_updates().len()), ("skills", self.outdated_skills().len()), ("updates", usize::from(update_waits) + self.machines_to_update().len())].into_iter().collect();

        // The sidebar: search, the pages (or the search's results), then winfer's version.
        let update_pill = self.updates.available.as_ref().map(|a| a.version.clone()).map(|v| {
            let installing = self.updates.is_installing();
            let tip = if installing { format!("Installing winfer {v}…") } else { format!("winfer {v} is available") };
            let text = if installing { self.updates.install_percent().map_or_else(|| "Updating…".to_string(), |pct| format!("{pct}%")) } else { "Update".to_string() };
            let icon: AnyElement = if installing {
                super::updates_ui::spinning_icon(IconName::LoaderCircle, 11.0, None, "settings-update-pill-spin").into_any_element()
            } else {
                Icon::new(IconName::Download).size(px(11.0)).into_any_element()
            };
            div().id("settings-update-pill").flex_shrink_0().h(px(20.0)).flex().items_center().gap(SP_2).rounded_full().px(SP_4).bg(c.accent_soft).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.accent).cursor_pointer()
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.open_settings_page("updates", window, cx)))
                .child(icon)
                .child(text)
        });
        let focused = search.read(cx).focus_handle(cx).is_focused(window);
        let start_search = cx.listener(|this: &mut Self, _: &ClickEvent, window, cx| {
            if let Some(s) = this.settings.as_mut() {
                s.search_open = true;
                s.search.update(cx, |i, cx| i.focus(window, cx));
            }
            cx.notify();
        });
        let search_box: AnyElement = if icons_only {
            crate::ui::kit::icon_button(c, "settings-search", false).mx_auto().tooltip(crate::ui::kit::tip("Search settings (⌘F)")).on_click(start_search)
                .child(Icon::new(IconName::Search).size(ICON_SM)).into_any_element()
        } else {
            div().id("settings-search").h(H_NAV).flex().items_center().pl(SP_5).pr(SP_3).rounded(px(9.0)).border_1().text_color(c.subtle)
                .map(|d| if focused { d.bg(c.panel).border_color(c.border_strong) } else { d.border_color(c.edge) })
                .on_click(start_search)
                .child(Icon::new(IconName::Search).size(ICON_SM).flex_shrink_0())
                .child(div().flex_1().min_w_0().text_color(c.fg).child(Input::new(&search).appearance(false).text_size(T_MD)))
                .when(!query.is_empty(), |d| d.child(crate::ui::kit::icon_button(c, "settings-search-clear", true).size(px(20.0))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        if let Some(s) = this.settings.as_ref() {
                            s.search.update(cx, |i, cx| i.set_value("", window, cx));
                        }
                        cx.notify();
                    }))
                    .child(Icon::new(IconName::X).size(ICON_XS))))
                .when(query.is_empty(), |d| d.child(kbd_key(c, "⌘F")))
                .into_any_element()
        };
        let nav: AnyElement = if searching {
            self.settings_search_results(c, &query, &groups, sel, cx).into_any_element()
        } else {
            let ui = self.settings.as_ref().expect("settings ui");
            let (nav_scroll, last_page) = (ui.nav_scroll.clone(), ui.last_page.clone());
            let mut list = div().id("settings-nav").flex_1().min_h_0().flex().flex_col().px(if icons_only { SP_3 } else { SP_5 }).pb(SP_3).overflow_y_scroll().track_scroll(&nav_scroll);
            for (gi, (g, pages)) in GROUPS.iter().enumerate() {
                if gi > 0 {
                    list = list.child(if icons_only {
                        div().flex_shrink_0().h(px(9.0)).flex().items_center().child(div().w_full().h(px(1.0)).bg(c.border))
                    } else {
                        div().flex_shrink_0().h(px(27.0)).flex().items_end().px(SP_5).pb(px(4.0)).text_size(T_XS).font_weight(FontWeight::MEDIUM).text_color(c.subtle).child(g.to_uppercase())
                    });
                }
                let digit_page = page_for_group(gi, &last_page);
                for (pid, plabel, picon, _) in pages.iter().copied() {
                    let on = pid == id;
                    let count = counts.get(pid).copied().unwrap_or(0);
                    // What waits for you is counted in the accent; changed settings get a quiet dot.
                    let mark: Option<AnyElement> = if cmd_held && digit_page == Some(pid) && !icons_only {
                        Some(kbd_key(c, &format!("⌘{}", gi + 1)).into_any_element())
                    } else if pid == "updates" && updating {
                        Some(div().size(px(6.0)).rounded_full().bg(c.accent).with_animation("settings-nav-updating", Animation::new(Duration::from_millis(1200)).repeat().with_max_fps(30.0), |b, t| b.opacity(0.35 + 0.65 * (0.5 + 0.5 * (t * std::f32::consts::TAU).sin()))).into_any_element())
                    } else if count > 0 && icons_only {
                        Some(div().size(px(6.0)).rounded_full().bg(c.accent).into_any_element())
                    } else if count > 0 {
                        Some(super::settings_kit::count_pill(c, count, true).into_any_element())
                    } else if changed.get(pid).copied().unwrap_or(0) > 0 && !icons_only {
                        Some(div().size(px(5.0)).rounded_full().bg(c.subtle).into_any_element())
                    } else {
                        None
                    };
                    let icon = page_icon(c, pid, picon, on);
                    // The thread sidebar's rows: the open one raised, with a hairline and a soft shadow.
                    let row = div().id(SharedString::from(format!("settings-nav-{pid}"))).relative().flex_shrink_0().h(H_BTN).flex().items_center().rounded(R_MD).border_1().text_size(T_MD).cursor_pointer()
                        .map(|d| if on { d.bg(c.raised).border_color(c.border_strong).shadow(crate::ui::kit::shadow_xs(c)).text_color(c.fg).font_weight(FontWeight::MEDIUM) } else { d.border_color(gpui_kit::transparent_black()).text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)) })
                        .on_click(cx.listener(move |this, _, window, cx| this.open_settings_page(pid, window, cx)));
                    list = list.child(if icons_only {
                        row.justify_center().tooltip(crate::ui::kit::tip(plabel)).child(icon).children(mark.map(|m| div().absolute().top(px(4.0)).right(px(5.0)).child(m)))
                    } else {
                        row.gap(SP_5).pl(px(9.0)).pr(SP_2).child(icon).child(div().flex_1().min_w_0().truncate().child(plabel))
                            .children(mark.map(|m| div().flex_shrink_0().min_w(px(20.0)).flex().items_center().justify_center().child(m)))
                    });
                }
            }
            list.into_any_element()
        };
        let logo = img(super::sidebar::LOGO.clone()).size(H_BTN).flex_shrink_0().rounded(R_MD).object_fit(ObjectFit::Cover);
        let foot = if icons_only {
            div().flex_shrink_0().flex().justify_center().pt(SP_4).pb(SP_1).child(logo)
        } else {
            div().flex_shrink_0().mx(SP_5).pt(SP_4).pb(SP_1).border_t_1().border_color(c.border).flex().items_center().gap(SP_5)
                .child(logo)
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("winfer"))
                    .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(format!("{} · {}", self.updates.version, self.updates.channel_label()))))
                .children(update_pill)
        };
        let side = div().w(px(side_w)).flex_shrink_0().min_h_0().flex().flex_col()
            .child(div().flex_shrink_0().px(if icons_only { SP_3 } else { SP_5 }).pt(SP_1).pb(SP_4).child(search_box))
            .child(nav)
            .child(foot);

        // Above the page: its name once the header has scrolled away, Esc and close.
        let bar = div().flex_shrink_0().h(px(38.0)).flex().items_center().gap(SP_4).pl(px(pad)).pr(SP_4).border_b_1().border_color(if scrolled { c.border } else { gpui_kit::transparent_black() })
            .child(div().flex_1().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).when(scrolled, |d| d.child(label)))
            .child(kbd_key(c, "esc"))
            .child(crate::ui::kit::icon_button(c, "settings-close", true)
                .tooltip(crate::ui::kit::tip("Close"))
                .on_click(cx.listener(|this, _, _, cx| this.update_state(cx, |s| s.settings_open = false)))
                .child(Icon::new(IconName::X).size(ICON_SM)));

        // The page: header (title, description, Reset page), its tabs, its content.
        let changed_here = changed.get(id).copied().unwrap_or(0);
        let page_id = id;
        let reset_page = (changed_here > 0).then(|| {
            crate::ui::kit::button(c, "reset-page", crate::ui::kit::Look::Line)
                .tooltip(crate::ui::kit::tip("Put every changed setting on this page back to its default"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut n = 0;
                    this.update_state(cx, |s| n = super::settings_resets::reset_page(s, page_id));
                    this.toast(format!("Reset {n} setting{}", if n == 1 { "" } else { "s" }), cx);
                }))
                .child(Icon::new(IconName::Undo2).size(ICON_XS))
                .child("Reset page")
                .child(super::settings_kit::badge(c.accent, changed_here.to_string()))
        });
        // The page's icon on a raised tile, as in the sidebar beside it.
        let tile = div().size(px(38.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(10.0)).bg(c.raised).border_1().border_color(c.border_strong).shadow(crate::ui::kit::shadow_xs(c))
            .child(if id == "winfer-code" { crate::ui::code_pickers::mark(c, "winfer", 18.0, 1.0).into_any_element() } else { Icon::new(page_glyph).size(px(19.0)).text_color(c.fg).into_any_element() });
        let action = self.settings_page_action(id, c, cx);
        let phead = div().flex().items_center().gap(px(14.0)).pt(SP_3).pb(SP_3)
            .child(tile)
            .child(div().flex_1().min_w_0().flex().flex_col()
                .child(div().text_size(T_XL).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(label))
                .child(div().mt(px(3.0)).text_size(T_MD).text_color(c.muted).child(description)))
            .children(reset_page)
            .children(action);
        let tabs = self.settings_page_tabs(id, c, cx);
        let content: AnyElement = match id {
            "general" => self.page_general(c, cx).into_any_element(),
            "theme" => self.page_theme(c, window, cx).into_any_element(),
            "browser" => self.page_browser(c, cx).into_any_element(),
            "agents" => self.page_agents(c, window, cx).into_any_element(),
            "data" => self.page_data(c, cx).into_any_element(),
            "diagnostics" => self.page_diagnostics(c, window, cx).into_any_element(),
            "accounts" => self.page_accounts(c, window, cx).into_any_element(),
            "voice" => self.page_voice(c, window, cx).into_any_element(),
            "jarvis" => self.page_jarvis(c, window, cx).into_any_element(),
            "home" => self.page_home(c, window, cx).into_any_element(),
            "ai" => self.page_ai(c, window, cx).into_any_element(),
            "plugins" => self.page_plugins(c, window, cx).into_any_element(),
            "skills" => self.page_skills(c, window, cx).into_any_element(),
            "winfer-code" => self.page_harness(c, window, cx).into_any_element(),
            "mobile" => self.page_mobile(c, window, cx).into_any_element(),
            "connect" => self.page_connect(c, window, cx).into_any_element(),
            "integrations" => self.page_integrations(c, cx).into_any_element(),
            "usage" => {
                if self.usage_page.machine.is_some() {
                    // A paired server's numbers, drawn as this machine's are.
                    self.swap_machine_usage();
                    let page = self.page_usage(c, cx).into_any_element();
                    self.swap_machine_usage();
                    page
                } else {
                    self.with_shared_usage(|this| this.page_usage(c, cx).into_any_element())
                }
            }
            "updates" => self.page_updates(c, cx).into_any_element(),
            _ => div().text_size(T_SM).text_color(c.subtle).child(format!("The {label} page isn't in the native build yet.")).into_any_element(),
        };
        let body = div().id(SharedString::from(format!("settings-page-{id}"))).flex_1().min_h_0().overflow_y_scroll().track_scroll(&scroll)
            .on_scroll(cx.listener(|this, _, _, cx| {
                if let Some(s) = this.settings.as_mut() {
                    let now = s.page_scroll.offset().y < px(-4.0);
                    if now != s.scrolled {
                        s.scrolled = now;
                        cx.notify();
                    }
                }
            }))
            .child(div().w_full().max_w(px(CONTENT_MAX_W)).mx_auto().px(px(pad)).pb(px(56.0)).flex().flex_col()
                .child(phead)
                .children(tabs)
                .child(div().pt(SP_3).child(content)));

        let grip = div().id("settings-grip").absolute().right(px(3.0)).bottom(px(3.0)).size(px(12.0)).cursor(CursorStyle::ResizeUpLeftDownRight)
            .on_drag(SettingsGrip, |g, _, _, cx| cx.new(|_| g.clone()))
            .child(div().absolute().right(px(2.0)).bottom(px(2.0)).w(px(8.0)).h(px(8.0)).border_r_1().border_b_1().border_color(c.subtle).rounded_br(px(3.0)).opacity(0.6));
        let modal = div().id("settings").relative().w(px(w)).h(px(h)).flex().py(px(FRAME)).pr(px(FRAME)).rounded(px(14.0)).border_1().border_color(c.border_strong).bg(c.app).shadow_2xl()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                // A click outside the search brings the pages back (the box itself reopens the results).
                if let Some(s) = this.settings.as_mut().filter(|s| s.search_open) {
                    s.search_open = false;
                    cx.notify();
                }
            }))
            .on_modifiers_changed(cx.listener(|this, e: &ModifiersChangedEvent, _, cx| {
                if let Some(s) = this.settings.as_mut() {
                    if s.cmd_held != e.modifiers.platform {
                        s.cmd_held = e.modifiers.platform;
                        cx.notify();
                    }
                }
            }))
            .child(side)
            .child(div().flex_1().min_w_0().min_h_0().flex().flex_col().rounded(px(10.0)).border_1().border_color(c.edge).bg(c.panel).overflow_hidden().child(bar).child(body))
            .child(grip);
        Some(
            div().id("settings-backdrop").absolute().size_full().flex().items_center().justify_center().bg(c.scrim).occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.update_state(cx, |s| s.settings_open = false)))
                .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<SettingsGrip>, window, cx| {
                    // The window stays centred, so it grows by twice what the corner moves.
                    let vp = window.viewport_size();
                    let (mx, my) = (f32::from(e.event.position.x - vp.width / 2.0), f32::from(e.event.position.y - vp.height / 2.0));
                    if let Some(s) = this.settings.as_mut() {
                        s.size = Some(modal_size(Some((mx * 2.0, my * 2.0)), (f32::from(vp.width), f32::from(vp.height))));
                    }
                    cx.notify();
                }))
                .child(modal)
                .into_any_element(),
        )
    }

    /// The search results in place of the sidebar's pages: grouped by page, the matched words
    /// highlighted, the current one lit. Empty: what to try instead.
    fn settings_search_results(&self, c: Colors, query: &str, groups: &[(&'static str, Vec<Hit>)], sel: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let hits_scroll = self.settings.as_ref().expect("settings ui").hits_scroll.clone();
        let mark = HighlightStyle { background_color: Some(alpha(c.accent, 0.28)), ..Default::default() };
        let styled = |text: &str| StyledText::new(text.to_string()).with_highlights(highlight_ranges(text, query).into_iter().map(|r| (r, mark)));
        let total: usize = groups.iter().map(|g| g.1.len()).sum();
        let mut list = div().id("settings-search-hits").flex_1().min_h_0().flex().flex_col().px(SP_5).pb(SP_3).overflow_y_scroll().track_scroll(&hits_scroll)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let mut n = 0;
        for (page, hits) in groups {
            let (g, (_, page_label, picon, _)) = page_info(page);
            list = list.child(div().flex_shrink_0().px(SP_5).pt(SP_4).pb(SP_2).truncate().text_size(T_XS).text_color(c.subtle).child(format!("{g} › {page_label}")));
            for hit in hits {
                let i = n;
                n += 1;
                let on = i == sel;
                let (pid, plabel, is_page) = (hit.page, hit.label, hit.is_page);
                let sub = hit.words.trim();
                list = list.child(
                    div().id(SharedString::from(format!("settings-hit-{i}"))).flex_shrink_0().flex().items_center().gap(SP_4).px(px(9.0)).py(px(5.0)).rounded(px(9.0)).border_1().border_color(gpui_kit::transparent_black()).cursor_pointer().min_w_0()
                        .when(on, |d| d.bg(c.raised).border_color(c.edge))
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            if let Some(s) = this.settings.as_mut().filter(|s| *hovered && s.search_sel != i) {
                                s.search_sel = i;
                                cx.notify();
                            }
                        }))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_settings_hit(pid, plabel, is_page, window, cx);
                        }))
                        .when(hit.is_page, |d| d.child(page_icon(c, pid, picon, on)))
                        .child(div().flex_1().min_w_0().flex().flex_col()
                            .child(div().truncate().text_size(T_MD).text_color(c.fg).child(styled(hit.label)))
                            .when(!sub.is_empty(), |d| d.child(div().truncate().text_size(T_XS).text_color(c.subtle).child(styled(sub))))),
                );
            }
        }
        if total == 0 {
            list = list.child(div().flex().flex_col().items_center().gap(SP_1).px(SP_4).py(px(26.0)).text_size(T_SM).text_center().text_color(c.muted)
                .child(div().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(format!("No settings match “{query}”")))
                .child("Try “theme”, “model” or “approve”."));
        }
        list
    }

    /// Opens a search result: its page, the tab that holds it, and clears the search. Its row then
    /// scrolls to the middle of the page and flashes.
    fn open_settings_hit(&mut self, page: &'static str, label: &'static str, is_page: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_page(page, window, cx);
        self.open_tab_for_hit(page, label);
        let flash = hit_anchor(label, is_page).map(|key| Flash::new(key, std::time::Instant::now(), frame_count()));
        if let Some(s) = self.settings.as_mut() {
            s.flash = flash;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The keys of the settings window, ahead of the app's shortcuts: ⌘F or / to search, ⌘1–6 for a
    /// group, ⌘[ ⌘] for the page before or after, and ↑↓ ↵ esc in the search results.
    pub(super) fn settings_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.state.read(cx).settings_open || self.recording.is_some() {
            return false;
        }
        let Some(ui) = self.settings.as_ref() else { return false };
        let search = ui.search.clone();
        let in_search = search.read(cx).focus_handle(cx).is_focused(window);
        let typing = in_search || window.focused(cx).is_some_and(|f| f != self.focus && f != self.workspace_focus);
        let k = &event.keystroke;
        let m = &k.modifiers;
        let cmd = m.platform && !m.control && !m.alt;
        if (cmd && k.key == "f") || (!typing && !m.modified() && k.key == "/") {
            search.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
            if let Some(s) = self.settings.as_mut() {
                s.search_open = true;
            }
            cx.notify();
            return true;
        }
        if cmd && !m.shift {
            if let Some(n) = k.key.parse::<usize>().ok().filter(|n| (1..=GROUPS.len()).contains(n)) {
                if let Some(page) = page_for_group(n - 1, &ui.last_page) {
                    self.open_settings_page(page, window, cx);
                }
                return true;
            }
            if k.key == "[" || k.key == "]" {
                let page = sibling_page(&self.state.read(cx).settings_page, if k.key == "]" { 1 } else { -1 });
                self.open_settings_page(page, window, cx);
                return true;
            }
        }
        let query = search.read(cx).value().trim().to_string();
        let open = ui.search_open && !query.is_empty();
        if !open || m.modified() {
            return false;
        }
        let groups = search_groups(&query);
        let hits: Vec<&Hit> = groups.iter().flat_map(|g| &g.1).collect();
        match k.key.as_str() {
            "down" | "up" => {
                if let Some(s) = self.settings.as_mut() {
                    let last = hits.len().saturating_sub(1);
                    s.search_sel = if k.key == "down" { (s.search_sel + 1).min(last) } else { s.search_sel.saturating_sub(1) };
                    s.hits_scroll.scroll_to_item(hit_index(&groups, s.search_sel));
                }
                cx.notify();
                true
            }
            "enter" => {
                if let Some(hit) = hits.get(self.settings.as_ref().map_or(0, |s| s.search_sel)) {
                    let (page, label, is_page) = (hit.page, hit.label, hit.is_page);
                    self.open_settings_hit(page, label, is_page, window, cx);
                }
                true
            }
            "escape" => {
                search.update(cx, |i, cx| i.set_value("", window, cx));
                window.focus(&self.focus, cx);
                if let Some(s) = self.settings.as_mut() {
                    s.search_open = false;
                }
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// Before each frame of the settings page: scrolls the picked result's row to the middle once it
    /// has laid out, and gives the rows this frame's tint. Asks for another frame only while the
    /// flash runs (none once it has faded).
    fn settings_flash_frame(&mut self, c: Colors, scroll: &ScrollHandle, window: &mut Window) {
        let now = std::time::Instant::now();
        let mut tint = None;
        if let Some(s) = self.settings.as_mut() {
            if s.flash.as_ref().is_some_and(|f| f.done(now)) {
                s.flash = None;
            }
            if let Some(f) = s.flash.as_mut() {
                if f.scroll {
                    if let Some(row) = take_anchor(&f.key, f.after_frame) {
                        f.scroll = false;
                        let y = centred_offset(scroll.bounds(), row, scroll.offset().y, scroll.max_offset().y);
                        scroll.set_offset(point(px(0.0), y));
                    }
                }
                tint = Some((f.key.clone(), alpha(flash_tint(&c), f.level(now))));
                window.request_animation_frame();
            }
        }
        begin_frame(tint);
    }

    /// Development aid: picks the first search result for `query`, as a click on it would.
    #[cfg(debug_assertions)]
    pub(super) fn pick_first_settings_hit_for_dev(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = search_groups(query).into_iter().flat_map(|g| g.1).next() else { return };
        if let Ok(path) = std::env::var("WINFER_NATIVE_PICK_FILE") {
            let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            let _ = std::fs::write(path, ms.to_string());
        }
        self.open_settings_hit(hit.page, hit.label, hit.is_page, window, cx);
    }

    /// Development aid: open settings with this search typed in.
    #[cfg(debug_assertions)]
    pub(super) fn settings_ui_for_dev(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_ui(window, cx);
        if let Some(s) = self.settings.as_mut() {
            s.search_open = !query.is_empty();
            s.search.update(cx, |i, cx| i.set_value(query, window, cx));
        }
    }

    /// The Reset button for a setting that differs from its default (None when it doesn't).
    /// `id` is an entry of [`settings_resets::RESETS`]. Same as [`Self::reset_button`].
    pub(super) fn reset_mark(&self, id: &'static str, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.reset_button(id, c, cx)
    }

    /// Development aid: scrolls the settings page down by `y` once it has laid out.
    #[cfg(debug_assertions)]
    pub(super) fn scroll_settings_for_dev(&mut self, y: f32, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_ref() {
                    let max = s.page_scroll.max_offset();
                    s.page_scroll.set_offset(point(px(0.0), (-px(y)).max(-max.y)));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Scrolls the Agents settings page, once it has laid out, so "Available to install" is at the top.
    pub(super) fn scroll_settings_to_install(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.settings.as_mut() {
            s.install_bounds.set(None);
            s.page_tabs.insert("agents", "agents");
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
            let _ = this.update(cx, |this, cx| {
                let Some(s) = this.settings.as_ref() else { return };
                let Some(card) = s.install_bounds.get() else { return };
                let (view, offset, max) = (s.page_scroll.bounds(), s.page_scroll.offset(), s.page_scroll.max_offset());
                // The card's top within the content, minus a little room above it.
                let y = offset.y - (card.top() - view.top()) + px(8.0);
                s.page_scroll.set_offset(point(offset.x, y.clamp(-max.y, px(0.0))));
                cx.notify();
            });
        })
        .detach();
    }

    /// Scrolls the settings page back to its top (e.g. on another tab).
    pub(super) fn scroll_settings_top(&mut self) {
        if let Some(s) = self.settings.as_mut() {
            s.page_scroll.set_offset(point(px(0.0), px(0.0)));
            s.open_select = None;
        }
    }

    /// Development aid: scrolls the settings page down by `dy` px.
    pub(super) fn scroll_settings_by(&mut self, dy: f32) {
        if let Some(s) = self.settings.as_mut() {
            s.page_scroll.set_offset(point(px(0.0), px(-dy)));
            s.scrolled = dy > 4.0;
        }
    }

    /// Opens a settings page (from the navigation or a search result) and clears the search.
    pub(super) fn open_settings_page(&mut self, page: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if page == "local-models" || page == "custom-apis" {
            self.harness_page.ui.tab = super::settings_code::CodeTab::Local;
            return self.open_settings_page("winfer-code", window, cx);
        }
        self.close_teams_projects(cx);
        if let Some(s) = self.settings.as_ref() {
            s.page_scroll.set_offset(point(px(0.0), px(0.0)));
        }
        if let Some(s) = self.settings.as_mut() {
            s.open_select = None;
            s.search_open = false;
            s.scrolled = false;
            s.flash = None;
            s.search.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.update_state(cx, |s| {
            s.settings_open = true;
            s.settings_page = page.to_string();
        });
    }

    /// The shortcut recording in the shortcut sheet: true if the key went to it.
    pub(super) fn record_shortcut(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.recording.clone() else { return false };
        if event.keystroke.key == "escape" {
            self.recording = None;
            cx.notify();
            return true;
        }
        let Some(mut chord) = event_chord(&event.keystroke) else { return true };
        let binding: Option<&Binding> = BINDINGS.iter().find(|b| b.id == id);
        if binding.is_some_and(|b| b.digit.is_some()) {
            let parts: Vec<&str> = chord.split('+').collect();
            if !parts.last().is_some_and(|k| k.len() == 1 && k.chars().all(|c| c.is_ascii_digit())) {
                self.toast("Numbered shortcuts end in a digit", cx);
                return true;
            }
            chord = format!("{}+#", parts[..parts.len() - 1].join("+"));
        }
        let overrides = self.state.read(cx).shortcuts.clone();
        let mut expanded: Vec<String> = vec![chord.clone()];
        if chord.contains('#') {
            expanded = (1..=9).map(|n| chord.replace('#', &n.to_string())).collect();
        }
        let clash = BINDINGS.iter().find(|b| b.id != id && chord_for(b, &overrides).is_some_and(|c| expanded.contains(&c)));
        if let Some(b) = clash {
            let title = b.title.clone();
            self.toast(format!("{} is used by “{title}”", format_chord(&chord)), cx);
            return true;
        }
        self.recording = None;
        self.update_state(cx, |s| {
            s.shortcuts.insert(id, chord);
        });
        true
    }
}

#[cfg(test)]
mod settings_search_tests {
    use super::{GROUPS, SEARCH_INDEX, SIDE_W, SIDE_W_ICONS, SIDE_W_SMALL, highlight_ranges, hit_index, matches_words, modal_size, nav_index, page_for_group, page_info, search_groups, search_settings, settings_pages, sibling_page, side_width};
    use std::collections::HashMap;

    #[test]
    fn index_text_has_no_markup() {
        for (page, label, words) in SEARCH_INDEX.iter() {
            for junk in ["&lt;", "&gt;", "font-mono", "items-center", "rounded-full", "terminal.zoom", "ui.palette"] {
                assert!(!label.contains(junk) && !words.contains(junk), "{page} / {label}: {words}");
            }
        }
        assert!(SEARCH_INDEX.iter().any(|e| e.0 == "theme" && e.1 == "Dark theme"));
        assert!(SEARCH_INDEX.iter().any(|e| e.0 == "ai" && e.1 == "Signed in"));
    }

    #[test]
    fn pages_sit_in_six_groups_in_order() {
        let groups: Vec<&str> = GROUPS.iter().map(|g| g.0).collect();
        assert_eq!(groups, ["App", "Coding agents", "Assistant", "Add-ons", "Devices", "System"]);
        assert_eq!(settings_pages().len(), 19);
        for (page, group) in [("browser", "App"), ("accounts", "Coding agents"), ("usage", "Coding agents"), ("home", "Assistant"), ("skills", "Add-ons"), ("connect", "Devices"), ("updates", "System")] {
            assert_eq!(page_info(page).0, group);
        }
    }

    #[test]
    fn brackets_step_through_the_whole_list_and_wrap() {
        assert_eq!(sibling_page("general", 1), "theme");
        assert_eq!(sibling_page("browser", 1), "agents");
        assert_eq!(sibling_page("agents", -1), "browser");
        assert_eq!(sibling_page("general", -1), "diagnostics");
        assert_eq!(sibling_page("diagnostics", 1), "general");
    }

    #[test]
    fn digits_open_the_last_page_of_a_group() {
        let mut last = HashMap::new();
        assert_eq!(page_for_group(0, &last), Some("general"));
        assert_eq!(page_for_group(5, &last), Some("updates"));
        assert_eq!(page_for_group(6, &last), None);
        last.insert("System", "diagnostics");
        assert_eq!(page_for_group(5, &last), Some("diagnostics"));
    }

    #[test]
    fn rows_are_counted_with_their_headings() {
        // The first group has no heading, every other one does.
        assert_eq!(nav_index("general"), 0);
        assert_eq!(nav_index("browser"), 2);
        assert_eq!(nav_index("agents"), 4);
        assert_eq!(nav_index("diagnostics"), 19 + 5 - 1);
        let groups = search_groups("browser");
        assert!(groups.len() > 1);
        assert_eq!(hit_index(&groups, 0), 1);
        assert_eq!(hit_index(&groups, groups[0].1.len()), groups[0].1.len() + 2);
    }

    #[test]
    fn the_sidebar_shrinks_with_the_window() {
        assert_eq!(side_width(1120.0, false), SIDE_W);
        assert_eq!(side_width(800.0, false), SIDE_W_SMALL);
        assert_eq!(side_width(640.0, false), SIDE_W_ICONS);
        // The search needs room for its results.
        assert_eq!(side_width(640.0, true), SIDE_W_SMALL);
    }

    #[test]
    fn results_group_by_page_with_the_page_first() {
        let groups = search_groups("browser");
        let (page, hits) = groups.iter().find(|g| g.0 == "browser").expect("browser page");
        assert_eq!(*page, "browser");
        assert!(hits[0].is_page, "{hits:?}");
        assert!(hits.iter().skip(1).all(|h| !h.is_page && h.page == "browser"));
        // Every hit appears once, under its page.
        let flat: usize = groups.iter().map(|g| g.1.len()).sum();
        assert_eq!(flat, search_settings("browser").len());
        assert!(search_groups("zzz-nothing").is_empty());
        assert!(search_groups("").is_empty());
    }

    #[test]
    fn highlights_mark_word_starts_of_the_query() {
        assert_eq!(highlight_ranges("Text size", "size"), vec![5..9]);
        assert_eq!(highlight_ranges("Auto-approve (yolo)", "app"), vec![5..8]);
        assert!(highlight_ranges("Export", "port").is_empty());
        assert_eq!(highlight_ranges("Host / Port", "po ho"), vec![0..2, 7..9]);
        // One-letter words light nothing (they'd light half the list).
        assert!(highlight_ranges("A b c", "a").is_empty());
        assert_eq!(highlight_ranges("Größe ändern", "änd"), vec![8..12]);
    }

    #[test]
    fn the_modal_is_clamped_to_the_window() {
        assert_eq!(modal_size(None, (1440.0, 900.0)), (1120.0, 760.0));
        assert_eq!(modal_size(None, (1000.0, 700.0)), (968.0, 668.0));
        assert_eq!(modal_size(Some((300.0, 200.0)), (1440.0, 900.0)), (640.0, 480.0));
        assert_eq!(modal_size(Some((900.0, 640.0)), (1440.0, 900.0)), (900.0, 640.0));
        assert_eq!(modal_size(Some((5000.0, 5000.0)), (1440.0, 900.0)), (1408.0, 868.0));
        assert_eq!(modal_size(None, (500.0, 400.0)), (468.0, 368.0));
    }

    #[test]
    fn every_index_entry_is_on_a_page() {
        let pages: Vec<&str> = GROUPS.iter().flat_map(|(_, p)| p.iter().map(|p| p.0)).collect();
        for (page, label, _) in SEARCH_INDEX.iter() {
            assert!(pages.contains(page), "{label} points to unknown page {page}");
        }
    }

    #[test]
    fn search_finds_settings_by_label_and_words() {
        assert!(search_settings("approve").iter().any(|h| h.0 == "agents"));
        assert!(search_settings("nebula").iter().any(|h| h.0 == "updates"));
        assert_eq!(search_settings("text size")[0].1, "Text size");
        assert!(search_settings("teams").iter().any(|h| h.0 == "integrations" && h.1 == "Microsoft Teams"));
        assert!(search_settings("   ").is_empty());
        assert!(search_settings("local").iter().any(|h| h.0 == "winfer-code" && h.1 == "Use custom / local API"));
        assert!(search_settings("endpoint").iter().any(|h| h.0 == "winfer-code" && h.1 == "Endpoint URL"));
        assert!(search_settings("anthropic").iter().any(|h| h.0 == "winfer-code" && h.1 == "API format"));
        assert!(matches_words("Host / Port", &["port".to_string()]));
        assert!(!matches_words("Export", &["port".to_string()]));
        assert_eq!(search_settings("auto-approve").iter().filter(|h| h.0 == "agents").count(), 1);
        assert!(search_settings("zzz-nothing").is_empty());
        assert!(search_settings("fps").iter().any(|h| h.0 == "browser"));
        assert!(search_settings("gpu").iter().any(|h| h.0 == "browser"));
        assert!(search_settings("remote quality").iter().any(|h| h.0 == "browser"));
    }

    #[test]
    fn the_voice_page_is_found_by_what_it_holds() {
        for q in ["Jarvis", "Listen", "Think", "Brain", "Speech to text", "OpenAI transcription", "Speak", "Fish model", "Fish Audio API key", "Spoken updates", "Wake phrase", "Microphone", "OpenAI API key", "Orchestrator"] {
            let hits = search_settings(q);
            // Among the first hits ("Orchestrator" is also on Home).
            assert!(hits.iter().take(3).any(|h| h.0 == "voice"), "{q}: {hits:?}");
        }
    }

    #[test]
    fn winfer_provider_is_always_ordered_first() {
        use crate::model::{AgentProvider, AppState};
        use winfer_backend::providers::Provider;
        let make = |id: &str| AgentProvider {
            info: Provider {
                id: id.into(),
                name: id.into(),
                command: Some(id.into()),
                args: vec![],
                resume_args: vec![],
                resume_session_args: vec![],
                aliases: vec![],
                status_hooks: false,
                prompt_arg: false,
                prompt_flag: None,
                approve_input: None,
                model_arg: None,
                models: vec![],
                models_command: vec![],
                model_command: None,
                auto_approve_args: vec![],
                system_prompt_args: vec![],
                update: None,
            },
            installed: true,
        };
        let mut state = AppState::default();
        state.set_providers(vec![make("claude"), make("codex"), make("agy"), make("winfer"), make("shell")]);
        let ids: Vec<&str> = state.providers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["winfer", "claude", "codex", "agy", "shell"]);
        assert_eq!(state.providers[0].name, "WinferCode");
        assert_eq!(state.default_provider_id(), "winfer");
    }
}

/// The search-result flash: which row a hit points at, where it scrolls and how the tint runs.
#[cfg(test)]
mod settings_flash_tests {
    use super::{Flash, centred_offset, hit_anchor, search_groups};
    use super::super::settings_kit::{FLASH_END, FLASH_HOLD, anchor_key, anchor_matches, flash_level};
    use gpui_kit::{Bounds, point, px, size};
    use std::time::{Duration, Instant};

    /// Where a page's rows are written: the source of the page (the file its `page_*` lives in).
    fn page_source(page: &str) -> &'static str {
        match page {
            "general" | "theme" | "browser" => include_str!("settings.rs"),
            "agents" => include_str!("settings_agents.rs"),
            "winfer-code" => include_str!("settings_code.rs"),
            "voice" | "home" | "ai" => include_str!("settings_more.rs"),
            "data" | "diagnostics" => include_str!("settings_system.rs"),
            "jarvis" => include_str!("settings_jarvis.rs"),
            "connect" => include_str!("settings_connect.rs"),
            other => panic!("no source for page {other}"),
        }
    }

    /// The string literals of a page's code (its rows' labels among them).
    fn quoted_labels(source: &str) -> Vec<&str> {
        source.split('"').skip(1).step_by(2).collect()
    }

    /// Every search result of these pages resolves to a row anchor, and the row (its label) is on
    /// that page's code. Tabbed pages: the result's tab is the one the label is looked up on.
    #[test]
    fn search_hits_resolve_to_a_row_of_their_page() {
        let cases: [(&str, &str, &str); 14] = [
            ("general", "Code editor", "Code editor"),
            ("general", "Keyboard shortcuts", "Keyboard shortcuts"),
            ("theme", "Light or dark", "Light or dark"),
            ("voice", "Microphone", "Microphone"),
            ("voice", "Wake phrase", "Wake phrase"),
            ("agents", "Default agent", "panes"),
            ("agents", "Instructions for every agent", "prompt"),
            ("agents", "Run tests when an agent finishes", "review"),
            ("winfer-code", "Permission mode", "Permissions"),
            ("winfer-code", "Full compact at", "Efficiency"),
            ("winfer-code", "Endpoint URL", "Local"),
            ("data", "Include secrets", "export"),
            ("diagnostics", "Verbose logging", "logs"),
            ("diagnostics", "Latest crash", "crashes"),
        ];
        for (page, label, tab) in cases {
            let hit = search_groups(label).into_iter().flat_map(|g| g.1).find(|h| h.page == page && h.label == label).unwrap_or_else(|| panic!("{page} / {label} is a search result"));
            let key = hit_anchor(hit.label, hit.is_page).unwrap_or_else(|| panic!("{page} / {label} has an anchor"));
            assert_eq!(key, anchor_key(label));
            assert!(quoted_labels(page_source(page)).iter().any(|row| anchor_matches(&anchor_key(row), &key)), "{page} / {label}: no such row on the page");
            let found_tab = match page {
                "agents" => super::super::settings_agents::tab_for_label(label).to_string(),
                "winfer-code" => format!("{:?}", super::super::settings_code::tab_for_label(label)),
                "data" => (if label.starts_with("Import") { "import" } else { "export" }).to_string(),
                "diagnostics" => (if label == "Latest crash" { "crashes" } else { "logs" }).to_string(),
                _ => tab.to_string(),
            };
            assert_eq!(found_tab, tab, "{page} / {label}");
        }
    }

    /// A page result opens its page and flashes nothing; anchors ignore case and outer spaces.
    #[test]
    fn a_row_matches_its_result_by_label_or_the_labels_start() {
        assert!(anchor_matches("full compact", "full compact at"));
        assert!(anchor_matches("default agent", "default agent"));
        assert!(anchor_matches("logs", "logs"));
        assert!(!anchor_matches("full", "fullscreen"));
        assert!(!anchor_matches("model", "reasoning effort"));
        assert!(!anchor_matches("", "model"));
    }

    #[test]
    fn page_results_have_no_row() {
        assert_eq!(hit_anchor("Voice", true), None);
        assert_eq!(hit_anchor("Voice", false).as_deref(), Some("voice"));
        assert_eq!(anchor_key("  Default Agent "), "default agent");
    }

    #[test]
    fn the_tint_holds_then_fades_out() {
        assert_eq!(flash_level(Duration::ZERO), 1.0);
        assert_eq!(flash_level(FLASH_HOLD), 1.0);
        let (a, b) = (flash_level(FLASH_HOLD + Duration::from_millis(250)), flash_level(FLASH_HOLD + Duration::from_millis(700)));
        assert!(1.0 > a && a > b && b > 0.0, "{a} {b}");
        assert_eq!(flash_level(FLASH_END), 0.0);
        assert_eq!(flash_level(FLASH_END + Duration::from_secs(5)), 0.0);
        assert!(FLASH_END <= Duration::from_millis(1600));
    }

    #[test]
    fn a_flash_starts_on_pick_restarts_on_another_and_ends() {
        let t0 = Instant::now();
        let first = Flash::new("default agent".into(), t0, 7);
        assert!(first.scroll && first.level(t0) == 1.0 && !first.done(t0));
        let mid = t0 + FLASH_HOLD + Duration::from_millis(300);
        assert!(first.level(mid) > 0.0 && first.level(mid) < 1.0 && !first.done(mid));
        // Picking another result replaces it: the new row starts at full tint again.
        let second = Flash::new("system prompt".into(), mid, 9);
        assert_ne!(first.key, second.key);
        assert_eq!(second.level(mid), 1.0);
        assert!(second.scroll && second.after_frame == 9);
        // The first one would be over by now, the second is not.
        let later = t0 + FLASH_END + Duration::from_millis(10);
        assert!(first.done(later) && first.level(later) == 0.0);
        assert!(!second.done(later) && second.level(later) > 0.0);
        assert!(second.done(mid + FLASH_END));
    }

    #[test]
    fn the_row_is_centred_in_the_page_and_never_past_its_ends() {
        let view = Bounds::new(point(px(0.0), px(100.0)), size(px(800.0), px(400.0)));
        let row_at = |top: f32| Bounds::new(point(px(0.0), px(top)), size(px(800.0), px(40.0)));
        // A row 600px down (centre 620) moves to the view's centre (300): scroll by 320 more.
        assert_eq!(centred_offset(view, row_at(600.0), px(0.0), px(2000.0)), px(-320.0));
        // Already scrolled by 100: the same row sits where it sits, shift is relative.
        assert_eq!(centred_offset(view, row_at(500.0), px(-100.0), px(2000.0)), px(-320.0));
        // Near the top it can't scroll past the start, near the bottom not past the end.
        assert_eq!(centred_offset(view, row_at(150.0), px(0.0), px(2000.0)), px(0.0));
        assert_eq!(centred_offset(view, row_at(2000.0), px(0.0), px(500.0)), px(-500.0));
    }
}


/// The search flash's tint: the soft accent in coloured themes, a neutral
/// foreground wash when the accent is grey (the default dark theme), where the
/// accent tint would barely show.
fn flash_tint(c: &Colors) -> Hsla {
    if c.accent.s < 0.18 { alpha(c.fg, 0.09) } else { c.accent_soft }
}

#[cfg(test)]
mod flash_tint_tests {
    use super::flash_tint;
    use gpui_kit::hsla;
    #[test]
    fn grey_accent_uses_a_neutral_tint_and_coloured_accent_its_own() {
        let mut c = crate::theme::colors("dark");
        c.accent = hsla(0.0, 0.0, 0.7, 1.0);
        c.fg = hsla(0.0, 0.0, 0.95, 1.0);
        let t = flash_tint(&c);
        assert_eq!(t.s, 0.0);
        assert!((t.a - 0.09).abs() < 1e-4);
        c.accent = hsla(0.72, 0.6, 0.6, 1.0);
        c.accent_soft = hsla(0.72, 0.6, 0.6, 0.12);
        assert_eq!(flash_tint(&c), c.accent_soft);
    }
}
