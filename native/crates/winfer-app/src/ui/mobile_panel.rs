//! The side panel on the phone (docs/mobile/protocol.md, "Side panel"): a workspace's browser,
//! the device mirror (Android and iOS Simulators), terminals and files, each usable from the phone.
//!
//! Terminals are Winfer Connect's `term.*` stream with the phone as peer `phone:<device>`. The
//! browser and the Android mirror stream JPEG frames (`panel.frame`), each acknowledged by the
//! phone (`panel.frameDone`) before the next goes out, so the rate follows what its relay carries.
//! Browser frames are screenshots of the tab's viewport (the panel's own screencast stays as it is);
//! Android frames (feed "android", simulators' too) are the mirror's pictures, which runs while a
//! phone watches it.
//! A phone that stops asking (it asks at least every 20 s while open) loses its streams.

use super::*;
use crate::ui::browser::{normalize_url, ops};
use crate::ui::capture::{self, Source};
use winfer_core::scrcpy::Touch;
use crate::model::Workspace;
use crate::ui::viewer::{expand, insert_comment, viewer_projects};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use winfer_backend::browser::{self as browser_backend, BrowserManager};
use winfer_backend::files;

/// A phone silent for this long is gone: its streams stop.
const LEASE: Duration = Duration::from_secs(45);
/// A frame not acknowledged by then counts as lost; the next one goes anyway.
const FRAME_WAIT: Duration = Duration::from_secs(4);
/// Largest file the phone opens: a relay frame is at most 1 MiB, base64'd twice.
const MAX_TEXT: u64 = 400 << 10;
const MAX_IMAGE: u64 = 480 << 10;
const IMAGES: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico"];
/// Biggest file the phone downloads (it holds the whole file in memory to save it).
const MAX_DOWNLOAD: u64 = 512 << 20;
/// Biggest download chunk: a relay frame is at most 1 MiB, base64'd twice.
const DOWNLOAD_CHUNK: u64 = 256 << 10;
use winfer_core::connect_files;

#[derive(Clone, Debug, PartialEq)]
enum Feed {
    Browser { workspace: String, tab: String },
    Android,
}

struct Watch {
    feed: Feed,
    serial: u64,
    max_width: u32,
    quality: u8,
    sent: u64,
    acked: u64,
    sent_at: Instant,
}

#[derive(Default)]
struct Phone {
    seen: Option<Instant>,
    watch: Option<Watch>,
}

static PHONES: LazyLock<Mutex<HashMap<String, Phone>>> = LazyLock::new(Default::default);
static SERIAL: AtomicU64 = AtomicU64::new(1);

/// Any request from the phone renews its lease.
pub(super) fn seen(device: &str) {
    PHONES.lock().entry(device.to_string()).or_default().seen = Some(Instant::now());
}

/// A phone asked for something lately.
pub(super) fn any_phone() -> bool {
    PHONES.lock().values().any(alive)
}

fn alive(p: &Phone) -> bool {
    p.seen.is_some_and(|t| t.elapsed() < LEASE)
}

fn hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// The phone drew frame `seq`: the picture gets lighter when frames take long, heavier when quick.
fn frame_done(device: &str, seq: u64) {
    let mut phones = PHONES.lock();
    let Some(w) = phones.get_mut(device).and_then(|p| p.watch.as_mut()) else { return };
    if seq < w.acked || seq > w.sent {
        return;
    }
    w.acked = seq;
    let ms = w.sent_at.elapsed().as_millis();
    w.quality = next_quality(w.quality, ms);
}

fn next_quality(quality: u8, ms: u128) -> u8 {
    if ms > 700 {
        quality.saturating_sub(8).max(30)
    } else if ms < 180 {
        (quality + 3).min(70)
    } else {
        quality
    }
}

/// Starts streaming `feed` to the phone, replacing what it watched.
fn watch(device: &str, feed: Feed, max_width: u32) {
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    {
        let mut phones = PHONES.lock();
        let p = phones.entry(device.to_string()).or_default();
        p.seen = Some(Instant::now());
        p.watch = Some(Watch { feed, serial, max_width: max_width.clamp(240, 1600), quality: 55, sent: 0, acked: 0, sent_at: Instant::now() });
    }
    let device = device.to_string();
    tauri::async_runtime::spawn(async move { pump(device, serial).await });
}

/// Stops the phone's stream, if it still shows what `left` says (a screen it already left could
/// otherwise stop the next screen's stream).
fn unwatch(device: &str, left: impl Fn(&Feed) -> bool) {
    if let Some(p) = PHONES.lock().get_mut(device)
        && p.watch.as_ref().is_some_and(|w| left(&w.feed))
    {
        p.watch = None;
    }
}

async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// Sends frames of the phone's watch `serial` until it watches something else or goes away.
async fn pump(device: String, serial: u64) {
    let peer = crate::connect::phone_peer(&device);
    let (mut last_hash, mut last_picture, mut last_error) = (0u64, 0u64, None::<String>);
    let mut last_sent = Instant::now() - Duration::from_secs(60);
    loop {
        let (feed, max_width, quality, waiting) = {
            let phones = PHONES.lock();
            let Some(w) = phones.get(&device).filter(|p| alive(p)).and_then(|p| p.watch.as_ref()).filter(|w| w.serial == serial) else { return };
            (w.feed.clone(), w.max_width, w.quality, w.sent > w.acked && w.sent_at.elapsed() < FRAME_WAIT)
        };
        if waiting {
            sleep(20).await;
            continue;
        }
        let frame = match &feed {
            Feed::Browser { workspace, tab } => {
                let app = backend::app();
                let shot = browser_backend::browser_capture(app, &app.state::<BrowserManager>(), workspace, tab, max_width, quality).await;
                match shot {
                    // A still page: the same picture again only now and then.
                    Ok((bytes, ..)) if hash(&bytes) == last_hash && last_sent.elapsed() < Duration::from_secs(5) => None,
                    Ok((bytes, w, h)) => {
                        last_hash = hash(&bytes);
                        // A native view's comes at the screen's pixels (`browser_capture`).
                        let Ok(bytes) = tauri::async_runtime::spawn_blocking(move || winfer_core::picture::fit(&bytes, max_width, quality).unwrap_or(bytes)).await else { continue };
                        Some((bytes, w, h))
                    }
                    Err(e) => {
                        if last_error.as_ref() != Some(&e) {
                            crate::connect::send(&peer, json!({ "t": "panel.error", "feed": "browser", "workspaceId": workspace, "tab": tab, "error": e }));
                            last_error = Some(e);
                        }
                        sleep(1000).await;
                        continue;
                    }
                }
            }
            Feed::Android => {
                let after = last_picture;
                let next = tauri::async_runtime::spawn_blocking(move || capture::newest_jpeg(Source::Android, after, max_width, quality)).await.ok().flatten();
                next.map(|(picture, bytes, w, h)| {
                    last_picture = picture;
                    (bytes, w as f64, h as f64)
                })
            }
        };
        let Some((bytes, width, height)) = frame else {
            sleep(if matches!(feed, Feed::Android) { 30 } else { 250 }).await;
            continue;
        };
        last_error = None;
        let seq = {
            let mut phones = PHONES.lock();
            let Some(w) = phones.get_mut(&device).and_then(|p| p.watch.as_mut()).filter(|w| w.serial == serial) else { return };
            w.sent += 1;
            w.sent_at = Instant::now();
            w.sent
        };
        last_sent = Instant::now();
        let mut msg = json!({
            "t": "panel.frame", "feed": if matches!(feed, Feed::Android) { "android" } else { "browser" },
            "seq": seq, "data": crate::connect_term::b64(&bytes), "width": width, "height": height,
        });
        if let Feed::Browser { workspace, tab } = &feed {
            msg["workspaceId"] = json!(workspace);
            msg["tab"] = json!(tab);
        }
        crate::connect::send(&peer, msg);
        // Room for the phone's input between frames.
        sleep(if matches!(feed, Feed::Android) { 15 } else { 60 }).await;
    }
}

/// Whether the phone may read `path`: it's in a workspace (its folder or an agent's worktree) or
/// open in the viewer.
fn allowed(path: &Path, roots: &[PathBuf], docs: &[String]) -> bool {
    let Ok(real) = path.canonicalize() else { return false };
    roots.iter().filter_map(|r| r.canonicalize().ok()).any(|r| real.starts_with(r)) || docs.iter().any(|d| Path::new(&expand(d)).canonicalize().ok().as_ref() == Some(&real))
}

/// The viewer's files for a phone in workspace `ws`: like the desktop's viewer, every open file,
/// grouped by project (this workspace's first, then the others and "Other files"); `docs` lists
/// them all in that order (what older phones show).
fn phone_docs(docs: &[String], active: Option<&String>, workspaces: &[Workspace], ws: &Workspace) -> Value {
    let local: Vec<String> = docs.iter().filter(|d| !winfer_core::connect_files::is_remote(d)).cloned().collect();
    let mut groups = viewer_projects(&local, workspaces);
    groups.sort_by_key(|g| g.id != ws.id);
    let all: Vec<&String> = groups.iter().flat_map(|g| &g.docs).collect();
    let active = active.filter(|a| all.contains(a));
    let groups: Vec<Value> = groups.iter().map(|g| json!({ "id": g.id, "name": g.name, "docs": g.docs, "here": g.id == ws.id })).collect();
    json!({ "root": expand(&ws.root_dir), "docs": all, "groups": groups, "active": active })
}

fn extension(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn mime(ext: &str) -> &'static str {
    connect_files::mime_for(&format!("f.{ext}"))
}

/// A folder's entries for the phone: folders first, then files, by name (no `.git`).
fn list_dir(dir: &Path) -> Result<Vec<Value>, String> {
    let mut entries: Vec<(bool, String, u64, Option<u64>)> = std::fs::read_dir(dir)
        .map_err(|e| format!("can't open {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name == ".git" || name == ".DS_Store" {
                return None;
            }
            let meta = std::fs::metadata(e.path()).ok()?;
            let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
            Some((meta.is_dir(), name, if meta.is_dir() { 0 } else { meta.len() }, modified))
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    Ok(entries.into_iter().take(2000).map(|(dir, name, size, modified)| json!({ "name": name, "dir": dir, "size": size, "modified": modified })).collect())
}

/// A file as the phone shows it: text (with when it changed), an image, or neither.
fn read_file(path: &str) -> Result<Value, String> {
    let p = Path::new(path);
    let meta = std::fs::metadata(p).map_err(|e| format!("can't open {path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{path} isn't a file"));
    }
    let modified = files::files_modified(path.to_string()).unwrap_or(0);
    if too_big_to_show(path, meta.len()) {
        return Ok(json!({ "path": path, "kind": "large", "size": meta.len(), "modified": modified }));
    }
    let bytes = std::fs::read(p).map_err(|e| format!("can't read {path}: {e}"))?;
    Ok(shown(path, &bytes, meta.len(), modified))
}

/// Whether the phone gets only a "large" notice for a file of `size` bytes.
fn too_big_to_show(path: &str, size: u64) -> bool {
    size > if IMAGES.contains(&extension(path).as_str()) { MAX_IMAGE } else { MAX_TEXT }
}

/// A file's `bytes` as the phone shows them: an image, text, markdown or "binary".
fn shown(path: &str, bytes: &[u8], size: u64, modified: u64) -> Value {
    let ext = extension(path);
    if IMAGES.contains(&ext.as_str()) {
        return json!({ "path": path, "kind": "image", "mime": mime(&ext), "data": crate::connect_term::b64(bytes), "size": size, "modified": modified });
    }
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return json!({ "path": path, "kind": "binary", "size": size, "modified": modified });
    }
    let kind = if matches!(ext.as_str(), "md" | "markdown" | "mdx") { "markdown" } else { "text" };
    json!({ "path": path, "kind": kind, "text": String::from_utf8_lossy(bytes), "size": size, "modified": modified })
}

fn file_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

/// `download_stat` for a local file the phone may read: its name, size and type.
fn download_stat(path: &str) -> Result<Value, String> {
    let info = connect_files::stat(Path::new(path))?;
    download_info(path, info.is_file, info.size, info.modified)
}

fn download_info(path: &str, is_file: bool, size: u64, modified: Option<u64>) -> Result<Value, String> {
    if !is_file {
        return Err(format!("{} isn't a file.", file_name(path)));
    }
    if size > MAX_DOWNLOAD {
        return Err(format!("{} is too big to download to the phone ({} MB; the limit is {} MB).", file_name(path), size >> 20, MAX_DOWNLOAD >> 20));
    }
    let name = file_name(path);
    Ok(json!({ "name": name, "size": size, "mime": connect_files::mime_for(&name), "modified": modified }))
}

/// `download_chunk` for a local file the phone may read: up to [`DOWNLOAD_CHUNK`] bytes from `offset`.
fn download_chunk(path: &str, offset: u64, len: u64) -> Result<Value, String> {
    let (bytes, size) = connect_files::read_range(Path::new(path), offset, len.clamp(1, DOWNLOAD_CHUNK))?;
    if size > MAX_DOWNLOAD {
        return Err(format!("{} is too big to download to the phone.", file_name(path)));
    }
    let end = offset.min(size) + bytes.len() as u64;
    Ok(json!({ "data": crate::connect_term::b64(&bytes), "offset": offset.min(size), "size": size, "eof": end >= size }))
}

/// Whether remote path `path` lies in one of a paired machine's workspace folders `roots`, by
/// its text (no `..`; that machine also checks the real path against the root it's sent).
/// Returns the root it's in.
fn remote_inside<'a>(path: &str, roots: &'a [String]) -> Option<&'a String> {
    if path.split(['/', '\\']).any(|seg| seg == "..") {
        return None;
    }
    roots.iter().find(|r| {
        let r = r.trim_end_matches(['/', '\\']);
        !r.is_empty() && (path.trim_end_matches(['/', '\\']) == r || path.strip_prefix(r).is_some_and(|rest| rest.starts_with(['/', '\\'])))
    })
}

/// Real paths of paired machines' workspace folders (`~/app` → `/home/me/app`), as their listings show them.
static REMOTE_ROOTS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// The real path of `root` on `peer` (asked once, then remembered).
async fn remote_real(peer: &str, root: &str) -> String {
    let key = format!("{peer}\0{root}");
    if let Some(real) = REMOTE_ROOTS.lock().get(&key) {
        return real.clone();
    }
    match connect_files::call(peer, "stat", json!({ "path": root })).await {
        Ok(v) if v["isDir"] == true => {
            let real = v["absPath"].as_str().unwrap_or(root).to_string();
            REMOTE_ROOTS.lock().insert(key, real.clone());
            real
        }
        _ => root.to_string(),
    }
}

/// A paired machine's workspace as the phone reaches it: its machine and folders.
struct RemoteFiles {
    peer: String,
    roots: Vec<String>,
}

impl RemoteFiles {
    /// The folders, each also by its real path.
    async fn all_roots(&self) -> Vec<String> {
        let mut all = self.roots.clone();
        for r in &self.roots {
            let real = remote_real(&self.peer, r).await;
            if !all.contains(&real) {
                all.push(real);
            }
        }
        all
    }

    /// The root `path` is in, or an error.
    async fn root_of(&self, path: &str) -> Result<String, String> {
        if path.trim().is_empty() {
            return Err("path is empty".into());
        }
        let all = self.all_roots().await;
        remote_inside(path, &all).cloned().ok_or_else(|| "That file isn't in a workspace.".to_string())
    }

    async fn list(&self, dir: Option<String>) -> Result<Value, String> {
        let root = remote_real(&self.peer, &self.roots[0]).await;
        let dir = dir.unwrap_or_else(|| root.clone());
        let inside = self.root_of(&dir).await.map_err(|_| "That folder isn't in a workspace.".to_string())?;
        let v = connect_files::call(&self.peer, "list", json!({ "path": dir, "root": inside })).await?;
        let entries: Vec<Value> = v["entries"]
            .as_array()
            .map(|a| a.iter().map(|e| json!({ "name": e["name"], "dir": e["dir"], "size": e["size"].as_u64().unwrap_or(0), "modified": e["modified"] })).collect())
            .unwrap_or_default();
        let shown = v["absPath"].as_str().map_or(dir, str::to_string);
        Ok(json!({ "root": root, "dir": shown, "entries": entries, "remote": true }))
    }

    async fn read(&self, path: &str) -> Result<Value, String> {
        let root = self.root_of(path).await?;
        let st = connect_files::call(&self.peer, "stat", json!({ "path": path, "root": root })).await?;
        if st["isFile"] != true {
            return Err(format!("{path} isn't a file"));
        }
        let (size, modified) = (st["size"].as_u64().unwrap_or(0), st["modified"].as_u64().unwrap_or(0));
        let mut out = if too_big_to_show(path, size) {
            json!({ "path": path, "kind": "large", "size": size, "modified": modified })
        } else {
            let r = connect_files::call(&self.peer, "read_bytes", json!({ "path": path, "root": root })).await?;
            let bytes = crate::connect_term::unb64(r["data"].as_str().unwrap_or_default());
            shown(path, &bytes, size, modified)
        };
        out["readOnly"] = json!(true);
        Ok(out)
    }

    async fn download_stat(&self, path: &str) -> Result<Value, String> {
        let root = self.root_of(path).await?;
        let st = connect_files::call(&self.peer, "stat", json!({ "path": path, "root": root })).await?;
        download_info(path, st["isFile"] == true, st["size"].as_u64().unwrap_or(0), st["modified"].as_u64())
    }

    async fn download_chunk(&self, path: &str, offset: u64, len: u64) -> Result<Value, String> {
        let root = self.root_of(path).await?;
        let v = connect_files::call(&self.peer, "read_bytes", json!({ "path": path, "root": root, "offset": offset, "len": len.clamp(1, DOWNLOAD_CHUNK) })).await?;
        let size = v["size"].as_u64().unwrap_or(0);
        if size > MAX_DOWNLOAD {
            return Err(format!("{} is too big to download to the phone.", file_name(path)));
        }
        let data = v["data"].as_str().unwrap_or_default();
        let got = (data.len() / 4 * 3) as u64 - data.bytes().rev().take_while(|b| *b == b'=').count() as u64;
        let start = v["offset"].as_u64().unwrap_or(offset);
        Ok(json!({ "data": data, "offset": start, "size": size, "eof": start + got >= size }))
    }
}

/// Answers once `job` (a paired machine's answer) is in.
fn later_remote(job: impl std::future::Future<Output = Result<Value, String>> + 'static, reply: impl Fn(Value) + 'static, cx: &mut Context<Root>) {
    cx.spawn(async move |_, _| {
        reply(match job.await {
            Ok(v) => ok(v),
            Err(e) => no(e),
        })
    })
    .detach();
}

/// Answers once `job` is done.
fn later(job: tauri::async_runtime::JoinHandle<Result<Value, String>>, reply: impl Fn(Value) + 'static, cx: &mut Context<Root>) {
    cx.spawn(async move |_, _| {
        reply(match job.await.map_err(|e| e.to_string()).and_then(|r| r) {
            Ok(v) => ok(v),
            Err(e) => no(e),
        })
    })
    .detach();
}

fn str_of(req: &Value, key: &str) -> String {
    req[key].as_str().unwrap_or_default().to_string()
}

fn ok(value: Value) -> Value {
    json!({ "t": "ack", "ok": true, "value": value })
}

fn no(error: impl Into<String>) -> Value {
    json!({ "t": "ack", "ok": false, "error": error.into() })
}

impl Root {
    /// Once a second: phones that went quiet lose their streams; the Android mirror runs while one watches it.
    pub(super) fn tick_phone_panel(&mut self, cx: &mut Context<Self>) {
        let (gone, android) = {
            let mut phones = PHONES.lock();
            let gone: Vec<String> = phones.iter().filter(|(_, p)| !alive(p)).map(|(d, _)| d.clone()).collect();
            for d in &gone {
                phones.remove(d);
            }
            (gone, phones.values().any(|p| p.watch.as_ref().is_some_and(|w| w.feed == Feed::Android)))
        };
        for device in gone {
            crate::connect_term::drop_peer(&crate::connect::phone_peer(&device));
        }
        if self.android.read(cx).phone_watching() != android {
            self.android.update(cx, |a, cx| a.set_phone(android, cx));
        }
    }

    /// `term.*` from a phone: a pane's or a workspace side terminal's stream.
    pub(super) fn on_phone_term(&mut self, device: &str, req: &Value, cx: &mut Context<Self>) {
        let pane = str_of(req, "paneId");
        // Chats speak JSON lines; the phone has their thread instead.
        if self.code_models.contains_key(&pane) {
            crate::connect::send(&crate::connect::phone_peer(device), json!({ "t": "term.exit", "paneId": pane, "code": 0, "gone": true }));
            return;
        }
        self.on_term_request(&crate::connect::phone_peer(device), req, cx);
    }

    /// `panel.get`, `browser.call`, `android.call`, `files.call` and `panel.frameDone` from a phone.
    pub(super) fn on_phone_panel(&mut self, device: &str, kind: &str, req: &Value, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        match kind {
            "panel.frameDone" => frame_done(device, req["seq"].as_u64().unwrap_or(0)),
            "panel.get" => reply(self.phone_panel_get(req, cx)),
            "browser.call" => self.phone_browser(device, req, reply, cx),
            "android.call" => self.phone_android(device, req, reply, cx),
            "files.call" => self.phone_files(req, reply, cx),
            _ => reply(no(format!("unknown request {kind}"))),
        }
    }

    /// The workspace's terminals: its side terminal, then its panes that are terminals (not chats).
    fn phone_panel_get(&self, req: &Value, cx: &App) -> Value {
        let s = self.state.read(cx);
        let Some(ws) = s.workspaces.iter().find(|w| w.id == str_of(req, "workspaceId") && w.remote.is_none()) else { return no("That workspace is gone.") };
        let running = |id: &str| SESSIONS.get(id).is_some_and(|x| x.spawned.load(Ordering::Relaxed) && !x.exited.load(Ordering::Relaxed));
        let side = format!("side-terminal-{}", ws.id);
        let mut terminals = vec![json!({ "id": side, "title": "Terminal", "provider": "shell", "side": true, "running": running(&side) })];
        for p in super::mobile::ordered(ws).into_iter().filter(|p| p.provider != "winfer" && !self.code_models.contains_key(&p.id)) {
            terminals.push(json!({ "id": p.id, "title": s.pane_label(p), "provider": p.provider, "side": false, "running": running(&p.id) }));
        }
        ok(json!({ "workspaceId": ws.id, "name": ws.name, "root": ws.root_dir, "terminals": terminals }))
    }

    fn phone_browser(&mut self, device: &str, req: &Value, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        let op = str_of(req, "op");
        let ws = str_of(req, "workspaceId");
        if !self.state.read(cx).workspaces.iter().any(|w| w.id == ws && w.remote.is_none()) {
            return reply(no("That workspace is gone."));
        }
        let tab = str_of(req, "tab");
        match op.as_str() {
            "state" => {
                let retry = req["retry"] == true;
                let value = self.browser.update(cx, |b, cx| b.phone_state(&ws, retry, cx));
                reply(ok(value))
            }
            // Every workspace's tabs, for the phone's "All workspaces" (starts no browser).
            "tabs" => {
                let all = self.browser.read(cx).phone_tabs(None, cx);
                reply(ok(json!({ "all": all })))
            }
            "install" => {
                self.browser.update(cx, |b, cx| b.phone_install(cx));
                reply(ok(Value::Null))
            }
            "select" | "watch" => {
                self.browser.update(cx, |b, cx| b.phone_select(&ws, &tab, cx));
                if op == "watch" {
                    watch(device, Feed::Browser { workspace: ws.clone(), tab: tab.clone() }, req["maxWidth"].as_u64().unwrap_or(800) as u32);
                }
                // Only the tab in front paints.
                tauri::async_runtime::spawn(async move {
                    let app = backend::app();
                    let _ = browser_backend::browser_front(app, &app.state::<BrowserManager>(), &ws, &tab).await;
                });
                reply(ok(Value::Null))
            }
            "unwatch" => {
                unwatch(device, |f| matches!(f, Feed::Browser { workspace, .. } if *workspace == ws));
                reply(ok(Value::Null))
            }
            "input" => {
                let (method, params) = (str_of(req, "method"), req["params"].clone());
                tauri::async_runtime::spawn(async move {
                    let _ = ops::input(ws, tab, method, params).await;
                });
                if !req["id"].is_null() {
                    reply(ok(Value::Null));
                }
            }
            "newTab" | "closeTab" | "navigate" | "history" => {
                let url = req["url"].as_str().map(str::trim).filter(|u| !u.is_empty()).map_or_else(|| "about:blank".to_string(), normalize_url);
                let delta = req["delta"].as_i64().unwrap_or(0);
                cx.spawn(async move |this, cx| {
                    let target = ws.clone();
                    let done: Result<Value, String> = tauri::async_runtime::spawn(async move {
                        match op.as_str() {
                            "newTab" => ops::new_tab(target, url).await.map(Value::String),
                            "closeTab" => ops::close_tab(target, tab).await.map(|_| Value::Null),
                            "navigate" => ops::navigate(target, tab, url).await.map(|_| Value::Null),
                            _ => ops::history(target, tab, delta).await.map(|_| Value::Null),
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    // A new tab shows here too.
                    if let Ok(Value::String(id)) = &done {
                        let id = id.clone();
                        let _ = this.update(cx, |this, cx| this.browser.update(cx, |b, cx| b.phone_select(&ws, &id, cx)));
                    }
                    reply(match done {
                        Ok(v) => ok(v),
                        Err(e) => no(e),
                    });
                })
                .detach();
            }
            other => reply(no(format!("The browser can't {other} from the phone."))),
        }
    }

    fn phone_android(&mut self, device: &str, req: &Value, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        let op = str_of(req, "op");
        let at = (req["x"].as_f64().unwrap_or(0.0) as f32, req["y"].as_f64().unwrap_or(0.0) as f32);
        let quiet = req["id"].is_null();
        let answer = |v: Value| {
            if !quiet {
                reply(v)
            }
        };
        match op.as_str() {
            "state" => answer(ok(self.android.read(cx).phone_state(cx))),
            "watch" => {
                watch(device, Feed::Android, req["maxWidth"].as_u64().unwrap_or(720) as u32);
                self.android.update(cx, |a, cx| a.set_phone(true, cx));
                answer(ok(self.android.read(cx).phone_state(cx)))
            }
            "unwatch" => {
                unwatch(device, |f| *f == Feed::Android);
                answer(ok(Value::Null))
            }
            "select" => {
                self.android.update(cx, |a, cx| a.phone_select(str_of(req, "serial"), cx));
                answer(ok(Value::Null))
            }
            "startAvd" => {
                self.android.update(cx, |a, cx| a.phone_start_avd(str_of(req, "name"), cx));
                answer(ok(Value::Null))
            }
            "startSim" => {
                self.android.update(cx, |a, cx| a.phone_start_simulator(str_of(req, "udid"), cx));
                answer(ok(Value::Null))
            }
            "touch" => {
                let touch = match req["kind"].as_str() {
                    Some("down") => Touch::Down,
                    Some("move") => Touch::Move,
                    _ => Touch::Up,
                };
                self.android.update(cx, |a, _| a.phone_touch(touch, at));
                answer(ok(Value::Null))
            }
            "scroll" => {
                self.android.read(cx).phone_scroll(at, req["v"].as_f64().unwrap_or(0.0) as f32);
                answer(ok(Value::Null))
            }
            "key" => {
                self.android.read(cx).phone_key(req["code"].as_u64().unwrap_or(0) as u32);
                answer(ok(Value::Null))
            }
            "text" => {
                self.android.read(cx).phone_text(req["text"].as_str().unwrap_or_default());
                answer(ok(Value::Null))
            }
            other => answer(no(format!("The Android mirror can't {other} from the phone."))),
        }
    }

    /// Folders the phone may read in: workspaces' and their agents' worktrees.
    fn phone_roots(&self, cx: &App) -> Vec<PathBuf> {
        let s = self.state.read(cx);
        s.workspaces
            .iter()
            .filter(|w| w.is_user_workspace())
            .flat_map(|w| std::iter::once(w.root_dir.clone()).chain(w.panes.iter().filter_map(|p| p.worktree.as_ref().map(|t| t.path.clone()))))
            .filter(|r| !r.is_empty())
            .map(|r| PathBuf::from(expand(&r)))
            .collect()
    }

    /// The phone's workspace `workspaceId` when it's a paired machine's: its machine and folders.
    fn phone_remote(&self, req: &Value, cx: &App) -> Option<RemoteFiles> {
        let s = self.state.read(cx);
        let ws = s.workspaces.iter().find(|w| w.id == str_of(req, "workspaceId"))?;
        let remote = ws.remote.as_ref()?;
        let mut root = ws.root_dir.clone();
        if root.is_empty() {
            root = connect_files::workspaces_of(&remote.peer).into_iter().find(|m| m.id == remote.workspace).map(|m| m.root_dir).unwrap_or_default();
        }
        let roots: Vec<String> = std::iter::once(root).chain(ws.panes.iter().filter_map(|p| p.worktree.as_ref().map(|t| t.path.clone()))).filter(|r| !r.is_empty()).collect();
        (!roots.is_empty()).then(|| RemoteFiles { peer: remote.peer.clone(), roots })
    }

    fn phone_files(&mut self, req: &Value, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        let op = str_of(req, "op");
        if let Some(remote) = self.phone_remote(req, cx) {
            return self.phone_remote_files(remote, &op, req, reply, cx);
        }
        let (roots, docs) = (self.phone_roots(cx), self.state.read(cx).viewer.docs.clone());
        let path = expand(&str_of(req, "path"));
        let may = |p: &str| allowed(Path::new(p), &roots, &docs);
        match op.as_str() {
            "docs" => {
                let s = self.state.read(cx);
                let Some(ws) = s.workspaces.iter().find(|w| w.id == str_of(req, "workspaceId")) else { return reply(no("That workspace is gone.")) };
                reply(ok(phone_docs(&s.viewer.docs, s.viewer.active.as_ref(), &s.workspaces, ws)))
            }
            "list" => {
                let s = self.state.read(cx);
                let Some(ws) = s.workspaces.iter().find(|w| w.id == str_of(req, "workspaceId")) else { return reply(no("That workspace is gone.")) };
                let root = PathBuf::from(expand(&ws.root_dir));
                let dir = req["dir"].as_str().filter(|d| !d.is_empty()).map_or_else(|| root.clone(), |d| PathBuf::from(expand(d)));
                if !allowed(&dir, &roots, &[]) {
                    return reply(no("That folder isn't in a workspace."));
                }
                later(backend::background(move || list_dir(&dir).map(|entries| json!({ "root": root, "dir": dir, "entries": entries }))), reply, cx);
            }
            "read" => {
                if !may(&path) {
                    return reply(no("That file isn't in a workspace."));
                }
                later(backend::background(move || read_file(&path)), reply, cx);
            }
            "download_stat" => {
                if !may(&path) {
                    return reply(no("That file isn't in a workspace."));
                }
                later(backend::background(move || download_stat(&path)), reply, cx);
            }
            "download_chunk" => {
                if !may(&path) {
                    return reply(no("That file isn't in a workspace."));
                }
                let (offset, len) = (req["offset"].as_u64().unwrap_or(0), req["len"].as_u64().unwrap_or(DOWNLOAD_CHUNK));
                later(backend::background(move || download_chunk(&path, offset, len)), reply, cx);
            }
            "write" | "comment" => {
                if !may(&path) {
                    return reply(no("That file isn't in a workspace."));
                }
                let expected = req["expected"].as_u64();
                let text = if op == "write" {
                    Some(str_of(req, "text"))
                } else {
                    None
                };
                let (after, body) = (req["afterLine"].as_u64().unwrap_or(0) as usize, str_of(req, "body"));
                cx.spawn(async move |_, _| {
                    let target = path.clone();
                    let saved = tauri::async_runtime::spawn(async move {
                        let text = match text {
                            Some(t) => t,
                            None => {
                                if body.trim().is_empty() {
                                    return Err("Nothing to comment.".to_string());
                                }
                                let current = files::files_read_text(target.clone()).await?;
                                let current = serde_json::to_value(current).map_err(|e| e.to_string())?;
                                insert_comment(current["text"].as_str().unwrap_or_default(), after, &body, "user")
                            }
                        };
                        files::files_write_text(target, text, expected).await
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    reply(match saved {
                        Ok(modified) => ok(json!({ "modified": modified })),
                        Err(e) if e == "changed" => no("The file changed on the desktop. Reload it first."),
                        Err(e) => no(e),
                    });
                })
                .detach();
            }
            "open" => {
                if !may(&path) {
                    return reply(no("That file isn't in a workspace."));
                }
                self.viewer.update(cx, |v, cx| v.open(path, None, true, cx));
                reply(ok(Value::Null))
            }
            "close" => {
                self.viewer.update(cx, |v, cx| v.close(&path, cx));
                reply(ok(Value::Null))
            }
            other => reply(no(format!("Files can't {other} from the phone."))),
        }
    }

    /// `files.call` for a paired machine's workspace: browsing, reading and downloading over Connect.
    fn phone_remote_files(&mut self, remote: RemoteFiles, op: &str, req: &Value, reply: impl Fn(Value) + 'static, cx: &mut Context<Self>) {
        let path = str_of(req, "path");
        match op {
            "docs" => {
                let s = self.state.read(cx);
                let mine = |d: &String| match connect_files::split_doc(d) {
                    (Some(peer), p) if peer == remote.peer && remote_inside(p, &remote.roots).is_some() => Some(p.to_string()),
                    _ => None,
                };
                let docs: Vec<String> = s.viewer.docs.iter().filter_map(mine).collect();
                let active = s.viewer.active.as_ref().and_then(mine);
                let name = s.workspaces.iter().find(|w| w.id == str_of(req, "workspaceId")).map(|w| w.name.clone()).unwrap_or_default();
                reply(ok(json!({ "root": remote.roots[0], "docs": docs, "groups": [{ "id": str_of(req, "workspaceId"), "name": name, "docs": docs, "here": true }], "active": active, "remote": true })))
            }
            "list" => {
                let dir = req["dir"].as_str().filter(|d| !d.is_empty()).map(str::to_string);
                later_remote(async move { remote.list(dir).await }, reply, cx)
            }
            "read" => later_remote(async move { remote.read(&path).await }, reply, cx),
            "download_stat" => later_remote(async move { remote.download_stat(&path).await }, reply, cx),
            "download_chunk" => {
                let (offset, len) = (req["offset"].as_u64().unwrap_or(0), req["len"].as_u64().unwrap_or(DOWNLOAD_CHUNK));
                later_remote(async move { remote.download_chunk(&path, offset, len).await }, reply, cx)
            }
            "open" => {
                let key = connect_files::remote_doc(&remote.peer, &path);
                let viewer = self.viewer.clone();
                cx.spawn(async move |_, cx| {
                    reply(match remote.root_of(&path).await {
                        Ok(_) => {
                            let _ = viewer.update(cx, |v, cx| v.open(key, None, true, cx));
                            ok(Value::Null)
                        }
                        Err(e) => no(e),
                    })
                })
                .detach();
            }
            "close" => {
                self.viewer.update(cx, |v, cx| v.close(&connect_files::remote_doc(&remote.peer, &path), cx));
                reply(ok(Value::Null))
            }
            "write" | "comment" => reply(no("Files on a paired machine are read-only from the phone.")),
            other => reply(no(format!("Files can't {other} from the phone."))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DOWNLOAD_CHUNK, Feed, PHONES, Watch, allowed, download_chunk, download_stat, frame_done, list_dir, next_quality, read_file, remote_inside};
    use std::time::Instant;

    #[test]
    fn quality_follows_frame_times() {
        assert_eq!(next_quality(55, 900), 47);
        assert_eq!(next_quality(32, 900), 30);
        assert_eq!(next_quality(55, 100), 58);
        assert_eq!(next_quality(69, 100), 70);
        assert_eq!(next_quality(55, 400), 55);
    }

    #[test]
    fn acks_only_count_for_sent_frames() {
        let device = "ack-test";
        watch_for_test(device);
        frame_done(device, 3);
        assert_eq!(PHONES.lock()[device].watch.as_ref().unwrap().acked, 0, "never sent");
        PHONES.lock().get_mut(device).unwrap().watch.as_mut().unwrap().sent = 2;
        frame_done(device, 2);
        assert_eq!(PHONES.lock()[device].watch.as_ref().unwrap().acked, 2);
        PHONES.lock().remove(device);
    }

    fn watch_for_test(device: &str) {
        let mut phones = PHONES.lock();
        let p = phones.entry(device.to_string()).or_default();
        p.seen = Some(Instant::now());
        p.watch = Some(Watch { feed: Feed::Android, serial: 0, max_width: 720, quality: 55, sent: 0, acked: 0, sent_at: Instant::now() });
    }

    #[test]
    fn phone_sees_every_open_file_with_its_workspace_first() {
        use crate::model::{RemoteWorkspace, Workspace};
        let ws = |id: &str, root: &str| Workspace { id: id.into(), name: id.into(), root_dir: root.into(), ..Default::default() };
        let here = ws("here", "/code/app");
        let other = ws("other", "/code/lib");
        // A paired machine's workspace in the same folder: its files aren't this machine's.
        let remote = Workspace { remote: Some(RemoteWorkspace { peer: "connect:x".into(), workspace: "w".into() }), ..ws("remote", "/code/app") };
        let docs: Vec<String> = ["/code/lib/a.md", "/tmp/plan.md", "/code/app/b.md"].map(String::from).to_vec();
        let all = [remote, other, here.clone()];
        let v = super::phone_docs(&docs, Some(&docs[1]), &all, &here);
        assert_eq!(v["docs"], serde_json::json!(["/code/app/b.md", "/code/lib/a.md", "/tmp/plan.md"]));
        assert_eq!(v["groups"][0]["id"], "here");
        assert_eq!(v["groups"][0]["here"], true);
        assert_eq!(v["groups"][2]["name"], "Other files");
        assert_eq!(v["active"], "/tmp/plan.md");
    }

    #[test]
    fn files_stay_in_workspaces() {
        let root = std::env::temp_dir().join(format!("winfer-phone-files-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.md"), "# hi\n").unwrap();
        std::fs::write(root.join("b.png"), [0u8; 8]).unwrap();
        let roots = vec![root.clone()];
        assert!(allowed(&root.join("sub/a.md"), &roots, &[]));
        assert!(allowed(&root.join("sub/../b.png"), &roots, &[]));
        assert!(!allowed(&root.join(".."), &roots, &[]));
        let outside = std::env::temp_dir().join(format!("winfer-phone-outside-{}.md", std::process::id()));
        std::fs::write(&outside, "x").unwrap();
        assert!(!allowed(&outside, &roots, &[]));
        assert!(allowed(&outside, &roots, &[outside.to_string_lossy().into_owned()]));
        std::fs::remove_file(&outside).unwrap();
        let listed = list_dir(&root).unwrap();
        assert_eq!(listed[0]["name"], "sub");
        assert_eq!(listed[0]["dir"], true);
        let md = read_file(root.join("sub/a.md").to_str().unwrap()).unwrap();
        assert_eq!(md["kind"], "markdown");
        assert_eq!(md["text"], "# hi\n");
        let png = read_file(root.join("b.png").to_str().unwrap()).unwrap();
        assert_eq!(png["kind"], "image");
        assert_eq!(png["mime"], "image/png");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn downloads_in_chunks_and_stays_in_workspaces() {
        let base = std::env::temp_dir().join(format!("winfer-phone-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("ws");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let file = root.join("sub/movie.mp4");
        let bytes: Vec<u8> = (0..(DOWNLOAD_CHUNK as usize * 2 + 777)).map(|i| (i % 249) as u8).collect();
        std::fs::write(&file, &bytes).unwrap();
        let path = file.to_str().unwrap();

        let st = download_stat(path).unwrap();
        assert_eq!(st["name"], "movie.mp4");
        assert_eq!(st["size"], bytes.len() as u64);
        assert_eq!(st["mime"], "video/mp4");
        assert!(download_stat(root.to_str().unwrap()).unwrap_err().contains("isn't a file"));

        // Chunks (capped, even when more is asked) put the file back together.
        let mut out = Vec::new();
        loop {
            let c = download_chunk(path, out.len() as u64, u64::MAX).unwrap();
            let data = crate::connect_term::unb64(c["data"].as_str().unwrap());
            assert!(data.len() as u64 <= DOWNLOAD_CHUNK);
            out.extend(data);
            if c["eof"] == true {
                break;
            }
        }
        assert_eq!(out, bytes);

        // Only files in a workspace; a symlink out of it doesn't count.
        let roots = vec![root.clone()];
        let secret = base.join("secret.txt");
        std::fs::write(&secret, "nope").unwrap();
        assert!(allowed(&file, &roots, &[]));
        assert!(!allowed(&root.join("sub/../../secret.txt"), &roots, &[]));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, root.join("link.txt")).unwrap();
            std::os::unix::fs::symlink(&base, root.join("up")).unwrap();
            assert!(!allowed(&root.join("link.txt"), &roots, &[]));
            assert!(!allowed(&root.join("up/secret.txt"), &roots, &[]));
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn remote_paths_stay_in_their_workspace() {
        let roots = vec!["/home/me/app".to_string(), r"C:\code\lib".to_string()];
        assert_eq!(remote_inside("/home/me/app", &roots), Some(&roots[0]));
        assert_eq!(remote_inside("/home/me/app/src/main.rs", &roots), Some(&roots[0]));
        assert_eq!(remote_inside(r"C:\code\lib\a.rs", &roots), Some(&roots[1]));
        assert_eq!(remote_inside("/home/me/apple/x", &roots), None);
        assert_eq!(remote_inside("/home/me/app/../.ssh/id_rsa", &roots), None);
        assert_eq!(remote_inside("/etc/passwd", &roots), None);
        assert_eq!(remote_inside("", &roots), None);
    }
}
