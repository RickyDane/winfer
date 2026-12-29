//! Update checks and installs, the "What's new" dialog and Settings → Updates (port of
//! `features/updates/updater.ts`, `WhatsNew.tsx` and the update footer of `SettingsModal.tsx`).

use crate::theme::{T_MD, T_SM, T_XS};
use super::commands::{Command, Toast, ToastKind};
use super::*;
use crate::backend;
use crate::updates::{self, Channel, Feed, Release, ReleaseChanges};
use crate::voice::{CONDUCTOR, HomePane, home_pane};
use gpui_kit::component::text::TextView;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use winfer_core::remote_updates::{self, Winfer};

const FIRST_CHECK: Duration = Duration::from_secs(10);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

#[derive(Clone)]
pub(super) struct Available {
    pub version: String,
    /// This platform's signed bundle.
    pub bundle: updates::Bundle,
    /// The release page, to download it by hand when installing fails.
    pub page: String,
    pub notes: Vec<ReleaseChanges>,
}

/// An install's download so far: bytes received and the total (0 while unknown).
#[derive(Default)]
pub(super) struct Progress {
    got: AtomicU64,
    total: AtomicU64,
}

/// The orchestrators' (and so voice's) tool to update this app.
pub(super) const UPDATE_APP: &str = "update_app";
/// How long all has to be quiet (the turn over, nothing being said) before a restart `update_app`
/// asked for, and the longest it waits for that.
const RESTART_QUIET: Duration = Duration::from_secs(4);
const RESTART_WAIT: Duration = Duration::from_secs(120);
const MAX_LISTED: usize = 10;

/// What the channel's feed has for this build.
enum Lookup {
    UpToDate,
    /// A newer version, without a build for this platform.
    NoBuild(String),
    Available(Available),
}

/// `releases` (for the notes) is only asked for when there's an update.
fn look_up(feed: Option<Feed>, current: &str, releases: impl FnOnce() -> Vec<Release>) -> Lookup {
    let Some(feed) = feed else { return Lookup::UpToDate };
    let Some(bundle) = updates::offered(&feed, current) else {
        let newer = updates::compare_versions(&feed.version, current) == std::cmp::Ordering::Greater;
        return if newer { Lookup::NoBuild(feed.version) } else { Lookup::UpToDate };
    };
    let notes = updates::releases_between(&releases(), Some(current), &feed.version);
    Lookup::Available(Available { page: updates::release_page(&feed.version), version: feed.version, bundle, notes })
}

/// Asks the channel's feed (blocking).
fn find_update(channel: Channel, current: &str) -> Result<Lookup, String> {
    // The notes come from the releases list; an update without them is still an update.
    Ok(look_up(updates::fetch_feed(channel)?, current, || updates::fetch_releases().unwrap_or_default()))
}

pub(super) fn update_app_tool() -> Value {
    json!({ "name": UPDATE_APP, "description": "Update the winfer desktop app you run in (not a paired machine: that's update_machines). check: current version, channel, the newest version on offer and what changed. install: download, verify and install it, then restart winfer, which stops the agents in panes: ask the user to confirm first.", "inputSchema": { "type": "object", "properties": {
        "action": { "type": "string", "enum": ["check", "install"] },
        "confirmed": { "type": "boolean", "description": "install: true only after the user said yes to restarting winfer" },
    }, "required": ["action"] } })
}

/// What an `update_app` call does, decided before anything is fetched.
#[derive(Debug, PartialEq)]
enum Gate {
    Check,
    Install,
    Reply(Result<String, String>),
}

fn gate(args: &Value, dev: bool, installing: bool, stops: &str) -> Gate {
    match args["action"].as_str() {
        Some("check") => Gate::Check,
        Some("install") if dev => Gate::Reply(Err("Can't install: this is a development build, and those don't update themselves.".into())),
        Some("install") if installing => Gate::Reply(Err("An update is already being installed; winfer restarts when it's done.".into())),
        Some("install") if super::voice_tools::needs_confirmation(UPDATE_APP, args) => Gate::Reply(Ok(format!("Not done: installing restarts winfer. {stops} Tell the user that, ask, and call again with confirmed: true once they said yes."))),
        Some("install") => Gate::Install,
        _ => Gate::Reply(Err("action must be check or install.".into())),
    }
}

fn check_text(found: &Lookup, current: &str, channel: Channel) -> String {
    let have = format!("winfer {current}, {} channel", channel_name(channel));
    match found {
        Lookup::UpToDate => format!("{have}: up to date."),
        Lookup::NoBuild(v) => format!("{have}: {v} is out, but it has no build for this platform ({}), so it can't be installed here.", updates::platform()),
        Lookup::Available(a) => {
            let changes: Vec<&str> = a.notes.iter().flat_map(|r| r.changes.iter().map(String::as_str)).collect();
            let mut out = format!("{have}: {} is available.", a.version);
            if changes.is_empty() {
                out.push_str(" No release notes.");
            } else {
                out.push_str(" Changes since your version:");
                for c in changes.iter().take(MAX_LISTED) {
                    out.push_str(&format!("\n- {c}"));
                }
                if changes.len() > MAX_LISTED {
                    out.push_str(&format!("\n- …and {} more", changes.len() - MAX_LISTED));
                }
            }
            out
        }
    }
}

/// What this machine tells a paired one about its own update (`updates.get`).
fn told(found: &Result<Lookup, String>, current: &str, channel: Channel, dev: bool) -> Winfer {
    let (latest, note) = match found {
        Ok(Lookup::Available(a)) if dev => (Some(a.version.clone()), Some("It's a development build, and those don't update themselves.".to_string())),
        Ok(Lookup::Available(a)) => (Some(a.version.clone()), cfg!(windows).then(|| "Windows asks for administrator permission on that machine.".to_string())),
        Ok(Lookup::NoBuild(v)) => (Some(v.clone()), Some(format!("{v} has no build for its platform ({}).", updates::platform()))),
        Ok(Lookup::UpToDate) => (None, None),
        Err(e) => (None, Some(format!("It couldn't check for winfer updates: {e}"))),
    };
    Winfer { version: current.to_string(), channel: Some(channel.id().into()), latest, can_update: matches!(found, Ok(Lookup::Available(_))) && !dev, note }
}

/// The update an install goes ahead with, or why there's none.
fn installable(found: Lookup, current: &str, channel: Channel) -> Result<Available, String> {
    match found {
        Lookup::Available(a) => Ok(a),
        other => Err(format!("Nothing installed. {}", check_text(&other, current, channel))),
    }
}

/// What restarting stops, from the panes on this machine: agents (`busy` of them working or
/// waiting for input) and shells.
fn restart_stops(agents: usize, busy: usize, shells: usize) -> String {
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let mut what = Vec::new();
    if agents > 0 {
        let busy = if busy > 0 { format!(" ({busy} working or waiting for input)") } else { String::new() };
        what.push(format!("{agents} agent{}{busy}", s(agents)));
    }
    if shells > 0 {
        what.push(format!("{shells} shell{}", s(shells)));
    }
    if what.is_empty() {
        return "No panes are open; restarting stops any background tasks, and the Home chat is kept.".to_string();
    }
    format!("This stops {} in panes, and any background tasks; the Home chat is kept.", what.join(" and "))
}

fn restart_due(quiet: Duration, waited: Duration) -> bool {
    quiet >= RESTART_QUIET || waited >= RESTART_WAIT
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Notes {
    /// The updates dialog: this machine's update with its notes, and the paired machines'.
    Updates,
    /// What's new, on the first launch after an update.
    Installed,
}

pub(super) struct UpdatesUi {
    pub(super) version: String,
    channel: Channel,
    checking: bool,
    error: Option<String>,
    pub(super) available: Option<Available>,
    installed: Option<(String, Vec<ReleaseChanges>)>,
    open: Option<Notes>,
    offered: HashSet<String>,
    started: bool,
    /// Set while an update downloads and installs.
    installing: Option<Arc<Progress>>,
    /// When the last check finished without an error (ms since the epoch).
    checked_at: Option<f64>,
    /// Incremented on status transitions so resting hero transitions animate once.
    status_seq: u64,
}

impl Default for UpdatesUi {
    fn default() -> Self {
        Self { version: env!("CARGO_PKG_VERSION").to_string(), channel: Channel::Stable, checking: false, error: None, available: None, installed: None, open: None, offered: HashSet::new(), started: false, installing: None, checked_at: None, status_seq: 0 }
    }
}

impl UpdatesUi {
    /// The release channel's name ("Stable", "Nebula"), for the settings header.
    pub(super) fn channel_label(&self) -> &'static str {
        channel_name(self.channel)
    }

    /// The release channel, which the paired machines' winfer is updated from too.
    pub(super) fn channel(&self) -> Channel {
        self.channel
    }

    pub(super) fn is_checking(&self) -> bool {
        self.checking
    }

    pub(super) fn is_installing(&self) -> bool {
        self.installing.is_some()
    }

    /// Download percentage (`0..=100`) while installing, once total size is known.
    pub(super) fn install_percent(&self) -> Option<u64> {
        let p = self.installing.as_ref()?;
        let total = p.total.load(Ordering::Relaxed);
        if total == 0 {
            return None;
        }
        let got = p.got.load(Ordering::Relaxed).min(total);
        Some(got * 100 / total)
    }

    /// Development aid: the dialog with made-up notes.
    #[cfg(debug_assertions)]
    pub(super) fn preview(&mut self) {
        let release = |v: &str, notes: &str| ReleaseChanges::new(v.into(), Some(notes));
        self.installed = Some((self.version.clone(), vec![release("0.2.0", "- Browser: phone view and page handles\n- chat pane for `winfer code`\n- fix **crash** on start, see [the notes](https://github.com)"), release("0.1.9", "- Viewer: PDFs")]));
        self.open = Some(Notes::Installed);
    }

    /// Development aid: Settings → Updates in the "checking" animation state.
    #[cfg(debug_assertions)]
    pub(super) fn preview_checking(&mut self) {
        self.checking = true;
        self.available = None;
        self.installing = None;
        self.error = None;
        self.status_seq += 1;
    }

    /// Development aid: Settings → Updates in the "downloading / installing" animation state.
    #[cfg(debug_assertions)]
    pub(super) fn preview_installing(&mut self, got: u64, total: u64) {
        let progress = Arc::new(Progress::default());
        progress.got.store(got, Ordering::Relaxed);
        progress.total.store(total, Ordering::Relaxed);
        self.preview_available();
        self.installing = Some(progress);
        self.status_seq += 1;
    }

    /// Development aid: a made-up update waits.
    #[cfg(debug_assertions)]
    pub(super) fn preview_available(&mut self) {
        self.checking = false;
        self.error = None;
        self.available = Some(Available {
            version: "0.2.0".into(),
            bundle: updates::Bundle { url: String::new(), signature: String::new() },
            page: String::new(),
            notes: vec![ReleaseChanges::new("0.2.0".into(), Some("- Updates: smooth progress ring and shimmer while downloading"))],
        });
    }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(4)
}

fn breathe(t: f32) -> f32 {
    0.5 + 0.5 * (t * std::f32::consts::TAU).sin()
}

pub(super) fn spinning_icon(icon: IconName, size: f32, color: Option<Hsla>, id: impl Into<ElementId>) -> AnimationElement<Icon> {
    let mut i = Icon::new(icon).size(px(size));
    if let Some(color) = color {
        i = i.text_color(color);
    }
    i.with_animation(id, Animation::new(Duration::from_millis(900)).repeat().with_max_fps(60.0), |i, t| i.rotate(radians(t * std::f32::consts::TAU)))
}

pub(in crate::ui) fn paint_arc(window: &mut Window, center: Point<Pixels>, radius: Pixels, stroke: f32, from: f32, to: f32, color: Hsla) {
    let steps = (((to - from).abs() * 64.0).ceil() as usize).max(2);
    let mut path = PathBuilder::stroke(px(stroke));
    for i in 0..=steps {
        let frac = from + (to - from) * i as f32 / steps as f32;
        let angle = frac * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        let p = point(center.x + radius * angle.cos(), center.y + radius * angle.sin());
        if i == 0 { path.move_to(p) } else { path.line_to(p) }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Paints a smooth 3-stage orbiting comet arc on a circular track.
fn paint_orbit_arc(window: &mut Window, center: Point<Pixels>, radius: Pixels, stroke: f32, phase: f32, color: Hsla) {
    paint_arc(window, center, radius, stroke, phase, phase + 0.14, Hsla { a: color.a * 0.28, ..color });
    paint_arc(window, center, radius, stroke, phase + 0.10, phase + 0.25, Hsla { a: color.a * 0.62, ..color });
    paint_arc(window, center, radius, stroke, phase + 0.20, phase + 0.34, color);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallPhase {
    Starting,
    Downloading,
    Finalizing,
}

fn install_phase(got: u64, total: u64) -> InstallPhase {
    if total == 0 {
        InstallPhase::Starting
    } else if got >= total {
        InstallPhase::Finalizing
    } else {
        InstallPhase::Downloading
    }
}

/// How wide the version column of the release notes is in Settings → Updates.
const RELEASE_COL_W: f32 = 84.0;

/// Animated 40px status tile for the Updates hero card:
/// - Installing: circular progress ring (or orbiting arc) with floating Download / breathing Sparkles icon.
/// - Checking: subtle orbiting arc around a smoothly spinning RefreshCw icon.
/// - Resting: crisp icon tile with a one-shot settle animation on status transitions.
fn update_hero_tile(tint: Hsla, checking: bool, progress: Option<(u64, u64)>, resting_icon: IconName, status_seq: u64) -> AnyElement {
    use super::settings_kit::{alpha, icon_tile};
    const SIZE: f32 = 40.0;
    const RADIUS: f32 = SIZE * 0.27;

    if let Some((got, total)) = progress {
        let phase = install_phase(got, total);
        let share = if total > 0 { (got as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
        let ring = div().absolute().inset_0().with_animation(
            match phase {
                InstallPhase::Starting => "update-tile-ring-start",
                InstallPhase::Downloading => "update-tile-ring-dl",
                InstallPhase::Finalizing => "update-tile-ring-fin",
            },
            Animation::new(Duration::from_millis(if phase == InstallPhase::Downloading { 1600 } else { 1100 })).repeat().with_max_fps(60.0),
            move |d, t| {
                d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
                    let center = bounds.center();
                    let radius = px(15.0);
                    let stroke = 2.2;
                    paint_arc(window, center, radius, stroke, 0.0, 1.0, alpha(tint, 0.18));
                    if phase == InstallPhase::Downloading {
                        let sweep = share.max(0.04);
                        paint_arc(window, center, radius, stroke, 0.0, sweep, tint);
                        // Bright pulse gliding along the completed portion of the ring.
                        let glint_len = (sweep * 0.28).min(0.14);
                        let glint_start = (t * sweep).min((sweep - glint_len).max(0.0));
                        let glint_a = 0.55 * (t * std::f32::consts::PI).sin();
                        if glint_a > 0.02 {
                            paint_arc(window, center, radius, stroke + 0.4, glint_start, (glint_start + glint_len).min(sweep), hsla(0.0, 0.0, 1.0, glint_a));
                        }
                        // Soft pulsing dot at the leading edge of the progress arc.
                        let tip_angle = sweep * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                        let tip = point(center.x + radius * tip_angle.cos(), center.y + radius * tip_angle.sin());
                        let halo = 5.0 + 1.6 * breathe(t);
                        window.paint_quad(
                            fill(Bounds::new(point(tip.x - px(halo * 0.5), tip.y - px(halo * 0.5)), size(px(halo), px(halo))), alpha(tint, 0.35 + 0.3 * breathe(t)))
                                .corner_radii(Corners::all(px(halo * 0.5))),
                        );
                    } else {
                        paint_orbit_arc(window, center, radius, stroke, t, tint);
                    }
                }).size_full())
            },
        );
        let center_icon: AnyElement = if phase == InstallPhase::Finalizing {
            Icon::new(IconName::Sparkles).size(px(15.0)).text_color(tint)
                .with_animation("update-tile-fin-icon", Animation::new(Duration::from_millis(1200)).repeat().with_max_fps(30.0), |i, t| i.opacity(0.6 + 0.4 * breathe(t)))
                .into_any_element()
        } else {
            div().flex().items_center().justify_center().child(Icon::new(IconName::Download).size(px(15.0)).text_color(tint))
                .with_animation("update-tile-dl-bob", Animation::new(Duration::from_millis(1300)).repeat().with_max_fps(60.0), |d, t| {
                    d.relative().top(px((t * std::f32::consts::TAU).sin() * 1.5))
                })
                .into_any_element()
        };
        return div().relative().size(px(SIZE)).flex_shrink_0().flex().items_center().justify_center().rounded(px(RADIUS)).overflow_hidden()
            .child(ring)
            .child(center_icon)
            .with_animation("update-tile-bg-install", Animation::new(Duration::from_millis(1800)).repeat().with_max_fps(30.0), move |d, t| {
                d.bg(alpha(tint, 0.12 + 0.08 * breathe(t)))
            })
            .into_any_element();
    }

    if checking {
        let ring = div().absolute().inset_0().with_animation(
            "update-tile-ring-check",
            Animation::new(Duration::from_millis(1200)).repeat().with_max_fps(60.0),
            move |d, t| {
                d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
                    let center = bounds.center();
                    let radius = px(15.5);
                    paint_arc(window, center, radius, 1.8, 0.0, 1.0, alpha(tint, 0.14));
                    paint_orbit_arc(window, center, radius, 1.8, t, alpha(tint, 0.72));
                }).size_full())
            },
        );
        return div().relative().size(px(SIZE)).flex_shrink_0().flex().items_center().justify_center().rounded(px(RADIUS)).overflow_hidden()
            .child(ring)
            .child(spinning_icon(IconName::RefreshCw, 16.0, Some(tint), "update-tile-check-spin"))
            .with_animation("update-tile-bg-check", Animation::new(Duration::from_millis(1600)).repeat().with_max_fps(30.0), move |d, t| {
                d.bg(alpha(tint, 0.11 + 0.07 * breathe(t)))
            })
            .into_any_element();
    }

    let tile = icon_tile(tint, resting_icon, SIZE);
    if status_seq > 0 {
        tile.with_animation(
            SharedString::from(format!("update-tile-settle-{status_seq}")),
            Animation::new(Duration::from_millis(260)),
            |d, t| {
                let e = ease_out(t);
                d.opacity(0.45 + 0.55 * e).relative().top(px(2.5 * (1.0 - e)))
            },
        )
        .into_any_element()
    } else {
        tile.into_any_element()
    }
}

/// Subtle sweeping accent ribbon along the top inner edge of the Updates hero card while active.
fn update_hero_sweep(tint: Hsla, installing: bool) -> AnyElement {
    let dur = if installing { 1900 } else { 2300 };
    let peak = if installing { 0.65 } else { 0.42 };
    div().absolute().top_0().left_0().right_0().h(px(2.0)).overflow_hidden()
        .with_animation(
            if installing { "update-hero-sweep-install" } else { "update-hero-sweep-check" },
            Animation::new(Duration::from_millis(dur)).repeat().with_max_fps(60.0),
            move |d, t| {
                d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    if w <= 2.0 {
                        return;
                    }
                    let band_w = (w * 0.34).max(48.0);
                    let x0 = f32::from(bounds.origin.x);
                    let y0 = f32::from(bounds.origin.y);
                    let h = bounds.size.height;
                    let cx = -band_w * 0.5 + t * (w + band_w);
                    let env = (t * std::f32::consts::PI).sin();
                    const SLICES: usize = 7;
                    let slice_w = band_w / SLICES as f32;
                    for i in 0..SLICES {
                        let u = (i as f32 + 0.5) / SLICES as f32;
                        let bell = (u * std::f32::consts::PI).sin().powi(2);
                        let sx = (cx - band_w * 0.5 + i as f32 * slice_w).max(0.0);
                        let ex = (cx - band_w * 0.5 + (i as f32 + 1.0) * slice_w).min(w);
                        if ex > sx {
                            window.paint_quad(fill(Bounds::new(point(px(x0 + sx), px(y0)), size(px(ex - sx), h)), Hsla { a: peak * env * bell, ..tint }));
                        }
                    }
                }).size_full())
            },
        )
        .into_any_element()
}

/// Animated progress bar for downloading & installing an update:
/// - Indeterminate gliding pill while total bytes are unknown (`total == 0`).
/// - Determinate filled bar with a luminous shimmer sweep + leading-edge glow while downloading.
/// - Brisk full-bar pulse shimmer while verifying & swapping the bundle (`got >= total`).
fn update_progress_bar(c: Colors, got: u64, total: u64) -> AnyElement {
    let phase = install_phase(got, total);
    let share = if total > 0 { (got as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
    let accent = c.accent;

    let inner: AnyElement = if phase == InstallPhase::Starting {
        div().size_full().with_animation(
            "update-bar-indeterminate",
            Animation::new(Duration::from_millis(1350)).repeat().with_max_fps(60.0),
            move |d, t| {
                d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    if w <= 2.0 {
                        return;
                    }
                    let x0 = f32::from(bounds.origin.x);
                    let y0 = f32::from(bounds.origin.y);
                    let e = t * t * (3.0 - 2.0 * t);
                    let pill_w = w * (0.20 + 0.18 * (t * std::f32::consts::PI).sin());
                    let center_x = -pill_w * 0.55 + e * (w + pill_w * 1.1);
                    let left = (center_x - pill_w * 0.5).max(0.0);
                    let right = (center_x + pill_w * 0.5).min(w);
                    if right > left {
                        let radius = Corners::all(px(h * 0.5));
                        window.paint_quad(fill(Bounds::new(point(px(x0 + left), px(y0)), size(px(right - left), px(h))), accent).corner_radii(radius));
                        let core_w = (right - left) * 0.45;
                        let core_l = (left + right - core_w) * 0.5;
                        window.paint_quad(fill(Bounds::new(point(px(x0 + core_l), px(y0)), size(px(core_w), px(h))), hsla(0.0, 0.0, 1.0, 0.26)).corner_radii(radius));
                    }
                }).size_full())
            },
        ).into_any_element()
    } else {
        let finalizing = phase == InstallPhase::Finalizing;
        let dur = if finalizing { 1150 } else { 1450 };
        div().size_full().with_animation(
            if finalizing { "update-bar-finalizing" } else { "update-bar-downloading" },
            Animation::new(Duration::from_millis(dur)).repeat().with_max_fps(60.0),
            move |d, t| {
                d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    if w <= 2.0 {
                        return;
                    }
                    let x0 = f32::from(bounds.origin.x);
                    let y0 = f32::from(bounds.origin.y);
                    let radius = Corners::all(px(h * 0.5));
                    let fill_w = (w * share.max(0.02)).min(w);
                    window.paint_quad(fill(Bounds::new(point(px(x0), px(y0)), size(px(fill_w), px(h))), accent).corner_radii(radius));

                    // Luminous shimmer sweeping strictly inside the filled bar.
                    let shimmer_w = (w * 0.24).max(36.0).min(fill_w.max(20.0));
                    let cx = -shimmer_w * 0.5 + t * (fill_w + shimmer_w);
                    let peak = if finalizing { 0.42 } else { 0.34 };
                    const SLICES: usize = 6;
                    let slice_w = shimmer_w / SLICES as f32;
                    for i in 0..SLICES {
                        let u = (i as f32 + 0.5) / SLICES as f32;
                        let bell = (u * std::f32::consts::PI).sin().powi(2);
                        let sx = (cx - shimmer_w * 0.5 + i as f32 * slice_w).max(0.0);
                        let ex = (cx - shimmer_w * 0.5 + (i as f32 + 1.0) * slice_w).min(fill_w);
                        if ex > sx {
                            window.paint_quad(fill(Bounds::new(point(px(x0 + sx), px(y0)), size(px(ex - sx), px(h))), hsla(0.0, 0.0, 1.0, peak * bell)));
                        }
                    }

                    // Soft breathing tip highlight at the leading edge while downloading.
                    if !finalizing && fill_w > h {
                        let tip_w = h.min(fill_w);
                        window.paint_quad(
                            fill(Bounds::new(point(px(x0 + fill_w - tip_w), px(y0)), size(px(tip_w), px(h))), hsla(0.0, 0.0, 1.0, 0.22 + 0.18 * breathe(t)))
                                .corner_radii(radius),
                        );
                    }
                }).size_full())
            },
        ).into_any_element()
    };

    div().relative().h(px(6.0)).w_full().rounded_full().bg(c.active).overflow_hidden().child(inner).into_any_element()
}

/// Every release's changes, under its version when there are several.
fn release_changes(c: Colors, releases: &[ReleaseChanges]) -> Div {
    let several = releases.len() > 1;
    let shown: Vec<&ReleaseChanges> = releases.iter().filter(|r| !r.markdown.is_empty()).collect();
    div().flex().flex_col().gap_4()
        .when(shown.is_empty(), |d| d.child(div().text_size(T_MD).text_color(c.muted).child("No notes for this release.")))
        .children(shown.into_iter().map(|r| {
            div().flex().flex_col().gap_2()
                .when(several, |d| d.child(div().text_size(T_XS).text_color(c.subtle).child(r.version.to_uppercase())))
                .child(release_markdown(c, format!("whats-new-{}", r.version), &r.markdown, 13.0))
        }))
}

/// A release's notes, rendered from their Markdown. Only web links open: the notes are remote text.
fn release_markdown(c: Colors, id: String, markdown: &str, size: f32) -> Div {
    div().w_full().min_w_0().text_size(px(size)).line_height(relative(1.55)).text_color(c.fg).child(
        TextView::markdown(SharedString::from(id), SharedString::from(markdown.to_string()))
            .style(crate::ui::code_view::md_style(c))
            .selectable(true)
            .on_link_click(|href, _, _, cx| {
                if href.starts_with("https://") || href.starts_with("http://") {
                    cx.open_url(href);
                }
            }),
    )
}

fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "Stable",
        Channel::Nebula => "Nebula",
    }
}

impl Root {
    /// Background checks: shortly after launch, then every few hours (release builds only), and
    /// the first launch of a new version shows what changed in it.
    pub(super) fn start_updates(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.updates.started, true) {
            return;
        }
        let version = self.updates.version.clone();
        let (saved_channel, last) = {
            let g = self.state.read(cx).rest.get("updates").cloned().unwrap_or_default();
            (g["channel"].as_str().and_then(Channel::parse), g["lastVersion"].as_str().map(str::to_string))
        };
        self.updates.channel = saved_channel.unwrap_or_else(|| Channel::of_version(&version));
        self.set_rest("updates", "lastVersion", json!(version), cx);
        backend::background(updates::cleanup);
        if let Some(last) = last.filter(|l| *l != version && !crate::local_tier::on()) {
            cx.spawn(async move |this, cx| {
                let current = version.clone();
                let notes = backend::background(move || updates::fetch_releases().map(|r| updates::releases_between(&r, Some(&last), &current))).await.ok().and_then(Result::ok).unwrap_or_default();
                let _ = this.update(cx, |this, cx| {
                    if notes.iter().any(|r| !r.markdown.is_empty()) {
                        this.updates.installed = Some((version, notes));
                        this.updates.open = Some(Notes::Installed);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        if !cfg!(debug_assertions) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FIRST_CHECK).await;
                loop {
                    // No automatic checks while "Local only" is on; "Check now" still asks.
                    if this.update(cx, |this, cx| if !crate::local_tier::on() { this.check_updates(true, cx) }).is_err() {
                        break;
                    }
                    cx.background_executor().timer(CHECK_EVERY).await;
                }
            })
            .detach();
        }
    }

    pub(super) fn set_update_channel(&mut self, channel: Channel, cx: &mut Context<Self>) {
        self.updates.channel = channel;
        self.updates.available = None;
        self.set_rest("updates", "channel", json!(channel.id()), cx);
        self.machines_channel_changed();
        // (A check under way is for the old channel: its result is dropped.)
        self.updates.checking = false;
        self.check_updates(self.updates.open.is_some(), cx);
    }

    /// Checks now; `quiet` (background checks) skips the "up to date" and error toasts.
    pub(super) fn check_updates(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if self.updates.checking {
            return;
        }
        self.updates.checking = true;
        self.updates.error = None;
        self.updates.status_seq += 1;
        cx.notify();
        let (channel, current) = (self.updates.channel, self.updates.version.clone());
        cx.spawn(async move |this, cx| {
            let found = backend::background(move || {
                find_update(channel, &current).map(|found| match found {
                    Lookup::Available(a) => Some(a),
                    Lookup::UpToDate | Lookup::NoBuild(_) => None,
                })
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if this.updates.channel != channel {
                    return;
                }
                this.updates.checking = false;
                this.updates.status_seq += 1;
                if found.is_ok() {
                    this.updates.checked_at = Some(now_ms());
                }
                match found {
                    Ok(Some(a)) => {
                        let count: usize = a.notes.iter().map(|r| r.changes.len()).sum();
                        let first = this.updates.offered.insert(a.version.clone());
                        let version = a.version.clone();
                        this.updates.available = Some(a);
                        // (The updates dialog shows it already.)
                        if (first || !quiet) && this.updates.installing.is_none() && this.updates.open != Some(Notes::Updates) {
                            let text = format!("winfer {version} is available");
                            if count > 0 {
                                this.toast_action(format!("{text} · {count} change{}", if count == 1 { "" } else { "s" }), "See what's new", Command::ShowUpdates, cx);
                            } else {
                                this.toast_action(format!("{text} · restarting stops the agents in your panes"), "Show update", Command::ShowUpdates, cx);
                            }
                        }
                    }
                    Ok(None) => {
                        this.updates.available = None;
                        if !quiet {
                            this.toast("winfer is up to date", cx);
                        }
                    }
                    Err(err) => {
                        this.updates.error = Some(err.clone());
                        if !quiet {
                            this.toast_err("Couldn't check for updates", err, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the updates dialog: this machine's update and the paired machines'.
    pub(super) fn open_updates(&mut self, cx: &mut Context<Self>) {
        self.updates.open = Some(Notes::Updates);
        cx.notify();
    }

    /// Opens the update's release page, to install it by hand.
    pub(super) fn download_update(&mut self, cx: &mut Context<Self>) {
        match self.updates.available.clone() {
            Some(a) => {
                cx.open_url(&a.page);
                self.updates.open = None;
                cx.notify();
            }
            None => self.toast("There's no update to download", cx),
        }
    }

    /// Downloads and installs the available update, then quits into it. Nothing installs without
    /// the user's say-so, since restarting stops every running agent.
    pub(super) fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.updates.available.clone() else { return self.toast("There's no update to install", cx) };
        if self.updates.installing.is_some() {
            return;
        }
        // (Restarting now takes this machine's turn in "Update all" with it.)
        self.connect.updates.then_here = false;
        let admin = if cfg!(windows) { "Windows asks for administrator permission, then " } else { "" };
        self.toast(format!("Downloading winfer {}… {admin}it restarts once it's installed", a.version), cx);
        let version = a.version.clone();
        self.run_install(a, cx, move |this, result, cx| {
            if let Ok(exe) = result {
                this.restart_into(&exe, &version, cx);
            }
        });
    }

    /// Downloads, verifies and puts `a` in place, showing the progress; a failure is toasted.
    /// `then` gets the executable to restart into.
    fn run_install(&mut self, a: Available, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Result<PathBuf, String>, &mut Context<Self>) + 'static) {
        let progress = Arc::new(Progress::default());
        self.updates.installing = Some(progress.clone());
        self.updates.status_seq += 1;
        self.updates.open = None;
        cx.notify();
        // Redraws the progress until the install ends.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let going = this.update(cx, |this, cx| {
                cx.notify();
                this.updates.installing.is_some()
            });
            if !matches!(going, Ok(true)) {
                break;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let bundle = a.bundle.clone();
            let result = backend::background(move || {
                updates::install(&bundle, |got, total| {
                    progress.got.store(got, Ordering::Relaxed);
                    progress.total.store(total.unwrap_or(0), Ordering::Relaxed);
                })
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = &result {
                    this.install_failed(&a.version, err.clone(), cx);
                }
                then(this, result, cx);
            });
        })
        .detach();
    }

    fn install_failed(&mut self, version: &str, err: String, cx: &mut Context<Self>) {
        self.updates.installing = None;
        self.updates.status_seq += 1;
        self.push_toast(Toast::new(ToastKind::Error, format!("Couldn't install winfer {version}")).detail(err).action("Download", Command::DownloadUpdate), cx);
        cx.notify();
    }

    /// Starts the installed update and quits into it.
    fn restart_into(&mut self, exe: &std::path::Path, version: &str, cx: &mut Context<Self>) -> bool {
        match updates::relaunch(exe) {
            Ok(()) => {
                cx.quit();
                true
            }
            Err(err) => {
                self.install_failed(version, err, cx);
                false
            }
        }
    }

    fn restart_stops_now(&self, cx: &App) -> String {
        let (mut agents, mut busy, mut shells) = (0, 0, 0);
        for pane in self.state.read(cx).workspaces.iter().filter(|w| w.remote.is_none()).flat_map(|w| &w.panes) {
            if pane.provider == "shell" {
                shells += 1;
            } else {
                agents += 1;
                busy += usize::from(matches!(pane.status, AgentStatus::Working | AgentStatus::NeedsInput));
            }
        }
        restart_stops(agents, busy, shells)
    }

    /// An orchestrator's `update_app` call (`call`, from `pane_id`): the reply, or None when it
    /// comes later.
    pub(super) fn update_app(&mut self, call: &str, pane_id: &str, args: &Value, cx: &mut Context<Self>) -> Option<Result<String, String>> {
        let stops = self.restart_stops_now(cx);
        let install = match gate(args, cfg!(debug_assertions), self.updates.is_installing(), &stops) {
            Gate::Reply(reply) => return Some(reply),
            Gate::Check => false,
            Gate::Install => true,
        };
        let (call, pane_id) = (call.to_string(), pane_id.to_string());
        let (channel, current) = (self.updates.channel, self.updates.version.clone());
        cx.spawn(async move |this, cx| {
            let version = current.clone();
            let found = backend::background(move || find_update(channel, &version)).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let found = match found {
                    Ok(found) => found,
                    Err(e) => return super::agent_api::respond(&call, false, format!("Couldn't check for updates: {e}")),
                };
                // Settings → Updates shows the same.
                this.show_found(channel, &found, cx);
                if !install {
                    return super::agent_api::respond(&call, true, check_text(&found, &current, channel));
                }
                match installable(found, &current, channel) {
                    Ok(_) if this.updates.is_installing() => super::agent_api::respond(&call, false, "An update is already being installed.".into()),
                    Ok(a) => this.install_for_tool(call, pane_id, a, cx),
                    Err(e) => super::agent_api::respond(&call, false, e),
                }
            });
        })
        .detach();
        None
    }

    /// Settings → Updates shows what a check for someone else found.
    fn show_found(&mut self, channel: Channel, found: &Lookup, cx: &mut Context<Self>) {
        if self.updates.channel == channel && !self.updates.is_installing() {
            self.updates.available = match found {
                Lookup::Available(a) => Some(a.clone()),
                _ => None,
            };
            cx.notify();
        }
    }

    /// The channel a paired machine wants this one's update from: the one it names, else our own.
    fn asked_channel(&self, msg: &Value) -> Channel {
        msg["channel"].as_str().and_then(Channel::parse).unwrap_or(self.updates.channel)
    }

    /// `updates.get`: a paired machine asks what can be updated on this one.
    pub(super) fn answer_updates_get(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let (peer, id, asked) = (peer.to_string(), msg["id"].clone(), msg.clone());
        let (channel, current) = (self.asked_channel(msg), self.updates.version.clone());
        // "Local only": no checks but the ones someone asks for; what's known is still told.
        let known = (crate::local_tier::on() && msg["fresh"] != true).then(|| {
            if channel != self.updates.channel {
                return Err("it's set to local only; Check asks it anyway".to_string());
            }
            Ok(self.updates.available.clone().map_or(Lookup::UpToDate, Lookup::Available))
        });
        cx.spawn(async move |this, cx| {
            let version = current.clone();
            let found = match known {
                Some(known) => known,
                None => backend::background(move || find_update(channel, &version)).await.map_err(|e| e.to_string()).and_then(|r| r),
            };
            let winfer = told(&found, &current, channel, cfg!(debug_assertions));
            if let Ok(found) = &found {
                let _ = this.update(cx, |this, cx| this.show_found(channel, found, cx));
            }
            let Ok(mut answer) = backend::background(move || remote_updates::report(&winfer, &asked)).await else { return };
            answer["id"] = id;
            crate::connect::send(&peer, answer);
        })
        .detach();
    }

    /// `server.update`: a paired machine updates this one. Answered once the update is in place,
    /// right before the restart.
    pub(super) fn answer_server_update(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let (peer, id) = (peer.to_string(), msg["id"].clone());
        let by = crate::connect::peer_name(&peer).unwrap_or_else(|| "Another machine".into());
        let answer = move |result: Result<String, String>| {
            crate::connect::send(&peer, match result {
                Ok(v) => json!({ "t": "ack", "id": id, "ok": true, "version": v }),
                Err(e) => json!({ "t": "ack", "id": id, "ok": false, "error": e }),
            });
        };
        const BUSY: &str = "An update is already being installed there.";
        if cfg!(debug_assertions) {
            return answer(Err("That's a development build, and those don't update themselves.".into()));
        }
        if self.updates.is_installing() {
            return answer(Err(BUSY.into()));
        }
        let (channel, current) = (self.asked_channel(msg), self.updates.version.clone());
        cx.spawn(async move |this, cx| {
            let version = current.clone();
            let found = backend::background(move || find_update(channel, &version)).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let a = match found.and_then(|found| installable(found, &current, channel)) {
                    Ok(_) if this.updates.is_installing() => return answer(Err(BUSY.into())),
                    Ok(a) => a,
                    Err(e) => return answer(Err(e)),
                };
                let version = a.version.clone();
                this.toast(format!("{by} is updating winfer on this machine to {version}… it restarts once it's installed"), cx);
                this.run_install(a, cx, move |_, result, cx| match result {
                    Ok(exe) => cx.spawn(async move |this, cx| {
                        // Not in the middle of an agent's update.
                        let _ = backend::background(|| drop(remote_updates::exclusive())).await;
                        answer(Ok(version.clone()));
                        // Time for the answer to get out.
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let _ = this.update(cx, |this, cx| this.restart_into(&exe, &version, cx));
                    })
                    .detach(),
                    Err(e) => answer(Err(e)),
                });
            });
        })
        .detach();
    }

    /// Installs for `update_app`: replies once it's in place, and restarts only after the reply
    /// was given (and said).
    fn install_for_tool(&mut self, call: String, pane_id: String, a: Available, cx: &mut Context<Self>) {
        self.toast(format!("Downloading winfer {}… it restarts once it's installed", a.version), cx);
        let version = a.version.clone();
        self.run_install(a, cx, move |this, result, cx| match result {
            Ok(exe) => {
                let stops = this.restart_stops_now(cx);
                super::agent_api::respond(&call, true, format!("winfer {version} is downloaded, verified and installed. winfer restarts as soon as your reply is finished. {stops} Reply now with a short goodbye that says so, and call no more tools."));
                this.restart_after_reply(pane_id, exe, version, cx);
            }
            Err(e) => super::agent_api::respond(&call, false, format!("Couldn't install winfer {version}: {e}. Nothing was restarted.")),
        });
    }

    /// Whether the caller or the conductor (which passes a task's report on) still works, or
    /// something is still being said.
    fn reply_pending(&self, pane_id: &str, cx: &App) -> bool {
        let busy = |id: &str| self.home_model(id).is_some_and(|m| m.read(cx).state.busy);
        let caller = matches!(home_pane(pane_id), Some(HomePane::Task(_))) && busy(pane_id);
        caller || busy(CONDUCTOR) || self.voice_speaking()
    }

    fn restart_after_reply(&mut self, pane_id: String, exe: PathBuf, version: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let tick = Duration::from_millis(200);
            let (mut quiet, mut waited) = (Duration::ZERO, Duration::ZERO);
            while !restart_due(quiet, waited) {
                cx.background_executor().timer(tick).await;
                let Ok(pending) = this.update(cx, |this, cx| this.reply_pending(&pane_id, cx)) else { return };
                quiet = if pending { Duration::ZERO } else { quiet + tick };
                waited += tick;
            }
            let _ = this.update(cx, |this, cx| {
                if !this.restart_into(&exe, &version, cx) {
                    this.queue_for(CONDUCTOR, format!("[winfer] winfer {version} is installed, but it couldn't restart itself. Tell the user to quit and reopen winfer."), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn release_notes_open(&self) -> bool {
        self.updates.open.is_some()
    }

    pub(super) fn close_release_notes(&mut self, cx: &mut Context<Self>) -> bool {
        let was = self.updates.open.take().is_some();
        if was {
            cx.notify();
        }
        was
    }

    /// The dialog that's open: the updates, or what's new after one.
    pub(super) fn render_whats_new(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::ui::kit::{Look, Size, btn, kbd_key, modal_backdrop, modal_close, modal_foot, modal_frame, modal_head, modal_inset};
        let c = *c;
        let close = |label: &'static str, look: Look, cx: &mut Context<Self>| btn(c, "notes-close", look, Size::Md, true).on_click(cx.listener(|this, _, _, cx| { this.close_release_notes(cx); })).child(label);
        let (width, head, body, foot) = match self.updates.open? {
            Notes::Updates => {
                let checking = self.updates.checking || self.checking_machines();
                let icon: AnyElement = if checking {
                    spinning_icon(IconName::RefreshCw, 12.0, None, "updates-check-spin").into_any_element()
                } else {
                    Icon::new(IconName::RefreshCw).size(crate::theme::ICON_XS).into_any_element()
                };
                let check = btn(c, "updates-check", Look::Ghost, Size::Sm, !checking && !self.updates.is_installing())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.check_updates(true, cx);
                        this.check_machines(cx);
                    }))
                    .child(icon)
                    .child(if checking { "Checking…" } else { "Check" });
                let stops = self.updates.available.is_some();
                let foot = modal_foot()
                    .child(div().flex_1().min_w_0().truncate().pl(px(10.0)).text_size(T_XS).text_color(c.subtle).when(stops, |d| d.child("Restarting stops the agents in your panes.")))
                    .child(close(if stops { "Later" } else { "Done" }, Look::Ghost, cx))
                    .children(self.update_all_button(c, cx));
                let channels = self.seg_control("updates-channel", vec![(Channel::Stable, "Stable"), (Channel::Nebula, "Nebula")], self.updates.channel, c, cx, |this, channel, cx| {
                    if this.updates.channel != channel && !this.updates.is_installing() {
                        this.set_update_channel(channel, cx);
                    }
                });
                (580.0, modal_head(c, Some(IconName::CircleArrowUp), "Updates").child(channels).child(check), self.updates_body(c, cx), foot)
            }
            Notes::Installed => {
                let (version, releases) = self.updates.installed.clone()?;
                let subtitle = if releases.len() > 1 { format!("Here's what changed since your last version. {} releases.", releases.len()) } else { "Here's what changed since your last version.".to_string() };
                let body = div().flex().flex_col().gap_4()
                    .child(div().text_size(T_SM).text_color(c.muted).child(subtitle))
                    .child(release_changes(c, &releases));
                (478.0, modal_head(c, Some(IconName::Sparkles), format!("What's new in winfer {version}")), body, modal_foot().child(close("Got it", Look::Primary, cx)))
            }
        };
        Some(
            modal_backdrop(c, "whats-new-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.close_release_notes(cx); }))
                .child(
                    modal_frame(c, "whats-new").w(px(width)).max_h(relative(0.72))
                        .child(head
                            .child(kbd_key(c, "esc"))
                            .child(modal_close(c, "notes-x").on_click(cx.listener(|this, _, _, cx| { this.close_release_notes(cx); }))))
                        .child(modal_inset(c).child(div().id("whats-new-body").flex_1().min_h_0().overflow_y_scroll().px_5().py_4().child(body)))
                        .child(foot),
                )
                .into_any_element(),
        )
    }

    /// The updates dialog's content: this machine, the paired ones, then what the update brings.
    fn updates_body(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        use super::settings_kit::section_head;
        let own = self.own_update_row(c, cx);
        let machines = self.machines_updates_list(c, cx);
        let notes = self.updates.available.as_ref().map(|a| {
            let hint = (a.notes.len() > 1).then(|| format!("{} releases since yours", a.notes.len()));
            div().flex().flex_col().gap_3()
                .child(section_head(c, &format!("What's coming in {}", a.version), hint.as_deref(), Vec::new(), None))
                .child(release_changes(c, &a.notes))
        });
        div().flex().flex_col().gap_5().child(own).children(machines).children(notes)
    }

    /// This machine in the updates dialog: its version, the newer one, and how its install stands.
    fn own_update_row(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        use super::settings_kit::orow;
        use super::settings_system::{Look, button};
        let u = &self.updates;
        let latest = u.available.as_ref().map(|a| a.version.as_str());
        let row = orow(c, Some(Icon::new(IconName::Laptop).size(px(18.0)).into_any_element()), "This machine", None);
        let row = match &u.error {
            Some(e) if latest.is_none() && !u.checking => row.sub_el(div().text_color(c.danger).child(format!("Couldn't check for updates: {e}"))),
            _ => row.sub_el(super::machine_updates::version_line(c, "winfer", &u.version, latest, u.checked_at.is_some() && !u.checking)),
        };
        if let Some(p) = &u.installing {
            let (got, total) = (p.got.load(Ordering::Relaxed), p.total.load(Ordering::Relaxed));
            let text = match install_phase(got, total) {
                InstallPhase::Finalizing => "Installing…".to_string(),
                InstallPhase::Starting => "Downloading…".to_string(),
                InstallPhase::Downloading => format!("Downloading… {}%", u.install_percent().unwrap_or(0)),
            };
            return row.extra(update_progress_bar(c, got, total)).right(div().flex().items_center().gap_2().text_size(T_SM).text_color(c.accent)
                .child(spinning_icon(IconName::LoaderCircle, 12.0, None, "own-update-spin"))
                .child(text)).into_any_element();
        }
        if latest.is_none() {
            return row.into_any_element();
        }
        let next = self.updates_here_next();
        let install = button(c, "own-update-install", Some(IconName::Download), if next { "Install now" } else { "Install and restart" }, if next { Look::Plain } else { Look::Primary }, true).h(crate::theme::H_BTN_SM)
            .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)));
        row.right(div().flex().items_center().gap_2()
            .when(next, |d| d.child(div().text_size(T_SM).text_color(c.accent).child("After the other machines")))
            .child(install)).into_any_element()
    }

    /// Settings → Updates: the status with its action, the release channel and the release notes.
    pub(super) fn page_updates(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        use super::settings_kit::{SECTION_GAP, alpha, badge, card, card_grid, page_col, picked, plain_icon, radio, sect};
        use crate::theme::{ICON_XS, R_MD, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, SP_7};
        let u = &self.updates;
        let (channel, checking, version, status_seq) = (u.channel, u.checking, u.version.clone(), u.status_seq);
        let available = u.available.clone();
        let error = u.error.clone().filter(|_| available.is_none());
        let installed = u.installed.clone().filter(|(v, _)| *v == version);
        let progress = u.installing.as_ref().map(|p| (p.got.load(Ordering::Relaxed), p.total.load(Ordering::Relaxed)));
        let checked_at = u.checked_at;
        let mono = crate::fonts::mono(cx);
        let button = |id: &'static str, icon_el: AnyElement, label: String, primary: bool, disabled: bool| {
            crate::ui::kit::btn(c, id, if primary { crate::ui::kit::Look::Primary } else { crate::ui::kit::Look::Line }, crate::ui::kit::Size::Md, !disabled)
                .child(icon_el)
                .child(label)
        };
        let active = checking || progress.is_some();
        let (icon, tint) = match (&available, &error, progress, checking) {
            (Some(_), _, Some(_), _) => (IconName::LoaderCircle, c.accent),
            (_, _, None, true) => (IconName::RefreshCw, c.accent),
            (Some(_), _, None, false) => (IconName::Download, c.accent),
            (None, Some(_), _, false) => (IconName::CircleAlert, c.danger),
            _ => (IconName::CircleCheck, c.success),
        };
        let title = match (&available, &error, progress, checking) {
            (Some(a), _, Some((got, total)), _) => match install_phase(got, total) {
                InstallPhase::Finalizing => format!("Installing winfer {}…", a.version),
                InstallPhase::Starting | InstallPhase::Downloading => format!("Downloading winfer {}…", a.version),
            },
            (_, _, None, true) => "Checking for updates…".to_string(),
            (Some(a), _, None, false) => format!("winfer {} is available", a.version),
            (None, Some(_), _, false) => "Couldn't check for updates".to_string(),
            _ => "winfer is up to date".to_string(),
        };
        let changes = |notes: &[ReleaseChanges]| notes.iter().map(|r| r.changes.len()).sum::<usize>();
        let noted = |notes: &[ReleaseChanges]| notes.iter().any(|r| !r.markdown.is_empty());
        let subtitle = match (&available, &error, progress, checking) {
            (Some(_), _, Some((got, total)), _) => match install_phase(got, total) {
                InstallPhase::Finalizing => "Verifying signature and replacing winfer — restarting shortly".to_string(),
                InstallPhase::Starting | InstallPhase::Downloading => "winfer restarts once it's installed".to_string(),
            },
            (_, _, None, true) => format!("Looking for the latest {} release", channel_name(channel)),
            (Some(a), _, None, false) => {
                let n = changes(&a.notes);
                let releases = a.notes.len();
                format!("You have {version}{}{}", if n > 0 { format!(" · {n} change{}", if n == 1 { "" } else { "s" }) } else { String::new() }, if releases > 1 { format!(", {releases} releases") } else { String::new() })
            }
            (None, Some(e), _, false) => e.clone(),
            _ if channel == Channel::Stable && version.contains('-') => format!("{version} · moves to Stable with the next stable release"),
            _ => format!("You have {version}, the latest {} release", channel_name(channel)),
        };
        let action = match (&available, progress) {
            (Some(_), Some(_)) => None,
            (Some(_), None) => Some(button("update-install", Icon::new(IconName::Download).size(ICON_XS).into_any_element(), "Install and restart".into(), true, false).on_click(cx.listener(|this, _, _, cx| this.install_update(cx))).into_any_element()),
            (None, _) => {
                let icon_el: AnyElement = if checking {
                    spinning_icon(IconName::RefreshCw, 12.0, None, "update-check-btn-spin").into_any_element()
                } else {
                    Icon::new(IconName::RefreshCw).size(ICON_XS).into_any_element()
                };
                Some(button("update-check", icon_el, if checking { "Checking…".into() } else { "Check now".into() }, false, checking).on_click(cx.listener(|this, _, _, cx| this.check_updates(false, cx))).into_any_element())
            }
        };
        // When it's up to date the version is the headline and when it was checked the line under it.
        let resting = available.is_none() && error.is_none() && !checking;
        let checked_label = match checked_at {
            Some(at) => match super::dialogs::relative_time(at).as_str() {
                "now" => "Checked just now".to_string(),
                ago => format!("Checked {ago} ago"),
            },
            None => "Not checked since winfer started".to_string(),
        };
        let (title, subtitle) = if resting { (subtitle, checked_label.clone()) } else { (title, subtitle) };
        let top = div().flex().items_center().gap(SP_6)
            .child(update_hero_tile(tint, checking, progress, icon, status_seq))
            .child(div().flex_1().min_w_0().flex().flex_col()
                .child(div().truncate().text_size(T_MD).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(title))
                .child(div().truncate().text_size(T_SM).text_color(if error.is_some() && !checking { c.danger } else { c.muted }).child(subtitle)))
            .children(action);
        let bar = progress.map(|(got, total)| {
            let phase = install_phase(got, total);
            let mb = |b: u64| format!("{:.1} MB", b as f64 / 1_048_576.0);
            let status_text = match phase {
                InstallPhase::Starting => "Starting the download…".to_string(),
                InstallPhase::Downloading => format!("{} of {} · {}%", mb(got), mb(total), (got.min(total) * 100) / total),
                InstallPhase::Finalizing => "Verifying & installing…".to_string(),
            };
            let status_el: AnyElement = if phase != InstallPhase::Downloading {
                div().flex_shrink_0().font_family(mono.clone()).text_size(T_XS).text_color(c.muted).child(status_text)
                    .with_animation("update-bar-status-pulse", Animation::new(Duration::from_millis(1400)).repeat().with_max_fps(30.0), |d, t| d.opacity(0.6 + 0.4 * breathe(t)))
                    .into_any_element()
            } else {
                div().flex_shrink_0().font_family(mono.clone()).text_size(T_XS).text_color(c.muted).child(status_text).into_any_element()
            };
            div().flex().items_center().gap(SP_6)
                .child(div().flex_1().child(update_progress_bar(c, got, total)))
                .child(status_el)
        });
        let fact = |icon: IconName, text: String, color: Hsla| div().flex().items_center().gap(SP_3).text_color(color).child(Icon::new(icon).size(ICON_XS)).child(text);
        let checked_fact: Option<AnyElement> = match (checking, resting) {
            (true, _) => Some(div().flex().items_center().gap(SP_3).text_color(c.accent)
                .child(Icon::new(IconName::Clock).size(ICON_XS))
                .child("Checking…")
                .with_animation("update-meta-checking", Animation::new(Duration::from_millis(1400)).repeat().with_max_fps(30.0), |d, t| d.opacity(0.55 + 0.45 * breathe(t)))
                .into_any_element()),
            (false, true) => None,
            (false, false) => Some(fact(IconName::Clock, checked_label, c.subtle).into_any_element()),
        };
        let meta = div().flex().flex_wrap().items_center().gap_x(SP_7).gap_y(SP_2).text_size(T_XS)
            .children(checked_fact)
            .when(!cfg!(debug_assertions), |d| d.child(fact(IconName::RefreshCcw, "winfer checks every 6 hours".into(), c.subtle)))
            .when(available.is_some(), |d| d.child(fact(IconName::TriangleAlert, "Restarting stops the agents in your panes".into(), c.warning)));
        // A faint accent strip while an update waits or runs; no box at rest.
        let hero = div().relative().overflow_hidden().flex().flex_col().gap(SP_5).rounded(R_MD).mt(SECTION_GAP)
            .when(available.is_some() || checking, |d| d.p(SP_6).bg(alpha(c.accent, 0.06)))
            .when(active, |d| d.child(update_hero_sweep(c.accent, progress.is_some())))
            .child(top)
            .children(bar)
            .child(meta);

        let choice = |id: &'static str, target: Channel, icon: IconName, title: &'static str, preview: bool, text: &'static str| {
            let on = channel == target;
            let base = card(c).flex_row().items_center().gap(SP_6).px(SP_7).py(SP_6);
            if on { picked(c, base) } else { base }.id(id).cursor_pointer()
                .when(!on, |d| d.hover(move |d| d.bg(c.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.updates.channel != target {
                        this.set_update_channel(target, cx);
                    }
                }))
                .child(plain_icon(if on { c.fg } else { c.muted }, icon))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().flex().items_center().gap(SP_4).text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title).when(preview, |d| d.child(badge(c.accent, "preview"))))
                    .child(div().text_size(T_SM).text_color(c.muted).child(text)))
                .child(radio(c, on))
        };
        let channels = card_grid(2, SP_5)
            .child(choice("channel-stable", Channel::Stable, IconName::ShieldCheck, "Stable", false, "Tested releases."))
            .child(choice("channel-nebula", Channel::Nebula, IconName::Sparkles, "Nebula", true, "Every change as soon as it lands. Newest features, rougher edges."));
        let leaving_nebula = (channel == Channel::Stable && version.contains('-')).then(|| {
            div().flex().items_start().gap(SP_3).text_size(T_XS).text_color(c.subtle)
                .child(div().mt(SP_1).child(Icon::new(IconName::Info).size(ICON_XS)))
                .child(div().flex_1().min_w_0().child(format!("This is a Nebula build ({version}). Stable releases are older, so winfer stays on it until the next stable release, then moves over on its own.")))
        });

        let (notes_title, notes_note, notes) = match (&available, &installed) {
            (Some(a), _) if noted(&a.notes) => (format!("What's coming in {}", a.version), (a.notes.len() > 1).then(|| format!("{} releases since yours", a.notes.len())), a.notes.clone()),
            (_, Some((v, r))) if noted(r) => (format!("What's new in {v}"), (r.len() > 1).then(|| format!("{} releases since your last version", r.len())), r.clone()),
            _ => (String::new(), None, Vec::new()),
        };
        let machines = self.machines_updates_entry(c, cx);
        // Each release: its version in a narrow column, its changes beside it.
        let notes_list = (!notes.is_empty()).then(|| {
            let mut list = div().flex().flex_col().gap(SP_6);
            for r in notes.iter().filter(|r| !r.markdown.is_empty()) {
                list = list.child(div().flex().items_start().gap(SP_6)
                    .child(div().w(px(RELEASE_COL_W)).flex_shrink_0().pt(SP_1).font_family(mono.clone()).text_size(T_SM).font_weight(FontWeight::SEMIBOLD).text_color(c.fg).child(r.version.clone()))
                    .child(div().flex_1().min_w_0().child(release_markdown(c, format!("release-notes-{}", r.version), &r.markdown, 12.5))));
            }
            list
        });

        page_col()
            .child(hero)
            .children(machines)
            .child(sect(c, "Release channel").child(channels).children(leaving_nebula))
            .when_some(notes_list, |d, list| {
                let s = sect(c, &notes_title);
                d.child(match notes_note { Some(n) => s.hint(n), None => s }.child(list))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{InstallPhase, Progress, UpdatesUi, breathe, ease_out, install_phase};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    #[test]
    fn install_phase_distinguishes_starting_downloading_and_finalizing() {
        assert_eq!(install_phase(0, 0), InstallPhase::Starting);
        assert_eq!(install_phase(1024, 0), InstallPhase::Starting);
        assert_eq!(install_phase(0, 100), InstallPhase::Downloading);
        assert_eq!(install_phase(50, 100), InstallPhase::Downloading);
        assert_eq!(install_phase(100, 100), InstallPhase::Finalizing);
        assert_eq!(install_phase(120, 100), InstallPhase::Finalizing);
    }

    #[test]
    fn install_percent_tracks_and_clamps_progress() {
        let mut ui = UpdatesUi::default();
        assert!(!ui.is_installing());
        assert_eq!(ui.install_percent(), None);

        let p = Arc::new(Progress::default());
        ui.installing = Some(p.clone());
        assert!(ui.is_installing());
        assert_eq!(ui.install_percent(), None);

        p.total.store(200, Ordering::Relaxed);
        p.got.store(50, Ordering::Relaxed);
        assert_eq!(ui.install_percent(), Some(25));

        p.got.store(250, Ordering::Relaxed);
        assert_eq!(ui.install_percent(), Some(100));
    }

    #[test]
    fn animation_curves_stay_within_unit_interval() {
        assert!((ease_out(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_out(0.5) > 0.5);
        for step in 0..=16 {
            let t = step as f32 / 16.0;
            let b = breathe(t);
            assert!((0.0..=1.0).contains(&b), "breathe({t}) = {b} out of bounds");
        }
    }
}

#[cfg(test)]
mod update_app_tests {
    use super::{Channel, Duration, Feed, Gate, Lookup, RESTART_QUIET, RESTART_WAIT, Release, UPDATE_APP, check_text, gate, installable, look_up, restart_due, restart_stops, update_app_tool, updates};
    use serde_json::json;

    fn feed(version: &str, platform: &str) -> Feed {
        serde_json::from_value(json!({ "version": version, "platforms": { platform: { "url": "u", "signature": "s" } } })).unwrap()
    }

    fn releases(changes: usize) -> Vec<Release> {
        let body = format!("### Changes\n{}", (1..=changes).map(|i| format!("- change {i}\n")).collect::<String>());
        vec![serde_json::from_value(json!({ "tag_name": "v1.1.0", "body": body })).unwrap()]
    }

    fn found(version: &str, platform: &str, changes: usize) -> Lookup {
        look_up(Some(feed(version, platform)), "1.0.0", || releases(changes))
    }

    #[test]
    fn tells_a_paired_machine_what_it_can_do() {
        let none = super::told(&Ok(Lookup::NoBuild("9.0.0".into())), "0.1.0", Channel::Nebula, false);
        assert!(none.latest.as_deref() == Some("9.0.0") && !none.can_update && none.note.is_some());
        let current = super::told(&Ok(Lookup::UpToDate), "0.1.0", Channel::Nebula, false);
        assert_eq!((current.version.as_str(), current.latest, current.can_update), ("0.1.0", None, false));
        assert!(super::told(&Err("offline".into()), "0.1.0", Channel::Nebula, false).note.unwrap().contains("offline"));
    }

    #[test]
    fn check_says_what_is_on_offer() {
        let here = updates::platform();
        let text = check_text(&found("1.1.0", &here, 2), "1.0.0", Channel::Stable);
        assert_eq!(text, "winfer 1.0.0, Stable channel: 1.1.0 is available. Changes since your version:\n- change 1\n- change 2");
        assert!(check_text(&found("1.1.0", &here, 13), "1.0.0", Channel::Stable).ends_with("- change 10\n- …and 3 more"));
        assert!(check_text(&found("1.1.0", &here, 0), "1.0.0", Channel::Stable).ends_with("No release notes."));
        assert_eq!(check_text(&found("1.0.0", &here, 0), "1.0.0", Channel::Nebula), "winfer 1.0.0, Nebula channel: up to date.");
        assert!(check_text(&look_up(None, "1.0.0", Vec::new), "1.0.0", Channel::Stable).ends_with("up to date."));
    }

    #[test]
    fn install_needs_the_users_yes() {
        for args in [json!({ "action": "install" }), json!({ "action": "install", "confirmed": false })] {
            let Gate::Reply(Ok(text)) = gate(&args, false, false, &restart_stops(2, 1, 1)) else { panic!("{args} went ahead") };
            assert!(text.starts_with("Not done") && text.contains("2 agents (1 working or waiting for input) and 1 shell"), "{text}");
        }
        assert_eq!(gate(&json!({ "action": "install", "confirmed": true }), false, false, ""), Gate::Install);
        assert_eq!(gate(&json!({ "action": "check" }), false, false, ""), Gate::Check);
        assert!(!super::super::voice_tools::needs_confirmation(UPDATE_APP, &json!({ "action": "check" })));
        assert!(super::super::voice_tools::needs_confirmation(UPDATE_APP, &json!({ "action": "install" })));
        assert!(update_app_tool()["inputSchema"]["properties"]["confirmed"].is_object());
    }

    #[test]
    fn install_says_why_it_cannot() {
        let yes = json!({ "action": "install", "confirmed": true });
        assert!(matches!(gate(&yes, true, false, ""), Gate::Reply(Err(e)) if e.contains("development build")));
        assert!(matches!(gate(&yes, false, true, ""), Gate::Reply(Err(e)) if e.contains("already")));
        assert!(matches!(gate(&json!({}), false, false, ""), Gate::Reply(Err(_))));
        let why = |l| installable(l, "1.0.0", Channel::Stable).map(|a| a.version).unwrap_err();
        assert!(why(found("1.0.0", &updates::platform(), 0)).contains("up to date"));
        assert!(why(found("1.1.0", "plan9-mips", 0)).contains("no build for this platform"));
        // A download that fails its signature check is covered by updates::verify's tests.
    }

    #[test]
    fn restarts_once_all_is_quiet() {
        assert!(!restart_due(Duration::from_secs(1), Duration::from_secs(30)));
        assert!(restart_due(RESTART_QUIET, RESTART_QUIET));
        assert!(restart_due(Duration::ZERO, RESTART_WAIT));
        assert_eq!(restart_stops(0, 0, 0), "No panes are open; restarting stops any background tasks, and the Home chat is kept.");
    }
}
