//! Deterministic HUD diagrams for the desktop: compact JSON specs (or Mermaid text) compile to a
//! self-contained, offline, transparent SVG page in Jarvis's cyan HUD style. No model-written
//! markup: every user/model string is escaped, and the card size is computed from the layout.

use serde_json::Value;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::fmt::Write as _;

const CYAN: &str = "#5ee7ff";
const CYAN2: &str = "#38d9ff";
const AMBER: &str = "#ffd070";
const GREEN: &str = "#7dffa0";
const RED: &str = "#ff6b7a";
const MUTED: &str = "#8fb4c8";
const INK: &str = "#e8f6ff";
const GLASS: &str = "rgba(12, 18, 28, 0.82)";
const PAD: f64 = 18.0;
const MAX_ITEMS: usize = 80;

pub const KINDS: [&str; 7] = ["flowchart", "mermaid", "sequence", "timeline", "mindmap", "layers", "comparison"];

/// A compiled diagram: the page and the card size that fits it.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagram {
    pub html: String,
    pub width: f64,
    pub height: f64,
}

// ---------------------------------------------------------------- helpers

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c if c.is_control() && c != '\n' => {}
            c => o.push(c),
        }
    }
    o
}

fn n(f: f64) -> String {
    format!("{f:.1}")
}

fn tw(s: &str, size: f64) -> f64 {
    s.chars().count() as f64 * size * 0.58
}

fn wrap(s: &str, max: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        let mut word = word.to_string();
        while word.chars().count() > max {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            lines.push(word.chars().take(max).collect());
            word = word.chars().skip(max).collect();
        }
        if cur.is_empty() {
            cur = word;
        } else if cur.chars().count() + 1 + word.chars().count() <= max {
            cur.push(' ');
            cur.push_str(&word);
        } else {
            lines.push(std::mem::replace(&mut cur, word));
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn delay(i: usize) -> f64 {
    (0.15 + i as f64 * 0.07).min(3.0)
}

fn text(x: f64, y: f64, size: f64, weight: u32, fill: &str, anchor: &str, s: &str) -> String {
    format!(r#"<text x="{}" y="{}" font-size="{}" font-weight="{weight}" fill="{fill}" text-anchor="{anchor}">{}</text>"#, n(x), n(y), n(size), esc(s))
}

#[allow(clippy::too_many_arguments)]
fn lines_at(x: f64, y: f64, size: f64, weight: u32, fill: &str, anchor: &str, lines: &[String], lh: f64) -> String {
    lines.iter().enumerate().map(|(i, l)| text(x, y + i as f64 * lh, size, weight, fill, anchor, l)).collect()
}

fn val(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        match &v[*k] {
            Value::String(x) if !x.trim().is_empty() => return Some(x.trim().to_string()),
            Value::Number(x) => return Some(x.to_string()),
            _ => {}
        }
    }
    None
}

fn list<'a>(v: &'a Value, keys: &[&str]) -> &'a [Value] {
    keys.iter().find_map(|k| v[*k].as_array()).map_or(&[], Vec::as_slice)
}

fn flag(v: &Value, key: &str) -> bool {
    v[key].as_bool().unwrap_or(false) || v[key].as_str().is_some_and(|s| s.eq_ignore_ascii_case("true"))
}

fn accent(name: Option<&str>) -> &'static str {
    match name.map(str::to_ascii_lowercase).as_deref() {
        Some("amber" | "yellow" | "warn") => AMBER,
        Some("green" | "good") => GREEN,
        Some("red" | "bad") => RED,
        _ => CYAN,
    }
}

/// The page around a laid-out body (`cw` × `ch`, origin top left).
fn finish(body: &str, cw: f64, ch: f64, title: Option<&str>, subtitle: Option<&str>) -> Diagram {
    let title = title.map(str::trim).filter(|t| !t.is_empty());
    let subtitle = subtitle.map(str::trim).filter(|t| !t.is_empty());
    let header = match (title, subtitle) {
        (None, None) => 0.0,
        (Some(_), None) | (None, Some(_)) => 36.0,
        (Some(_), Some(_)) => 54.0,
    };
    let head_w = title.map_or(0.0, |t| tw(t, 16.0) + 20.0).max(subtitle.map_or(0.0, |t| tw(t, 11.0) + 20.0));
    let inner = cw.max(head_w).max(240.0);
    let width = (inner + 2.0 * PAD).ceil();
    let height = (ch + header + 2.0 * PAD).ceil();
    let ox = PAD + (inner - cw) / 2.0;
    let mut svg = String::new();
    let _ = write!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="-apple-system,'SF Pro Text','Segoe UI',Helvetica,Arial,sans-serif"><defs><filter id="glow" filterUnits="userSpaceOnUse" x="-100" y="-100" width="10000" height="10000"><feGaussianBlur stdDeviation="2.4" result="b"/><feMerge><feMergeNode in="b"/><feMergeNode in="SourceGraphic"/></feMerge></filter><marker id="ah" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,1 L9,5 L0,9 z" fill="{CYAN}"/></marker></defs><rect x="1" y="1" width="{bw}" height="{bh}" rx="14" fill="rgba(6,12,20,0.38)" stroke="{CYAN}" stroke-opacity="0.28"/>"##,
        w = n(width),
        h = n(height),
        bw = n(width - 2.0),
        bh = n(height - 2.0),
    );
    for (x, y, dx, dy) in [(1.0, 1.0, 1.0, 1.0), (width - 1.0, 1.0, -1.0, 1.0), (1.0, height - 1.0, 1.0, -1.0), (width - 1.0, height - 1.0, -1.0, -1.0)] {
        let _ = write!(svg, r#"<path d="M{} {} L{} {} L{} {}" fill="none" stroke="{CYAN}" stroke-width="2" stroke-opacity="0.9"/>"#, n(x + dx * 16.0), n(y), n(x), n(y), n(x), n(y + dy * 16.0));
    }
    let mut y = PAD + 16.0;
    if let Some(t) = title {
        svg.push_str(&text(width / 2.0, y, 16.0, 700, INK, "middle", &t.to_uppercase()));
        y += 18.0;
    }
    if let Some(s) = subtitle {
        svg.push_str(&text(width / 2.0, y, 11.0, 400, MUTED, "middle", s));
    }
    let _ = write!(svg, r#"<g transform="translate({} {})">{body}</g></svg>"#, n(ox), n(PAD + header));
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>html,body{{margin:0;padding:0;background:transparent;overflow:hidden}}svg{{display:block}}.in{{opacity:0;animation:in .55s ease-out forwards}}.ln{{stroke-dasharray:1;stroke-dashoffset:1;animation:ln .9s ease-out forwards}}.flow{{stroke-dasharray:5 6;animation:flow 1.2s linear infinite}}@keyframes in{{from{{opacity:0}}to{{opacity:1}}}}@keyframes ln{{to{{stroke-dashoffset:0}}}}@keyframes flow{{to{{stroke-dashoffset:-22}}}}</style></head><body>{svg}</body></html>"
    );
    Diagram { html, width, height }
}

fn card(x: f64, y: f64, w: f64, h: f64, stroke: &str, i: usize) -> String {
    format!(r#"<rect class="in" style="animation-delay:{:.2}s" x="{}" y="{}" width="{}" height="{}" rx="9" fill="{GLASS}" stroke="{stroke}" stroke-opacity="0.85" stroke-width="1.3"/>"#, delay(i), n(x), n(y), n(w), n(h))
}

// ---------------------------------------------------------------- entry

pub fn render(kind: &str, spec: &Value, title: Option<&str>, subtitle: Option<&str>) -> Result<Diagram, String> {
    let kind = kind.trim().to_ascii_lowercase();
    let mermaid = mermaid_text(spec);
    let title = title.map(str::to_string).or_else(|| val(spec, &["title"]));
    let subtitle = subtitle.map(str::to_string).or_else(|| val(spec, &["subtitle", "tag"]));
    let (t, s) = (title.as_deref(), subtitle.as_deref());
    match (kind.as_str(), mermaid) {
        ("flowchart" | "mermaid" | "sequence", Some(src)) => {
            let head = src.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("%%")).unwrap_or("");
            if head.starts_with("sequenceDiagram") {
                sequence(&parse_mermaid_sequence(&src)?, t, s)
            } else if kind == "sequence" {
                Err("`mermaid` for kind sequence must start with sequenceDiagram".into())
            } else {
                flow(&parse_mermaid_flow(&src)?, t, s)
            }
        }
        ("mermaid", None) => Err("kind mermaid needs the diagram text in `mermaid` (or `spec` as a string)".into()),
        ("flowchart", None) => flow(&parse_flow_spec(spec)?, t, s),
        ("sequence", None) => sequence(&parse_sequence_spec(spec)?, t, s),
        ("timeline", _) => timeline(spec, t, s),
        ("mindmap", _) => mindmap(spec, t, s),
        ("layers", _) => layers(spec, t, s),
        ("comparison", _) => comparison(spec, t, s),
        (other, _) => Err(format!("`kind` is one of {} (got \"{other}\")", KINDS.join(", "))),
    }
}

fn mermaid_text(spec: &Value) -> Option<String> {
    let t = match spec {
        Value::String(s) => Some(s.clone()),
        Value::Object(_) => val(spec, &["mermaid", "code", "source"]),
        _ => None,
    }?;
    let t = t.trim();
    let t = t.strip_prefix("```mermaid").or_else(|| t.strip_prefix("```")).unwrap_or(t);
    Some(t.trim_end_matches("```").trim().replace(';', "\n"))
}

// ---------------------------------------------------------------- flowchart

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NKind {
    Core,
    Service,
    Data,
    Decision,
    External,
}

impl NKind {
    fn of(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "core" => Self::Core,
            "data" | "db" | "database" => Self::Data,
            "decision" => Self::Decision,
            "external" => Self::External,
            _ => Self::Service,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EStyle {
    Solid,
    Dashed,
    Animated,
}

#[derive(Clone, Debug)]
pub struct GNode {
    #[allow(dead_code)]
    pub id: String,
    pub label: String,
    pub sub: Option<String>,
    pub kind: NKind,
    pub group: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GEdge {
    pub from: usize,
    pub to: usize,
    pub label: Option<String>,
    pub style: EStyle,
}

#[derive(Default, Debug)]
pub struct Graph {
    pub nodes: Vec<GNode>,
    pub edges: Vec<GEdge>,
    pub td: bool,
    index: HashMap<String, usize>,
}

impl Graph {
    fn ensure(&mut self, id: &str, label: Option<String>, kind: Option<NKind>, group: Option<&str>) -> usize {
        let i = match self.index.get(id) {
            Some(i) => *i,
            None => {
                self.nodes.push(GNode { id: id.to_string(), label: id.to_string(), sub: None, kind: NKind::Service, group: group.map(str::to_string) });
                self.index.insert(id.to_string(), self.nodes.len() - 1);
                self.nodes.len() - 1
            }
        };
        if let Some(l) = label {
            self.nodes[i].label = l;
        }
        if let Some(k) = kind {
            self.nodes[i].kind = k;
        }
        i
    }

    fn edge(&mut self, from: usize, to: usize, label: Option<String>, style: EStyle) {
        self.edges.push(GEdge { from, to, label, style });
    }
}

fn parse_flow_spec(spec: &Value) -> Result<Graph, String> {
    let mut g = Graph { td: matches!(val(spec, &["direction", "dir"]).map(|d| d.to_ascii_uppercase()).as_deref(), Some("TD" | "TB" | "BT")), ..Graph::default() };
    let nodes = list(spec, &["nodes"]);
    if nodes.is_empty() {
        return Err("flowchart needs `spec.nodes` (or a `mermaid` string)".into());
    }
    for v in nodes.iter().take(MAX_ITEMS) {
        if let Some(s) = v.as_str() {
            g.ensure(s.trim(), None, None, None);
            continue;
        }
        let label = val(v, &["label", "title", "name"]);
        let id = val(v, &["id"]).or_else(|| label.clone()).ok_or("each node needs an `id` or `label`")?;
        let i = g.ensure(&id, label, Some(val(v, &["kind"]).map_or(NKind::Service, |k| NKind::of(&k))), None);
        g.nodes[i].sub = val(v, &["sub", "detail"]);
        g.nodes[i].group = val(v, &["group"]);
    }
    for v in list(spec, &["edges", "links"]).iter().take(MAX_ITEMS * 2) {
        let (from, to) = match v.as_array() {
            Some(a) if a.len() >= 2 => (a[0].as_str().map(str::to_string), a[1].as_str().map(str::to_string)),
            _ => (val(v, &["from", "source"]), val(v, &["to", "target"])),
        };
        let (Some(from), Some(to)) = (from, to) else { continue };
        let style = match val(v, &["style"]).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("dashed" | "dotted") => EStyle::Dashed,
            Some("animated" | "thick") => EStyle::Animated,
            _ => EStyle::Solid,
        };
        let (a, b) = (g.ensure(&from, None, None, None), g.ensure(&to, None, None, None));
        g.edge(a, b, val(v, &["label"]), style);
    }
    Ok(g)
}

fn clean_label(s: &str) -> String {
    let s = s.trim().trim_matches('"').trim();
    s.replace("<br/>", " ").replace("<br>", " ").replace("<br />", " ").replace("\\n", " ")
}

const SHAPES: [(&str, &str, NKind); 9] = [
    ("((", "))", NKind::Core),
    ("([", "])", NKind::External),
    ("[(", ")]", NKind::Data),
    ("[[", "]]", NKind::Service),
    ("{{", "}}", NKind::Decision),
    ("[", "]", NKind::Service),
    ("(", ")", NKind::Service),
    ("{", "}", NKind::Decision),
    (">", "]", NKind::External),
];

type Shape = Option<(String, NKind)>;

fn parse_node(s: &str) -> Result<(String, Shape, &str), String> {
    let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s.len());
    if end == 0 {
        return Err(format!("can't read a node at \"{}\"", s.chars().take(24).collect::<String>()));
    }
    let (id, rest) = s.split_at(end);
    for (open, close, kind) in SHAPES {
        if let Some(inner) = rest.strip_prefix(open) {
            let at = inner.find(close).ok_or_else(|| format!("node {id}: missing `{close}`"))?;
            return Ok((id.to_string(), Some((clean_label(&inner[..at]), kind)), &inner[at + close.len()..]));
        }
    }
    Ok((id.to_string(), None, rest))
}

fn parse_edge(s: &str) -> Result<(EStyle, Option<String>, &str), String> {
    let is_op = |c: char| matches!(c, '-' | '=' | '.' | '>' | '<');
    let end = s.find(|c: char| !is_op(c)).unwrap_or(s.len());
    let mut op = &s[..end];
    let mut rest = &s[end..];
    let mut label = None;
    if op.len() < 2 {
        return Err(format!("can't read an edge at \"{}\"", s.chars().take(24).collect::<String>()));
    }
    // `A -- text --> B`
    if !op.contains('>') && op.len() == 2 {
        let close = ["-->", "---", "==>", "-.->"].iter().filter_map(|c| rest.find(c).map(|p| (p, *c))).min_by_key(|(p, _)| *p);
        if let Some((p, c)) = close {
            label = Some(clean_label(&rest[..p]));
            op = c;
            rest = &rest[p + c.len()..];
        }
    }
    let style = if op.contains('.') {
        EStyle::Dashed
    } else if op.contains('=') {
        EStyle::Animated
    } else {
        EStyle::Solid
    };
    let rest = rest.trim_start();
    if let Some(inner) = rest.strip_prefix('|')
        && let Some(at) = inner.find('|')
    {
        return Ok((style, Some(clean_label(&inner[..at])), &inner[at + 1..]));
    }
    Ok((style, label, rest))
}

fn parse_mermaid_flow(src: &str) -> Result<Graph, String> {
    let mut lines = src.lines().map(|l| l.split("%%").next().unwrap_or("").trim()).filter(|l| !l.is_empty());
    let head = lines.next().ok_or("empty mermaid text")?;
    let mut g = Graph::default();
    let state = head.starts_with("stateDiagram");
    if !state && !head.starts_with("flowchart") && !head.starts_with("graph") {
        return Err("mermaid must start with flowchart, graph, stateDiagram-v2 or sequenceDiagram".into());
    }
    g.td = !head.split_whitespace().nth(1).is_some_and(|d| d.eq_ignore_ascii_case("LR") || d.eq_ignore_ascii_case("RL"));
    let mut groups: Vec<String> = Vec::new();
    for line in lines {
        let group = groups.last().cloned();
        if let Some(rest) = line.strip_prefix("subgraph") {
            let rest = rest.trim();
            let name = rest.split_once('[').map_or(rest, |(_, b)| b.trim_end_matches(']'));
            groups.push(clean_label(name));
            continue;
        }
        if line == "end" || line == "}" {
            groups.pop();
            continue;
        }
        if ["direction", "classDef", "class ", "style ", "linkStyle", "click", "note ", "Note "].iter().any(|p| line.starts_with(p)) {
            continue;
        }
        if state {
            parse_state_line(line, &mut g, group.as_deref());
            continue;
        }
        let mut rest = line;
        let mut pending: Option<(usize, EStyle, Option<String>)> = None;
        loop {
            let (id, shape, r) = parse_node(rest)?;
            let (label, kind) = shape.unzip();
            let i = g.ensure(&id, label, kind, group.as_deref());
            if g.nodes[i].group.is_none() {
                g.nodes[i].group = group.clone();
            }
            if let Some((from, style, label)) = pending.take() {
                g.edge(from, i, label, style);
            }
            rest = r.trim_start();
            if rest.is_empty() {
                break;
            }
            let (style, label, r) = parse_edge(rest)?;
            pending = Some((i, style, label));
            rest = r.trim_start();
        }
    }
    if g.nodes.is_empty() {
        return Err("the mermaid text has no nodes".into());
    }
    Ok(g)
}

fn parse_state_line(line: &str, g: &mut Graph, group: Option<&str>) {
    let node = |g: &mut Graph, raw: &str, is_target: bool| -> usize {
        let raw = raw.trim();
        if raw == "[*]" {
            let (id, label) = if is_target { ("__end", "END") } else { ("__start", "START") };
            return g.ensure(id, Some(label.into()), Some(NKind::Core), group);
        }
        g.ensure(raw.trim_matches('"'), None, None, group)
    };
    if let Some(rest) = line.strip_prefix("state ") {
        let rest = rest.trim().trim_end_matches('{').trim();
        if let Some((desc, id)) = rest.split_once(" as ") {
            g.ensure(id.trim(), Some(clean_label(desc)), None, group);
        } else {
            g.ensure(rest, None, None, group);
        }
        return;
    }
    if let Some((from, rest)) = line.split_once("-->") {
        let (to, label) = rest.split_once(':').map_or((rest, None), |(t, l)| (t, Some(clean_label(l))));
        let (a, b) = (node(g, from, false), node(g, to, true));
        g.edge(a, b, label, EStyle::Solid);
    } else if let Some((id, desc)) = line.split_once(':') {
        let i = node(g, id, false);
        g.nodes[i].sub = Some(clean_label(desc));
    }
}

struct Placed {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn node_size(nd: &GNode) -> (f64, f64) {
    let lines = wrap(&nd.label, 22);
    let mut w = lines.iter().map(|l| tw(l, 13.0)).fold(0.0, f64::max) + 36.0;
    let mut h = 22.0 + 17.0 * lines.len() as f64;
    if let Some(s) = &nd.sub {
        w = w.max(tw(&wrap(s, 30)[0], 10.5) + 36.0);
        h += 15.0;
    }
    if nd.kind == NKind::Decision {
        w += 30.0;
        h += 8.0;
    }
    (w.max(110.0), h.max(44.0))
}

/// Layered layout: ranks by longest path (back edges ignored), barycenter ordering.
fn layout(g: &Graph) -> (Vec<Placed>, Vec<bool>) {
    let count = g.nodes.len();
    // back edges by DFS
    let mut state = vec![0u8; count];
    let mut back = vec![false; g.edges.len()];
    fn dfs(u: usize, g: &Graph, state: &mut [u8], back: &mut [bool]) {
        state[u] = 1;
        for (ei, e) in g.edges.iter().enumerate().filter(|(_, e)| e.from == u) {
            match state[e.to] {
                1 => back[ei] = true,
                0 => dfs(e.to, g, state, back),
                _ => {}
            }
        }
        state[u] = 2;
    }
    for u in 0..count {
        if state[u] == 0 {
            dfs(u, g, &mut state, &mut back);
        }
    }
    let mut rank = vec![0usize; count];
    for _ in 0..count {
        let mut changed = false;
        for (ei, e) in g.edges.iter().enumerate() {
            if !back[ei] && rank[e.to] < rank[e.from] + 1 {
                rank[e.to] = rank[e.from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let ranks = rank.iter().max().map_or(0, |m| m + 1);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); ranks];
    for (i, r) in rank.iter().enumerate() {
        layers[*r].push(i);
    }
    let mut pos = vec![0.0f64; count];
    let refresh = |layers: &[Vec<usize>], pos: &mut [f64]| {
        for l in layers {
            for (k, v) in l.iter().enumerate() {
                pos[*v] = k as f64;
            }
        }
    };
    refresh(&layers, &mut pos);
    for sweep in 0..4 {
        let down = sweep % 2 == 0;
        let order: Vec<usize> = if down { (1..ranks).collect() } else { (0..ranks.saturating_sub(1)).rev().collect() };
        for r in order {
            let mut keyed: Vec<(f64, usize)> = layers[r]
                .iter()
                .map(|&v| {
                    let nb: Vec<f64> = g
                        .edges
                        .iter()
                        .enumerate()
                        .filter(|(ei, _)| !back[*ei])
                        .filter_map(|(_, e)| if down && e.to == v { Some(pos[e.from]) } else if !down && e.from == v { Some(pos[e.to]) } else { None })
                        .collect();
                    (if nb.is_empty() { pos[v] } else { nb.iter().sum::<f64>() / nb.len() as f64 }, v)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            layers[r] = keyed.into_iter().map(|(_, v)| v).collect();
            refresh(&layers, &mut pos);
        }
    }
    let sizes: Vec<(f64, f64)> = g.nodes.iter().map(node_size).collect();
    // a = along the rank axis, b = across
    let dims = |v: usize| if g.td { (sizes[v].1, sizes[v].0) } else { sizes[v] };
    let gap_a = if g.td { 64.0 } else { 84.0 };
    let gap_b = 34.0;
    let thick: Vec<f64> = layers.iter().map(|l| l.iter().map(|&v| dims(v).0).fold(0.0, f64::max)).collect();
    let extent: Vec<f64> = layers.iter().map(|l| l.iter().map(|&v| dims(v).1).sum::<f64>() + gap_b * l.len().saturating_sub(1) as f64).collect();
    let total = extent.iter().fold(0.0, |a: f64, b| a.max(*b));
    let mut placed: Vec<Placed> = sizes.iter().map(|s| Placed { x: 0.0, y: 0.0, w: s.0, h: s.1 }).collect();
    let mut a0 = 0.0;
    for (r, l) in layers.iter().enumerate() {
        let mut b0 = (total - extent[r]) / 2.0;
        for &v in l {
            let (_, b) = dims(v);
            let (ca, cb) = (a0 + thick[r] / 2.0, b0 + b / 2.0);
            let p = &mut placed[v];
            (p.x, p.y) = if g.td { (cb, ca) } else { (ca, cb) };
            b0 += b + gap_b;
        }
        a0 += thick[r] + gap_a;
    }
    (placed, back)
}

fn kind_style(kind: NKind) -> (&'static str, &'static str) {
    match kind {
        NKind::Core => (CYAN, "2"),
        NKind::Service => (CYAN2, "1.4"),
        NKind::Data => (GREEN, "1.4"),
        NKind::Decision => (AMBER, "1.6"),
        NKind::External => (MUTED, "1.3"),
    }
}

fn flow(g: &Graph, title: Option<&str>, sub: Option<&str>) -> Result<Diagram, String> {
    if g.nodes.is_empty() {
        return Err("the flowchart has no nodes".into());
    }
    let (p, back) = layout(g);
    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut grow = |x0: f64, y0: f64, x1: f64, y1: f64| {
        minx = minx.min(x0);
        miny = miny.min(y0);
        maxx = maxx.max(x1);
        maxy = maxy.max(y1);
    };
    for q in &p {
        grow(q.x - q.w / 2.0, q.y - q.h / 2.0, q.x + q.w / 2.0, q.y + q.h / 2.0);
    }
    let mut body = String::new();
    // groups
    let mut names: Vec<&str> = Vec::new();
    for nd in &g.nodes {
        if let Some(n) = nd.group.as_deref()
            && !names.contains(&n)
        {
            names.push(n);
        }
    }
    for (gi, name) in names.iter().enumerate() {
        let members: Vec<&Placed> = g.nodes.iter().zip(&p).filter(|(nd, _)| nd.group.as_deref() == Some(name)).map(|(_, q)| q).collect();
        let x0 = members.iter().map(|q| q.x - q.w / 2.0).fold(f64::MAX, f64::min) - 20.0;
        let y0 = members.iter().map(|q| q.y - q.h / 2.0).fold(f64::MAX, f64::min) - 32.0;
        let x1 = members.iter().map(|q| q.x + q.w / 2.0).fold(f64::MIN, f64::max) + 20.0;
        let y1 = members.iter().map(|q| q.y + q.h / 2.0).fold(f64::MIN, f64::max) + 20.0;
        grow(x0, y0, x1, y1);
        let _ = write!(body, r#"<rect class="in" style="animation-delay:{:.2}s" x="{}" y="{}" width="{}" height="{}" rx="12" fill="rgba(94,231,255,0.04)" stroke="{CYAN}" stroke-opacity="0.35" stroke-dasharray="6 5"/>"#, delay(gi), n(x0), n(y0), n(x1 - x0), n(y1 - y0));
        body.push_str(&text(x0 + 12.0, y0 + 17.0, 10.5, 600, CYAN, "start", &name.to_uppercase()));
    }
    // edges
    let bottom = p.iter().map(|q| q.y + q.h / 2.0).fold(f64::MIN, f64::max);
    let right = p.iter().map(|q| q.x + q.w / 2.0).fold(f64::MIN, f64::max);
    let mut edges = String::new();
    let mut labels = String::new();
    for (ei, e) in g.edges.iter().enumerate() {
        let (s, t) = (&p[e.from], &p[e.to]);
        let (p0, c1, c2, p1);
        if !back[ei] && !g.td {
            let (x0, x1) = (s.x + s.w / 2.0, t.x - t.w / 2.0);
            let d = ((x1 - x0).abs() * 0.5).max(30.0);
            (p0, p1, c1, c2) = ((x0, s.y), (x1, t.y), (x0 + d, s.y), (x1 - d, t.y));
        } else if !back[ei] {
            let (y0, y1) = (s.y + s.h / 2.0, t.y - t.h / 2.0);
            let d = ((y1 - y0).abs() * 0.5).max(26.0);
            (p0, p1, c1, c2) = ((s.x, y0), (t.x, y1), (s.x, y0 + d), (t.x, y1 - d));
        } else if !g.td {
            let yb = bottom + 40.0;
            let off = if e.from == e.to { 22.0 } else { 0.0 };
            (p0, p1, c1, c2) = ((s.x - off, s.y + s.h / 2.0), (t.x + off, t.y + t.h / 2.0 + 6.0), (s.x - off, yb), (t.x + off, yb));
            grow(0.0, 0.0, 0.0, yb);
        } else {
            let xr = right + 40.0;
            let off = if e.from == e.to { 14.0 } else { 0.0 };
            (p0, p1, c1, c2) = ((s.x + s.w / 2.0, s.y - off), (t.x + t.w / 2.0 + 6.0, t.y + off), (xr, s.y - off), (xr, t.y + off));
            grow(0.0, 0.0, xr, 0.0);
        }
        let d = format!("M{} {} C{} {} {} {} {} {}", n(p0.0), n(p0.1), n(c1.0), n(c1.1), n(c2.0), n(c2.1), n(p1.0), n(p1.1));
        let dl = delay(ei) + 0.2;
        let (stroke, width, cls, extra) = match e.style {
            EStyle::Solid => (CYAN2, "1.5", "ln", ""),
            EStyle::Dashed => (CYAN2, "1.4", "in", r#" stroke-dasharray="6 5" stroke-opacity="0.8""#),
            EStyle::Animated => (CYAN, "2.2", "ln", ""),
        };
        let _ = write!(edges, r#"<path class="{cls}" pathLength="1" style="animation-delay:{dl:.2}s" d="{d}" fill="none" stroke="{stroke}" stroke-width="{width}"{extra} marker-end="url(#ah)"/>"#);
        if e.style == EStyle::Animated {
            let _ = write!(edges, r#"<path class="flow" d="{d}" fill="none" stroke="{CYAN}" stroke-width="1" stroke-opacity="0.9"/>"#);
        }
        for k in 0..if e.style == EStyle::Animated { 2 } else { 1 } {
            let _ = write!(edges, r#"<circle r="3" fill="{CYAN}" filter="url(#glow)"><animateMotion dur="{:.1}s" begin="{:.1}s" repeatCount="indefinite" path="{d}"/></circle>"#, 2.4 + (ei % 3) as f64 * 0.4, 1.2 + k as f64 * 1.2 + (ei % 4) as f64 * 0.3);
        }
        if let Some(l) = &e.label {
            let mx = (p0.0 + 3.0 * c1.0 + 3.0 * c2.0 + p1.0) / 8.0;
            let my = (p0.1 + 3.0 * c1.1 + 3.0 * c2.1 + p1.1) / 8.0;
            let w = tw(l, 10.5) + 12.0;
            let _ = write!(labels, r#"<g class="in" style="animation-delay:{dl:.2}s"><rect x="{}" y="{}" width="{}" height="16" rx="4" fill="rgba(8,14,24,0.92)" stroke="{CYAN}" stroke-opacity="0.35"/>{}</g>"#, n(mx - w / 2.0), n(my - 8.0), n(w), text(mx, my + 3.5, 10.5, 500, INK, "middle", l));
            grow(mx - w / 2.0, my - 8.0, mx + w / 2.0, my + 8.0);
        }
    }
    body.push_str(&edges);
    for (i, (nd, q)) in g.nodes.iter().zip(&p).enumerate() {
        body.push_str(&node_svg(nd, q, i));
    }
    body.push_str(&labels);
    let m = 6.0;
    let (cw, ch) = (maxx - minx + 2.0 * m, maxy - miny + 2.0 * m);
    let body = format!(r#"<g transform="translate({} {})">{body}</g>"#, n(m - minx), n(m - miny));
    Ok(finish(&body, cw, ch, title, sub))
}

fn node_svg(nd: &GNode, q: &Placed, i: usize) -> String {
    let (stroke, sw) = kind_style(nd.kind);
    let (x, y, w, h) = (q.x - q.w / 2.0, q.y - q.h / 2.0, q.w, q.h);
    let dl = delay(i);
    let mut s = format!(r#"<g class="in" style="animation-delay:{dl:.2}s">"#);
    let filter = if nd.kind == NKind::Core { r#" filter="url(#glow)""# } else { "" };
    match nd.kind {
        NKind::Decision => {
            let c = 14.0;
            let pts = [(x + c, y), (x + w - c, y), (x + w, y + h / 2.0), (x + w - c, y + h), (x + c, y + h), (x, y + h / 2.0)];
            let pts: Vec<String> = pts.iter().map(|(a, b)| format!("{},{}", n(*a), n(*b))).collect();
            let _ = write!(s, r#"<polygon points="{}" fill="{GLASS}" stroke="{stroke}" stroke-width="{sw}"/>"#, pts.join(" "));
        }
        NKind::External => {
            let _ = write!(s, r#"<rect x="{}" y="{}" width="{}" height="{}" rx="9" fill="{GLASS}" stroke="{stroke}" stroke-width="{sw}" stroke-dasharray="5 4"/>"#, n(x), n(y), n(w), n(h));
        }
        _ => {
            let _ = write!(s, r#"<rect x="{}" y="{}" width="{}" height="{}" rx="9" fill="{GLASS}" stroke="{stroke}" stroke-width="{sw}"{filter}/>"#, n(x), n(y), n(w), n(h));
            if nd.kind == NKind::Data {
                let _ = write!(s, r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{stroke}" stroke-opacity="0.6"/>"#, n(x + 6.0), n(y + 7.0), n(x + w - 6.0), n(y + 7.0));
            }
        }
    }
    let lines = wrap(&nd.label, 22);
    let block = 17.0 * lines.len() as f64 + if nd.sub.is_some() { 15.0 } else { 0.0 };
    let top = q.y - block / 2.0 + 13.0;
    s.push_str(&lines_at(q.x, top, 13.0, 600, INK, "middle", &lines, 17.0));
    if let Some(sub) = &nd.sub {
        s.push_str(&text(q.x, top + 17.0 * lines.len() as f64 - 1.0, 10.5, 400, MUTED, "middle", &wrap(sub, 30)[0]));
    }
    s.push_str("</g>");
    s
}

// ---------------------------------------------------------------- sequence

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SStyle {
    Sync,
    Async,
    Reply,
    Note,
}

#[derive(Debug, Default)]
pub struct Seq {
    pub actors: Vec<String>,
    pub steps: Vec<(usize, usize, String, SStyle)>,
}

impl Seq {
    fn actor(&mut self, name: &str) -> usize {
        let name = name.trim();
        match self.actors.iter().position(|a| a == name) {
            Some(i) => i,
            None => {
                self.actors.push(name.to_string());
                self.actors.len() - 1
            }
        }
    }
}

fn parse_sequence_spec(spec: &Value) -> Result<Seq, String> {
    let mut q = Seq::default();
    for a in list(spec, &["actors", "participants"]).iter().take(12) {
        if let Some(s) = a.as_str().map(str::to_string).or_else(|| val(a, &["name", "label", "id"])) {
            q.actor(&s);
        }
    }
    let steps = list(spec, &["steps", "messages"]);
    if steps.is_empty() {
        return Err("sequence needs `spec.steps` (or a `mermaid` string)".into());
    }
    for v in steps.iter().take(MAX_ITEMS) {
        let style = match val(v, &["style"]).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("async") => SStyle::Async,
            Some("reply" | "return") => SStyle::Reply,
            Some("note") => SStyle::Note,
            _ => SStyle::Sync,
        };
        let from = val(v, &["from"]).ok_or("each step needs `from`")?;
        let a = q.actor(&from);
        let b = val(v, &["to"]).map_or(a, |t| q.actor(&t));
        q.steps.push((a, b, val(v, &["label", "text"]).unwrap_or_default(), style));
    }
    Ok(q)
}

fn parse_mermaid_sequence(src: &str) -> Result<Seq, String> {
    let mut q = Seq::default();
    let mut alias: HashMap<String, String> = HashMap::new();
    for line in src.lines().map(|l| l.split("%%").next().unwrap_or("").trim()).filter(|l| !l.is_empty()).skip(1) {
        if let Some(rest) = line.strip_prefix("participant ").or_else(|| line.strip_prefix("actor ")) {
            let (id, label) = rest.split_once(" as ").map_or((rest.trim(), rest.trim()), |(i, l)| (i.trim(), l.trim()));
            alias.insert(id.to_string(), label.to_string());
            q.actor(label);
            continue;
        }
        let name = |a: &str, q: &mut Seq| {
            let a = a.trim().trim_start_matches(['+', '-']);
            q.actor(alias.get(a).map_or(a, String::as_str))
        };
        if let Some(rest) = line.strip_prefix("Note ").or_else(|| line.strip_prefix("note ")) {
            let (who, msg) = rest.split_once(':').ok_or("a Note needs `: text`")?;
            let who = who.trim().strip_prefix("over ").or_else(|| who.trim().strip_prefix("right of ")).or_else(|| who.trim().strip_prefix("left of ")).unwrap_or(who);
            let mut it = who.split(',');
            let a = name(it.next().unwrap_or(""), &mut q);
            let b = it.next().map_or(a, |x| name(x, &mut q));
            q.steps.push((a, b, clean_label(msg), SStyle::Note));
            continue;
        }
        let arrow = ["-->>", "->>", "--)", "-)", "-->", "->", "--x", "-x"].iter().find_map(|a| line.find(a).map(|p| (p, *a)));
        if let Some((p, arrow)) = arrow {
            let (from, rest) = (&line[..p], &line[p + arrow.len()..]);
            let (to, msg) = rest.split_once(':').unwrap_or((rest, ""));
            let style = if arrow.starts_with("--)") || arrow.starts_with("-)") {
                SStyle::Async
            } else if arrow.starts_with("--") {
                SStyle::Reply
            } else {
                SStyle::Sync
            };
            let (a, b) = (name(from, &mut q), name(to, &mut q));
            q.steps.push((a, b, clean_label(msg), style));
        }
        // loop / alt / opt / end / autonumber: ignored
    }
    if q.steps.is_empty() {
        return Err("the sequenceDiagram has no messages".into());
    }
    Ok(q)
}

fn sequence(q: &Seq, title: Option<&str>, sub: Option<&str>) -> Result<Diagram, String> {
    if q.actors.is_empty() || q.steps.is_empty() {
        return Err("the sequence has no actors or steps".into());
    }
    let widest = q.actors.iter().map(|a| tw(a, 13.0) + 36.0).fold(0.0, f64::max);
    let msg_need = q.steps.iter().filter(|s| s.3 != SStyle::Note).map(|s| (tw(&s.2, 11.0) + 50.0) / (s.0.abs_diff(s.1).max(1) as f64)).fold(0.0, f64::max);
    let cw = widest.max(msg_need.min(280.0)).max(150.0);
    let x = |i: usize| cw / 2.0 + i as f64 * cw;
    let top = 38.0;
    let mut y = top + 34.0;
    let mut rows = String::new();
    let mut ys = Vec::new();
    for (i, (a, b, label, style)) in q.steps.iter().enumerate() {
        let dl = delay(i + q.actors.len());
        let mut s = String::new();
        match style {
            SStyle::Note => {
                let (lo, hi) = (*a.min(b), *a.max(b));
                let w = ((x(hi) - x(lo)) + 120.0).max(tw(label, 10.5).min(300.0) + 24.0);
                let lines = wrap(label, (w / 6.3) as usize);
                let h = 14.0 + 15.0 * lines.len() as f64;
                let cx = (x(lo) + x(hi)) / 2.0;
                let _ = write!(s, r#"<g class="in" style="animation-delay:{dl:.2}s"><rect x="{}" y="{}" width="{}" height="{}" rx="6" fill="rgba(40,30,8,0.82)" stroke="{AMBER}" stroke-opacity="0.8"/>{}</g>"#, n(cx - w / 2.0), n(y - 10.0), n(w), n(h), lines_at(cx, y + 5.0, 10.5, 400, AMBER, "middle", &lines, 15.0));
                ys.push(y);
                y += h + 22.0;
            }
            _ => {
                let (xa, xb) = (x(*a), x(*b));
                let color = if *style == SStyle::Reply { MUTED } else { CYAN };
                let dash = if matches!(style, SStyle::Reply | SStyle::Async) { r#" stroke-dasharray="6 5""# } else { "" };
                let path = if a == b {
                    format!("M{} {} h40 v24 h-40", n(xa + 3.0), n(y))
                } else {
                    let dir = if xb > xa { 1.0 } else { -1.0 };
                    format!("M{} {} L{} {}", n(xa + dir * 13.0), n(y), n(xb - dir * 3.0), n(y))
                };
                let _ = write!(s, r#"<g><path class="ln" pathLength="1" style="animation-delay:{dl:.2}s" d="{path}" fill="none" stroke="{color}" stroke-width="1.6"{dash} marker-end="url(#ah)"/>"#);
                if *style != SStyle::Reply || a == b {
                    let _ = write!(s, r#"<circle r="2.8" fill="{CYAN}" filter="url(#glow)"><animateMotion dur="2.2s" begin="{:.1}s" repeatCount="indefinite" path="{path}"/></circle>"#, 1.0 + (i % 5) as f64 * 0.4);
                }
                let (lx, anchor, ly) = if a == b { (xa + 48.0, "start", y + 15.0) } else { ((xa + xb) / 2.0, "middle", y - 7.0) };
                s.push_str(&format!(r#"<g class="in" style="animation-delay:{dl:.2}s">{}</g>"#, text(lx, ly, 11.0, 500, INK, anchor, label)));
                let _ = write!(s, r#"<g class="in" style="animation-delay:{dl:.2}s"><circle cx="{}" cy="{}" r="9" fill="rgba(8,14,24,0.95)" stroke="{CYAN}" filter="url(#glow)"/>{}</g></g>"#, n(xa), n(y), text(xa, y + 3.5, 9.5, 700, CYAN, "middle", &(i + 1).to_string()));
                ys.push(y);
                y += if a == b { 52.0 } else { 46.0 };
            }
        }
        rows.push_str(&s);
    }
    let bottom = y;
    let mut body = String::new();
    for (i, a) in q.actors.iter().enumerate() {
        let w = (cw - 24.0).min(tw(a, 13.0) + 36.0).max(80.0);
        let _ = write!(body, r#"<line class="in" x1="{cx}" y1="{}" x2="{cx}" y2="{}" stroke="{CYAN}" stroke-opacity="0.3" stroke-dasharray="4 5"/><g class="in" style="animation-delay:{:.2}s"><rect x="{}" y="0" width="{}" height="{}" rx="8" fill="{GLASS}" stroke="{CYAN}" stroke-width="1.5" filter="url(#glow)"/>{}</g>"#, n(top), n(bottom), delay(i), n(x(i) - w / 2.0), n(w), n(top), text(x(i), 24.0, 13.0, 600, INK, "middle", a), cx = n(x(i)));
    }
    body.push_str(&rows);
    Ok(finish(&body, cw * q.actors.len() as f64 + if q.steps.iter().any(|s| s.0 == s.1 && s.3 != SStyle::Note && s.0 + 1 == q.actors.len()) { 120.0 } else { 0.0 }, bottom, title, sub))
}

// ---------------------------------------------------------------- timeline

fn timeline(spec: &Value, title: Option<&str>, sub: Option<&str>) -> Result<Diagram, String> {
    let events = list(spec, &["events", "items", "steps"]);
    if events.is_empty() {
        return Err("timeline needs `spec.events`".into());
    }
    struct Ev {
        date: Option<String>,
        title: Vec<String>,
        detail: Vec<String>,
        hl: bool,
    }
    let vertical = val(spec, &["orientation"]).is_some_and(|o| o.to_ascii_lowercase().starts_with('v'));
    let (tcols, dcols) = if vertical { (40, 52) } else { (20, 26) };
    let evs: Vec<Ev> = events
        .iter()
        .take(MAX_ITEMS)
        .map(|v| Ev {
            date: val(v, &["date", "step", "when", "time"]),
            title: wrap(&val(v, &["title", "label", "name"]).unwrap_or_default(), tcols),
            detail: val(v, &["detail", "text", "description"]).map(|d| wrap(&d, dcols)).unwrap_or_default(),
            hl: flag(v, "highlight"),
        })
        .collect();
    let height_of = |e: &Ev| 18.0 + if e.date.is_some() { 16.0 } else { 0.0 } + 16.0 * e.title.len() as f64 + 14.0 * e.detail.len() as f64;
    let mut body = String::new();
    let ev_svg = |e: &Ev, x: f64, y: f64, w: f64, h: f64, i: usize, body: &mut String| {
        let color = if e.hl { AMBER } else { CYAN };
        body.push_str(&card(x, y, w, h, color, i));
        let mut ty = y + 16.0;
        let mut t = String::new();
        if let Some(d) = &e.date {
            t.push_str(&text(x + 11.0, ty, 10.5, 600, color, "start", d));
            ty += 16.0;
        }
        t.push_str(&lines_at(x + 11.0, ty, 13.0, 600, INK, "start", &e.title, 16.0));
        ty += 16.0 * e.title.len() as f64;
        t.push_str(&lines_at(x + 11.0, ty - 1.0, 10.5, 400, MUTED, "start", &e.detail, 14.0));
        let _ = write!(body, r#"<g class="in" style="animation-delay:{:.2}s">{t}</g>"#, delay(i));
    };
    let node = |x: f64, y: f64, hl: bool, i: usize| {
        let c = if hl { AMBER } else { CYAN };
        format!(r#"<g class="in" style="animation-delay:{:.2}s"><circle cx="{}" cy="{}" r="9" fill="none" stroke="{c}" stroke-opacity="0.5"><animate attributeName="r" values="7;13;7" dur="2.6s" repeatCount="indefinite"/><animate attributeName="stroke-opacity" values="0.6;0;0.6" dur="2.6s" repeatCount="indefinite"/></circle><circle cx="{}" cy="{}" r="5.5" fill="{c}" filter="url(#glow)"/></g>"#, delay(i), n(x), n(y), n(x), n(y))
    };
    let (cw, ch);
    if vertical {
        let w = 360.0;
        let mut y = 4.0;
        let first = y + height_of(&evs[0]) / 2.0;
        let mut ys = Vec::new();
        for e in &evs {
            ys.push(y);
            y += height_of(e) + 14.0;
        }
        let last = ys.last().map_or(first, |l| l + height_of(&evs[evs.len() - 1]) / 2.0);
        let _ = write!(body, r#"<line class="ln" pathLength="1" x1="10" y1="{}" x2="10" y2="{}" stroke="{CYAN}" stroke-width="2" filter="url(#glow)"/>"#, n(first), n(last));
        for (i, e) in evs.iter().enumerate() {
            let h = height_of(e);
            ev_svg(e, 34.0, ys[i], w, h, i, &mut body);
            body.push_str(&node(10.0, ys[i] + h / 2.0, e.hl, i));
        }
        (cw, ch) = (34.0 + w + 4.0, y - 10.0);
    } else {
        let slot = 190.0;
        let cardw = 172.0;
        let above = evs.iter().step_by(2).map(height_of).fold(0.0, f64::max);
        let below = evs.iter().skip(1).step_by(2).map(height_of).fold(0.0, f64::max);
        let spine = above + 28.0;
        let width = slot * evs.len() as f64;
        let _ = write!(body, r#"<line class="ln" pathLength="1" x1="4" y1="{s}" x2="{}" y2="{s}" stroke="{CYAN}" stroke-width="2" filter="url(#glow)"/>"#, n(width - 4.0), s = n(spine));
        for (i, e) in evs.iter().enumerate() {
            let cx = slot * (i as f64 + 0.5);
            let h = height_of(e);
            let y = if i % 2 == 0 { spine - 26.0 - h } else { spine + 26.0 };
            let (l0, l1) = if i % 2 == 0 { (y + h, spine) } else { (spine, y) };
            let _ = write!(body, r#"<line class="in" x1="{c}" y1="{}" x2="{c}" y2="{}" stroke="{CYAN}" stroke-opacity="0.45"/>"#, n(l0), n(l1), c = n(cx));
            ev_svg(e, cx - cardw / 2.0, y, cardw, h, i, &mut body);
            body.push_str(&node(cx, spine, e.hl, i));
        }
        (cw, ch) = (width, spine + 26.0 + below.max(0.0) + 4.0);
    }
    Ok(finish(&body, cw, ch, title, sub))
}

// ---------------------------------------------------------------- mindmap

struct MNode {
    label: Vec<String>,
    sub: Option<String>,
    depth: usize,
    kids: Vec<usize>,
    leaves: usize,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    ang: f64,
    r: f64,
    parent: Option<usize>,
}

fn mm_add(arena: &mut Vec<MNode>, v: &Value, depth: usize, parent: Option<usize>) -> usize {
    let label = val(v, &["label", "title", "name"]).or_else(|| v.as_str().map(str::to_string)).unwrap_or_default();
    let lines = wrap(&label, if depth == 0 { 16 } else { 20 });
    let sub = val(v, &["sub", "detail"]);
    let mut w = lines.iter().map(|l| tw(l, if depth == 0 { 14.0 } else { 12.0 })).fold(0.0, f64::max) + 28.0;
    if let Some(s) = &sub {
        w = w.max(tw(&wrap(s, 26)[0], 10.0) + 28.0);
    }
    let h = 16.0 + 16.0 * lines.len() as f64 + if sub.is_some() { 14.0 } else { 0.0 };
    arena.push(MNode { label: lines, sub, depth, kids: Vec::new(), leaves: 1, x: 0.0, y: 0.0, w: w.max(70.0), h, ang: 0.0, r: 0.0, parent });
    let me = arena.len() - 1;
    if depth < 3 {
        for c in list(v, &["children", "nodes"]) {
            if arena.len() >= 60 {
                break;
            }
            let k = mm_add(arena, c, depth + 1, Some(me));
            arena[me].kids.push(k);
        }
    }
    let leaves: usize = arena[me].kids.iter().map(|k| arena[*k].leaves).sum();
    arena[me].leaves = leaves.max(1);
    me
}

fn mm_place(a: &mut [MNode], i: usize, a0: f64, a1: f64, radii: &[f64]) {
    let ang = (a0 + a1) / 2.0;
    let r = radii[a[i].depth];
    (a[i].ang, a[i].r) = (ang, r);
    (a[i].x, a[i].y) = (r * ang.cos(), r * ang.sin());
    let total = a[i].leaves as f64;
    let mut at = a0;
    for k in a[i].kids.clone() {
        let span = (a1 - a0) * a[k].leaves as f64 / total;
        mm_place(a, k, at, at + span, radii);
        at += span;
    }
}

fn mindmap(spec: &Value, title: Option<&str>, sub: Option<&str>) -> Result<Diagram, String> {
    let root = if spec["root"].is_object() { &spec["root"] } else { spec };
    if val(root, &["label", "title", "name"]).is_none() && list(root, &["children", "nodes"]).is_empty() {
        return Err("mindmap needs `spec.root` ({ label, children })".into());
    }
    let mut arena = Vec::new();
    mm_add(&mut arena, root, 0, None);
    let leaves = arena[0].leaves;
    let r1 = 150.0 + 7.0 * leaves.min(24) as f64;
    mm_place(&mut arena, 0, -PI, PI, &[0.0, r1, r1 + 190.0, r1 + 350.0]);
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for m in &arena {
        x0 = x0.min(m.x - m.w / 2.0);
        y0 = y0.min(m.y - m.h / 2.0);
        x1 = x1.max(m.x + m.w / 2.0);
        y1 = y1.max(m.y + m.h / 2.0);
    }
    let mut body = String::new();
    for (i, m) in arena.iter().enumerate() {
        let Some(p) = m.parent else { continue };
        let pr = arena[p].r;
        let (cx, cy) = (pr * m.ang.cos(), pr * m.ang.sin());
        let _ = write!(body, r#"<path class="ln" pathLength="1" style="animation-delay:{:.2}s" d="M{} {} Q{} {} {} {}" fill="none" stroke="{CYAN2}" stroke-width="{}" stroke-opacity="0.85"/>"#, delay(i), n(arena[p].x), n(arena[p].y), n(cx), n(cy), n(m.x), n(m.y), if m.depth == 1 { "1.8" } else { "1.2" });
    }
    for (i, m) in arena.iter().enumerate() {
        let (stroke, size) = if m.depth == 0 { (CYAN, 14.0) } else if m.depth == 1 { (CYAN2, 12.0) } else { (MUTED, 11.0) };
        let glow = if m.depth == 0 { r#" filter="url(#glow)""# } else { "" };
        let rx = if m.depth == 0 { m.h / 2.0 } else { 9.0 };
        let top = m.y - (16.0 * m.label.len() as f64 + if m.sub.is_some() { 14.0 } else { 0.0 }) / 2.0 + 12.0;
        let _ = write!(body, r#"<g class="in" style="animation-delay:{:.2}s"><rect x="{}" y="{}" width="{}" height="{}" rx="{}" fill="{GLASS}" stroke="{stroke}" stroke-width="{}"{glow}/>{}"#, delay(i + 1), n(m.x - m.w / 2.0), n(m.y - m.h / 2.0), n(m.w), n(m.h), n(rx), if m.depth == 0 { "2.2" } else { "1.3" }, lines_at(m.x, top, size, 600, INK, "middle", &m.label, 16.0));
        if let Some(s) = &m.sub {
            body.push_str(&text(m.x, top + 16.0 * m.label.len() as f64 - 1.0, 10.0, 400, MUTED, "middle", &wrap(s, 26)[0]));
        }
        body.push_str("</g>");
    }
    let mg = 6.0;
    let body = format!(r#"<g transform="translate({} {})">{body}</g>"#, n(mg - x0), n(mg - y0));
    Ok(finish(&body, x1 - x0 + 2.0 * mg, y1 - y0 + 2.0 * mg, title, sub))
}

// ---------------------------------------------------------------- layers

fn layers(spec: &Value, title: Option<&str>, sub: Option<&str>) -> Result<Diagram, String> {
    let ls = list(spec, &["layers"]);
    if ls.is_empty() {
        return Err("layers needs `spec.layers`".into());
    }
    let (w, left) = (620.0, 58.0);
    let inner = w - left - 14.0;
    let mut body = String::new();
    let mut y = 0.0;
    for (i, l) in ls.iter().take(14).enumerate() {
        let name = val(l, &["name", "title", "label"]).unwrap_or_default();
        let detail = val(l, &["detail", "sub"]).map(|d| wrap(&d, 70)).unwrap_or_default();
        let color = accent(val(l, &["accent"]).as_deref());
        let items: Vec<String> = l["items"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string).or_else(|| val(v, &["label", "name"]))).take(24).collect()).unwrap_or_default();
        // pill flow
        let (mut px, mut py) = (0.0, 0.0);
        let mut pills = Vec::new();
        for it in &items {
            let pw = tw(it, 11.0) + 20.0;
            if px > 0.0 && px + pw > inner {
                px = 0.0;
                py += 28.0;
            }
            pills.push((px, py, pw, it));
            px += pw + 8.0;
        }
        let pills_h = if pills.is_empty() { 0.0 } else { py + 24.0 };
        let h = 38.0 + 15.0 * detail.len() as f64 + if pills.is_empty() { 0.0 } else { pills_h + 6.0 };
        let dl = delay(i);
        let _ = write!(body, r#"<g class="in" style="animation-delay:{dl:.2}s"><rect x="{}" y="{}" width="{}" height="{}" rx="10" fill="{GLASS}" stroke="{color}" stroke-opacity="0.7" stroke-width="1.3"/><rect x="{}" y="{}" width="3" height="{}" rx="1.5" fill="{color}" filter="url(#glow)"/>"#, n(left - 10.0), n(y), n(w - left + 10.0), n(h), n(left - 10.0), n(y + 8.0), n(h - 16.0));
        let _ = write!(body, r#"<text x="2" y="{}" font-size="11" font-family="ui-monospace,Menlo,monospace" fill="{color}">{}</text>"#, n(y + h / 2.0 + 4.0), esc(&format!("L{:02}", ls.len().min(14) - i)));
        for k in 0..4 {
            let _ = write!(body, r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{color}" stroke-opacity="0.5"/>"#, n(40.0), n(y + 8.0 + k as f64 * (h - 16.0) / 3.0), n(if k % 3 == 0 { 50.0 } else { 46.0 }), n(y + 8.0 + k as f64 * (h - 16.0) / 3.0));
        }
        body.push_str(&text(left + 6.0, y + 23.0, 14.0, 700, INK, "start", &name));
        body.push_str(&lines_at(left + 6.0, y + 39.0, 11.0, 400, MUTED, "start", &detail, 15.0));
        let base = y + 38.0 + 15.0 * detail.len() as f64 - if detail.is_empty() { 14.0 } else { 0.0 };
        for (px, py, pw, it) in pills {
            let _ = write!(body, r#"<rect x="{}" y="{}" width="{}" height="21" rx="10.5" fill="rgba(94,231,255,0.07)" stroke="{color}" stroke-opacity="0.55"/>{}"#, n(left + 6.0 + px), n(base + py - 8.0), n(pw), text(left + 6.0 + px + pw / 2.0, base + py + 6.0, 11.0, 500, INK, "middle", it));
        }
        body.push_str("</g>");
        y += h + 10.0;
    }
    Ok(finish(&body, w, y - 10.0, title, sub))
}

// ---------------------------------------------------------------- comparison

fn tone(t: Option<&str>) -> &'static str {
    match t.map(str::to_ascii_lowercase).as_deref() {
        Some("good" | "green" | "positive") => GREEN,
        Some("warn" | "warning" | "amber") => AMBER,
        Some("bad" | "red" | "negative") => RED,
        _ => INK,
    }
}

fn comparison(spec: &Value, title: Option<&str>, sub: Option<&str>) -> Result<Diagram, String> {
    let cols = list(spec, &["columns", "options"]);
    if cols.is_empty() {
        return Err("comparison needs `spec.columns`".into());
    }
    let cols = &cols[..cols.len().min(5)];
    let (cw, gap) = (232.0, 14.0);
    let items: Vec<&[Value]> = cols.iter().map(|c| list(c, &["items", "rows"])).collect();
    let rows = items.iter().map(|i| i.len().min(24)).max().unwrap_or(0);
    let cell = |c: usize, r: usize| -> (Vec<String>, Vec<String>, Option<String>) {
        items[c].get(r).map_or((vec![], vec![], None), |v| (wrap(&val(v, &["label", "name"]).unwrap_or_default(), 32), wrap(&val(v, &["value", "text"]).unwrap_or_default(), 24), val(v, &["tone"])))
    };
    let row_h: Vec<f64> = (0..rows).map(|r| (0..cols.len()).map(|c| { let (l, v, _) = cell(c, r); 14.0 * l.len() as f64 + 17.0 * v.len() as f64 + 12.0 }).fold(0.0, f64::max)).collect();
    let head_h = 58.0;
    let total_h = head_h + row_h.iter().sum::<f64>() + 10.0;
    let mut body = String::new();
    for (c, col) in cols.iter().enumerate() {
        let x = c as f64 * (cw + gap);
        let hl = flag(col, "highlight");
        let color = if hl { AMBER } else { CYAN };
        let dl = delay(c * 2);
        let _ = write!(body, r#"<g class="in" style="animation-delay:{dl:.2}s"><rect x="{}" y="0" width="{}" height="{}" rx="11" fill="{GLASS}" stroke="{color}" stroke-width="{}" stroke-opacity="0.9"{}/>"#, n(x), n(cw), n(total_h), if hl { "1.8" } else { "1.2" }, if hl { r#" filter="url(#glow)""# } else { "" });
        body.push_str(&text(x + cw / 2.0, 24.0, 14.0, 700, color, "middle", &val(col, &["title", "name"]).unwrap_or_default()));
        if let Some(s) = val(col, &["subtitle", "sub"]) {
            body.push_str(&text(x + cw / 2.0, 42.0, 10.5, 400, MUTED, "middle", &wrap(&s, 36)[0]));
        }
        let mut y = head_h;
        let _ = write!(body, r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{color}" stroke-opacity="0.4"/>"#, n(x + 12.0), n(y - 4.0), n(x + cw - 12.0), n(y - 4.0));
        for (r, rh) in row_h.iter().enumerate() {
            let (l, v, t) = cell(c, r);
            body.push_str(&lines_at(x + 14.0, y + 12.0, 10.5, 400, MUTED, "start", &l, 14.0));
            body.push_str(&lines_at(x + 14.0, y + 12.0 + 14.0 * l.len() as f64 + 3.0, 13.0, 600, tone(t.as_deref()), "start", &v, 17.0));
            y += rh;
            if r + 1 < rows {
                let _ = write!(body, r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{CYAN}" stroke-opacity="0.12"/>"#, n(x + 12.0), n(y - 2.0), n(x + cw - 12.0), n(y - 2.0));
            }
        }
        body.push_str("</g>");
    }
    Ok(finish(&body, cols.len() as f64 * cw + (cols.len() - 1) as f64 * gap, total_h, title, sub))
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok(kind: &str, spec: Value) -> Diagram {
        let d = render(kind, &spec, Some("T"), None).unwrap_or_else(|e| panic!("{kind}: {e}"));
        assert!(d.html.contains("<svg") && d.html.contains("</svg>"), "{kind}");
        assert!(d.width > 200.0 && d.height > 80.0, "{kind} size {}x{}", d.width, d.height);
        assert!(d.html.contains("background:transparent"));
        d
    }

    #[test]
    fn flowchart_structured_td_and_lr() {
        let spec = json!({ "nodes": [{ "id": "a", "label": "API", "kind": "core" }, { "id": "b", "label": "DB", "kind": "data", "sub": "pg" }, { "id": "c", "label": "Ok?", "kind": "decision" }], "edges": [{ "from": "a", "to": "b", "label": "SQL", "style": "animated" }, { "from": "b", "to": "c", "style": "dashed" }, { "from": "c", "to": "a" }], "direction": "TD" });
        let td = ok("flowchart", spec.clone());
        assert!(td.html.contains("animateMotion") && td.html.contains("SQL"));
        let mut lr = spec;
        lr["direction"] = json!("LR");
        let lr = ok("flowchart", lr);
        assert!(lr.width > td.width && lr.height < td.height);
    }

    #[test]
    fn mermaid_flowchart_shapes_edges_subgraph() {
        let src = "flowchart LR\n  A[Client] -->|HTTP| B(API)\n  B --> C{Valid?}\n  C -.-> D[(DB)]\n  C ==> E((Core))\n  subgraph Backend\n    F([Ext]) --> B\n  end";
        let g = parse_mermaid_flow(src).unwrap();
        assert!(!g.td);
        assert_eq!(g.nodes.len(), 6);
        let kind = |id: &str| g.nodes[g.index[id]].kind;
        assert_eq!((kind("C"), kind("D"), kind("E"), kind("F")), (NKind::Decision, NKind::Data, NKind::Core, NKind::External));
        assert_eq!(g.edges[0].label.as_deref(), Some("HTTP"));
        assert_eq!(g.edges[2].style, EStyle::Dashed);
        assert_eq!(g.edges[3].style, EStyle::Animated);
        assert_eq!(g.nodes[g.index["F"]].group.as_deref(), Some("Backend"));
        let d = ok("mermaid", json!({ "mermaid": src }));
        assert!(d.html.contains("BACKEND"));
        ok("flowchart", json!(src));
    }

    #[test]
    fn mermaid_text_edge_label_chain_and_state() {
        let g = parse_mermaid_flow("graph TD\nA -- yes --> B --> C").unwrap();
        assert!(g.td && g.edges.len() == 2 && g.edges[0].label.as_deref() == Some("yes"));
        let s = parse_mermaid_flow("stateDiagram-v2\n[*] --> Idle\nIdle --> Busy : go\nBusy --> [*]").unwrap();
        assert_eq!(s.nodes.len(), 4);
        assert_eq!(s.edges[1].label.as_deref(), Some("go"));
        ok("mermaid", json!({ "mermaid": "stateDiagram-v2\n[*] --> Idle\nIdle --> [*]" }));
        assert!(render("mermaid", &json!({}), None, None).is_err());
        assert!(parse_mermaid_flow("pie\n a").is_err());
    }

    #[test]
    fn sequence_structured_and_mermaid() {
        let d = ok("sequence", json!({ "actors": ["User", "API"], "steps": [{ "from": "User", "to": "API", "label": "login" }, { "from": "API", "to": "User", "label": "token", "style": "reply" }, { "from": "API", "label": "audit", "style": "note" }, { "from": "API", "to": "API", "label": "self" }] }));
        assert!(d.html.contains("login"));
        let q = parse_mermaid_sequence("sequenceDiagram\nparticipant U as User\nparticipant S\nU->>S: hi\nS-->>U: yo\nU-)S: ping\nNote over U,S: both\nloop x\nend").unwrap();
        assert_eq!(q.actors, ["User", "S"]);
        assert_eq!(q.steps.iter().map(|s| s.3).collect::<Vec<_>>(), [SStyle::Sync, SStyle::Reply, SStyle::Async, SStyle::Note]);
        ok("mermaid", json!({ "mermaid": "sequenceDiagram\nA->>B: x" }));
        ok("sequence", json!({ "mermaid": "sequenceDiagram\nA->>B: x" }));
        assert!(render("sequence", &json!({ "steps": [] }), None, None).is_err());
    }

    #[test]
    fn timeline_both_orientations() {
        let spec = json!({ "events": [{ "date": "1969", "title": "Moon", "detail": "Apollo 11", "highlight": true }, { "step": 2, "title": "Mars" }, { "title": "Beyond" }] });
        let h = ok("timeline", spec.clone());
        let mut v = spec;
        v["orientation"] = json!("vertical");
        let v = ok("timeline", v);
        assert!(h.width > v.width && v.height > h.height);
        assert!(h.html.contains(AMBER));
        assert!(render("timeline", &json!({}), None, None).is_err());
    }

    #[test]
    fn mindmap_radial() {
        let d = ok("mindmap", json!({ "root": { "label": "Rust", "children": [{ "label": "Safety", "children": [{ "label": "Borrowck" }, { "label": "Types" }] }, { "label": "Speed" }, { "label": "Tools", "sub": "cargo" }] } }));
        assert!(d.html.contains("Borrowck") && d.html.contains("<path"));
        assert!(render("mindmap", &json!({}), None, None).is_err());
    }

    #[test]
    fn layers_and_comparison() {
        let d = ok("layers", json!({ "layers": [{ "name": "UI", "detail": "views", "items": ["gpui", "cards"] }, { "name": "Core", "accent": "amber" }] }));
        assert!(d.html.contains("gpui") && d.html.contains(AMBER));
        let c = ok("comparison", json!({ "columns": [{ "title": "A", "items": [{ "label": "speed", "value": "fast", "tone": "good" }] }, { "title": "B", "highlight": true, "subtitle": "x", "items": [{ "label": "speed", "value": "slow", "tone": "bad" }] }] }));
        assert!(c.html.contains(GREEN) && c.html.contains(RED));
        assert!(c.width > 480.0);
        assert!(render("comparison", &json!({ "columns": [] }), None, None).is_err());
    }

    #[test]
    fn escapes_everything() {
        let evil = "<script>alert(1)</script>\"&'";
        let specs = [
            ("flowchart", json!({ "nodes": [{ "id": "a", "label": evil, "sub": evil }], "edges": [] })),
            ("sequence", json!({ "actors": [evil], "steps": [{ "from": evil, "to": "x", "label": evil }] })),
            ("timeline", json!({ "events": [{ "date": evil, "title": evil, "detail": evil }] })),
            ("mindmap", json!({ "root": { "label": evil, "children": [{ "label": evil }] } })),
            ("layers", json!({ "layers": [{ "name": evil, "detail": evil, "items": [evil] }] })),
            ("comparison", json!({ "columns": [{ "title": evil, "items": [{ "label": evil, "value": evil }] }] })),
        ];
        for (k, s) in specs {
            let d = render(k, &s, Some(evil), Some(evil)).unwrap();
            assert!(!d.html.contains("<script>"), "{k}");
            assert!(d.html.contains("&lt;script&gt;"), "{k}");
        }
        assert_eq!(esc("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&#39;");
    }

    #[test]
    fn size_grows_with_content_and_unknown_kind_fails() {
        let few = ok("layers", json!({ "layers": [{ "name": "A" }] }));
        let many = ok("layers", json!({ "layers": [{ "name": "A" }, { "name": "B" }, { "name": "C" }] }));
        assert!(many.height > few.height);
        assert!(render("pie", &json!({}), None, None).is_err());
    }
}
