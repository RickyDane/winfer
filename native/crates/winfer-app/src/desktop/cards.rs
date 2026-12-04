//! Desktop cards without their windows: what's asked for (the `desktop_*` tools' arguments and
//! `target: "desktop"` on the chat's visual tools), which cards there are (ids, expiry, the
//! limit), what's kept across restarts, and how large they start.

use super::place::{Anchor, Point, Rect, Screen, screen_of};
use crate::code::state::Item;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use winfer_backend::media::{HtmlSpec, ImageSpec, args_of};
use winfer_backend::viz::{self, Block, Report};

/// Where pinned cards are kept, in the app's data folder.
pub const FILE: &str = "desktop-cards.json";
/// How many cards there are at most; the oldest unpinned one makes room.
pub const LIMIT: usize = 8;
/// How long an unpinned card stays, in seconds.
pub const DEFAULT_TTL: u64 = 600;
const TTL_RANGE: (u64, u64) = (5, 24 * 3600);
/// A card's size limits in points; the screen's area limits it further when it's placed.
const WIDTHS: (f64, f64) = (100.0, 10_000.0);
const HEIGHTS: (f64, f64) = (100.0, 10_000.0);
/// The most characters a text card holds.
const MAX_TEXT: usize = 20_000;
/// Maximum length for a `Kind::Card` HUD category tag.
const MAX_TAG: usize = 80;
/// Maximum number of key/value metrics shown on a `Kind::Card` HUD briefing.
const MAX_METRICS: usize = 8;
const MAX_METRIC_LABEL: usize = 40;
const MAX_METRIC_VALUE: usize = 60;
/// The space around padded card content (`Chart`, `Card`, `Text`).
pub const PADDING: f64 = 12.0;
/// Safety net: a new auto-placed card makes room (closes the oldest auto-placed ones) so the
/// screen holds at most this many.
pub const MAX_AUTO: usize = 4;
/// A card shown more recently than this (ms) is never closed to make room: a group of cards
/// shown together stays together.
pub const SAFETY_MIN_AGE_MS: u64 = 30_000;
/// `desktop_close` with `stale` clears auto-placed cards at least this old (ms).
pub const STALE_MIN_AGE_MS: u64 = 60_000;

/// A compact key/value technical spec or constant displayed on a `Kind::Card` HUD briefing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardMetric {
    pub label: String,
    pub value: String,
}

/// Structured content extracted from a `Kind::Card` spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardBriefing {
    pub title: Option<String>,
    pub tag: Option<String>,
    pub metrics: Vec<CardMetric>,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Chart,
    Card,
    Image,
    Html,
    Text,
    Web,
}

impl Kind {
    const ALL: [Kind; 6] = [Kind::Chart, Kind::Card, Kind::Image, Kind::Html, Kind::Text, Kind::Web];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Chart => "chart",
            Kind::Card => "card",
            Kind::Image => "image",
            Kind::Html => "html",
            Kind::Text => "text",
            Kind::Web => "web",
        }
    }

    fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// Checks that `raw` is a syntactically valid `http://` or `https://` URL with a host.
pub fn validate_web_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("`url` is empty".into());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("`url` must not contain whitespace".into());
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("`url` must be an http:// or https:// URL".into());
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("`url` must be an http:// or https:// URL".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split_once(']').map(|(h, _)| h).unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        return Err("`url` needs a host name".into());
    }
    Ok(format!("{}://{rest}", scheme.to_ascii_lowercase()))
}

/// Validates a web card URL and checks the "Alles lokal" network lock.
pub fn check_web_url(raw: &str) -> Result<String, String> {
    let url = validate_web_url(raw)?;
    winfer_backend::net_lock::check(&url, "a desktop web page")?;
    Ok(url)
}

/// Hostname of an `http://` or `https://` URL, for a web card's default title.
pub fn web_host(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split_once(']').map(|(h, _)| h)?
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_string())
}

/// What a card shows: a spec that passed its kind's check. An image's names the app's copy of it
/// (`file`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Content {
    pub kind: Kind,
    pub spec: Value,
}

fn text_of(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn metric_text(v: &Value, max: usize) -> Option<String> {
    let raw = match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return None,
    };
    if raw.is_empty() {
        return None;
    }
    Some(raw.chars().take(max).collect())
}

/// Parses optional `metrics` (`[{ label, value }]`) for a `Kind::Card` briefing, ignoring malformed
/// entries gracefully while coercing primitive numeric/boolean values to strings.
pub fn parse_card_metrics(v: &Value) -> Vec<CardMetric> {
    let owned;
    let list = match v {
        Value::Array(arr) => arr,
        Value::String(s) if s.trim_start().starts_with('[') => match serde_json::from_str::<Value>(s) {
            Ok(Value::Array(arr)) => {
                owned = arr;
                &owned
            }
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    list.iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let label = obj.get("label").and_then(|v| metric_text(v, MAX_METRIC_LABEL))?;
            let value = obj.get("value").and_then(|v| metric_text(v, MAX_METRIC_VALUE))?;
            Some(CardMetric { label, value })
        })
        .take(MAX_METRICS)
        .collect()
}

/// Extracts structured fields (`title`, `tag`, `metrics`, `text`) from a `Kind::Card` spec.
pub fn card_briefing(spec: &Value) -> CardBriefing {
    CardBriefing {
        title: text_of(spec, "title"),
        tag: text_of(spec, "tag").map(|t| t.chars().take(MAX_TAG).collect()),
        metrics: parse_card_metrics(&spec["metrics"]),
        text: ["text", "markdown", "body"].iter().find_map(|k| text_of(spec, k)).unwrap_or_default(),
    }
}

/// Keeps the optional `subject` of `spec` (what the card is about, e.g. a person's normalised
/// name): cards of one subject are replaced together and closed together.
fn with_subject(mut obj: Value, spec: &Value) -> Value {
    if let Some(subject) = text_of(spec, "subject").map(|s| normalize_title(&s)).filter(|s| !s.is_empty()) {
        obj["subject"] = json!(subject);
    }
    obj
}

/// A spec as the kind reads it: models also send it as a JSON string, or as just the text, page
/// or path itself.
fn spec_value(kind: Kind, spec: &Value) -> Value {
    let Some(s) = spec.as_str() else { return spec.clone() };
    if s.trim_start().starts_with('{')
        && let Ok(v @ Value::Object(_)) = serde_json::from_str(s)
    {
        return v;
    }
    match kind {
        Kind::Html => json!({ "html": s }),
        Kind::Image => json!({ "path": s }),
        Kind::Web => json!({ "url": s }),
        Kind::Card | Kind::Text => json!({ "text": s }),
        Kind::Chart => spec.clone(),
    }
}

impl Content {
    pub fn new(kind: Kind, spec: &Value) -> Result<Self, String> {
        let spec = spec_value(kind, spec);
        let spec = match kind {
            Kind::Chart => {
                let spec = viz::spec_of(&spec);
                Report::parse(spec)?;
                spec.clone()
            }
            Kind::Html => {
                let page = HtmlSpec::parse(&spec)?;
                let mut obj = json!({ "html": page.html, "title": page.title, "height": page.height });
                if let Some(w) = number_px(&spec["width"]) {
                    obj["width"] = json!(w.round().clamp(WIDTHS.0, WIDTHS.1));
                }
                with_subject(obj, &spec)
            }
            Kind::Image => {
                let file = text_of(&spec, "file").ok_or("an image card needs its `file`")?;
                with_subject(json!({ "file": file, "caption": text_of(&spec, "caption"), "alt": text_of(&spec, "alt") }), &spec)
            }
            Kind::Web => {
                let raw = text_of(&spec, "url").ok_or("a web card needs `url` (http:// or https://)")?;
                let url = validate_web_url(&raw)?;
                let mut obj = json!({ "url": url, "title": text_of(&spec, "title") });
                if let Some(w) = number_px(&spec["width"]) {
                    obj["width"] = json!(w.round().clamp(WIDTHS.0, WIDTHS.1));
                }
                if let Some(h) = number_px(&spec["height"]) {
                    obj["height"] = json!(h.round().clamp(HEIGHTS.0, HEIGHTS.1));
                }
                obj
            }
            Kind::Card => {
                let briefing = card_briefing(&spec);
                if briefing.title.is_none() && briefing.text.is_empty() {
                    return Err("`spec` needs `text` (markdown), a card also takes `title`".into());
                }
                if briefing.text.chars().count() > MAX_TEXT {
                    return Err(format!("`text` is longer than {MAX_TEXT} characters"));
                }
                let mut obj = json!({ "title": briefing.title, "text": briefing.text });
                if let Some(tag) = briefing.tag {
                    obj["tag"] = json!(tag);
                }
                if !briefing.metrics.is_empty() {
                    obj["metrics"] = json!(briefing.metrics);
                }
                with_subject(obj, &spec)
            }
            Kind::Text => {
                let title = text_of(&spec, "title");
                let body = ["text", "markdown", "body"].iter().find_map(|k| text_of(&spec, k)).unwrap_or_default();
                if title.is_none() && body.is_empty() {
                    return Err("`spec` needs `text` (markdown), a card also takes `title`".into());
                }
                if body.chars().count() > MAX_TEXT {
                    return Err(format!("`text` is longer than {MAX_TEXT} characters"));
                }
                with_subject(json!({ "title": title, "text": body }), &spec)
            }
        };
        Ok(Self { kind, spec })
    }

    /// What the card is called, in its title bar and in `desktop_list`.
    pub fn title(&self) -> String {
        let named = text_of(&self.spec, "title").or_else(|| text_of(&self.spec, "caption")).or_else(|| text_of(&self.spec, "alt"));
        let title = named.unwrap_or_else(|| match self.kind {
            Kind::Chart => "Report".into(),
            Kind::Image => "Image".into(),
            Kind::Html => "Page".into(),
            Kind::Web => self.spec["url"].as_str().and_then(web_host).unwrap_or_else(|| "Web".into()),
            Kind::Card | Kind::Text => text_of(&self.spec, "text").and_then(|t| t.lines().next().map(str::to_string)).unwrap_or_default(),
        });
        title.chars().take(60).collect()
    }
}

/// A position asked for: points from the top left of the screen's usable area, or a named place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    At(Point),
    Anchor(Anchor),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenRef {
    /// As `desktop_list` numbers them, from 1 (the primary one).
    Number(usize),
    Primary,
    Id(String),
}

/// The screen a call names.
pub fn screen<'a>(screens: &'a [Screen], wanted: &ScreenRef) -> Result<&'a Screen, String> {
    match wanted {
        ScreenRef::Number(n) => screens.get(n.wrapping_sub(1)),
        ScreenRef::Primary => screens.iter().find(|s| s.primary),
        ScreenRef::Id(id) => screens.iter().find(|s| s.id == *id),
    }
    .ok_or_else(|| format!("No such screen: there are {} (numbered from 1; desktop_list shows them).", screens.len()))
}

/// Where and how large a call wants a card; all optional.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placing {
    pub spot: Option<Spot>,
    pub screen: Option<ScreenRef>,
    pub width: Option<f64>,
    pub height: Option<f64>,
}

/// Which existing card a `desktop_show` call wants to replace in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replace {
    /// A specific card id (e.g. `"c75"` or `75`).
    Id(u32),
    /// The most recent unpinned card of the same `Kind`.
    Latest,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub placing: Placing,
    pub pin: bool,
    /// Whether `pin` was explicitly supplied (so in-place replacement preserves an existing card's
    /// pinned state unless overridden).
    pub pin_override: Option<bool>,
    /// Seconds an unpinned card stays.
    pub ttl: u64,
    /// Whether `ttl` was explicitly supplied.
    pub ttl_override: Option<u64>,
    /// Cover the entire target screen (`screen.frame`) with zero card chrome.
    pub fullscreen: bool,
    /// Whether `fullscreen` was explicitly supplied.
    pub fullscreen_override: Option<bool>,
    /// Let mouse clicks pass straight through to apps underneath.
    pub click_through: bool,
    /// Whether `click_through` was explicitly supplied.
    pub click_through_override: Option<bool>,
    /// Optional explicit card to replace in place (`"<card_id>"` or `"latest"`).
    pub replace: Option<Replace>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            placing: Placing::default(),
            pin: false,
            pin_override: None,
            ttl: DEFAULT_TTL,
            ttl_override: None,
            fullscreen: false,
            fullscreen_override: None,
            click_through: false,
            click_through_override: None,
            replace: None,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Wanted {
    Content(Content),
    /// An image still to be read (or downloaded) and copied.
    Image(ImageSpec),
}

pub(super) fn given(v: &Value) -> bool {
    !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty())
}

pub(super) fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|n| n.is_finite())
}

fn number_px(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().trim_end_matches("px").trim().parse().ok()).filter(|n| n.is_finite())
}

pub(super) fn opt_flag(v: &Value) -> Option<bool> {
    v.as_bool().or_else(|| match v.as_str().map(str::trim) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    })
}

pub(super) fn flag(v: &Value) -> bool {
    opt_flag(v).unwrap_or(false)
}

fn spot(v: &Value) -> Result<Spot, String> {
    const HELP: &str = "`position` is a place (top-left, top, top-right, left, center, right, bottom-left, bottom, bottom-right) or \"x,y\" in points from the screen's top left";
    let point = |x: Option<f64>, y: Option<f64>| x.zip(y).map(|(x, y)| Spot::At(Point { x, y }));
    if v.is_object() {
        return point(number(&v["x"]), number(&v["y"])).ok_or_else(|| HELP.into());
    }
    let s = v.as_str().ok_or(HELP)?.trim();
    if s.starts_with('{') {
        return serde_json::from_str::<Value>(s).ok().filter(Value::is_object).map_or(Err(HELP.into()), |v| spot(&v));
    }
    if let Some((x, y)) = s.split_once(',') {
        return point(x.trim().parse().ok(), y.trim().parse().ok()).ok_or_else(|| HELP.into());
    }
    Anchor::parse(s).map(Spot::Anchor).ok_or_else(|| HELP.into())
}

pub(super) fn screen_ref(v: &Value) -> Result<ScreenRef, String> {
    if let Some(n) = v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())) {
        return Ok(ScreenRef::Number(n as usize));
    }
    match v.as_str().map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("primary") || s.eq_ignore_ascii_case("main") => Ok(ScreenRef::Primary),
        Some(s) => Ok(ScreenRef::Id(s.to_string())),
        None => Err("`screen` is a number from desktop_list, or \"primary\"".into()),
    }
}

pub fn parse_placing(a: &Value) -> Result<Placing, String> {
    let size = match &a["size"] {
        // As big as the screen's usable area (placing makes it fit).
        Value::String(s) if ["full", "max", "maximized", "maximize", "fullscreen", "screen"].contains(&s.trim().to_ascii_lowercase().as_str()) => json!({ "w": WIDTHS.1, "h": HEIGHTS.1 }),
        Value::String(s) if s.trim_start().starts_with('{') => serde_json::from_str(s).unwrap_or(Value::Null),
        v => v.clone(),
    };
    let side = |short: &str, long: &str, (min, max): (f64, f64)| -> Result<Option<f64>, String> {
        let v = if given(&size[short]) {
            &size[short]
        } else if given(&size[long]) {
            &size[long]
        } else if given(&a[long]) {
            &a[long]
        } else {
            return Ok(None);
        };
        number_px(v).map(|n| Some(n.round().clamp(min, max))).ok_or_else(|| format!("`size.{short}` is a number of points"))
    };
    if given(&size) && !size.is_object() {
        return Err("`size` is { w, h } in points, or \"full\" for the whole screen".into());
    }
    Ok(Placing {
        spot: Some(&a["position"]).filter(|v| given(v)).map(spot).transpose()?,
        screen: Some(&a["screen"]).filter(|v| given(v)).map(screen_ref).transpose()?,
        width: side("w", "width", WIDTHS)?,
        height: side("h", "height", HEIGHTS)?,
    })
}

pub fn parse_replace(v: &Value) -> Result<Replace, String> {
    if let Some(s) = v.as_str().map(str::trim)
        && s.eq_ignore_ascii_case("latest")
    {
        return Ok(Replace::Latest);
    }
    parse_id(v)
        .filter(|id| *id > 0)
        .map(Replace::Id)
        .ok_or_else(|| "`replace` is a card id from desktop_list (e.g. \"c3\") or \"latest\"".into())
}

pub fn parse_options(a: &Value) -> Result<Options, String> {
    let ttl_override = match Some(&a["ttl"]).filter(|v| given(v)) {
        Some(v) => Some((number(v).filter(|n| *n > 0.0).ok_or("`ttl` is a number of seconds above 0")?.round() as u64).clamp(TTL_RANGE.0, TTL_RANGE.1)),
        None => None,
    };
    let pin_override = opt_flag(&a["pin"]);
    let fullscreen_override = opt_flag(&a["fullscreen"]);
    let fullscreen = fullscreen_override.unwrap_or(false);
    let click_through_override = opt_flag(&a["click_through"]);
    let click_through = click_through_override.unwrap_or(fullscreen);
    let replace = Some(&a["replace"]).filter(|v| given(v)).map(parse_replace).transpose()?;
    Ok(Options {
        placing: parse_placing(a)?,
        pin: pin_override.unwrap_or(false),
        pin_override,
        ttl: ttl_override.unwrap_or(DEFAULT_TTL),
        ttl_override,
        fullscreen,
        fullscreen_override,
        click_through,
        click_through_override,
        replace,
    })
}

/// A `desktop_show` call.
pub fn parse_show(a: &Value) -> Result<(Wanted, Options), String> {
    let kind = a["kind"].as_str().and_then(|k| Kind::of(k.trim())).ok_or("`kind` is chart, card, image, html, web or text")?;
    let synthesized;
    let spec = if given(&a["spec"]) {
        &a["spec"]
    } else if kind == Kind::Web && given(&a["url"]) {
        synthesized = json!({ "url": a["url"], "title": a["title"] });
        &synthesized
    } else {
        return Err("`spec` is missing".into());
    };
    let wanted = match kind {
        Kind::Image => Wanted::Image(ImageSpec::parse(&spec_value(kind, spec))?),
        _ => Wanted::Content(Content::new(kind, spec)?),
    };
    Ok((wanted, parse_options(a)?))
}

/// A `desktop_diagram` call: compiled deterministically into a transparent HTML card that is
/// exactly as big as the diagram.
pub fn parse_diagram(a: &Value) -> Result<(Wanted, Options), String> {
    use super::diagrams;
    let kind = a["kind"].as_str().map(str::trim).filter(|k| !k.is_empty()).ok_or_else(|| format!("`kind` is one of {}", diagrams::KINDS.join(", ")))?;
    let synthesized;
    let spec = if given(&a["spec"]) {
        &a["spec"]
    } else if given(&a["mermaid"]) {
        synthesized = json!({ "mermaid": a["mermaid"] });
        &synthesized
    } else {
        return Err("`spec` (or `mermaid`) is missing".into());
    };
    let spec_obj;
    let spec = if given(&a["mermaid"]) && spec.is_object() && !given(&spec["mermaid"]) {
        spec_obj = { let mut s = spec.clone(); s["mermaid"] = a["mermaid"].clone(); s };
        &spec_obj
    } else {
        spec
    };
    let title = text_of(a, "title");
    let subtitle = text_of(a, "subtitle").or_else(|| text_of(a, "tag"));
    let d = diagrams::render(kind, spec, title.as_deref(), subtitle.as_deref())?;
    let html = json!({ "html": d.html, "title": title.or(subtitle).unwrap_or_else(|| format!("{kind} diagram")), "width": d.width, "height": d.height });
    Ok((Wanted::Content(Content::new(Kind::Html, &html)?), parse_options(a)?))
}

/// "c3", "3" or 3.
pub fn parse_id(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok()).or_else(|| v.as_str()?.trim().trim_start_matches(['c', 'C']).parse().ok())
}

pub fn id_text(id: u32) -> String {
    format!("c{id}")
}

#[derive(Debug, PartialEq)]
pub enum Close {
    /// One card, whatever it is: the user (or Jarvis for the user) asked for it.
    One(u32),
    /// Every unpinned card ("clean up").
    Unpinned,
    /// Housekeeping: these cards, unless pinned or placed by hand (`force` closes those too).
    Many { ids: Vec<u32>, force: bool },
    /// Housekeeping: the auto-placed cards that have been up for a while (see [`Board::stale`]).
    Stale,
}

pub fn parse_close(a: &Value) -> Result<Close, String> {
    const HELP: &str = "Give `id`, `ids` (several), `stale: true` (clears finished/old auto-placed cards, never pinned or hand-placed ones) or all_unpinned: true.";
    let ids = match &a["ids"] {
        Value::Array(list) => Some(list.iter().map(|v| parse_id(v).ok_or_else(|| format!("`ids` holds card ids like \"c3\"; got {v}"))).collect::<Result<Vec<_>, _>>()?),
        v if given(v) => Some(vec![parse_id(v).ok_or("`ids` is a list of card ids from desktop_list")?]),
        _ => None,
    };
    let stale = flag(&a["stale"]) || flag(&a["clear_stale"]);
    match (parse_id(&a["id"]), ids, flag(&a["all_unpinned"]), stale) {
        (Some(id), None, false, false) => Ok(Close::One(id)),
        (None, Some(ids), false, false) if !given(&a["id"]) && !ids.is_empty() => Ok(Close::Many { ids, force: flag(&a["force"]) }),
        (None, None, true, false) if !given(&a["id"]) => Ok(Close::Unpinned),
        (None, None, false, true) if !given(&a["id"]) => Ok(Close::Stale),
        _ => Err(HELP.into()),
    }
}

pub fn parse_move(a: &Value) -> Result<(u32, Placing), String> {
    let id = parse_id(&a["id"]).ok_or("`id` is a card from desktop_list")?;
    let placing = parse_placing(a)?;
    if placing.spot.is_none() && placing.screen.is_none() && placing.width.is_none() && placing.height.is_none() {
        return Err("Give `position`, `screen`, `size` or more of them.".into());
    }
    Ok((id, placing))
}

/// Whether Jarvis's visuals, web pages, and visual files should route to the desktop instead of
/// winfer's main window (browser panel, file viewer, or chat-only preview): true when desktop
/// bubble mode is active and the main winfer UI window is hidden or not focused.
pub fn bubble_routes_to_desktop(desktop_supported: bool, desktop_active: bool, main_hidden: bool, main_focused: bool) -> bool {
    desktop_supported && desktop_active && (main_hidden || !main_focused)
}

/// The arguments of a chat's visual tool call that should become a desktop card.
/// When `default_to_desktop` is true (Jarvis bubble mode with main UI inactive), omitting `target`
/// routes to the desktop automatically; an explicit `target: "chat"` still opts out.
fn desktop_args_with(input: &Value, default_to_desktop: bool) -> Option<&Value> {
    let a = args_of(input, &["target", "html", "path", "url", "blocks", "title"]);
    match a["target"].as_str().map(str::trim) {
        Some("desktop") => Some(a),
        Some(_) => None,
        None if default_to_desktop => Some(a),
        None => None,
    }
}

fn is_visual_tool(name: &str) -> bool {
    viz::is_visualize(name) || winfer_backend::media::is_show_image(name) || winfer_backend::media::is_show_html(name)
}

/// Every completed visual chat tool call from `since` (ms) onwards: callers mark all of these seen
/// so earlier in-window visuals never pop up retroactively when switching to bubble mode.
pub fn visual_calls(items: &[Item], since: u64) -> impl Iterator<Item = ((String, u64), &Item)> {
    items.iter().filter_map(move |item| {
        let Item::Tool { key, name, ok: Some(true), started, .. } = item else { return None };
        (is_visual_tool(name) && *started >= since).then(|| ((key.clone(), *started), item))
    })
}

/// The successful `visualize`, `show_image` and `show_html` calls for the desktop that started at
/// `since` (ms) or later, so a restored transcript shows nothing again: each with a key that names
/// it once.
pub fn chat_calls(items: &[Item], since: u64, default_to_desktop: bool) -> impl Iterator<Item = ((String, u64), &Item)> {
    visual_calls(items, since).filter(move |(_, item)| {
        let Item::Tool { input, .. } = item else { return false };
        desktop_args_with(input, default_to_desktop).is_some()
    })
}

/// The card such a call asks for; placement it got wrong is left to the defaults.
pub fn of_chat_with(item: &Item, default_to_desktop: bool) -> Option<(Result<Wanted, String>, Options)> {
    let Item::Tool { name, input, output, ok, .. } = item else { return None };
    let args = desktop_args_with(input, default_to_desktop)?;
    let options = parse_options(args).unwrap_or_else(|_| {
        let pin_override = opt_flag(&args["pin"]);
        let fullscreen_override = opt_flag(&args["fullscreen"]);
        let fullscreen = fullscreen_override.unwrap_or(false);
        let click_through_override = opt_flag(&args["click_through"]);
        let replace = Some(&args["replace"]).filter(|v| given(v)).and_then(|v| parse_replace(v).ok());
        Options {
            pin: pin_override.unwrap_or(false),
            pin_override,
            fullscreen,
            fullscreen_override,
            click_through: click_through_override.unwrap_or(fullscreen),
            click_through_override,
            replace,
            ..Options::default()
        }
    });
    let wanted = if viz::is_visualize(name) {
        Content::new(Kind::Chart, input).map(Wanted::Content)
    } else if let Some(shown) = crate::code::media::image_of(name, input, output, *ok, None) {
        match winfer_backend::media::stored_of(output) {
            Some(file) => Content::new(Kind::Image, &json!({ "file": file, "caption": shown.caption, "alt": shown.alt })).map(Wanted::Content),
            None => ImageSpec::parse(input).map(Wanted::Image),
        }
    } else if winfer_backend::media::is_show_html(name) {
        match winfer_backend::media::shown_html_args(args, output) {
            Some(page) => {
                // The call's size and subject, with the page its copy holds.
                let mut spec = args.clone();
                if let Some(path) = page.get("path") {
                    spec["path"] = path.clone();
                }
                Content::new(Kind::Html, &spec).map(Wanted::Content)
            }
            None => Err("winfer kept no copy of the page".into()),
        }
    } else {
        return None;
    };
    Some((wanted, options))
}

#[cfg(test)]
pub fn of_chat(item: &Item) -> Option<(Result<Wanted, String>, Options)> {
    of_chat_with(item, false)
}

/// Visual file types that `open_file` routes directly to desktop cards in bubble mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualFile {
    Image,
    Html,
    Svg,
    Markdown,
}

pub fn visual_file_kind(path: &str) -> Option<VisualFile> {
    let ext = std::path::Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => Some(VisualFile::Image),
        "html" | "htm" => Some(VisualFile::Html),
        "svg" => Some(VisualFile::Svg),
        "md" | "markdown" => Some(VisualFile::Markdown),
        _ => None,
    }
}

/// Builds a desktop card's [`Wanted`] from a local visual file; returns `None` for non-visual
/// files or oversized/unreadable documents so the caller falls back to the file viewer.
pub fn wanted_from_file(path: &str) -> Option<Result<Wanted, String>> {
    let kind = visual_file_kind(path)?;
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned());
    match kind {
        VisualFile::Image => Some(ImageSpec::parse(&json!({ "path": path })).map(Wanted::Image)),
        VisualFile::Html | VisualFile::Svg => {
            let meta = std::fs::metadata(path).ok()?;
            if !meta.is_file() || meta.len() as usize > winfer_backend::media::MAX_HTML {
                return None;
            }
            let text = std::fs::read_to_string(path).ok()?;
            let html = if kind == VisualFile::Svg {
                format!("<style>svg{{max-width:100%;max-height:100%}}</style><div style=\"width:100vw;height:100vh;display:flex;align-items:center;justify-content:center\">{text}</div>")
            } else {
                text
            };
            Some(Content::new(Kind::Html, &json!({ "html": html, "title": name })).map(Wanted::Content))
        }
        VisualFile::Markdown => {
            let meta = std::fs::metadata(path).ok()?;
            if !meta.is_file() || meta.len() as usize > MAX_TEXT * 4 {
                return None;
            }
            let text = std::fs::read_to_string(path).ok()?;
            if text.chars().count() > MAX_TEXT {
                return None;
            }
            Some(Content::new(Kind::Card, &json!({ "title": name, "text": text })).map(Wanted::Content))
        }
    }
}

/// A chart block's height, roughly: the card scrolls what doesn't fit.
fn block_height(b: &Block) -> f64 {
    use viz::Kind as K;
    let body = match &b.kind {
        K::Stats(items) => 76.0 * items.len().div_ceil(2) as f64,
        K::Bar { labels, series, horizontal: true, stacked, .. } => 24.0 + labels.len() as f64 * if *stacked { 26.0 } else { 8.0 + 18.0 * series.len() as f64 },
        K::Bar { .. } | K::Line { .. } => 240.0,
        K::Pie { slices, .. } => 200.0 + 20.0 * slices.len() as f64,
        K::Table { rows, .. } => 34.0 + 26.0 * rows.len() as f64,
        K::Progress(items) => 34.0 * items.len() as f64,
        K::Text(md) => 20.0 * lines(md, 60) as f64,
    };
    body + 46.0
}

fn lines(text: &str, per_line: usize) -> usize {
    text.lines().map(|l| l.chars().count().div_ceil(per_line).max(1)).sum()
}

/// Parses a CSS/HTML pixel length (plain number or `<n>px`), ignoring relative units (`%`, `vw`, …).
fn parse_px(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let num = if s.len() >= 2 && s[s.len() - 2..].eq_ignore_ascii_case("px") {
        s[..s.len() - 2].trim()
    } else {
        s
    };
    let v: f64 = num.parse().ok()?;
    (v.is_finite() && v > 0.0).then_some(v)
}

/// Returns the value of attribute `name` inside an opening tag slice (without `<`/`>`).
fn tag_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(name) {
        let at = from + rel;
        let prev_ok = at > 0 && lower.as_bytes()[at - 1].is_ascii_whitespace();
        let after = at + name.len();
        if prev_ok {
            let rest = &tag[after..];
            let trimmed = rest.trim_start();
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                let val = after_eq.trim_start();
                if let Some(q) = val.bytes().next().filter(|&b| b == b'"' || b == b'\'') {
                    if let Some(end) = val[1..].find(q as char) {
                        return Some(&val[1..1 + end]);
                    }
                } else {
                    let end = val.find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>').unwrap_or(val.len());
                    return Some(&val[..end]);
                }
            }
        }
        from = after;
    }
    None
}

/// Returns the value of CSS property `prop` from an inline `style` attribute value.
fn style_prop<'a>(style: &'a str, prop: &str) -> Option<&'a str> {
    style.split(';').find_map(|decl| {
        let (k, v) = decl.split_once(':')?;
        k.trim().eq_ignore_ascii_case(prop).then(|| v.trim())
    })
}

/// Parses an SVG `viewBox="minX minY width height"` into `(width, height)`.
fn parse_viewbox(raw: &str) -> Option<(f64, f64)> {
    let mut nums = raw.split(|c: char| c.is_ascii_whitespace() || c == ',').filter(|s| !s.is_empty()).filter_map(|s| s.parse::<f64>().ok());
    let (_x, _y, w, h) = (nums.next()?, nums.next()?, nums.next()?, nums.next()?);
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
}

fn dims_from_tag(tag: &str, is_svg: bool) -> (Option<f64>, Option<f64>) {
    let style = tag_attr(tag, "style");
    let mut w = tag_attr(tag, "width").and_then(parse_px).or_else(|| style.and_then(|s| style_prop(s, "width").or_else(|| style_prop(s, "max-width")).and_then(parse_px)));
    let mut h = tag_attr(tag, "height").and_then(parse_px).or_else(|| style.and_then(|s| style_prop(s, "height").and_then(parse_px)));
    if is_svg && (w.is_none() || h.is_none()) {
        if let Some((vw, vh)) = tag_attr(tag, "viewbox").and_then(parse_viewbox) {
            match (w, h) {
                (Some(ew), None) => h = Some(ew * vh / vw),
                (None, Some(eh)) => w = Some(eh * vw / vh),
                (None, None) => {
                    w = Some(vw);
                    h = Some(vh);
                }
                (Some(_), Some(_)) => {}
            }
        }
    }
    (w, h)
}

/// Finds the inner slice of the first `<name ...>` tag in `html` (case-insensitive).
fn find_first_tag<'a>(html: &'a str, name: &str) -> Option<&'a str> {
    let lower = html.to_ascii_lowercase();
    let needle = format!("<{name}");
    let mut from = 0;
    while let Some(rel) = lower[from..].find(&needle) {
        let at = from + rel;
        let next = lower.as_bytes().get(at + needle.len()).copied();
        if next.is_some_and(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace()) {
            let end = lower[at..].find('>')?;
            return Some(&html[at + 1..at + end]);
        }
        from = at + needle.len();
    }
    None
}

/// Finds the inner slice of the first visible content element in `html`'s body (skipping doctype,
/// comments, head/style/script/title blocks, and document wrapper tags).
fn first_body_tag(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let mut pos = find_first_tag(html, "body")
        .and_then(|t| {
            let off = t.as_ptr() as usize - html.as_ptr() as usize;
            Some(off + t.len() + 1)
        })
        .or_else(|| lower.find("</head>").map(|at| at + 7))
        .unwrap_or(0);
    while let Some(rel) = lower[pos..].find('<') {
        let start = pos + rel;
        if lower[start..].starts_with("<!--") {
            pos = lower[start + 4..].find("-->").map_or(html.len(), |e| start + 4 + e + 3);
            continue;
        }
        let Some(end_rel) = lower[start..].find('>') else { break };
        let inner = &html[start + 1..start + end_rel];
        pos = start + end_rel + 1;
        let trimmed = inner.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(['!', '/', '?']) {
            continue;
        }
        let tag_name = trimmed.split(|c: char| c.is_ascii_whitespace() || c == '/').next().unwrap_or("");
        if matches!(tag_name.to_ascii_lowercase().as_str(), "style" | "script" | "title" | "head") {
            let close = format!("</{}", tag_name.to_ascii_lowercase());
            if let Some(c) = lower[pos..].find(&close).and_then(|c| lower[pos + c..].find('>').map(|e| pos + c + e + 1)) {
                pos = c;
            }
            continue;
        }
        if matches!(tag_name.to_ascii_lowercase().as_str(), "html" | "body" | "meta" | "link") {
            continue;
        }
        return Some(inner);
    }
    None
}

/// Estimates an HTML/SVG snippet's natural pixel dimensions from its root content element, first
/// `<svg>` (`width`/`height`/`viewBox`), or `<body>` inline style, when no explicit tool size was
/// provided. Returns `(width, height)` with each axis `None` if no signal was found.
pub fn estimate_html_size(html: &str) -> (Option<f64>, Option<f64>) {
    let (mut w, mut h) = first_body_tag(html).map_or((None, None), |tag| {
        let name = tag.trim_start().split(|c: char| c.is_ascii_whitespace() || c == '/').next().unwrap_or("");
        dims_from_tag(tag, name.eq_ignore_ascii_case("svg"))
    });
    if w.is_none() || h.is_none() {
        if let Some(svg) = find_first_tag(html, "svg") {
            let (sw, sh) = dims_from_tag(svg, true);
            w = w.or(sw);
            h = h.or(sh);
        }
    }
    if w.is_none() || h.is_none() {
        if let Some(body) = find_first_tag(html, "body") {
            let (bw, bh) = dims_from_tag(body, false);
            w = w.or(bw);
            h = h.or(bh);
        }
    }
    (w, h)
}

/// A new card's size; `image`: an image card's pixels.
pub fn default_size(content: &Content, image: Option<(u32, u32)>) -> (f64, f64) {
    let padded = 2.0 * PADDING;
    match content.kind {
        Kind::Chart => {
            let body = Report::parse(&content.spec).map_or(0.0, |r| r.blocks.iter().map(block_height).sum::<f64>() + if r.title.is_some() { 60.0 } else { 0.0 });
            (460.0, (body + padded + 12.0).clamp(180.0, 640.0).round())
        }
        Kind::Card => {
            let briefing = card_briefing(&content.spec);
            let structured = briefing.tag.is_some() || !briefing.metrics.is_empty();
            let width = if structured { 400.0 } else { 340.0 };
            let chars_per_line = if structured { 50 } else { 44 };
            let mut height = padded + 24.0;
            if briefing.tag.is_some() {
                height += 22.0;
            }
            if briefing.title.is_some() {
                height += 28.0;
            }
            if !briefing.metrics.is_empty() {
                let rows = briefing.metrics.len().div_ceil(3);
                height += rows as f64 * 46.0 + 10.0;
            }
            if !briefing.text.is_empty() {
                height += 20.5 * lines(&briefing.text, chars_per_line) as f64;
            }
            (width, height.clamp(100.0, 560.0).round())
        }
        Kind::Text => {
            let body = text_of(&content.spec, "text").map_or(0, |t| lines(&t, 44));
            (340.0, (padded + 12.0 + 20.0 * body as f64).clamp(100.0, 520.0).round())
        }
        Kind::Image => {
            let (w, h) = image.map_or((480.0, 300.0), |(w, h)| crate::code::media::fit((w as f32, h as f32), (520.0, 420.0)));
            let caption = if text_of(&content.spec, "caption").is_some() { 28.0 } else { 0.0 };
            (f64::from(w).clamp(WIDTHS.0, WIDTHS.1).round(), (f64::from(h) + caption).max(HEIGHTS.0).round())
        }
        Kind::Html => {
            let est = content.spec["html"].as_str().map(estimate_html_size).unwrap_or((None, None));
            let w = content.spec["width"].as_f64().or(est.0).unwrap_or(520.0).clamp(WIDTHS.0, WIDTHS.1).round();
            let page = content.spec["height"].as_f64().or(est.1).unwrap_or(340.0);
            (w, page.clamp(180.0, HEIGHTS.1).round())
        }
        Kind::Web => {
            let w = content.spec["width"].as_f64().unwrap_or(900.0).clamp(WIDTHS.0, WIDTHS.1).round();
            let h = content.spec["height"].as_f64().unwrap_or(620.0).clamp(HEIGHTS.0, HEIGHTS.1).round();
            (w, h)
        }
    }
}

/// Normalizes a card title for automatic revision deduplication (trim, collapse spaces, lowercase).
pub fn normalize_title(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Computes the target `(width, height)` when replacing an existing card in place: honors explicit
/// `placing` dimensions, adapts when the card kind or spec-declared size changed or the previous
/// card used its default size, and otherwise preserves any custom user/tool size.
pub fn replaced_size(
    old_content: &Content,
    old_size: (f64, f64),
    old_image: Option<(u32, u32)>,
    new_content: &Content,
    new_default: (f64, f64),
    placing: &Placing,
) -> (f64, f64) {
    let old_default = default_size(old_content, old_image);
    let kind_changed = old_content.kind != new_content.kind;
    let spec_has_w = matches!(new_content.kind, Kind::Html | Kind::Web) && new_content.spec["width"].as_f64().is_some();
    let spec_has_h = matches!(new_content.kind, Kind::Html | Kind::Web) && new_content.spec["height"].as_f64().is_some();
    let w = placing.width.unwrap_or_else(|| if kind_changed || spec_has_w || (old_size.0 - old_default.0).abs() < 1.0 { new_default.0 } else { old_size.0 });
    let h = placing.height.unwrap_or_else(|| if kind_changed || spec_has_h || (old_size.1 - old_default.1).abs() < 1.0 { new_default.1 } else { old_size.1 });
    (w, h)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: u32,
    #[serde(flatten)]
    pub content: Content,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default)]
    pub click_through: bool,
    /// The screen it was put on, and where from the top left of that screen's usable area.
    pub screen: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Unix ms.
    #[serde(default)]
    pub created: u64,
    /// Seconds it stays once unpinned, and when that is over (unix ms; `None` while pinned).
    #[serde(default = "default_ttl")]
    pub ttl: u64,
    #[serde(skip)]
    pub expires: Option<u64>,
    /// Placed by the app, not asked for: its natural size (it's scaled down to fit with the others).
    /// Only these are tiled again when a card comes or goes; one the user moved, or that a call gave
    /// a position, a size, or fullscreen, is `None` and stays where it is.
    #[serde(default)]
    pub auto: Option<(f64, f64)>,
}

fn default_ttl() -> u64 {
    DEFAULT_TTL
}

/// What a card is about, if a call said so.
pub fn subject_of(content: &Content) -> Option<&str> {
    content.spec.get("subject")?.as_str().filter(|s| !s.is_empty())
}

impl Card {
    /// What the card is about, if a call said so.
    pub fn subject(&self) -> Option<&str> {
        subject_of(&self.content)
    }

    /// Housekeeping never closes it: pinned, fullscreen, or placed by hand (a position or size
    /// asked for, or moved by the user), i.e. not tiled by the app.
    pub fn protected(&self) -> bool {
        self.pinned || self.fullscreen || self.auto.is_none()
    }

    /// Where it is with the screens as they are: on its own, else (until that one is back) on the
    /// primary one; fullscreen cards cover `screen.frame`, normal cards stay within `screen.visible`.
    pub fn frame(&self, screens: &[Screen]) -> Option<Rect> {
        let screen = super::place::home_screen(screens, Some(&self.screen))?;
        if self.fullscreen {
            return Some(screen.frame);
        }
        let v = screen.visible;
        Some(Rect { x: v.x + self.x, y: v.y + self.y, w: self.w.min(v.w), h: self.h.min(v.h) }.within(v))
    }

    /// Put at `frame`: remembered for the screen that's on.
    pub fn put(&mut self, screens: &[Screen], frame: Rect) {
        let Some(screen) = screen_of(screens, frame) else { return };
        self.screen = screen.id.clone();
        if self.fullscreen {
            (self.x, self.y) = (0.0, 0.0);
            (self.w, self.h) = (screen.frame.w, screen.frame.h);
            return;
        }
        let frame = frame.within(screen.visible);
        (self.x, self.y) = (frame.x - screen.visible.x, frame.y - screen.visible.y);
        (self.w, self.h) = (frame.w, frame.h);
    }
}

/// The cards there are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Board {
    /// The highest id given out: ids aren't used twice, also after a restart.
    last: u32,
    pub cards: Vec<Card>,
}

impl Board {
    /// Adds a card (not yet placed), closing the oldest unpinned one when full. Its id.
    #[cfg(test)]
    pub fn add(&mut self, content: Content, pin: bool, ttl: u64, now: u64) -> Result<u32, String> {
        self.add_with_flags(content, pin, ttl, false, false, now)
    }

    /// Adds a card with explicit `fullscreen` and `click_through` flags.
    pub fn add_with_flags(&mut self, content: Content, pin: bool, ttl: u64, fullscreen: bool, click_through: bool, now: u64) -> Result<u32, String> {
        while self.cards.len() >= LIMIT {
            let oldest = self.cards.iter().enumerate().filter(|(_, c)| !c.pinned).min_by_key(|(_, c)| (c.created, c.id)).map(|(at, _)| at);
            let at = oldest.ok_or_else(|| format!("All {LIMIT} desktop cards are pinned: close one first (desktop_close)."))?;
            self.cards.remove(at);
        }
        self.last += 1;
        let expires = (!pin).then(|| now + ttl * 1000);
        self.cards.push(Card { id: self.last, content, pinned: pin, fullscreen, click_through, screen: String::new(), x: 0.0, y: 0.0, w: 0.0, h: 0.0, created: now, ttl, expires, auto: None });
        Ok(self.last)
    }

    /// Resolves which existing card (if any) a new `desktop_show` call should update in place:
    /// - explicit `replace: "<id>"` matches that exact card if still present;
    /// - explicit `replace: "latest"` matches the most recent unpinned card of the same `kind`;
    /// - otherwise, for unpinned `Html` or `Chart` cards, automatically matches the most recent
    ///   unpinned card of the same `kind` with the same normalized title (never clobbering
    ///   different kinds or pinned cards).
    pub fn find_replacement(&self, content: &Content, options: &Options) -> Option<u32> {
        match options.replace {
            Some(Replace::Id(id)) => self.get(id).map(|c| c.id),
            Some(Replace::Latest) => self
                .cards
                .iter()
                .filter(|c| !c.pinned && c.content.kind == content.kind)
                .max_by_key(|c| (c.created, c.id))
                .map(|c| c.id),
            None => {
                // One subject's cards (a person's portrait, timeline, briefing) are updated, not piled up.
                if let (false, Some(subject)) = (options.pin, subject_of(content)) {
                    return self
                        .cards
                        .iter()
                        .filter(|c| !c.pinned && c.content.kind == content.kind && subject_of(&c.content) == Some(subject))
                        .max_by_key(|c| (c.created, c.id))
                        .map(|c| c.id);
                }
                if options.pin || !matches!(content.kind, Kind::Html | Kind::Chart) {
                    return None;
                }
                let needle = normalize_title(&content.title());
                if needle.is_empty() {
                    return None;
                }
                self.cards
                    .iter()
                    .filter(|c| !c.pinned && c.content.kind == content.kind && normalize_title(&c.content.title()) == needle)
                    .max_by_key(|c| (c.created, c.id))
                    .map(|c| c.id)
            }
        }
    }

    /// Updates an existing card in place with revised content, preserving `pinned`, `ttl`,
    /// `fullscreen`, and `click_through` unless explicitly overridden, and resetting its TTL.
    pub fn replace_in_place(&mut self, id: u32, content: Content, options: &Options, now: u64) -> Option<&mut Card> {
        let card = self.get_mut(id)?;
        card.content = content;
        if let Some(pin) = options.pin_override {
            card.pinned = pin;
        }
        if let Some(ttl) = options.ttl_override {
            card.ttl = ttl;
        }
        if let Some(fs) = options.fullscreen_override {
            card.fullscreen = fs;
            if options.click_through_override.is_none() {
                card.click_through = fs;
            }
        }
        if let Some(ct) = options.click_through_override {
            card.click_through = ct;
        }
        card.created = now;
        card.expires = (!card.pinned).then(|| now + card.ttl * 1000);
        Some(card)
    }

    /// Lays the auto-placed cards (see [`Card::auto`]) out again, per screen, in the order they
    /// came: centred and balanced, beside the cards that are placed by hand and `avoid` (the
    /// focused window). Whether any card moved.
    pub fn retile(&mut self, screens: &[Screen], avoid: &[Rect]) -> bool {
        let mut moved = false;
        let mut done: Vec<&str> = Vec::new();
        let homes: Vec<String> = self.cards.iter().map(|c| super::place::home_screen(screens, Some(&c.screen)).map_or_else(String::new, |s| s.id.clone())).collect();
        for home in &homes {
            if home.is_empty() || done.contains(&home.as_str()) {
                continue;
            }
            done.push(home);
            let Some(screen) = screens.iter().find(|s| s.id == *home) else { continue };
            let on = |at: usize, c: &Card| homes[at] == *home && !c.fullscreen;
            let ids: Vec<usize> = self.cards.iter().enumerate().filter(|(i, c)| on(*i, c) && c.auto.is_some()).map(|(i, _)| i).collect();
            if ids.is_empty() {
                continue;
            }
            let mut fixed: Vec<Rect> = avoid.to_vec();
            fixed.extend(self.cards.iter().enumerate().filter(|(i, c)| on(*i, c) && c.auto.is_none()).filter_map(|(_, c)| c.frame(screens)));
            let sizes: Vec<(f64, f64)> = ids.iter().filter_map(|i| self.cards[*i].auto).collect();
            for (i, rect) in ids.into_iter().zip(super::place::tile(screen, &sizes, &fixed)) {
                let card = &mut self.cards[i];
                let before = (card.screen.clone(), card.x, card.y, card.w, card.h);
                card.put(screens, rect);
                moved |= before != (card.screen.clone(), card.x, card.y, card.w, card.h);
            }
        }
        moved
    }

    pub fn get(&self, id: u32) -> Option<&Card> {
        self.cards.iter().find(|c| c.id == id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Card> {
        self.cards.iter_mut().find(|c| c.id == id)
    }

    pub fn close(&mut self, id: u32) -> bool {
        let before = self.cards.len();
        self.cards.retain(|c| c.id != id);
        self.cards.len() < before
    }

    /// "Räum auf": closes all that aren't pinned; how many.
    pub fn close_unpinned(&mut self) -> usize {
        let before = self.cards.len();
        self.cards.retain(|c| c.pinned);
        before - self.cards.len()
    }

    /// Pinned cards stay; an unpinned one gets its time anew.
    pub fn pin(&mut self, id: u32, pinned: bool, now: u64) {
        if let Some(c) = self.get_mut(id) {
            c.pinned = pinned;
            c.expires = (!pinned).then(|| now + c.ttl * 1000);
        }
    }

    /// Closes the cards whose time is over, but not the ones in the user's hands (`held`);
    /// whether any went.
    pub fn expire(&mut self, now: u64, held: &[u32]) -> bool {
        let before = self.cards.len();
        self.cards.retain(|c| held.contains(&c.id) || c.expires.is_none_or(|t| t > now));
        self.cards.len() < before
    }

    /// The cards a new auto-placed card should make room for, oldest first: when the screen
    /// already holds [`MAX_AUTO`] auto-placed cards, the oldest ones (not of the new card's
    /// `subject`, not just shown) go so it ends with at most [`MAX_AUTO`]. Never a pinned,
    /// fullscreen or hand-placed card.
    pub fn room_for(&self, subject: Option<&str>, now: u64) -> Vec<u32> {
        let autos = self.cards.iter().filter(|c| !c.protected()).count();
        let over = (autos + 1).saturating_sub(MAX_AUTO);
        if over == 0 {
            return Vec::new();
        }
        let mut old: Vec<&Card> = self
            .cards
            .iter()
            .filter(|c| !c.protected() && now.saturating_sub(c.created) >= SAFETY_MIN_AGE_MS && !(subject.is_some() && subject_of(&c.content) == subject))
            .collect();
        old.sort_by_key(|c| (c.created, c.id));
        old.into_iter().take(over).map(|c| c.id).collect()
    }

    /// Auto-placed cards that have been up at least [`STALE_MIN_AGE_MS`] (ones just shown stay):
    /// what `desktop_close` with `stale` clears. Never pinned, fullscreen or hand-placed ones.
    pub fn stale(&self, now: u64) -> Vec<u32> {
        self.cards.iter().filter(|c| !c.protected() && now.saturating_sub(c.created) >= STALE_MIN_AGE_MS).map(|c| c.id).collect()
    }

    /// The unprotected cards that are about something else than `subject`: a new topic's
    /// graphics make the old topic's obsolete (cards without a subject are left to `stale`).
    pub fn unrelated(&self, subject: &str) -> Vec<u32> {
        self.cards.iter().filter(|c| !c.protected() && subject_of(&c.content).is_some_and(|s| s != subject)).map(|c| c.id).collect()
    }

    /// Closes these cards (`protected` ones too only when `force`); the ids that closed and the
    /// protected ones that were kept.
    pub fn close_many(&mut self, ids: &[u32], force: bool) -> (Vec<u32>, Vec<u32>) {
        let (mut closed, mut kept) = (Vec::new(), Vec::new());
        for &id in ids {
            match self.get(id) {
                Some(c) if c.protected() && !force => kept.push(id),
                Some(_) => {
                    self.close(id);
                    closed.push(id);
                }
                None => {}
            }
        }
        (closed, kept)
    }

    /// What's kept across restarts: the pinned cards.
    pub fn saved(&self) -> Value {
        json!({ "last": self.last, "cards": self.cards.iter().filter(|c| c.pinned).collect::<Vec<_>>() })
    }

    /// From [`Self::saved`]; a card that doesn't read (or no longer passes its check) is left out.
    pub fn load(saved: &Value) -> Self {
        let cards: Vec<Card> = saved["cards"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| serde_json::from_value::<Card>(v.clone()).ok())
            .filter(|c| c.pinned && Content::new(c.content.kind, &c.content.spec).is_ok())
            .take(LIMIT)
            .collect();
        let last = saved["last"].as_u64().unwrap_or(0) as u32;
        let last = cards.iter().map(|c| c.id).fold(last, u32::max);
        Self { last, cards }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn html_cards_load_by_path() {
        let file = std::env::temp_dir().join(format!("winfer-card-{}.html", std::process::id()));
        std::fs::write(&file, "<svg>disk</svg>").unwrap();
        let path = file.display().to_string();
        let (Wanted::Content(c), _) = parse_show(&json!({ "kind": "html", "spec": { "path": path, "width": 640 } })).unwrap() else { panic!("not a page") };
        assert_eq!((c.spec["html"].as_str(), c.spec["width"].as_f64()), (Some("<svg>disk</svg>"), Some(640.0)));
        assert!(parse_show(&json!({ "kind": "html", "spec": { "path": path, "html": "x" } })).is_err());
        let _ = std::fs::remove_file(&file);
        assert!(parse_show(&json!({ "kind": "html", "spec": { "path": path } })).unwrap_err().contains("can't read"));
    }

    #[test]
    fn diagram_call_compiles_to_sized_html_card_with_options() {
        let (wanted, options) = parse_diagram(&json!({ "kind": "timeline", "title": "T", "spec": { "events": [{ "title": "a" }, { "title": "b" }] }, "replace": "latest", "pin": true, "position": "right" })).unwrap();
        let Wanted::Content(c) = wanted else { panic!("content") };
        assert_eq!(c.kind, Kind::Html);
        assert!(c.spec["html"].as_str().unwrap().contains("<svg"));
        assert!(c.spec["width"].as_f64().unwrap() > 300.0 && c.spec["height"].as_f64().unwrap() > 100.0);
        assert_eq!(options.replace, Some(Replace::Latest));
        assert_eq!(options.pin_override, Some(true));
        let (w, _) = parse_diagram(&json!({ "kind": "mermaid", "mermaid": "flowchart LR\nA-->B" })).unwrap();
        assert!(matches!(w, Wanted::Content(_)));
        let (w, _) = parse_diagram(&json!({ "kind": "sequence", "mermaid": "sequenceDiagram\nA->>B: x", "spec": {} })).unwrap();
        assert!(matches!(w, Wanted::Content(_)));
        assert!(parse_diagram(&json!({ "kind": "pie", "spec": {} })).is_err());
        assert!(parse_diagram(&json!({ "kind": "mindmap" })).is_err());
    }

    use super::*;

    fn text(t: &str) -> Content {
        Content::new(Kind::Text, &json!(t)).unwrap()
    }

    fn chart() -> Value {
        json!({ "title": "Build", "blocks": [{ "type": "bar", "labels": ["a", "b"], "series": [{ "name": "s", "values": [1, 2] }] }] })
    }

    fn screens() -> Vec<Screen> {
        let screen = |id: &str, x: f64, primary| {
            let r = Rect { x, y: 0.0, w: 1000.0, h: 800.0 };
            Screen { id: id.into(), frame: r, visible: r, primary, scale: 1.0 }
        };
        vec![screen("a", 0.0, true), screen("b", 1000.0, false)]
    }

    /// Adds an auto-placed card of `size` on screen "a" and tiles, as the app does.
    fn add_auto(board: &mut Board, size: (f64, f64), screens: &[Screen]) -> u32 {
        let id = board.add(text(&format!("card {}", board.cards.len())), false, 60, 0).unwrap();
        let card = board.get_mut(id).unwrap();
        card.auto = Some(size);
        card.put(screens, super::super::place::anchored(&screens[0], size, Anchor { x: 0, y: 0 }));
        board.retile(screens, &[]);
        id
    }

    #[test]
    fn auto_cards_are_tiled_again_when_one_comes_or_goes_but_placed_ones_stay() {
        let s = screens();
        let mut board = Board::default();
        let a = add_auto(&mut board, (300.0, 300.0), &s);
        let f = board.get(a).unwrap().frame(&s).unwrap();
        assert_eq!((f.x, f.y), (350.0, 250.0), "alone: in the middle");
        let b = add_auto(&mut board, (300.0, 300.0), &s);
        let (fa, fb) = (board.get(a).unwrap().frame(&s).unwrap(), board.get(b).unwrap().frame(&s).unwrap());
        assert!(fa.right() < fb.x && fa.y == fb.y, "a pair: {fa:?} {fb:?}");
        // The user drags one: it stays, the other takes its own place beside it.
        let c = add_auto(&mut board, (300.0, 300.0), &s);
        board.get_mut(b).unwrap().auto = None;
        board.get_mut(b).unwrap().put(&s, Rect { x: 20.0, y: 20.0, w: 300.0, h: 300.0 });
        let moved_b = board.get(b).unwrap().frame(&s).unwrap();
        board.retile(&s, &[]);
        assert_eq!(board.get(b).unwrap().frame(&s).unwrap(), moved_b);
        let (fa, fc) = (board.get(a).unwrap().frame(&s).unwrap(), board.get(c).unwrap().frame(&s).unwrap());
        assert!(![fa, fc].iter().any(|r| r.x < moved_b.right() && moved_b.x < r.right() && r.y < moved_b.bottom() && moved_b.y < r.bottom()), "{fa:?} {fc:?} over {moved_b:?}");
        // A card that closes leaves the rest centred again.
        board.close(c);
        board.close(b);
        board.retile(&s, &[]);
        assert_eq!(board.get(a).unwrap().frame(&s).unwrap().x, 350.0);
        // Fullscreen cards never take part.
        let full = board.add(text("full"), false, 60, 0).unwrap();
        board.get_mut(full).unwrap().fullscreen = true;
        board.get_mut(full).unwrap().auto = Some((10.0, 10.0));
        board.retile(&s, &[]);
        assert_eq!(board.get(full).unwrap().frame(&s).unwrap(), s[0].frame);
    }

    #[test]
    fn a_replaced_card_keeps_its_slot_and_screens_tile_apart() {
        let s = screens();
        let mut board = Board::default();
        let a = add_auto(&mut board, (300.0, 300.0), &s);
        let b = add_auto(&mut board, (300.0, 300.0), &s);
        let before = board.get(a).unwrap().frame(&s).unwrap();
        let content = text("revised");
        board.replace_in_place(a, content, &Options::default(), 5).unwrap();
        board.get_mut(a).unwrap().auto = Some((300.0, 300.0));
        board.retile(&s, &[]);
        let after = board.get(a).unwrap().frame(&s).unwrap();
        assert!(after.x < board.get(b).unwrap().frame(&s).unwrap().x, "still the first slot");
        assert_eq!(after.h, before.h);
        // A card put on screen b tiles there on its own.
        let c = add_auto(&mut board, (300.0, 300.0), &s);
        board.get_mut(c).unwrap().put(&s, Rect { x: 1100.0, y: 100.0, w: 300.0, h: 300.0 });
        board.retile(&s, &[]);
        let fc = board.get(c).unwrap().frame(&s).unwrap();
        assert_eq!((fc.x, fc.y), (1350.0, 250.0), "alone on b: in its middle");
        assert!(!board.retile(&s, &[]), "nothing left to move");
    }

    #[test]
    fn every_kind_checks_its_spec() {
        assert_eq!(Content::new(Kind::Chart, &chart()).unwrap().title(), "Build");
        assert_eq!(Content::new(Kind::Chart, &json!(chart().to_string())).unwrap().spec, chart());
        assert!(Content::new(Kind::Chart, &json!({ "blocks": [] })).is_err());
        assert_eq!(Content::new(Kind::Html, &json!("<b>x</b>")).unwrap().spec["html"], "<b>x</b>");
        assert!(Content::new(Kind::Html, &json!({ "html": " " })).is_err());
        assert_eq!(Content::new(Kind::Card, &json!({ "title": "T", "markdown": "**b**" })).unwrap().spec, json!({ "title": "T", "text": "**b**" }));
        assert_eq!(text("first\nsecond").title(), "first");
        assert!(Content::new(Kind::Text, &json!({})).is_err());
        assert!(Content::new(Kind::Text, &json!("x".repeat(MAX_TEXT + 1))).is_err());
        assert!(Content::new(Kind::Image, &json!({ "path": "a.png" })).is_err(), "not copied yet");
    }

    #[test]
    fn a_show_call_is_parsed_with_its_options() {
        let (wanted, o) = parse_show(&json!({ "kind": "text", "spec": { "text": "hi" } })).unwrap();
        assert_eq!(wanted, Wanted::Content(text("hi")));
        assert_eq!(o, Options::default());
        let (wanted, o) = parse_show(&json!({ "kind": "image", "spec": "shot.png", "position": "top-right", "screen": "2", "size": { "w": 9000, "height": "300" }, "pin": true, "ttl": 1 })).unwrap();
        assert!(matches!(wanted, Wanted::Image(i) if i.shown() == "shot.png"));
        assert_eq!(o.placing, Placing { spot: Some(Spot::Anchor(Anchor { x: 1, y: -1 })), screen: Some(ScreenRef::Number(2)), width: Some(9000.0), height: Some(300.0) });
        let full = parse_placing(&json!({ "size": "full", "position": "center" })).unwrap();
        assert_eq!((full.width, full.height), (Some(WIDTHS.1), Some(HEIGHTS.1)));
        assert_eq!((o.pin, o.ttl), (true, TTL_RANGE.0));
        for bad in [json!({}), json!({ "kind": "movie", "spec": "x" }), json!({ "kind": "text" }), json!({ "kind": "text", "spec": "x", "ttl": -3 }), json!({ "kind": "text", "spec": "x", "position": "middle-ish" }), json!({ "kind": "text", "spec": "x", "size": "big" })] {
            assert!(parse_show(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn fullscreen_and_click_through_defaults_and_overrides() {
        // Normal card: both default to false.
        let (_, normal) = parse_show(&json!({ "kind": "html", "spec": "<canvas></canvas>" })).unwrap();
        assert!(!normal.fullscreen && !normal.click_through);
        // Normal card with explicit click_through: true and large custom width/height.
        let (_, floating) = parse_show(&json!({ "kind": "html", "spec": "<canvas></canvas>", "width": 1600, "height": "950px", "click_through": true })).unwrap();
        assert!(!floating.fullscreen && floating.click_through);
        assert_eq!((floating.placing.width, floating.placing.height), (Some(1600.0), Some(950.0)));
        // Fullscreen defaults click_through to true.
        let (_, fs_default) = parse_show(&json!({ "kind": "html", "spec": "<canvas></canvas>", "fullscreen": true })).unwrap();
        assert!(fs_default.fullscreen && fs_default.click_through);
        // Explicit click_through: false overrides fullscreen's default for interactive fullscreen graphics.
        let (_, fs_interactive) = parse_show(&json!({ "kind": "html", "spec": "<canvas></canvas>", "fullscreen": true, "click_through": false })).unwrap();
        assert!(fs_interactive.fullscreen && !fs_interactive.click_through);
        // show_html with target: "desktop" honors fullscreen, click_through, width, height.
        let chat_fs = tool("fs", "winfer · show_html", json!({ "html": "<canvas></canvas>", "target": "desktop", "fullscreen": true }), "", Some(true), 1);
        let (wanted, opts) = of_chat(&chat_fs).unwrap();
        assert!(matches!(wanted, Ok(Wanted::Content(Content { kind: Kind::Html, .. }))));
        assert!(opts.fullscreen && opts.click_through);
        let chat_inter = tool("fs2", "winfer · show_html", json!({ "html": "<canvas></canvas>", "target": "desktop", "fullscreen": true, "click_through": false }), "", Some(true), 2);
        let (_, opts) = of_chat(&chat_inter).unwrap();
        assert!(opts.fullscreen && !opts.click_through);
        // Large HTML spec dimensions are not clamped to a small card size.
        let big_html = Content::new(Kind::Html, &json!({ "html": "<canvas></canvas>", "width": 1400, "height": 1100 })).unwrap();
        let (w, h) = default_size(&big_html, None);
        assert_eq!(w, 1400.0);
        assert!(h >= 1100.0, "expected >= 1100, got {h}");
    }

    #[test]
    fn fullscreen_card_covers_target_screen_frame_without_clamping() {
        let screens = vec![
            Screen {
                id: "primary".into(),
                frame: Rect { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 },
                visible: Rect { x: 0.0, y: 25.0, w: 1440.0, h: 830.0 },
                primary: true,
                scale: 2.0,
            },
            Screen {
                id: "ext".into(),
                frame: Rect { x: 1440.0, y: 0.0, w: 2560.0, h: 1440.0 },
                visible: Rect { x: 1440.0, y: 25.0, w: 2560.0, h: 1380.0 },
                primary: false,
                scale: 2.0,
            },
        ];
        let mut board = Board::default();
        let html = Content::new(Kind::Html, &json!("<canvas></canvas>")).unwrap();
        let id = board.add_with_flags(html, true, DEFAULT_TTL, true, true, 100).unwrap();
        board.get_mut(id).unwrap().put(&screens, screens[1].frame);
        // Covers the entire target screen.frame (including menu bar / dock area), not screen.visible.
        assert_eq!(board.get(id).unwrap().frame(&screens), Some(screens[1].frame));
        // Saved and reloaded pinned fullscreen cards retain fullscreen and click_through.
        let restored = Board::load(&serde_json::from_str(&board.saved().to_string()).unwrap());
        let card = restored.get(id).unwrap();
        assert!(card.fullscreen && card.click_through);
        assert_eq!(card.frame(&screens), Some(screens[1].frame));
        // Unpinned fullscreen cards are cleanly dismissed by close_unpinned.
        let mut b2 = Board::default();
        let u = b2.add_with_flags(Content::new(Kind::Html, &json!("<svg/>")).unwrap(), false, DEFAULT_TTL, true, true, 1).unwrap();
        assert_eq!(b2.close_unpinned(), 1);
        assert!(b2.get(u).is_none());
    }

    #[test]
    fn positions_and_screens_come_in_several_shapes() {
        let at = Some(Spot::At(Point { x: 10.0, y: 20.0 }));
        for p in [json!("10, 20"), json!({ "x": 10, "y": "20" }), json!(r#"{"x":10,"y":20}"#)] {
            assert_eq!(parse_placing(&json!({ "position": p })).unwrap().spot, at, "{p}");
        }
        assert_eq!(parse_placing(&json!({ "screen": "primary", "position": "" })).unwrap(), Placing { screen: Some(ScreenRef::Primary), ..Default::default() });
        let s = screens();
        assert_eq!(screen(&s, &ScreenRef::Number(2)).unwrap().id, "b");
        assert_eq!(screen(&s, &ScreenRef::Primary).unwrap().id, "a");
        assert_eq!(screen(&s, &ScreenRef::Id("b".into())).unwrap().id, "b");
        assert!(screen(&s, &ScreenRef::Number(0)).is_err() && screen(&s, &ScreenRef::Number(3)).is_err());
    }

    #[test]
    fn close_and_move_say_what_they_mean() {
        assert_eq!(parse_close(&json!({ "id": "c3" })), Ok(Close::One(3)));
        assert_eq!(parse_close(&json!({ "all_unpinned": true })), Ok(Close::Unpinned));
        for bad in [json!({}), json!({ "id": "c1", "all_unpinned": true }), json!({ "id": "x", "all_unpinned": true })] {
            assert!(parse_close(&bad).is_err(), "{bad}");
        }
        assert_eq!(parse_move(&json!({ "id": 2, "screen": 2 })).unwrap().0, 2);
        assert!(parse_move(&json!({ "id": 2 })).is_err() && parse_move(&json!({ "screen": 2 })).is_err());
    }

    #[test]
    fn the_oldest_unpinned_card_makes_room() {
        let mut b = Board::default();
        b.add(text("pinned"), true, 60, 0).unwrap();
        for n in 1..LIMIT as u64 {
            b.add(text("x"), false, 60, n).unwrap();
        }
        let id = b.add(text("new"), false, 60, 100).unwrap();
        assert_eq!((b.cards.len(), id), (LIMIT, LIMIT as u32 + 1));
        assert!(b.get(1).is_some() && b.get(2).is_none(), "the pinned one is older, but stays");
        for c in b.cards.clone() {
            b.pin(c.id, true, 100);
        }
        assert!(b.add(text("no room"), false, 60, 101).is_err());
        assert_eq!(b.cards.len(), LIMIT);
    }

    #[test]
    fn unpinned_cards_expire_unless_held() {
        let mut b = Board::default();
        let (a, p, h) = (b.add(text("a"), false, 10, 0).unwrap(), b.add(text("p"), true, 10, 0).unwrap(), b.add(text("h"), false, 10, 0).unwrap());
        assert!(!b.expire(9_999, &[]));
        assert!(b.expire(10_000, &[h]));
        assert!(b.get(a).is_none() && b.get(p).is_some() && b.get(h).is_some());
        // Unpinning starts the time anew.
        b.pin(p, false, 50_000);
        assert!(b.expire(55_000, &[]) && b.get(p).is_some() && b.get(h).is_none());
        assert!(b.expire(60_000, &[]) && b.cards.is_empty());
    }

    #[test]
    fn tidying_up_and_closing_one() {
        let mut b = Board::default();
        let a = b.add(text("a"), false, 60, 0).unwrap();
        b.add(text("b"), true, 60, 0).unwrap();
        b.add(text("c"), false, 60, 0).unwrap();
        assert!(b.close(a) && !b.close(a));
        assert_eq!((b.close_unpinned(), b.cards.len()), (1, 1));
    }

    /// An auto-placed card created at `at` (ms), about `subject`.
    fn auto_at(board: &mut Board, at: u64, subject: Option<&str>, s: &[Screen]) -> u32 {
        let mut spec = json!({ "text": format!("card {at} {subject:?}") });
        if let Some(sub) = subject {
            spec["subject"] = json!(sub);
        }
        let id = board.add(Content::new(Kind::Text, &spec).unwrap(), false, 600, at).unwrap();
        let card = board.get_mut(id).unwrap();
        card.auto = Some((300.0, 200.0));
        card.put(s, super::super::place::anchored(&s[0], (300.0, 200.0), Anchor { x: 0, y: 0 }));
        id
    }

    #[test]
    fn closing_takes_one_several_stale_or_all_unpinned() {
        assert_eq!(parse_close(&json!({ "ids": ["c1", 2, "3"] })), Ok(Close::Many { ids: vec![1, 2, 3], force: false }));
        assert_eq!(parse_close(&json!({ "ids": "c4", "force": true })), Ok(Close::Many { ids: vec![4], force: true }));
        assert_eq!(parse_close(&json!({ "stale": true })), Ok(Close::Stale));
        assert_eq!(parse_close(&json!({ "clear_stale": true })), Ok(Close::Stale));
        for bad in [json!({ "ids": [] }), json!({ "ids": ["x"] }), json!({ "ids": ["c1"], "id": "c2" }), json!({ "stale": true, "all_unpinned": true }), json!({ "stale": true, "id": "c1" })] {
            assert!(parse_close(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn housekeeping_never_touches_pinned_fullscreen_or_hand_placed_cards() {
        let s = screens();
        let mut b = Board::default();
        let auto = auto_at(&mut b, 0, None, &s);
        let pinned = auto_at(&mut b, 0, None, &s);
        b.pin(pinned, true, 0);
        let placed = auto_at(&mut b, 0, None, &s);
        b.get_mut(placed).unwrap().auto = None;
        let full = auto_at(&mut b, 0, None, &s);
        b.get_mut(full).unwrap().fullscreen = true;
        let now = STALE_MIN_AGE_MS * 3;
        assert_eq!(b.stale(now), vec![auto]);
        assert_eq!(b.unrelated("x"), Vec::<u32>::new());
        assert_eq!(b.close_many(&[auto, pinned, placed, full, 99], false), (vec![auto], vec![pinned, placed, full]));
        // Forced (the user asked for exactly these): all go.
        assert_eq!(b.close_many(&[pinned, placed, full], true), (vec![pinned, placed, full], vec![]));
        assert!(b.cards.is_empty());
    }

    #[test]
    fn only_old_enough_auto_cards_are_stale() {
        let s = screens();
        let mut b = Board::default();
        let old = auto_at(&mut b, 0, None, &s);
        let fresh = auto_at(&mut b, 100_000, None, &s);
        assert_eq!(b.stale(100_000 + 5_000), vec![old]);
        assert_eq!(b.stale(100_000 + STALE_MIN_AGE_MS), vec![old, fresh]);
    }

    #[test]
    fn a_new_topic_closes_the_old_topics_cards_but_not_its_own() {
        let s = screens();
        let mut b = Board::default();
        let einstein = auto_at(&mut b, 0, Some("albert einstein"), &s);
        let curie = auto_at(&mut b, 1, Some("marie curie"), &s);
        let loose = auto_at(&mut b, 2, None, &s);
        assert_eq!(b.unrelated("marie curie"), vec![einstein]);
        assert_eq!(b.unrelated("albert einstein"), vec![curie]);
        assert!(!b.unrelated("x").contains(&loose));
    }

    #[test]
    fn a_full_screen_makes_room_with_the_oldest_cards_but_keeps_the_group_together() {
        let s = screens();
        let mut b = Board::default();
        let now = 10 * SAFETY_MIN_AGE_MS;
        // Below the limit nothing goes.
        for at in 0..MAX_AUTO as u64 - 1 {
            auto_at(&mut b, at, None, &s);
        }
        assert!(b.room_for(None, now).is_empty());
        let fourth = auto_at(&mut b, 3, None, &s);
        // Four are up: a fifth needs one place: the oldest.
        assert_eq!(b.room_for(None, now), vec![b.cards[0].id]);
        // A pinned card is not counted against the room, and never closed.
        b.pin(b.cards[0].id, true, 0);
        assert!(b.room_for(None, now).len() <= 1);
        assert!(!b.room_for(None, now).contains(&b.cards[0].id));
        // Cards of the new card's own subject stay: they are the same group.
        let mut g = Board::default();
        let ids: Vec<u32> = (0..MAX_AUTO as u64).map(|i| auto_at(&mut g, i, Some("marie curie"), &s)).collect();
        assert!(g.room_for(Some("marie curie"), now).is_empty());
        assert_eq!(g.room_for(Some("albert einstein"), now), vec![ids[0]]);
        // Just-shown cards are never closed to make room.
        assert!(g.room_for(Some("albert einstein"), 5_000).is_empty());
        let _ = fourth;
    }

    #[test]
    fn cards_of_one_subject_are_replaced_in_place_not_piled_up() {
        let s = screens();
        let mut b = Board::default();
        let spec = |sub: &str, text: &str| Content::new(Kind::Card, &json!({ "title": sub, "text": text, "subject": sub })).unwrap();
        let first = auto_at(&mut b, 0, None, &s);
        let id = b.add(spec("Marie Curie", "v1"), false, 60, 0).unwrap();
        let same = spec("marie  curie", "v2");
        assert_eq!(same.spec["subject"], "marie curie");
        assert_eq!(b.find_replacement(&same, &Options::default()), Some(id));
        // Another person, another kind, or a pinned request: no replacement.
        assert_eq!(b.find_replacement(&spec("Albert Einstein", "v1"), &Options::default()), None);
        assert_eq!(b.find_replacement(&Content::new(Kind::Image, &json!({ "file": "/x.png", "subject": "marie curie" })).unwrap(), &Options::default()), None);
        assert_eq!(b.find_replacement(&same, &Options { pin: true, ..Options::default() }), None);
        assert_ne!(first, id);
    }

    #[test]
    fn pinned_cards_come_back_where_they_were() {
        let s = screens();
        let mut b = Board::default();
        let pinned = b.add(Content::new(Kind::Chart, &chart()).unwrap(), true, 60, 5).unwrap();
        let place = Rect { x: 1300.0, y: 200.0, w: 400.0, h: 300.0 };
        b.get_mut(pinned).unwrap().put(&s, place);
        let gone = b.add(text("unpinned"), false, 60, 6).unwrap();
        let back = Board::load(&serde_json::from_str(&b.saved().to_string()).unwrap());
        assert_eq!(back.cards, [b.get(pinned).unwrap().clone()]);
        assert_eq!(back.cards[0].frame(&s), Some(place));
        // Without its screen: on the other one, and back once it returns.
        assert_eq!(back.cards[0].frame(&s[..1]), Some(Rect { x: 300.0, ..place }));
        assert_eq!(back.cards[0].screen, "b");
        let mut back = back;
        assert!(back.add(text("next"), false, 60, 7).unwrap() > gone, "ids aren't reused");
    }

    #[test]
    fn a_damaged_file_loses_only_what_is_damaged() {
        assert_eq!(Board::load(&Value::Null), Board::default());
        let good = json!({ "id": 4, "kind": "text", "spec": { "text": "x" }, "pinned": true, "screen": "a", "x": 1, "y": 2, "w": 300, "h": 200 });
        let mut bad = good.clone();
        bad["kind"] = json!("chart");
        let b = Board::load(&json!({ "cards": [good, bad, { "id": 9 }] }));
        assert_eq!((b.cards.len(), b.cards[0].ttl, b.last), (1, DEFAULT_TTL, 4));
    }

    fn tool(key: &str, name: &str, input: Value, output: &str, ok: Option<bool>, started: u64) -> Item {
        Item::Tool { key: key.into(), name: name.into(), title: String::new(), input, output: output.into(), ok, diff: None, started, ended: ok.map(|_| started) }
    }

    #[test]
    fn only_new_successful_calls_for_the_desktop_become_cards() {
        let mut desktop = chart();
        desktop["target"] = json!("desktop");
        let items = [
            tool("old", "winfer · visualize", desktop.clone(), "", Some(true), 0),
            tool("chat", "winfer · visualize", chart(), "", Some(true), 20),
            tool("failed", "winfer · visualize", desktop.clone(), "", Some(false), 20),
            tool("running", "winfer · visualize", desktop.clone(), "", None, 20),
            tool("other", "Bash", json!({ "target": "desktop" }), "", Some(true), 20),
            tool("new", "mcp__winfer__visualize", json!({ "arguments": desktop }), "", Some(true), 20),
        ];
        let found: Vec<_> = chat_calls(&items, 10, false).collect();
        assert_eq!(found.iter().map(|(k, _)| k.0.as_str()).collect::<Vec<_>>(), ["new"]);
        let (wanted, _) = of_chat(found[0].1).unwrap();
        assert!(matches!(wanted, Ok(Wanted::Content(Content { kind: Kind::Chart, .. }))));
    }

    #[test]
    fn web_cards_validate_urls_titles_and_sizes() {
        let (wanted, _) = parse_show(&json!({ "kind": "web", "spec": { "url": "https://fast.com" } })).unwrap();
        let Wanted::Content(c) = wanted else { panic!("expected content") };
        assert_eq!((c.kind, c.spec["url"].as_str(), c.title().as_str()), (Kind::Web, Some("https://fast.com"), "fast.com"));
        assert_eq!(default_size(&c, None), (900.0, 620.0));
        // Top-level url shortcut and plain string spec work too, plus custom title/size.
        let (Wanted::Content(short), _) = parse_show(&json!({ "kind": "web", "url": "HTTPS://Example.com/speed", "title": "Speed" })).unwrap() else { panic!() };
        assert_eq!((short.spec["url"].as_str(), short.title().as_str()), (Some("https://Example.com/speed"), "Speed"));
        let (Wanted::Content(sized), _) = parse_show(&json!({ "kind": "web", "spec": { "url": "http://localhost:3000/app", "width": 1200, "height": 800 } })).unwrap() else { panic!() };
        assert_eq!((sized.title().as_str(), default_size(&sized, None)), ("localhost", (1200.0, 800.0)));
        // Reject non-http(s), empty, whitespace, and hostless URLs.
        for bad in ["", "fast.com", "file:///etc/passwd", "javascript:alert(1)", "data:text/html,<b>x</b>", "ftp://example.com", "https://", "https://fast.com/a b"] {
            assert!(validate_web_url(bad).is_err(), "{bad}");
            assert!(parse_show(&json!({ "kind": "web", "spec": { "url": bad } })).is_err(), "{bad}");
        }
    }

    #[test]
    fn bubble_mode_routes_visuals_and_visual_files_to_desktop() {
        // Only routes when desktop is supported, bubble mode is active, and main window is hidden or unfocused.
        assert!(!bubble_routes_to_desktop(false, true, true, false));
        assert!(!bubble_routes_to_desktop(true, false, true, false));
        assert!(!bubble_routes_to_desktop(true, true, false, true));
        assert!(bubble_routes_to_desktop(true, true, true, false));
        assert!(bubble_routes_to_desktop(true, true, false, false));
        assert!(bubble_routes_to_desktop(true, true, true, true));

        // Without target: "desktop", visuals route to desktop in bubble mode (default_to_desktop = true)
        // and stay in chat when main UI is focused (default_to_desktop = false); explicit target: "chat" opts out.
        let items = [
            tool("viz", "winfer · visualize", chart(), "", Some(true), 10),
            tool("html", "winfer · show_html", json!({ "html": "<canvas/>" }), "", Some(true), 11),
            tool("img", "winfer · show_image", json!({ "path": "a.png" }), "Shown.\nStored at: /data/a.png", Some(true), 12),
            tool("chat_only", "winfer · show_html", json!({ "html": "<p>x</p>", "target": "chat" }), "", Some(true), 13),
        ];
        assert!(chat_calls(&items, 1, false).next().is_none());
        let bubble_keys: Vec<_> = chat_calls(&items, 1, true).map(|((k, _), _)| k).collect();
        assert_eq!(bubble_keys, ["viz", "html", "img"]);
        assert!(matches!(of_chat_with(&items[0], true), Some((Ok(Wanted::Content(Content { kind: Kind::Chart, .. })), _))));
        assert!(matches!(of_chat_with(&items[1], true), Some((Ok(Wanted::Content(Content { kind: Kind::Html, .. })), _))));
        assert!(matches!(of_chat_with(&items[2], true), Some((Ok(Wanted::Content(Content { kind: Kind::Image, .. })), _))));
        assert!(of_chat_with(&items[3], true).is_none());

        // Visual files (images, HTML, SVG, markdown) convert to desktop cards; code files fall back (None).
        let dir = std::env::temp_dir().join(format!("winfer-cards-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("shot.png");
        let html = dir.join("demo.html");
        let svg = dir.join("logo.svg");
        let md = dir.join("notes.md");
        let rs = dir.join("main.rs");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(&html, "<h1>Hi</h1>").unwrap();
        std::fs::write(&svg, "<svg viewBox='0 0 10 10'></svg>").unwrap();
        std::fs::write(&md, "# Notes\n\nHello").unwrap();
        std::fs::write(&rs, "fn main() {}").unwrap();
        assert!(matches!(wanted_from_file(png.to_str().unwrap()), Some(Ok(Wanted::Image(_)))));
        assert!(matches!(wanted_from_file(html.to_str().unwrap()), Some(Ok(Wanted::Content(Content { kind: Kind::Html, .. })))));
        assert!(matches!(wanted_from_file(svg.to_str().unwrap()), Some(Ok(Wanted::Content(Content { kind: Kind::Html, .. })))));
        assert!(matches!(wanted_from_file(md.to_str().unwrap()), Some(Ok(Wanted::Content(Content { kind: Kind::Card, .. })))));
        assert!(wanted_from_file(rs.to_str().unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_chats_images_and_pages_become_cards() {
        let image = tool("i", "winfer · show_image", json!({ "path": "a.png", "caption": "A", "target": "desktop", "pin": true, "position": "nowhere" }), "Shown.\nStored at: /data/chat-media/ab.png", Some(true), 1);
        let (wanted, options) = of_chat(&image).unwrap();
        assert!(matches!(wanted, Ok(Wanted::Content(c)) if c.spec["file"] == "/data/chat-media/ab.png" && c.title() == "A"));
        assert!(options.pin && options.placing == Placing::default(), "a bad position falls back");
        let page = tool("h", "winfer · show_html", json!({ "html": "<b>x</b>", "target": "desktop", "ttl": 30 }), "", Some(true), 1);
        let (wanted, options) = of_chat(&page).unwrap();
        assert!(matches!(wanted, Ok(Wanted::Content(Content { kind: Kind::Html, .. }))));
        assert_eq!(options.ttl, 30);
    }

    #[test]
    fn cards_start_in_a_size_that_fits_their_content() {
        let (w, short) = default_size(&text("x"), None);
        assert_eq!(w, 340.0);
        assert!(default_size(&text(&"line\n".repeat(10)), None).1 > short);
        assert_eq!(default_size(&text(&"line\n".repeat(500)), None).1, 520.0);
        let image = Content::new(Kind::Image, &json!({ "file": "/a.png" })).unwrap();
        let (w, h) = default_size(&image, Some((2000, 1000)));
        assert_eq!((w, h), (520.0, 260.0));
        // No top title bar reserved: card dimensions match the image's exact 2:1 aspect ratio.
        assert_eq!(w / h, 2.0);
        let captioned = Content::new(Kind::Image, &json!({ "file": "/a.png", "caption": "Gargantua" })).unwrap();
        assert_eq!(default_size(&captioned, Some((2000, 1000))), (520.0, 288.0));
        let portrait = default_size(&image, Some((1000, 2000)));
        assert_eq!(portrait, (210.0, 420.0));
        assert_eq!(portrait.0 / portrait.1, 0.5);
        let chart = Content::new(Kind::Chart, &chart()).unwrap();
        assert!((180.0..=640.0).contains(&default_size(&chart, None).1));
    }

    #[test]
    fn card_briefing_parses_tag_metrics_legacy_and_malformed_inputs() {
        // Full HUD briefing card with title, tag, metrics, and markdown text.
        let full = json!({
            "kind": "card",
            "spec": {
                "title": "M87* Event Horizon",
                "tag": "  ASTROPHYSICS · VLBI  ",
                "metrics": [
                    { "label": "Wavelength", "value": "1.3 mm" },
                    { "label": "Array", "value": "8 telescopes" },
                    { "label": "Mass", "value": 6.5 }
                ],
                "text": "The Event Horizon Telescope linked radio observatories across Earth into a virtual **Earth-sized aperture**."
            }
        });
        let (Wanted::Content(c), opts) = parse_show(&full).unwrap() else { panic!("expected content") };
        assert_eq!(c.kind, Kind::Card);
        assert!(!opts.pin && opts.ttl == DEFAULT_TTL);
        let b = card_briefing(&c.spec);
        assert_eq!(b.title.as_deref(), Some("M87* Event Horizon"));
        assert_eq!(b.tag.as_deref(), Some("ASTROPHYSICS · VLBI"));
        assert_eq!(
            b.metrics,
            vec![
                CardMetric { label: "Wavelength".into(), value: "1.3 mm".into() },
                CardMetric { label: "Array".into(), value: "8 telescopes".into() },
                CardMetric { label: "Mass".into(), value: "6.5".into() },
            ]
        );
        assert!(b.text.contains("Earth-sized aperture"));

        // Structured briefing gets wider default width and more height than a plain card with the same text.
        let legacy = Content::new(Kind::Card, &json!({ "title": "M87* Event Horizon", "text": b.text })).unwrap();
        assert!(legacy.spec.get("tag").is_none() && legacy.spec.get("metrics").is_none());
        let (w_full, h_full) = default_size(&c, None);
        let (w_legacy, h_legacy) = default_size(&legacy, None);
        assert_eq!((w_full, w_legacy), (400.0, 340.0));
        assert!(h_full > h_legacy, "structured card ({h_full}) should reserve space for tag & metrics over legacy ({h_legacy})");

        // Malformed metrics (non-arrays, missing/blank fields, bad entries, oversized lists) are handled gracefully.
        for bad_metrics in [json!("not-an-array"), json!(42), json!({ "label": "A", "value": "1" }), json!(null)] {
            let parsed = Content::new(Kind::Card, &json!({ "title": "Safe", "text": "Body", "metrics": bad_metrics })).unwrap();
            assert!(parsed.spec.get("metrics").is_none(), "expected empty metrics for {bad_metrics}");
        }
        let mixed = Content::new(
            Kind::Card,
            &json!({
                "title": "Mixed",
                "tag": "   ",
                "metrics": [
                    "garbage",
                    null,
                    { "label": "", "value": "1.3 mm" },
                    { "label": "Missing value" },
                    { "label": "Valid", "value": "OK" },
                    { "label": "Flag", "value": true },
                    { "label": "Nested", "value": { "a": 1 } }
                ],
                "text": "Still valid."
            }),
        )
        .unwrap();
        let mb = card_briefing(&mixed.spec);
        assert_eq!(mb.tag, None);
        assert_eq!(
            mb.metrics,
            vec![
                CardMetric { label: "Valid".into(), value: "OK".into() },
                CardMetric { label: "Flag".into(), value: "true".into() },
            ]
        );

        // JSON-encoded metrics string and MAX_METRICS capping.
        let many: Vec<_> = (0..12).map(|i| json!({ "label": format!("K{i}"), "value": format!("V{i}") })).collect();
        let capped = Content::new(Kind::Card, &json!({ "title": "Cap", "text": "Body", "metrics": Value::Array(many).to_string() })).unwrap();
        assert_eq!(card_briefing(&capped.spec).metrics.len(), MAX_METRICS);

        // Pinned briefing card survives save/load round-trip intact.
        let mut board = Board::default();
        let id = board.add(c.clone(), true, DEFAULT_TTL, 10).unwrap();
        let restored = Board::load(&serde_json::from_str(&board.saved().to_string()).unwrap());
        assert_eq!(restored.get(id).unwrap().content, c);
    }

    #[test]
    fn replace_explicit_id_latest_and_auto_dedup_preserve_paired_kinds() {
        // Parsing replace: card id (c-prefix or integer), "latest" (case-insensitive), omitted, and invalid.
        let (_, o_id) = parse_show(&json!({ "kind": "html", "spec": "<svg/>", "replace": "c75" })).unwrap();
        assert_eq!(o_id.replace, Some(Replace::Id(75)));
        let (_, o_num) = parse_show(&json!({ "kind": "html", "spec": "<svg/>", "replace": 12 })).unwrap();
        assert_eq!(o_num.replace, Some(Replace::Id(12)));
        let (_, o_latest) = parse_show(&json!({ "kind": "html", "spec": "<svg/>", "replace": " LATEST " })).unwrap();
        assert_eq!(o_latest.replace, Some(Replace::Latest));
        let (_, o_none) = parse_show(&json!({ "kind": "html", "spec": "<svg/>", "replace": "" })).unwrap();
        assert_eq!(o_none.replace, None);
        for bad in [json!("bogus"), json!(0), json!(true), json!({})] {
            assert!(parse_show(&json!({ "kind": "html", "spec": "<svg/>", "replace": bad })).is_err(), "{bad}");
        }

        // Set up paired Html simulation + Card technical briefing with the EXACT SAME title.
        let mut board = Board::default();
        let html_v1 = Content::new(Kind::Html, &json!({ "title": "M87* Black Hole", "html": "<svg>v1</svg>", "height": 340 })).unwrap();
        let card_v1 = Content::new(Kind::Card, &json!({ "title": "M87* Black Hole", "tag": "ASTROPHYSICS", "text": "VLBI briefing v1" })).unwrap();
        let html_id = board.add(html_v1.clone(), false, 300, 1_000).unwrap();
        // Adding a Card with the same title as an Html visual MUST NOT overwrite the Html card.
        assert_eq!(board.find_replacement(&card_v1, &Options::default()), None);
        let card_id = board.add(card_v1.clone(), false, 300, 2_000).unwrap();
        assert_eq!(board.cards.len(), 2);

        // Automatic revision deduplication (replace omitted): same kind (Html) + normalized title
        // matches the existing unpinned Html card, leaving the paired Card untouched.
        let html_v2 = Content::new(Kind::Html, &json!({ "title": "  m87*   black hole ", "html": "<svg>v2</svg>", "height": 420 })).unwrap();
        assert_eq!(board.find_replacement(&html_v2, &Options::default()), Some(html_id));
        let updated = board.replace_in_place(html_id, html_v2.clone(), &Options::default(), 50_000).unwrap();
        assert_eq!(updated.id, html_id);
        assert_eq!(updated.content, html_v2);
        // Preserves prior ttl (300s) and resets expiry from the revision timestamp.
        assert_eq!(updated.ttl, 300);
        assert_eq!(updated.expires, Some(50_000 + 300 * 1000));
        assert_eq!(board.cards.len(), 2);
        assert_eq!(board.get(card_id).unwrap().content, card_v1);

        // Distinct Html title does NOT auto-replace the existing Html card.
        let other_html = Content::new(Kind::Html, &json!({ "title": "Accretion Spectrum", "html": "<svg>other</svg>" })).unwrap();
        assert_eq!(board.find_replacement(&other_html, &Options::default()), None);
        let other_html_id = board.add(other_html, false, 600, 60_000).unwrap();
        assert_eq!(board.cards.len(), 3);

        // Explicit replace: "latest" targets the most recent unpinned card of the SAME kind (other_html_id),
        // skipping pinned cards and cards of other kinds.
        board.pin(other_html_id, true, 65_000);
        let latest_opts = Options { replace: Some(Replace::Latest), ..Options::default() };
        assert_eq!(board.find_replacement(&html_v2, &latest_opts), Some(html_id));
        // For Kind::Card, replace: "latest" targets card_id, never an Html card.
        assert_eq!(board.find_replacement(&card_v1, &latest_opts), Some(card_id));

        // Automatic deduplication for Chart (same normalized title, unpinned).
        let c_v1 = Content::new(Kind::Chart, &chart()).unwrap();
        let chart_id = board.add(c_v1, false, 600, 70_000).unwrap();
        let mut chart_v2_spec = chart();
        chart_v2_spec["title"] = json!("  build ");
        let c_v2 = Content::new(Kind::Chart, &chart_v2_spec).unwrap();
        assert_eq!(board.find_replacement(&c_v2, &Options::default()), Some(chart_id));

        // Explicit replace: "<id>" matches even a pinned card and preserves pinned state unless overridden.
        let id_opts = Options { replace: Some(Replace::Id(other_html_id)), ..Options::default() };
        assert_eq!(board.find_replacement(&html_v2, &id_opts), Some(other_html_id));
        let pinned_updated = board.replace_in_place(other_html_id, html_v2.clone(), &id_opts, 80_000).unwrap();
        assert!(pinned_updated.pinned && pinned_updated.expires.is_none());
        // Explicit pin: false override unpins it and starts fresh TTL.
        let unpin_opts = Options { pin: false, pin_override: Some(false), ttl: 120, ttl_override: Some(120), replace: Some(Replace::Id(other_html_id)), ..Options::default() };
        let unpinned = board.replace_in_place(other_html_id, html_v2.clone(), &unpin_opts, 90_000).unwrap();
        assert!(!unpinned.pinned && unpinned.ttl == 120 && unpinned.expires == Some(90_000 + 120 * 1000));

        // Auto-dedup does NOT clobber pinned Html cards when replace is omitted.
        board.pin(html_id, true, 95_000);
        assert_eq!(board.find_replacement(&html_v2, &Options::default()), Some(other_html_id));
        board.pin(other_html_id, true, 96_000);
        assert_eq!(board.find_replacement(&html_v2, &Options::default()), None);

        // Explicit replace with a non-existent id falls back cleanly (returns None -> create new card).
        assert_eq!(board.find_replacement(&html_v2, &Options { replace: Some(Replace::Id(999)), ..Options::default() }), None);

        // Size preservation on replacement: custom width is kept when omitted, spec-declared height updates.
        let old_custom = Content::new(Kind::Html, &json!({ "html": "<svg>1</svg>", "height": 340 })).unwrap();
        let new_taller = Content::new(Kind::Html, &json!({ "html": "<svg>2</svg>", "height": 480 })).unwrap();
        assert_eq!(replaced_size(&old_custom, (700.0, 340.0), None, &new_taller, default_size(&new_taller, None), &Placing::default()), (700.0, 480.0));
        // Explicit placing width/height always wins.
        assert_eq!(replaced_size(&old_custom, (700.0, 340.0), None, &new_taller, default_size(&new_taller, None), &Placing { width: Some(820.0), height: Some(500.0), ..Placing::default() }), (820.0, 500.0));
    }

    #[test]
    fn html_size_estimator_reads_svg_viewbox_and_inline_styles() {
        // Explicit SVG width/height attributes.
        assert_eq!(estimate_html_size(r#"<svg width="900" height="600"><rect/></svg>"#), (Some(900.0), Some(600.0)));
        // SVG viewBox only (or percentage width/height + viewBox).
        assert_eq!(estimate_html_size(r#"<svg width="100%" height="100%" viewBox="0 0 960 540"></svg>"#), (Some(960.0), Some(540.0)));
        // SVG width + viewBox derives proportional height.
        assert_eq!(estimate_html_size(r#"<svg width="900" viewBox="0 0 450 300"></svg>"#), (Some(900.0), Some(600.0)));
        // Root element inline style width/height (ignoring stroke-width).
        assert_eq!(estimate_html_size(r#"<!doctype html><html><head><style>body{margin:0}</style></head><body><div style="stroke-width:2px; width: 880px; height: 520px">x</div></body></html>"#), (Some(880.0), Some(520.0)));
        // No signal -> (None, None) -> default_size falls back to 520x340.
        assert_eq!(estimate_html_size("<p>hello</p>"), (None, None));
        let plain = Content::new(Kind::Html, &json!({ "html": "<p>hello</p>" })).unwrap();
        assert_eq!(default_size(&plain, None), (520.0, 340.0));
        // default_size uses estimator when tool gave no explicit width/height, and honors explicit overrides.
        let diagram = Content::new(Kind::Html, &json!({ "html": r#"<svg viewBox="0 0 900 580"></svg>"# })).unwrap();
        assert_eq!(default_size(&diagram, None), (900.0, 580.0));
        let explicit = Content::new(Kind::Html, &json!({ "html": r#"<svg viewBox="0 0 900 580"></svg>"#, "width": 640, "height": 400 })).unwrap();
        assert_eq!(default_size(&explicit, None), (640.0, 400.0));
    }

    #[test]
    fn svg_file_wrapper_constrains_svg_to_viewport_and_estimates_size() {
        let dir = std::env::temp_dir().join(format!("winfer-svg-fit-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let svg_path = dir.join("diagram.svg");
        std::fs::write(&svg_path, r#"<svg width="920" height="540" viewBox="0 0 920 540"><rect/></svg>"#).unwrap();
        let Some(Ok(Wanted::Content(content))) = wanted_from_file(svg_path.to_str().unwrap()) else {
            panic!("expected Html content for svg file");
        };
        let html = content.spec["html"].as_str().unwrap();
        assert!(html.contains("svg{max-width:100%;max-height:100%}"), "{html}");
        assert_eq!(default_size(&content, None), (920.0, 540.0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
