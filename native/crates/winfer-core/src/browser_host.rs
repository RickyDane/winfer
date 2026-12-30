//! This machine's browsers, shown on a paired desktop (docs/connect/protocol.md, "Browser on
//! another machine"): each workspace has the Chromium its agents drive (`browser/` backend); a
//! desktop's browser panel lists its tabs, watches one and types and clicks in it.
//!
//! Requests are `browser.call {op, workspaceId, ...}`, answered with an ack (`value` holding what
//! the op returns). Frames go to the desktop that attached as `browser.frame {attachId, data}`
//! (JPEG, base64), each acknowledged with `frameDone` before the next is sent, so the frame rate
//! follows what the link carries; so does the JPEG quality (`Adapt`). The backend's `browser://…`
//! events go to the paired desktops as `browser.event {event, payload}`.
//!
//! A server streams its tabs as the panel does, at the size the desktop asks for. A desktop has
//! someone in front of it, whose panel has the workspace's one screencast: there the tab is
//! mirrored instead ([`Mirror`]), from pictures of it. It has the size that was asked for last
//! (`browser::browser_watched`), and those who watch it and asked for another are told.

use crate::{backend, connect, input_queue};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tauri::Manager;
use winfer_backend::browser::{self, BrowserManager, TabPictures, Who};
use winfer_connect::pairing::Kind;

/// This machine's workspaces that paired desktops may see, as (id, name).
type Workspaces = Box<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

struct Host {
    workspaces: Workspaces,
    /// Someone uses this machine's own panel: tabs are mirrored, not streamed.
    mirrors: bool,
}

static HOST: OnceLock<Host> = OnceLock::new();

impl Host {
    fn has(&self, workspace: &str) -> bool {
        (self.workspaces)().iter().any(|(id, _)| id == workspace)
    }
}

/// Screencasts being watched: attach id → (desktop, workspace).
static ATTACHED: Mutex<Option<HashMap<String, (String, String)>>> = Mutex::new(None);

/// The desktops watching a tab of `workspace`, or (None) any tab.
fn watching(workspace: Option<&str>) -> Vec<String> {
    let mut clients: Vec<String> =
        ATTACHED.lock().as_ref().map(|a| a.values().filter(|(_, w)| workspace.is_none_or(|ws| ws == w)).map(|(c, _)| c.clone()).collect()).unwrap_or_default();
    clients.sort();
    clients.dedup();
    clients
}

/// The paired desktops that follow this machine.
fn desktops() -> Vec<String> {
    let Some(connect) = connect::get() else { return Vec::new() };
    let servers: Vec<String> = connect.peers().into_iter().filter(|p| p.kind == Kind::Server).map(|p| p.peer_id).collect();
    connect::subscribers().into_iter().filter(|p| !servers.contains(p)).collect()
}

/// Who hears of a browser event.
#[derive(Debug, PartialEq)]
enum Audience {
    Nobody,
    /// The desktops watching a tab of the event's workspace.
    Watchers,
    Desktops,
}

fn audience(event: &str, payload: &Value, mirrors: bool, has: impl Fn(&str) -> bool) -> Audience {
    if !event.starts_with("browser://") {
        return Audience::Nobody;
    }
    let workspace = payload["workspaceId"].as_str().or_else(|| payload.as_str().filter(|_| event == "browser://disconnected"));
    // Another machine's browser, shown in this one's panel: that machine tells its desktops.
    if workspace.is_some_and(|ws| crate::connect_browser::split(ws).is_some()) {
        return Audience::Nobody;
    }
    if mirrors {
        // A mirror says its page's size itself, and its pictures don't end with the screencast.
        if matches!(event, "browser://viewport" | "browser://disconnected") || workspace.is_some_and(|ws| !has(ws)) {
            return Audience::Nobody;
        }
    }
    match event {
        "browser://console" | "browser://agent-pointer" | "browser://file-chooser" | "browser://picked" | "browser://pick-error" => Audience::Watchers,
        _ => Audience::Desktops,
    }
}

/// Answers paired desktops from now on, and forwards the backend's browser events to them.
/// `mirrors`: someone uses this machine's own browser panel (a desktop, not a server).
pub fn start(mirrors: bool, workspaces: impl Fn() -> Vec<(String, String)> + Send + Sync + 'static) {
    if HOST.set(Host { workspaces: Box::new(workspaces), mirrors }).is_err() {
        return;
    }
    backend::app().listen_any(move |event, payload| {
        let Some(host) = HOST.get() else { return };
        let clients = match audience(event, payload, host.mirrors, |ws| host.has(ws)) {
            Audience::Nobody => return,
            Audience::Watchers => watching(payload["workspaceId"].as_str()),
            Audience::Desktops => desktops(),
        };
        if clients.is_empty() {
            return;
        }
        if std::env::var_os("WINFER_CONNECT_TRACE").is_some() {
            eprintln!("[browser] {event} → {} desktops", clients.len());
        }
        let mut payload = payload.clone();
        if let Some(ws) = payload["workspaceId"].as_str().map(str::to_string) {
            payload["workspace"] = json!((host.workspaces)().into_iter().find(|(id, _)| *id == ws).map(|(_, name)| name));
        }
        let msg = json!({"t": "browser.event", "event": event, "payload": payload});
        for client in clients {
            connect::send(&client, msg.clone());
        }
    });
}

/// The desktop's link went down: its screencasts end.
pub fn drop_client(client: &str) {
    let gone: Vec<(String, String)> = {
        let mut attached = ATTACHED.lock();
        let a = attached.get_or_insert_with(HashMap::new);
        let ids: Vec<String> = a.iter().filter(|(_, (c, _))| c == client).map(|(id, _)| id.clone()).collect();
        ids.into_iter().filter_map(|id| a.remove(&id).map(|(_, ws)| (id, ws))).collect()
    };
    if let Some(a) = ADAPT.lock().as_mut() {
        for (id, _) in &gone {
            a.remove(id);
        }
    }
    for (id, ws) in gone {
        if unmirror(&id) {
            continue;
        }
        tauri::async_runtime::spawn(async move {
            let _ = browser::browser_detach(backend::app().state::<BrowserManager>(), ws, id).await;
        });
    }
}

/// Picture quality per screencast, following the link: frames that take long from here to the
/// desktop's `frameDone` (a slow relay, a busy desktop) get lighter; quick ones heavier. When the
/// desktop pins a quality (`fixed = Some(q)`), adaptation is paused.
struct Adapt {
    quality: u8,
    max: u8,
    fixed: Option<u8>,
    sent: VecDeque<Instant>,
    /// Smoothed send → frameDone time, ms.
    ms: f64,
    since_change: u32,
}

static ADAPT: Mutex<Option<HashMap<String, Adapt>>> = Mutex::new(None);

/// Parses optional `quality` and `maxFps` fields from an `attach` or `stream` message.
fn parse_stream_request(msg: &Value) -> (Option<u8>, Option<u32>) {
    let quality = msg
        .get("quality")
        .and_then(Value::as_u64)
        .map(|q| browser::clamp_quality(q.min(u8::MAX as u64) as u8));
    let max_fps = msg
        .get("maxFps")
        .and_then(Value::as_u64)
        .map(|f| if f == 0 { 0 } else { (f as u32).clamp(5, 120) });
    (quality, max_fps)
}

/// Builds the initial `Adapt` state for a screencast: pinned when the desktop picked a quality,
/// otherwise adaptive from `relay_rtt`.
fn init_adapt(relay_rtt: Option<Option<u32>>, requested_quality: Option<u8>) -> (u8, Adapt) {
    match requested_quality.map(browser::clamp_quality) {
        Some(q) => (q, Adapt { quality: q, max: q, fixed: Some(q), sent: Default::default(), ms: 0.0, since_change: 0 }),
        None => {
            let (quality, max) = start_quality(relay_rtt);
            (quality, Adapt { quality, max, fixed: None, sent: Default::default(), ms: 0.0, since_change: 0 })
        }
    }
}

/// Where a screencast starts: full quality on the LAN; on the relay by its round trip.
fn start_quality(relay_rtt: Option<Option<u32>>) -> (u8, u8) {
    match relay_rtt {
        None => (80, 80),
        Some(Some(rtt)) if rtt < 80 => (65, 75),
        Some(Some(rtt)) if rtt < 200 => (55, 75),
        Some(Some(_)) => (40, 75),
        // Not measured yet: the middle, and the frame times take it from there.
        Some(None) => (55, 75),
    }
}

/// The next quality, if it should change: down after a few slow frames, up after many quick ones.
fn next_quality(quality: u8, max: u8, ms: f64, since_change: u32) -> Option<u8> {
    if since_change >= 8 && ms > 400.0 && quality > 30 {
        Some(quality.saturating_sub(15).max(30))
    } else if since_change >= 40 && ms < 120.0 && quality < max {
        Some((quality + 10).min(max))
    } else {
        None
    }
}

/// A frame of `attach` went out.
fn frame_sent(attach: &str) {
    if let Some(a) = ADAPT.lock().as_mut().and_then(|m| m.get_mut(attach))
        && a.fixed.is_none()
    {
        a.sent.push_back(Instant::now());
    }
}

/// The desktop drew a frame of `attach`: the quality to restart at, if it should change.
fn frame_done(attach: &str) -> Option<u8> {
    let mut adapt = ADAPT.lock();
    let a = adapt.as_mut()?.get_mut(attach)?;
    if a.fixed.is_some() {
        return None;
    }
    let at = a.sent.pop_front()?;
    let ms = at.elapsed().as_secs_f64() * 1000.0;
    a.ms = if a.since_change == 0 { ms } else { a.ms * 0.8 + ms * 0.2 };
    a.since_change += 1;
    let next = next_quality(a.quality, a.max, a.ms, a.since_change)?;
    if std::env::var_os("WINFER_CONNECT_TRACE").is_some() {
        eprintln!("[browser] {attach}: frames take {:.0} ms, quality {} → {next}", a.ms, a.quality);
    }
    a.quality = next;
    a.sent.clear();
    a.since_change = 0;
    Some(next)
}

/// A tab of this desktop that another one watches. Its pictures are taken one at a time, so it
/// neither ends the local panel's screencast nor changes the page's size.
struct Mirror {
    client: String,
    workspace: String,
    tab: String,
    /// The widest picture the watching panel can show, in pixels.
    max_width: u32,
    /// 0: as many as the link carries.
    max_fps: u32,
    /// The size the desktop asked for, and when.
    asked: Value,
    asked_at: Instant,
    /// The page's size the desktop was told, for it isn't the one it asked for.
    told: Option<(u32, u32)>,
    /// What it was told lately: it answers each with a `resize` to that size.
    told_before: Vec<((u32, u32), Instant)>,
    /// The size the page had instead of the one it was given, and was given again.
    corrected: Option<(u32, u32)>,
    /// When the picture went out that the desktop hasn't drawn yet.
    sent: Option<Instant>,
    /// The desktop drew the picture, or did something on the page.
    wake: Arc<tokio::sync::Notify>,
}

static MIRRORS: Mutex<Option<HashMap<String, Mirror>>> = Mutex::new(None);

/// A picture whose `frameDone` never came doesn't hold up the next one longer than this.
const DRAWN_BY: Duration = Duration::from_secs(2);
/// How often a page that doesn't change is looked at: at first, and after a while.
const IDLE: (Duration, Duration) = (Duration::from_millis(30), Duration::from_millis(250));

/// How long a page may take to have the size it was given.
const SIZED_BY: Duration = Duration::from_millis(400);
/// How long an answer to a size that was told may take.
const ANSWERED_BY: Duration = Duration::from_secs(3);

/// What a page's size means for a desktop that watches it.
#[derive(Debug, PartialEq)]
enum News {
    Nothing,
    /// It lost the size this desktop gave it.
    Correct,
    /// It has one this desktop didn't ask for.
    Tell,
    /// It has the one this desktop asked for again.
    Back,
}

fn near(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1
}

impl Mirror {
    /// What to do about the page being `size`; `given`: this desktop asked last.
    fn news(&self, size: (u32, u32), given: bool) -> News {
        if near(size, size_of(&self.asked)) {
            return if self.told.is_some() { News::Back } else { News::Nothing };
        }
        if self.told == Some(size) || (given && self.asked_at.elapsed() <= SIZED_BY) {
            return News::Nothing;
        }
        if given && self.corrected != Some(size) { News::Correct } else { News::Tell }
    }

    fn tell(&mut self, size: Option<(u32, u32)>) {
        self.told_before.retain(|(_, at)| at.elapsed() < ANSWERED_BY);
        if let Some(old) = std::mem::replace(&mut self.told, size) {
            self.told_before.push((old, Instant::now()));
        }
    }

    /// Whether a `resize` to `viewport` only follows what the desktop was told, or repeats what it
    /// asked for: it's nobody's wish then, and mustn't take the size from who has it (two desktops
    /// would go on taking it from each other).
    fn follows(&self, viewport: &Value) -> bool {
        let size = size_of(viewport);
        self.told.is_some_and(|t| near(t, size))
            || self.told_before.iter().any(|(t, at)| at.elapsed() < ANSWERED_BY && near(*t, size) && !near(*t, size_of(&self.asked)))
            || (self.told.is_none() && *viewport == self.asked)
    }

    fn ask(&mut self, viewport: &Value) {
        self.asked = viewport.clone();
        self.asked_at = Instant::now();
        self.corrected = None;
        self.tell(None);
    }
}

/// Tells `client` the size of a tab, or (None) that it's as it asked. `held`: another machine has
/// it that way, so it's not to be kept.
fn tell_size(client: &str, workspace: &str, tab: &str, size: Option<(u32, u32)>, held: bool) {
    let (width, height) = size.unwrap_or_default();
    let payload = json!({"workspaceId": workspace, "targetId": tab, "width": width, "height": height, "held": held});
    connect::send(client, json!({"t": "browser.event", "event": "browser://viewport", "payload": payload}));
}

fn size_of(viewport: &Value) -> (u32, u32) {
    let side = |key: &str| viewport[key].as_u64().unwrap_or(0) as u32;
    (side("width"), side("height"))
}

/// How wide a picture fills the watching panel, with a cap that is lower on the relay.
fn picture_width(viewport: &Value, relay: bool) -> u32 {
    let width = viewport["width"].as_f64().unwrap_or(1280.0) * viewport["deviceScaleFactor"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
    (width.round() as u32).clamp(400, if relay { 1600 } else { 2560 })
}

/// Starts sending pictures of `m`'s tab.
fn mirror(attach: String, m: Mirror) {
    MIRRORS.lock().get_or_insert_with(HashMap::new).insert(attach.clone(), m);
    tauri::async_runtime::spawn(pump(attach));
}

/// Ends a mirror (false: `attach` is none).
fn unmirror(attach: &str) -> bool {
    let Some(m) = MIRRORS.lock().as_mut().and_then(|m| m.remove(attach)) else { return false };
    m.wake.notify_one();
    unwatch(m.workspace, m.tab, attach.to_string());
    true
}

/// The desktop that watched `tab` under `attach` doesn't any more.
fn unwatch(workspace: String, tab: String, attach: String) {
    tauri::async_runtime::spawn(async move { browser::browser_unwatched(&backend::app().state::<BrowserManager>(), &workspace, &tab, &attach).await });
}

/// The desktop drew a mirror's picture (false: `attach` is no mirror).
fn mirror_drawn(attach: &str) -> bool {
    let mut mirrors = MIRRORS.lock();
    let Some(m) = mirrors.as_mut().and_then(|m| m.get_mut(attach)) else { return false };
    m.sent = None;
    m.wake.notify_one();
    true
}

/// A desktop did something on a page of `workspace`: its mirrors look right away.
fn acted(workspace: &str) {
    for m in MIRRORS.lock().iter().flat_map(|m| m.values()).filter(|m| m.workspace == workspace) {
        m.wake.notify_one();
    }
}

/// Sends pictures of the mirror `attach` while its tab is open and someone watches.
async fn pump(attach: String) {
    let app = backend::app();
    let manager = app.state::<BrowserManager>();
    let Some((ws, tab)) = MIRRORS.lock().as_ref().and_then(|m| m.get(&attach)).map(|m| (m.workspace.clone(), m.tab.clone())) else { return };
    match TabPictures::new(app, &manager, &ws, &tab).await {
        Ok(mut pictures) => {
            send_pictures(&attach, &manager, &mut pictures).await;
            pictures.end().await;
        }
        Err(e) => eprintln!("[browser] watching tab {tab}: {e}"),
    }
    unmirror(&attach);
}

async fn send_pictures(attach: &str, manager: &BrowserManager, pictures: &mut TabPictures) {
    let mut last = 0u64;
    let mut idle = IDLE.0;
    loop {
        let (client, ws, tab, max_width, max_fps, asked_at, sent, wake) = {
            let mirrors = MIRRORS.lock();
            let Some(m) = mirrors.as_ref().and_then(|m| m.get(attach)) else { return };
            (m.client.clone(), m.workspace.clone(), m.tab.clone(), m.max_width, m.max_fps, m.asked_at, m.sent, m.wake.clone())
        };
        if let Some(left) = sent.and_then(|at| DRAWN_BY.checked_sub(at.elapsed())) {
            let _ = tokio::time::timeout(left, wake.notified()).await;
            continue;
        }
        // Its tab closed: nothing to show, and looking would start the browser again.
        if !manager.has_tab(&ws, &tab) {
            return;
        }
        let quality = ADAPT.lock().as_ref().and_then(|a| a.get(attach)).map_or(70, |a| a.quality);
        let began = Instant::now();
        let (shot, w, h) = match pictures.take(quality).await {
            Ok(shot) => shot,
            Err(e) => {
                if std::env::var_os("WINFER_CONNECT_TRACE").is_some() {
                    eprintln!("[browser] {attach}: {e}");
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
        };
        let size = (w.round() as u32, h.round() as u32);
        let holder = browser::browser_size_holder(manager, &ws, &tab);
        let news = {
            let mut mirrors = MIRRORS.lock();
            let Some(m) = mirrors.as_mut().and_then(|m| m.get_mut(attach)) else { return };
            // Asked for another size meanwhile: this one says nothing.
            let news = if m.asked_at == asked_at { m.news(size, holder == Some(Who::Watcher(attach.to_string()))) } else { News::Nothing };
            match news {
                News::Nothing => {}
                News::Correct => (m.corrected, m.asked_at) = (Some(size), Instant::now()),
                News::Tell => m.tell(Some(size)),
                News::Back => m.tell(None),
            }
            news
        };
        match news {
            News::Nothing => {}
            News::Correct => {
                let _ = browser::browser_size_again(manager, &ws, &tab).await;
                continue;
            }
            News::Tell => tell_size(&client, &ws, &tab, Some(size), matches!(holder, Some(Who::Host)) || matches!(&holder, Some(Who::Watcher(id)) if id != attach)),
            News::Back => tell_size(&client, &ws, &tab, None, false),
        }
        let mut hasher = DefaultHasher::new();
        shot.hash(&mut hasher);
        let hash = hasher.finish();
        if hash == last {
            if tokio::time::timeout(idle, wake.notified()).await.is_ok() {
                idle = IDLE.0;
            } else {
                idle = (idle * 2).min(IDLE.1);
            }
            continue;
        }
        (last, idle) = (hash, IDLE.0);
        // Only a new picture is made smaller: most are the same again.
        let Ok(picture) = tauri::async_runtime::spawn_blocking(move || crate::picture::fit_base64(shot, max_width, quality)).await else { return };
        {
            let mut mirrors = MIRRORS.lock();
            let Some(m) = mirrors.as_mut().and_then(|m| m.get_mut(attach)) else { return };
            m.sent = Some(Instant::now());
        }
        frame_sent(attach);
        connect::send(&client, json!({"t": "browser.frame", "attachId": attach, "data": picture}));
        if max_fps > 0
            && let Some(rest) = Duration::from_secs_f64(1.0 / f64::from(max_fps)).checked_sub(began.elapsed())
        {
            tokio::time::sleep(rest).await;
        }
    }
}

fn peer_relay_rtt(client: &str) -> Option<Option<u32>> {
    connect::get().and_then(|c| {
        c.status()
            .peers
            .into_iter()
            .find(|p| p.peer_id == client && matches!(p.link.via, Some("relay" | "direct")))
            .map(|p| p.link.rtt_ms)
    })
}

fn s(msg: &Value, key: &str) -> String {
    msg[key].as_str().unwrap_or_default().to_string()
}

/// Input events, applied one after another (a press must not overtake the move before it).
static INPUT: OnceLock<async_channel::Sender<(String, Value)>> = OnceLock::new();

fn queue_input(waiting: &mut VecDeque<((String, Value), Value)>, client: String, mut msg: Value) {
    let params = msg["params"].take();
    input_queue::push(waiting, (client, msg), params);
}

/// Answers a `browser.call` from `client` (a paired desktop).
pub fn on_request(client: &str, msg: &Value) {
    let Some(host) = HOST.get() else {
        // Still starting: no browser is open yet.
        if !msg["id"].is_null() {
            let mut answer = if msg["op"] == "list" { json!({"t": "ack", "ok": true, "value": []}) } else { json!({"t": "ack", "ok": false, "error": "That machine is still starting."}) };
            answer["id"] = msg["id"].clone();
            connect::send(client, answer);
        }
        return;
    };
    let (client, msg) = (client.to_string(), msg.clone());
    if msg["op"] == "input" {
        let queue = INPUT.get_or_init(|| {
            let (tx, rx) = async_channel::unbounded::<(String, Value)>();
            tauri::async_runtime::spawn(async move {
                // Merged while the page is busy, with adaptive 1-2 in-flight pipelining for smooth
                // scrolling on fast pages and bounded backpressure on slow pages.
                let mut waiting = VecDeque::new();
                let mut window = input_queue::AdaptiveWindow::new();
                let mut in_flight: usize = 0;
                let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel::<Duration>();
                loop {
                    while let Ok(rtt) = done_rx.try_recv() {
                        in_flight = in_flight.saturating_sub(1);
                        window.record_rtt(rtt, Instant::now());
                    }
                    while let Ok((client, msg)) = rx.try_recv() {
                        queue_input(&mut waiting, client, msg);
                    }
                    while let Some((_, front_params)) = waiting.front() {
                        let is_cont = input_queue::is_continuous(front_params);
                        if is_cont && in_flight >= window.limit(Instant::now()) {
                            break;
                        }
                        let ((_, msg), params) = waiting.pop_front().unwrap();
                        let ws = s(&msg, "workspaceId");
                        if !host.has(&ws) {
                            continue;
                        }
                        let app = backend::app();
                        let sent_at = Instant::now();
                        if let Ok(waiter) = browser::browser_input_start(
                            app.clone(),
                            &app.state::<BrowserManager>(),
                            ws.clone(),
                            s(&msg, "tab"),
                            s(&msg, "method"),
                            params,
                        )
                        .await
                        {
                            if is_cont {
                                in_flight += 1;
                                let done_tx = done_tx.clone();
                                tauri::async_runtime::spawn(async move {
                                    let _ = waiter.await;
                                    acted(&ws);
                                    let _ = done_tx.send(sent_at.elapsed());
                                });
                            } else {
                                tauri::async_runtime::spawn(async move {
                                    let _ = waiter.await;
                                    acted(&ws);
                                });
                            }
                        }
                    }
                    tokio::select! {
                        ev = rx.recv() => match ev {
                            Ok((client, msg)) => queue_input(&mut waiting, client, msg),
                            Err(_) => break,
                        },
                        Some(rtt) = done_rx.recv(), if in_flight > 0 => {
                            in_flight = in_flight.saturating_sub(1);
                            window.record_rtt(rtt, Instant::now());
                        }
                    }
                }
            });
            tx
        });
        let _ = queue.try_send((client, msg));
        return;
    }
    if msg["op"] == "frameDone" && msg["id"].is_null() {
        let ws = s(&msg, "workspaceId");
        let attach = s(&msg, "attachId");
        if host.has(&ws) {
            let new_quality = frame_done(&attach);
            if mirror_drawn(&attach) {
                return;
            }
            let app = backend::app();
            browser::browser_frame_done_sync(&app.state::<BrowserManager>(), &ws, &attach);
            if let Some(quality) = new_quality {
                tauri::async_runtime::spawn(async move {
                    let _ = browser::set_live_quality(&app.state::<BrowserManager>(), &ws, &attach, quality).await;
                });
            }
        }
        return;
    }
    tauri::async_runtime::spawn(async move {
        let result = call(host, &client, &msg).await;
        // Input and frame acks aren't answered.
        if msg["id"].is_null() {
            return;
        }
        let mut answer = match result {
            Ok(value) => json!({"t": "ack", "ok": true, "value": value}),
            Err(e) => json!({"t": "ack", "ok": false, "error": e}),
        };
        answer["id"] = msg["id"].clone();
        connect::send(&client, answer);
    });
}

async fn call(host: &Host, client: &str, msg: &Value) -> Result<Value, String> {
    let app = backend::app();
    let manager = || app.state::<BrowserManager>();
    let op = msg["op"].as_str().unwrap_or_default();
    if op == "list" {
        let names: HashMap<String, String> = (host.workspaces)().into_iter().collect();
        let open = manager().open_tabs();
        return Ok(Value::Array(open.into_iter().filter(|(id, _)| !host.mirrors || names.contains_key(id)).map(|(id, tabs)| json!({"workspaceId": id, "workspace": names.get(&id), "tabs": tabs})).collect()));
    }
    if op == "status" {
        return browser::browser_status(app.clone()).map(|s| json!(s)).map_err(|e| e.to_string());
    }
    if op == "install" {
        return browser::browser_install(app.clone()).await.map(|e| json!(e)).map_err(|e| e.to_string());
    }
    // Only this machine's workspaces (each gets a browser profile of its own).
    let ws = s(msg, "workspaceId");
    if !host.has(&ws) {
        return Err("That workspace isn't on this machine.".into());
    }
    let tab = s(msg, "tab");
    let f = |key: &str| msg[key].as_f64().unwrap_or(0.0);
    let done = |r: Result<(), String>| r.map(|_| Value::Null);
    if host.mirrors {
        match op {
            "attach" => {
                let attach = s(msg, "attachId");
                let (quality, fps) = parse_stream_request(msg);
                ADAPT.lock().get_or_insert_with(HashMap::new).insert(attach.clone(), init_adapt(peer_relay_rtt(client), quality).1);
                ATTACHED.lock().get_or_insert_with(HashMap::new).insert(attach.clone(), (client.to_string(), ws.clone()));
                let watched = match serde_json::from_value(msg["viewport"].clone()) {
                    Ok(viewport) => browser::browser_watched(app, &manager(), &ws, &tab, &attach, viewport).await,
                    Err(e) => Err(e.to_string()),
                };
                let mut attached = ATTACHED.lock();
                if let Err(e) = watched {
                    if let Some(a) = attached.as_mut() {
                        a.remove(&attach);
                    }
                    unwatch(ws, tab, attach);
                    return Err(e);
                }
                // Detached, or the link went, while that took (the lock keeps one from slipping
                // in before the mirror is there to end).
                if !attached.as_ref().is_some_and(|a| a.contains_key(&attach)) {
                    unwatch(ws, tab, attach);
                    return Ok(Value::Null);
                }
                mirror(attach, Mirror {
                    client: client.to_string(),
                    workspace: ws,
                    tab,
                    max_width: picture_width(&msg["viewport"], peer_relay_rtt(client).is_some()),
                    max_fps: fps.unwrap_or(0),
                    asked: msg["viewport"].clone(),
                    asked_at: Instant::now(),
                    told: None,
                    told_before: Vec::new(),
                    corrected: None,
                    sent: None,
                    wake: Arc::default(),
                });
                return Ok(Value::Null);
            }
            "resize" => {
                let viewport: browser::Viewport = serde_json::from_value(msg["viewport"].clone()).map_err(|e| e.to_string())?;
                let relay = peer_relay_rtt(client).is_some();
                let mut asking = Vec::new();
                for (attach, m) in MIRRORS.lock().iter_mut().flatten().filter(|(_, m)| m.client == client && m.workspace == ws && m.tab == tab) {
                    if m.follows(&msg["viewport"]) {
                        // It got to know of a size it has replaced since.
                        if m.told.is_none() && !near(size_of(&msg["viewport"]), size_of(&m.asked)) {
                            tell_size(client, &ws, &tab, None, false);
                        }
                        continue;
                    }
                    m.max_width = picture_width(&msg["viewport"], relay);
                    m.ask(&msg["viewport"]);
                    asking.push(attach.clone());
                }
                for attach in asking {
                    browser::browser_watched(app, &manager(), &ws, &tab, &attach, viewport.clone()).await?;
                    let mut mirrors = MIRRORS.lock();
                    match mirrors.as_mut().and_then(|m| m.get_mut(&attach)) {
                        // From now on: a picture taken in between has neither size for sure.
                        Some(m) if m.asked == msg["viewport"] => {
                            m.asked_at = Instant::now();
                            m.wake.notify_one();
                        }
                        Some(_) => {}
                        // It left while that took.
                        None => unwatch(ws.clone(), tab.clone(), attach),
                    }
                }
                return Ok(Value::Null);
            }
            "stream" => {
                let attach = s(msg, "attachId");
                let (quality, fps) = parse_stream_request(msg);
                if msg.get("quality").is_some() && MIRRORS.lock().as_ref().is_some_and(|m| m.contains_key(&attach)) {
                    ADAPT.lock().get_or_insert_with(HashMap::new).insert(attach.clone(), init_adapt(peer_relay_rtt(client), quality).1);
                }
                if let (Some(m), Some(fps)) = (MIRRORS.lock().as_mut().and_then(|m| m.get_mut(&attach)), fps) {
                    m.max_fps = fps;
                }
                return Ok(Value::Null);
            }
            _ => {}
        }
    }
    match op {
        "open" => browser::browser_open(app.clone(), manager(), ws).await.map(|t| json!(t)).map_err(|e| e.to_string()),
        "newTab" => browser::browser_new_tab(app.clone(), manager(), ws, s(msg, "url")).await.map(Value::String).map_err(|e| e.to_string()),
        "closeTab" => done(browser::browser_close_tab(app.clone(), manager(), ws, tab).await.map_err(|e| e.to_string())),
        "navigate" => done(browser::browser_navigate(app.clone(), manager(), ws, tab, s(msg, "url")).await.map_err(|e| e.to_string())),
        "reload" => done(browser::browser_reload(app.clone(), manager(), ws, tab, msg["ignoreCache"] == true).await.map_err(|e| e.to_string())),
        "stopLoading" => done(browser::browser_stop_loading(app.clone(), manager(), ws, tab).await.map_err(|e| e.to_string())),
        "downloadCancel" => done(browser::downloads::browser_download_cancel(app.clone(), manager(), ws, s(msg, "id")).await.map_err(|e| e.to_string())),
        "downloadRetry" => browser::downloads::browser_download_retry(app.clone(), manager(), ws, s(msg, "url")).await.map(|tab| json!(tab)).map_err(|e| e.to_string()),
        "history" => done(browser::browser_history(app.clone(), manager(), ws, tab, msg["delta"].as_i64().unwrap_or(0)).await.map_err(|e| e.to_string())),
        "input" => done(browser::browser_input(app.clone(), manager(), ws, tab, s(msg, "method"), msg["params"].clone()).await.map_err(|e| e.to_string())),
        "resize" => {
            let viewport = serde_json::from_value(msg["viewport"].clone()).map_err(|e| e.to_string())?;
            done(browser::browser_resize(app.clone(), manager(), ws, tab, viewport).await.map_err(|e| e.to_string()))
        }
        "attach" => {
            let viewport = serde_json::from_value(msg["viewport"].clone()).map_err(|e| e.to_string())?;
            let attach = s(msg, "attachId");
            let (req_quality, req_fps) = parse_stream_request(msg);
            // Over the relay (not the LAN), lighter frames unless the desktop pinned a quality.
            let (quality, adapt) = init_adapt(peer_relay_rtt(client), req_quality);
            browser::set_screencast_options(&attach, Some(quality), req_fps.unwrap_or(0));
            ADAPT.lock().get_or_insert_with(HashMap::new).insert(attach.clone(), adapt);
            ATTACHED.lock().get_or_insert_with(HashMap::new).insert(attach.clone(), (client.to_string(), ws.clone()));
            let (to, id) = (client.to_string(), attach.clone());
            // Forward Chrome's base64 JPEG payload directly without decoding and re-encoding.
            let on_frame: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |data| {
                frame_sent(&id);
                connect::send(&to, json!({"t": "browser.frame", "attachId": id, "data": data}));
            });
            done(browser::browser_attach_base64(app.clone(), &manager(), ws, tab, viewport, attach, on_frame).await.map_err(|e| e.to_string()))
        }
        "stream" => {
            let attach = s(msg, "attachId");
            let (req_quality, req_fps) = parse_stream_request(msg);
            let live_quality = if msg.get("quality").is_some() {
                let (quality, adapt) = init_adapt(peer_relay_rtt(client), req_quality);
                ADAPT.lock().get_or_insert_with(HashMap::new).insert(attach.clone(), adapt);
                Some(quality)
            } else {
                None
            };
            done(browser::set_live_stream(&manager(), &ws, &attach, live_quality, req_fps).await.map_err(|e| e.to_string()))
        }
        "frameDone" => {
            let attach = s(msg, "attachId");
            if let Some(quality) = frame_done(&attach) {
                let _ = browser::set_live_quality(&manager(), &ws, &attach, quality).await;
            }
            done(browser::browser_frame_done(manager(), ws, attach).await.map_err(|e| e.to_string()))
        }
        "detach" => {
            let attach = s(msg, "attachId");
            if let Some(a) = ATTACHED.lock().as_mut() {
                a.remove(&attach);
            }
            if let Some(a) = ADAPT.lock().as_mut() {
                a.remove(&attach);
            }
            if unmirror(&attach) {
                return Ok(Value::Null);
            }
            done(browser::browser_detach(manager(), ws, attach).await.map_err(|e| e.to_string()))
        }
        "certs" => done(browser::browser_allow_invalid_certificates(app.clone(), manager(), ws, msg["allow"] == true).await.map_err(|e| e.to_string())),
        "consoleClear" => done(browser::inspect::browser_console_clear(app.clone(), manager(), ws, tab).await.map_err(|e| e.to_string())),
        "selectProbe" => browser::browser_select_probe(app.clone(), manager(), ws, tab, f("x"), f("y")).await.map(|v| v.unwrap_or_default()).map_err(|e| e.to_string()),
        "selectPick" => done(browser::browser_select_pick(app.clone(), manager(), ws, tab, msg["index"].as_i64()).await.map_err(|e| e.to_string())),
        "selection" => browser::browser_selection(app.clone(), manager(), ws, tab).await.map(Value::String).map_err(|e| e.to_string()),
        "selectionInfo" => browser::browser_selection_info(app.clone(), manager(), ws, tab, msg["fireCopy"] != false).await.map_err(|e| e.to_string()),
        "cursorAt" => browser::browser_cursor_at(app.clone(), manager(), ws, tab, f("x"), f("y")).await.map(Value::String).map_err(|e| e.to_string()),
        "agentTarget" => browser::browser_agent_target(app.clone(), manager(), ws, tab, msg["x"].as_f64().zip(msg["y"].as_f64())).await.map(|v| json!(v)).map_err(|e| e.to_string()),
        "contextAt" => browser::browser_context_at(app.clone(), manager(), ws, tab, f("x"), f("y")).await.map_err(|e| e.to_string()),
        "find" => browser::browser_find(app.clone(), manager(), ws, tab, s(msg, "query"), msg["index"].as_i64()).await.map_err(|e| e.to_string()),
        "dialog" => done(browser::browser_handle_dialog(app.clone(), manager(), ws, tab, msg["accept"] == true, msg["promptText"].as_str().map(str::to_string)).await.map_err(|e| e.to_string())),
        "imageAt" => browser::browser_image_at(app.clone(), manager(), ws, tab, f("x"), f("y"), msg["withData"] == true).await.map(|v| v.unwrap_or_default()).map_err(|e| e.to_string()),
        "pickStart" => done(browser::inspect::browser_pick_start(app.clone(), manager(), ws, tab).await.map_err(|e| e.to_string())),
        "pickCancel" => done(browser::inspect::browser_pick_cancel(app.clone(), manager(), ws, tab).await.map_err(|e| e.to_string())),
        "pickHover" => browser::inspect::browser_pick_hover(app.clone(), manager(), ws, tab, f("x"), f("y")).await.map(|v| json!(v)).map_err(|e| e.to_string()),
        "pasteText" => done(browser::browser_paste_text(app.clone(), manager(), ws, tab, s(msg, "text")).await.map_err(|e| e.to_string())),
        "pasteImage" => done(browser::browser_paste_image(app.clone(), manager(), ws, tab, s(msg, "data"), s(msg, "mime")).await.map_err(|e| e.to_string())),
        _ => Err(format!("That machine's browser can't {op} yet.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_starts_by_link_and_follows_frame_times() {
        assert_eq!(start_quality(None), (80, 80));
        assert_eq!(start_quality(Some(Some(40))), (65, 75));
        assert_eq!(start_quality(Some(Some(150))), (55, 75));
        assert_eq!(start_quality(Some(Some(400))), (40, 75));
        assert_eq!(start_quality(Some(None)), (55, 75));
        // Slow frames: down by 15, not below 30, and only after a few.
        assert_eq!(next_quality(55, 75, 600.0, 3), None);
        assert_eq!(next_quality(55, 75, 600.0, 8), Some(40));
        assert_eq!(next_quality(40, 75, 600.0, 8), Some(30));
        assert_eq!(next_quality(30, 75, 900.0, 50), None);
        // Quick frames: up by 10 after many, up to the link's cap.
        assert_eq!(next_quality(55, 75, 80.0, 20), None);
        assert_eq!(next_quality(55, 75, 80.0, 40), Some(65));
        assert_eq!(next_quality(70, 75, 80.0, 40), Some(75));
        assert_eq!(next_quality(75, 75, 80.0, 40), None);
        assert_eq!(next_quality(55, 75, 250.0, 100), None);
    }

    #[test]
    fn events_go_to_the_desktops_they_are_for() {
        let of = |event: &str, payload: Value, mirrors: bool| audience(event, &payload, mirrors, |ws| ws == "w1");
        assert_eq!(of("browser://tabs", json!({"workspaceId": "w1"}), true), Audience::Desktops);
        assert_eq!(of("pty://exit", json!({"workspaceId": "w1"}), true), Audience::Nobody);
        // What this desktop shows of another machine isn't passed on (they'd echo it forever).
        assert_eq!(of("browser://tabs", json!({"workspaceId": "peer|w1"}), true), Audience::Nobody);
        assert_eq!(of("browser://disconnected", json!("peer|w1"), false), Audience::Nobody);
        // A desktop's hidden workspaces stay its own; a server tells of all of them.
        assert_eq!(of("browser://tabs", json!({"workspaceId": "hidden"}), true), Audience::Nobody);
        assert_eq!(of("browser://tabs", json!({"workspaceId": "hidden"}), false), Audience::Desktops);
        // The local panel's page size and screencast aren't the mirror's.
        assert_eq!(of("browser://viewport", json!({"workspaceId": "w1"}), true), Audience::Nobody);
        assert_eq!(of("browser://viewport", json!({"workspaceId": "w1"}), false), Audience::Desktops);
        assert_eq!(of("browser://disconnected", json!("w1"), true), Audience::Nobody);
        assert_eq!(of("browser://disconnected", json!("w1"), false), Audience::Desktops);
        assert_eq!(of("browser://console", json!({"workspaceId": "w1"}), true), Audience::Watchers);
    }

    fn viewport(width: u32, height: u32) -> Value {
        json!({"width": width, "height": height, "deviceScaleFactor": 2.0, "mobile": false})
    }

    fn mirror_at(width: u32, height: u32) -> Mirror {
        Mirror {
            client: String::new(),
            workspace: String::new(),
            tab: String::new(),
            max_width: 800,
            max_fps: 0,
            asked: viewport(width, height),
            asked_at: Instant::now(),
            told: None,
            told_before: Vec::new(),
            corrected: None,
            sent: None,
            wake: Arc::default(),
        }
    }

    fn earlier(by: Duration) -> Instant {
        Instant::now().checked_sub(by).expect("this machine runs for a while")
    }

    #[test]
    fn tells_a_page_size_the_desktop_did_not_ask_for() {
        let mut m = mirror_at(600, 900);
        assert_eq!(m.news((600, 901), false), News::Nothing);
        // Another machine has the page: said at once, and once.
        assert_eq!(m.news((800, 600), false), News::Tell);
        m.tell(Some((800, 600)));
        assert_eq!(m.news((800, 600), false), News::Nothing);
        assert_eq!(m.news((820, 600), false), News::Tell);
        // That one left.
        assert_eq!(m.news((600, 900), true), News::Back);
        m.tell(None);
        assert_eq!(m.news((600, 900), true), News::Nothing);
    }

    #[test]
    fn a_page_that_loses_the_size_it_was_given_gets_it_again_once() {
        let mut m = mirror_at(600, 900);
        assert_eq!(m.news((800, 600), true), News::Nothing, "an older size is on its way out");
        m.asked_at = earlier(SIZED_BY * 2);
        assert_eq!(m.news((800, 600), true), News::Correct);
        m.corrected = Some((800, 600));
        assert_eq!(m.news((800, 600), true), News::Tell, "it won't have it");
    }

    #[test]
    fn following_a_told_size_is_not_asking_for_it() {
        let mut m = mirror_at(600, 900);
        assert!(m.follows(&viewport(600, 900)), "asked for already");
        assert!(!m.follows(&viewport(610, 900)));
        m.tell(Some((800, 600)));
        m.tell(Some((820, 600)));
        // The other machine resizes on: answers to its last sizes come late.
        assert!(m.follows(&viewport(820, 600)) && m.follows(&viewport(800, 600)));
        // Its own size again, or a new one: it wants the page.
        assert!(!m.follows(&viewport(600, 900)) && !m.follows(&viewport(610, 900)));
        m.ask(&viewport(610, 900));
        assert_eq!((m.told, m.corrected), (None, None));
        assert!(m.follows(&viewport(820, 600)), "an answer that crossed its asking");
        for (_, at) in &mut m.told_before {
            *at = earlier(ANSWERED_BY * 2);
        }
        assert!(!m.follows(&viewport(820, 600)), "by now it's a wish");
        assert!(!m.follows(&json!({"width": 610, "height": 900, "deviceScaleFactor": 1.0, "mobile": false})), "same size, another density");
    }

    #[test]
    fn pictures_fit_the_watching_panel() {
        assert_eq!(picture_width(&json!({"width": 600, "deviceScaleFactor": 2.0}), false), 1200);
        assert_eq!(picture_width(&json!({"width": 1500, "deviceScaleFactor": 2.0}), false), 2560);
        assert_eq!(picture_width(&json!({"width": 1500, "deviceScaleFactor": 2.0}), true), 1600);
        assert_eq!(picture_width(&json!({"width": 100, "deviceScaleFactor": 1.0}), true), 400);
        assert_eq!(picture_width(&Value::Null, false), 1280);
    }

    #[test]
    fn stream_request_parsing_and_pinned_vs_adaptive_mode() {
        // Omitted fields preserve legacy defaults.
        assert_eq!(parse_stream_request(&json!({"op": "attach"})), (None, None));
        assert_eq!(parse_stream_request(&json!({"quality": null, "maxFps": 0})), (None, Some(0)));
        assert_eq!(parse_stream_request(&json!({"quality": 10, "maxFps": 300})), (Some(20), Some(120)));
        assert_eq!(parse_stream_request(&json!({"quality": 65, "maxFps": 15})), (Some(65), Some(15)));

        // Pinned quality stays fixed regardless of relay RTT.
        let (q, pinned) = init_adapt(Some(Some(400)), Some(85));
        assert_eq!(q, 85);
        assert_eq!(pinned.fixed, Some(85));

        // Auto mode follows relay RTT.
        let (q, auto) = init_adapt(Some(Some(400)), None);
        assert_eq!(q, 40);
        assert_eq!(auto.fixed, None);
    }
}
