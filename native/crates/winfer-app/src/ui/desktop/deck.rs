//! The desktop cards in the app: the conductor's `desktop_*` tools and its visual calls with
//! `target: "desktop"`, a window per card, and the pinned ones kept across restarts. The logic is
//! in `crate::desktop::cards`.

use super::card::{CardAct, CardModel, CardView};
use super::*;
use crate::desktop::person;
use crate::desktop::cards::{self, Board, Close, Content, Kind, Options, Placing, Spot, Wanted, id_text};
use serde_json::json;
use std::path::PathBuf;
use winfer_backend::media::{self, ImageSpec, Source};
use winfer_core::reminders::{now_ms, read_json, write_json};

const UNAVAILABLE: &str = "Desktop cards are not available here (macOS only so far).";
/// How long an auto-placed card glides to its new place when the others are tiled again.
const GLIDE: std::time::Duration = std::time::Duration::from_millis(260);
const GLIDE_STEP: std::time::Duration = std::time::Duration::from_millis(16);

/// The conductor's desktop tools.
pub(in crate::ui) fn agent_tools() -> Vec<Value> {
    let position = json!({ "type": "string", "description": "OMIT THIS by default: with no position the graphic is placed automatically, centred on the screen (several at once are tiled evenly and re-tiled as they come and go; the user's own placements are kept). Only set it for a reason (the user asked, or it must not cover something): top-left, top, top-right, left, center, right, bottom-left, bottom, bottom-right, or \"x,y\" in points from the screen's top left. A position takes the graphic out of the automatic layout" });
    let screen = json!({ "type": "string", "description": "Screen number from desktop_list (1 = primary), or \"primary\"" });
    let id = json!({ "type": "string", "description": "Card id from desktop_list (c1, …)" });
    vec![
        json!({ "name": "desktop_show", "description": format!("Show a card, live web page, or independent holographic visual on the user's desktop: a borderless window floating over their apps. Use it when they want something on their screen or desktop rather than in the chat, or proactively during complex explanations in desktop/voice mode. kind and spec: web (url: \"https://...\", optional title/width/height — opens a real live web page; NEVER wrap external URLs in a sandboxed html card or iframe), chart (visualize's input: title, blocks), card (HUD technical briefing: title?, tag? short uppercase domain label e.g. \"ASTROPHYSICS · VLBI\", metrics? compact row of {{ label, value }} specs/constants, text as concise markdown paragraph), text (text), image (path or url, caption), html (html or path, title?, width?, height?; sandboxed self-contained HTML/CSS/JS as show_html; prefer path for an existing local .html file: no need to paste its content, winfer reads it (absolute or ~/…, max 2 MB, relative assets are not loaded); never both). Desktop HTML cards are transparent by default (html, body {{ background: transparent; }} — don't add an opaque dark background unless requested, so the graphics float directly on the desktop). Holographic explainer pattern: for complex scientific, technical, spatial, architectural or multi-step questions, project a self-contained inline SVG/Canvas simulation (kind: \"html\", transparent background, cyan #5ee7ff/#38d9ff + warm amber highlights on subtle dark-glass elements, zero external network dependencies) and/or a concise HUD briefing (kind: \"card\" with title, tag, metrics, text). Placement is automatic: leave out position/screen and a single graphic is centred on the user's screen, several are tiled evenly and re-tiled as they come and go (never overlapping, scaled to fit); only pass position when the user asked for a place. Revising an existing visual/chart/briefing: ALWAYS pass replace (a card id like \"c3\" or \"latest\" to update the most recent unpinned card of the same kind in place, preserving its position/screen/pinned state unless overridden) so old versions never pile up alongside revisions. Set fullscreen: true when the user wants independent graphics, particles, HUDs, or visualizations drawn freely across the whole desktop rather than inside a small window (click_through defaults to true for fullscreen so clicks pass straight through to apps; set click_through: false for interactive fullscreen graphics). visualize, show_image and show_html also take target: \"desktop\" (plus position, screen, size, width, height, fullscreen, click_through, pin, ttl, replace) and automatically route to the desktop in Jarvis bubble mode. Unpinned cards close after ttl; at most {} cards, the oldest unpinned one makes room.", cards::LIMIT), "inputSchema": { "type": "object", "properties": {
            "kind": { "type": "string", "enum": ["chart", "card", "image", "html", "web", "text"] },
            "spec": {
                "type": "object",
                "description": "The content, by kind: card ({ title?, tag?, metrics?: [{ label, value }], text }), html ({ html | path, title?, width?, height? } — prefer path for an existing local self-contained .html file), web ({ url: \"https://...\", title?, width?, height? }), chart ({ title?, blocks }), image ({ path or url, caption?, alt? }), text ({ text, title? })",
                "properties": {
                    "title": { "type": "string", "description": "Optional heading / card title" },
                    "tag": { "type": "string", "description": "For kind: \"card\" — optional short uppercase category/domain label (e.g. \"ASTROPHYSICS · VLBI\", \"NETWORKING · TLS 1.3\")" },
                    "metrics": {
                        "type": "array",
                        "description": "For kind: \"card\" — optional compact row of { label, value } technical specs or constants (e.g. [{ label: \"Wavelength\", value: \"1.3 mm\" }])",
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": { "type": "string" },
                                "value": { "type": "string" }
                            },
                            "required": ["label", "value"]
                        }
                    },
                    "text": { "type": "string", "description": "For kind: \"card\" or \"text\" — concise markdown paragraph or note body" }
                }
            },
            "url": { "type": "string", "description": "Shortcut URL for kind: \"web\" (http:// or https://)" },
            "position": position.clone(),
            "screen": screen.clone(),
            "size": { "description": "{ w, h } in points (up to the screen's full size), or \"full\" to fill the screen's usable area (maximize); default: fits the content", "anyOf": [{ "type": "object", "properties": { "w": { "type": "number" }, "h": { "type": "number" } } }, { "type": "string", "enum": ["full"] }] },
            "width": { "type": "number", "description": "Custom width in points (up to the screen's full width)" },
            "height": { "type": "number", "description": "Custom height in points (up to the screen's full height)" },
            "fullscreen": { "type": "boolean", "description": "Cover the entire target screen with zero padding, header, or card frame for independent desktop graphics, particles, HUDs, or visualizations (default false)" },
            "click_through": { "type": "boolean", "description": "Let mouse events pass straight through to apps underneath (default true when fullscreen is true, false otherwise)" },
            "pin": { "type": "boolean", "description": "Keep it until closed, also after a restart" },
            "ttl": { "type": "number", "description": format!("Seconds an unpinned card stays (default {})", cards::DEFAULT_TTL) },
            "replace": { "type": "string", "description": "Replace an existing desktop card in place instead of spawning a duplicate: pass a card id from desktop_list / a prior desktop_show (e.g. \"c3\"), or \"latest\" to replace the most recent unpinned card of the same kind. Always set this when revising or tweaking an existing visualization, chart or briefing." }
        }, "required": ["kind", "spec"] } }),
        json!({ "name": "desktop_diagram", "description": "Draw a stylized HUD diagram on the desktop instantly and deterministically (no hand-written HTML/SVG): cyan glass nodes, animated draw-in and signal pulses, auto-sized. PREFER this over desktop_show html for flowcharts, Mermaid diagrams, sequence diagrams, timelines, mindmaps, layered architectures and comparisons. Draw while speaking: say your first 1-2 sentences BEFORE calling it so your voice starts while the diagram draws. kind + spec: flowchart ({ nodes: [{ id, label, sub?, kind?: core|service|data|decision|external, group? }], edges: [{ from, to, label?, style?: solid|dashed|animated }], direction?: LR|TD }), mermaid (mermaid: \"flowchart LR\\nA-->B\" | graph | stateDiagram-v2 | sequenceDiagram, as top-level `mermaid` or spec string), sequence ({ actors: [str], steps: [{ from, to, label, style?: sync|async|reply|note }] }), timeline ({ events: [{ date, title, detail?, highlight? }], orientation?: horizontal|vertical }), mindmap ({ root: { label, sub?, children: [{ label, children? }] } }), layers ({ layers: [{ name, detail?, items?: [str], accent?: cyan|amber|green }] }), comparison ({ columns: [{ title, subtitle?, highlight?, items: [{ label, value, tone?: good|warn|bad|neutral }] }] }). To revise a diagram pass replace (a card id or \"latest\") so versions don't pile up. Leave out position: it is centred automatically, or tiled evenly with the other graphics on screen.", "inputSchema": { "type": "object", "properties": {
            "kind": { "type": "string", "enum": ["flowchart", "mermaid", "sequence", "timeline", "mindmap", "layers", "comparison"] },
            "title": { "type": "string", "description": "Optional heading" },
            "subtitle": { "type": "string", "description": "Optional line under the heading (alias: tag)" },
            "tag": { "type": "string" },
            "spec": { "type": "object", "description": "The diagram, by kind (see the tool description); may carry `mermaid` instead" },
            "mermaid": { "type": "string", "description": "Mermaid text for kind mermaid / flowchart / sequence" },
            "position": position.clone(),
            "screen": screen.clone(),
            "pin": { "type": "boolean", "description": "Keep it until closed, also after a restart" },
            "ttl": { "type": "number", "description": format!("Seconds an unpinned card stays (default {})", cards::DEFAULT_TTL) },
            "replace": { "type": "string", "description": "Replace an existing card in place: a card id (\"c3\") or \"latest\". Always set when revising." }
        }, "required": ["kind"] } }),
        json!({ "name": "desktop_person", "description": format!("Explain a PERSON visually in one call: a freely licensed portrait fetched from Wikipedia/Wikimedia Commons (deterministic: no image URLs to guess; shown as a framed picture with credit and licence), a HUD timeline of their life, and an optional short briefing card, tiled together as one balanced group. Use it when the user asks who someone is or about a notable person (\"Who was Martin Luther King?\", \"Wer war Albert Einstein?\"): historical figures, scientists, artists, writers, politicians, athletes — in any language. Say your first 1-2 spoken sentences BEFORE calling it (never read the timeline out). Not for trivial or casual mentions of a name. The timeline and card come from YOUR knowledge (check them against the Wikipedia summary in the reply): 6-10 key events (max {}), each {{ date, title, detail? }} with accurate dates, concise. Offline (\"Alles lokal\"), not found, ambiguous or no picture: the portrait is skipped and the timeline and card are shown alone — the reply says so; never claim a portrait was shown then. A follow-up about the same person updates the same cards in place; a different person replaces the previous person's group. Older unrelated graphics are closed automatically.", crate::desktop::person::MAX_EVENTS), "inputSchema": { "type": "object", "properties": {
            "name": { "type": "string", "description": "The person's name as the user said it, e.g. \"Albert Einstein\"; also the timeline's heading" },
            "title": { "type": "string", "description": "Exact Wikipedia article title if the name alone is ambiguous or differs (e.g. \"Martin Luther King Jr.\"); default: name" },
            "lang": { "type": "string", "description": "Wikipedia language for the portrait lookup: the user's language, \"en\" (default) or \"de\" etc.; falls back to en" },
            "timeline": { "type": "object", "description": "The life's key events: { events: [{ date, title, detail?, highlight? }], orientation?: horizontal|vertical, subtitle? } (a bare array of events works too)" },
            "card": { "type": "object", "description": "Optional short HUD briefing: { tag? (e.g. \"CIVIL RIGHTS · USA\"), metrics? [{ label: \"Born\"/\"Died\"/…, value }], text (1-3 sentences: known for) }; title defaults to the name" },
            "portrait": { "type": "boolean", "description": "false: skip the portrait (default true)" },
            "pin": { "type": "boolean", "description": "Keep the cards until closed" },
            "ttl": { "type": "number", "description": format!("Seconds the unpinned cards stay (default {})", cards::DEFAULT_TTL) }
        }, "required": ["name"] } }),
        json!({ "name": "desktop_list", "description": "List the cards on the user's desktop (id, kind, title, what it is about, age, pinned, placed-by-hand, screen, position, time left) and their screens. Look at it BEFORE drawing something new on a different topic, then close what is no longer needed (desktop_close).", "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "desktop_close", "description": "Close desktop cards: one by id (whatever it is), several by `ids`, the old ones with `stale: true`, or all that aren't pinned (\"clean up\", \"räum auf\"). Housekeeping (`ids`, `stale`) never closes pinned, fullscreen or hand-placed cards (user-moved, or given a position) — those are the user's; they are reported as kept (`force: true` only when the user asked for exactly them). Use it on your own, without asking, to close graphics that are stale, superseded, off-topic for the new subject or finished, before showing something new on another topic; keep related ones (revise those with replace).", "inputSchema": { "type": "object", "properties": {
            "id": id.clone(),
            "ids": { "type": "array", "items": { "type": "string" }, "description": "Several card ids from desktop_list (c1, c2, …)" },
            "stale": { "type": "boolean", "description": "Close the auto-placed cards that have been up for a minute or more (not pinned, fullscreen or hand-placed ones)" },
            "force": { "type": "boolean", "description": "With ids: also close pinned / hand-placed cards (only when the user asked for exactly these)" },
            "all_unpinned": { "type": "boolean" }
        } } }),
        json!({ "name": "desktop_move", "description": "Move or resize a desktop card: a position, another screen (\"put the chart on the second screen\"), a size; size \"full\" with position \"center\" maximizes it.", "inputSchema": { "type": "object", "properties": {
            "id": id, "position": position, "screen": screen,
            "size": { "description": "{ w, h } in points (limited to the screen), or \"full\" to fill the screen's usable area", "anyOf": [{ "type": "object", "properties": { "w": { "type": "number" }, "h": { "type": "number" } } }, { "type": "string", "enum": ["full"] }] }
        }, "required": ["id"] } }),
    ]
}

pub(in crate::ui) fn is_desktop_tool(name: &str) -> bool {
    matches!(name, "desktop_show" | "desktop_diagram" | "desktop_person" | "desktop_list" | "desktop_close" | "desktop_move")
}

/// A card window moving from one frame to another.
struct Glide {
    from: Rect,
    to: Rect,
    start: std::time::Instant,
}

impl Glide {
    /// Where it is `now`: eased out; `None` once it has arrived.
    fn at(&self, now: std::time::Instant) -> Option<Rect> {
        let t = now.saturating_duration_since(self.start).as_secs_f64() / GLIDE.as_secs_f64();
        if t >= 1.0 {
            return None;
        }
        let e = 1.0 - (1.0 - t).powi(3);
        let mix = |a: f64, b: f64| a + (b - a) * e;
        Some(Rect { x: mix(self.from.x, self.to.x), y: mix(self.from.y, self.to.y), w: mix(self.from.w, self.to.w), h: mix(self.from.h, self.to.h) })
    }
}

struct CardWindow {
    window: Companion<CardView>,
    click_through: bool,
}

#[derive(Default)]
pub(super) struct Deck {
    /// `None` until read from disk.
    board: Option<Board>,
    windows: HashMap<u32, CardWindow>,
    drag: Option<(u32, Dragging)>,
    /// Cards on their way to a new place (see [`GLIDE`]) and whether the timer for them runs.
    glides: HashMap<u32, Glide>,
    gliding: bool,
    /// What the file holds.
    saved: Option<Value>,
    /// Chat calls from before this (unix ms) are history.
    pub since: u64,
    /// The chat calls already made into cards.
    seen: HashSet<(String, u64)>,
}

fn file() -> PathBuf {
    winfer_core::backend::data_dir().join(cards::FILE)
}

pub(super) fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or_default()
}

/// Cards whose hover should be cleared because the pointer isn't inside them and they aren't dragged.
fn hover_clear_candidates(windows: impl IntoIterator<Item = (u32, Rect)>, pointer: Option<At>, dragged: Option<u32>) -> Vec<u32> {
    windows
        .into_iter()
        .filter(|(id, frame)| dragged != Some(*id) && !pointer.is_some_and(|p| frame.contains(p)))
        .map(|(id, _)| id)
        .collect()
}

/// A bubble on this display projects from its centre; another display projects from its closest edge.
fn projection_source(screen: &Screen, card: Rect, bubble: Option<Rect>) -> At {
    if let Some(b) = bubble.filter(|b| screen.frame.contains(b.center())) { return screen.to_local(b.center()) }
    if let Some(b) = bubble { let p = b.center(); return At { x: (p.x - screen.frame.x).clamp(0.0, screen.frame.w), y: (p.y - screen.frame.y).clamp(0.0, screen.frame.h) } }
    let p = screen.to_local(card.center());
    [(p.x, At { x: 0.0, y: p.y }), (screen.frame.w - p.x, At { x: screen.frame.w, y: p.y }), (p.y, At { x: p.x, y: 0.0 }), (screen.frame.h - p.y, At { x: p.x, y: screen.frame.h })].into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).map_or(At { x: 0.0, y: 0.0 }, |(_, p)| p)
}

/// Reads (or downloads) an image and keeps the app's copy of it: slow, off the UI thread.
fn fetch(spec: &ImageSpec) -> Result<Content, String> {
    let (key, source) = match &spec.source {
        Source::Path(p) => ("path", p),
        Source::Url(u) => ("url", u),
    };
    let cwd = PathBuf::from(super::super::home::home_dir());
    let (ok, reply) = media::show_image(&json!({ key: source }), &cwd, &winfer_core::backend::data_dir());
    match media::stored_of(&reply).filter(|_| ok) {
        Some(file) => Content::new(Kind::Image, &json!({ "file": file, "caption": spec.caption, "alt": spec.alt })),
        None => Err(reply),
    }
}

impl Root {
    /// A `desktop_*` call of the conductor's; `None`: it answers `call` later (an image is read
    /// first).
    pub(in crate::ui) fn desktop_tool(&mut self, call: &str, tool: &str, a: &Value, cx: &mut Context<Self>) -> Option<Result<String, String>> {
        if super::sketch::is_tool(tool) {
            return Some(self.sketch_tool(tool, a, cx));
        }
        if !desktop::platform().supported() {
            return Some(Err(UNAVAILABLE.into()));
        }
        self.load_cards();
        Some(match tool {
            "desktop_show" => match cards::parse_show(a) {
                Ok((Wanted::Content(content), options)) => self.add_card(content, &options, cx),
                Ok((Wanted::Image(spec), options)) => {
                    let call = call.to_string();
                    self.add_image(spec, options, cx, move |_, result, _| {
                        let ok = result.is_ok();
                        crate::ui::root::agent_api::respond(&call, ok, result.unwrap_or_else(|e| e));
                    });
                    return None;
                }
                Err(e) => Err(e),
            },
            "desktop_diagram" => cards::parse_diagram(a).and_then(|(wanted, options)| match wanted {
                Wanted::Content(content) => self.add_card(content, &options, cx),
                Wanted::Image(_) => Err("a diagram is never an image".into()),
            }),
            "desktop_person" => match person::parse_person(a) {
                Ok(person) => {
                    let call = call.to_string();
                    self.show_person(person, cx, move |_, result, _| {
                        let ok = result.is_ok();
                        crate::ui::root::agent_api::respond(&call, ok, result.unwrap_or_else(|e| e));
                    });
                    return None;
                }
                Err(e) => Err(e),
            },
            "desktop_list" => Ok(self.cards_text(cx)),
            "desktop_close" => cards::parse_close(a).and_then(|what| match what {
                Close::Unpinned => Ok(format!("Closed {} unpinned card(s).", self.tidy_cards(cx))),
                Close::Many { ids, force } => Ok(self.close_cards(&ids, force, cx)),
                Close::Stale => {
                    let ids = self.desktop.deck.board.as_ref().map(|b| b.stale(now())).unwrap_or_default();
                    Ok(if ids.is_empty() { "No stale cards: nothing auto-placed has been up for a minute (pinned and hand-placed cards are never stale).".into() } else { self.close_cards(&ids, false, cx) })
                }
                Close::One(id) => {
                    if self.close_card(id, cx) {
                        Ok(format!("Closed card {}.", id_text(id)))
                    } else {
                        Err(format!("No card {}. desktop_list shows them.", id_text(id)))
                    }
                }
            }),
            "desktop_move" => cards::parse_move(a).and_then(|(id, placing)| self.move_card(id, &placing, cx)),
            other => Err(format!("Unknown tool {other}.")),
        })
    }

    /// Opens a live URL on the desktop as a floating `Kind::Web` card (used by `open_url` in
    /// Jarvis bubble mode when the main winfer UI isn't active).
    pub(in crate::ui) fn desktop_open_url(&mut self, url: &str, a: &Value, cx: &mut Context<Self>) -> Result<String, String> {
        if !desktop::platform().supported() {
            return Err(UNAVAILABLE.into());
        }
        self.load_cards();
        let url = cards::check_web_url(url)?;
        let content = Content::new(Kind::Web, &json!({ "url": url, "title": a["title"] }))?;
        let options = cards::parse_options(a).unwrap_or_default();
        self.add_card(content, &options, cx)
    }

    /// Shows a visual file's [`Wanted`] as a desktop card (used by `open_file` in Jarvis bubble mode).
    pub(in crate::ui) fn desktop_show_wanted(&mut self, wanted: Wanted, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Result<String, String>, &mut Context<Self>) + 'static) {
        if !desktop::platform().supported() {
            done(self, Err(UNAVAILABLE.into()), cx);
            return;
        }
        self.load_cards();
        let options = Options::default();
        match wanted {
            Wanted::Content(content) => {
                let result = self.add_card(content, &options, cx);
                done(self, result, cx);
            }
            Wanted::Image(spec) => self.add_image(spec, options, cx, done),
        }
    }

    /// Makes cards of the conductor's new visual calls with `target: "desktop"`, or ALL visual
    /// calls (`visualize`, `show_image`, `show_html`) automatically while Jarvis bubble mode is
    /// active and the main winfer UI isn't focused.
    pub(in crate::ui) fn cards_from_chat(&mut self, cx: &mut Context<Self>) {
        if !desktop::platform().supported() {
            return;
        }
        let Some(model) = self.home_model(CONDUCTOR) else { return };
        let since = self.desktop.deck.since;
        let default_desktop = self.bubble_routes_to_desktop();
        let items = &model.read(cx).state.items;
        let seen_now: Vec<(String, u64)> = cards::visual_calls(items, since).map(|(k, _)| k).filter(|k| !self.desktop.deck.seen.contains(k)).collect();
        let new: Vec<_> = cards::chat_calls(items, since, default_desktop)
            .filter(|(key, _)| !self.desktop.deck.seen.contains(key))
            .filter_map(|(key, item)| Some((key, cards::of_chat_with(item, default_desktop)?)))
            .collect();
        for key in seen_now {
            self.desktop.deck.seen.insert(key);
        }
        for (_, (wanted, options)) in new {
            self.load_cards();
            let failed = |this: &mut Self, result: Result<String, String>, cx: &mut Context<Self>| {
                if let Err(e) = result {
                    this.toast(format!("Couldn't put that on the desktop: {e}"), cx);
                }
            };
            match wanted {
                Ok(Wanted::Content(content)) => {
                    let result = self.add_card(content, &options, cx);
                    failed(self, result, cx);
                }
                Ok(Wanted::Image(spec)) => self.add_image(spec, options, cx, failed),
                Err(e) => failed(self, Err(e), cx),
            }
        }
    }

    /// `desktop_person`: looks the portrait up (off the UI thread), then shows portrait, timeline and
    /// briefing as one group. A new person replaces the old person's cards; the same one updates
    /// them in place.
    fn show_person(&mut self, call: person::PersonCall, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Result<String, String>, &mut Context<Self>) + 'static) {
        if !desktop::platform().supported() {
            done(self, Err(UNAVAILABLE.into()), cx);
            return;
        }
        self.load_cards();
        let offline = winfer_backend::net_lock::locked();
        let task = {
            let (call, data) = (call.clone(), winfer_core::backend::data_dir());
            cx.background_executor().spawn(async move { person::gather(&call, &data, offline, i64::try_from(now()).unwrap_or_default()) })
        };
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                let result = this.add_person_cards(&call, found, cx);
                done(this, result, cx);
            });
        })
        .detach();
    }

    fn add_person_cards(&mut self, call: &person::PersonCall, found: person::Gathered, cx: &mut Context<Self>) -> Result<String, String> {
        let portrait = found.portrait.as_ref().and_then(|p| person::portrait_content(call, p).ok());
        if portrait.is_none() && call.timeline.is_none() && call.briefing.is_none() {
            let why = found.note.as_deref().unwrap_or("there is nothing to show");
            return Err(format!("Nothing shown: {why}. Give `timeline` and/or `card` so there is something to project."));
        }
        // A new person: the old person's graphics are no longer wanted.
        let old = self.desktop.deck.board.as_ref().map(|b| b.unrelated(&call.subject)).unwrap_or_default();
        let closed = if old.is_empty() { None } else { Some(self.close_cards(&old, false, cx)) };
        let mut parts = Vec::new();
        for (label, content) in [("portrait", portrait), ("timeline", call.timeline.clone()), ("briefing", call.briefing.clone())] {
            if let Some(content) = content {
                self.add_card(content, &call.options, cx).map_err(|e| format!("The {label} couldn't be shown: {e}"))?;
                parts.push(label);
            }
        }
        let mut out = format!("Projected on the desktop as one group: {}. Speak briefly; don't read out what they show.", parts.join(", "));
        match (&found.portrait, &found.note) {
            (None, Some(note)) if call.portrait => out.push_str(&format!("\nNo portrait: {note}. Don't say you showed one.")),
            (None, None) if call.portrait => out.push_str("\nNo portrait could be shown. Don't say you showed one."),
            _ => {}
        }
        if let Some(closed) = closed {
            out.push_str(&format!("\nBefore: {closed}"));
        }
        let facts = person::facts_for_model(&found);
        if !facts.is_empty() {
            out.push_str(&format!("\n{facts}"));
        }
        Ok(out)
    }

    /// Closes the cards `ids` (kept: pinned, fullscreen and hand-placed ones, unless `force`),
    /// and says which went and which stayed.
    fn close_cards(&mut self, ids: &[u32], force: bool, cx: &mut Context<Self>) -> String {
        let (closed, kept) = self.desktop.deck.board.as_mut().map(|b| b.close_many(ids, force)).unwrap_or_default();
        if !closed.is_empty() {
            self.retile_cards();
            self.save_cards(cx);
            self.sync_cards(cx);
        }
        let names = |ids: &[u32]| ids.iter().map(|&i| id_text(i)).collect::<Vec<_>>().join(", ");
        let mut out = if closed.is_empty() { "Closed no cards.".to_string() } else { format!("Closed {} card(s): {}.", closed.len(), names(&closed)) };
        if !kept.is_empty() {
            out.push_str(&format!(" Kept {} (pinned or placed by hand: the user's).", names(&kept)));
        }
        out
    }

    fn add_image(&mut self, spec: ImageSpec, options: Options, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Result<String, String>, &mut Context<Self>) + 'static) {
        let task = cx.background_executor().spawn(async move { fetch(&spec) });
        cx.spawn(async move |this, cx| {
            let content = task.await;
            let _ = this.update(cx, |this, cx| {
                let result = content.and_then(|c| this.add_card(c, &options, cx));
                done(this, result, cx);
            });
        })
        .detach();
    }

    pub(super) fn load_cards(&mut self) {
        if self.desktop.deck.board.is_none() {
            let saved: Value = read_json(&file());
            let board = Board::load(&saved);
            self.desktop.deck.saved = Some(board.saved());
            self.desktop.deck.board = Some(board);
        }
    }

    /// Open floating `Kind::Web` desktop cards (filtered against the never-touch list), with
    /// their screen number, bounds, and whether each card currently holds keyboard focus.
    pub(super) fn desktop_web_cards(&self) -> Vec<crate::desktop::control::DesktopWebCard> {
        let Some(board) = &self.desktop.deck.board else { return Vec::new() };
        let screens = &self.desktop.screens;
        let platform = desktop::platform();
        let mut out = Vec::new();
        for card in &board.cards {
            if card.content.kind != Kind::Web {
                continue;
            }
            let url = card.content.spec["url"].as_str().map(str::trim).filter(|u| !u.is_empty());
            if url.is_some_and(|u| self.desktop.jarvis.url_blocked(u)) {
                continue;
            }
            let frame = card.frame(screens);
            let screen = frame.and_then(|f| place::screen_of(screens, f)).and_then(|s| screens.iter().position(|x| x.id == s.id)).map(|i| i + 1);
            let focused = self.desktop.deck.windows.get(&card.id).and_then(|w| w.window.native).is_some_and(|n| platform.is_focused(n));
            out.push(crate::desktop::control::DesktopWebCard {
                id: id_text(card.id),
                title: card.content.title(),
                url: url.map(str::to_string),
                focused,
                screen,
                bounds: frame.map(crate::desktop::control::frame_of),
            });
        }
        out
    }

    fn save_cards(&mut self, cx: &mut Context<Self>) {
        let Some(board) = &self.desktop.deck.board else { return };
        let now = board.saved();
        if self.desktop.deck.saved.as_ref() == Some(&now) {
            return;
        }
        match write_json(&file(), &now) {
            Ok(()) => self.desktop.deck.saved = Some(now),
            Err(e) => self.toast(format!("Couldn't save the desktop cards: {e}"), cx),
        }
    }

    pub(super) fn has_cards(&self) -> bool {
        self.desktop.deck.board.as_ref().is_some_and(|b| !b.cards.is_empty())
    }

    fn add_card(&mut self, content: Content, options: &Options, cx: &mut Context<Self>) -> Result<String, String> {
        if content.kind == Kind::Web {
            let url = content.spec["url"].as_str().unwrap_or_default();
            cards::check_web_url(url)?;
        }
        self.refresh_screens(cx);
        let screens = self.desktop.screens.clone();
        let prefs = self.desktop_prefs(cx);
        let bubble = self.desktop.bubble.as_ref().map(|b| b.frame);
        let placing = &options.placing;
        let image = content.spec["file"].as_str().and_then(|f| image::image_dimensions(f).ok());
        let default = cards::default_size(&content, image);
        let board = self.desktop.deck.board.as_mut().ok_or("The cards aren't loaded yet.")?;
        let now = now();
        let mut made_room = 0;
        let (id, replaced, pinned, ttl, fullscreen) = if let Some(existing_id) = board.find_replacement(&content, options) {
            let old = board.get(existing_id).cloned().expect("replacement id exists");
            let old_frame = old.frame(&screens);
            let old_screen = old_frame.and_then(|f| place::screen_of(&screens, f));
            let screen = match &placing.screen {
                Some(wanted) => cards::screen(&screens, wanted)?,
                None => old_screen
                    .or_else(|| target_screen(&screens, bubble, prefs.screen.as_deref()))
                    .ok_or("There's no screen to show it on.")?,
            };
            let old_image = old.content.spec["file"].as_str().and_then(|f| image::image_dimensions(f).ok());
            // An auto-placed card is tiled to a smaller size: it's its natural one that counts.
            let old_size = old.auto.or_else(|| old_frame.map(|f| (f.w, f.h))).unwrap_or((old.w, old.h));
            let (w, h) = cards::replaced_size(&old.content, old_size, old_image, &content, default, placing);
            let size = (w.min(screen.visible.w), h.min(screen.visible.h));
            let card = board.replace_in_place(existing_id, content, options, now).expect("replacement id exists");
            let (pinned, ttl, fullscreen) = (card.pinned, card.ttl, card.fullscreen);
            // An explicit position, fullscreen or a card the user placed stays out of the tiling; the rest
            // keep their slot (the card's place in the order) and are tiled again with the new content.
            let (frame, auto) = if fullscreen {
                (screen.frame, None)
            } else if let Some(spot) = placing.spot {
                (spot_on(screen, size, spot), None)
            } else if let (true, Some(prev)) = (old.auto.is_none() && !old.fullscreen, old_frame) {
                let frame = match old_screen {
                    Some(from) if from.id != screen.id => place::carried(Rect { w: size.0, h: size.1, ..prev }, from, screen),
                    _ => Rect { x: prev.x, y: prev.y, w: size.0, h: size.1 }.within(screen.visible),
                };
                (frame, None)
            } else {
                (place::anchored(screen, size, place::Anchor { x: 0, y: 0 }), Some(size))
            };
            if let Some(card) = board.get_mut(existing_id) {
                card.auto = auto;
                card.put(&screens, frame);
            }
            (existing_id, true, pinned, ttl, fullscreen)
        } else {
            let screen = match &placing.screen {
                Some(wanted) => cards::screen(&screens, wanted)?,
                None => target_screen(&screens, bubble, prefs.screen.as_deref()).ok_or("There's no screen to show it on.")?,
            };
            // Safety net: an auto-placed card never makes the screen hold more than a few: the
            // oldest auto-placed ones (not pinned, placed by hand, just shown or of its own subject) go.
            if placing.spot.is_none() && !options.fullscreen {
                let room = board.room_for(cards::subject_of(&content), now);
                if !room.is_empty() {
                    made_room = board.close_many(&room, false).0.len();
                }
            }
            let size = (placing.width.unwrap_or(default.0).min(screen.visible.w), placing.height.unwrap_or(default.1).min(screen.visible.h));
            let id = board.add_with_flags(content, options.pin, options.ttl, options.fullscreen, options.click_through, now)?;
            // No position asked for: in the middle, tiled with the other auto-placed cards (below).
            let (frame, auto) = match placing.spot {
                _ if options.fullscreen => (screen.frame, None),
                Some(spot) => (spot_on(screen, size, spot), None),
                None => (place::anchored(screen, size, place::Anchor { x: 0, y: 0 }), Some(size)),
            };
            if let Some(card) = board.get_mut(id) {
                card.auto = auto;
                card.put(&screens, frame);
            }
            (id, false, options.pin, options.ttl, options.fullscreen)
        };
        self.retile_cards();
        self.save_cards(cx);
        self.sync_cards(cx);
        let stays = if pinned { "pinned".to_string() } else { format!("closes in {} unless pinned", duration(ttl)) };
        let mode = if fullscreen { " fullscreen" } else { "" };
        let room = if made_room > 0 { format!(" Closed {made_room} older card(s) to make room.") } else { String::new() };
        if replaced {
            Ok(format!("Updated{mode} desktop card {} in place ({stays}). Don't repeat what it shows.{room}", id_text(id)))
        } else {
            Ok(format!("Shown{mode} on the desktop as card {} ({stays}). Don't repeat what it shows.{room}", id_text(id)))
        }
    }

    fn move_card(&mut self, id: u32, placing: &Placing, cx: &mut Context<Self>) -> Result<String, String> {
        self.refresh_screens(cx);
        let screens = self.desktop.screens.clone();
        let board = self.desktop.deck.board.as_mut().ok_or("The cards aren't loaded yet.")?;
        let card = board.get_mut(id).ok_or_else(|| format!("No card {}. desktop_list shows them.", id_text(id)))?;
        let old = card.frame(&screens).ok_or("There's no screen.")?;
        let from = place::screen_of(&screens, old).ok_or("There's no screen.")?;
        let to = match &placing.screen {
            Some(wanted) => cards::screen(&screens, wanted)?,
            None => from,
        };
        let asked = placing.width.is_some() || placing.height.is_some() || placing.spot.is_some();
        let frame = if card.fullscreen && !asked {
            to.frame
        } else {
            if asked {
                // Asked for by hand: it's no longer the app's to place.
                card.fullscreen = false;
                card.auto = None;
            }
            let size = (placing.width.unwrap_or(old.w).min(to.visible.w), placing.height.unwrap_or(old.h).min(to.visible.h));
            match placing.spot {
                Some(spot) => spot_on(to, size, spot),
                None if card.auto.is_some() => place::anchored(to, card.auto.unwrap_or(size), place::Anchor { x: 0, y: 0 }),
                None => place::carried(Rect { w: size.0, h: size.1, ..old }, from, to),
            }
        };
        card.put(&screens, frame);
        self.retile_cards();
        self.save_cards(cx);
        self.sync_cards(cx);
        Ok(format!("Moved card {}.", id_text(id)))
    }

    fn cards_text(&mut self, cx: &mut Context<Self>) -> String {
        self.refresh_screens(cx);
        let screens = &self.desktop.screens;
        let number = |id: &str| screens.iter().position(|s| s.id == id).map_or(0, |n| n + 1);
        let mut out: Vec<String> = screens
            .iter()
            .enumerate()
            .map(|(n, s)| format!("Screen {}{}: {}×{} points usable (whole screen {}×{}, scale {})", n + 1, if s.primary { " (primary)" } else { "" }, s.visible.w, s.visible.h, s.frame.w, s.frame.h, s.scale))
            .collect();
        let cards = self.desktop.deck.board.as_ref().map(|b| b.cards.as_slice()).unwrap_or_default();
        if cards.is_empty() {
            out.push("No cards on the desktop.".into());
        }
        let now = now();
        for card in cards {
            let Some(f) = card.frame(screens) else { continue };
            let Some(screen) = place::screen_of(screens, f) else { continue };
            let stays = match card.expires {
                Some(t) => format!("closes in {}", duration(t.saturating_sub(now) / 1000)),
                None => "pinned".into(),
            };
            let place = if card.fullscreen {
                format!("fullscreen, {}×{}", f.w, f.h)
            } else {
                format!("at {},{}, {}×{}", f.x - screen.visible.x, f.y - screen.visible.y, f.w, f.h)
            };
            let through = if card.click_through { ", click-through" } else { "" };
            let age = duration(now.saturating_sub(card.created) / 1000);
            let about = card.subject().map(|s| format!(", about \"{s}\"")).unwrap_or_default();
            let placed = if card.auto.is_none() && !card.fullscreen { ", placed by hand (keep)" } else { "" };
            out.push(format!("{} {} \"{}\"{about}: screen {} {place}{through}, up {age}, {stays}{placed}", id_text(card.id), card.content.kind.name(), card.content.title(), number(&screen.id)));
        }
        out.join("\n")
    }

    fn close_card(&mut self, id: u32, cx: &mut Context<Self>) -> bool {
        let closed = self.desktop.deck.board.as_mut().is_some_and(|b| b.close(id));
        if closed {
            self.retile_cards();
            self.save_cards(cx);
            self.sync_cards(cx);
        }
        closed
    }

    /// "Tidy up cards": closes the unpinned cards; how many.
    pub(super) fn tidy_cards(&mut self, cx: &mut Context<Self>) -> usize {
        self.load_cards();
        let closed = self.desktop.deck.board.as_mut().map_or(0, Board::close_unpinned);
        self.retile_cards();
        self.sync_cards(cx);
        closed
    }

    /// The cards' part of the companion's clock: restores them once, closes the expired ones and
    /// keeps the windows current (theme).
    pub(super) fn cards_tick(&mut self, second: bool, cx: &mut Context<Self>) {
        let first = self.desktop.deck.board.is_none();
        self.load_cards();
        if first && self.has_cards() {
            self.refresh_screens(cx);
        }
        if !first && !second {
            return;
        }
        // A card being dragged or under the pointer stays while it is (click-through cards let
        // mouse events pass straight through, so the pointer never holds them open).
        let platform = desktop::platform();
        let pointer = platform.pointer();
        let dragged = self.desktop.deck.drag.as_ref().map(|d| d.0);
        for id in hover_clear_candidates(self.desktop.deck.windows.iter().filter(|(_, w)| !w.click_through).map(|(id, w)| (*id, w.window.frame)), pointer, dragged) {
            if let Some(native) = self.desktop.deck.windows.get(&id).and_then(|w| w.window.native) {
                platform.clear_hover(native);
            }
        }
        let under = self.desktop.deck.windows.iter().filter(|(_, w)| !w.click_through && pointer.is_some_and(|p| w.window.frame.contains(p))).map(|(id, _)| *id);
        let held: Vec<u32> = under.chain(dragged).collect();
        if let Some(board) = self.desktop.deck.board.as_mut() {
            board.expire(now(), &held);
        }
        self.retile_cards();
        self.sync_cards(cx);
    }

    /// Lays the auto-placed cards out again (centred, balanced; see `Board::retile`). Whether any moved.
    fn retile_cards(&mut self) -> bool {
        let screens = &self.desktop.screens;
        self.desktop.deck.board.as_mut().is_some_and(|b| b.retile(screens, &[]))
    }

    /// One step of the cards gliding to their new places; whether any still are.
    fn glide_step(&mut self) -> bool {
        let now = std::time::Instant::now();
        let platform = desktop::platform();
        let deck = &mut self.desktop.deck;
        deck.glides.retain(|id, glide| {
            let Some(entry) = deck.windows.get_mut(id) else { return false };
            let frame = glide.at(now);
            entry.window.frame = frame.unwrap_or(glide.to);
            if let Some(native) = entry.window.native {
                platform.set_frame(native, entry.window.frame);
            }
            frame.is_some()
        });
        deck.gliding = !deck.glides.is_empty();
        deck.gliding
    }

    /// Opens, updates, moves and closes windows to match the cards.
    pub(super) fn sync_cards(&mut self, cx: &mut Context<Self>) {
        self.retile_cards();
        let Some(link) = self.desktop.link.clone() else { return };
        let Some(board) = &self.desktop.deck.board else { return };
        let theme = self.state.read(cx).theme.clone();
        let screens = self.desktop.screens.clone();
        let wanted: Vec<(u32, Rect, bool, CardModel)> = board
            .cards
            .iter()
            .filter_map(|c| {
                let frame = c.frame(&screens)?;
                Some((c.id, frame, c.auto.is_some(), CardModel { content: c.content.clone(), pinned: c.pinned, fullscreen: c.fullscreen, click_through: c.click_through, width: frame.w as f32, theme: theme.clone() }))
            })
            .collect();
        let gone: Vec<u32> = self.desktop.deck.windows.keys().copied().filter(|id| board.get(*id).is_none()).collect();
        let mut projection_cancelled = false;
        for id in gone {
            projection_cancelled |= self.desktop.overlays.cancel_projection(id);
            if let Some(card) = self.desktop.deck.windows.remove(&id) {
                close_window(card.window.handle, cx);
            }
            self.desktop.deck.drag.take_if(|d| d.0 == id);
            self.desktop.deck.glides.remove(&id);
        }
        if projection_cancelled { self.sync_overlays(cx) }
        let dragged = self.desktop.deck.drag.as_ref().map(|d| d.0);
        for (id, frame, auto, model) in wanted {
            let native_controls = matches!(model.content.kind, Kind::Html | Kind::Web) && !(model.fullscreen || model.click_through);
            let pinned = model.pinned;
            let has_open = model.content.kind == Kind::Web;
            match self.desktop.deck.windows.get_mut(&id) {
                Some(entry) => {
                    let heading = self.desktop.deck.glides.get(&id).map_or(entry.window.frame, |g| g.to);
                    if heading != frame && dragged != Some(id) {
                        let (from, same_screen) = (entry.window.frame, place::screen_of(&screens, entry.window.frame).map(|s| &s.id) == place::screen_of(&screens, frame).map(|s| &s.id));
                        if auto && same_screen && !model.fullscreen {
                            // Tiled again: slides there.
                            self.desktop.deck.glides.insert(id, Glide { from, to: frame, start: std::time::Instant::now() });
                        } else {
                            self.desktop.deck.glides.remove(&id);
                            entry.window.frame = frame;
                            if let Some(native) = entry.window.native {
                                desktop::platform().set_frame(native, frame);
                            }
                        }
                    }
                    if entry.click_through != model.click_through {
                        entry.click_through = model.click_through;
                        if let Some(native) = entry.window.native {
                            desktop::platform().set_click_through(native, model.click_through);
                        }
                    }
                    if let Some(native) = entry.window.native {
                        desktop::platform().set_card_controls(native, id, native_controls, pinned, has_open);
                    }
                    entry.window.view.update(cx, |v, cx| v.set(model, cx));
                }
                None => {
                    let click_through = model.click_through;
                    let fullscreen = model.fullscreen;
                    if !fullscreen {
                        let bubble = self.desktop.bubble.as_ref().map(|b| b.frame);
                        if let Some(screen) = place::screen_of(&screens, frame) {
                            self.desktop.overlays.spawn_projection(id, screen.id.clone(), projection_source(screen, frame, bubble), screen.rect_to_local(frame), now());
                            self.sync_overlays(cx);
                        }
                    }
                    let link = link.clone();
                    if let Some(window) = open_companion(frame, desktop::Float::Card, cx, move |_, cx| cx.new(|_| CardView::new(link, id, model)), false) {
                        if let Some(native) = window.native {
                            if click_through {
                                desktop::platform().set_click_through(native, true);
                            }
                            if native_controls {
                                desktop::platform().set_card_controls(native, id, true, pinned, has_open);
                            }
                        }
                        self.desktop.deck.windows.insert(id, CardWindow { window, click_through });
                    }
                }
            }
        }
        if !self.desktop.deck.glides.is_empty() && !self.desktop.deck.gliding {
            self.desktop.deck.gliding = true;
            let timer = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                loop {
                    timer.timer(GLIDE_STEP).await;
                    if !this.update(cx, |this, _| this.glide_step()).unwrap_or(false) {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    /// URL or file opened by a card's native hover "open" button.
    pub(super) fn card_open_target(&self, id: u32) -> Option<String> {
        let card = self.desktop.deck.board.as_ref()?.get(id)?;
        match card.content.kind {
            Kind::Web => card.content.spec["url"].as_str().map(str::to_string),
            Kind::Image => card.content.spec["file"].as_str().map(str::to_string),
            _ => None,
        }
    }

    pub(super) fn card_act(&mut self, id: u32, act: CardAct, window: &mut Window, cx: &mut Context<Self>) {
        let platform = desktop::platform();
        match act {
            CardAct::Press => {
                self.desktop.deck.glides.remove(&id);
                let native = self.desktop.deck.windows.get(&id).and_then(|w| w.window.native);
                if let (Some(from), Some(start)) = (platform.pointer(), native.and_then(|n| platform.frame(n))) {
                    self.desktop.deck.drag = Some((id, Dragging { from, start, moved: false }));
                }
            }
            CardAct::Drag => {
                let Some(now) = platform.pointer() else { return };
                let Some((_, drag)) = self.desktop.deck.drag.as_mut().filter(|d| d.0 == id) else { return };
                drag.moved |= (now.x - drag.from.x).hypot(now.y - drag.from.y) > CLICK;
                if !drag.moved {
                    return;
                }
                let frame = place::dragged(drag.start, drag.from, now);
                if let Some(card) = self.desktop.deck.windows.get_mut(&id) {
                    card.window.frame = frame;
                    if let Some(native) = card.window.native {
                        platform.set_frame(native, frame);
                    }
                }
            }
            CardAct::Release => {
                let Some((id, drag)) = self.desktop.deck.drag.take() else { return };
                if let Some(native) = self.desktop.deck.windows.get(&id).and_then(|w| w.window.native) {
                    platform.clear_hover(native);
                }
                let Some(now) = platform.pointer().filter(|_| drag.moved) else { return };
                let screens = &self.desktop.screens;
                if let Some(card) = self.desktop.deck.board.as_mut().and_then(|b| b.get_mut(id)) {
                    // Dropped by hand: it stays where the user put it, the others tile around it.
                    card.auto = None;
                    card.put(screens, place::dragged(drag.start, drag.from, now));
                }
                self.retile_cards();
                self.save_cards(cx);
                self.sync_cards(cx);
            }
            CardAct::Close => {
                self.close_card(id, cx);
            }
            CardAct::Pin => {
                if let Some(board) = self.desktop.deck.board.as_mut()
                    && let Some(pinned) = board.get(id).map(|c| c.pinned)
                {
                    board.pin(id, !pinned, self::now());
                }
                self.save_cards(cx);
                self.sync_cards(cx);
            }
            CardAct::Open(target) => {
                if target.starts_with("http://") || target.starts_with("https://") {
                    cx.open_url(&target);
                } else if [".html", ".htm", ".svg"].iter().any(|e| target.to_ascii_lowercase().ends_with(e)) {
                    // A page opens interactive in the browser panel, as from the chat.
                    self.show_main(window, cx);
                    self.update_state(cx, |s| {
                        s.browser_open = true;
                        s.side_panel = Some(SidePanel::Browser);
                    });
                    self.browser.update(cx, |b, cx| b.open_url(format!("file://{target}"), crate::ui::browser::OpenMode::ReuseExact, None, cx)).detach();
                } else {
                    self.show_main(window, cx);
                    self.viewer.update(cx, |v, cx| v.open(target, None, false, cx));
                }
            }
        }
    }

    /// The windows go, the cards stay (winfer's main window closed for good).
    pub(super) fn close_card_windows(&mut self, cx: &mut App) {
        self.desktop.deck.drag = None;
        for (_, card) in self.desktop.deck.windows.drain() {
            close_window(card.window.handle, cx);
        }
    }
}

/// Where an asked-for spot puts a card of `size` on `screen`.
fn spot_on(screen: &Screen, size: (f64, f64), spot: Spot) -> Rect {
    match spot {
        Spot::At(p) => Rect { x: screen.visible.x + p.x, y: screen.visible.y + p.y, w: size.0, h: size.1 }.within(screen.visible),
        Spot::Anchor(anchor) => place::anchored(screen, size, anchor),
    }
}

/// The screen a new card with no screen asked for goes on: the one under the pointer (where the
/// user is looking and working), else the bubble's, else the primary one.
fn target_screen<'a>(screens: &'a [Screen], bubble: Option<Rect>, last: Option<&str>) -> Option<&'a Screen> {
    desktop::platform()
        .pointer()
        .and_then(|p| screens.iter().find(|s| s.frame.contains(p)))
        .or_else(|| bubble.and_then(|b| place::screen_of(screens, b)))
        .or_else(|| place::home_screen(screens, last))
}

fn duration(seconds: u64) -> String {
    if seconds >= 120 { format!("{} min", (seconds + 30) / 60) } else { format!("{seconds} s") }
}

/// Development aid (see `desktop_dev_pick`): one sample card of each kind that needs no files.
#[cfg(debug_assertions)]
impl Root {
    /// `draw`: a sample of each shape on the pointer's screen; `point`: the agent cursor to a
    /// sample target; `clear`: everything goes.
    pub(super) fn desktop_demo_sketch(&mut self, what: &str, cx: &mut Context<Self>) {
        let result = match what {
            "draw" => {
                let call = json!({ "shapes": [
                    { "kind": "arrow", "from": [200, 160], "to": [420, 300], "text": "Here" },
                    { "kind": "box", "x": 440, "y": 300, "w": 180, "h": 60, "color": "blue" },
                    { "kind": "circle", "x": 760, "y": 330, "r": 50, "color": "green" },
                    { "kind": "highlight", "x": 200, "y": 420, "w": 420, "h": 40 },
                    { "kind": "freehand", "points": [[200, 520], [260, 500], [320, 540], [380, 500], [440, 540]], "color": "purple" },
                    { "kind": "label", "x": 660, "y": 430, "text": "A label" }
                ], "ttl_ms": 30000 });
                self.sketch_tool("desktop_draw", &call, cx)
            }
            "point" => {
                let screen = self.desktop.screens.iter().find(|s| s.primary).cloned();
                match screen {
                    Some(s) => {
                        let target = s.rect_to_global(Rect { x: 500.0, y: 300.0, w: 160.0, h: 32.0 });
                        self.desktop_point_at(target.center(), Some(target), cx).map(|d| format!("there in {d:?}"))
                    }
                    None => Err("no screens".into()),
                }
            }
            _ => self.sketch_tool("desktop_draw_clear", &json!({}), cx),
        };
        eprintln!("[desktop] {what}: {result:?}");
    }

    pub(super) fn desktop_demo_cards(&mut self, cx: &mut Context<Self>) {
        let shot = winfer_core::backend::data_dir().join("demo-card.png");
        let _ = image::RgbaImage::from_fn(480, 240, |x, y| image::Rgba([(x / 2) as u8, y as u8, 180, 255])).save(&shot);
        let calls = [
            json!({ "kind": "chart", "spec": { "title": "Build times", "blocks": [{ "type": "bar", "labels": ["core", "app", "daemon"], "series": [{ "name": "s", "values": [12, 41, 9] }] }] }, "pin": true }),
            json!({ "kind": "card", "spec": { "title": "Reminder", "text": "**Standup** at 10:00\n\n- merge the cards\n- check the Spaces" } }),
            json!({ "kind": "html", "spec": { "title": "Page", "html": "<style>@keyframes s{to{transform:rotate(360deg)}}#b{width:60px;height:60px;background:var(--accent);animation:s 1s linear infinite}</style><h3 style=\"color:var(--accent)\">Hello from a live page</h3><div id=\"b\"></div>", "height": 140 } }),
            json!({ "kind": "image", "spec": { "path": shot.display().to_string(), "caption": "A picture" }, "ttl": 5 }),
        ];
        for call in calls {
            let result = self.desktop_tool("demo", "desktop_show", &call, cx);
            eprintln!("[desktop] show: {result:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{At, Rect, agent_tools, hover_clear_candidates};

    #[test]
    fn desktop_diagram_tool_is_exposed_and_routed() {
        let tools = agent_tools();
        let t = tools.iter().find(|t| t["name"] == "desktop_diagram").expect("desktop_diagram");
        let kinds = t["inputSchema"]["properties"]["kind"]["enum"].as_array().unwrap();
        assert_eq!(kinds.len(), 7);
        for p in ["spec", "mermaid", "replace", "pin", "ttl", "position", "screen", "title", "subtitle", "tag"] {
            assert!(t["inputSchema"]["properties"].get(p).is_some(), "{p}");
        }
        assert!(super::is_desktop_tool("desktop_diagram"));
        assert!(t["description"].as_str().unwrap().contains("BEFORE calling"));
    }

    #[test]
    fn desktop_show_schema_exposes_fullscreen_click_through_and_dimensions() {
        let tools = agent_tools();
        let show = tools.iter().find(|t| t["name"] == "desktop_show").unwrap();
        let desc = show["description"].as_str().unwrap();
        assert!(desc.contains("background: transparent"), "{desc}");
        assert!(desc.contains("fullscreen: true"), "{desc}");
        let props = &show["inputSchema"]["properties"];
        let kinds = props["kind"]["enum"].as_array().unwrap();
        assert!(kinds.iter().any(|k| k == "web"), "missing web kind: {kinds:?}");
        for key in ["url", "fullscreen", "click_through", "width", "height"] {
            assert!(props.get(key).is_some(), "missing property {key}");
        }
    }

    #[test]
    fn desktop_show_schema_documents_hud_briefing_fields_and_explainer_pattern() {
        let tools = agent_tools();
        let show = tools.iter().find(|t| t["name"] == "desktop_show").unwrap();
        let desc = show["description"].as_str().unwrap();
        assert!(desc.contains("tag"), "description should mention tag: {desc}");
        assert!(desc.contains("metrics"), "description should mention metrics: {desc}");
        assert!(desc.contains("Holographic explainer"), "description should document holographic explainer pattern: {desc}");
        assert!(desc.contains("replace"), "description should document replace: {desc}");

        let props = &show["inputSchema"]["properties"];
        let replace = props.get("replace").expect("desktop_show should expose replace property");
        assert_eq!(replace["type"], "string");
        assert!(replace["description"].as_str().unwrap().contains("latest"));

        let spec_props = &props["spec"]["properties"];
        assert!(spec_props.get("tag").is_some(), "spec should expose tag: {spec_props}");
        let metrics = spec_props.get("metrics").expect("spec should expose metrics");
        assert_eq!(metrics["type"], "array");
        assert!(metrics["items"]["properties"].get("label").is_some());
        assert!(metrics["items"]["properties"].get("value").is_some());
    }

    #[test]
    fn conductor_role_includes_generic_proactive_holographic_explainer_guidance() {
        let role = include_str!("../../../assets/conductor-role.txt");
        for phrase in [
            "Proactive holographic desktop explainers",
            "When to project:",
            "When NOT to project:",
            "How to project:",
            "Revising existing visuals:",
            "replace: \"<card_id>\"",
            "replace: \"latest\"",
            "#5ee7ff",
            "zero external network dependencies",
            "metrics [{ label, value }]",
            "Match the user's language",
        ] {
            assert!(role.contains(phrase), "conductor-role.txt missing guidance: {phrase}");
        }
    }

    #[test]
    fn conductor_role_explains_persons_and_keeps_the_desktop_tidy() {
        let role = include_str!("../../../assets/conductor-role.txt");
        for phrase in [
            "Explaining a person (desktop_person)",
            "Who was Martin Luther King?",
            "Wer war Albert Einstein?",
            "6–10 key life events",
            "freely licensed portrait",
            "never guess or paste image URLs",
            "Not for trivial or casual mentions",
            "Speak while projecting",
            "never read out the timeline",
            "accurate, dated and concise",
            "update the same cards in place",
            "\"Alles lokal\"",
            "never claim you showed a picture",
            "Desktop housekeeping",
            "on your own, never ask the user",
            "off-topic for the new subject",
            "Never close pinned cards or cards the user moved or placed",
            "stale: true",
            "revise them with replace",
            "at most 3–4 graphics",
        ] {
            assert!(role.contains(phrase), "conductor-role.txt missing guidance: {phrase}");
        }
    }

    #[test]
    fn person_and_housekeeping_tools_are_exposed_and_routed() {
        let tools = agent_tools();
        let by = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("{n}"));
        let person = by("desktop_person");
        assert_eq!(person["inputSchema"]["required"], serde_json::json!(["name"]));
        for k in ["name", "title", "lang", "timeline", "card", "portrait"] {
            assert!(person["inputSchema"]["properties"].get(k).is_some(), "{k}");
        }
        // Placement stays automatic: no position or screen to set.
        assert!(person["inputSchema"]["properties"].get("position").is_none());
        let d = person["description"].as_str().unwrap();
        for phrase in ["Wikipedia", "Alles lokal", "never claim a portrait was shown", "Not for trivial or casual mentions", "never read the timeline out"] {
            assert!(d.contains(phrase), "{phrase}");
        }
        assert!(super::is_desktop_tool("desktop_person"));
        let close = by("desktop_close");
        for k in ["id", "ids", "stale", "force", "all_unpinned"] {
            assert!(close["inputSchema"]["properties"].get(k).is_some(), "{k}");
        }
        assert!(close["description"].as_str().unwrap().contains("never closes pinned"));
        assert!(by("desktop_list")["description"].as_str().unwrap().contains("BEFORE drawing something new"));
    }

    #[test]
    fn hover_clear_candidates_skips_hovered_and_dragged_cards() {
        let windows = [
            (1, Rect { x: 0.0, y: 0.0, w: 200.0, h: 150.0 }),
            (2, Rect { x: 300.0, y: 0.0, w: 200.0, h: 150.0 }),
            (3, Rect { x: 600.0, y: 0.0, w: 200.0, h: 150.0 }),
        ];
        assert_eq!(hover_clear_candidates(windows, Some(At { x: 50.0, y: 50.0 }), Some(2)), vec![3]);
        assert_eq!(hover_clear_candidates(windows, Some(At { x: 900.0, y: 50.0 }), None), vec![1, 2, 3]);
        assert_eq!(hover_clear_candidates(windows, None, Some(1)), vec![2, 3]);
    }
}
