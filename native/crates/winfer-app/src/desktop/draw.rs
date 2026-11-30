//! The drawing overlay as plain data (plan 2.4): the shapes Jarvis draws (`desktop_draw`) and the
//! user marks, when they fade, what the eraser hits, the text "Ask Jarvis about this" sends, and
//! the agent cursor that shows where computer control is about to act (2.5).
//!
//! A shape's coordinates are the points of its screen's own (from the top left of the whole
//! screen, menu bar included; see [`Screen::to_local`]): the overlay window covers exactly that.
//! Times are unix milliseconds.

use super::cards::{flag, given, number, screen as find_screen, screen_ref};
use super::place::{Point, Rect, Screen, shot_to_point};
use serde_json::Value;

/// How long a drawn shape stays by default, and how long it takes to fade out at the end.
pub const DEFAULT_TTL_MS: u64 = 6_000;
pub const FADE_MS: u64 = 800;
const MIN_TTL_MS: u64 = 500;
const MAX_TTL_MS: u64 = 600_000;
/// How long the user's marks stay once they were sent to Jarvis (his answer may refer to them).
pub const ASKED_TTL_MS: u64 = 60_000;
/// Shapes in one call, and on all screens together (the oldest make room).
pub const MAX_PER_CALL: usize = 64;
const MAX_SHAPES: usize = 300;
const MAX_POINTS: usize = 2_000;
const MAX_TEXT: usize = 200;
/// How far off its screen a shape may reach (rounding, a stroke's width).
const SLACK: f64 = 2.0;
/// The eraser's reach around the pointer.
pub const ERASER_RADIUS: f64 = 12.0;
/// A label's height (its text is 14 points), and the room kept around a marked area.
pub const LABEL_H: f64 = 26.0;
const MARGIN: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub rgb: u32,
    pub alpha: f32,
}

const NAMED: [(&str, u32); 11] = [
    ("red", 0xff3b30),
    ("orange", 0xff9500),
    ("yellow", 0xffcc00),
    ("green", 0x34c759),
    ("blue", 0x0a84ff),
    ("purple", 0xaf52de),
    ("pink", 0xff2d55),
    ("white", 0xffffff),
    ("black", 0x000000),
    ("gray", 0x8e8e93),
    ("grey", 0x8e8e93),
];

impl Color {
    pub const RED: Color = Color { rgb: 0xff3b30, alpha: 1.0 };
    pub const YELLOW: Color = Color { rgb: 0xffcc00, alpha: 1.0 };

    /// A name (red, orange, yellow, green, blue, purple, pink, white, black, gray) or `#rgb` /
    /// `#rrggbb`.
    pub fn parse(text: &str) -> Option<Color> {
        let text = text.trim().to_ascii_lowercase();
        if let Some((_, rgb)) = NAMED.iter().find(|(name, _)| *name == text) {
            return Some(Color { rgb: *rgb, alpha: 1.0 });
        }
        let hex = text.strip_prefix('#')?;
        let rgb = match hex.len() {
            3 => u32::from_str_radix(hex, 16).ok().map(|v| {
                let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
                ((r * 0x11) << 16) | ((g * 0x11) << 8) | (b * 0x11)
            }),
            6 => u32::from_str_radix(hex, 16).ok(),
            _ => None,
        }?;
        Some(Color { rgb, alpha: 1.0 })
    }

    pub fn with_alpha(self, alpha: f32) -> Color {
        Color { alpha, ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Arrow,
    Box,
    Circle,
    Freehand,
    Label,
    Highlight,
}

impl Kind {
    const ALL: [Kind; 6] = [Kind::Arrow, Kind::Box, Kind::Circle, Kind::Freehand, Kind::Label, Kind::Highlight];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Arrow => "arrow",
            Kind::Box => "box",
            Kind::Circle => "circle",
            Kind::Freehand => "freehand",
            Kind::Label => "label",
            Kind::Highlight => "highlight",
        }
    }

    fn of(name: &str) -> Option<Kind> {
        let name = name.trim().to_ascii_lowercase();
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// The stroke width when the call names none.
    fn width(self) -> f64 {
        match self {
            Kind::Arrow | Kind::Freehand => 4.0,
            Kind::Box | Kind::Circle => 3.0,
            Kind::Label | Kind::Highlight => 2.0,
        }
    }

    fn color(self) -> Color {
        if self == Kind::Highlight { Color::YELLOW } else { Color::RED }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    Arrow { from: Point, to: Point },
    Box(Rect),
    /// A circle or an ellipse, in the rect around it.
    Ellipse(Rect),
    Freehand(Vec<Point>),
    /// Where the label's box starts (its top left).
    Label(Point),
    /// A translucent fill with an edge.
    Highlight(Rect),
}

fn rect_of(a: Point, b: Point) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect { x, y, w: (a.x - b.x).abs(), h: (a.y - b.y).abs() }
}

fn union(a: Rect, b: Rect) -> Rect {
    rect_of(Point { x: a.x.min(b.x), y: a.y.min(b.y) }, Point { x: a.right().max(b.right()), y: a.bottom().max(b.bottom()) })
}

fn grown(r: Rect, by: f64) -> Rect {
    Rect { x: r.x - by, y: r.y - by, w: r.w + 2.0 * by, h: r.h + 2.0 * by }
}

impl Geometry {
    pub fn kind(&self) -> Kind {
        match self {
            Geometry::Arrow { .. } => Kind::Arrow,
            Geometry::Box(_) => Kind::Box,
            Geometry::Ellipse(_) => Kind::Circle,
            Geometry::Freehand(_) => Kind::Freehand,
            Geometry::Label(_) => Kind::Label,
            Geometry::Highlight(_) => Kind::Highlight,
        }
    }

    /// The points that define it (a rect by its corners).
    fn points(&self) -> Vec<Point> {
        let corners = |r: &Rect| vec![Point { x: r.x, y: r.y }, Point { x: r.right(), y: r.bottom() }];
        match self {
            Geometry::Arrow { from, to } => vec![*from, *to],
            Geometry::Box(r) | Geometry::Ellipse(r) | Geometry::Highlight(r) => corners(r),
            Geometry::Freehand(points) => points.clone(),
            Geometry::Label(at) => vec![*at],
        }
    }

    /// The same shape with every point mapped.
    fn mapped(&self, f: impl Fn(Point) -> Point) -> Geometry {
        let rect = |r: &Rect| rect_of(f(Point { x: r.x, y: r.y }), f(Point { x: r.right(), y: r.bottom() }));
        match self {
            Geometry::Arrow { from, to } => Geometry::Arrow { from: f(*from), to: f(*to) },
            Geometry::Box(r) => Geometry::Box(rect(r)),
            Geometry::Ellipse(r) => Geometry::Ellipse(rect(r)),
            Geometry::Highlight(r) => Geometry::Highlight(rect(r)),
            Geometry::Freehand(points) => Geometry::Freehand(points.iter().map(|p| f(*p)).collect()),
            Geometry::Label(at) => Geometry::Label(f(*at)),
        }
    }

    fn bounds(&self) -> Rect {
        let points = self.points();
        let first = points.first().copied().unwrap_or_default();
        points.iter().fold(Rect { x: first.x, y: first.y, w: 0.0, h: 0.0 }, |r, p| union(r, Rect { x: p.x, y: p.y, w: 0.0, h: 0.0 }))
    }
}

/// A label's box for `text`: about 7.8 points a character of 14-point text, plus padding.
pub fn label_size(text: &str) -> (f64, f64) {
    (text.chars().count() as f64 * 7.8 + 16.0, LABEL_H)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Jarvis,
    User,
}

/// A shape as asked for, before it's on the board.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub geometry: Geometry,
    pub text: Option<String>,
    pub color: Color,
    pub width: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub id: u32,
    pub screen: String,
    pub geometry: Geometry,
    pub text: Option<String>,
    pub color: Color,
    /// Of its strokes, in points.
    pub width: f64,
    pub owner: Owner,
    pub born: u64,
    /// `None`: until cleared.
    pub ttl: Option<u64>,
}

impl Shape {
    /// 1 until it starts to fade, then down to 0 when it's gone.
    pub fn opacity(&self, now: u64) -> f32 {
        let Some(ttl) = self.ttl else { return 1.0 };
        let left = (self.born + ttl).saturating_sub(now);
        let fade = FADE_MS.min(ttl).max(1);
        if left >= fade { 1.0 } else { left as f32 / fade as f32 }
    }

    /// It's fading right now (the overlay draws every frame meanwhile).
    pub fn fading(&self, now: u64) -> bool {
        let o = self.opacity(now);
        o < 1.0 && o > 0.0
    }

    pub fn gone(&self, now: u64) -> bool {
        self.ttl.is_some_and(|ttl| now >= self.born + ttl)
    }

    /// Where its text goes (the top left of the label's box): a label at its point, an arrow at
    /// its tail, anything else just above its top left.
    pub fn label_at(&self) -> Option<(Point, &str)> {
        let text = self.text.as_deref().filter(|t| !t.is_empty())?;
        let at = match &self.geometry {
            Geometry::Label(at) => *at,
            Geometry::Arrow { from, to } => {
                // Off the tail, away from the head.
                let (w, h) = label_size(text);
                Point { x: if to.x >= from.x { from.x - w } else { from.x }, y: if to.y >= from.y { from.y - h } else { from.y } }
            }
            other => {
                let b = other.bounds();
                Point { x: b.x, y: b.y - LABEL_H - 4.0 }
            }
        };
        Some((Point { x: at.x.max(0.0), y: at.y.max(0.0) }, text))
    }

    /// What it covers, with its stroke and its text.
    pub fn bounds(&self) -> Rect {
        let mut b = grown(self.geometry.bounds(), self.width / 2.0);
        if let Some((at, text)) = self.label_at() {
            let (w, h) = label_size(text);
            b = union(b, Rect { x: at.x, y: at.y, w, h });
        }
        b
    }

    /// Whether the eraser at `p` touches it: a stroke near its line, a highlight or a label
    /// anywhere on it.
    pub fn hit(&self, p: Point, radius: f64) -> bool {
        let reach = radius + self.width / 2.0;
        let on_label = self.label_at().is_some_and(|(at, text)| {
            let (w, h) = label_size(text);
            grown(Rect { x: at.x, y: at.y, w, h }, radius).contains(p)
        });
        on_label
            || match &self.geometry {
                Geometry::Arrow { from, to } => to_segment(p, *from, *to) <= reach,
                Geometry::Freehand(points) => to_polyline(p, points) <= reach,
                Geometry::Box(r) => to_outline(p, *r) <= reach,
                Geometry::Ellipse(r) => to_ellipse(p, *r) <= reach,
                Geometry::Highlight(r) => grown(*r, radius).contains(p),
                Geometry::Label(_) => false,
            }
    }
}

fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx * dx + dy * dy;
    let t = if len > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len).clamp(0.0, 1.0) } else { 0.0 };
    distance(p, Point { x: a.x + t * dx, y: a.y + t * dy })
}

fn to_polyline(p: Point, points: &[Point]) -> f64 {
    match points {
        [] => f64::INFINITY,
        [one] => distance(p, *one),
        _ => points.windows(2).map(|w| to_segment(p, w[0], w[1])).fold(f64::INFINITY, f64::min),
    }
}

fn to_outline(p: Point, r: Rect) -> f64 {
    let corners = [Point { x: r.x, y: r.y }, Point { x: r.right(), y: r.y }, Point { x: r.right(), y: r.bottom() }, Point { x: r.x, y: r.bottom() }, Point { x: r.x, y: r.y }];
    to_polyline(p, &corners)
}

/// Near enough for an eraser: the way to the outline along the ray from the middle.
fn to_ellipse(p: Point, r: Rect) -> f64 {
    let c = r.center();
    let (a, b) = (r.w / 2.0, r.h / 2.0);
    if a <= 0.0 || b <= 0.0 {
        return to_segment(p, Point { x: r.x, y: r.y }, Point { x: r.right(), y: r.bottom() });
    }
    let (dx, dy) = (p.x - c.x, p.y - c.y);
    let k = ((dx / a).powi(2) + (dy / b).powi(2)).sqrt();
    if k == 0.0 {
        return a.min(b);
    }
    dx.hypot(dy) * (1.0 - 1.0 / k).abs()
}

/// An arrow's head at `to`: the tip and its two back corners, `size` points long.
pub fn arrow_head(from: Point, to: Point, size: f64) -> [Point; 3] {
    let angle = (to.y - from.y).atan2(to.x - from.x);
    let spread = 0.45f64;
    let back = |turn: f64| Point { x: to.x - size * (angle + turn).cos(), y: to.y - size * (angle + turn).sin() };
    [to, back(spread), back(-spread)]
}

/// An ellipse as a closed line of `n` steps (the first point repeats at the end).
pub fn ellipse_points(r: Rect, n: usize) -> Vec<Point> {
    let c = r.center();
    let n = n.max(8);
    (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64 * std::f64::consts::TAU;
            Point { x: c.x + r.w / 2.0 * t.cos(), y: c.y + r.h / 2.0 * t.sin() }
        })
        .collect()
}

/// What's drawn on all screens.
#[derive(Clone, Debug, Default)]
pub struct Sketch {
    pub shapes: Vec<Shape>,
    last: u32,
}

impl Sketch {
    /// Puts shapes on `screen`; their ids. The oldest shapes make room beyond the limit.
    pub fn add(&mut self, screen: &str, planned: Vec<Planned>, owner: Owner, ttl: Option<u64>, now: u64) -> Vec<u32> {
        let mut ids = Vec::new();
        for p in planned {
            self.last += 1;
            ids.push(self.last);
            self.shapes.push(Shape { id: self.last, screen: screen.into(), geometry: p.geometry, text: p.text, color: p.color, width: p.width, owner, born: now, ttl });
        }
        let over = self.shapes.len().saturating_sub(MAX_SHAPES);
        self.shapes.drain(..over);
        ids
    }

    /// Those with these ids, or all; how many.
    pub fn clear(&mut self, ids: Option<&[u32]>) -> usize {
        let before = self.shapes.len();
        self.shapes.retain(|s| ids.is_some_and(|ids| !ids.contains(&s.id)));
        before - self.shapes.len()
    }

    pub fn clear_owner(&mut self, owner: Owner) -> usize {
        let before = self.shapes.len();
        self.shapes.retain(|s| s.owner != owner);
        before - self.shapes.len()
    }

    /// Drops what has faded; whether anything went.
    pub fn expire(&mut self, now: u64) -> bool {
        let before = self.shapes.len();
        self.shapes.retain(|s| !s.gone(now));
        before != self.shapes.len()
    }

    /// The eraser at `p` on `screen`: removes what it touches (anyone's); how many.
    pub fn erase(&mut self, screen: &str, p: Point, radius: f64) -> usize {
        let before = self.shapes.len();
        self.shapes.retain(|s| s.screen != screen || !s.hit(p, radius));
        before - self.shapes.len()
    }

    pub fn on<'a>(&'a self, screen: &'a str) -> impl Iterator<Item = &'a Shape> + 'a {
        self.shapes.iter().filter(move |s| s.screen == screen)
    }

    pub fn fading(&self, now: u64) -> bool {
        self.shapes.iter().any(|s| s.fading(now))
    }

    /// Someone's marks that stay until cleared start to fade `ttl` from now (the user stopped
    /// drawing).
    pub fn release(&mut self, owner: Owner, ttl: u64, now: u64) {
        for s in self.shapes.iter_mut().filter(|s| s.owner == owner && s.ttl.is_none()) {
            s.born = now;
            s.ttl = Some(ttl);
        }
    }

    pub fn has(&self, owner: Owner) -> bool {
        self.shapes.iter().any(|s| s.owner == owner)
    }
}

/// A `desktop_draw` call, checked and in the screen's own points.
#[derive(Clone, Debug, PartialEq)]
pub struct Draw {
    /// The screen's id and its number (from 1).
    pub screen: String,
    pub number: usize,
    pub shapes: Vec<Planned>,
    /// `None`: until cleared.
    pub ttl: Option<u64>,
}

/// `[x, y]`, `{ "x": …, "y": … }` or `"x,y"`.
fn point(v: &Value) -> Option<Point> {
    let p = |x: Option<f64>, y: Option<f64>| x.zip(y).map(|(x, y)| Point { x, y });
    match v {
        Value::Array(a) if a.len() == 2 => p(number(&a[0]), number(&a[1])),
        Value::Object(_) => p(number(&v["x"]), number(&v["y"])),
        Value::String(s) => s.split_once(',').and_then(|(x, y)| p(x.trim().parse().ok(), y.trim().parse().ok())),
        _ => None,
    }
}

fn rect(v: &Value) -> Option<Rect> {
    let (x, y, w, h) = (number(&v["x"])?, number(&v["y"])?, number(&v["w"])?, number(&v["h"])?);
    let r = rect_of(Point { x, y }, Point { x: x + w, y: y + h });
    (r.w > 0.0 && r.h > 0.0).then_some(r)
}

/// A JSON value some models send as a string of JSON.
fn unquoted(v: &Value) -> Value {
    match v.as_str().map(str::trim) {
        Some(s) if s.starts_with('[') || s.starts_with('{') => serde_json::from_str(s).unwrap_or_else(|_| v.clone()),
        _ => v.clone(),
    }
}

fn text_of(v: &Value) -> Option<String> {
    let t = v.as_str()?.trim();
    if t.is_empty() {
        return None;
    }
    let mut out: String = t.chars().take(MAX_TEXT).collect();
    if out.len() < t.len() {
        out.push('…');
    }
    Some(out)
}

fn planned(at: usize, s: &Value) -> Result<Planned, String> {
    let Some(kind) = s["kind"].as_str().and_then(Kind::of) else {
        return Err(format!("shapes[{at}]: `kind` is one of arrow, box, circle, freehand, label, highlight"));
    };
    let fail = |what: &str| format!("shapes[{at}] ({}): {what}", kind.name());
    let text = text_of(&s["text"]);
    let geometry = match kind {
        Kind::Arrow => {
            let (from, to) = point(&s["from"]).zip(point(&s["to"])).ok_or_else(|| fail("needs `from` and `to`, each [x, y]"))?;
            if distance(from, to) < 1.0 {
                return Err(fail("`from` and `to` are the same point"));
            }
            Geometry::Arrow { from, to }
        }
        Kind::Box => Geometry::Box(rect(s).ok_or_else(|| fail("needs x, y, w, h (w and h above 0)"))?),
        Kind::Highlight => Geometry::Highlight(rect(s).ok_or_else(|| fail("needs x, y, w, h (w and h above 0)"))?),
        Kind::Circle => match number(&s["r"]).or_else(|| number(&s["radius"])) {
            Some(r) if r > 0.0 => {
                let (x, y) = number(&s["x"]).zip(number(&s["y"])).ok_or_else(|| fail("needs its middle x, y with r"))?;
                Geometry::Ellipse(Rect { x: x - r, y: y - r, w: 2.0 * r, h: 2.0 * r })
            }
            Some(_) => return Err(fail("`r` must be above 0")),
            None => Geometry::Ellipse(rect(s).ok_or_else(|| fail("needs x, y, r (its middle and radius) or x, y, w, h (the rect around it)"))?),
        },
        Kind::Freehand => {
            let points = unquoted(&s["points"]);
            let points: Vec<Point> = points.as_array().ok_or_else(|| fail("needs `points`: [[x, y], …]"))?.iter().map(point).collect::<Option<_>>().ok_or_else(|| fail("every point is [x, y]"))?;
            if points.len() < 2 || points.len() > MAX_POINTS {
                return Err(fail(&format!("needs 2 to {MAX_POINTS} points")));
            }
            Geometry::Freehand(points)
        }
        Kind::Label => {
            if text.is_none() {
                return Err(fail("needs `text`"));
            }
            Geometry::Label(number(&s["x"]).zip(number(&s["y"])).map(|(x, y)| Point { x, y }).ok_or_else(|| fail("needs x, y (its top left)"))?)
        }
    };
    let color = match &s["color"] {
        v if !given(v) => kind.color(),
        v => v.as_str().and_then(Color::parse).ok_or_else(|| fail("`color` is red, orange, yellow, green, blue, purple, pink, white, black, gray or #rrggbb"))?,
    };
    let width = number(&s["stroke"]).map_or(kind.width(), |w| w.clamp(1.0, 24.0));
    Ok(Planned { geometry, text, color, width })
}

/// Checks a `desktop_draw` call; `default`: the screen used when it names none (the pointer's).
pub fn parse_draw(a: &Value, screens: &[Screen], default: Option<&Screen>) -> Result<Draw, String> {
    let shapes = unquoted(&a["shapes"]);
    let Some(list) = shapes.as_array().filter(|l| !l.is_empty()) else {
        return Err("`shapes` is a list of shapes, each with a `kind` (arrow, box, circle, freehand, label, highlight) and its coordinates.".into());
    };
    if list.len() > MAX_PER_CALL {
        return Err(format!("At most {MAX_PER_CALL} shapes per call."));
    }
    let screen = match &a["screen"] {
        v if given(v) => find_screen(screens, &screen_ref(v)?)?,
        _ => default.or_else(|| screens.iter().find(|s| s.primary)).or_else(|| screens.first()).ok_or("No screen to draw on.")?,
    };
    let nth = screens.iter().position(|s| s.id == screen.id).map_or(1, |n| n + 1);
    let pixels = match a["units"].as_str().map(|u| u.trim().to_ascii_lowercase()) {
        None => false,
        Some(u) if u.is_empty() || u == "points" => false,
        Some(u) if u == "pixels" => true,
        Some(_) => return Err("`units` is \"points\" (default) or \"pixels\" (the screen's own, points × scale).".into()),
    };
    let (w, h) = (screen.frame.w, screen.frame.h);
    let mut out = Vec::new();
    for (at, s) in list.iter().enumerate() {
        let mut p = planned(at, s)?;
        if pixels {
            p.geometry = p.geometry.mapped(|px| shot_to_point(screen, screen.pixels(), px));
        }
        let off = p.geometry.points().iter().any(|q| q.x < -SLACK || q.y < -SLACK || q.x > w + SLACK || q.y > h + SLACK);
        if off {
            return Err(format!("shapes[{at}] ({}) is off screen {nth}, which is {w}×{h} points (from its top left, menu bar included).", p.geometry.kind().name()));
        }
        out.push(p);
    }
    let ttl = if flag(&a["keep"]) {
        None
    } else {
        match &a["ttl_ms"] {
            v if !given(v) => Some(DEFAULT_TTL_MS),
            v => Some(number(v).ok_or("`ttl_ms` is a number of milliseconds")?.clamp(MIN_TTL_MS as f64, MAX_TTL_MS as f64) as u64),
        }
    };
    Ok(Draw { screen: screen.id.clone(), number: nth, shapes: out, ttl })
}

pub fn id_text(id: u32) -> String {
    format!("d{id}")
}

fn parse_id(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok()).or_else(|| v.as_str()?.trim().trim_start_matches(['d', 'D']).parse().ok())
}

/// `desktop_draw_clear`: these ids (`ids` or `id`), or `None` for everything.
pub fn parse_clear(a: &Value) -> Result<Option<Vec<u32>>, String> {
    const HELP: &str = "`ids` are the ids desktop_draw returned (d1, …); leave them out to clear everything.";
    let ids = unquoted(&a["ids"]);
    if let Some(list) = ids.as_array() {
        return list.iter().map(parse_id).collect::<Option<Vec<_>>>().map(Some).ok_or_else(|| HELP.into());
    }
    match &a["id"] {
        v if given(v) => parse_id(v).map(|id| Some(vec![id])).ok_or_else(|| HELP.into()),
        _ if given(&a["ids"]) => Err(HELP.into()),
        _ => Ok(None),
    }
}

/// The user's drawing tools.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Pen,
    Marker,
    Arrow,
    Eraser,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::Pen, Tool::Marker, Tool::Arrow, Tool::Eraser];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Pen => "Pen",
            Tool::Marker => "Marker",
            Tool::Arrow => "Arrow",
            Tool::Eraser => "Eraser",
        }
    }

    /// The key that picks it while drawing.
    pub fn key(self) -> &'static str {
        match self {
            Tool::Pen => "p",
            Tool::Marker => "m",
            Tool::Arrow => "a",
            Tool::Eraser => "e",
        }
    }

    pub fn of_key(key: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.key() == key)
    }

    /// Its color and width.
    pub fn ink(self) -> (Color, f64) {
        match self {
            Tool::Pen | Tool::Eraser => (Color::RED, 3.0),
            Tool::Marker => (Color::YELLOW.with_alpha(0.45), 16.0),
            Tool::Arrow => (Color::RED, 4.0),
        }
    }
}

/// A line being drawn, from press to release.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub tool: Tool,
    pub points: Vec<Point>,
}

/// Pointer moves closer than this to the last point add nothing.
const STEP: f64 = 2.0;
/// A shorter arrow is a slip.
const MIN_ARROW: f64 = 8.0;

impl Stroke {
    pub fn start(tool: Tool, at: Point) -> Self {
        Self { tool, points: vec![at] }
    }

    /// Whether the point was kept.
    pub fn extend(&mut self, p: Point) -> bool {
        let far = self.points.last().is_none_or(|last| distance(*last, p) >= STEP);
        let keep = far && self.points.len() < MAX_POINTS;
        if keep {
            if self.tool == Tool::Arrow && self.points.len() == 2 {
                self.points[1] = p;
            } else {
                self.points.push(p);
            }
        }
        keep
    }

    /// The shape it makes so far; `None` for a click, a slip or the eraser.
    pub fn geometry(&self) -> Option<Geometry> {
        let (first, last) = (*self.points.first()?, *self.points.last()?);
        match self.tool {
            Tool::Pen | Tool::Marker => (self.points.len() >= 2).then(|| Geometry::Freehand(self.points.clone())),
            Tool::Arrow => (distance(first, last) >= MIN_ARROW).then_some(Geometry::Arrow { from: first, to: last }),
            Tool::Eraser => None,
        }
    }

    pub fn finish(&self) -> Option<Planned> {
        let (color, width) = self.tool.ink();
        Some(Planned { geometry: self.geometry()?, text: None, color, width })
    }
}

/// What the user marked on one screen, for "Ask Jarvis about this".
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub screen: Screen,
    /// From 1, as desktop_list numbers them.
    pub number: usize,
    /// The marks with some room around, kept on the screen (its own points).
    pub area: Rect,
    pub marks: Vec<Shape>,
}

impl Region {
    /// The area in global points (what a screen capture takes).
    pub fn global_area(&self) -> Rect {
        self.screen.rect_to_global(self.area)
    }
}

/// The user's marks, screen by screen.
pub fn regions(sketch: &Sketch, screens: &[Screen]) -> Vec<Region> {
    screens
        .iter()
        .enumerate()
        .filter_map(|(n, screen)| {
            let marks: Vec<Shape> = sketch.on(&screen.id).filter(|s| s.owner == Owner::User).cloned().collect();
            let first = marks.first()?.bounds();
            let around = grown(marks.iter().fold(first, |r, s| union(r, s.bounds())), MARGIN);
            let (x, y) = (around.x.max(0.0), around.y.max(0.0));
            let area = Rect { x, y, w: around.right().min(screen.frame.w) - x, h: around.bottom().min(screen.frame.h) - y };
            Some(Region { screen: screen.clone(), number: n + 1, area, marks })
        })
        .collect()
}

fn at(p: Point) -> String {
    format!("{:.0},{:.0}", p.x, p.y)
}

fn area_text(r: Rect) -> String {
    format!("x {:.0}, y {:.0}, {:.0}×{:.0}", r.x, r.y, r.w, r.h)
}

/// Up to `n` points along a line, its ends included.
fn sample(points: &[Point], n: usize) -> Vec<Point> {
    if points.len() <= n || n < 2 {
        return points.to_vec();
    }
    (0..n).map(|i| points[i * (points.len() - 1) / (n - 1)]).collect()
}

fn mark_text(s: &Shape) -> String {
    let what = match &s.geometry {
        Geometry::Freehand(points) => {
            let name = if s.width >= 10.0 { "marker stroke" } else { "pen stroke" };
            let path: Vec<String> = sample(points, 8).into_iter().map(at).collect();
            format!("{name} through {} (within {})", path.join(" → "), area_text(s.geometry.bounds()))
        }
        Geometry::Arrow { from, to } => format!("arrow from {} pointing at {}", at(*from), at(*to)),
        Geometry::Box(r) => format!("box {}", area_text(*r)),
        Geometry::Ellipse(r) => format!("circle around {}", area_text(*r)),
        Geometry::Highlight(r) => format!("highlight {}", area_text(*r)),
        Geometry::Label(p) => format!("label at {}", at(*p)),
    };
    match &s.text {
        Some(t) => format!("{what}, saying \"{t}\""),
        None => what,
    }
}

/// How long a picture of a marked area is kept (plan 4.3: in memory only, at most 60 s).
pub const PICTURE_TTL_MS: u64 = 60_000;

/// Pictures of marked areas, in memory only, by id (`m1`, …), each gone [`PICTURE_TTL_MS`] after
/// it was taken. Never written anywhere; Jarvis gets one with `desktop_marked_picture`.
#[derive(Default)]
pub struct Pictures {
    next: u32,
    kept: Vec<(String, Vec<u8>, u64)>,
}

impl Pictures {
    /// Keeps a PNG; its id.
    pub fn put(&mut self, png: Vec<u8>, now: u64) -> String {
        self.expire(now);
        self.next += 1;
        let id = format!("m{}", self.next);
        self.kept.push((id.clone(), png, now));
        id
    }

    pub fn get(&mut self, id: &str, now: u64) -> Result<&[u8], String> {
        self.expire(now);
        self.kept.iter().find(|(i, _, _)| i == id.trim()).map(|(_, png, _)| png.as_slice()).ok_or_else(|| format!("No picture {id}: pictures of marked areas are kept for 60 s only (or the id is wrong). Go by the coordinates, or ask the user to mark it again."))
    }

    /// Drops what is older than [`PICTURE_TTL_MS`]; whether anything went.
    pub fn expire(&mut self, now: u64) -> bool {
        let before = self.kept.len();
        self.kept.retain(|(_, _, at)| now.saturating_sub(*at) < PICTURE_TTL_MS);
        self.kept.len() != before
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }
}

/// What goes to Jarvis: the question, then each screen's marked area and marks, with the id of
/// the area's picture where one was taken (`pictures`, by region) or a note that there's none.
pub fn ask_text(question: &str, regions: &[Region], pictures: &[Option<String>], capture: bool) -> String {
    let question = question.trim();
    let mut out = vec![if question.is_empty() { "What is this?".to_string() } else { question.to_string() }, String::new()];
    out.push("[Marked on my screen with the drawing overlay. Coordinates are points from the top left of that screen (menu bar included), as desktop_draw takes them.]".into());
    for (n, r) in regions.iter().enumerate() {
        let s = &r.screen;
        out.push(format!("Screen {}{} ({:.0}×{:.0} points, scale {}): marked area {}.", r.number, if s.primary { ", primary" } else { "" }, s.frame.w, s.frame.h, s.scale, area_text(r.area)));
        out.extend(r.marks.iter().map(|m| format!("- {}", mark_text(m))));
        match pictures.get(n).cloned().flatten() {
            Some(id) => out.push(format!("Picture of the marked area: desktop_marked_picture {{ \"picture\": \"{id}\" }} shows it (kept in memory for 60 s).")),
            None if capture => out.push("(The picture of the marked area couldn't be taken; go by the coordinates.)".into()),
            None => out.push("(No picture: screen capture isn't available yet; go by the coordinates.)".into()),
        }
    }
    out.join("\n")
}

/// How long the agent cursor stays at its target after it got there.
pub const LINGER_MS: u64 = 1_500;
const FADE_OUT_MS: u64 = 300;
/// Where a cursor that wasn't on the screen comes from, relative to its target.
const ENTRY: Point = Point { x: -120.0, y: -80.0 };

/// The agent cursor moving to where computer control acts next, with that element highlighted.
#[derive(Clone, Debug, PartialEq)]
pub struct Pointing {
    pub screen: String,
    /// The element, in the screen's own points.
    pub target: Option<Rect>,
    pub from: Point,
    pub to: Point,
    pub start: u64,
    /// Milliseconds to get there.
    pub travel: u64,
}

/// The cursor's way to `to` on `screen` (its own points), with `target` highlighted. It starts where
/// the `last` one is if that's on the same screen, else a little up and left of `to`.
pub fn point_at(screen: &Screen, to: Point, target: Option<Rect>, last: Option<&Pointing>, now: u64) -> Pointing {
    let clamp = |p: Point| Point { x: p.x.clamp(0.0, screen.frame.w), y: p.y.clamp(0.0, screen.frame.h) };
    let to = clamp(to);
    let from = match last.filter(|l| l.screen == screen.id && l.active(now)) {
        Some(l) => l.cursor(now),
        None => clamp(Point { x: to.x + ENTRY.x, y: to.y + ENTRY.y }),
    };
    // About 1.6 points a millisecond, never too fast to follow nor slow to wait for.
    let travel = ((distance(from, to) / 1.6) as u64).clamp(220, 650);
    Pointing { screen: screen.id.clone(), target, from, to, start: now, travel }
}

impl Pointing {
    /// When it's there: computer control acts then.
    pub fn arrives(&self) -> u64 {
        self.start + self.travel
    }

    pub fn ends(&self) -> u64 {
        self.arrives() + LINGER_MS
    }

    pub fn active(&self, now: u64) -> bool {
        now < self.ends()
    }

    /// Where the cursor is: eased in and out.
    pub fn cursor(&self, now: u64) -> Point {
        let t = (now.saturating_sub(self.start) as f64 / self.travel.max(1) as f64).clamp(0.0, 1.0);
        let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
        Point { x: self.from.x + (self.to.x - self.from.x) * e, y: self.from.y + (self.to.y - self.from.y) * e }
    }

    pub fn opacity(&self, now: u64) -> f32 {
        let left = self.ends().saturating_sub(now);
        if left >= FADE_OUT_MS { 1.0 } else { left as f32 / FADE_OUT_MS as f32 }
    }

    /// A ring going out from the target once the cursor is there: 0 to 1, over and over.
    pub fn pulse(&self, now: u64) -> Option<f32> {
        let since = now.checked_sub(self.arrives())?;
        Some((since % 900) as f32 / 900.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn screens() -> Vec<Screen> {
        let r = |x, w, h| Rect { x, y: 0.0, w, h };
        vec![
            Screen { id: "a".into(), frame: r(0.0, 1440.0, 900.0), visible: r(0.0, 1440.0, 875.0), primary: true, scale: 2.0 },
            Screen { id: "b".into(), frame: r(1440.0, 1920.0, 1080.0), visible: r(1440.0, 1920.0, 1080.0), primary: false, scale: 1.0 },
        ]
    }

    #[test]
    fn colors_have_names_and_hex() {
        assert_eq!(Color::parse("Red"), Some(Color::RED));
        assert_eq!(Color::parse("#0f8").map(|c| c.rgb), Some(0x00ff88));
        assert_eq!(Color::parse("#123456").map(|c| c.rgb), Some(0x123456));
        assert_eq!((Color::parse("123456"), Color::parse("#12"), Color::parse("mauve")), (None, None, None));
    }

    #[test]
    fn every_kind_parses_with_its_coordinates() {
        let s = screens();
        let call = json!({ "shapes": [
            { "kind": "arrow", "from": [10, 20], "to": { "x": 300, "y": 400 }, "text": "here" },
            { "kind": "box", "x": 100, "y": 100, "w": -50, "h": 40, "color": "blue" },
            { "kind": "circle", "x": 200, "y": 200, "r": 30 },
            { "kind": "circle", "x": 10, "y": 10, "w": 100, "h": 50 },
            { "kind": "freehand", "points": "[[1,1],[5,5],[9,2]]" },
            { "kind": "label", "x": 5, "y": 6, "text": "Save" },
            { "kind": "highlight", "x": 0, "y": 0, "w": 1440, "h": 25, "stroke": 30 }
        ] });
        let d = parse_draw(&call, &s, None).unwrap();
        assert_eq!((d.screen.as_str(), d.number, d.ttl), ("a", 1, Some(DEFAULT_TTL_MS)));
        let kinds: Vec<&str> = d.shapes.iter().map(|p| p.geometry.kind().name()).collect();
        assert_eq!(kinds, ["arrow", "box", "circle", "circle", "freehand", "label", "highlight"]);
        assert_eq!(d.shapes[1].geometry, Geometry::Box(Rect { x: 50.0, y: 100.0, w: 50.0, h: 40.0 }), "a negative size flips");
        assert_eq!(d.shapes[1].color.rgb, 0x0a84ff);
        assert_eq!(d.shapes[2].geometry, Geometry::Ellipse(Rect { x: 170.0, y: 170.0, w: 60.0, h: 60.0 }));
        assert_eq!(d.shapes[0].text.as_deref(), Some("here"));
        assert_eq!(d.shapes[6].color, Color::YELLOW, "highlights default to yellow");
        assert_eq!(d.shapes[6].width, 24.0, "strokes are at most 24 points");
        assert_eq!(d.shapes[1].width, 3.0);
    }

    #[test]
    fn bad_calls_say_what_is_wrong() {
        let s = screens();
        let err = |call: Value| parse_draw(&call, &s, None).unwrap_err();
        assert!(err(json!({})).contains("`shapes`"));
        assert!(err(json!({ "shapes": [{ "kind": "star" }] })).contains("shapes[0]"));
        assert!(err(json!({ "shapes": [{ "kind": "arrow", "from": [1, 1] }] })).contains("`from` and `to`"));
        assert!(err(json!({ "shapes": [{ "kind": "arrow", "from": [1, 1], "to": [1, 1] }] })).contains("same point"));
        assert!(err(json!({ "shapes": [{ "kind": "box", "x": 1, "y": 1, "w": 0, "h": 4 }] })).contains("w and h"));
        assert!(err(json!({ "shapes": [{ "kind": "label", "x": 1, "y": 1 }] })).contains("`text`"));
        assert!(err(json!({ "shapes": [{ "kind": "freehand", "points": [[1, 1]] }] })).contains("2 to"));
        assert!(err(json!({ "shapes": [{ "kind": "box", "x": 1, "y": 1, "w": 4, "h": 4, "color": "mauve" }] })).contains("`color`"));
        assert!(err(json!({ "shapes": [{ "kind": "box", "x": 1400, "y": 1, "w": 100, "h": 4 }] })).contains("off screen 1, which is 1440×900"));
        assert!(err(json!({ "shapes": [{ "kind": "box", "x": 1, "y": 1, "w": 4, "h": 4 }], "screen": 3 })).contains("No such screen"));
        assert!(err(json!({ "shapes": [{ "kind": "box", "x": 1, "y": 1, "w": 4, "h": 4 }], "units": "cm" })).contains("`units`"));
        let many: Vec<Value> = (0..=MAX_PER_CALL).map(|_| json!({ "kind": "box", "x": 1, "y": 1, "w": 4, "h": 4 })).collect();
        assert!(err(json!({ "shapes": many })).contains("At most"));
    }

    #[test]
    fn screens_units_and_lifetimes() {
        let s = screens();
        let one = json!([{ "kind": "box", "x": 1500, "y": 10, "w": 100, "h": 100 }]);
        // Fits screen b (the default here, as the pointer's), not screen 1.
        assert_eq!(parse_draw(&json!({ "shapes": one }), &s, Some(&s[1])).unwrap().screen, "b");
        assert!(parse_draw(&json!({ "shapes": one, "screen": "primary" }), &s, Some(&s[1])).is_err());
        assert_eq!(parse_draw(&json!({ "shapes": one, "screen": 2 }), &s, None).unwrap().number, 2);
        // Pixels of a Retina screen are half as many points.
        let d = parse_draw(&json!({ "shapes": [{ "kind": "box", "x": 200, "y": 100, "w": 400, "h": 200 }], "units": "pixels" }), &s, None).unwrap();
        assert_eq!(d.shapes[0].geometry, Geometry::Box(Rect { x: 100.0, y: 50.0, w: 200.0, h: 100.0 }));
        let box1 = json!([{ "kind": "box", "x": 1, "y": 1, "w": 4, "h": 4 }]);
        assert_eq!(parse_draw(&json!({ "shapes": box1, "keep": true }), &s, None).unwrap().ttl, None);
        assert_eq!(parse_draw(&json!({ "shapes": box1, "ttl_ms": 10 }), &s, None).unwrap().ttl, Some(MIN_TTL_MS));
        assert_eq!(parse_draw(&json!({ "shapes": box1, "ttl_ms": "2500" }), &s, None).unwrap().ttl, Some(2500));
    }

    #[test]
    fn shapes_fade_at_the_end_and_go() {
        let mut sketch = Sketch::default();
        let p = Planned { geometry: Geometry::Box(Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }), text: None, color: Color::RED, width: 3.0 };
        let ids = sketch.add("a", vec![p.clone(), p.clone()], Owner::Jarvis, Some(6_000), 1_000);
        sketch.add("a", vec![p], Owner::User, None, 1_000);
        assert_eq!(ids, [1, 2]);
        let s = &sketch.shapes[0];
        assert_eq!(s.opacity(1_000), 1.0);
        assert_eq!(s.opacity(6_200), 1.0);
        assert!((s.opacity(6_600) - 0.5).abs() < 1e-6);
        assert!(s.fading(6_600) && !s.fading(2_000));
        assert!(sketch.fading(6_600));
        assert!(!sketch.expire(6_999));
        assert!(sketch.expire(7_000));
        assert_eq!(sketch.shapes.len(), 1, "the user's mark stays until cleared");
        assert_eq!(sketch.shapes[0].opacity(1_000_000), 1.0);
        // Once the user stops drawing it fades too.
        sketch.release(Owner::User, 6_000, 10_000);
        assert!(sketch.expire(16_000));
        assert!(sketch.shapes.is_empty());
    }

    #[test]
    fn clearing_by_id_owner_or_all_and_the_limit() {
        let mut sketch = Sketch::default();
        let p = Planned { geometry: Geometry::Label(Point::default()), text: Some("x".into()), color: Color::RED, width: 2.0 };
        sketch.add("a", vec![p.clone(); 3], Owner::Jarvis, None, 0);
        sketch.add("b", vec![p.clone()], Owner::User, None, 0);
        assert_eq!(sketch.clear(Some(&[2, 9])), 1);
        assert_eq!(sketch.clear_owner(Owner::User), 1);
        assert!(!sketch.has(Owner::User) && sketch.has(Owner::Jarvis));
        assert_eq!(sketch.clear(None), 2);
        sketch.add("a", vec![p; MAX_SHAPES + 5], Owner::Jarvis, None, 0);
        assert_eq!(sketch.shapes.len(), MAX_SHAPES);
        assert_eq!(sketch.shapes[0].id, 10, "the oldest went");
        assert_eq!(parse_clear(&json!({})), Ok(None));
        assert_eq!(parse_clear(&json!({ "ids": ["d3", 4] })), Ok(Some(vec![3, 4])));
        assert_eq!(parse_clear(&json!({ "id": "d7" })), Ok(Some(vec![7])));
        assert!(parse_clear(&json!({ "ids": ["x"] })).is_err());
    }

    #[test]
    fn the_eraser_hits_lines_outlines_and_fills() {
        let shape = |geometry: Geometry| Shape { id: 1, screen: "a".into(), geometry, text: None, color: Color::RED, width: 4.0, owner: Owner::User, born: 0, ttl: None };
        let p = |x, y| Point { x, y };
        let line = shape(Geometry::Freehand(vec![p(0.0, 0.0), p(100.0, 0.0), p(100.0, 100.0)]));
        assert!(line.hit(p(50.0, 10.0), 10.0));
        assert!(line.hit(p(105.0, 50.0), 4.0));
        assert!(!line.hit(p(50.0, 50.0), 10.0));
        let arrow = shape(Geometry::Arrow { from: p(0.0, 0.0), to: p(100.0, 100.0) });
        assert!(arrow.hit(p(52.0, 48.0), 4.0) && !arrow.hit(p(120.0, 120.0), 4.0));
        let boxed = shape(Geometry::Box(Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 }));
        assert!(boxed.hit(p(98.0, 50.0), 4.0));
        assert!(!boxed.hit(p(50.0, 50.0), 4.0), "a box's inside is free");
        let circle = shape(Geometry::Ellipse(Rect { x: 0.0, y: 0.0, w: 200.0, h: 100.0 }));
        assert!(circle.hit(p(200.0, 50.0), 4.0) && circle.hit(p(100.0, 2.0), 4.0));
        assert!(!circle.hit(p(100.0, 50.0), 4.0) && !circle.hit(p(230.0, 50.0), 4.0));
        let fill = shape(Geometry::Highlight(Rect { x: 0.0, y: 0.0, w: 100.0, h: 20.0 }));
        assert!(fill.hit(p(50.0, 10.0), 1.0));
        let label = Shape { text: Some("Save".into()), ..shape(Geometry::Label(p(10.0, 10.0))) };
        assert!(label.hit(p(20.0, 20.0), 1.0) && !label.hit(p(200.0, 200.0), 1.0));
        let mut sketch = Sketch { shapes: vec![line.clone(), Shape { id: 2, screen: "b".into(), ..line }], ..Default::default() };
        assert_eq!(sketch.erase("a", p(50.0, 0.0), ERASER_RADIUS), 1, "only on its own screen");
        assert_eq!(sketch.shapes[0].screen, "b");
    }

    #[test]
    fn labels_sit_next_to_their_shapes() {
        let shape = |geometry: Geometry| Shape { id: 1, screen: "a".into(), geometry, text: Some("hi".into()), color: Color::RED, width: 4.0, owner: Owner::Jarvis, born: 0, ttl: None };
        let (w, h) = label_size("hi");
        let arrow = shape(Geometry::Arrow { from: Point { x: 100.0, y: 100.0 }, to: Point { x: 200.0, y: 200.0 } });
        assert_eq!(arrow.label_at().unwrap().0, Point { x: 100.0 - w, y: 100.0 - h });
        let boxed = shape(Geometry::Box(Rect { x: 50.0, y: 10.0, w: 10.0, h: 10.0 }));
        assert_eq!(boxed.label_at().unwrap().0, Point { x: 50.0, y: 0.0 }, "kept on the screen");
        assert_eq!(boxed.bounds().y, 0.0);
        let head = arrow_head(Point { x: 0.0, y: 0.0 }, Point { x: 100.0, y: 0.0 }, 10.0);
        assert_eq!(head[0], Point { x: 100.0, y: 0.0 });
        assert!(head[1].x < 100.0 && head[1].y < 0.0 && head[2].y > 0.0);
        let ring = ellipse_points(Rect { x: 0.0, y: 0.0, w: 20.0, h: 10.0 }, 16);
        assert_eq!(ring.len(), 17);
        assert!((ring[0].x - 20.0).abs() < 1e-9 && (ring[16].x - 20.0).abs() < 1e-9);
    }

    #[test]
    fn strokes_become_shapes() {
        let p = |x, y| Point { x, y };
        let mut pen = Stroke::start(Tool::Pen, p(0.0, 0.0));
        assert_eq!(pen.finish(), None, "a click draws nothing");
        assert!(!pen.extend(p(1.0, 0.0)), "too close");
        assert!(pen.extend(p(5.0, 0.0)) && pen.extend(p(10.0, 5.0)));
        let drawn = pen.finish().unwrap();
        assert_eq!(drawn.geometry, Geometry::Freehand(vec![p(0.0, 0.0), p(5.0, 0.0), p(10.0, 5.0)]));
        assert_eq!((drawn.color, drawn.width), Tool::Pen.ink());
        let mut arrow = Stroke::start(Tool::Arrow, p(0.0, 0.0));
        arrow.extend(p(4.0, 0.0));
        assert_eq!(arrow.finish(), None, "a slip");
        arrow.extend(p(50.0, 0.0));
        arrow.extend(p(80.0, 40.0));
        assert_eq!(arrow.points.len(), 2, "an arrow keeps its ends only");
        assert_eq!(arrow.geometry(), Some(Geometry::Arrow { from: p(0.0, 0.0), to: p(80.0, 40.0) }));
        let mut eraser = Stroke::start(Tool::Eraser, p(0.0, 0.0));
        eraser.extend(p(50.0, 50.0));
        assert_eq!(eraser.finish(), None);
        assert_eq!(Tool::of_key("m"), Some(Tool::Marker));
        assert!(Tool::Marker.ink().0.alpha < 1.0);
    }

    #[test]
    fn asking_sends_the_marks_with_coordinates_and_maybe_a_picture() {
        let s = screens();
        let mut sketch = Sketch::default();
        let p = |x, y| Point { x, y };
        let pen = Planned { geometry: Geometry::Freehand((0..20).map(|i| p(100.0 + f64::from(i) * 10.0, 200.0)).collect()), text: None, color: Color::RED, width: 3.0 };
        let arrow = Planned { geometry: Geometry::Arrow { from: p(1500.0, 900.0), to: p(1900.0, 1070.0) }, text: None, color: Color::RED, width: 4.0 };
        sketch.add("a", vec![pen], Owner::User, None, 0);
        sketch.add("b", vec![arrow], Owner::User, None, 0);
        // Jarvis's own shapes aren't the user's marks.
        sketch.add("a", vec![Planned { geometry: Geometry::Label(p(0.0, 0.0)), text: Some("x".into()), color: Color::RED, width: 2.0 }], Owner::Jarvis, None, 0);
        let regions = regions(&sketch, &s);
        assert_eq!(regions.len(), 2);
        let a = &regions[0];
        assert_eq!((a.number, a.marks.len()), (1, 1));
        assert_eq!(a.area, Rect { x: 82.5, y: 182.5, w: 225.0, h: 35.0 });
        assert_eq!(regions[1].area.bottom(), 1080.0, "kept on the screen");
        assert_eq!(regions[1].global_area().x, 1440.0 + regions[1].area.x);
        let text = ask_text("  what's this button? ", &regions, &[Some("m1".into()), None], false);
        assert!(text.starts_with("what's this button?\n"), "{text}");
        assert!(text.contains("Screen 1, primary (1440×900 points, scale 2): marked area x 82, y 182, 225×35."), "{text}");
        assert!(text.contains("- pen stroke through 100,200 → "), "{text}");
        assert_eq!(text.matches(" → ").count(), 7, "a long stroke is sampled: {text}");
        assert!(text.contains("- arrow from 1500,900 pointing at 1900,1070"), "{text}");
        assert!(text.contains("desktop_marked_picture { \"picture\": \"m1\" }"), "{text}");
        assert!(!text.contains('/'), "no file paths: {text}");
        assert!(text.contains("No picture: screen capture isn't available yet"));
        assert!(ask_text("", &regions, &[], true).starts_with("What is this?"));
        assert!(ask_text("", &regions, &[], true).contains("couldn't be taken"));
    }

    #[test]
    fn marked_pictures_stay_in_memory_for_a_minute_at_most() {
        let mut p = Pictures::default();
        let a = p.put(vec![1, 2, 3], 1_000);
        let b = p.put(vec![4], 30_000);
        assert_eq!((a.as_str(), b.as_str()), ("m1", "m2"));
        assert_eq!(p.get("m1", 60_999).unwrap(), &[1, 2, 3]);
        assert!(p.get("m1", 61_000).unwrap_err().contains("60 s"));
        assert_eq!(p.get(" m2 ", 61_000).unwrap(), &[4]);
        assert!(!p.expire(89_999));
        assert!(p.expire(90_000) && p.is_empty());
        // Ids aren't reused.
        assert_eq!(p.put(vec![5], 90_000), "m3");
    }

    #[test]
    fn the_agent_cursor_glides_to_its_target_and_goes() {
        let s = screens();
        let target = Rect { x: 400.0, y: 300.0, w: 80.0, h: 24.0 };
        let first = point_at(&s[0], target.center(), Some(target), None, 1_000);
        assert_eq!(first.from, Point { x: 320.0, y: 232.0 }, "comes in from up left");
        assert_eq!(first.cursor(1_000), first.from);
        assert_eq!(first.cursor(first.arrives()), first.to);
        let mid = first.cursor(1_000 + first.travel / 2);
        assert!(mid.x > first.from.x && mid.x < first.to.x);
        assert!((220..=650).contains(&first.travel));
        assert_eq!(first.pulse(first.arrives() - 1), None);
        assert_eq!(first.pulse(first.arrives() + 450), Some(0.5));
        assert_eq!(first.opacity(first.arrives()), 1.0);
        assert!(first.active(first.ends() - 1) && !first.active(first.ends()));
        // The next one starts where this one is.
        let now = first.arrives() + 100;
        let next = point_at(&s[0], Point { x: 1400.0, y: 890.0 }, None, Some(&first), now);
        assert_eq!(next.from, first.to);
        assert_eq!(next.travel, 650, "a long way is capped");
        // On another screen, or long after, it comes in afresh; near an edge, it stays on.
        let other = point_at(&s[1], Point { x: 10.0, y: 10.0 }, None, Some(&first), now);
        assert_eq!(other.from, Point { x: 0.0, y: 0.0 });
    }
}
