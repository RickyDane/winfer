//! Paired machines as this one sees them (docs/plans/winfer-connect.md): what each is and how it's
//! doing (`machine.get`, asked while something shows it), its link's round trips over time, and
//! the pieces every surface shows a machine with: its icon, the chip, the card, the sparklines.

use super::settings_kit::alpha;
use super::*;
use crate::theme::{SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, T_SM, T_XS};
use gpui_kit::component::tooltip::Tooltip;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Instant;
use winfer_connect::PeerView;
use winfer_connect::pairing::Kind;
use winfer_core::cloud::identity::Identity;

/// Samples kept of each link's round trip and each machine's CPU: five minutes at one per tick.
pub(super) const KEEP: usize = 120;
const TICK: Duration = Duration::from_millis(2500);
/// How often a machine is asked how it's doing while something shows it, and otherwise.
const ASK_WATCHED: Duration = Duration::from_secs(5);
const ASK_IDLE: Duration = Duration::from_secs(60);
/// A surface that shows machines keeps them watched this long after it was last drawn.
const WATCH_FOR: Duration = Duration::from_secs(4);
/// How long a link stays down before that's said (a blip isn't).
const GONE_AFTER: Duration = Duration::from_secs(10);
/// Unanswered asks before a machine counts as one from before `machine.get`.
const SILENT_AFTER: u8 = 3;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
    pub plugged: bool,
    pub minutes: Option<u32>,
}

/// How a machine is doing, as it last said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub cpus: u32,
    pub load: Option<f64>,
    /// Percent of all cores, when it measures it (winfer 0.49 and later).
    pub cpu: Option<f32>,
    /// (used, total) bytes.
    pub mem: Option<(f64, f64)>,
    pub disk: Option<(f64, f64)>,
    pub uptime: Option<u64>,
    pub battery: Option<Battery>,
}

impl Stats {
    pub fn parse(v: &Value) -> Option<Stats> {
        if !v.is_object() {
            return None;
        }
        let pair = |used: &str, total: &str| Some((v[used].as_f64()?, v[total].as_f64().filter(|t| *t > 0.0)?));
        let battery = &v["battery"];
        Some(Stats {
            cpus: v["cpus"].as_u64().unwrap_or(1).max(1) as u32,
            load: v["load"].as_f64(),
            cpu: v["cpu"].as_f64().map(|c| c as f32),
            mem: pair("memUsed", "memTotal"),
            disk: pair("diskUsed", "diskTotal"),
            uptime: v["uptime"].as_u64(),
            battery: battery["percent"].as_u64().map(|p| Battery {
                percent: p.min(100) as u8,
                charging: battery["charging"] == true,
                plugged: battery["plugged"] == true,
                minutes: battery["minutes"].as_u64().map(|m| m as u32),
            }),
        })
    }

    /// CPU use in percent: measured, else the load spread over the cores.
    pub fn cpu_pct(&self) -> Option<f32> {
        self.cpu.or_else(|| self.load.map(|l| (l / self.cpus as f64 * 100.0).min(100.0) as f32))
    }

    pub fn mem_pct(&self) -> Option<f32> {
        self.mem.map(|(u, t)| (u / t * 100.0) as f32)
    }

    pub fn disk_pct(&self) -> Option<f32> {
        self.disk.map(|(u, t)| (u / t * 100.0) as f32)
    }
}

/// What a machine is: its system and winfer, and how it's doing.
#[derive(Clone, Debug, Default)]
pub struct MachineInfo {
    pub version: String,
    /// `macos`, `linux`, `windows`.
    pub os: String,
    /// "macOS 26.1".
    pub os_name: String,
    pub arch: String,
    pub form: Option<String>,
    pub stats: Option<Stats>,
    /// What it can do that an older winfer can't.
    pub caps: Vec<String>,
    /// Whose server it is, at a provider winfer knows.
    pub cloud: Option<Identity>,
}

impl MachineInfo {
    pub fn parse(v: &Value) -> MachineInfo {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        MachineInfo { version: s("version"), os: s("os"), os_name: s("osName"), arch: s("arch"), form: v["form"].as_str().map(str::to_string), stats: Stats::parse(&v["stats"]), caps: v["caps"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect(), cloud: Identity::parse(&v["cloud"]) }
    }

    /// "macOS 26.1 · arm64".
    pub fn system(&self) -> String {
        let os = if self.os_name.is_empty() { os_label(&self.os) } else { self.os_name.clone() };
        let arch = match self.arch.as_str() {
            "aarch64" => "arm64".to_string(),
            "x86_64" => "x64".to_string(),
            a => a.to_string(),
        };
        [os, arch].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
    }
}

/// Adds what's known of a machine to its row on a phone. How it's doing only while it's there to say so.
fn phone_details(mut row: Value, m: &MachineView, [working, waiting, threads]: [usize; 3]) -> Value {
    let info = m.info.as_ref();
    let stats = info.and_then(|i| i.stats.as_ref()).filter(|_| m.up());
    let pair = |p: Option<(f64, f64)>| p.map(|(used, total)| json!([used, total]));
    row["system"] = json!(info.map(MachineInfo::system).filter(|s| !s.is_empty()));
    row["version"] = json!(info.map(|i| i.version.clone()).filter(|v| !v.is_empty()));
    row["update"] = json!(m.update);
    row["cpu"] = json!(stats.and_then(Stats::cpu_pct).map(f32::round));
    row["memory"] = json!(stats.and_then(|s| pair(s.mem)));
    row["disk"] = json!(stats.and_then(|s| pair(s.disk)));
    (row["threads"], row["working"], row["waiting"]) = (json!(threads), json!(working), json!(waiting));
    row
}

fn os_label(os: &str) -> String {
    match os {
        "macos" => "macOS".into(),
        "linux" => "Linux".into(),
        "windows" => "Windows".into(),
        o => o.to_string(),
    }
}

/// One paired machine's live readings.
#[derive(Default)]
pub struct Live {
    pub info: Option<MachineInfo>,
    /// When `info` was read.
    pub read_at: Option<Instant>,
    pub rtt: VecDeque<f32>,
    pub cpu: VecDeque<f32>,
    asked: Option<Instant>,
    unanswered: u8,
    /// It never answers `machine.get`: a winfer from before it.
    pub silent: bool,
    /// When its link last came up or went down (ms since the epoch).
    pub up_since: Option<u64>,
    was_up: bool,
    /// Its link was up this session, and it was then said to have gone (for the toasts).
    seen_up: bool,
    said_gone: bool,
}

#[derive(Default)]
pub struct Machines {
    pub peers: HashMap<String, Live>,
    /// This machine's own reading, for its page.
    pub me: Option<MachineInfo>,
    pub me_cpu: VecDeque<f32>,
    me_reading: bool,
    me_read_at: Option<Instant>,
    ticking: bool,
    /// When something last drew live machine numbers.
    watched_at: Option<Instant>,
}

impl Machines {
    pub fn watched(&self) -> bool {
        self.watched_at.is_some_and(|t| t.elapsed() < WATCH_FOR)
    }
}

/// Whether a machine can be reached now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Up,
    /// The relay is there, the machine isn't (yet).
    Waiting,
    Offline,
}

/// Everything known of one paired machine, for drawing it.
#[derive(Clone, Debug)]
pub struct MachineView {
    pub peer: String,
    pub name: String,
    pub server: bool,
    pub reach: Reach,
    /// "LAN" or "Relay" while up.
    pub via: Option<&'static str>,
    pub rtt: Option<u32>,
    pub last_seen: Option<u64>,
    pub error: Option<String>,
    pub relay_connected: bool,
    pub created_at: u64,
    pub notify: bool,
    pub memory: bool,
    /// The Secrets plugin's vault syncs with it.
    pub secrets: bool,
    pub info: Option<MachineInfo>,
    /// A newer winferd it found, and whether it runs in Docker (servers).
    pub update: Option<String>,
    pub docker: bool,
    pub up_since: Option<u64>,
}

impl MachineView {
    pub fn up(&self) -> bool {
        self.reach == Reach::Up
    }

    pub fn form(&self) -> Option<&str> {
        self.info.as_ref().and_then(|i| i.form.as_deref())
    }

    pub fn stats(&self) -> Option<&Stats> {
        self.info.as_ref().and_then(|i| i.stats.as_ref())
    }

    pub fn icon(&self) -> Icon {
        machine_icon(self.form(), &self.name, self.server)
    }

    /// "LAN · 4 ms", "Waiting for it", "Offline · seen 5 min ago".
    pub fn link_text(&self, now: u64) -> String {
        match self.reach {
            Reach::Up => {
                let via = self.via.unwrap_or("LAN");
                self.rtt.map_or(via.to_string(), |ms| format!("{via} · {ms} ms"))
            }
            Reach::Waiting => self.last_seen.map_or("Waiting for it".into(), |t| format!("Waiting · seen {}", super::settings_harness::ago(t as f64, now as f64))),
            Reach::Offline => self.last_seen.map_or("Offline".into(), |t| format!("Offline · seen {}", super::settings_harness::ago(t as f64, now as f64))),
        }
    }

    /// The short form for tight places: "4 ms", "waiting", "offline".
    pub fn link_short(&self) -> String {
        match self.reach {
            Reach::Up => self.rtt.map_or(self.via.unwrap_or("online").to_string(), |ms| format!("{ms} ms")),
            Reach::Waiting => "waiting".into(),
            Reach::Offline => "offline".into(),
        }
    }
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// A machine's icon: a server's, else by what computer it said it is, else (an older winfer, or
/// offline) by what its name says.
pub(crate) fn machine_icon(form: Option<&str>, name: &str, server: bool) -> Icon {
    if server {
        return Icon::new(IconName::Server);
    }
    match form.or_else(|| winfer_core::machine::mac_form(name)) {
        Some("laptop") => Icon::new(IconName::Laptop),
        Some("mac-studio") => Icon::empty().path("devices/mac-studio.svg"),
        Some("mac-mini") => Icon::empty().path("devices/mac-mini.svg"),
        Some("mac-pro") => Icon::new(IconName::PcCase),
        _ => Icon::new(IconName::Monitor),
    }
}

pub(super) fn reach_color(reach: Reach, c: Colors) -> Hsla {
    match reach {
        Reach::Up => c.success,
        Reach::Waiting => c.warning,
        Reach::Offline => c.subtle,
    }
}

/// A meter's fill: the accent, amber from 75 %, red from 90 %.
pub(super) fn level_color(pct: f32, c: Colors) -> Hsla {
    if pct >= 90.0 {
        c.danger
    } else if pct >= 75.0 {
        c.warning
    } else {
        c.accent
    }
}

pub(super) fn gb(bytes: f64) -> String {
    if bytes >= 1e12 {
        format!("{:.1} TB", bytes / 1e12)
    } else if bytes >= 100e9 {
        format!("{:.0} GB", bytes / 1e9)
    } else {
        format!("{:.1} GB", bytes / 1e9)
    }
}

/// "12 d 4 h", "3 h 10 min", "8 min".
pub(super) fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d} d {h} h")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else {
        format!("{m} min")
    }
}

/// "5 h 3 min left", "charging", "on power".
pub(super) fn battery_text(b: &Battery) -> String {
    match (b.charging, b.plugged, b.minutes) {
        (true, _, Some(m)) => format!("charging · full in {}", short_minutes(m)),
        (true, _, None) => "charging".into(),
        (false, true, _) => "on power".into(),
        (false, false, Some(m)) => format!("{} left", short_minutes(m)),
        (false, false, None) => "on battery".into(),
    }
}

fn short_minutes(m: u32) -> String {
    if m >= 60 { format!("{} h {} min", m / 60, m % 60) } else { format!("{m} min") }
}

/// What a link's path is called: on this network, directly (a VPN, a public address) or by the relay.
pub(super) fn via_name(via: &str) -> &'static str {
    match via {
        "lan" => "LAN",
        "direct" => "Direct",
        _ => "Relay",
    }
}

/// A paired machine by name from the connection alone (no Root at hand): its icon, link and
/// the short form of it.
pub(super) fn peer_glance(name: &str) -> Option<(Icon, Reach, String)> {
    let connect = crate::connect::get()?;
    let p = connect.status().peers.into_iter().find(|p| p.name == name)?;
    let reach = match p.link.via {
        Some(_) => Reach::Up,
        None if p.link.relay_connected => Reach::Waiting,
        None => Reach::Offline,
    };
    let short = match (p.link.via, p.link.rtt_ms) {
        (Some(_), Some(ms)) => format!("{ms} ms"),
        (Some(via), None) => via_name(via).into(),
        (None, _) if reach == Reach::Waiting => "waiting".into(),
        _ => "offline".into(),
    };
    Some((machine_icon(None, name, p.kind == Kind::Server), reach, short))
}

/// A machine named inline (a picker's detail line, a header): its icon with the link's dot, the
/// name and, when known, the round trip.
pub(super) fn machine_line(c: Colors, name: &str, icon_size: f32) -> Div {
    let glance = peer_glance(name);
    let (icon, reach, short) = match glance {
        Some((i, r, s)) => (i, Some(r), Some(s)),
        None => (machine_icon(None, name, false), None, None),
    };
    div().flex().items_center().gap(SP_2).min_w_0()
        .child(div().relative().flex_shrink_0().child(icon.size(px(icon_size)))
            .children(reach.map(|r| div().absolute().right(px(-2.0)).bottom(px(-1.0)).size(px(5.0)).rounded_full().bg(reach_color(r, c)))))
        .child(div().min_w_0().truncate().child(name.to_string()))
        .children(short.map(|s| div().flex_shrink_0().text_color(c.subtle).child(format!("· {s}"))))
}

/// A slim meter track.
pub(super) fn meter(c: Colors, pct: f32, color: Hsla, h: f32) -> Div {
    let pct = pct.clamp(0.0, 100.0);
    div().h(px(h)).w_full().rounded_full().bg(c.active).overflow_hidden()
        .child(div().h_full().rounded_full().bg(color).w(relative(pct / 100.0)))
}

/// A line (and the area under it) over `values`, scaled to `max` (or their own top).
pub(super) fn sparkline(values: Vec<f32>, max: Option<f32>, color: Hsla, fill: bool) -> impl IntoElement {
    canvas(|_, _, _| {}, move |bounds, _, window, _| {
        if values.len() < 2 {
            return;
        }
        let top = max.unwrap_or_else(|| values.iter().cloned().fold(1.0, f32::max) * 1.2).max(0.001);
        let n = values.len() as f32 - 1.0;
        let x = |i: usize| bounds.origin.x + bounds.size.width * (i as f32 / n);
        let y = |v: f32| bounds.origin.y + bounds.size.height * (1.0 - (v / top).clamp(0.0, 1.0)) - px(0.75);
        let bottom = bounds.origin.y + bounds.size.height;
        let mut area = PathBuilder::fill();
        let mut line = PathBuilder::stroke(px(1.5));
        for (i, v) in values.iter().enumerate() {
            let p = point(x(i), y(*v));
            if i == 0 {
                area.move_to(p);
                line.move_to(p);
            } else {
                area.line_to(p);
                line.line_to(p);
            }
        }
        area.line_to(point(x(values.len() - 1), bottom));
        area.line_to(point(x(0), bottom));
        area.close();
        if fill && let Ok(path) = area.build() {
            window.paint_path(path, alpha(color, 0.14));
        }
        if let Ok(path) = line.build() {
            window.paint_path(path, color);
        }
    })
    .size_full()
}

/// How big a [`chip`] is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChipSize {
    /// The header's, level with the buttons next to it.
    Md,
    Xs,
    Sm,
}

/// The one way a machine is named across the app: its kind of computer with a status dot, its
/// name, and (when it helps) the round trip.
pub(super) fn chip(c: Colors, m: &MachineView, size: ChipSize, show_link: bool) -> Div {
    let link = show_link && m.reach != Reach::Offline;
    pill(c, Some(&m.name), m.icon(), Some(m.reach), size)
        .when(link, |d| d.child(div().flex_shrink_0().font_weight(FontWeight::NORMAL).text_color(c.subtle).child(m.link_short())))
}

/// The pill itself: the computer's icon with the link's dot (none when the machine isn't paired),
/// then its name (unless the pill goes without).
fn pill(c: Colors, name: Option<&str>, icon: Icon, reach: Option<Reach>, size: ChipSize) -> Div {
    let (h, text, glyph, dot, gap, pad) = match size {
        ChipSize::Xs => (18.0, 10.5, 10.5, 5.5, 5.0, 7.0),
        ChipSize::Sm => (20.0, 11.5, 12.0, 6.0, 6.0, 8.0),
        ChipSize::Md => (24.0, 11.5, 13.0, 6.5, 7.0, 9.0),
    };
    div().flex_shrink_0().flex().items_center().gap(px(gap)).h(px(h)).px(px(pad)).rounded_full()
        .border_1().border_color(c.border_strong).bg(c.raised).text_size(px(text)).font_weight(FontWeight::MEDIUM).whitespace_nowrap()
        .text_color(if reach.is_none_or(|r| r == Reach::Up) { c.fg } else { c.muted })
        .child(div().relative().flex_shrink_0().child(icon.size(px(glyph)).text_color(c.muted))
            .children(reach.map(|r| div().absolute().right(px(-2.5)).bottom(px(-1.5)).size(px(dot)).rounded_full().border_1().border_color(c.raised).bg(reach_color(r, c)))))
        .children(name.map(|n| div().min_w_0().truncate().child(n.to_string())))
}

/// The pill of a machine known by its name only (task cards, sub-agent rows, toasts, the file
/// viewer); hovering it shows the machine's card.
pub(crate) fn named_pill(id: impl Into<ElementId>, name: &str, c: Colors) -> Stateful<Div> {
    let (icon, reach) = match peer_glance(name) {
        Some((icon, reach, _)) => (icon, Some(reach)),
        None => (machine_icon(None, name, false), None),
    };
    with_card(pill(c, Some(name), icon, reach, ChipSize::Xs).id(id), name, c)
}

/// A machine's tile: its icon in a hairline square, with the status dot on its corner.
pub(super) fn tile(c: Colors, m: &MachineView, size: f32) -> Div {
    device_tile(c, m.icon(), Some(m.reach), size)
}

pub(super) fn device_tile(c: Colors, icon: Icon, reach: Option<Reach>, size: f32) -> Div {
    let glyph = (size * 0.46).round();
    let dot = (size * 0.27).clamp(7.0, 12.0);
    let dim = reach.is_some_and(|r| r != Reach::Up);
    div().relative().flex_shrink_0().size(px(size)).rounded(px((size * 0.26).round())).border_1().border_color(c.border_strong).flex().items_center().justify_center()
        .child(icon.size(px(glyph)).text_color(if dim { c.subtle } else { c.muted }))
        .when_some(reach, |d, r| d.child(div().absolute().right(px(-3.0)).bottom(px(-3.0)).size(px(dot)).rounded_full().border_2().border_color(c.panel).bg(reach_color(r, c))))
}

/// "● 3 working  ● 1 needs you  ● 2 done" for a machine's sessions.
pub(super) fn sessions_line(c: Colors, (working, input, done, total): (usize, usize, usize, usize), size: Pixels) -> Div {
    let item = |color: Hsla, text: String, fg: Hsla| div().flex().items_center().gap(SP_2).flex_shrink_0().text_color(fg).child(div().size(px(6.0)).rounded_full().bg(color)).child(text);
    let mut row = div().flex().items_center().gap(SP_5).text_size(size).min_w_0().overflow_hidden();
    if working > 0 {
        row = row.child(item(c.accent, format!("{working} working"), c.muted));
    }
    if input > 0 {
        row = row.child(item(c.warning, format!("{input} need{} you", if input == 1 { "s" } else { "" }), c.warning));
    }
    if done > 0 {
        row = row.child(item(c.success, format!("{done} done"), c.muted));
    }
    let idle = total.saturating_sub(working + input + done);
    if idle > 0 {
        row = row.child(item(c.subtle, format!("{idle} idle"), c.muted));
    }
    if total == 0 {
        row = row.child(div().text_color(c.subtle).child("No sessions"));
    }
    row
}

impl Root {
    /// Every paired machine, as known now.
    pub(super) fn machine_views(&self) -> Vec<MachineView> {
        let Some(connect) = crate::connect::get() else { return Vec::new() };
        connect.status().peers.iter().map(|p| self.machine_view_of(p)).collect()
    }

    pub(super) fn machine_view(&self, peer: &str) -> Option<MachineView> {
        let connect = crate::connect::get()?;
        connect.status().peers.iter().find(|p| p.peer_id == peer).map(|p| self.machine_view_of(p))
    }

    /// A paired machine by its name (as the sidebar and threads name it).
    pub(super) fn machine_view_named(&self, name: &str) -> Option<MachineView> {
        let connect = crate::connect::get()?;
        connect.status().peers.iter().find(|p| p.name == name).map(|p| self.machine_view_of(p))
    }

    fn machine_view_of(&self, p: &PeerView) -> MachineView {
        let live = self.connect.machines.peers.get(&p.peer_id);
        let mirror = self.connect.mirrors.get(&p.peer_id);
        let server = mirror.and_then(|m| m.server.as_ref());
        // What it said itself; a winferd from before `machine.get` says it in its mirror.
        let info = live.and_then(|l| l.info.clone()).or_else(|| server.map(|s| MachineInfo { version: s.version.clone(), os: s.os.clone(), os_name: String::new(), arch: s.arch.clone(), form: None, stats: s.stats.clone(), caps: Vec::new(), cloud: None }));
        let reach = match p.link.via {
            Some(_) => Reach::Up,
            None if p.link.relay_connected => Reach::Waiting,
            None => Reach::Offline,
        };
        MachineView {
            peer: p.peer_id.clone(),
            name: p.name.clone(),
            server: p.kind == Kind::Server,
            reach,
            via: p.link.via.map(via_name),
            rtt: p.link.rtt_ms,
            last_seen: p.last_seen,
            error: p.link.error.clone(),
            relay_connected: p.link.relay_connected,
            created_at: p.created_at,
            notify: p.notify,
            memory: p.memory,
            secrets: p.vaults.iter().any(|v| v == "secrets"),
            info,
            update: self.updates_of(&p.peer_id).and_then(|r| r.winfer.latest),
            docker: server.is_some_and(|s| s.docker),
            up_since: live.and_then(|l| l.up_since),
        }
    }

    /// The machines paired with this one, for a phone's list (`machines.get`).
    pub(super) fn phone_machines(&self) -> Value {
        let status = crate::connect::get().map(|c| c.status());
        let on = status.as_ref().is_some_and(|s| s.enabled);
        let items: Vec<Value> = status.map(|s| s.peers).unwrap_or_default().iter().map(|p| {
            let m = self.machine_view_of(p);
            let (working, waiting, _, threads) = self.machine_sessions(&p.peer_id);
            phone_details(crate::connect::phone_row(p), &m, [working, waiting, threads])
        }).collect();
        json!({ "t": "machines", "on": on, "items": items })
    }

    /// A surface that shows live machine numbers calls this while it's drawn: they're then
    /// asked for often and repainted.
    pub(super) fn watch_machines(&mut self, cx: &mut Context<Self>) {
        self.connect.machines.watched_at = Some(Instant::now());
        self.machines_tick(cx);
    }

    /// Starts sampling the links and asking the machines how they're doing (once).
    pub(super) fn machines_tick(&mut self, cx: &mut Context<Self>) {
        if self.connect.machines.ticking {
            return;
        }
        self.connect.machines.ticking = true;
        winfer_core::machine::warm();
        cx.spawn(async move |this, cx| {
            loop {
                let go = this.update(cx, |this, cx| {
                    this.sample_machines(cx);
                    true
                });
                if !matches!(go, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(TICK).await;
            }
        })
        .detach();
    }

    fn sample_machines(&mut self, cx: &mut Context<Self>) {
        let Some(connect) = crate::connect::get() else { return };
        // Development aid: the sidebar on one machine's threads (`WINFER_NATIVE_MACHINE_FILTER=<name>`).
        #[cfg(debug_assertions)]
        {
            static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if let Ok(name) = std::env::var("WINFER_NATIVE_MACHINE_FILTER")
                && connect.status().peers.iter().any(|p| p.name == name)
                && !ONCE.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                self.sidebar.filter_workspace = Some(super::threads::machine_key(&name));
                cx.notify();
            }
        }
        let watched = self.connect.machines.watched();
        let every = if watched { ASK_WATCHED } else { ASK_IDLE };
        let peers = connect.status().peers;
        let now = now_ms();
        let mut ask = Vec::new();
        for p in &peers {
            let live = self.connect.machines.peers.entry(p.peer_id.clone()).or_default();
            let up = p.link.via.is_some();
            if up != live.was_up {
                live.was_up = up;
                live.up_since = Some(now);
            }
            if !up {
                live.rtt.clear();
                continue;
            }
            if let Some(ms) = p.link.rtt_ms {
                push(&mut live.rtt, ms as f32);
            }
            if live.silent || live.asked.is_some_and(|t| t.elapsed() < every) {
                continue;
            }
            if live.asked.is_some() && live.read_at.is_none_or(|r| live.asked.is_some_and(|a| r < a)) {
                live.unanswered = live.unanswered.saturating_add(1);
                live.silent = live.unanswered >= SILENT_AFTER;
            }
            live.asked = Some(Instant::now());
            ask.push(p.peer_id.clone());
        }
        self.connect.machines.peers.retain(|id, _| peers.iter().any(|p| &p.peer_id == id));
        for peer in ask {
            self.connect_request(&peer, json!({"t": "machine.get"}), None);
        }
        self.machine_updates_tick(cx);
        // This machine's own numbers, while its page shows them.
        let m = &mut self.connect.machines;
        if watched && !m.me_reading && m.me_read_at.is_none_or(|t| t.elapsed() >= ASK_WATCHED) {
            m.me_reading = true;
            let version = env!("CARGO_PKG_VERSION");
            cx.spawn(async move |this, cx| {
                let info = cx.background_executor().spawn(async move { winfer_core::machine::info(version) }).await;
                let _ = this.update(cx, |this, cx| {
                    let m = &mut this.connect.machines;
                    let info = MachineInfo::parse(&info);
                    if let Some(cpu) = info.stats.as_ref().and_then(Stats::cpu_pct) {
                        push(&mut m.me_cpu, cpu);
                    }
                    m.me = Some(info);
                    m.me_reading = false;
                    m.me_read_at = Some(Instant::now());
                    cx.notify();
                });
            })
            .detach();
        }
        if watched {
            cx.notify();
        }
    }

    /// A paired machine's link came up or went: say so when it went (and stayed gone a while)
    /// after being up, and when it's back after that.
    pub(super) fn machine_link_changed(&mut self, peer: &str, up: bool, cx: &mut Context<Self>) {
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "A paired machine".into());
        let live = self.connect.machines.peers.entry(peer.to_string()).or_default();
        if up {
            live.seen_up = true;
            if std::mem::take(&mut live.said_gone) {
                self.toast(format!("{name} is back"), cx);
            }
            self.forget_cloud_check(peer);
            return;
        }
        if !live.seen_up {
            return;
        }
        let peer = peer.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GONE_AFTER).await;
            let _ = this.update(cx, |this, cx| {
                if crate::connect::get().is_some_and(|c| c.is_up(&peer)) {
                    return;
                }
                let Some(live) = this.connect.machines.peers.get_mut(&peer) else { return };
                if !live.said_gone {
                    live.said_gone = true;
                    this.toast(format!("{name} went offline. Its sessions show again once it's back."), cx);
                }
            });
        })
        .detach();
    }

    /// A machine's answer to `machine.get`.
    pub(super) fn on_machine_info(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let info = MachineInfo::parse(msg);
        self.machine_runs(peer, &info.version, cx);
        if let Some(who) = &info.cloud {
            self.link_cloud_server(peer, who, cx);
        }
        let live = self.connect.machines.peers.entry(peer.to_string()).or_default();
        if let Some(cpu) = info.stats.as_ref().and_then(Stats::cpu_pct) {
            push(&mut live.cpu, cpu);
        }
        live.info = Some(info);
        live.read_at = Some(Instant::now());
        live.unanswered = 0;
        live.silent = false;
        if self.connect.machines.watched() {
            cx.notify();
        }
    }

    /// Another machine asking how this one is doing.
    pub(super) fn answer_machine_get(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let (peer, id) = (peer.to_string(), msg["id"].clone());
        cx.background_executor()
            .spawn(async move {
                let mut info = winfer_core::machine::info(env!("CARGO_PKG_VERSION"));
                info["id"] = id;
                crate::connect::send(&peer, info);
            })
            .detach();
    }

    /// A machine's chip that opens its card on hover and its menu on click.
    pub(super) fn machine_chip(&self, m: &MachineView, size: ChipSize, show_link: bool, id: impl Into<ElementId>, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let card = self.machine_card_view(m, c, cx);
        let peer = m.peer.clone();
        chip(c, m, size, show_link).id(id).cursor_pointer().hover(move |d| d.bg(c.hover))
            .hoverable_tooltip(move |_, cx| card.open(cx))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                cx.stop_propagation();
                let items = super::menu::with_icons(this.machine_menu(&peer, None));
                if !items.is_empty() {
                    this.open_menu(e.position(), None, items, cx);
                }
            }))
    }

    /// The tooltip naming a machine where a full card would be too much.
    pub(super) fn machine_tip(&self, m: &MachineView) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let mut lines = vec![m.name.clone(), m.link_text(now_ms())];
        if let Some(s) = m.stats() {
            let mut parts = Vec::new();
            if let Some(cpu) = s.cpu_pct() {
                parts.push(format!("CPU {cpu:.0}%"));
            }
            if let Some((u, t)) = s.mem {
                parts.push(format!("memory {}/{}", gb(u).trim_end_matches(" GB"), gb(t)));
            }
            if let Some(p) = s.disk_pct() {
                parts.push(format!("disk {p:.0}%"));
            }
            if !parts.is_empty() {
                lines.push(parts.join(" · "));
            }
        }
        let tip = lines.join("\n");
        move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
    }

    /// The card a machine's chip shows on hover: what it is, its link, its numbers, its sessions
    /// and what can be started there.
    pub(super) fn machine_card_view(&self, m: &MachineView, c: Colors, cx: &mut Context<Self>) -> MachineCard {
        let sessions = self.machine_sessions(&m.peer);
        let providers = self.connect.mirrors.get(&m.peer).map(|mi| mi.providers.iter().map(|(id, _)| id.clone()).collect()).unwrap_or_default();
        let rtt: Vec<f32> = self.connect.machines.peers.get(&m.peer).map(|l| l.rtt.iter().rev().take(40).rev().cloned().collect()).unwrap_or_default();
        MachineCard { root: cx.entity().downgrade(), m: m.clone(), c, sessions, providers, rtt, closed: false }
    }

    /// A machine's sessions: (working, needing you, done, all of them).
    pub(super) fn machine_sessions(&self, peer: &str) -> (usize, usize, usize, usize) {
        use crate::model::AgentStatus as S;
        let Some(mirror) = self.connect.mirrors.get(peer) else { return (0, 0, 0, 0) };
        let live: Vec<_> = mirror.panes.iter().filter(|p| !p.archived && !p.orchestrator).collect();
        let (mut w, mut n, mut d) = (0, 0, 0);
        for p in &live {
            match p.status {
                S::Working => w += 1,
                S::NeedsInput => n += 1,
                S::Done => d += 1,
                _ => {}
            }
        }
        (w, n, d, live.len())
    }

    /// Opens Settings → WinferConnect on a machine.
    pub(super) fn open_machine(&mut self, peer: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.connect_page.selected = Some(peer.to_string());
        self.open_settings_page("connect", window, cx);
    }
}

fn push(q: &mut VecDeque<f32>, v: f32) {
    q.push_back(v);
    while q.len() > KEEP {
        q.pop_front();
    }
}

/// The hover card of a machine (a view, so a tooltip can hold it).
#[derive(Clone)]
pub struct MachineCard {
    root: WeakEntity<Root>,
    m: MachineView,
    c: Colors,
    sessions: (usize, usize, usize, usize),
    providers: Vec<String>,
    rtt: Vec<f32>,
    /// Something on it was clicked: it draws nothing until the tooltip goes with the pointer.
    closed: bool,
}

impl MachineCard {
    fn close(&mut self, cx: &mut Context<Self>) {
        self.closed = true;
        cx.notify();
    }

    /// The card as a hover popover's view, kept current while it's up.
    pub(super) fn open(&self, cx: &mut App) -> AnyView {
        let card = self.clone();
        cx.new(|cx| {
            cx.spawn(async move |this, cx| {
                while this.update(cx, |this: &mut MachineCard, cx| this.reread(cx)).is_ok() {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
            })
            .detach();
            card
        })
        .into()
    }

    /// Takes the machine as it's known now, and has its numbers asked for often.
    fn reread(&mut self, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        let (peer, c) = (self.m.peer.clone(), self.c);
        let fresh = self.root.update(cx, |root, cx| {
            root.watch_machines(cx);
            let m = root.machine_view(&peer)?;
            Some(root.machine_card_view(&m, c, cx))
        });
        if let Ok(Some(fresh)) = fresh {
            *self = fresh;
            cx.notify();
        }
    }
}

/// The app's Root, for chips drawn without its context (a thread's transcript, a toast).
struct RootRef(WeakEntity<Root>);

impl Global for RootRef {}

pub(super) fn set_root(root: WeakEntity<Root>, cx: &mut App) {
    cx.set_global(RootRef(root));
}

/// The header pill's trailing part: how busy its CPU is.
fn pill_load(c: Colors, pct: f32) -> Div {
    let track = div().w(px(24.0)).child(meter(c, pct, level_color(pct, c), 3.0));
    div().flex().items_center().gap(px(6.0))
        .child(div().w(px(1.0)).h(px(11.0)).mr(px(1.0)).bg(c.border_strong))
        .child(track)
        .child(div().min_w(px(26.0)).text_size(px(10.5)).text_color(c.subtle).group_hover("thread-hdr-machine", move |d| d.text_color(c.fg)).child(format!("{pct:.0}%")))
}

impl Root {
    /// The pill of the machine a thread runs on: its computer, and its load while it's up. Its
    /// name is on the card (or the tooltip) under the pointer.
    pub(super) fn header_machine_pill(&mut self, name: &str, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = "thread-hdr-machine";
        let Some(m) = self.machine_view_named(name) else {
            let tip = SharedString::from(name.to_string());
            return pill(c, None, machine_icon(None, name, false), None, ChipSize::Md).id(id)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        };
        // Its load is on screen: keep it asked for.
        self.watch_machines(cx);
        let load = m.stats().filter(|_| m.up()).and_then(Stats::cpu_pct);
        let el = pill(c, None, m.icon(), Some(m.reach), ChipSize::Md)
            .children(load.map(|p| pill_load(c, p)))
            .id(id)
            .group(id);
        with_card(el, name, c)
    }
}

/// Adds the machine's card on hover, when a paired machine has this name.
pub(super) fn with_card(el: Stateful<Div>, name: &str, c: Colors) -> Stateful<Div> {
    if !crate::connect::get().is_some_and(|connect| connect.status().peers.iter().any(|p| p.name == name)) {
        return el;
    }
    let name = name.to_string();
    el.hover(move |d| d.bg(c.hover)).hoverable_tooltip(move |_, cx| {
        let card = cx.try_global::<RootRef>().and_then(|r| r.0.upgrade()).and_then(|root| {
            root.update(cx, |root, cx| {
                let m = root.machine_view_named(&name)?;
                Some(root.machine_card_view(&m, c, cx))
            })
        });
        match card {
            Some(card) => card.open(cx),
            None => cx.new(|_| gpui::Empty).into(),
        }
    })
}

impl Render for MachineCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.closed {
            return div().into_any_element();
        }
        let (c, m) = (self.c, &self.m);
        let now = now_ms();
        let stats = m.stats().cloned();
        let sub = m.info.as_ref().map(|i| {
            let sys = i.system();
            if i.version.is_empty() { sys } else { format!("{sys} · winfer {}", i.version) }
        }).unwrap_or_else(|| if m.server { "Server".into() } else { "Desktop".into() });
        let cell = |k: &str, v: String, pct: Option<f32>| div().flex_1().min_w_0().flex().flex_col().gap(SP_1).text_size(T_XS).text_color(c.subtle)
            .child(k.to_string())
            .child(div().text_size(T_SM).text_color(c.fg).truncate().child(v))
            .children(pct.map(|p| meter(c, p, level_color(p, c), 3.0).mt(SP_1)));
        let numbers = stats.filter(|_| m.up()).map(|s| {
            div().flex().gap(SP_6).px(SP_6).pb(SP_6)
                .children(s.cpu_pct().map(|p| cell("CPU", format!("{p:.0}%"), Some(p))))
                .children(s.mem.map(|(u, t)| cell("Memory", format!("{} / {}", gb(u).trim_end_matches(" GB"), gb(t)), Some((u / t * 100.0) as f32))))
                .children(s.disk.map(|(u, t)| cell("Disk", format!("{} free", gb(t - u)), Some((u / t * 100.0) as f32))))
        });
        let act = |id: &'static str, icon: IconName, label: &'static str, cx: &mut Context<Self>| {
            let (root, peer) = (self.root.clone(), m.peer.clone());
            div().id(id).flex_1().flex().flex_col().items_center().gap(SP_1).py(SP_3).rounded(px(7.0)).cursor_pointer().text_size(px(10.5)).text_color(c.muted)
                .hover(move |d| d.bg(c.active).text_color(c.fg))
                .child(Icon::new(icon).size(px(15.0)))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close(cx);
                    let peer = peer.clone();
                    let _ = root.update(cx, |root, cx| root.machine_card_action(id, &peer, window, cx));
                }))
        };
        let up = m.up();
        div().w(px(330.0)).flex().flex_col().rounded(px(12.0)).border_1().border_color(c.border_strong).bg(c.float).shadow_lg().overflow_hidden().text_size(T_SM).text_color(c.fg)
            .child(div().flex().items_center().gap(SP_5).p(SP_6)
                .child(tile(c, m, 36.0))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(SP_1)
                    .child(div().flex().items_center().gap(SP_3).child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(m.name.clone()))
                        .when(m.server, |d| d.child(super::settings_kit::badge(c.muted, "Server"))))
                    .child(div().truncate().text_size(T_XS).text_color(c.subtle).child(sub)))
                .child(div().flex_shrink_0().flex().flex_col().items_end().gap(SP_2)
                    .child(link_pill(c, m, now))
                    .when(up && self.rtt.len() > 1, |d| d.child(div().w(px(64.0)).h(px(14.0)).child(sparkline(self.rtt.clone(), None, c.success, true))))))
            .children(numbers)
            .when(!up, |d| d.child(div().px(SP_6).pb(SP_6).text_size(T_XS).text_color(if m.error.is_some() { c.danger } else { c.subtle }).child(m.error.clone().unwrap_or_else(|| "Its sessions show again once it's back.".into()))))
            .child(div().flex().items_center().gap(SP_4).px(SP_6).py(SP_4).border_t_1().border_color(c.border)
                .child(sessions_line(c, self.sessions, T_XS).flex_1())
                .child(div().flex().items_center().gap(px(5.0)).children(self.providers.iter().filter(|p| p.as_str() != "shell").take(6).map(|p| crate::ui::code_pickers::mark(c, p, 13.0, 1.0)))))
            .when(up, |d| d.child(div().flex().gap(SP_1).p(SP_3).border_t_1().border_color(c.border)
                .child(act("card-thread", IconName::MessageSquare, "New thread", cx))
                .child(act("card-terminal", IconName::SquareTerminal, "Terminal", cx))
                .child(act("card-browser", IconName::Globe, "Browser", cx))
                .child(act("card-files", IconName::Folder, "Files", cx))))
            .child({
                let (root, peer) = (self.root.clone(), m.peer.clone());
                let text = match (&m.update, m.info.as_ref().and_then(|i| i.stats.as_ref()).and_then(|s| s.uptime)) {
                    (Some(v), _) => format!("{} {v} is out", if m.server { "winferd" } else { "winfer" }),
                    (None, Some(up)) if m.up() => format!("Up {}", uptime(up)),
                    _ => format!("Paired {}", super::settings_harness::ago(m.created_at as f64, now as f64)),
                };
                div().flex().items_center().gap(SP_3).px(SP_6).py(SP_4).border_t_1().border_color(c.border).text_size(T_XS).text_color(c.subtle)
                    .child(Icon::new(if m.update.is_some() { IconName::CircleArrowUp } else { IconName::Clock }).size(px(12.0)))
                    .child(div().flex_1().child(text))
                    .child(div().id("card-details").debug_selector(|| "card-details".into()).cursor_pointer().text_color(c.accent).hover(|d| d.opacity(0.8)).child("Details →")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close(cx);
                            let peer = peer.clone();
                            let _ = root.update(cx, |root, cx| root.open_machine(&peer, window, cx));
                        })))
            })
            .into_any_element()
    }
}

/// "● LAN · 4 ms" on a soft green, or the waiting / offline state.
pub(super) fn link_pill(c: Colors, m: &MachineView, now: u64) -> Div {
    let (bg, fg) = match m.reach {
        Reach::Up => (alpha(c.success, 0.13), c.fg),
        _ => (c.active, c.muted),
    };
    div().flex_shrink_0().flex().items_center().gap(SP_3).h(px(22.0)).px(SP_5).rounded_full().bg(bg).text_size(T_XS).text_color(fg).whitespace_nowrap()
        .child(div().size(px(7.0)).rounded_full().bg(reach_color(m.reach, c)))
        .child(m.link_text(now))
}

impl Root {
    fn machine_card_action(&mut self, what: &str, peer: &str, window: &mut Window, cx: &mut Context<Self>) {
        let first_ws = self.connect.mirrors.get(peer).and_then(|m| m.workspaces.iter().find(|w| w.0 != crate::model::NO_PROJECT_WORKSPACE_ID).map(|w| w.0.clone()));
        match what {
            "card-thread" => self.open_new_thread(first_ws, window, cx),
            "card-terminal" => self.remote_new_pane(peer, first_ws, Some("shell".into()), cx),
            "card-browser" => self.show_remote_browser(peer, first_ws.as_deref(), cx),
            "card-files" => self.browse_remote_files(peer, None, window, cx),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MachineCard, MachineInfo, MachineView, Reach, Stats, battery_text, uptime, phone_details};
    use serde_json::{Value, json};
    use std::time::Duration;

    struct Chip(MachineCard);

    impl gpui_kit::Render for Chip {
        fn render(&mut self, _: &mut gpui_kit::Window, _: &mut gpui_kit::Context<Self>) -> impl gpui_kit::IntoElement {
            use gpui_kit::{InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
            let card = self.0.clone();
            div().size_full().child(div().id("chip").debug_selector(|| "chip".into()).w(px(80.0)).h(px(20.0)).hoverable_tooltip(move |_, cx| card.open(cx)))
        }
    }

    #[gpui_kit::test]
    fn a_click_on_the_card_puts_it_away(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{Modifiers, VisualTestContext, point, px};
        cx.update(gpui_kit::component::init);
        let m = MachineView {
            peer: "p".into(), name: "Laptop".into(), server: false, reach: Reach::Up, via: Some("LAN"), rtt: Some(4), last_seen: None, error: None,
            relay_connected: true, created_at: 0, notify: false, memory: false, secrets: false, info: None, update: None, docker: false, up_since: None,
        };
        let card = MachineCard { root: gpui_kit::WeakEntity::new_invalid(), m, c: crate::theme::colors("dark"), sessions: (0, 0, 0, 0), providers: Vec::new(), rtt: Vec::new(), closed: false };
        let (_, vcx) = cx.add_window_view(|_, _| Chip(card));
        // Lets the tooltip's delays pass, then draws.
        fn settle(vcx: &mut VisualTestContext) {
            vcx.executor().advance_clock(Duration::from_secs(2));
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        fn hover_chip(vcx: &mut VisualTestContext) {
            let chip = vcx.debug_bounds("chip").expect("chip drawn");
            vcx.simulate_mouse_move(chip.center(), None, Modifiers::none());
            settle(vcx);
        }
        settle(vcx);
        hover_chip(vcx);
        let details = vcx.debug_bounds("card-details").expect("card opens on hover");
        vcx.simulate_mouse_move(details.center(), None, Modifiers::none());
        settle(vcx);
        assert!(vcx.debug_bounds("card-details").is_some(), "the card stays under the pointer");

        vcx.simulate_click(details.center(), Modifiers::none());
        settle(vcx);
        assert!(vcx.debug_bounds("card-details").is_none(), "the card goes with the click");

        vcx.simulate_mouse_move(point(px(900.0), px(700.0)), None, Modifiers::none());
        settle(vcx);
        hover_chip(vcx);
        assert!(vcx.debug_bounds("card-details").is_some(), "the next hover opens it again");
    }

    #[test]
    fn parses_what_a_machine_says() {
        let v: Value = serde_json::from_str(r#"{"t": "machine", "version": "0.49.0", "os": "macos", "osName": "macOS 26.1", "arch": "aarch64", "form": "laptop",
            "stats": {"cpus": 12, "load": 3.1, "cpu": 26.4, "memTotal": 36e9, "memUsed": 18e9, "diskTotal": 1e12, "diskUsed": 6.8e11, "uptime": 266400,
                "battery": {"percent": 72, "charging": false, "plugged": false, "minutes": 303}}}"#).unwrap();
        let info = MachineInfo::parse(&v);
        assert_eq!(info.system(), "macOS 26.1 · arm64");
        let s = info.stats.unwrap();
        assert_eq!(s.cpu_pct(), Some(26.4));
        assert_eq!(s.mem_pct().map(f32::round), Some(50.0));
        assert_eq!(s.disk_pct().map(f32::round), Some(68.0));
        assert_eq!(s.battery.as_ref().map(|b| b.percent), Some(72));
        assert_eq!(battery_text(s.battery.as_ref().unwrap()), "5 h 3 min left");
        assert_eq!(uptime(266400), "3 d 2 h");
    }

    #[test]
    fn a_phone_gets_the_numbers_only_of_a_machine_thats_there() {
        let info = MachineInfo::parse(&json!({"version": "0.50.0", "os": "linux", "osName": "Debian 13", "arch": "x86_64", "stats": {"cpus": 4, "cpu": 12.6, "memTotal": 8e9, "memUsed": 2e9}}));
        let view = |reach| MachineView { peer: "p".into(), name: "box".into(), server: true, reach, via: None, rtt: None, last_seen: None, error: None, relay_connected: true, created_at: 0, notify: true, memory: true, secrets: false, info: Some(info.clone()), update: Some("0.51.0".into()), docker: false, up_since: None };
        let up = phone_details(json!({"id": "p"}), &view(Reach::Up), [1, 0, 3]);
        assert_eq!(up, json!({"id": "p", "system": "Debian 13 · x64", "version": "0.50.0", "update": "0.51.0", "cpu": 13.0, "memory": [2e9, 8e9], "disk": null, "threads": 3, "working": 1, "waiting": 0}));
        let off = phone_details(json!({"id": "p"}), &view(Reach::Offline), [0, 0, 3]);
        assert!(off["cpu"].is_null() && off["memory"].is_null() && off["system"] == "Debian 13 · x64", "{off}");
    }

    #[test]
    fn an_older_server_says_load_only() {
        let s = Stats::parse(&json!({"cpus": 8, "load": 1.2, "memTotal": 16e9, "memUsed": 4e9, "uptime": 60})).unwrap();
        assert_eq!(s.cpu_pct(), Some(15.0));
        assert_eq!(s.disk, None);
        assert_eq!(uptime(60), "1 min");
    }
}
