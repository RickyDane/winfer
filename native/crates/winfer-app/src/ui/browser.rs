//! The browser side panel: tabs from each workspace's headless Chromium, shown through a CDP
//! screencast (port of `src/features/browser/BrowserPanel.tsx` and `BrowserView.tsx`).

mod agent;
mod bookmarks;
mod context_menu;
mod cursor;
mod dialogs;
mod downloads;
pub mod find;
mod ime;
mod more_menu;
pub mod native;
#[cfg(windows)]
pub mod overlay;
mod pins;
mod selection;
pub mod shortcuts;
pub mod zoom;

use crate::theme::{H_BTN, H_BTN_SM, ICON_XS, R_MD, R_SM, SP_2, SP_4, SP_6, T_SM, T_XS};
use super::hole::{self, Hole};
use super::kit::icon_button;
use context_menu::{ContextAction, ContextMenu, ContextProbe};
use cursor::CursorProbeState;
use dialogs::JsDialogState;
use selection::ClickTracker;
use shortcuts::{MAC, NavAction, Shortcut, TabAction, cdp_modifiers, dispatch_key_params, edit_command_params, edit_shortcut, nav_shortcut, primary_mod, tab_shortcut};
use crate::backend;
use crate::model::{AppState, View};
use crate::terminal::SESSIONS;
use crate::theme::{self, Colors};
use gpui_kit::PathPromptOptions;
use gpui_kit::ElementInputHandler;
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use base64::Engine as _;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use smallvec::smallvec;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winfer_backend::browser::{self, BrowserManager};
use winfer_backend::browser::inspect::PickHover;
use winfer_core::input_queue;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub id: String,
    pub url: String,
    pub title: String,
    /// The page's icon as a data URL ("" until it loaded, or if it has none).
    #[serde(default)]
    pub favicon: String,
    /// True while the tab's top-level frame is loading.
    #[serde(default)]
    pub loading: bool,
    /// Present from newer backends/servers; `None` from older servers (keep buttons enabled).
    #[serde(default)]
    pub can_go_back: Option<bool>,
    #[serde(default)]
    pub can_go_forward: Option<bool>,
}

/// The phone size of the mobile view.
const MOBILE: (u32, u32) = (390, 844);
const MIN_PAGE: u32 = 200;
const MAX_PAGE: u32 = 4000;
/// Space around a sized page for its drag handles.
const HANDLE_ROOM: f32 = 16.0;

#[derive(Clone, Debug, Deserialize)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
    #[serde(default)]
    pub source: Option<String>,
}

/// Panel widths (px) below which the zoom control drops its percentage, and below which it goes.
const ZOOM_LABEL_MIN: f32 = 472.0;
const ZOOM_HIDE_BELOW: f32 = 372.0;

/// A page edge being dragged to size the page.
#[derive(Clone, Copy)]
struct SizeDrag {
    x: bool,
    y: bool,
    start: Point<Pixels>,
    from: (u32, u32),
    scale: f32,
}

/// Where the page is painted within the panel: its own size (an agent's, a drag's or the phone's)
/// fitted into the room it has, else all of it.
fn page_rect(bounds: Bounds<Pixels>, own: Option<(u32, u32)>) -> Bounds<Pixels> {
    let Some((w, h)) = own else { return bounds };
    let (bw, bh) = (bounds.size.width / px(1.0), bounds.size.height / px(1.0));
    let (room_w, room_h) = ((bw - HANDLE_ROOM * 2.0).max(1.0), (bh - HANDLE_ROOM * 2.0).max(1.0));
    let scale = (room_w / w as f32).min(room_h / h as f32).min(1.0);
    let (dw, dh) = (w as f32 * scale, h as f32 * scale);
    Bounds::new(point(bounds.origin.x + px((bw - dw) / 2.0), bounds.origin.y + px(HANDLE_ROOM.min((bh - dh) / 2.0))), size(px(dw), px(dh)))
}

/// A favicon as an image: any format the `image` crate reads, with dark icons lightened on a dark panel.
fn favicon_image(data_url: &str, dark: bool) -> Option<Arc<Image>> {
    use base64::Engine;
    let (head, body) = data_url.split_once(',')?;
    let mime = head.strip_prefix("data:")?.split(';').next()?;
    let bytes = if head.contains(";base64") { base64::engine::general_purpose::STANDARD.decode(body).ok()? } else { body.as_bytes().to_vec() };
    if mime == "image/svg+xml" {
        return Some(Arc::new(Image::from_bytes(ImageFormat::Svg, bytes)));
    }
    let mut rgba = image::load_from_memory(&bytes).ok()?.into_rgba8();
    if dark {
        let (mut sum, mut n) = (0.0f32, 0.0f32);
        for p in rgba.pixels().filter(|p| p[3] > 128) {
            sum += (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) / 255.0;
            n += 1.0;
        }
        if n > 0.0 && sum / n < 0.25 {
            for p in rgba.pixels_mut() {
                p[0] = 255 - p[0];
                p[1] = 255 - p[1];
                p[2] = 255 - p[2];
            }
        }
    }
    let mut png = std::io::Cursor::new(Vec::new());
    rgba.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner())))
}

/// Pinned tabs first, in the order they were pinned, then the others as the browser listed them.
fn order_tabs(tabs: &mut [Tab], pinned: &[String], listed: &[String]) {
    let place = |ids: &[String], id: &str| ids.iter().position(|i| i == id).unwrap_or(usize::MAX);
    tabs.sort_by_key(|t| (place(pinned, &t.id), place(listed, &t.id)));
}

/// The strip from left to right, as (workspace, its name, tab): every group's pinned tabs first, in
/// the order they were pinned, then the other tabs group by group.
fn strip_order(groups: Vec<(String, String, Vec<Tab>)>, pinned: &[String]) -> Vec<(String, String, Tab)> {
    let mut tabs: Vec<_> = groups.into_iter().flat_map(|(id, name, tabs)| tabs.into_iter().map(move |t| (id.clone(), name.clone(), t))).collect();
    tabs.sort_by_key(|(.., t)| pinned.iter().position(|i| *i == t.id).unwrap_or(usize::MAX));
    tabs
}

fn tab_label(tab: &Tab) -> String {
    if !tab.title.is_empty() && tab.title != tab.url {
        return tab.title.clone();
    }
    if tab.url.is_empty() || tab.url == "about:blank" {
        return "New tab".to_string();
    }
    tab.url.split("://").nth(1).and_then(|r| r.split('/').next()).filter(|h| !h.is_empty()).unwrap_or(&tab.url).to_string()
}

/// Turns what the user typed into a URL: localhost → http, bare domains → https, else a search.
pub fn normalize_url(input: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*:").unwrap());
    static HOST_PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(localhost|[\w.-]+):\d+").unwrap());
    static LOCAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(:\d+)?(/|$)").unwrap());
    static DOMAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w-]+(\.[\w-]+)+(:\d+)?(/.*)?$").unwrap());
    let text = input.trim();
    if SCHEME.is_match(text) && !HOST_PORT.is_match(text) {
        return text.to_string();
    }
    if LOCAL.is_match(text) {
        return format!("http://{text}");
    }
    if DOMAIN.is_match(text) && !text.contains(' ') {
        return format!("https://{text}");
    }
    let query: String = text
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect();
    format!("https://www.google.com/search?q={query}")
}

fn parse_tab_url(s: &str) -> Option<url::Url> {
    url::Url::parse(s).ok().filter(|u| matches!(u.scheme(), "http" | "https" | "file"))
}

/// Canonical page identity for exact-tab matching: ignores trailing slashes and fragments, keeps query.
fn page_key(u: &url::Url) -> String {
    let path = u.path().trim_end_matches('/');
    let query = u.query().filter(|q| !q.is_empty());
    let mut out = if u.scheme() == "file" {
        format!("file://{path}")
    } else {
        let host = u.host_str().unwrap_or_default();
        match u.port() {
            Some(port) => format!("{}://{host}:{port}{path}", u.scheme()),
            None => format!("{}://{host}{path}", u.scheme()),
        }
    };
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    out
}

/// The open tab already showing the exact same normalized page as `url` (ignoring trailing slash and fragment).
pub fn exact_tab<'a>(tabs: &'a [Tab], url: &str) -> Option<&'a Tab> {
    let target = parse_tab_url(url)?;
    let key = page_key(&target);
    tabs.iter().find(|tab| parse_tab_url(&tab.url).is_some_and(|u| page_key(&u) == key))
}

/// The open tab already showing `url`'s site, so an agent takes it over instead of duplicating it.
pub fn related_tab<'a>(tabs: &'a [Tab], url: &str) -> Option<&'a Tab> {
    fn site(u: &url::Url) -> String {
        let host = u.host_str().unwrap_or_default();
        let loopback = matches!(host.to_lowercase().as_str(), "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]");
        let host = if loopback { "localhost" } else { host.strip_prefix("www.").unwrap_or(host) };
        let scheme = if u.scheme() == "https" && host == "localhost" { "http" } else { u.scheme() };
        format!("{scheme}://{host}:{}", u.port().map_or(String::new(), |p| p.to_string()))
    }
    fn folder(u: &url::Url) -> String {
        u.path().rsplit_once('/').map_or(String::new(), |(a, _)| a.to_string())
    }
    fn segments(u: &url::Url) -> Vec<&str> {
        u.path().split('/').filter(|s| !s.is_empty()).collect()
    }
    let target = parse_tab_url(url)?;
    let target_page = page_key(&target);
    let is_file = target.scheme() == "file";
    let mut best: Option<(&Tab, usize)> = None;
    for tab in tabs {
        let Some(u) = parse_tab_url(&tab.url) else { continue };
        let same = if is_file { u.scheme() == "file" && folder(&u) == folder(&target) } else { u.scheme() != "file" && site(&u) == site(&target) };
        if !same {
            continue;
        }
        let shared = segments(&u).iter().zip(segments(&target)).take_while(|(a, b)| *a == b).count();
        let score = if page_key(&u) == target_page { 1000 } else { 0 } + shared;
        if best.is_none_or(|(_, b)| score >= b) {
            best = Some((tab, score));
        }
    }
    best.map(|(t, _)| t)
}

/// How `BrowserPanel::open_url` decides whether to reuse an already-open tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Take over an open tab on the same site (or a blank active tab), else open a new tab.
    ReuseSite,
    /// Focus an open tab already showing the exact same normalized page, else open a new tab.
    ReuseExact,
    /// Always open a new tab.
    NewTab,
}

#[derive(Clone, Debug, PartialEq)]
enum OpenPlan {
    Focus(String),
    TakeOver(Tab),
    Blank(String),
    New,
}

fn plan_open_tab(tabs: &[Tab], current: Option<&str>, url: &str, mode: OpenMode) -> OpenPlan {
    match mode {
        OpenMode::ReuseExact => {
            if let Some(tab) = exact_tab(tabs, url) {
                OpenPlan::Focus(tab.id.clone())
            } else {
                OpenPlan::New
            }
        }
        OpenMode::ReuseSite => {
            if let Some(tab) = related_tab(tabs, url) {
                OpenPlan::TakeOver(tab.clone())
            } else if let Some(tab) = tabs.iter().find(|t| Some(t.id.as_str()) == current && (t.url == "about:blank" || t.url.is_empty())) {
                OpenPlan::Blank(tab.id.clone())
            } else {
                OpenPlan::New
            }
        }
        OpenMode::NewTab => OpenPlan::New,
    }
}

/// The paired machine of a `‹peer›|‹workspace›` browser id.
fn remote_peer(id: &str) -> Option<&str> {
    winfer_core::connect_browser::split(id).map(|(peer, _)| peer)
}

fn is_server(peer: &str) -> bool {
    crate::connect::get().is_some_and(|c| c.peers().iter().any(|p| p.peer_id == peer && p.kind == winfer_connect::pairing::Kind::Server))
}

/// The panel's calls into a workspace's browser: this machine's backend, or for a paired
/// machine's `‹peer›|‹workspace›` ids, that machine's over Connect (`winfer_core::connect_browser`).
pub(crate) mod ops {
    use super::{BrowserManager, PickHover, backend, browser};
    use serde_json::{Value, json};
    use tauri::Manager;
    use winfer_core::connect_browser as remote;

    type Res<T> = Result<T, String>;

    pub fn is_remote(ws: &str) -> bool {
        remote::split(ws).is_some()
    }

    fn parse<T: serde::de::DeserializeOwned>(v: Res<Value>) -> Res<T> {
        v.and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
    }

    fn app() -> tauri::AppHandle {
        backend::app().clone()
    }

    /// The workspace's tabs, starting its browser. None: this machine has no browser to start.
    pub async fn open(ws: String) -> Res<Option<Value>> {
        if is_remote(&ws) {
            // A server without Chromium yet: offered to download it there.
            let status = remote::call(&ws, "status", json!({})).await?;
            if status["executable"].is_null() {
                return Ok(None);
            }
            return remote::call(&ws, "open", json!({})).await.map(Some);
        }
        let app = app();
        let status = serde_json::to_value(browser::browser_status(app.clone())?).unwrap_or(Value::Null);
        if status["executable"].is_null() {
            return Ok(None);
        }
        let tabs = browser::browser_open(app.clone(), app.state::<BrowserManager>(), ws).await?;
        Ok(Some(serde_json::to_value(tabs).unwrap_or(Value::Null)))
    }

    /// Downloads Chromium on the server of `ws` (this machine's is `browser_install`).
    pub async fn install_on_server(ws: String) -> Res<()> {
        remote::call_within(&ws, "install", json!({}), std::time::Duration::from_secs(600)).await.map(drop)
    }

    pub async fn new_tab(ws: String, url: String) -> Res<String> {
        if is_remote(&ws) {
            return parse(remote::call(&ws, "newTab", json!({"url": url})).await);
        }
        let app = app();
        browser::browser_new_tab(app.clone(), app.state::<BrowserManager>(), ws, url).await
    }

    pub async fn close_tab(ws: String, tab: String) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "closeTab", json!({"tab": tab})).await.map(drop);
        }
        let app = app();
        browser::browser_close_tab(app.clone(), app.state::<BrowserManager>(), ws, tab).await
    }

    pub async fn navigate(ws: String, tab: String, url: String) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "navigate", json!({"tab": tab, "url": url})).await.map(drop);
        }
        let app = app();
        browser::browser_navigate(app.clone(), app.state::<BrowserManager>(), ws, tab, url).await.map(drop)
    }

    pub async fn history(ws: String, tab: String, delta: i64) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "history", json!({"tab": tab, "delta": delta})).await.map(drop);
        }
        let app = app();
        browser::browser_history(app.clone(), app.state::<BrowserManager>(), ws, tab, delta).await
    }

    pub async fn reload(ws: String, tab: String, ignore_cache: bool) -> Res<()> {
        if is_remote(&ws) {
            match remote::call(&ws, "reload", json!({"tab": tab, "ignoreCache": ignore_cache})).await {
                Ok(_) => return Ok(()),
                Err(e) if e.contains("can't reload") => {
                    return remote::call(&ws, "history", json!({"tab": tab, "delta": 0})).await.map(drop);
                }
                Err(e) => return Err(e),
            }
        }
        let app = app();
        browser::browser_reload(app.clone(), app.state::<BrowserManager>(), ws, tab, ignore_cache).await
    }

    pub async fn stop_loading(ws: String, tab: String) -> Res<()> {
        if is_remote(&ws) {
            match remote::call(&ws, "stopLoading", json!({"tab": tab})).await {
                Ok(_) => return Ok(()),
                Err(e) if e.contains("can't stopLoading") => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        let app = app();
        browser::browser_stop_loading(app.clone(), app.state::<BrowserManager>(), ws, tab).await
    }

    pub async fn cancel_download(ws: String, id: String) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "downloadCancel", json!({"id": id})).await.map(drop);
        }
        let app = app();
        browser::downloads::browser_download_cancel(app.clone(), app.state::<BrowserManager>(), ws, id).await
    }

    /// The tab that stayed open because a page came instead of the file.
    pub async fn retry_download(ws: String, url: String) -> Res<Option<String>> {
        if is_remote(&ws) {
            return parse(remote::call(&ws, "downloadRetry", json!({"url": url})).await);
        }
        let app = app();
        browser::downloads::browser_download_retry(app.clone(), app.state::<BrowserManager>(), ws, url).await
    }

    /// One input event; a server's isn't answered (pointer moves come many a second).
    pub async fn input(ws: String, tab: String, method: String, params: Value) -> Res<()> {
        if is_remote(&ws) {
            remote::fire(&ws, "input", json!({"tab": tab, "method": method, "params": params}));
            return Ok(());
        }
        let app = app();
        browser::browser_input(app.clone(), app.state::<BrowserManager>(), ws, tab, method, params).await
    }

    /// Enqueues one local CDP `Input.*` event onto the WebSocket in FIFO order and returns a
    /// future that resolves when Chromium acknowledges it (for pipelined continuous input).
    pub async fn input_start(
        ws: String,
        tab: String,
        method: String,
        params: Value,
    ) -> Res<futures_util::future::BoxFuture<'static, Res<()>>> {
        let app = app();
        browser::browser_input_start(app.clone(), &app.state::<BrowserManager>(), ws, tab, method, params).await
    }

    /// Sizes a page shown natively: `own`, or as its view.
    pub async fn size_page(ws: String, tab: String, own: Option<browser::OwnSize>) -> Res<()> {
        let app = app();
        browser::browser_size_page(&app, app.state::<BrowserManager>().inner(), &ws, &tab, own).await
    }

    pub async fn resize(ws: String, tab: String, viewport: Value) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "resize", json!({"tab": tab, "viewport": viewport})).await.map(drop);
        }
        let app = app();
        let viewport = serde_json::from_value(viewport).map_err(|e| e.to_string())?;
        browser::browser_resize(app.clone(), app.state::<BrowserManager>(), ws, tab, viewport).await
    }

    /// This machine's panel takes back the size of a page that another machine or an agent has.
    pub async fn take_size_back(ws: String, tab: String, own: Option<browser::OwnSize>) -> Res<()> {
        browser::browser_take_size_back(app().state::<BrowserManager>().inner(), &ws, &tab, own).await
    }

    /// Starts the tab's screencast; its frames go to `on_frame` (JPEG bytes).
    pub async fn attach(
        ws: String,
        tab: String,
        viewport: Value,
        attach_id: String,
        quality: Option<u8>,
        max_fps: u32,
        on_frame: std::sync::Arc<dyn Fn(Vec<u8>) + Send + Sync>,
    ) -> Res<()> {
        if is_remote(&ws) {
            remote::on_frames(&attach_id, move |bytes| on_frame(bytes));
            let mut args = json!({"tab": tab, "viewport": viewport, "attachId": attach_id});
            if let Some(q) = quality {
                args["quality"] = json!(q);
            }
            if max_fps > 0 {
                args["maxFps"] = json!(max_fps);
            }
            return remote::call(&ws, "attach", args).await.map(drop);
        }
        let app = app();
        let viewport = serde_json::from_value(viewport).map_err(|e| e.to_string())?;
        browser::set_screencast_options(&attach_id, quality, max_fps);
        let channel = tauri::ipc::Channel::new(move |body| {
            if let tauri::ipc::InvokeResponseBody::Raw(bytes) = body {
                on_frame(bytes);
            }
            Ok(())
        });
        browser::browser_attach(app.clone(), app.state::<BrowserManager>(), ws, tab, viewport, attach_id, channel).await
    }

    /// Applies updated quality and/or frame-rate cap to a live screencast.
    pub async fn update_stream(ws: String, attach_id: String, quality: Option<u8>, max_fps: u32) -> Res<()> {
        if is_remote(&ws) {
            remote::fire(&ws, "stream", json!({"attachId": attach_id, "quality": quality, "maxFps": max_fps}));
            return Ok(());
        }
        browser::set_live_stream(&backend::app().state::<BrowserManager>(), &ws, &attach_id, quality, Some(max_fps)).await
    }

    /// Synchronous frame ack for both local and remote screencasts (zero async task spawn).
    pub fn frame_done_sync(ws: &str, attach_id: &str) {
        if is_remote(ws) {
            remote::fire(ws, "frameDone", json!({"attachId": attach_id}));
            return;
        }
        browser::browser_frame_done_sync(&backend::app().state::<BrowserManager>(), ws, attach_id);
    }

    pub async fn detach(ws: String, attach_id: String) -> Res<()> {
        if is_remote(&ws) {
            remote::drop_frames(&attach_id);
            return remote::call(&ws, "detach", json!({"attachId": attach_id})).await.map(drop);
        }
        browser::browser_detach(backend::app().state::<BrowserManager>(), ws, attach_id).await
    }

    pub async fn allow_invalid_certificates(ws: String, allow: bool) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "certs", json!({"allow": allow})).await.map(drop);
        }
        let app = app();
        browser::browser_allow_invalid_certificates(app.clone(), app.state::<BrowserManager>(), ws, allow).await
    }

    pub async fn console_clear(ws: String, tab: String) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "consoleClear", json!({"tab": tab})).await.map(drop);
        }
        let app = app();
        browser::inspect::browser_console_clear(app.clone(), app.state::<BrowserManager>(), ws, tab).await
    }

    pub async fn pick(ws: String, tab: String, start: bool) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, if start { "pickStart" } else { "pickCancel" }, json!({"tab": tab})).await.map(drop);
        }
        let app = app();
        if start {
            browser::inspect::browser_pick_start(app.clone(), app.state::<BrowserManager>(), ws, tab).await
        } else {
            browser::inspect::browser_pick_cancel(app.clone(), app.state::<BrowserManager>(), ws, tab).await
        }
    }

    pub async fn pick_hover(ws: String, tab: String, x: f64, y: f64) -> Res<Option<PickHover>> {
        if is_remote(&ws) {
            return parse(remote::call(&ws, "pickHover", json!({"tab": tab, "x": x, "y": y})).await);
        }
        let app = app();
        browser::inspect::browser_pick_hover(app.clone(), app.state::<BrowserManager>(), ws, tab, x, y).await
    }

    /// The element at a page point, or without one the focused one.
    pub async fn agent_target(ws: String, tab: String, point: Option<(f64, f64)>) -> Res<Option<browser::AgentTarget>> {
        if is_remote(&ws) {
            let (x, y) = point.unzip();
            return parse(remote::call(&ws, "agentTarget", json!({"tab": tab, "x": x, "y": y})).await);
        }
        let app = app();
        browser::browser_agent_target(app.clone(), app.state::<BrowserManager>(), ws, tab, point).await
    }

    pub async fn select_probe(ws: String, tab: String, x: f64, y: f64) -> Res<Option<Value>> {
        if is_remote(&ws) {
            return remote::call(&ws, "selectProbe", json!({"tab": tab, "x": x, "y": y})).await.map(|v| (!v.is_null()).then_some(v));
        }
        let app = app();
        browser::browser_select_probe(app.clone(), app.state::<BrowserManager>(), ws, tab, x, y).await
    }

    pub async fn select_pick(ws: String, tab: String, index: Option<i64>) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "selectPick", json!({"tab": tab, "index": index})).await.map(drop);
        }
        let app = app();
        browser::browser_select_pick(app.clone(), app.state::<BrowserManager>(), ws, tab, index).await
    }

    pub async fn selection(ws: String, tab: String) -> Res<String> {
        if is_remote(&ws) {
            return parse(remote::call(&ws, "selection", json!({"tab": tab})).await);
        }
        let app = app();
        browser::browser_selection(app.clone(), app.state::<BrowserManager>(), ws, tab).await
    }

    /// Reads selection and editability (`fire_copy = false` for cut pre-check). Falls back to
    /// `selection` on older remote servers that don't have `selectionInfo` yet.
    pub async fn selection_for_cut(ws: String, tab: String) -> Res<(String, bool)> {
        if is_remote(&ws) {
            match remote::call(&ws, "selectionInfo", json!({"tab": tab, "fireCopy": false})).await {
                Ok(v) => {
                    return Ok((
                        v["text"].as_str().unwrap_or_default().to_string(),
                        v["editable"].as_bool().unwrap_or(true),
                    ));
                }
                Err(e) if e.contains("can't selectionInfo") => {
                    let text: String = parse(remote::call(&ws, "selection", json!({"tab": tab})).await)?;
                    return Ok((text, true));
                }
                Err(e) => return Err(e),
            }
        }
        let app = app();
        let v = browser::browser_selection_info(app.clone(), app.state::<BrowserManager>(), ws, tab, false).await?;
        Ok((
            v["text"].as_str().unwrap_or_default().to_string(),
            v["editable"].as_bool().unwrap_or(false),
        ))
    }

    pub async fn paste_text(ws: String, tab: String, text: String) -> Res<()> {
        if is_remote(&ws) {
            match remote::call(&ws, "pasteText", json!({"tab": tab, "text": text})).await {
                Ok(_) => return Ok(()),
                Err(e) if e.contains("can't pasteText") => {
                    // Older winferd server: fall back to Input.insertText.
                    remote::fire(&ws, "input", json!({"tab": tab, "method": "Input.insertText", "params": {"text": text}}));
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        let app = app();
        browser::browser_paste_text(app.clone(), app.state::<BrowserManager>(), ws, tab, text).await
    }

    pub async fn cursor_at(ws: String, tab: String, x: f64, y: f64) -> Res<String> {
        if is_remote(&ws) {
            return parse(remote::call(&ws, "cursorAt", json!({"tab": tab, "x": x, "y": y})).await);
        }
        let app = app();
        browser::browser_cursor_at(app.clone(), app.state::<BrowserManager>(), ws, tab, x, y).await
    }

    pub async fn find(ws: String, tab: String, query: String, index: Option<i64>) -> Res<Value> {
        if is_remote(&ws) {
            return remote::call(&ws, "find", json!({"tab": tab, "query": query, "index": index})).await;
        }
        let app = app();
        browser::browser_find(app.clone(), app.state::<BrowserManager>(), ws, tab, query, index).await
    }

    /// This machine's browser only.
    pub async fn set_files(ws: String, tab: String, node: i64, files: Vec<std::path::PathBuf>) -> Res<()> {
        let app = app();
        browser::browser_set_files(app.clone(), app.state::<BrowserManager>(), ws, tab, node, files).await
    }

    pub async fn handle_dialog(ws: String, tab: String, accept: bool, text: Option<String>) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "dialog", json!({"tab": tab, "accept": accept, "promptText": text})).await.map(drop);
        }
        let app = app();
        browser::browser_handle_dialog(app.clone(), app.state::<BrowserManager>(), ws, tab, accept, text).await
    }

    pub async fn context_at(ws: String, tab: String, x: f64, y: f64) -> Res<Value> {
        if is_remote(&ws) {
            match remote::call(&ws, "contextAt", json!({"tab": tab, "x": x, "y": y})).await {
                Ok(v) => return Ok(v),
                Err(e) if e.contains("can't contextAt") => {
                    // Graceful degradation on older winferd servers: synthesize context from imageAt + selection.
                    let img = remote::call(&ws, "imageAt", json!({"tab": tab, "x": x, "y": y, "withData": false}))
                        .await
                        .ok()
                        .filter(|v| v.is_object());
                    let sel = remote::call(&ws, "selection", json!({"tab": tab}))
                        .await
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default();
                    return Ok(json!({
                        "linkUrl": "",
                        "hasImage": img.is_some(),
                        "imageSrc": img.as_ref().and_then(|v| v["src"].as_str()).unwrap_or_default(),
                        "editable": true,
                        "hasSelection": !sel.is_empty(),
                        "canGoBack": true,
                        "canGoForward": true,
                    }));
                }
                Err(e) => return Err(e),
            }
        }
        let app = app();
        browser::browser_context_at(app.clone(), app.state::<BrowserManager>(), ws, tab, x, y).await
    }

    pub async fn image_at(ws: String, tab: String, x: f64, y: f64, with_data: bool) -> Res<Option<Value>> {
        if is_remote(&ws) {
            return remote::call(&ws, "imageAt", json!({"tab": tab, "x": x, "y": y, "withData": with_data})).await.map(|v| (!v.is_null()).then_some(v));
        }
        let app = app();
        browser::browser_image_at(app.clone(), app.state::<BrowserManager>(), ws, tab, x, y, with_data).await
    }

    pub async fn paste_image(ws: String, tab: String, data: String, mime: String) -> Res<()> {
        if is_remote(&ws) {
            return remote::call(&ws, "pasteImage", json!({"tab": tab, "data": data, "mime": mime})).await.map(drop);
        }
        let app = app();
        browser::browser_paste_image(app.clone(), app.state::<BrowserManager>(), ws, tab, data, mime).await
    }
}

/// One screencast being shown.
struct Attachment {
    workspace: String,
    tab: String,
    id: String,
    width: u32,
    height: u32,
    scale: f64,
    mobile: bool,
    quality: Option<u8>,
    max_fps: u32,
    /// Signals the attachment's persistent decoder thread to exit on detach/replacement.
    _decoder: DecoderHandle,
}

/// Bounded 1-in-flight + 1-pending newest-frame-wins decoder queue with exact 1:1 ack accounting.
#[derive(Default)]
struct DecoderQueue {
    busy: bool,
    /// Pending encoded frame plus whether it still needs a screencast ack when picked up.
    pending: Option<(Vec<u8>, bool)>,
    closed: bool,
}

impl DecoderQueue {
    /// Accepts an incoming frame. Returns `(wake_worker, ack_now)`.
    /// When idle, acks immediately so Chrome can capture/encode the next frame in parallel with
    /// our decode (1-frame pipelining). When busy, holds backpressure until the frame starts
    /// decoding or is superseded by a newer frame.
    fn push(&mut self, bytes: Vec<u8>) -> (bool, bool) {
        if self.closed {
            return (false, false);
        }
        if !self.busy {
            self.busy = true;
            self.pending = Some((bytes, false));
            (true, true)
        } else {
            let replaced = self.pending.replace((bytes, true));
            (false, replaced.is_some_and(|(_, needs_ack)| needs_ack))
        }
    }

    /// Pops the next frame for the worker thread. Returns `(bytes, ack_now)`.
    fn pop(&mut self) -> Option<(Vec<u8>, bool)> {
        if self.closed {
            self.busy = false;
            self.pending = None;
            return None;
        }
        match self.pending.take() {
            Some(item) => Some(item),
            None => {
                self.busy = false;
                None
            }
        }
    }

    fn close(&mut self) {
        self.closed = true;
        self.pending = None;
    }
}

struct DecoderHandle {
    shared: Arc<(Mutex<DecoderQueue>, parking_lot::Condvar)>,
}

impl Drop for DecoderHandle {
    fn drop(&mut self) {
        self.shared.0.lock().close();
        self.shared.1.notify_one();
    }
}

type InputMessage = (String, String, String, Value);

/// One entry of a dropdown's option list (`index` is -1 for an `<optgroup>` heading).
#[derive(Clone, Debug, Deserialize)]
struct SelectOption {
    index: i64,
    label: String,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    group: bool,
}

/// A page's `<select>` as `browser_select_probe` reports it (`rect` in page pixels).
#[derive(Clone, Debug, Deserialize)]
struct SelectProbe {
    rect: SelectRect,
    options: Vec<SelectOption>,
    selected: i64,
}

#[derive(Clone, Copy, Debug, Deserialize)]
struct SelectRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// The open option list of a page's `<select>`. Headless Chromium's own popup is never painted
/// into the screencast, so the panel draws the list (port of `SelectMenu.tsx`).
struct SelectMenu {
    workspace: String,
    tab: String,
    probe: SelectProbe,
    /// The option the keyboard is on.
    active: i64,
}

/// Outcome when a parallel `<select>` probe finishes after `mousePressed` was already sent.
#[derive(Debug, PartialEq, Eq)]
enum SelectProbeAction {
    /// Ignore (stale press, tab changed, or no `<select>` under the click).
    Ignore,
    /// Open the panel's option list; `release_button` is true when the mouse is still held down so
    /// we send a matching `mouseReleased` once and swallow the user's physical release.
    Open { release_button: bool },
}

fn decide_select_probe(probe_found: bool, same_press: bool, still_same_tab: bool, left_button_held: bool) -> SelectProbeAction {
    if probe_found && same_press && still_same_tab {
        SelectProbeAction::Open { release_button: left_button_held }
    } else {
        SelectProbeAction::Ignore
    }
}

/// A clipboard image as the MIME type and bytes a page's paste event carries; formats pages
/// don't read (TIFF, BMP, ...) become PNG.
fn clipboard_image(image: &Image) -> Option<(&'static str, Vec<u8>)> {
    let (mime, bytes) = match image.format {
        ImageFormat::Png => ("image/png", image.bytes.clone()),
        ImageFormat::Jpeg => ("image/jpeg", image.bytes.clone()),
        ImageFormat::Gif => ("image/gif", image.bytes.clone()),
        ImageFormat::Webp => ("image/webp", image.bytes.clone()),
        _ => {
            let decoded = image::load_from_memory(&image.bytes).ok()?;
            let mut png = Vec::new();
            decoded.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
            ("image/png", png)
        }
    };
    (!bytes.is_empty()).then_some((mime, bytes))
}

const MENU_ROW_H: f32 = 24.0;
const MENU_MAX_H: f32 = 320.0;

/// Swaps R and B channels in-place (RGBA <-> BGRA) using word-level bit operations.
fn swap_rb_in_place(buf: &mut [u8]) {
    for chunk in buf.chunks_exact_mut(4) {
        let v = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let swapped = (v & 0xFF00_FF00) | ((v & 0x00FF_0000) >> 16) | ((v & 0x0000_00FF) << 16);
        chunk.copy_from_slice(&swapped.to_le_bytes());
    }
}

/// Portable JPEG -> BGRA decoder using `zune-jpeg`'s SIMD RGBA path (NEON/AVX2) plus fast swap.
fn decode_zune(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;

    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let (w, h) = decoder.dimensions()?;
    let w = u32::try_from(w).ok()?;
    let h = u32::try_from(h).ok()?;
    let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    let mut buf = vec![0u8; len];
    decoder.decode_into(&mut buf).ok()?;
    swap_rb_in_place(&mut buf);
    let img = image::RgbaImage::from_raw(w, h, buf)?;
    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(img)])))
}

/// macOS hardware-accelerated JPEG -> BGRA decoder via system ImageIO + CoreGraphics.
/// Decodes straight into top-down BGRA (`kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst`)
/// in ~2 ms with zero third-party C dependencies.
#[cfg(target_os = "macos")]
mod macos_jpeg {
    use gpui_kit::RenderImage;
    use smallvec::smallvec;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::Arc;

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CGImageSourceRef = *const c_void;
    type CGImageRef = *const c_void;
    type CGColorSpaceRef = *const c_void;
    type CGContextRef = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    // kCGBitmapByteOrder32Little (2 << 12) | kCGImageAlphaPremultipliedFirst (2) => BGRA8888 (opaque A=255)
    const BGRA_BITMAP_INFO: u32 = (2 << 12) | 2;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFAllocatorNull: CFAllocatorRef;
        fn CFDataCreateWithBytesNoCopy(
            allocator: CFAllocatorRef,
            bytes: *const u8,
            length: isize,
            bytes_deallocator: CFAllocatorRef,
        ) -> CFDataRef;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageSourceCreateWithData(data: CFDataRef, options: CFDictionaryRef) -> CGImageSourceRef;
        fn CGImageSourceCreateImageAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: CFDictionaryRef,
        ) -> CGImageRef;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CGColorSpaceRef,
            bitmap_info: u32,
        ) -> CGContextRef;
        fn CGContextDrawImage(c: CGContextRef, rect: CGRect, image: CGImageRef);
    }

    struct CfGuard(NonNull<c_void>);
    impl CfGuard {
        fn new(ptr: CFTypeRef) -> Option<Self> {
            NonNull::new(ptr as *mut c_void).map(Self)
        }
        fn as_ptr(&self) -> CFTypeRef {
            self.0.as_ptr() as CFTypeRef
        }
    }
    impl Drop for CfGuard {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0.as_ptr() as CFTypeRef) };
        }
    }

    struct DeviceRgb(usize);
    impl DeviceRgb {
        fn get() -> CGColorSpaceRef {
            static CS: std::sync::LazyLock<DeviceRgb> = std::sync::LazyLock::new(|| {
                DeviceRgb(unsafe { CGColorSpaceCreateDeviceRGB() } as usize)
            });
            CS.0 as CGColorSpaceRef
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<Arc<RenderImage>> {
        let len = isize::try_from(bytes.len()).ok()?;
        let data = CfGuard::new(unsafe {
            CFDataCreateWithBytesNoCopy(std::ptr::null(), bytes.as_ptr(), len, kCFAllocatorNull)
        })?;
        let src = CfGuard::new(unsafe { CGImageSourceCreateWithData(data.as_ptr(), std::ptr::null()) })?;
        let cg_img = CfGuard::new(unsafe { CGImageSourceCreateImageAtIndex(src.as_ptr(), 0, std::ptr::null()) })?;
        let w = u32::try_from(unsafe { CGImageGetWidth(cg_img.as_ptr()) }).ok()?;
        let h = u32::try_from(unsafe { CGImageGetHeight(cg_img.as_ptr()) }).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        let mut bgra = vec![0u8; byte_len];
        let cs = DeviceRgb::get();
        if cs.is_null() {
            return None;
        }
        let ctx = CfGuard::new(unsafe {
            CGBitmapContextCreate(
                bgra.as_mut_ptr() as *mut c_void,
                w as usize,
                h as usize,
                8,
                (w as usize) * 4,
                cs,
                BGRA_BITMAP_INFO,
            )
        })?;
        let rect = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize { width: w as f64, height: h as f64 },
        };
        unsafe { CGContextDrawImage(ctx.as_ptr(), rect, cg_img.as_ptr()) };
        drop(ctx);
        let img = image::RgbaImage::from_raw(w, h, bgra)?;
        Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(img)])))
    }
}

/// Decodes a JPEG screencast frame directly into a GPUI `RenderImage` (BGRA).
fn decode(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    #[cfg(target_os = "macos")]
    if let Some(img) = macos_jpeg::decode(bytes) {
        return Some(img);
    }
    decode_zune(bytes)
}

fn spawn_decoder(
    shared: Arc<(Mutex<DecoderQueue>, parking_lot::Condvar)>,
    latest: Arc<Mutex<Option<Arc<RenderImage>>>>,
    notify: async_channel::Sender<()>,
    workspace: String,
    attach: String,
) {
    let _ = std::thread::Builder::new()
        .name("winfer-browser-decode".into())
        .spawn(move || {
            let (lock, cvar) = &*shared;
            loop {
                let (bytes, ack_now) = {
                    let mut q = lock.lock();
                    loop {
                        if let Some(item) = q.pop() {
                            break item;
                        }
                        if q.closed {
                            return;
                        }
                        cvar.wait(&mut q);
                    }
                };
                if ack_now {
                    ops::frame_done_sync(&workspace, &attach);
                }
                if let Some(image) = decode(&bytes) {
                    *latest.lock() = Some(image);
                    let _ = notify.try_send(());
                }
                super::capture::offer_encoded_owned(super::capture::Source::Browser, bytes);
            }
        });
}

fn input_loop(rx: async_channel::Receiver<InputMessage>) {
    tauri::async_runtime::spawn(async move {
        let mut waiting = VecDeque::new();
        let mut window = input_queue::AdaptiveWindow::new();
        let mut in_flight: usize = 0;
        let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel::<Duration>();
        let mut last_remote_wheel: Option<Instant> = None;
        loop {
            while let Ok(rtt) = done_rx.try_recv() {
                in_flight = in_flight.saturating_sub(1);
                window.record_rtt(rtt, Instant::now());
            }
            while let Ok(message) = rx.try_recv() {
                queue_input(&mut waiting, message);
            }
            let mut remote_pace: Option<Duration> = None;
            while let Some(((ws, _, _), front_params)) = waiting.front() {
                let is_cont = input_queue::is_continuous(front_params);
                let is_remote = ops::is_remote(ws);
                if !is_remote && is_cont && in_flight >= window.limit(Instant::now()) {
                    break;
                }
                if is_remote && front_params["type"] == "mouseWheel" {
                    if let Some(prev) = last_remote_wheel
                        && let Some(rem) = Duration::from_millis(16).checked_sub(prev.elapsed())
                    {
                        remote_pace = Some(rem);
                        break;
                    }
                    last_remote_wheel = Some(Instant::now());
                }
                let ((workspace, tab, method), params) = waiting.pop_front().unwrap();
                if is_remote {
                    let _ = ops::input(workspace, tab, method, params).await;
                    continue;
                }
                let sent_at = Instant::now();
                if let Ok(waiter) = ops::input_start(workspace, tab, method, params).await {
                    if is_cont {
                        in_flight += 1;
                        let done_tx = done_tx.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = waiter.await;
                            let _ = done_tx.send(sent_at.elapsed());
                        });
                    } else {
                        tauri::async_runtime::spawn(async move {
                            let _ = waiter.await;
                        });
                    }
                }
            }
            tokio::select! {
                msg = rx.recv() => match msg {
                    Ok(message) => queue_input(&mut waiting, message),
                    Err(_) => break,
                },
                Some(rtt) = done_rx.recv(), if in_flight > 0 => {
                    in_flight = in_flight.saturating_sub(1);
                    window.record_rtt(rtt, Instant::now());
                }
                _ = async { tokio::time::sleep(remote_pace.unwrap()).await }, if remote_pace.is_some() => {}
            }
        }
    });
}

fn queue_input(waiting: &mut VecDeque<((String, String, String), Value)>, (workspace, tab, method, params): InputMessage) {
    input_queue::push(waiting, (workspace, tab, method), params);
}

/// How far one "line" of a mouse wheel scrolls the page. Windows and Linux report three lines
/// a notch, which browsers there scroll by about 100 pixels.
const WHEEL_LINE_PX: f32 = if cfg!(target_os = "macos") { 16.0 } else { 100.0 / 3.0 };

/// The workspaces whose browsers the panel can show, with their names, and the one in front. The
/// hidden No project one is among them, as its threads' agents have their tabs there, and in front
/// while no project is open.
fn browsers_of(s: &AppState) -> (Vec<(String, String)>, Option<String>) {
    let front = s.active().or_else(|| s.workspaces.iter().find(|w| w.is_no_project())).map(|w| w.id.clone());
    (s.workspaces.iter().map(|w| (w.id.clone(), w.name.clone())).collect(), front)
}

/// Where a page opens that no workspace was named for: the shown browser if it's this machine's,
/// else the workspace in front.
fn own_workspace(shown: Option<&str>, front: Option<String>) -> Option<String> {
    shown.filter(|id| !ops::is_remote(id)).map(str::to_string).or(front)
}

/// Resolves which workspace's browser tab the panel displays:
/// - In `View::Workspace` (`!show_all`), always limited to the active workspace.
/// - In Overview and other views (`show_all`), keeps `current` while that workspace still exists
///   and has tabs, else prefers `active_workspace` if it has tabs, else the first workspace with
///   tabs, else keeps `current` (if it exists) or falls back to `active_workspace`.
fn resolve_shown_workspace(
    show_all: bool,
    current: Option<&str>,
    active_workspace: Option<&str>,
    workspace_ids: &[String],
    tabs: &HashMap<String, Vec<Tab>>,
) -> Option<String> {
    if !show_all {
        return active_workspace.map(str::to_string);
    }
    let exists = |id: &str| workspace_ids.iter().any(|w| w == id);
    let has_tabs = |id: &str| tabs.get(id).is_some_and(|t| !t.is_empty());
    if let Some(cur) = current.filter(|id| exists(id) && has_tabs(id)) {
        return Some(cur.to_string());
    }
    if let Some(act) = active_workspace.filter(|id| exists(id) && has_tabs(id)) {
        return Some(act.to_string());
    }
    if let Some(first) = workspace_ids.iter().find(|id| has_tabs(id)) {
        return Some(first.clone());
    }
    current.filter(|id| exists(id)).or(active_workspace).map(str::to_string)
}

/// One of the curved feet that join the active tab to the toolbar below it (mockup
/// `.btab.on::before/::after`): the corner beside the tab's bottom, filled up to a quarter circle,
/// on the tab's left (`left`) or right side.
pub(crate) fn tab_foot(color: Hsla, left: bool) -> impl IntoElement {
    canvas(|_, _, _| {}, move |b, _, window, _| {
        const STEPS: usize = 12;
        let r = b.size.width;
        // The arc's centre: the square's top corner away from the tab.
        let (center_x, center_y) = (if left { b.left() } else { b.right() }, b.top());
        // The side touching the tab.
        let near = if left { b.right() } else { b.left() };
        let mut path = PathBuilder::fill();
        path.move_to(point(near, b.top()));
        path.line_to(point(near, b.bottom()));
        path.line_to(point(center_x, b.bottom()));
        for i in 1..=STEPS {
            let a = (1.0 - i as f32 / STEPS as f32) * std::f32::consts::FRAC_PI_2;
            let dx = r * a.cos();
            path.line_to(point(if left { center_x + dx } else { center_x - dx }, center_y + r * a.sin()));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    })
    .absolute()
    .bottom_0()
    .size(R_MD)
    .when(left, |d| d.left(-R_MD))
    .when(!left, |d| d.right(-R_MD))
}

/// Which `(workspace_id, workspace_name, tabs)` groups appear in the browser tab strip.
/// - When `show_all` is true (Overview, etc.): every workspace with open tabs, in workspace order.
/// - When `show_all` is false (Workspace view): only the active workspace's tabs.
fn visible_tab_groups(
    show_all: bool,
    shown_workspace: Option<&str>,
    workspaces: &[(String, String)],
    tabs: &HashMap<String, Vec<Tab>>,
) -> Vec<(String, String, Vec<Tab>)> {
    if show_all {
        workspaces
            .iter()
            .filter_map(|(id, name)| {
                let list = tabs.get(id).cloned().unwrap_or_default();
                (!list.is_empty()).then(|| (id.clone(), name.clone(), list))
            })
            .collect()
    } else {
        let Some(ws) = shown_workspace else { return Vec::new() };
        let list = tabs.get(ws).cloned().unwrap_or_default();
        if list.is_empty() {
            return Vec::new();
        }
        let name = workspaces.iter().find(|(id, _)| id == ws).map(|(_, n)| n.clone()).unwrap_or_default();
        vec![(ws.to_string(), name, list)]
    }
}

/// Asks the app to move the browser into its own window, or back into the side panel.
pub struct ToggleWindow;

impl EventEmitter<ToggleWindow> for BrowserPanel {}

pub struct BrowserPanel {
    state: Entity<AppState>,
    /// Shown in a window of its own (set by the app shell).
    pub undocked: bool,
    tabs: HashMap<String, Vec<Tab>>,
    active_tab: HashMap<String, String>,
    workspace: Option<String>,
    opening: HashSet<String>,
    /// Workspaces whose browser failed to start: not retried by every repaint (that relaunched
    /// the browser in a loop and hid the error), only by the Retry button.
    failed: HashSet<String>,
    message: Option<SharedString>,
    needs_install: bool,
    installing: bool,
    /// Servers' browsers (their `‹peer›|‹workspace›` ids) that have no Chromium yet, and those
    /// downloading it.
    server_needs: HashSet<String>,
    server_installing: HashSet<String>,
    address: Entity<InputState>,
    address_for: Option<(String, String, String)>,
    focus: FocusHandle,
    latest: Arc<Mutex<Option<Arc<RenderImage>>>>,
    shown: Option<Arc<RenderImage>>,
    /// The shown frame belongs to a tab that was left; drop it at the next render.
    clear_shown: bool,
    attachment: Option<Attachment>,
    bounds: Bounds<Pixels>,
    input: async_channel::Sender<InputMessage>,
    frames: async_channel::Sender<()>,
    /// Coalesced 1-in-flight resize queue (leading edge fires immediately; newer sizes collapse
    /// into `pending_resize` while one is running so resizes never race out of order).
    resize_busy: bool,
    pending_resize: Option<(String, String, PageSize)>,
    /// A page shown natively: its size in its own pixels.
    page_size: (f32, f32),
    /// What pages shown natively were last given, by tab id: their size, if it isn't their view's,
    /// and zoom (with the site it's for; Chromium keeps it by host).
    page_sizes: HashMap<String, Option<browser::OwnSize>>,
    page_zooms: HashMap<String, (Option<String>, f32)>,
    /// Whether the panel is currently visible (side panel open on Browser, or undocked window).
    visible: bool,
    buttons: u32,
    last_click: u32,
    clicks: ClickTracker,
    cursor_probe: CursorProbeState,
    /// The page's open dropdown, shown as an option list of the panel's own.
    select_menu: Option<SelectMenu>,
    context_menu: Option<ContextMenu>,
    /// The JavaScript dialog open on each tab, by (workspace, tab).
    dialogs: HashMap<(String, String), JsDialogState>,
    downloads: downloads::Downloads,
    /// The native file picker is open for a page.
    choosing_files: bool,
    /// Monotonic counter for left presses so a slow `select_probe` from an earlier click can't
    /// pop up a menu after a newer click.
    press_seq: u64,
    /// The last press opened (or closed) an option list or already released its button, so the
    /// physical mouse-up mustn't send a duplicate `mouseReleased`.
    swallowed: bool,
    /// The panel is to have GPUI's focus, from the next frame on: its page took the keyboard by
    /// itself, or picking started or the "⋯" menu opened, which Escape ends.
    wants_focus: bool,
    /// Keys the option list took the press of; their releases aren't the page's.
    menu_keys: HashSet<String>,
    menu_scroll: ScrollHandle,
    attach_count: u64,
    /// Console and network entries per tab id.
    console: HashMap<String, Vec<ConsoleEntry>>,
    console_open: bool,
    /// The list of bookmarks shows under the toolbar.
    bookmarks_open: bool,
    /// The toolbar's "⋯" menu is open, and where its button was last painted.
    more_open: bool,
    tab_menu: Option<more_menu::TabMenu>,
    pins: pins::Pins,
    /// Each browser's tab ids as it listed them last, where an unpinned tab goes back to.
    listed_tabs: HashMap<String, Vec<String>>,
    more_button: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    picking: bool,
    /// The element under the pointer while picking, with its tab id.
    pick_box: Option<(String, PickHover)>,
    /// The page point to hit-test next, and whether a hit-test is running.
    pick_next: Option<(f32, f32)>,
    pick_busy: bool,
    /// Workspaces whose browser skips HTTPS certificate checks (for this browser session).
    invalid_certs: std::collections::HashSet<String>,
    cert_prompt: bool,
    cert_busy: bool,
    notice: Option<(SharedString, Instant)>,
    /// Workspaces in the phone view.
    mobile: HashSet<String>,
    /// Page sizes set by dragging the page's edges or by an agent, per tab id.
    sizes: HashMap<String, (u32, u32)>,
    /// Pages that have another machine's size, per tab id: shown fitted, from a stream.
    held: HashMap<String, Held>,
    find: Option<find::FindBar>,
    ime: ime::Ime,
    /// Where the page was last clicked, for the input method's candidate window.
    ime_anchor: Option<Point<Pixels>>,
    size_drag: Option<SizeDrag>,
    /// The agents at work in tabs, as the panel shows them.
    agents: agent::Agents,
    #[cfg(windows)]
    overlay: Option<overlay::Overlay>,
    /// The app's root view, whose toasts the overlay shows over the page (set by the app shell).
    #[cfg(windows)]
    pub app: Option<WeakEntity<super::root::Root>>,
    /// The size of the app's window while it shows toasts.
    #[cfg(windows)]
    toasts: Option<Size<Pixels>>,
    /// The tab an agent last acted on, per workspace (Jarvis checks the page it acts on).
    agent_tab: HashMap<String, String>,
    favicons: HashMap<(String, usize, bool), Option<Arc<Image>>>,
    /// Where the page was last painted, and the panel around it.
    panel_bounds: Bounds<Pixels>,
    #[cfg(debug_assertions)]
    dev_url_opened: bool,
    /// Workspaces where a blank replacement tab was requested after the last tab closed.
    blank_pending: HashSet<String>,
    /// A tab that a page opened, (workspace, tab), to be shown once it's listed.
    coming_tab: Option<(String, String)>,
    /// Recently closed tab URLs per workspace (for Cmd/Ctrl+Shift+T reopen).
    closed_tabs: HashMap<String, Vec<String>>,
    /// Paired machines' browsers seen (`‹peer›|‹workspace›` ids): "‹machine› · ‹workspace›".
    remote_names: HashMap<String, String>,
    /// A paired server whose browser was asked for (its row's menu), shown in any workspace.
    shown_server: Option<String>,
}

/// The size another machine gave a page.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    size: (u32, u32),
    /// The panel's own size then. A page of another machine gets the panel's again once that
    /// changes: its user is resizing it. One of this machine keeps to those who watch it.
    room: Option<Size<Pixels>>,
    /// It's the size this panel gave the page (`sizes`, or the phone's), held for the agents that
    /// use it: this panel goes on deciding it.
    own: bool,
}

/// Resizes of another machine's page: the first at once, then no more often than this.
const REMOTE_RESIZE_EVERY: Duration = Duration::from_millis(120);

/// A size for a page: of its picture's stream, or (shown natively) its own, if it has one.
enum PageSize {
    Stream(Value),
    Native(Option<browser::OwnSize>),
}

impl BrowserPanel {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        if let Some(events) = native::events() {
            cx.spawn(async move |this, cx| {
                while let Ok(event) = events.recv().await {
                    if this.update(cx, |this, cx| this.on_native_event(event, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let (input, input_rx) = async_channel::unbounded();
        input_loop(input_rx);
        let (frames, frames_rx) = async_channel::bounded(1);
        cx.spawn(async move |this, cx| {
            while frames_rx.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Development aid: input for the shown tab from a file (`click x y` / `type text` /
        // `key Enter` / `go url` lines, page pixels), consumed as it's read (`WINFER_NATIVE_BROWSER_INPUT_FILE`).
        // `ui …`: a person's mouse and keys instead, in the window (`native::drive`).
        #[cfg(debug_assertions)]
        if let Ok(path) = std::env::var("WINFER_NATIVE_BROWSER_INPUT_FILE") {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    let Ok(text) = std::fs::read_to_string(&path) else { continue };
                    let _ = std::fs::remove_file(&path);
                    if let Some(line) = text.strip_prefix("ui ") {
                        native::drive(line.trim_end(), format!("{path}.out").into());
                        continue;
                    }
                    if this.update(cx, |this, cx| this.dev_input(&text, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("Search or enter address"));
        cx.subscribe_in(&address, window, |this, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => {
                    this.submit_address(window, cx);
                }
                InputEvent::Focus => {
                    input.update(cx, |i, cx| i.select_all(window, cx));
                }
                _ => {}
            }
        })
        .detach();
        Self {
            state,
            undocked: false,
            tabs: HashMap::new(),
            active_tab: HashMap::new(),
            workspace: None,
            opening: HashSet::new(),
            failed: HashSet::new(),
            message: None,
            needs_install: false,
            installing: false,
            server_needs: HashSet::new(),
            server_installing: HashSet::new(),
            address,
            address_for: None,
            focus: cx.focus_handle(),
            latest: Arc::default(),
            shown: None,
            clear_shown: false,
            attachment: None,
            bounds: Bounds::default(),
            input,
            frames,
            resize_busy: false,
            pending_resize: None,
            page_size: (0.0, 0.0),
            page_sizes: HashMap::new(),
            page_zooms: HashMap::new(),
            visible: true,
            buttons: 0,
            last_click: 1,
            clicks: ClickTracker::default(),
            cursor_probe: CursorProbeState::default(),
            select_menu: None,
            context_menu: None,
            dialogs: HashMap::new(),
            downloads: Default::default(),
            choosing_files: false,
            press_seq: 0,
            swallowed: false,
            wants_focus: false,
            menu_keys: HashSet::new(),
            menu_scroll: ScrollHandle::new(),
            attach_count: 0,
            console: HashMap::new(),
            console_open: false,
            bookmarks_open: false,
            more_open: false,
            tab_menu: None,
            pins: Default::default(),
            listed_tabs: HashMap::new(),
            more_button: Default::default(),
            picking: false,
            pick_box: None,
            pick_next: None,
            pick_busy: false,
            invalid_certs: Default::default(),
            cert_prompt: false,
            cert_busy: false,
            notice: None,
            mobile: HashSet::new(),
            sizes: HashMap::new(),
            held: HashMap::new(),
            find: None,
            ime: Default::default(),
            ime_anchor: None,
            size_drag: None,
            agents: Default::default(),
            #[cfg(windows)]
            overlay: None,
            #[cfg(windows)]
            app: None,
            #[cfg(windows)]
            toasts: None,
            agent_tab: HashMap::new(),
            favicons: HashMap::new(),
            panel_bounds: Bounds::default(),
            #[cfg(debug_assertions)]
            dev_url_opened: false,
            blank_pending: HashSet::new(),
            coming_tab: None,
            closed_tabs: HashMap::new(),
            remote_names: HashMap::new(),
            shown_server: None,
        }
    }

    /// A `browser://…` event from the backend.
    pub fn on_event(&mut self, event: &str, payload: &Value, cx: &mut Context<Self>) {
        match event {
            "browser://tabs" => {
                let Some(workspace) = payload["workspaceId"].as_str() else { return };
                if let Some(name) = payload["workspaceName"].as_str() {
                    self.remote_names.insert(workspace.to_string(), name.to_string());
                }
                let tabs: Vec<Tab> = serde_json::from_value(payload["tabs"].clone()).unwrap_or_default();
                self.set_tabs(workspace.to_string(), tabs, cx);
            }
            "browser://dialog" => {
                let (Some(ws), Some(tab)) = (payload["workspaceId"].as_str(), payload["targetId"].as_str()) else { return };
                let key = (ws.to_string(), tab.to_string());
                if payload["open"] != true {
                    self.dialogs.remove(&key);
                } else {
                    let new = JsDialogState::from_event(payload);
                    // Sent again on attach: keep what was typed into an open prompt.
                    if !self.dialogs.get(&key).is_some_and(|d| d.dialog_type == new.dialog_type && d.message == new.message) {
                        self.dialogs.insert(key, new);
                    }
                }
                cx.notify();
            }
            "browser://download" => {
                self.on_download(payload, cx);
            }
            "browser://file-chooser" => {
                let (Some(ws), Some(tab), Some(node)) = (payload["workspaceId"].as_str(), payload["targetId"].as_str(), payload["node"].as_i64()) else { return };
                // Only for the page the user is looking at.
                if !(self.undocked || self.state.read(cx).browser_open) || !self.active().is_some_and(|(w, t)| w == ws && t.id == tab) {
                    return;
                }
                if ops::is_remote(ws) {
                    self.flash("Uploading files to another machine's browser isn't supported yet.", cx);
                    return;
                }
                self.choose_files(ws.to_string(), tab.to_string(), node, payload["multiple"] == true, cx);
            }
            "browser://console" => {
                let (Some(tab), Ok(entry)) = (payload["targetId"].as_str(), serde_json::from_value::<ConsoleEntry>(payload["entry"].clone())) else { return };
                let list = self.console.entry(tab.to_string()).or_default();
                list.push(entry);
                let extra = list.len().saturating_sub(200);
                list.drain(..extra);
                if self.console_open {
                    cx.notify();
                }
            }
            "browser://viewport" => {
                let (Some(tab), Some(w), Some(h)) = (payload["targetId"].as_str(), payload["width"].as_u64(), payload["height"].as_u64()) else { return };
                let size = ((w, h) != (0, 0)).then_some((w as u32, h as u32));
                let remote = payload["workspaceId"].as_str().is_some_and(ops::is_remote);
                self.size_told(tab, size, payload["held"] == true, remote);
                if let Some(held) = self.held.get_mut(tab) {
                    held.own = payload["own"] == true && !remote;
                }
                cx.notify();
            }
            "browser://picked" => {
                if !self.picking {
                    // Picked by someone watching the tab from another machine.
                    return;
                }
                self.stop_picking();
                let line = |k: &str| payload[k].as_str().unwrap_or_default().to_string();
                let mut lines = vec![format!("Element on {}", line("url")), format!("selector: {}", line("selector"))];
                let text = line("text");
                if !text.is_empty() {
                    lines.push(format!("text: \"{}\"", text.split_whitespace().collect::<Vec<_>>().join(" ")));
                }
                lines.push("html:".into());
                lines.push(line("html"));
                if let Some(shot) = payload["screenshot"].as_str() {
                    lines.push(format!("screenshot: {shot}"));
                }
                let what = line("selector");
                self.send_to_agent(format!("{}\n", lines.join("\n")), &what, cx);
            }
            "browser://pick-error" => {
                if !self.picking {
                    return;
                }
                self.stop_picking();
                self.flash(format!("Couldn't read that element: {}", payload.as_str().unwrap_or_default()), cx);
            }
            "browser://agent" => {
                if let Some(tab) = payload["targetId"].as_str() {
                    if let Some(ws) = payload["workspaceId"].as_str() {
                        self.agent_tab.insert(ws.to_string(), tab.to_string());
                    }
                    let step = payload["step"].as_str().and_then(agent::Step::parse);
                    self.agents.acted(tab, step, Instant::now());
                    if step == Some(agent::Step::Type) {
                        self.find_agent_target(tab, None, cx);
                    }
                    self.watch_agents(cx);
                }
                if let Some(ws) = payload["workspaceId"].as_str()
                    && !self.tabs.contains_key(ws)
                    && !self.blocked(ws)
                {
                    self.open_workspace(ws.to_string(), cx);
                }
            }
            "browser://agent-navigate" => {
                let (Some(ws), Some(tab)) = (payload["workspaceId"].as_str(), payload["targetId"].as_str()) else { return };
                self.active_tab.insert(ws.to_string(), tab.to_string());
                let show_all = self.state.read(cx).view() != View::Workspace;
                let linked = self.linked_peers(cx);
                if remote_peer(ws).is_some_and(|p| !linked.contains(p) && !(show_all && is_server(p))) {
                    // An agent there of a workspace that isn't in front: nothing to show here. A
                    // desktop's agents have their own panel to show up in.
                    return;
                }
                if show_all || ops::is_remote(ws) {
                    self.workspace = Some(ws.to_string());
                }
                if !self.tabs.contains_key(ws) && !self.blocked(ws) {
                    self.open_workspace(ws.to_string(), cx);
                }
                // In its own window it already shows: the side panel stays as it is.
                let undocked = self.undocked;
                self.state.update(cx, |s, cx| {
                    if !undocked && (!s.browser_open || s.side_panel != Some(crate::model::SidePanel::Browser)) {
                        s.side_panel = Some(crate::model::SidePanel::Browser);
                        s.browser_open = true;
                        cx.notify();
                    }
                });
                cx.notify();
            }
            "browser://agent-pointer" => {
                let (Some(tab), Some(x), Some(y)) = (payload["targetId"].as_str(), payload["x"].as_f64(), payload["y"].as_f64()) else { return };
                let delta = |k: &str| payload[k].as_f64().unwrap_or_default() as f32;
                let mouse = agent::Mouse { at: (x as f32, y as f32), kind: payload["kind"].as_str().unwrap_or_default(), delta: (delta("deltaX"), delta("deltaY")) };
                if self.agents.mouse(tab, mouse, Instant::now()) {
                    self.find_agent_target(tab, Some((x, y)), cx);
                }
                self.watch_agents(cx);
            }
            "browser://certificate-policy" => {
                if let Some(ws) = payload["workspaceId"].as_str() {
                    if payload["allow"].as_bool() == Some(true) {
                        self.invalid_certs.insert(ws.to_string());
                    } else {
                        self.invalid_certs.remove(ws);
                    }
                    cx.notify();
                }
            }
            "browser://popup" => {
                // `target=_blank` or `window.open` triggered from the tab the user is looking at:
                // switch to and focus the new tab immediately.
                let (Some(ws), Some(target), Some(opener)) = (
                    payload["workspaceId"].as_str(),
                    payload["targetId"].as_str(),
                    payload["openerId"].as_str(),
                ) else {
                    return;
                };
                // A native one says whether the tab goes in front (`on_native_event`).
                if native::active() && !ops::is_remote(ws) {
                    return;
                }
                if self.active_tab.get(ws).map(String::as_str) == Some(opener) {
                    self.active_tab.insert(ws.to_string(), target.to_string());
                    if self.workspace.as_deref() == Some(ws) {
                        cx.notify();
                    }
                }
            }
            "browser://disconnected" => {
                self.dialogs.retain(|(ws, _), _| payload.as_str() != Some(ws.as_str()));
                if let Some(ws) = payload.as_str() {
                    self.downloads_cut_off(ws, cx);
                }
                if payload.as_str() == self.workspace.as_deref() {
                    self.page_sizes.clear();
                    self.detach();
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn ensure_blank_tab(&mut self, workspace: String) {
        // Another machine's browser only shows while it has tabs.
        if ops::is_remote(&workspace) {
            return;
        }
        if self.blank_pending.insert(workspace.clone()) {
            tauri::async_runtime::spawn(async move {
                let _ = ops::new_tab(workspace, "about:blank".to_string()).await;
            });
        }
    }

    fn on_native_event(&mut self, event: native::Event, cx: &mut Context<Self>) {
        match event {
            native::Event::Popup { target, opener, foreground } => {
                // Its tab may not be listed yet: the panel shows it once it is.
                let Some(ws) = self.active_tab.iter().find(|(_, tab)| foreground && **tab == opener).map(|(ws, _)| ws.clone()) else { return };
                self.coming_tab = Some((ws, target));
                self.show_coming_tab();
            }
            native::Event::Found { target, count, index } => self.found(&target, count, index),
            native::Event::Cursor { .. } => {}
            native::Event::Focused { target } => {
                if self.active().is_some_and(|(_, tab)| tab.id == target) {
                    self.wants_focus = true;
                    cx.notify();
                }
            }
            native::Event::Menu { target, command, at, info } => {
                let Some(action) = ContextAction::of(command) else { return };
                let Some(workspace) = self.tabs.iter().find(|(_, tabs)| tabs.iter().any(|t| t.id == target)).map(|(ws, _)| ws.clone()) else { return };
                if action == ContextAction::Inspect {
                    native::show_dev_tools(&target, Some(at));
                    return;
                }
                let (w, h) = (self.bounds.size.width.as_f32().max(1.0), self.bounds.size.height.as_f32().max(1.0));
                let page = (at.0 / w * self.page_size.0, at.1 / h * self.page_size.1);
                self.act(action, ContextMenu { workspace, tab: target, at: Point::default(), page, info, active: None, scroll: ScrollHandle::new() }, cx);
            }
        }
        cx.notify();
    }

    /// Switches to the tab a page opened, once it's there.
    fn show_coming_tab(&mut self) {
        if let Some((ws, tab)) = self.coming_tab.take_if(|(ws, tab)| self.tabs.get(ws).is_some_and(|tabs| tabs.iter().any(|t| t.id == *tab))) {
            self.active_tab.insert(ws, tab);
        }
    }

    fn set_tabs(&mut self, workspace: String, mut tabs: Vec<Tab>, cx: &mut Context<Self>) {
        for gone in self.tabs.get(&workspace).into_iter().flatten().filter(|old| !tabs.iter().any(|t| t.id == old.id)) {
            self.page_sizes.remove(&gone.id);
            self.held.remove(&gone.id);
            self.page_zooms.remove(&gone.id);
        }
        self.dialogs.retain(|(ws, tab), _| *ws != workspace || tabs.iter().any(|t| t.id == *tab));
        let active = self.active_tab.get(&workspace).filter(|id| tabs.iter().any(|t| t.id == **id)).cloned();
        match active.or_else(|| tabs.last().map(|t| t.id.clone())) {
            Some(id) => {
                self.active_tab.insert(workspace.clone(), id);
            }
            None => {
                self.active_tab.remove(&workspace);
            }
        }
        for old in self.tabs.get(&workspace).into_iter().flatten() {
            if tabs.iter().any(|t| t.id == old.id && t.url != old.url) {
                self.agents.left_page(&old.id, Instant::now());
            }
        }
        let had_tabs = self.tabs.get(&workspace).is_some_and(|t| !t.is_empty());
        let listed: Vec<String> = tabs.iter().map(|t| t.id.clone()).collect();
        self.pins_seen(&workspace, &tabs, cx);
        order_tabs(&mut tabs, &self.pins.ids(), &listed);
        self.listed_tabs.insert(workspace.clone(), listed);
        self.tabs.insert(workspace.clone(), tabs);
        self.show_coming_tab();
        if self.tabs.get(&workspace).is_some_and(|t| !t.is_empty()) {
            self.blank_pending.remove(&workspace);
        }
        let (show_all, active_ws) = {
            let s = self.state.read(cx);
            (s.view() != View::Workspace, s.active_workspace_id.clone())
        };
        // Never leave the visible browser without a tab: in Workspace view, keep the active
        // workspace's tab strip populated; in Overview (all tabs), only replace once every
        // workspace's last tab closes.
        let need_blank = if show_all {
            had_tabs && !self.tabs.values().any(|t| !t.is_empty())
        } else {
            had_tabs && workspace == active_ws && self.tabs.get(&workspace).is_none_or(|t| t.is_empty())
        };
        if need_blank {
            self.ensure_blank_tab(workspace);
        }
        // Development aid: load this page once the browser is up.
        #[cfg(debug_assertions)]
        if let Some(url) = std::env::var("WINFER_NATIVE_URL").ok().filter(|_| !std::mem::replace(&mut self.dev_url_opened, true)) {
            if std::env::var_os("WINFER_NATIVE_MOBILE").is_some() {
                if let Some(w) = self.workspace.clone() {
                    self.mobile.insert(w);
                }
            }
            // Several (space-separated) open in tabs of their own, the first one active.
            let mut urls = url.split_whitespace().map(str::to_string);
            let first = self.workspace.clone().and_then(|w| self.active_tab.get(&w).cloned().map(|t| (w, t)));
            if let Some(url) = urls.next() {
                self.navigate(url, cx);
            }
            for url in urls {
                self.new_tab(cx);
                self.navigate(url, cx);
            }
            if let Some((w, t)) = first {
                self.active_tab.insert(w, t);
            }
        }
        cx.notify();
    }

    /// Repaints once `after` has passed (for things that time out).
    /// Shows what agents do in the tabs, now and as time passes, until they're done.
    fn watch_agents(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if std::mem::replace(&mut self.agents.ticking, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(agent::TICK).await;
                let more = this.update(cx, |this, cx| {
                    if this.agents.tick(Instant::now()) {
                        cx.notify();
                    }
                    this.agents.ticking = !this.agents.is_empty();
                    #[cfg(windows)]
                    if !this.agents.ticking {
                        this.drop_overlay(cx);
                    }
                    this.agents.ticking
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Looks for the element an agent is at in the shown tab, at `point` or with the keyboard, to
    /// outline it for as long as it's there.
    fn find_agent_target(&self, tab: &str, point: Option<(f64, f64)>, cx: &mut Context<Self>) {
        let Some(workspace) = self.active().filter(|(_, t)| t.id == tab && self.visible).map(|(w, _)| w.clone()) else { return };
        let tab = tab.to_string();
        cx.spawn(async move |this, cx| {
            let mut outlined = None;
            loop {
                let asked = Instant::now();
                // Only a hint: a page that's loading, or an older winfer there, has no answer.
                let Ok(Ok(found)) = tauri::async_runtime::spawn(ops::agent_target(workspace.clone(), tab.clone(), point)).await else { return };
                let again = this.update(cx, |this, cx| {
                    cx.notify();
                    match outlined {
                        None => this.agents.found(&tab, found, asked, Instant::now()),
                        Some(was) => this.agents.still(&tab, was, found, Instant::now()),
                    }
                });
                if !again.unwrap_or(false) {
                    return;
                }
                outlined = outlined.or(found);
                cx.background_executor().timer(agent::TICK).await;
            }
        })
        .detach();
    }

    fn later(&self, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after + Duration::from_millis(50)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn flash(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some((text.into(), Instant::now()));
        self.later(Duration::from_secs(4), cx);
        cx.notify();
    }

    /// Pastes into the agent that should get browser context: the workspace's focused agent pane, else its first.
    fn send_to_agent(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        let target = {
            let s = self.state.read(cx);
            // A page of a No project agent's isn't for one of the active project's.
            let own = s.workspaces.iter().find(|w| w.is_no_project() && Some(&w.id) == self.workspace.as_ref());
            let Some(ws) = own.or_else(|| s.active()) else { return };
            let agents: Vec<&crate::model::Pane> = ws.panes.iter().filter(|p| p.provider != "shell" && !p.archived).collect();
            agents.iter().find(|p| s.focused_pane_id.as_deref() == Some(&p.id)).or(agents.first()).map(|p| ((*p).id.clone(), (*p).provider.clone(), s.provider_name(&p.provider)))
        };
        let Some((id, provider, name)) = target else {
            return self.flash("Open an agent pane first", cx);
        };
        if let Some(session) = SESSIONS.get(&id) {
            session.paste(&text, &provider);
        }
        self.state.update(cx, |s, cx| {
            s.focus_pane(&id);
            cx.notify();
        });
        self.flash(format!("Added {what} to {name}'s message"), cx);
    }

    pub fn toggle_pick(&mut self, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        let start = !self.picking;
        if start {
            self.picking = true;
            self.wants_focus = true;
        } else {
            self.stop_picking();
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = tauri::async_runtime::spawn(async move {
                ops::pick(workspace, tab, start).await
            })
            .await;
            if let Ok(Err(err)) = result {
                let _ = this.update(cx, |this, cx| {
                    this.stop_picking();
                    this.flash(err, cx);
                });
            }
        })
        .detach();
    }

    fn stop_picking(&mut self) {
        self.picking = false;
        self.pick_box = None;
        self.pick_next = None;
    }

    /// Outlines the element under a page point while picking. Headless Chrome doesn't paint its
    /// inspect highlight into the screencast, so the panel draws it. One hit-test runs at a time;
    /// points that come in meanwhile collapse into the latest.
    fn pick_hover(&mut self, point: (f32, f32), cx: &mut Context<Self>) {
        self.pick_next = Some(point);
        if !self.pick_busy {
            self.next_pick_hover(cx);
        }
    }

    fn next_pick_hover(&mut self, cx: &mut Context<Self>) {
        let Some((x, y)) = self.pick_next.take().filter(|_| self.picking) else { return };
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        self.pick_busy = true;
        cx.spawn(async move |this, cx| {
            let target = tab.clone();
            let result = tauri::async_runtime::spawn(async move {
                ops::pick_hover(workspace, target, x as f64, y as f64).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.pick_busy = false;
                if this.picking {
                    this.pick_box = result.ok().and_then(Result::ok).flatten().map(|b| (tab, b));
                    cx.notify();
                }
                this.next_pick_hover(cx);
            });
        })
        .detach();
    }

    /// Turns HTTPS certificate checks off or back on for the workspace's browser.
    fn set_invalid_certs(&mut self, allow: bool, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone() else { return };
        self.cert_busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ws = workspace.clone();
            let result = tauri::async_runtime::spawn(async move {
                ops::allow_invalid_certificates(ws, allow).await.map_err(|e| e.to_string())
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.cert_busy = false;
                match result {
                    Ok(Ok(())) => {
                        if allow { this.invalid_certs.insert(workspace) } else { this.invalid_certs.remove(&workspace) };
                        this.cert_prompt = false;
                    }
                    Ok(Err(err)) => this.flash(err, cx),
                    Err(err) => this.flash(err.to_string(), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_console(&mut self, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        self.console.insert(tab.clone(), Vec::new());
        cx.notify();
        tauri::async_runtime::spawn(async move {
            let _ = ops::console_clear(workspace, tab).await;
        });
    }

    fn send_console(&mut self, cx: &mut Context<Self>) {
        let Some((_, tab)) = self.active().map(|(w, t)| (w.clone(), t.clone())) else { return };
        let entries: Vec<&ConsoleEntry> = self.console.get(&tab.id).map(|l| l.iter().filter(|e| e.level == "error" || e.level == "warning").collect()).unwrap_or_default();
        if entries.is_empty() {
            return self.flash("No console errors to send", cx);
        }
        let entries: Vec<&ConsoleEntry> = entries.into_iter().rev().take(20).rev().collect();
        let body = entries.iter().map(|e| format!("- [{}] {}{}", e.level, e.text, e.source.as_ref().map_or(String::new(), |s| format!(" ({s})")))).collect::<Vec<_>>().join("\n");
        let n = entries.len();
        let text = format!("Browser console errors on {}:\n{body}\n", if tab.url.is_empty() { "the page" } else { &tab.url });
        self.send_to_agent(text, &format!("{n} console error{}", if n == 1 { "" } else { "s" }), cx);
    }

    fn is_mobile(&self) -> bool {
        self.workspace.as_ref().is_some_and(|w| self.mobile.contains(w))
    }

    /// A page has a size this panel didn't give it, or (None) no more. This machine's browser says
    /// so apart for agents' and other machines' (`held`), another machine only what holds now.
    fn size_told(&mut self, tab: &str, size: Option<(u32, u32)>, held: bool, remote: bool) {
        if held || remote {
            let before = self.held.remove(tab);
            if let Some(size) = size.filter(|_| held) {
                self.held.insert(tab.to_string(), Held { size, room: before.and_then(|h| h.room), own: false });
            }
            // This machine's page changes between its own view and a stream.
            if !remote && native::active() && before.is_some() != self.held.contains_key(tab) {
                self.page_sizes.remove(tab);
                if self.attachment.as_ref().is_some_and(|a| a.tab == tab) {
                    self.detach();
                    self.latest = Arc::default();
                    self.clear_shown = true;
                }
            }
        }
        if !held || remote {
            match size.filter(|_| !held) {
                Some(size) => _ = self.sizes.insert(tab.to_string(), size),
                None => _ = self.sizes.remove(tab),
            }
        }
    }

    /// The user sizes the shown page here: another machine doesn't have its size any more. For one
    /// of this machine's, the browser says when that's so (`size_told`).
    fn take_size_back(&mut self) {
        let Some((ws, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        // One of its own it just changes.
        if self.held.get(&tab).is_none_or(|h| h.own) {
            return;
        }
        if ops::is_remote(&ws) {
            self.held.remove(&tab);
        } else {
            tauri::async_runtime::spawn(async move { _ = ops::take_size_back(ws, tab, None).await });
        }
    }

    /// The user drags the shown page to `size`.
    fn drag_page_to(&mut self, size: (u32, u32), density: f64) {
        let Some((ws, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        self.sizes.insert(tab.clone(), size);
        if !native::active() || ops::is_remote(&ws) {
            return self.take_size_back();
        }
        if let Some(held) = self.held.get_mut(&tab).filter(|h| !h.own) {
            held.own = true;
            let own = self.native_size(self.panel_bounds, density);
            tauri::async_runtime::spawn(async move { _ = ops::take_size_back(ws, tab, own).await });
        }
    }

    /// The page's own size (`own_size`) as its native view in `bounds` is to have it.
    fn native_size(&self, bounds: Bounds<Pixels>, density: f64) -> Option<browser::OwnSize> {
        let (width, height) = self.own_size()?;
        let shown = page_rect(bounds, Some((width, height))).size.width.as_f32();
        Some(browser::OwnSize { width, height, scale: (shown / width.max(1) as f32).into(), density, mobile: self.is_mobile() })
    }

    /// Whether this panel, with `room` for the page, may go on showing another machine's page at
    /// the size a third gave it: until its user resizes it, or comes back to the tab.
    fn keep_held(&mut self, tab: &str, attached: bool, room: Size<Pixels>) {
        let Some(held) = self.held.get_mut(tab) else { return };
        if !attached || held.room.is_some_and(|r| r != room) {
            self.held.remove(tab);
        } else {
            held.room = Some(room);
        }
    }

    /// The page's own size, if it has one: another machine's, a drag's or an agent's, else the
    /// phone's.
    fn own_size(&self) -> Option<(u32, u32)> {
        let (_, tab) = self.active()?;
        if let Some(held) = self.held.get(&tab.id).filter(|h| !h.own) {
            return Some(held.size);
        }
        self.sizes.get(&tab.id).copied().or_else(|| self.is_mobile().then_some(MOBILE))
    }

    fn set_device(&mut self, mobile: bool, cx: &mut Context<Self>) {
        self.take_size_back();
        if let Some((_, tab)) = self.active() {
            let id = tab.id.clone();
            self.sizes.remove(&id);
        }
        if let Some(w) = self.workspace.clone() {
            if mobile { self.mobile.insert(w); } else { self.mobile.remove(&w); }
        }
        cx.notify();
    }

    /// The shown page's site, which its zoom is saved under.
    fn zoom_origin(&self) -> Option<String> {
        self.active().and_then(|(_, t)| zoom::origin_key(&t.url))
    }

    /// The saved zoom of the shown page's site (100% for pages without one, like a blank tab).
    fn zoom(&self, cx: &App) -> f32 {
        self.zoom_origin().map_or(1.0, |o| zoom::stored(&self.state.read(cx).rest, &o))
    }

    /// Zooms the shown page's site and saves it in the settings, so every tab of that site and
    /// later sessions use it. A page with a size of its own (dragged, or an agent's) goes back to
    /// fitting the panel; the phone view keeps the phone's size and doesn't zoom.
    fn zoom_page(&mut self, action: zoom::ZoomAction, cx: &mut Context<Self>) {
        if self.is_mobile() {
            return;
        }
        let Some(origin) = self.zoom_origin() else { return };
        self.take_size_back();
        if let Some((_, tab)) = self.active() {
            let id = tab.id.clone();
            self.sizes.remove(&id);
        }
        let next = zoom::step(self.zoom(cx), action);
        self.state.update(cx, |s, cx| {
            zoom::store(&mut s.rest, &origin, next);
            cx.notify();
        });
        cx.notify();
    }

    fn fit_page(&mut self, cx: &mut Context<Self>) {
        self.take_size_back();
        if let Some((_, tab)) = self.active() {
            let id = tab.id.clone();
            self.sizes.remove(&id);
        }
        // The phone view with no size of its own goes back to the phone size, desktop fits the panel.
        cx.notify();
    }

    fn favicon(&mut self, tab: &Tab, dark: bool) -> Option<Arc<Image>> {
        if tab.favicon.is_empty() {
            return None;
        }
        let key = (tab.id.clone(), tab.favicon.len(), dark);
        self.favicons.entry(key).or_insert_with(|| favicon_image(&tab.favicon, dark)).clone()
    }

    /// The tab the panel shows, if one is open (what closing or picking acts on).
    pub fn current_tab_label(&self) -> Option<String> {
        self.active().map(|(_, t)| tab_label(t))
    }

    /// Waiting for the user to pick an element on the page.
    pub fn is_picking(&self) -> bool {
        self.picking
    }


    #[cfg(debug_assertions)]
    fn dev_input(&mut self, text: &str, cx: &mut Context<Self>) {
        for line in text.lines() {
            let mut words = line.splitn(2, ' ');
            match (words.next(), words.next()) {
                (Some("click"), Some(at)) => {
                    let xy: Vec<f64> = at.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                    let [x, y] = xy[..] else { continue };
                    for kind in ["mousePressed", "mouseReleased"] {
                        self.send("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": if kind == "mousePressed" { 1 } else { 0 }, "clickCount": 1}));
                    }
                }
                (Some("type"), Some(t)) => self.send("Input.insertText", json!({"text": t})),
                (Some("key"), Some(k)) => {
                    for kind in ["keyDown", "keyUp"] {
                        self.send("Input.dispatchKeyEvent", json!({"type": kind, "key": k, "code": k, "windowsVirtualKeyCode": if k == "Enter" { 13 } else { 0 }}));
                    }
                }
                (Some("go"), Some(url)) => self.navigate(url.to_string(), cx),
                _ => {}
            }
        }
    }

    /// Shows a paired machine's browser: its first open one, else it starts the one of `workspace`
    /// there.
    pub fn show_server(&mut self, peer: &str, workspace: Option<&str>, cx: &mut Context<Self>) -> bool {
        let mut ids: Vec<&String> = self.tabs.iter().filter(|(id, t)| !t.is_empty() && remote_peer(id) == Some(peer)).map(|(id, _)| id).collect();
        ids.sort();
        let id = match (ids.first(), workspace) {
            (Some(id), _) => id.to_string(),
            (None, Some(ws)) => {
                let id = winfer_core::connect_browser::remote_id(peer, ws);
                self.remote_names.entry(id.clone()).or_insert_with(|| crate::connect::peer_name(peer).unwrap_or_else(|| "Another machine".into()));
                // Listed without tabs (its browser isn't running) or failed before: start it now.
                if self.tabs.get(&id).is_some_and(|t| t.is_empty()) {
                    self.tabs.remove(&id);
                }
                self.failed.remove(&id);
                self.open_workspace(id.clone(), cx);
                id
            }
            (None, None) => return false,
        };
        self.shown_server = Some(peer.to_string());
        self.workspace = Some(id);
        cx.notify();
        true
    }

    /// This machine has no browser yet (a server's runs its own).
    fn blocked(&self, workspace: &str) -> bool {
        !ops::is_remote(workspace) && (self.needs_install || self.installing)
    }

    /// The paired machines the active workspace has tiles of.
    fn linked_peers(&self, cx: &App) -> HashSet<String> {
        let s = self.state.read(cx);
        s.active().map(|w| w.panes.iter().filter_map(|p| p.remote.as_ref().map(|r| r.peer.clone())).collect()).unwrap_or_default()
    }

    fn active(&self) -> Option<(&String, &Tab)> {
        let workspace = self.workspace.as_ref()?;
        let id = self.active_tab.get(workspace)?;
        Some((workspace, self.tabs.get(workspace)?.iter().find(|t| t.id == *id)?))
    }

    fn open_workspace(&mut self, workspace: String, cx: &mut Context<Self>) {
        if self.opening.contains(&workspace) || self.tabs.contains_key(&workspace) || self.failed.contains(&workspace) || self.server_needs.contains(&workspace) {
            return;
        }
        self.opening.insert(workspace.clone());
        cx.spawn(async move |this, cx| {
            let target = workspace.clone();
            let opened = tauri::async_runtime::spawn(async move {
                ops::open(target).await
            })
            .await;
            if std::env::var_os("WINFER_CONNECT_TRACE").is_some() {
                eprintln!("[browser panel] open {workspace}: {opened:?}");
            }
            let _ = this.update(cx, |this, cx| {
                this.opening.remove(&workspace);
                match opened {
                    Ok(Ok(Some(tabs))) => {
                        this.message = None;
                        if !ops::is_remote(&workspace) {
                            this.needs_install = false;
                        }
                        this.failed.remove(&workspace);
                        this.set_tabs(workspace, serde_json::from_value(tabs).unwrap_or_default(), cx);
                    }
                    Ok(Ok(None)) if ops::is_remote(&workspace) => {
                        this.server_needs.insert(workspace.clone());
                        // Development aid: download it there without clicking.
                        if cfg!(debug_assertions) && std::env::var_os("WINFER_NATIVE_INSTALL_BROWSER").is_some() {
                            this.install_on_server(workspace, cx);
                        }
                    }
                    Ok(Ok(None)) => {
                        this.needs_install = true;
                        // Development aid: download the browser without clicking.
                        if cfg!(debug_assertions) && std::env::var_os("WINFER_NATIVE_INSTALL_BROWSER").is_some() && !this.installing {
                            this.install(cx);
                        }
                    }
                    Ok(Err(err)) => {
                        this.failed.insert(workspace);
                        this.message = Some(err.into());
                    }
                    Err(err) => {
                        this.failed.insert(workspace);
                        this.message = Some(err.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspace.clone().filter(|w| self.server_needs.contains(w)) {
            return self.install_on_server(ws, cx);
        }
        self.installing = true;
        self.message = Some("Downloading the browser (about 100 MB)…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = tauri::async_runtime::spawn(async { browser::browser_install(backend::app().clone()).await.map(|_| ()).map_err(|e| e.to_string()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.installing = false;
                match result {
                    Ok(Ok(())) => {
                        this.needs_install = false;
                        this.message = None;
                    }
                    Ok(Err(err)) => this.message = Some(err.into()),
                    Err(err) => this.message = Some(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads Chromium on a server, then starts its browser.
    fn install_on_server(&mut self, ws: String, cx: &mut Context<Self>) {
        if !self.server_installing.insert(ws.clone()) {
            return;
        }
        let name = self.remote_names.get(&ws).cloned().unwrap_or_else(|| "that machine".into());
        self.message = Some(format!("Downloading the browser on {name} (about 100 MB)…").into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let target = ws.clone();
            let result = tauri::async_runtime::spawn(ops::install_on_server(target)).await;
            if std::env::var_os("WINFER_CONNECT_TRACE").is_some() {
                eprintln!("[browser panel] install on {ws}: {result:?}");
            }
            let _ = this.update(cx, |this, cx| {
                this.server_installing.remove(&ws);
                match result {
                    Ok(Ok(())) => {
                        this.server_needs.remove(&ws);
                        this.message = None;
                        // Started now, so the panel stays on it.
                        this.open_workspace(ws.clone(), cx);
                    }
                    Ok(Err(err)) => this.message = Some(err.into()),
                    Err(err) => this.message = Some(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shown or hidden with the side panel (or undocked window): pauses the screencast and
    /// releases the GPU atlas image when hidden so an off-screen tab doesn't decode frames or
    /// hold a large GPU texture.
    pub fn set_visible(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible && !self.undocked && !super::capture::wanted(super::capture::Source::Browser) {
            self.detach();
            self.latest = Arc::default();
            if let Some(old) = self.shown.take() {
                cx.drop_image(old, Some(window));
            }
            self.clear_shown = false;
        } else if visible {
            cx.notify();
        }
    }

    fn detach(&mut self) {
        self.pending_resize = None;
        if let Some(a) = self.attachment.take() {
            tauri::async_runtime::spawn(async move {
                let _ = ops::detach(a.workspace, a.id).await;
            });
        }
    }

    fn flush_resize(&mut self, cx: &mut Context<Self>) {
        if self.resize_busy {
            return;
        }
        let Some((ws, tab, size)) = self.pending_resize.take() else { return };
        if let PageSize::Native(own) = &size {
            self.page_sizes.insert(tab.clone(), *own);
        }
        self.resize_busy = true;
        // Another machine's page lays out again at each, and its panel follows.
        let rest = ops::is_remote(&ws).then_some(REMOTE_RESIZE_EVERY);
        cx.spawn(async move |this, cx| {
            let began = Instant::now();
            let _ = tauri::async_runtime::spawn(async move {
                let _ = match size {
                    PageSize::Stream(viewport) => ops::resize(ws, tab, viewport).await,
                    PageSize::Native(own) => ops::size_page(ws, tab, own).await,
                };
            })
            .await;
            if let Some(rest) = rest.and_then(|r| r.checked_sub(began.elapsed())) {
                cx.background_executor().timer(rest).await;
            }
            let _ = this.update(cx, |this, cx| {
                this.resize_busy = false;
                this.flush_resize(cx);
            });
        })
        .detach();
    }

    fn attach(&mut self, workspace: String, tab: String, width: u32, height: u32, scale: f64, mobile: bool, cx: &mut Context<Self>) {
        self.detach();
        self.clicks.reset();
        self.cursor_probe.reset();
        // The previous tab's last frame mustn't show on this one: drop it and give the new
        // screencast its own slot, so a late frame of the old one can't land here.
        self.latest = Arc::default();
        self.clear_shown = true;
        cx.notify();
        self.attach_count += 1;
        let attach_id = format!("native-{}-{:08x}", self.attach_count, rand::random::<u32>());
        let settings = self.state.read(cx).browser_settings();
        let quality = if ops::is_remote(&workspace) { settings.remote_quality } else { Some(settings.quality) };
        let max_fps = settings.max_fps;
        let shared = Arc::new((Mutex::new(DecoderQueue::default()), parking_lot::Condvar::new()));
        spawn_decoder(shared.clone(), self.latest.clone(), self.frames.clone(), workspace.clone(), attach_id.clone());
        self.attachment = Some(Attachment {
            workspace: workspace.clone(),
            tab: tab.clone(),
            id: attach_id.clone(),
            width,
            height,
            scale,
            mobile,
            quality,
            max_fps,
            _decoder: DecoderHandle { shared: shared.clone() },
        });
        let (for_workspace, for_attach) = (workspace.clone(), attach_id.clone());
        let on_frame: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |bytes| {
            let (wake, ack_now) = shared.0.lock().push(bytes);
            if wake {
                shared.1.notify_one();
            }
            if ack_now {
                ops::frame_done_sync(&for_workspace, &for_attach);
            }
        });
        let viewport = json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": mobile, "keep": self.is_native() });
        cx.spawn(async move |this, cx| {
            let attached = tauri::async_runtime::spawn(async move {
                ops::attach(workspace, tab, viewport, attach_id, quality, max_fps, on_frame).await
            })
            .await;
            let failure = match attached {
                Ok(Ok(())) => None,
                Ok(Err(err)) => Some(err),
                Err(err) => Some(err.to_string()),
            };
            if let Some(err) = failure {
                let _ = this.update(cx, |this, cx| {
                    this.message = Some(err.into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Keeps the screencast on the tab and at the size that's showing.
    fn sync(&mut self, bounds: Bounds<Pixels>, scale: f64, cx: &mut Context<Self>) {
        if let Some((ws, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone()))
            && ops::is_remote(&ws)
        {
            let attached = self.attachment.as_ref().is_some_and(|a| a.workspace == ws && a.tab == tab);
            self.keep_held(&tab, attached, bounds.size);
        }
        let own = self.own_size();
        let mobile = self.is_mobile();
        let settings = self.state.read(cx).browser_settings();
        self.panel_bounds = bounds;
        self.bounds = page_rect(bounds, own);
        let density = scale;
        let (width, height) = own.unwrap_or(((bounds.size.width / px(1.0)).round() as u32, (bounds.size.height / px(1.0)).round() as u32));
        let scale = settings.effective_scale(scale, mobile);
        let (width, height, scale) = if own.is_none() { zoom::zoomed(width, height, scale, self.zoom(cx)) } else { (width, height, scale) };
        if width < 2 || height < 2 {
            return;
        }
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else {
            self.detach();
            return;
        };
        // Held at this panel's own size, which it goes on giving the page as its native view's.
        let held_own = self.held.get(&tab).is_some_and(|h| h.own);
        if held_own {
            self.give_native_size(workspace.clone(), &tab, self.native_size(bounds, density), cx);
        }
        let desired_quality = if ops::is_remote(&workspace) { settings.remote_quality } else { Some(settings.quality) };
        let desired_fps = settings.max_fps;
        match &self.attachment {
            Some(a) if a.workspace == workspace && a.tab == tab => {
                let resize_needed = a.width != width || a.height != height || a.scale != scale || a.mobile != mobile;
                let stream_needed = a.quality != desired_quality || a.max_fps != desired_fps;
                let attach_id = a.id.clone();
                if resize_needed {
                    if let Some(a) = self.attachment.as_mut() {
                        (a.width, a.height, a.scale, a.mobile) = (width, height, scale, mobile);
                    }
                    // One shown natively has its size.
                    if !self.is_native() && !held_own {
                        let viewport = json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": mobile });
                        self.pending_resize = Some((workspace.clone(), tab.clone(), PageSize::Stream(viewport)));
                        self.flush_resize(cx);
                    }
                }
                if stream_needed {
                    if let Some(a) = self.attachment.as_mut() {
                        a.quality = desired_quality;
                        a.max_fps = desired_fps;
                    }
                    let ws = workspace.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = ops::update_stream(ws, attach_id, desired_quality, desired_fps).await;
                    });
                }
            }
            _ => self.attach(workspace, tab, width, height, scale, mobile, cx),
        }
    }

    /// Gives a page of this machine's the size `own`, or its view's, unless it was last.
    fn give_native_size(&mut self, ws: String, tab: &str, own: Option<browser::OwnSize>, cx: &mut Context<Self>) {
        let pending = self.pending_resize.as_ref().and_then(|(_, t, size)| match size {
            PageSize::Native(own) if t == tab => Some(own),
            _ => None,
        });
        if pending.or_else(|| self.page_sizes.get(tab)) != Some(&own) {
            self.pending_resize = Some((ws, tab.to_string(), PageSize::Native(own)));
            self.flush_resize(cx);
        }
    }

    /// Whether the shown page is a native view: this machine's, where the engine runs, unless
    /// another machine or an agent has its size, or an agent uses it scaled. It's streamed then: scaled natively it would be drawn into a
    /// corner of its view, for pictures of it too, and take agents' clicks at the wrong places.
    fn is_native(&self) -> bool {
        native::active() && self.workspace.as_ref().is_some_and(|w| !ops::is_remote(w)) && !self.active().is_some_and(|(_, t)| self.held.contains_key(&t.id))
    }

    /// Whether the page's own view gets the mouse: GPUI only hears of it.
    fn page_has_mouse(&self) -> bool {
        self.is_native() && !self.picking
    }

    /// Has the window show the page's own view in the panel's place, sized and zoomed as it should
    /// be. While the panel lays out.
    fn show_native(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        if super::capture::wanted(super::capture::Source::Browser) {
            // A plugin records it: it gets a stream, as if the panel showed one.
            self.sync(bounds, scale.into(), cx);
        } else if self.attachment.is_some() {
            self.detach();
        }
        let own = self.own_size();
        self.panel_bounds = bounds;
        let page = hole::snap(page_rect(bounds, own), scale);
        #[cfg(windows)]
        if self.bounds != page {
            self.redraw_overlay(cx);
        }
        self.bounds = page;
        let (w, h) = (self.bounds.size.width.as_f32(), self.bounds.size.height.as_f32());
        let Some((ws, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        if w < 2.0 || h < 2.0 {
            return;
        }
        let zoom = (own.is_none().then(|| self.zoom_origin()).flatten(), if own.is_none() { self.zoom(cx) } else { 1.0 });
        self.page_size = own.map_or((w / zoom.1, h / zoom.1), |(w, h)| (w as f32, h as f32));
        if self.page_zooms.get(&tab) != Some(&zoom) {
            native::set_zoom(&tab, zoom.1);
            self.page_zooms.insert(tab.clone(), zoom);
        }
        let own_size = self.native_size(bounds, scale.into()).map(|o| browser::OwnSize { scale: (w / o.width.max(1) as f32).into(), ..o });
        self.give_native_size(ws, &tab, own_size, cx);
        let radius = if !self.undocked && own.is_none() { theme::R_LG } else { px(0.0) };
        // A page dialog is drawn by winfer over the page: the view leaves the window
        // until it is answered, as nothing can paint over a native view.
        if self.active_dialog().is_none() {
            hole::cut(window, Hole { target: tab, bounds: self.bounds, radius });
        }
    }

    /// An editing command for the page.
    fn edit_page(&self, command: native::Edit) {
        if let Some((_, tab)) = self.active() {
            native::edit(&tab.id, command);
        }
    }

    /// The shown page's size in its own pixels.
    fn page_css_size(&self) -> Option<(f32, f32)> {
        if self.is_native() {
            return Some(self.page_size).filter(|(w, h)| *w > 0.0 && *h > 0.0);
        }
        self.attachment.as_ref().map(|a| (a.width.max(1) as f32, a.height.max(1) as f32))
    }

    fn send(&self, method: &str, params: Value) {
        if let Some((workspace, tab)) = self.active() {
            let _ = self.input.try_send((workspace.clone(), tab.id.clone(), method.to_string(), params));
        }
    }

    fn page_point(&self, position: Point<Pixels>) -> (f32, f32) {
        let relative = position - self.bounds.origin;
        let (x, y) = (relative.x / px(1.0), relative.y / px(1.0));
        match self.page_css_size() {
            Some((w, h)) if self.bounds.size.width > px(0.0) => (
                x / (self.bounds.size.width / px(1.0)) * w,
                y / (self.bounds.size.height / px(1.0)) * h,
            ),
            _ => (x, y),
        }
    }

    fn mouse_params(&self, kind: &str, position: Point<Pixels>, button: &str, clicks: u32, modifiers: &Modifiers) -> Value {
        let (x, y) = self.page_point(position);
        json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": self.buttons, "clickCount": clicks, "modifiers": cdp_modifiers(modifiers) })
    }

    fn mouse(&mut self, kind: &str, position: Point<Pixels>, button: &str, clicks: u32, modifiers: &Modifiers) {
        let params = self.mouse_params(kind, position, button, clicks, modifiers);
        self.send("Input.dispatchMouseEvent", params);
    }

    /// Cheap, throttled 1-in-flight cursor shape query for hover moves.
    fn probe_cursor(&mut self, pos: (f32, f32), cx: &mut Context<Self>) {
        if self.buttons != 0 || self.picking || self.select_menu.is_some() || self.context_menu.is_some() {
            return;
        }
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        let remote = ops::is_remote(&workspace);
        if let Some(peer) = remote_peer(&workspace)
            && self.cursor_probe.is_peer_unsupported(peer)
        {
            return;
        }
        let Some((x, y)) = self.cursor_probe.on_move(pos, Instant::now(), remote) else { return };
        self.dispatch_cursor_probe(workspace, tab, x, y, cx);
    }

    fn dispatch_cursor_probe(&mut self, workspace: String, tab: String, x: f32, y: f32, cx: &mut Context<Self>) {
        let remote = ops::is_remote(&workspace);
        cx.spawn(async move |this, cx| {
            let (w, t) = (workspace.clone(), tab.clone());
            let result = tauri::async_runtime::spawn(async move {
                ops::cursor_at(w, t, x as f64, y as f64).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(css)) => {
                        if this.active().is_some_and(|(w, t)| *w == workspace && t.id == tab)
                            && this.cursor_probe.set_css(&css)
                        {
                            cx.notify();
                        }
                    }
                    Ok(Err(err)) if err.contains("can't cursorAt") => {
                        if let Some(peer) = remote_peer(&workspace) {
                            this.cursor_probe.mark_peer_unsupported(peer.to_string());
                        }
                    }
                    _ => {}
                }
                if let Some((nx, ny)) = this.cursor_probe.on_finish(Instant::now(), remote)
                    && let Some((w, t)) = this.active().map(|(w, t)| (w.clone(), t.id.clone()))
                {
                    this.dispatch_cursor_probe(w, t, nx, ny, cx);
                }
            });
        })
        .detach();
    }

    /// A left press on the page: dispatches `mousePressed` immediately for zero click latency,
    /// and probes in parallel for a `<select>` (headless Chromium's native option popup isn't in
    /// the screencast, so the panel draws its own option list when one is hit).
    fn press_left(&mut self, position: Point<Pixels>, clicks: u32, modifiers: &Modifiers, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        let (x, y) = self.page_point(position);
        self.swallowed = false;
        self.press_seq = self.press_seq.wrapping_add(1);
        let seq = self.press_seq;
        // Dispatch immediately — never block clicks waiting on a JS hit-test round trip.
        self.mouse("mousePressed", position, "left", clicks, modifiers);
        if clicks != 1 || modifiers.shift || self.picking {
            return;
        }
        let release_modifiers = cdp_modifiers(modifiers);
        cx.spawn(async move |this, cx| {
            let (w, t) = (workspace.clone(), tab.clone());
            let probe = tauri::async_runtime::spawn(async move {
                ops::select_probe(w, t, x as f64, y as f64).await
            })
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .and_then(|v| serde_json::from_value::<SelectProbe>(v).ok());
            let _ = this.update(cx, |this, cx| {
                let still_here = this.active().is_some_and(|(w, t)| *w == workspace && t.id == tab);
                match decide_select_probe(probe.is_some(), this.press_seq == seq, still_here, this.buttons & 1 != 0) {
                    SelectProbeAction::Ignore => {}
                    SelectProbeAction::Open { release_button } => {
                        let Some(probe) = probe else { return };
                        if release_button {
                            // `mousePressed` already reached the page: balance it once now and
                            // swallow the user's physical release so Chrome isn't stuck dragging.
                            this.buttons &= !1;
                            this.swallowed = true;
                            let release = json!({
                                "type": "mouseReleased",
                                "x": x,
                                "y": y,
                                "button": "left",
                                "buttons": this.buttons,
                                "clickCount": 1,
                                "modifiers": release_modifiers
                            });
                            let _ = this.input.try_send((workspace.clone(), tab.clone(), "Input.dispatchMouseEvent".into(), release));
                        }
                        this.menu_keys.clear();
                        let active = probe.options.iter().find(|o| o.index == probe.selected && !o.disabled && !o.group).or_else(|| probe.options.iter().find(|o| !o.disabled && !o.group)).map_or(-1, |o| o.index);
                        this.select_menu = Some(SelectMenu { workspace, tab, probe, active });
                        this.menu_scroll.set_offset(point(px(0.0), px(0.0)));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Closes the option list, applying the picked option (`None`: dismissed).
    fn close_select(&mut self, index: Option<i64>, cx: &mut Context<Self>) {
        self.press_seq = self.press_seq.wrapping_add(1);
        let Some(menu) = self.select_menu.take() else { return };
        tauri::async_runtime::spawn(async move {
            let _ = ops::select_pick(menu.workspace, menu.tab, index).await;
        });
        cx.notify();
    }

    /// A key while the option list is open: the list takes all of them.
    fn menu_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(menu) = self.select_menu.as_mut() else { return };
        self.menu_keys.insert(key.to_string());
        let enabled: Vec<i64> = menu.probe.options.iter().filter(|o| !o.disabled && !o.group).map(|o| o.index).collect();
        let at = enabled.iter().position(|i| *i == menu.active);
        let go = |to: isize| enabled.get(to.clamp(0, enabled.len() as isize - 1) as usize).copied();
        let next = match key {
            "down" => go(at.map_or(0, |a| a as isize + 1)),
            "up" => go(at.map_or(enabled.len() as isize - 1, |a| a as isize - 1)),
            "home" => go(0),
            "end" => go(enabled.len() as isize - 1),
            "enter" | "space" => {
                let active = menu.active;
                return self.close_select((active >= 0).then_some(active), cx);
            }
            "escape" | "tab" => return self.close_select(None, cx),
            _ => return,
        };
        if let Some(next) = next {
            menu.active = next;
            if let Some(ix) = menu.probe.options.iter().position(|o| o.index == next && !o.group) {
                self.menu_scroll.scroll_to_item(ix);
            }
            cx.notify();
        }
    }

    fn key(&self, down: bool, stroke: &Keystroke) {
        self.send("Input.dispatchKeyEvent", dispatch_key_params(down, stroke, MAC));
    }

    /// True when the browser page (or its own UI inputs) currently has keyboard focus.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window)
            || self.address.read(cx).focus_handle(cx).is_focused(window)
            || self.find_focused(window, cx)
            || self.active_dialog().and_then(|d| d.prompt_input.as_ref()).is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window))
    }

    fn send_edit_command(&self, key: &str, command: &'static str, modifiers: &Modifiers, cx: &mut Context<Self>) {
        let remote = self.active().is_some_and(|(w, _)| ops::is_remote(w));
        let params = edit_command_params(key, command, modifiers, MAC, remote);
        if command == "cut" {
            self.cut_selection(params, cx);
        } else {
            self.send("Input.dispatchKeyEvent", params);
        }
    }

    fn handle_nav_action(&mut self, action: NavAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            NavAction::Back => self.history(-1),
            NavAction::Forward => self.history(1),
            NavAction::Reload => self.reload(false, cx),
            NavAction::HardReload => self.reload(true, cx),
            NavAction::Stop => self.stop_loading(),
            NavAction::FocusAddress => self.focus_address(window, cx),
            NavAction::Bookmark => self.toggle_bookmark(cx),
        }
    }

    fn handle_tab_action(&mut self, action: TabAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            TabAction::NewTab => {
                self.new_tab(cx);
                self.focus_address(window, cx);
            }
            TabAction::CloseTab => self.close_current(),
            TabAction::ReopenTab => self.reopen_closed_tab(cx),
            TabAction::NextTab => self.switch_tab_relative(1, cx),
            TabAction::PrevTab => self.switch_tab_relative(-1, cx),
            TabAction::SwitchTo(index) => self.switch_tab_index(index, cx),
            TabAction::SwitchLast => self.switch_tab_last(cx),
        }
    }

    fn switch_tab_relative(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.clone() else { return };
        let Some(tabs) = self.tabs.get(&ws).filter(|t| t.len() > 1) else { return };
        let cur = self
            .active_tab
            .get(&ws)
            .and_then(|id| tabs.iter().position(|t| t.id == *id))
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(tabs.len() as isize) as usize;
        self.active_tab.insert(ws, tabs[next].id.clone());
        cx.notify();
    }

    fn switch_tab_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.clone() else { return };
        let Some(tab) = self.tabs.get(&ws).and_then(|t| t.get(index)) else { return };
        self.active_tab.insert(ws, tab.id.clone());
        cx.notify();
    }

    fn switch_tab_last(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.clone() else { return };
        let Some(tab) = self.tabs.get(&ws).and_then(|t| t.last()) else { return };
        self.active_tab.insert(ws, tab.id.clone());
        cx.notify();
    }

    fn reopen_closed_tab(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.clone() else { return };
        let Some(url) = self.closed_tabs.get_mut(&ws).and_then(Vec::pop) else { return };
        self.open_url_in_new_tab(ws, url, true, cx);
    }

    /// Probes for a link under `position` on middle-click or Cmd/Ctrl+left-click. Opens openable
    /// links in a new tab (focused when Shift is held, otherwise background); if no link is there,
    /// forwards the click to Chromium so web apps' own middle/modifier-click handlers still work.
    fn link_click_or_forward(&mut self, position: Point<Pixels>, button: &'static str, modifiers: Modifiers, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        let (x, y) = self.page_point(position);
        let focus_new = modifiers.shift;
        let mods = cdp_modifiers(&modifiers);
        let input = self.input.clone();
        let bit = if button == "middle" { 4u32 } else { 1u32 };
        cx.spawn(async move |this, cx| {
            let (w, t) = (workspace.clone(), tab.clone());
            let link = tauri::async_runtime::spawn(async move {
                ops::context_at(w, t, x as f64, y as f64).await
            })
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|v| v["linkUrl"].as_str().map(str::to_string))
            .unwrap_or_default();
            if context_menu::is_openable_link(&link) {
                let _ = this.update(cx, |this, cx| {
                    this.open_url_in_new_tab(workspace, link, focus_new, cx);
                });
            } else {
                // Not a link: forward press+release to the page.
                let press = json!({ "type": "mousePressed", "x": x, "y": y, "button": button, "buttons": bit, "clickCount": 1, "modifiers": mods });
                let release = json!({ "type": "mouseReleased", "x": x, "y": y, "button": button, "buttons": 0, "clickCount": 1, "modifiers": mods });
                let _ = input.try_send((workspace.clone(), tab.clone(), "Input.dispatchMouseEvent".into(), press));
                let _ = input.try_send((workspace, tab, "Input.dispatchMouseEvent".into(), release));
            }
        })
        .detach();
    }

    /// Opens the native picker for a page's file input; only what the user picks is sent.
    fn choose_files(&mut self, ws: String, tab: String, node: i64, multiple: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.choosing_files, true) {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple, prompt: Some("Upload".into()) });
        cx.spawn(async move |this, cx| {
            let picked = paths.await.ok().and_then(Result::ok).flatten().filter(|p| !p.is_empty());
            let sent = match picked {
                Some(files) => {
                    let (w, t) = (ws.clone(), tab);
                    tauri::async_runtime::spawn(async move { ops::set_files(w, t, node, files).await }).await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()))
                }
                None => Ok(()),
            };
            let _ = this.update(cx, |this, cx| {
                this.choosing_files = false;
                if let Err(err) = sent {
                    this.flash(format!("Upload failed: {err}"), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn active_dialog(&self) -> Option<&JsDialogState> {
        let (ws, tab) = self.active()?;
        self.dialogs.get(&(ws.clone(), tab.id.clone()))
    }

    /// Answers the shown tab's dialog.
    fn answer_dialog(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        let Some(dialog) = self.dialogs.remove(&key) else { return };
        let text = dialog.prompt_input.filter(|_| accept).map(|i| i.read(cx).value().to_string());
        tauri::async_runtime::spawn(async move {
            let _ = ops::handle_dialog(key.0, key.1, accept, text).await;
        });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn render_dialog(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let key = self.active().map(|(w, t)| (w.clone(), t.id.clone()))?;
        let panel_focused = self.focus.is_focused(window);
        let dialog = self.dialogs.get_mut(&key)?;
        if dialog.dialog_type == "prompt" && dialog.prompt_input.is_none() {
            let value = dialog.default_prompt.clone();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
            // Only take the keyboard if the page had it.
            if panel_focused {
                input.update(cx, |i, cx| i.focus(window, cx));
            }
            dialog.prompt_input = Some(input);
        }
        Some(dialogs::render_js_dialog(dialog, c, cx, Self::answer_dialog))
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The page can't take input while its dialog is open.
        if let Some(escape) = self.active_dialog().map(JsDialogState::escape_accepts) {
            if self.focus.is_focused(window) {
                match event.keystroke.key.as_str() {
                    "enter" => self.answer_dialog(true, window, cx),
                    "escape" => self.answer_dialog(escape, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }
            return;
        }
        if self.select_menu.is_some() {
            self.menu_key(&event.keystroke.key, cx);
            cx.stop_propagation();
            return;
        }
        if (self.more_open || self.tab_menu.is_some() || self.downloads_open()) && event.keystroke.key == "escape" {
            self.close_menus();
            self.menu_keys.insert("escape".into());
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if let Some(menu) = &mut self.context_menu {
            let key = event.keystroke.key.as_str();
            let mut handled = true;
            match key {
                "escape" => self.context_menu = None,
                "down" => menu.step(1),
                "up" => menu.step(-1),
                "enter" | "space" => match menu.active_action() {
                    Some(action) => self.run_context_action(action, cx),
                    None => self.context_menu = None,
                },
                _ => handled = false,
            }
            if handled {
                self.menu_keys.insert(key.to_string());
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }
        let m = event.keystroke.modifiers;
        if self.picking && event.keystroke.key == "escape" {
            self.toggle_pick(cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" && !m.platform && !m.control && !m.alt && self.active().is_some_and(|(_, t)| t.loading) {
            self.stop_loading();
            cx.stop_propagation();
            return;
        }
        if let Some(action) = tab_shortcut(&event.keystroke.key, &m, MAC) {
            self.handle_tab_action(action, window, cx);
            cx.stop_propagation();
            return;
        }
        if find::is_find_shortcut(&event.keystroke.key, &m, MAC) {
            self.open_find(window, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" && self.find.is_some() && self.focus.is_focused(window) {
            self.close_find(window, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(action) = zoom::zoom_shortcut(&event.keystroke.key, &m, MAC) {
            self.zoom_page(action, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(action) = nav_shortcut(&event.keystroke.key, &m, MAC) {
            self.handle_nav_action(action, window, cx);
            cx.stop_propagation();
            return;
        }
        if self.is_native() {
            if MAC && event.keystroke.key == "i" && m.platform && m.alt
                && let Some((_, tab)) = self.active()
            {
                native::show_dev_tools(&tab.id, None);
                cx.stop_propagation();
            }
            // Everything else is the page's, from its own view.
            return;
        }
        if let Some(shortcut) = edit_shortcut(&event.keystroke.key, &m, MAC) {
            match shortcut {
                Shortcut::Copy => self.copy_selection(cx),
                Shortcut::Paste => self.paste(cx),
                Shortcut::Edit(command) => self.send_edit_command(&event.keystroke.key, command, &m, cx),
            }
            cx.stop_propagation();
            return;
        }
        // The Windows/Super key's combinations are the system's.
        if m.platform {
            return;
        }
        if self.ime_key_down(event, cx) {
            return;
        }
        self.key(true, &event.keystroke);
        cx.stop_propagation();
    }

    /// Pastes the clipboard's text (firing a real `ClipboardEvent('paste')` so page paste handlers
    /// see it), else its image (a screenshot, "Copy image") as a paste of that file into the page.
    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        if let Some(text) = item.text() {
            tauri::async_runtime::spawn(async move {
                let _ = ops::paste_text(workspace, tab, text).await;
            });
            return;
        }
        let Some((mime, bytes)) = item.entries().iter().find_map(|e| match e {
            ClipboardEntry::Image(image) => clipboard_image(image),
            _ => None,
        }) else {
            return;
        };
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        tauri::async_runtime::spawn(async move {
            let _ = ops::paste_image(workspace, tab, data, mime.into()).await;
        });
    }

    /// Opens the full browser context menu for the point under a right click.
    fn open_context_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        let (x, y) = self.page_point(position);
        cx.spawn(async move |this, cx| {
            let (w, t) = (workspace.clone(), tab.clone());
            let probe = tauri::async_runtime::spawn(async move {
                ops::context_at(w, t, x as f64, y as f64).await
            })
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|v| serde_json::from_value::<ContextProbe>(v).ok())
            .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if this.active().is_some_and(|(w, t)| *w == workspace && t.id == tab) {
                    this.context_menu = Some(ContextMenu { workspace, tab, at: position, page: (x, y), info: probe, active: None, scroll: ScrollHandle::new() });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Runs an item picked from the browser context menu.
    fn run_context_action(&mut self, action: ContextAction, cx: &mut Context<Self>) {
        self.swallowed = true;
        let Some(menu) = self.context_menu.take() else { return };
        self.act(action, menu, cx);
    }

    fn act(&mut self, action: ContextAction, menu: ContextMenu, cx: &mut Context<Self>) {
        match action {
            ContextAction::Back => self.history(-1),
            ContextAction::Forward => self.history(1),
            ContextAction::Reload => self.history(0),
            ContextAction::OpenLinkNewTab => {
                if context_menu::is_openable_link(&menu.info.link_url) {
                    self.open_url_in_new_tab(menu.workspace, menu.info.link_url, true, cx);
                }
            }
            ContextAction::CopyLink => {
                if !menu.info.link_url.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(menu.info.link_url));
                }
            }
            ContextAction::CopyImage => self.copy_image(menu.workspace, menu.tab, menu.page, cx),
            ContextAction::CopyImageAddress => {
                if !menu.info.image_src.is_empty() && !menu.info.image_src.starts_with("data:") {
                    cx.write_to_clipboard(ClipboardItem::new_string(menu.info.image_src));
                }
            }
            ContextAction::SaveImage => self.save_image(menu.workspace, menu.tab, menu.page, menu.info.image_src, cx),
            ContextAction::Cut => {
                let m = if MAC { Modifiers { platform: true, ..Default::default() } } else { Modifiers { control: true, ..Default::default() } };
                self.send_edit_command("x", "cut", &m, cx);
            }
            ContextAction::Copy if self.is_native() => self.edit_page(native::Edit::Copy),
            ContextAction::SelectAll if self.is_native() => self.edit_page(native::Edit::SelectAll),
            ContextAction::Inspect => {}
            ContextAction::Copy => self.copy_selection(cx),
            ContextAction::Paste => self.paste(cx),
            ContextAction::SelectAll => {
                let m = if MAC { Modifiers { platform: true, ..Default::default() } } else { Modifiers { control: true, ..Default::default() } };
                self.send_edit_command("a", "selectAll", &m, cx);
            }
        }
        cx.notify();
    }

    /// Opens `url` in a new tab of `workspace`, optionally focusing it.
    fn open_url_in_new_tab(&mut self, workspace: String, url: String, focus_tab: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let ws = workspace.clone();
            let id = tauri::async_runtime::spawn(async move {
                ops::new_tab(ws, url).await
            })
            .await
            .ok()
            .and_then(Result::ok);
            if focus_tab
                && let Some(id) = id
            {
                let _ = this.update(cx, |this, cx| {
                    this.workspace = Some(workspace.clone());
                    this.active_tab.insert(workspace, id);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Puts the image at `page` onto the host clipboard.
    fn copy_image(&self, workspace: String, tab: String, page: (f32, f32), cx: &mut Context<Self>) {
        cx.spawn(async move |_, cx| {
            let found = tauri::async_runtime::spawn(async move {
                ops::image_at(workspace, tab, page.0 as f64, page.1 as f64, true).await
            })
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
            let bytes = found.and_then(|f| base64::engine::general_purpose::STANDARD.decode(f["data"].as_str()?).ok());
            if let Some(bytes) = bytes {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, bytes))));
            }
        })
        .detach();
    }

    /// Saves the image at `page` into the user's Downloads folder with a strictly sanitized
    /// filename (never writing outside Downloads and never auto-opening/executing).
    fn save_image(&self, workspace: String, tab: String, page: (f32, f32), src: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let saved = tauri::async_runtime::spawn(async move {
                let found = ops::image_at(workspace, tab, page.0 as f64, page.1 as f64, true)
                    .await?
                    .ok_or_else(|| "No image found at that position.".to_string())?;
                let data = found["data"]
                    .as_str()
                    .ok_or_else(|| "Couldn't read image bytes.".to_string())?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| e.to_string())?;
                let dir = browser::context::downloads_dir()?;
                let raw_name = if src.is_empty() || src.starts_with("data:") {
                    "image.png".to_string()
                } else {
                    let base = browser::context::sanitize_filename(&src, "image", Some("png"));
                    // `browser_image_at` always encodes PNG bytes, so ensure a `.png` extension.
                    let stem = std::path::Path::new(&base)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("image");
                    format!("{stem}.png")
                };
                let dest = browser::context::unique_path_in_dir(&dir, &raw_name)?;
                std::fs::write(&dest, &bytes).map_err(|e| format!("Couldn't save image: {e}"))?;
                Ok::<String, String>(
                    dest.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("image.png")
                        .to_string(),
                )
            })
            .await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(Ok(name)) => this.flash(format!("Saved {name} to Downloads"), cx),
                Ok(Err(err)) => this.flash(err, cx),
                Err(err) => this.flash(err.to_string(), cx),
            });
        })
        .detach();
    }

    fn render_context_menu(&self, c: Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.context_menu.as_ref()?;
        Some(context_menu::render_context_menu(
            menu,
            window.viewport_size(),
            c,
            cx,
            |this, action, _, cx| this.run_context_action(action, cx),
            |this, i, cx| {
                if let Some(m) = this.context_menu.as_mut().filter(|m| m.active != Some(i)) {
                    m.active = Some(i);
                    cx.notify();
                }
            },
            |this, cx| {
                this.swallowed = true;
                this.context_menu = None;
                cx.notify();
            },
        ))
    }

    /// Copies the page's selection to the host clipboard.
    fn copy_selection(&self, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        cx.spawn(async move |_, cx| {
            let text = tauri::async_runtime::spawn(async move {
                ops::selection(workspace, tab).await
            })
            .await;
            if let Ok(Ok(text)) = text
                && !text.is_empty()
            {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            }
        })
        .detach();
    }

    /// Copies the selection in an editable field to the host clipboard, and ONLY deletes it if the
    /// selection was non-empty, editable, and actually written to the host clipboard.
    fn cut_selection(&self, cut_event: Value, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        let input = self.input.clone();
        cx.spawn(async move |_, cx| {
            let to = (workspace.clone(), tab.clone());
            let result = tauri::async_runtime::spawn(async move {
                ops::selection_for_cut(workspace, tab).await
            })
            .await;
            let Ok(Ok((text, editable))) = result else {
                // Never delete text we couldn't read & copy.
                return;
            };
            if !editable || text.is_empty() {
                return;
            }
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            let _ = input.try_send((to.0, to.1, "Input.dispatchKeyEvent".into(), cut_event));
        })
        .detach();
    }

    fn submit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = normalize_url(self.address.read(cx).value().as_ref());
        self.focus.focus(window, cx);
        self.navigate(url, cx);
    }

    /// Restores the active tab's URL in the address bar and returns keyboard focus to the page.
    fn restore_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self
            .active()
            .map(|(_, t)| if t.url == "about:blank" { String::new() } else { t.url.clone() })
            .unwrap_or_default();
        self.address.update(cx, |input, cx| input.set_value(url, window, cx));
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Shows `url` in the current tab (opening the panel's browser if needed).
    pub fn navigate(&mut self, url: String, cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        cx.spawn(async move |this, cx| {
            let failed = tauri::async_runtime::spawn(async move {
                ops::navigate(workspace, tab, url).await.map(|_| ()).err().map(|e| e.to_string())
            })
            .await
            .ok()
            .flatten();
            let _ = this.update(cx, |this, cx| {
                this.message = failed.map(Into::into);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens `url` in the browser panel according to `mode`: taking over a tab on the same site,
    /// focusing an existing tab already showing the exact same page, or opening a new tab.
    /// Resolves to the (label, url) of a tab it took over, if any. Without a `workspace` it opens on
    /// this machine, also while the panel shows another one's tab.
    pub fn open_url(&mut self, input: String, mode: OpenMode, workspace: Option<String>, cx: &mut Context<Self>) -> Task<Result<Option<(String, String)>, String>> {
        let Some(workspace) = workspace.or_else(|| own_workspace(self.workspace.as_deref(), browsers_of(self.state.read(cx)).1)) else {
            return Task::ready(Err("No workspace is open.".to_string()));
        };
        if let Some(peer) = remote_peer(&workspace).map(str::to_string) {
            self.remote_names.entry(workspace.clone()).or_insert_with(|| crate::connect::peer_name(&peer).unwrap_or_else(|| "Another machine".into()));
            // Its tabs show here even where the workspace in front has no tile of that machine.
            self.shown_server = Some(peer);
        }
        let url = normalize_url(&input);
        cx.spawn(async move |this, cx| {
            // Another machine's is listed without tabs while it isn't running.
            let needs_open = this
                .update(cx, |this, _| this.tabs.get(&workspace).is_none_or(|t| t.is_empty() && ops::is_remote(&workspace)))
                .map_err(|e| e.to_string())?;
            if needs_open {
                let target = workspace.clone();
                let tabs = tauri::async_runtime::spawn(async move {
                    ops::open(target).await?.ok_or_else(|| "The browser panel needs Chromium.".to_string())
                })
                .await
                .map_err(|e| e.to_string())??;
                let w = workspace.clone();
                this.update(cx, |this, cx| this.set_tabs(w, serde_json::from_value(tabs).unwrap_or_default(), cx)).map_err(|e| e.to_string())?;
            }
            let u = url.clone();
            let w = workspace.clone();
            let plan = this
                .update(cx, |this, _| {
                    let mut tabs = this.tabs.get(&w).cloned().unwrap_or_default();
                    if mode == OpenMode::ReuseSite {
                        // A pinned tab keeps its page.
                        tabs.retain(|t| !this.pins.contains(&t.id));
                    }
                    let current = this.active_tab.get(&w).map(String::as_str);
                    plan_open_tab(&tabs, current, &u, mode)
                })
                .map_err(|e| e.to_string())?;
            let (target, should_navigate, previous) = match plan {
                OpenPlan::Focus(id) => (Some(id), false, None),
                OpenPlan::TakeOver(tab) => (Some(tab.id.clone()), tab.url != url, Some((tab_label(&tab), tab.url.clone()))),
                OpenPlan::Blank(id) => (Some(id), true, None),
                OpenPlan::New => (None, false, None),
            };
            let id = match (target, should_navigate) {
                (Some(id), false) => id,
                (target, _) => {
                    let (w, u) = (workspace.clone(), url.clone());
                    tauri::async_runtime::spawn(async move {
                        match target {
                            Some(id) => {
                                ops::navigate(w, id.clone(), u).await.map_err(|e| e.to_string())?;
                                Ok::<String, String>(id)
                            }
                            None => ops::new_tab(w, u).await.map_err(|e| e.to_string()),
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())??
                }
            };
            let w = workspace.clone();
            this.update(cx, |this, cx| {
                this.active_tab.insert(w.clone(), id);
                let s = this.state.read(cx);
                // In front of another machine's tab too, unless it's for a workspace that isn't open.
                if s.view() != View::Workspace || ops::is_remote(&w) || s.active_workspace_id == w {
                    this.workspace = Some(w);
                }
                cx.notify();
            })
            .map_err(|e| e.to_string())?;
            Ok(previous)
        })
    }

    /// The tab a plugin fills a secret into: the first whose URL contains `tab`, else the active one.
    pub fn fill_target(&self, workspace: &str, tab: Option<&str>) -> Option<(String, String)> {
        let tabs = self.tabs.get(workspace)?;
        let found = match tab {
            Some(t) => tabs.iter().find(|x| x.url.contains(t)),
            None => self.active_tab.get(workspace).and_then(|id| tabs.iter().find(|x| x.id == *id)).or(tabs.first()),
        };
        found.map(|x| (x.id.clone(), x.url.clone()))
    }

    // ---- the phone (mobile_panel.rs) ----

    /// A workspace's browser as a phone shows it: its tabs (starting it), the one shown here, and
    /// whether it's starting, failed or still has to be downloaded. `retry` starts a failed one again.
    pub fn phone_state(&mut self, workspace: &str, retry: bool, cx: &mut Context<Self>) -> Value {
        if retry {
            self.failed.remove(workspace);
        }
        if !self.tabs.contains_key(workspace) && !self.needs_install {
            self.open_workspace(workspace.to_string(), cx);
        }
        let tabs = self.phone_tab_list(workspace);
        // This machine's other workspaces' tabs, as the desktop's strip shows them in Overview.
        let others = self.phone_tabs(Some(workspace), cx);
        let failed = self.failed.contains(workspace);
        json!({
            "workspaceId": workspace,
            "ready": self.tabs.contains_key(workspace),
            "needsInstall": self.needs_install,
            "installing": self.installing,
            "error": if failed { self.message.as_ref().map(|m| m.to_string()) } else { None },
            "tabs": tabs,
            "active": self.active_tab.get(workspace),
            "others": others,
        })
    }

    /// A workspace's tabs as a phone lists them.
    fn phone_tab_list(&self, workspace: &str) -> Vec<Value> {
        self.tabs.get(workspace).into_iter().flatten().map(|t| {
            // Favicons ride along when they're small (they're data URLs).
            let icon = if t.favicon.len() <= 8 << 10 { t.favicon.as_str() } else { "" };
            json!({ "id": t.id, "url": t.url, "title": t.title, "favicon": icon })
        }).collect()
    }

    /// This machine's workspaces with tabs (but `except`), in workspace order: the phone's
    /// overview of every browser. Starts none.
    pub fn phone_tabs(&self, except: Option<&str>, cx: &App) -> Vec<Value> {
        self.state.read(cx).workspaces.iter()
            .filter(|w| w.remote.is_none() && Some(w.id.as_str()) != except && self.tabs.get(&w.id).is_some_and(|t| !t.is_empty()))
            .map(|w| json!({ "workspaceId": w.id, "name": w.name, "tabs": self.phone_tab_list(&w.id), "active": self.active_tab.get(&w.id) }))
            .collect()
    }

    /// A phone picked a tab: the panel shows it too (only the tab in front paints).
    pub fn phone_select(&mut self, workspace: &str, tab: &str, cx: &mut Context<Self>) {
        self.active_tab.insert(workspace.to_string(), tab.to_string());
        cx.notify();
    }

    /// A phone asked to download the browser.
    pub fn phone_install(&mut self, cx: &mut Context<Self>) {
        if self.needs_install && !self.installing {
            self.install(cx);
        }
    }

    /// The page agents of a workspace act on: the tab one last drove, else the active tab.
    pub fn agent_url(&self, workspace: &str) -> Option<String> {
        let tabs = self.tabs.get(workspace)?;
        self.agent_tab.get(workspace).and_then(|id| tabs.iter().find(|t| t.id == *id)).map(|t| t.url.clone()).or_else(|| self.active_url(workspace))
    }

    /// The URL shown in a workspace's active tab.
    pub fn active_url(&self, workspace: &str) -> Option<String> {
        let id = self.active_tab.get(workspace)?;
        Some(self.tabs.get(workspace)?.iter().find(|t| t.id == *id)?.url.clone())
    }

    pub fn close_current(&mut self) {
        if let Some((workspace, id)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) {
            self.close_tab(workspace, id);
        }
    }

    /// Back, forward, or (0) reload.
    pub fn go(&mut self, delta: i64, cx: &mut Context<Self>) {
        if delta == 0 {
            self.reload(false, cx);
        } else {
            self.history(delta);
        }
    }

    pub fn reload(&mut self, ignore_cache: bool, _cx: &mut Context<Self>) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        tauri::async_runtime::spawn(async move {
            let _ = ops::reload(workspace, tab, ignore_cache).await;
        });
    }

    pub fn stop_loading(&self) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        tauri::async_runtime::spawn(async move {
            let _ = ops::stop_loading(workspace, tab).await;
        });
    }

    pub fn focus_address(&self, window: &mut Window, cx: &mut App) {
        self.address.read(cx).focus_handle(cx).focus(window, cx);
        self.address.update(cx, |input, cx| input.select_all(window, cx));
    }

    fn history(&self, delta: i64) {
        let Some((workspace, tab)) = self.active().map(|(w, t)| (w.clone(), t.id.clone())) else { return };
        tauri::async_runtime::spawn(async move {
            let _ = ops::history(workspace, tab, delta).await;
        });
    }

    pub fn new_tab(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone().or_else(|| self.state.read(cx).active().map(|w| w.id.clone())) else { return };
        cx.spawn(async move |this, cx| {
            let target = workspace.clone();
            let id = tauri::async_runtime::spawn(async move {
                ops::new_tab(target, "about:blank".to_string()).await
            })
            .await
            .ok()
            .and_then(Result::ok);
            if let Some(id) = id {
                let _ = this.update(cx, |this, cx| {
                    this.workspace = Some(workspace.clone());
                    this.active_tab.insert(workspace, id);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn close_tab(&mut self, workspace: String, tab: String) {
        self.pins.closing(&tab);
        if let Some(url) = self
            .tabs
            .get(&workspace)
            .and_then(|list| list.iter().find(|t| t.id == tab))
            .map(|t| t.url.clone())
            .filter(|u| !u.is_empty() && u != "about:blank")
        {
            let stack = self.closed_tabs.entry(workspace.clone()).or_default();
            stack.push(url);
            if stack.len() > 25 {
                stack.remove(0);
            }
        }
        tauri::async_runtime::spawn(async move {
            let _ = ops::close_tab(workspace, tab).await;
        });
    }

    fn update_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.active().map(|(w, t)| (w.clone(), t.id.clone(), t.url.clone()));
        let Some((ws, id, url)) = current else {
            // No tab shown (its server went away): no address either.
            if self.address_for.take().is_some() && !self.address.read(cx).focus_handle(cx).is_focused(window) {
                self.address.update(cx, |input, cx| input.set_value(String::new(), window, cx));
            }
            return;
        };
        let key = (ws, id, url.clone());
        if self.address_for.as_ref() != Some(&key) && !self.address.read(cx).focus_handle(cx).is_focused(window) {
            self.address_for = Some(key);
            self.address.update(cx, |input, cx| input.set_value(if url == "about:blank" { String::new() } else { url }, window, cx));
        }
    }

    /// Browser-style tabs with darker tab surfaces and subtle elevation shadows; tabs an agent is
    /// using carry a small agent badge next to their page icon.
    fn render_tabs(&mut self, show_all: bool, active_workspace: Option<&str>, workspaces: &[(String, String)], c: Colors, dark: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        // Clipped at the strip's bottom edge so tab shadows never spill onto the toolbar below.
        let mut strip = div().flex().items_end().h(px(38.0)).flex_shrink_0().px(SP_4).bg(c.app).overflow_hidden();
        // Whether the tab before this one was active (no separator next to the active tab).
        let mut previous_active = None;
        let mut groups = visible_tab_groups(show_all, if show_all { self.workspace.as_deref() } else { active_workspace }, workspaces, &self.tabs);
        if !show_all {
            // The browsers of the machines this workspace has tiles of, after its own tabs.
            for (id, name) in workspaces.iter().filter(|(id, _)| ops::is_remote(id)) {
                if let Some(list) = self.tabs.get(id).filter(|l| !l.is_empty()) {
                    groups.push((id.clone(), name.clone(), list.clone()));
                }
            }
        }
        // A pinned tab is away from its workspace's others: its tooltip names it when several show.
        let several_local = groups.iter().filter(|(id, ..)| !ops::is_remote(id)).count() > 1;
        let shown_workspace = self.workspace.clone();
        let active_bg = c.raised; // same surface as the toolbar below, so the tab joins it
        // The workspace of the last unpinned tab, to set the groups apart; the pinned tabs are set apart
        // from all of them.
        let mut previous_group: Option<String> = None;
        let mut after_pinned = false;
        let line = move || div().mx(SP_2).mb(px(9.0)).h(px(14.0)).w(px(1.0)).flex_shrink_0().bg(c.border_strong);
        for (workspace, workspace_name, tab) in strip_order(groups, &self.pins.ids()) {
            // The machine's name for its icon (the workspace's could say something else).
            let machine = remote_peer(&workspace).map(|peer| (crate::connect::peer_name(peer).unwrap_or_else(|| workspace_name.clone()), is_server(peer)));
            let pinned = self.pins.contains(&tab.id);
            if !pinned {
                if after_pinned {
                    previous_active = None;
                    strip = strip.child(line());
                } else if previous_group.as_ref().is_some_and(|g| *g != workspace) {
                    previous_active = None;
                    strip = strip.child(if machine.is_some() { div().w(SP_6).flex_shrink_0() } else { line() });
                }
                previous_group = Some(workspace.clone());
            }
            after_pinned = pinned;
            let active = self.active_tab.get(&workspace).cloned();
            let is_active = shown_workspace.as_deref() == Some(workspace.as_str()) && active.as_ref() == Some(&tab.id);
            let agent = self.agents.using(&tab.id);
            let icon: AnyElement = if tab.loading {
                div()
                    .size(px(14.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(px(8.0)).rounded_full().bg(c.accent))
                    .into_any_element()
            } else if let Some(image) = self.favicon(&tab, dark) {
                img(image).size(px(14.0)).flex_shrink_0().rounded(px(3.0)).into_any_element()
            } else {
                Icon::new(IconName::Globe).size(px(13.0)).text_color(c.subtle).into_any_element()
            };
            let separator = !is_active && previous_active == Some(false);
            previous_active = Some(is_active);
            let (select, close, middle) = (tab.id.clone(), tab.id.clone(), tab.id.clone());
            let (select_ws, close_ws, middle_ws) = (workspace.clone(), workspace.clone(), workspace.clone());
            let group = SharedString::from(format!("tab-group-{}-{}", workspace, tab.id));
            let icon = match &machine {
                // The machine's icon on the page's corner, cut out of the tab's surface.
                Some((name, server)) => div()
                    .relative()
                    .flex_shrink_0()
                    .child(icon)
                    .child(
                        div().absolute().right(px(-6.0)).bottom(px(-5.0)).p(px(1.0)).rounded(px(3.0))
                            .bg(if is_active { active_bg } else { c.app })
                            .when(!is_active, |d| d.group_hover(group.clone(), move |d| d.bg(c.hover)))
                            .child(crate::ui::root::machines::machine_icon(None, name, *server).size(px(9.0)).text_color(c.fg)),
                    )
                    .into_any_element(),
                None => icon,
            };
            // What a tab doesn't say itself: whose it is, and a pinned one's title.
            let tab_tip = match (pinned, machine.is_some()) {
                (true, true) => Some(format!("{} · {workspace_name}", tab_label(&tab))),
                (true, false) if several_local && !workspace_name.is_empty() => Some(format!("{} · {workspace_name}", tab_label(&tab))),
                (true, false) => Some(tab_label(&tab)),
                (false, true) => Some(workspace_name.clone()),
                (false, false) => None,
            }
            .map(SharedString::from);
            let (menu, menu_ws) = (tab.id.clone(), workspace.clone());
            strip = strip.child(
                div().id(SharedString::from(format!("tab-{}-{}", workspace, tab.id))).group(group.clone()).relative().flex().items_center()
                    .map(|d| if pinned { d.w(px(38.0)).flex_shrink_0().justify_center() } else { d.gap(SP_4).min_w_0().flex_basis(px(200.0)).max_w(px(200.0)).flex_shrink(1.0).pl(SP_6).pr(SP_4) })
                    .h(px(32.0)).rounded_tl(R_MD).rounded_tr(R_MD).text_size(T_SM).cursor_pointer()
                    .when(is_active, |d| d.bg(active_bg).text_color(c.fg))
                    .when(!is_active, |d| d.text_color(c.muted).hover(move |d| d.bg(c.hover).text_color(c.fg)))
                    .when(separator, |d| d.child(div().absolute().left_0().top(px(9.0)).bottom(px(9.0)).w(px(1.0)).bg(c.border_strong)))
                    .when(is_active, |d| d.child(tab_foot(active_bg, true)).child(tab_foot(active_bg, false)))
                    // Not over the tab's menu.
                    .when_some(tab_tip.filter(|_| self.tab_menu.is_none()), |d, tip| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        // The menu's.
                        if e.is_right_click() {
                            return;
                        }
                        this.workspace = Some(select_ws.clone());
                        this.active_tab.insert(select_ws.clone(), select.clone());
                        cx.notify();
                    }))
                    // Middle click closes, like any browser; not a pinned one, by accident.
                    .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !pinned {
                            this.close_tab(middle_ws.clone(), middle.clone());
                        }
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_tab_menu(menu_ws.clone(), menu.clone(), e.position, cx);
                    }))
                    .child(icon)
                    // An agent at work in a pinned tab: a dot, for want of room.
                    .when(pinned && agent, |d| d.child(div().absolute().top(px(5.0)).right(px(6.0)).size(px(6.0)).rounded_full().bg(c.accent)))
                    .when(!pinned, |d| d.child(div().flex_1().min_w_0().truncate().child(tab_label(&tab))))
                    .when(agent && !pinned, |d| d.child(div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().rounded_full().bg(Hsla { a: 0.16, ..c.accent })
                        .child(Icon::new(IconName::Bot).size(px(10.0)).text_color(c.accent))))
                    .when(!pinned, |d| d.child(
                        div().id(SharedString::from(format!("tab-close-{}-{}", workspace, tab.id))).size(px(16.0)).flex_shrink_0().flex().items_center().justify_center().rounded_sm().cursor_pointer()
                            .when(!is_active, |d| d.invisible().group_hover(group.clone(), |d| d.visible()))
                            .hover(move |d| d.bg(c.active))
                            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                                if e.is_right_click() {
                                    return;
                                }
                                cx.stop_propagation();
                                this.close_tab(close_ws.clone(), close.clone());
                            }))
                            .child(Icon::new(IconName::X).size(px(11.0)).text_color(c.subtle)),
                    )),
            );
        }
        strip.child(
            div().id("new-tab").size(H_BTN).ml(SP_2).mb(SP_2).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).cursor_pointer().text_color(c.muted)
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(|window, cx| Tooltip::new("New tab").build(window, cx))
                .on_click(cx.listener(|this, _, _, cx| this.new_tab(cx)))
                .child(Icon::new(IconName::Plus).size(px(14.0))),
        )
    }

    /// Back, forward, reload; one rounded address field (connection, URL, bookmark star); the
    /// picker, undocking, zoom, and the "⋯" menu (`more_menu.rs`) with the console's error count.
    fn render_toolbar(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = move |id: &'static str, icon: IconName, on: bool| {
            div().id(id).relative().size(H_BTN).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).cursor_pointer()
                .text_color(if on { c.accent } else { c.muted }).when(on, |d| d.bg(Hsla { a: 0.14, ..c.accent }))
                .hover(move |d| d.bg(c.hover).text_color(c.fg)).child(Icon::new(icon).size(px(15.0)))
        };
        let tip = |text: &'static str| move |window: &mut Window, cx: &mut App| Tooltip::new(text).build(window, cx);
        let mobile = self.is_mobile();
        let zoomable = !mobile && self.zoom_origin().is_some() && f32::from(self.panel_bounds.size.width) >= ZOOM_HIDE_BELOW;
        let errors = self.console_errors();
        let active_tab = self.active().map(|(_, t)| t);
        let loading = active_tab.is_some_and(|t| t.loading);
        let can_back = active_tab.and_then(|t| t.can_go_back).unwrap_or(true);
        let can_forward = active_tab.and_then(|t| t.can_go_forward).unwrap_or(true);
        let url = active_tab.map(|t| t.url.clone()).unwrap_or_default();
        let local = url.contains("://localhost") || url.contains("://127.0.0.1") || url.contains("://0.0.0.0");
        let (sec_icon, sec_color, sec_tip) = if url.starts_with("https://") {
            (IconName::Lock, c.success, "Secure connection")
        } else if local {
            (IconName::Monitor, c.subtle, "Local dev server")
        } else if url.starts_with("http://") {
            (IconName::TriangleAlert, c.warning, "Not secure (HTTP)")
        } else {
            (IconName::Search, c.subtle, "Search or enter an address")
        };
        let omni = div().flex_1().min_w_0().h(px(30.0)).flex().items_center().gap_1p5().pl_2().pr_1().rounded_full().bg(c.app)
            .hover(move |d| d)
            .child(div().id("connection").size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().rounded_full().text_color(sec_color)
                .tooltip(tip(sec_tip)).child(Icon::new(sec_icon).size(px(12.0))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                        if e.keystroke.key == "escape" && !e.keystroke.modifiers.platform && !e.keystroke.modifiers.control && !e.keystroke.modifiers.alt {
                            this.restore_address(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(Input::new(&self.address).appearance(false).small()),
            )
            .children(active_tab.and_then(|t| self.agents.chip(&t.id, self.panel_bounds.size.width, c)))
            .when_some(self.bookmarked(cx), |d, saved| {
                d.child(
                    div().id("bookmark-page").size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().rounded_full().cursor_pointer()
                        .text_color(c.subtle).hover(move |d| d.bg(c.active).text_color(c.fg))
                        .tooltip(tip(match (saved, MAC) {
                            (true, true) => "Remove bookmark (⌘D)",
                            (true, false) => "Remove bookmark (Ctrl+D)",
                            (false, true) => "Bookmark this page (⌘D)",
                            (false, false) => "Bookmark this page (Ctrl+D)",
                        }))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_bookmark(cx)))
                        .child(if saved {
                            svg().path("solid/star.svg").size(px(12.0)).text_color(c.accent).into_any_element()
                        } else {
                            Icon::new(IconName::Star).size(px(12.0)).into_any_element()
                        }),
                )
            });
        div()
            .flex()
            .items_center()
            .gap(SP_2)
            .px(SP_4)
            .h(px(42.0))
            .flex_shrink_0()
            .bg(c.raised)
            .border_b_1()
            .border_color(c.edge)
            .child(
                button("back", IconName::ArrowLeft, false)
                    .when(!can_back, |d| d.opacity(0.35))
                    .tooltip(tip("Back"))
                    .on_click(cx.listener(move |this, _, _, _| {
                        if can_back {
                            this.history(-1);
                        }
                    })),
            )
            .child(
                button("forward", IconName::ArrowRight, false)
                    .when(!can_forward, |d| d.opacity(0.35))
                    .tooltip(tip("Forward"))
                    .on_click(cx.listener(move |this, _, _, _| {
                        if can_forward {
                            this.history(1);
                        }
                    })),
            )
            .child(
                button("reload", if loading { IconName::X } else { IconName::RotateCw }, false)
                    .tooltip(tip(if loading { "Stop loading" } else { "Reload" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if loading {
                            this.stop_loading();
                        } else {
                            this.reload(false, cx);
                        }
                    })),
            )
            .child(omni)
            .child(button("pick", IconName::MousePointer2, self.picking).tooltip(tip("Pick an element and send it to the agent")).on_click(cx.listener(|this, _, _, cx| this.toggle_pick(cx))))
            .child(self.render_downloads_button(c, cx))
            // While it's on, a way back that doesn't need the menu.
            .when(mobile, |d| d.child(button("device", IconName::Smartphone, true).tooltip(tip("Desktop view")).on_click(cx.listener(|this, _, _, cx| this.set_device(false, cx)))))
            .child(button("undock", if self.undocked { IconName::PanelRight } else { IconName::AppWindow }, false)
                .tooltip(tip(if self.undocked { "Dock the browser back into the side panel" } else { "Undock the browser into its own window" }))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ToggleWindow))))
            .when(zoomable, |d| d.child(self.render_zoom(c, cx)))
            .child(button("more", IconName::Ellipsis, self.more_open).when(!self.more_open, |d| d.tooltip(tip("More"))).on_click(cx.listener(|this, _, _, cx| this.toggle_more_menu(cx)))
                .child({
                    let place = self.more_button.clone();
                    canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {}).absolute().size_full()
                })
                .when(errors > 0, |d| d.child(div().absolute().top(px(1.0)).right(px(0.0)).min_w(px(14.0)).h(px(14.0)).px(px(3.0)).flex().items_center().justify_center().rounded_full().bg(c.danger)
                    .text_size(px(9.5)).font_weight(FontWeight::SEMIBOLD).text_color(gpui_kit::white()).child(errors.min(99).to_string()))))
    }

    /// How many errors the shown page logged.
    fn console_errors(&self) -> usize {
        self.active().and_then(|(_, t)| self.console.get(&t.id)).map_or(0, |l| l.iter().filter(|e| e.level == "error").count())
    }

    /// "− 100% +": icon buttons and the percentage, which resets on click. Narrow panels keep just
    /// the two buttons (the address needs the room), very narrow ones drop the whole control
    /// (⌘+ ⌘− ⌘0 still work).
    fn render_zoom(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let zoom = self.zoom(cx);
        let tip = |text: &'static str| move |window: &mut Window, cx: &mut App| Tooltip::new(text).build(window, cx);
        let step = |id: &'static str, icon: IconName, action: zoom::ZoomAction, label: &'static str, cx: &mut Context<Self>| {
            let on = zoom::can_step(zoom, action);
            // At the end of the range: dimmed, no hover (the kit's button already has one).
            let button = if on { icon_button(c, id, true) } else {
                div().id(id).size(H_BTN_SM).flex_shrink_0().flex().items_center().justify_center().rounded(R_SM).text_color(c.muted).opacity(0.35)
            };
            button
                .tooltip(tip(label))
                .on_click(cx.listener(move |this, _, _, cx| this.zoom_page(action, cx)))
                .child(Icon::new(icon).size(ICON_XS))
        };
        div().flex().items_center().flex_shrink_0()
            .child(step("zoom-out", IconName::Minus, zoom::ZoomAction::Out, "Zoom out (⌘−)", cx))
            .when(f32::from(self.panel_bounds.size.width) >= ZOOM_LABEL_MIN, |d| d.child(
                div().id("zoom").h(H_BTN_SM).min_w(px(38.0)).px(SP_2).flex().items_center().justify_center().rounded(R_SM).cursor_pointer()
                    .text_size(T_XS).text_color(if zoom == 1.0 { c.muted } else { c.accent })
                    .hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .tooltip(tip("Reset zoom (⌘0)"))
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_page(zoom::ZoomAction::Reset, cx)))
                    .child(format!("{}%", zoom::percent(zoom))),
            ))
            .child(step("zoom-in", IconName::Plus, zoom::ZoomAction::In, "Zoom in (⌘+)", cx))
    }

    fn render_console(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, tab) = self.active()?;
        let entries = self.console.get(&tab.id).cloned().unwrap_or_default();
        let mono = crate::fonts::mono(cx);
        let mut list = div().id("console-list").flex_1().min_h_0().overflow_y_scroll().px_2p5().pb_2().font_family(mono).text_size(T_XS).flex().flex_col();
        if entries.is_empty() {
            list = list.child(div().text_color(c.subtle).child("Nothing logged yet."));
        }
        for e in &entries {
            let color = match e.level.as_str() { "error" => c.danger, "warning" => c.warning, "info" => c.accent, _ => c.muted };
            list = list.child(div().flex().gap_2().py_0p5()
                .child(div().w(px(48.0)).flex_shrink_0().text_color(color).child(e.level.clone()))
                .child(div().flex_1().min_w_0().whitespace_normal().text_color(c.fg).child(e.text.clone()))
                .when_some(e.source.as_ref().map(|s| s.rsplit('/').next().unwrap_or(s).to_string()), |d, s| d.child(div().max_w(px(120.0)).flex_shrink_0().truncate().text_color(c.subtle).child(s))));
        }
        let small = |id: &'static str, icon: IconName, label: &'static str| div().id(id).flex().items_center().gap_1().rounded_sm().px_1p5().py_0p5().cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg)).child(Icon::new(icon).size(px(11.0))).child(label);
        Some(div().h(px(190.0)).flex_shrink_0().flex().flex_col().bg(c.panel)
            .child(div().flex().items_center().gap_2().px_2p5().py_1p5().text_size(T_XS).text_color(c.subtle)
                .child(div().flex_1().child(format!("Console · {} entries", entries.len())))
                .child(small("console-send", IconName::Send, "Send errors to agent").on_click(cx.listener(|this, _, _, cx| this.send_console(cx))))
                .child(small("console-clear", IconName::Trash, "").on_click(cx.listener(|this, _, _, cx| this.clear_console(cx)))))
            .child(list).into_any_element())
    }

    /// The handles on the page's right and bottom edges, to drag it to another size.
    fn render_handles(&self, rect: Bounds<Pixels>, c: Colors, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(own) = self.own_size() else { return Vec::new() };
        let origin = self.panel_bounds.origin;
        let (x, y, w, h) = (rect.origin.x - origin.x, rect.origin.y - origin.y, rect.size.width, rect.size.height);
        let scale = if own.0 > 0 { (w / px(1.0)) / own.0 as f32 } else { 1.0 };
        let handle = |id: &'static str, left: Pixels, top: Pixels, width: Pixels, height: Pixels, cursor: CursorStyle, dx: bool, dy: bool| {
            div().id(id).absolute().left(left).top(top).w(width).h(height).rounded_full().bg(c.border_strong).opacity(0.7).hover(move |d| d.bg(c.accent).opacity(1.0)).cursor(cursor)
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if e.click_count >= 2 {
                        this.fit_page(cx);
                        return;
                    }
                    if let Some(own) = this.own_size() {
                        this.size_drag = Some(SizeDrag { x: dx, y: dy, start: e.position, from: own, scale: scale.max(0.01) });
                    }
                }))
                .into_any_element()
        };
        vec![
            handle("page-handle-x", x + w + px(5.0), y + h / 2.0 - px(20.0), px(5.0), px(40.0), CursorStyle::ResizeLeftRight, true, false),
            handle("page-handle-y", x + w / 2.0 - px(20.0), y + h + px(5.0), px(40.0), px(5.0), CursorStyle::ResizeUpDown, false, true),
            handle("page-handle-xy", x + w + px(5.0), y + h + px(5.0), px(9.0), px(9.0), CursorStyle::ResizeUpLeftDownRight, true, true),
        ]
    }

    /// The open dropdown's option list, under its `<select>` (above it when there's no room),
    /// scaled with the page. Deferred so it shows above the page image.
    fn render_select_menu(&self, rect: Bounds<Pixels>, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.select_menu.as_ref()?;
        let a = self.attachment.as_ref()?;
        let origin = rect.origin - self.panel_bounds.origin;
        let (page_w, page_h) = (rect.size.width / px(1.0), rect.size.height / px(1.0));
        let (sx, sy) = (page_w / a.width.max(1) as f32, page_h / a.height.max(1) as f32);
        let r = menu.probe.rect;
        let left = (r.x as f32 * sx).clamp(0.0, (page_w - 40.0).max(0.0));
        let (select_top, select_bottom) = (r.y as f32 * sy, (r.y + r.height) as f32 * sy);
        let (below, above) = (page_h - select_bottom - 8.0, select_top - 8.0);
        let up = below < 160.0 && above > below;
        let content_h = menu.probe.options.len() as f32 * MENU_ROW_H + 8.0;
        let height = content_h.min((if up { above } else { below }).clamp(80.0, MENU_MAX_H));
        let top = if up { select_top - height } else { select_bottom };
        let mut list = div()
            .id("select-menu")
            .absolute()
            .left(origin.x + px(left))
            .top(origin.y + px(top))
            .h(px(height))
            .min_w(px((r.width as f32 * sx).max(120.0)))
            .max_w(px((page_w - left).max(120.0)))
            .overflow_y_scroll()
            .track_scroll(&self.menu_scroll)
            .py_1()
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(c.border_strong)
            .bg(c.raised)
            .text_size(T_SM)
            .text_color(c.fg)
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for o in &menu.probe.options {
            if o.group {
                list = list.child(div().h(px(MENU_ROW_H)).flex_shrink_0().px_3().flex().items_center().font_weight(FontWeight::SEMIBOLD).text_color(c.subtle).child(o.label.clone()));
                continue;
            }
            let (index, disabled) = (o.index, o.disabled);
            let chosen = index == menu.probe.selected;
            list = list.child(
                div()
                    .id(SharedString::from(format!("select-option-{index}")))
                    .h(px(MENU_ROW_H))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .whitespace_nowrap()
                    .when(disabled, |d| d.opacity(0.4))
                    .when(!disabled, |d| d.cursor_pointer())
                    .when(chosen, |d| d.font_weight(FontWeight::MEDIUM))
                    .when(index == menu.active, |d| d.bg(c.hover))
                    .when(!disabled, |d| {
                        d.on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if let Some(m) = this.select_menu.as_mut().filter(|m| m.active != index) {
                                m.active = index;
                                cx.notify();
                            }
                        }))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.swallowed = true;
                            this.close_select(Some(index), cx);
                        }))
                    })
                    .child(div().w(px(12.0)).flex_shrink_0().text_color(c.accent).child(if chosen { "✓" } else { "" }))
                    .child(div().min_w_0().truncate().child(if o.label.is_empty() { "\u{a0}".to_string() } else { o.label.clone() })),
            );
        }
        // Anything else pressed closes it without reaching the page.
        let dismiss = |this: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
            cx.stop_propagation();
            this.swallowed = true;
            this.close_select(None, cx);
        };
        let backdrop = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(dismiss))
            .on_mouse_down(MouseButton::Right, cx.listener(dismiss))
            .child(list);
        Some(deferred(backdrop).with_priority(2).into_any_element())
    }

    /// What an agent does in the shown tab, over its page, which is at `page` in what this goes in.
    fn render_agent(&self, page: Bounds<Pixels>, c: Colors) -> Option<AnyElement> {
        let (_, tab) = self.active()?;
        let radius = if !self.undocked && self.own_size().is_none() { theme::R_LG } else { px(0.0) };
        self.agents.render(&tab.id, page, self.page_css_size()?, radius, c)
    }

    /// The element under the pointer while picking: a label with its tag and size, and its outline
    /// as fractions of the page. The outline is painted right after the page image, in the same
    /// paint: elements over the page don't show above the image. The label is deferred for that.
    fn render_pick_box(&self, rect: Bounds<Pixels>, c: Colors) -> Option<(AnyElement, [f32; 4])> {
        let (_, tab) = self.active()?;
        let (_, b) = self.pick_box.as_ref().filter(|(t, _)| *t == tab.id && self.picking)?;
        let (w, h) = self.page_css_size()?;
        let (sx, sy) = (rect.size.width / px(1.0) / w, rect.size.height / px(1.0) / h);
        // In panel coordinates, cut to the visible page.
        let (page_w, page_h) = (rect.size.width / px(1.0), rect.size.height / px(1.0));
        let left = (b.x as f32 * sx).clamp(0.0, page_w);
        let top = (b.y as f32 * sy).clamp(0.0, page_h);
        let right = ((b.x + b.width) as f32 * sx).clamp(0.0, page_w);
        let bottom = ((b.y + b.height) as f32 * sy).clamp(0.0, page_h);
        if right - left < 1.0 || bottom - top < 1.0 {
            return None;
        }
        let origin = rect.origin - self.panel_bounds.origin;
        let (x, y) = (origin.x + px(left), origin.y + px(top));
        let label = format!("{}  {} × {}", b.label, b.width.round(), b.height.round());
        // The label sits above the element, or inside its top when there's no room above.
        const LABEL_H: f32 = 20.0;
        let label_top = if top >= LABEL_H + 2.0 { y - px(LABEL_H + 2.0) } else { y + px(2.0) };
        let chip = div()
            .absolute()
            .left(x)
            .top(label_top)
            .h(px(LABEL_H))
            .max_w(px((page_w - left).max(80.0)))
            .px_1p5()
            .flex()
            .items_center()
            .rounded_sm()
            .bg(c.accent)
            .text_color(c.on_accent)
            .text_size(T_XS)
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(label);
        let frac = [left / page_w, top / page_h, right / page_w, bottom / page_h];
        Some((deferred(div().absolute().top_0().left_0().size_full().child(chip)).with_priority(1).into_any_element(), frac))
    }
}

impl Focusable for BrowserPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BrowserPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (input_view, input_focus) = (cx.entity(), self.focus.clone());
        // Else the panel would take the keyboard back from the page it was clicked into.
        if std::mem::take(&mut self.wants_focus) && !input_focus.is_focused(window) {
            window.focus(&input_focus, cx);
        }
        let (theme_id, view, active_workspace, workspaces) = {
            let s = self.state.read(cx);
            let (workspaces, front) = browsers_of(s);
            (s.theme.clone(), s.view(), front, workspaces)
        };
        let show_all = view != View::Workspace;
        // Paired machines' browsers: all in Overview; in a workspace, those of the machines it has
        // tiles of.
        let linked = self.linked_peers(cx);
        // With tabs, or starting, needing Chromium or failed (so its state shows, not this
        // machine's).
        let listed = self.tabs.iter().filter(|(_, tabs)| !tabs.is_empty()).map(|(id, _)| id).chain(&self.opening).chain(&self.server_needs).chain(&self.failed);
        let mut remote: Vec<(String, String)> = listed
            .filter(|id| remote_peer(id).is_some_and(|p| show_all || linked.contains(p) || self.shown_server.as_deref() == Some(p)))
            .map(|id| (id.clone(), self.remote_names.get(id).cloned().unwrap_or_else(|| "Another machine".into())))
            .collect();
        remote.sort();
        remote.dedup();
        remote.sort_by(|a, b| a.1.cmp(&b.1));
        let mut workspaces = workspaces;
        workspaces.extend(remote.iter().cloned());
        let workspace_ids: Vec<String> = workspaces.iter().map(|(id, _)| id.clone()).collect();
        let workspace = match self.workspace.as_deref() {
            Some(current) if !show_all && remote.iter().any(|(id, _)| id == current) => Some(current.to_string()),
            // This machine has no browser: a server's shows instead of the download offer.
            _ if !show_all && !remote.is_empty() && active_workspace.as_deref().is_some_and(|w| self.blocked(w)) => Some(remote[0].0.clone()),
            current => resolve_shown_workspace(show_all, current, active_workspace.as_deref(), &workspace_ids, &self.tabs),
        };
        let c = theme::colors(&theme_id);
        if self.workspace != workspace {
            self.workspace = workspace.clone();
        }
        if let Some(id) = workspace.filter(|w| !self.blocked(w)) {
            if !self.tabs.contains_key(&id) {
                self.open_workspace(id, cx);
            } else if self.tabs.get(&id).is_some_and(|t| t.is_empty()) && !self.failed.contains(&id) {
                self.ensure_blank_tab(id);
            }
        }
        self.update_address(window, cx);
        if std::mem::take(&mut self.clear_shown) {
            if let Some(old) = self.shown.take() {
                cx.drop_image(old, Some(window));
            }
        }
        if let Some(next) = self.latest.lock().take() {
            if let Some(old) = self.shown.replace(next) {
                cx.drop_image(old, Some(window));
            }
        }
        let image = self.shown.clone();
        let own = self.own_size();
        let this = cx.entity();
        let has_tab = self.active().is_some();
        let scale = window.scale_factor() as f64;
        let rect = page_rect(self.panel_bounds, own);
        // A menu of a tab that isn't shown any more has no page to answer.
        if self.select_menu.as_ref().is_some_and(|m| !self.active().is_some_and(|(w, t)| *w == m.workspace && t.id == m.tab)) {
            self.close_select(None, cx);
        }
        let handles = self.render_handles(rect, c, cx);
        if self.context_menu.as_ref().is_some_and(|m| !self.active().is_some_and(|(w, t)| *w == m.workspace && t.id == m.tab)) {
            self.context_menu = None;
        }
        let select_menu = self.render_select_menu(rect, c, cx);
        let context_menu = self.render_context_menu(c, window, cx);
        let more_menu = self.render_more_menu(c, window, cx);
        if self.tab_menu.as_ref().is_some_and(|m| !self.tabs.get(&m.workspace).is_some_and(|tabs| tabs.iter().any(|t| t.id == m.tab))) {
            self.tab_menu = None;
        }
        let tab_menu = self.render_tab_menu(c, window, cx);
        let downloads = self.render_downloads(c, window, cx);
        let menu_open = self.more_open || self.tab_menu.is_some() || self.downloads_open();
        let dialog = self.render_dialog(c, window, cx);
        let find_bar = self.render_find(c, cx);
        #[cfg(windows)]
        self.keep_overlay(window, cx);
        // Where the page is above what the panel paints, the overlay has it.
        let agent = if native::page_on_top(window) && self.active_dialog().is_none() {
            None
        } else {
            self.render_agent(Bounds::new(rect.origin - self.panel_bounds.origin, rect.size), c)
        };
        let (pick_box, pick_frac) = self.render_pick_box(rect, c).unzip();
        let accent = c.accent;
        let dark = theme::theme_by_id(&theme_id).mode != "light";
        let console = if self.console_open { self.render_console(c, cx) } else { None };
        let bookmarks = self.bookmark_rows(dark, cx);
        let bookmark_bar = self.render_bookmark_bar(&bookmarks, c, cx);
        let bookmark_list = self.bookmarks_open.then(|| self.render_bookmark_list(&bookmarks, c, cx));
        let notice = self.notice.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_secs(4)).map(|(t, _)| t.clone());
        let picking = self.picking;
        let undocked = self.undocked;
        let native = self.is_native();
        let asks = self.active_dialog().is_some();
        let certs_off = self.workspace.as_ref().is_some_and(|w| self.invalid_certs.contains(w));
        let server_needs = self.workspace.as_ref().filter(|w| self.server_needs.contains(*w)).map(|w| self.remote_names.get(w).cloned().unwrap_or_else(|| "That machine".into()));
        let body = if let Some(name) = server_needs {
            let busy = self.workspace.as_ref().is_some_and(|w| self.server_installing.contains(w));
            div().size_full().flex().flex_col().items_center().justify_center().gap_2().px_4().text_xs().text_color(c.muted)
                .child(div().max_w(px(520.0)).text_center().child(
                    self.message.clone().unwrap_or_else(|| format!("{name} has no browser yet. Its agents and this panel use Chromium there.").into()),
                ))
                .when(!busy, |d| {
                    d.child(
                        crate::ui::kit::btn(c, "install-server-browser", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Md, true)
                            .on_click(cx.listener(|this, _, _, cx| this.install(cx)))
                            .child(format!("Download on {name}")),
                    )
                })
                .into_any_element()
        } else if self.workspace.as_deref().is_some_and(|w| self.blocked(w)) && self.needs_install {
            div().size_full().flex().flex_col().items_center().justify_center().gap_2().text_xs().text_color(c.muted)
                .child("The browser panel needs Chromium.")
                .child(
                    crate::ui::kit::btn(c, "install-browser", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Md, true)
                        .on_click(cx.listener(|this, _, _, cx| this.install(cx)))
                        .child("Download browser"),
                )
                .into_any_element()
        } else {
            div()
                .id("browser-page")
                .size_full()
                .relative()
                .cursor(if picking { CursorStyle::Crosshair } else { self.cursor_probe.style })
                .track_focus(&self.focus)
                .key_context("Browser")
                // Handle Edit menu / OS actions so macOS menu bar Copy/Cut/Paste/SelectAll/Undo/Redo
                // work when the browser page has focus.
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Copy, _, cx| {
                    if this.is_native() {
                        return this.edit_page(native::Edit::Copy);
                    }
                    this.copy_selection(cx);
                }))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Cut, _, cx| {
                    if this.is_native() {
                        return this.edit_page(native::Edit::Cut);
                    }
                    let m = if MAC { Modifiers { platform: true, ..Default::default() } } else { Modifiers { control: true, ..Default::default() } };
                    this.send_edit_command("x", "cut", &m, cx);
                }))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Paste, _, cx| {
                    if this.is_native() {
                        return this.edit_page(native::Edit::Paste);
                    }
                    this.paste(cx);
                }))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::SelectAll, _, cx| {
                    if this.is_native() {
                        return this.edit_page(native::Edit::SelectAll);
                    }
                    let m = if MAC { Modifiers { platform: true, ..Default::default() } } else { Modifiers { control: true, ..Default::default() } };
                    this.send_edit_command("a", "selectAll", &m, cx);
                }))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Undo, _, cx| {
                    if this.is_native() {
                        return this.edit_page(native::Edit::Undo);
                    }
                    let m = if MAC { Modifiers { platform: true, ..Default::default() } } else { Modifiers { control: true, ..Default::default() } };
                    this.send_edit_command("z", "undo", &m, cx);
                }))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Redo, _, cx| {
                    if this.is_native() {
                        return this.edit_page(native::Edit::Redo);
                    }
                    let m = if MAC { Modifiers { platform: true, shift: true, ..Default::default() } } else { Modifiers { control: true, shift: true, ..Default::default() } };
                    this.send_edit_command("z", "redo", &m, cx);
                }))
                .on_key_down(cx.listener(Self::key_down))
                .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, _| {
                    // Keys the option list took (or took the press of) aren't the page's.
                    if this.select_menu.is_some() || this.menu_keys.remove(&e.keystroke.key) || this.composing().is_some() || this.is_native() {
                        return;
                    }
                    if !e.keystroke.modifiers.platform {
                        this.key(false, &e.keystroke);
                    }
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if !this.bounds.contains(&e.position) || this.page_has_mouse() {
                        return;
                    }
                    // Cmd+click (macOS) or Ctrl+click (Win/Linux) opens links in a new tab.
                    if primary_mod(&e.modifiers, MAC) && !this.picking {
                        this.swallowed = true;
                        this.link_click_or_forward(e.position, "left", e.modifiers, cx);
                        return;
                    }
                    let page_pos = this.page_point(e.position);
                    let clicks = this.clicks.record_left_press(Instant::now(), page_pos, e.click_count, &e.modifiers);
                    this.buttons |= 1;
                    this.last_click = clicks;
                    this.ime_anchor = Some(e.position);
                    this.press_left(e.position, clicks, &e.modifiers, cx);
                }))
                .on_mouse_down(MouseButton::Middle, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if !this.bounds.contains(&e.position) || this.picking || this.page_has_mouse() {
                        return;
                    }
                    cx.stop_propagation();
                    this.link_click_or_forward(e.position, "middle", e.modifiers, cx);
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, e: &MouseUpEvent, _, _| {
                    if this.size_drag.take().is_some() {
                        return;
                    }
                    let was_pressed = this.buttons & 1 != 0;
                    this.buttons &= !1;
                    if std::mem::take(&mut this.swallowed) || !was_pressed {
                        return;
                    }
                    let clicks = this.last_click;
                    this.mouse("mouseReleased", e.position, "left", clicks, &e.modifiers);
                }))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, e: &MouseUpEvent, _, _| {
                    if this.size_drag.take().is_some() {
                        return;
                    }
                    let was_pressed = this.buttons & 1 != 0;
                    this.buttons &= !1;
                    if std::mem::take(&mut this.swallowed) || !was_pressed {
                        return;
                    }
                    let clicks = this.last_click;
                    this.mouse("mouseReleased", e.position, "left", clicks, &e.modifiers);
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if this.page_has_mouse() {
                        return;
                    }
                    this.buttons |= 2;
                    this.mouse("mousePressed", e.position, "right", 1, &e.modifiers);
                    if this.bounds.contains(&e.position) {
                        this.open_context_menu(e.position, cx);
                    }
                }))
                .on_mouse_up(MouseButton::Right, cx.listener(|this, e: &MouseUpEvent, _, _| {
                    let was_pressed = this.buttons & 2 != 0;
                    this.buttons &= !2;
                    if was_pressed {
                        this.mouse("mouseReleased", e.position, "right", 1, &e.modifiers);
                    }
                }))
                .on_mouse_up_out(MouseButton::Right, cx.listener(|this, e: &MouseUpEvent, _, _| {
                    let was_pressed = this.buttons & 2 != 0;
                    this.buttons &= !2;
                    if was_pressed {
                        this.mouse("mouseReleased", e.position, "right", 1, &e.modifiers);
                    }
                }))
                .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.history(-1);
                }))
                .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.history(1);
                }))
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                    if let Some(d) = this.size_drag {
                        let delta = e.position - d.start;
                        let (dx, dy) = (delta.x / px(1.0) / d.scale, delta.y / px(1.0) / d.scale);
                        let w = if d.x { (d.from.0 as f32 + dx).round().clamp(MIN_PAGE as f32, MAX_PAGE as f32) as u32 } else { d.from.0 };
                        let h = if d.y { (d.from.1 as f32 + dy).round().clamp(MIN_PAGE as f32, MAX_PAGE as f32) as u32 } else { d.from.1 };
                        this.drag_page_to((w, h), window.scale_factor().into());
                        cx.notify();
                        return;
                    }
                    if this.select_menu.is_some() || this.page_has_mouse() {
                        return;
                    }
                    // If a button was released outside the window, release the drag cleanly so
                    // text selection never gets stuck.
                    if this.buttons & 1 != 0 && e.pressed_button != Some(MouseButton::Left) {
                        this.buttons &= !1;
                        let clicks = this.last_click;
                        this.mouse("mouseReleased", e.position, "left", clicks, &e.modifiers);
                    }
                    let button = if this.buttons & 1 != 0 { "left" } else { "none" };
                    this.mouse("mouseMoved", e.position, button, 0, &e.modifiers);
                    if this.picking {
                        if this.bounds.contains(&e.position) {
                            this.pick_hover(this.page_point(e.position), cx);
                        } else if this.pick_box.take().is_some() {
                            this.pick_next = None;
                            cx.notify();
                        }
                    } else if this.bounds.contains(&e.position) {
                        let pt = this.page_point(e.position);
                        this.probe_cursor(pt, cx);
                    } else if this.cursor_probe.style != CursorStyle::Arrow {
                        this.cursor_probe.style = CursorStyle::Arrow;
                        cx.notify();
                    }
                }))
                .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                    if this.select_menu.is_some() || this.page_has_mouse() {
                        return;
                    }
                    let delta = e.delta.pixel_delta(px(WHEEL_LINE_PX));
                    let (x, y) = this.page_point(e.position);
                    // The element under the pointer changes as the page scrolls: look again once it has.
                    if this.picking {
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(120)).await;
                            let _ = this.update(cx, |this, cx| this.pick_hover((x, y), cx));
                        })
                        .detach();
                    }
                    let zoom = if this.own_size().is_none() { this.zoom(cx) } else { 1.0 };
                    let delta = point(delta.x / zoom, delta.y / zoom);
                    // Natural-scroll sign: the page moves with the fingers.
                    this.send("Input.dispatchMouseEvent", json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": -(delta.x / px(1.0)), "deltaY": -(delta.y / px(1.0)), "modifiers": cdp_modifiers(&e.modifiers) }));
                }))
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            this.update(cx, |this, cx| {
                                if !native {
                                    this.sync(bounds, scale, cx);
                                    return None;
                                }
                                this.show_native(bounds, window, cx);
                                Some((this.active()?.1.id.clone(), window.insert_hitbox(this.bounds, HitboxBehavior::Normal)))
                            })
                        },
                        move |bounds, page, window, cx| {
                            if native {
                                let Some((tab, hitbox)) = page else { return };
                                let keys = input_focus.is_focused(window) && !picking && !asks && !menu_open;
                                native::paint_still(window, page_rect(bounds, own), &hitbox);
                                native::mouse(window, hitbox, picking || asks);
                                native::keyboard(window, &tab, keys);
                                if let Some(pick) = pick_frac {
                                    outline_pick(page_rect(bounds, own), pick, accent, window);
                                }
                                return;
                            }
                            window.handle_input(&input_focus, ElementInputHandler::new(bounds, input_view.clone()), cx);
                            if let Some(image) = image {
                                let rect = page_rect(bounds, own);
                                let corners = if !undocked && own.is_none() {
                                    Corners { top_left: px(0.0), top_right: px(0.0), bottom_right: px(15.0), bottom_left: px(15.0) }
                                } else {
                                    Corners::default()
                                };
                                let _ = window.paint_image(rect, rect, corners, image, 0, false);
                                // The picked element's outline, over the page in the same paint.
                                if let Some(pick) = pick_frac {
                                    outline_pick(rect, pick, accent, window);
                                }
                            }
                        },
                    )
                    .size_full(),
                )
                .children(handles)
                .children(pick_box)
                .children(agent)
                .children(select_menu)
                .children(context_menu)
                .when_some(self.message.clone().filter(|_| !has_tab), |d, text| {
                    let failed = self.workspace.as_ref().is_some_and(|w| self.failed.contains(w));
                    d.child(
                        div().absolute().size_full().flex().flex_col().items_center().justify_center().gap_2().px_4().text_xs().text_color(c.muted)
                            .child(div().max_w(px(520.0)).text_center().child(text))
                            .when(failed, |d| {
                                d.child(
                                    crate::ui::kit::btn(c, "retry-browser", crate::ui::kit::Look::Primary, crate::ui::kit::Size::Md, true)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(w) = this.workspace.clone() {
                                                this.failed.remove(&w);
                                            }
                                            this.message = None;
                                            cx.notify();
                                        }))
                                        .child("Retry"),
                                )
                            }),
                    )
                })
                .into_any_element()
        };
        let loading = self.active().is_some_and(|(_, t)| t.loading);
        div()
            .size_full()
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                // Allow tab & reload/address shortcuts even while focus is in the address bar.
                if this.address.read(cx).focus_handle(cx).is_focused(window) {
                    if let Some(action) = tab_shortcut(&e.keystroke.key, &e.keystroke.modifiers, MAC) {
                        this.handle_tab_action(action, window, cx);
                        cx.stop_propagation();
                    } else if let Some(action) = nav_shortcut(&e.keystroke.key, &e.keystroke.modifiers, MAC) {
                        this.handle_nav_action(action, window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .child(self.render_tabs(show_all, active_workspace.as_deref(), &workspaces, c, dark, cx))
            .child(self.render_toolbar(c, cx))
            .children(more_menu)
            .children(downloads)
            .children(tab_menu)
            .children(bookmark_bar)
            .children(bookmark_list)
            .children(find_bar)
            .when(certs_off || self.cert_prompt, |d| d.child(
                div().flex_shrink_0().px_3().py_2().flex().flex_wrap().items_center().gap_2().text_size(T_XS).text_color(c.danger).bg(Hsla { a: 0.1, ..c.danger })
                    .child(if certs_off { "HTTPS certificate checks are off for all tabs in this workspace's browser for this browser session." } else { "Allow untrusted, expired or self-signed HTTPS certificates for all tabs in this workspace's browser? Only use this for sites you trust." })
                    .child(
                        div().id("tls-change").underline().cursor_pointer().when(self.cert_busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| if !this.cert_busy { this.set_invalid_certs(!certs_off, cx) }))
                            .child(if certs_off { "Enable certificate checks" } else { "Allow invalid certificates" }),
                    )
                    .when(!certs_off, |d| d.child(div().id("tls-cancel").underline().cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                        this.cert_prompt = false;
                        cx.notify();
                    })).child("Cancel")))
                    .child("Reload the page after changing this setting."),
            ))
            .when(picking, |d| d.child(div().flex_shrink_0().px_3().py_1().text_size(T_XS).text_color(c.accent).bg(Hsla { a: 0.12, ..c.accent }).child("Click an element to send it to the agent · Esc to cancel")))
            .when_some(notice, |d, t| d.child(div().flex_shrink_0().px_3().py_1().text_size(T_XS).text_color(c.fg).bg(c.raised).child(t)))
            .children(console)
            .child(div().flex_1().min_h_0().relative().when(!undocked, |d| d.rounded_b(px(11.0)).overflow_hidden())
                // White until a streamed page's first picture.
                .child(hole::background(if own.is_some() || native { c.app } else { hsla(0.0, 0.0, 1.0, 1.0) }, if undocked { Corners::default() } else { Corners { bottom_left: px(11.0), bottom_right: px(11.0), ..Default::default() } }))
                .child(body)
                .children(dialog)
                // Over the page: taking room for it would lay the page out twice for every load.
                .when(loading, |d| {
                    d.child(div().absolute().top_0().left_0().h(px(2.0)).w_full().bg(Hsla { a: 0.25, ..c.accent }).child(div().h_full().w_1_2().bg(c.accent)))
                }))
    }
}

/// Marks the part `pick` (fractions of left, top, right, bottom) of the page at `rect`.
fn outline_pick(rect: Bounds<Pixels>, [l, t, r, b]: [f32; 4], accent: Hsla, window: &mut Window) {
    let (w, h) = (rect.size.width, rect.size.height);
    let outline = Bounds::from_corners(point(rect.origin.x + w * l, rect.origin.y + h * t), point(rect.origin.x + w * r, rect.origin.y + h * b));
    window.paint_quad(fill(outline, Hsla { a: 0.18, ..accent }));
    window.paint_quad(gpui_kit::outline(outline, accent, BorderStyle::Solid));
}

#[cfg(test)]
mod tests {
    #[test]
    fn editing_shortcuts_per_platform() {
        let ctrl = Modifiers { control: true, ..Default::default() };
        let cmd = Modifiers { platform: true, ..Default::default() };
        let shift = |m: Modifiers| Modifiers { shift: true, ..m };
        for (key, want) in [("c", Shortcut::Copy), ("v", Shortcut::Paste), ("x", Shortcut::Edit("cut")), ("a", Shortcut::Edit("selectAll")), ("z", Shortcut::Edit("undo"))] {
            assert_eq!(edit_shortcut(key, &ctrl, false).as_ref(), Some(&want));
            assert_eq!(edit_shortcut(key, &cmd, true).as_ref(), Some(&want));
            assert_eq!(edit_shortcut(key, &cmd, false), None);
            assert_eq!(edit_shortcut(key, &ctrl, true), None);
            // AltGr (Ctrl+Alt) types characters.
            assert_eq!(edit_shortcut(key, &Modifiers { alt: true, ..ctrl }, false), None);
        }
        assert_eq!(edit_shortcut("y", &ctrl, false), Some(Shortcut::Edit("redo")));
        assert_eq!(edit_shortcut("z", &shift(ctrl), false), Some(Shortcut::Edit("redo")));
        assert_eq!(edit_shortcut("z", &shift(cmd), true), Some(Shortcut::Edit("redo")));
        assert_eq!(edit_shortcut("y", &cmd, true), None);
        assert_eq!(edit_shortcut("c", &shift(ctrl), false), None);
        assert_eq!(edit_shortcut("k", &ctrl, false), None);
    }

    use super::{AppState, OpenMode, OpenPlan, Shortcut, Tab, browsers_of, edit_shortcut, exact_tab, favicon_image, normalize_url, page_rect, plan_open_tab, related_tab, resolve_shown_workspace, shortcuts::cdp_key, visible_tab_groups};
    use gpui_kit::{Bounds, Modifiers, point, px, size};
    use std::collections::HashMap;

    #[test]
    fn related_tabs_match_by_site() {
        let tab = |id: &str, url: &str| Tab { id: id.into(), url: url.into(), ..Default::default() };
        let tabs = vec![tab("a", "http://127.0.0.1:5173/x"), tab("b", "https://example.com/docs/a"), tab("c", "https://www.example.com/docs/b/c")];
        assert_eq!(related_tab(&tabs, "http://localhost:5173/y").unwrap().id, "a");
        assert_eq!(related_tab(&tabs, "https://example.com/docs/b/d").unwrap().id, "c");
        assert!(related_tab(&tabs, "https://other.com/").is_none());
    }

    #[test]
    fn exact_tabs_match_normalized_pages() {
        let tab = |id: &str, url: &str| Tab { id: id.into(), url: url.into(), ..Default::default() };
        let tabs = vec![
            tab("root", "https://example.com/"),
            tab("docs", "https://example.com/docs/"),
            tab("search", "https://example.com/search?q=one"),
            tab("dev", "http://localhost:5173/app#top"),
            tab("file", "file:///Users/r/site/index.html#intro"),
            tab("blank", "about:blank"),
        ];
        assert_eq!(exact_tab(&tabs, "https://example.com").unwrap().id, "root");
        assert_eq!(exact_tab(&tabs, "https://example.com/#hero").unwrap().id, "root");
        assert_eq!(exact_tab(&tabs, "https://example.com/docs").unwrap().id, "docs");
        assert_eq!(exact_tab(&tabs, "https://EXAMPLE.COM:443/docs#install").unwrap().id, "docs");
        assert_eq!(exact_tab(&tabs, "http://localhost:5173/app/").unwrap().id, "dev");
        assert_eq!(exact_tab(&tabs, "file:///Users/r/site/index.html").unwrap().id, "file");
        assert_eq!(exact_tab(&tabs, "https://example.com/search/?q=one#results").unwrap().id, "search");
        assert!(exact_tab(&tabs, "https://example.com/search?q=two").is_none());
        assert!(exact_tab(&tabs, "https://example.com/search").is_none());
        assert!(exact_tab(&tabs, "https://example.com/other").is_none());
        assert!(exact_tab(&tabs, "file:///Users/r/site/about.html").is_none());
        assert!(exact_tab(&tabs, "about:blank").is_none());
    }

    #[test]
    fn plan_open_tab_reuses_exact_or_falls_back() {
        let tab = |id: &str, url: &str| Tab { id: id.into(), url: url.into(), ..Default::default() };
        let tabs = vec![tab("a", "https://example.com/docs/"), tab("blank", "about:blank")];
        assert_eq!(plan_open_tab(&tabs, Some("blank"), "https://example.com/docs#sec", OpenMode::ReuseExact), OpenPlan::Focus("a".into()));
        assert_eq!(plan_open_tab(&tabs, Some("blank"), "https://example.com/other", OpenMode::ReuseExact), OpenPlan::New);
        assert_eq!(plan_open_tab(&tabs, Some("blank"), "https://example.com/docs?q=1", OpenMode::ReuseExact), OpenPlan::New);
        assert_eq!(plan_open_tab(&tabs, Some("blank"), "https://example.com/other", OpenMode::ReuseSite), OpenPlan::TakeOver(tabs[0].clone()));
        assert_eq!(plan_open_tab(&tabs, Some("blank"), "https://other.com", OpenMode::ReuseSite), OpenPlan::Blank("blank".into()));
        assert_eq!(plan_open_tab(&tabs, Some("blank"), "https://example.com/docs/", OpenMode::NewTab), OpenPlan::New);
    }

    #[test]
    fn urls_are_normalized() {
        assert_eq!(normalize_url("localhost:5173/x"), "http://localhost:5173/x");
        assert_eq!(normalize_url("example.com"), "https://example.com");
        assert_eq!(normalize_url("https://a.b/c"), "https://a.b/c");
        assert_eq!(normalize_url("about:blank"), "about:blank");
        assert_eq!(normalize_url("two words"), "https://www.google.com/search?q=two%20words");
    }

    #[test]
    fn keys_map_to_physical_codes() {
        assert_eq!(cdp_key("left", None), ("ArrowLeft".to_string(), "ArrowLeft".to_string(), 37));
        assert_eq!(cdp_key("a", Some("A")), ("A".to_string(), "KeyA".to_string(), 65));
        assert_eq!(cdp_key(".", Some(".")), (".".to_string(), "Period".to_string(), 190));
    }

    #[test]
    fn a_sized_page_fits_the_panel_without_growing() {
        let panel = Bounds::new(point(px(100.0), px(50.0)), size(px(600.0), px(800.0)));
        assert_eq!(page_rect(panel, None), panel);
        // A phone fits whole: nothing is scaled up, and it's centered.
        let phone = page_rect(panel, Some((390, 700)));
        assert_eq!(phone.size, size(px(390.0), px(700.0)));
        assert_eq!(phone.origin.x, px(100.0 + (600.0 - 390.0) / 2.0));
        // A wide page shrinks to the room it has.
        let wide = page_rect(panel, Some((1200, 800)));
        assert!(wide.size.width < px(600.0) && wide.size.width > px(500.0));
        assert!((wide.size.width / wide.size.height - 1.5).abs() < 0.01);
    }

    #[test]
    fn favicons_decode_from_data_urls() {
        use base64::Engine;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png.into_inner()));
        assert!(favicon_image(&url, true).is_some());
        assert!(favicon_image("data:image/png;base64,AAAA", false).is_none());
        assert!(favicon_image("nope", false).is_none());
    }

    #[test]
    fn overview_shows_all_tabs_and_workspace_view_limits_to_active() {
        let tab = |id: &str| Tab { id: id.into(), url: "https://example.com".into(), title: id.into(), ..Default::default() };
        let workspaces: Vec<(String, String)> = vec![("ws-a".into(), "Alpha".into()), ("ws-b".into(), "Beta".into()), ("ws-c".into(), "Gamma".into())];
        let ids: Vec<String> = workspaces.iter().map(|(id, _)| id.clone()).collect();
        let mut tabs = HashMap::new();
        tabs.insert("ws-a".into(), vec![tab("a1")]);
        tabs.insert("ws-b".into(), vec![tab("b1"), tab("b2")]);
        tabs.insert("ws-c".into(), vec![]);

        // Overview shows every workspace with open tabs, regardless of active workspace.
        let all = visible_tab_groups(true, Some("ws-a"), &workspaces, &tabs);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, "ws-a");
        assert_eq!(all[1].0, "ws-b");
        assert_eq!(all[1].2.len(), 2);

        // Workspace view limits visible tabs to the active workspace only.
        let only_a = visible_tab_groups(false, Some("ws-a"), &workspaces, &tabs);
        assert_eq!(only_a.len(), 1);
        assert_eq!(only_a[0].0, "ws-a");

        // Workspace view always follows the active workspace.
        assert_eq!(resolve_shown_workspace(false, Some("ws-b"), Some("ws-a"), &ids, &tabs).as_deref(), Some("ws-a"));

        // Overview keeps the user's selected tab workspace even when active workspace changes,
        // and falls back to a workspace with tabs if the current workspace runs out of tabs.
        assert_eq!(resolve_shown_workspace(true, Some("ws-b"), Some("ws-a"), &ids, &tabs).as_deref(), Some("ws-b"));
        assert_eq!(resolve_shown_workspace(true, Some("ws-c"), Some("ws-a"), &ids, &tabs).as_deref(), Some("ws-a"));
        assert_eq!(resolve_shown_workspace(true, Some("ws-c"), Some("ws-c"), &ids, &tabs).as_deref(), Some("ws-a"));
    }

    #[test]
    fn pinned_tabs_come_first_and_go_back_to_their_place() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let listed = ids(&["a", "b", "c", "d"]);
        let mut tabs: Vec<Tab> = listed.iter().map(|id| Tab { id: id.clone(), ..Default::default() }).collect();
        let order = |tabs: &[Tab]| tabs.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        super::order_tabs(&mut tabs, &ids(&["d", "b"]), &listed);
        assert_eq!(order(&tabs), ids(&["d", "b", "a", "c"]));
        super::order_tabs(&mut tabs, &ids(&["b"]), &listed);
        assert_eq!(order(&tabs), ids(&["b", "a", "c", "d"]));
    }

    #[test]
    fn every_groups_pinned_tabs_lead_the_strip() {
        let tab = |id: &str| Tab { id: id.into(), ..Default::default() };
        let group = |ws: &str, ids: &[&str]| (ws.to_string(), ws.to_string(), ids.iter().map(|id| tab(id)).collect::<Vec<_>>());
        let strip = super::strip_order(vec![group("one", &["a", "b"]), group("two", &["c", "d"])], &["c".to_string(), "b".to_string()]);
        let order: Vec<_> = strip.iter().map(|(ws, _, t)| format!("{ws}:{}", t.id)).collect();
        assert_eq!(order, ["two:c", "one:b", "one:a", "two:d"]);
    }

    #[test]
    fn pages_open_on_this_machine_while_another_ones_tab_shows() {
        let front = || Some("ws-a".to_string());
        assert_eq!(super::own_workspace(Some("ws-b"), front()).as_deref(), Some("ws-b"));
        assert_eq!(super::own_workspace(Some("peer|ws-x"), front()).as_deref(), Some("ws-a"));
        assert_eq!(super::own_workspace(None, front()).as_deref(), Some("ws-a"));
        assert_eq!(super::own_workspace(Some("peer|ws-x"), None), None);
    }

    #[test]
    fn a_thread_without_a_project_has_its_browser_shown() {
        let tab = |id: &str| Tab { id: id.into(), ..Default::default() };
        let mut s = AppState::new();
        let no_project = s.ensure_no_project_workspace();
        let shown = |s: &AppState, show_all, current: Option<&str>, tabs: &HashMap<String, Vec<Tab>>| {
            let (workspaces, front) = browsers_of(s);
            let ids: Vec<String> = workspaces.iter().map(|(id, _)| id.clone()).collect();
            let shown = resolve_shown_workspace(show_all, current, front.as_deref(), &ids, tabs);
            let groups = visible_tab_groups(show_all, shown.as_deref(), &workspaces, tabs);
            (shown, groups.into_iter().map(|(id, ..)| id).collect::<Vec<_>>())
        };
        // No project is open: its browser is the panel's, before an agent has a tab there too.
        let mut tabs = HashMap::new();
        assert_eq!(shown(&s, true, None, &tabs).0.as_ref(), Some(&no_project));
        tabs.insert(no_project.clone(), vec![tab("agent")]);
        assert_eq!(shown(&s, false, None, &tabs), (Some(no_project.clone()), vec![no_project.clone()]));

        // Beside a project's: the agent went to a page, so its tab is in front, and stays.
        let project = s.create_workspace("api", "/tmp/api");
        tabs.insert(project.clone(), vec![tab("mine")]);
        let (front, groups) = shown(&s, true, Some(&no_project), &tabs);
        assert_eq!(front.as_ref(), Some(&no_project));
        assert!(groups.len() == 2 && groups.contains(&no_project) && groups.contains(&project));
        // The project's own view has only the project's.
        assert_eq!(shown(&s, false, Some(&no_project), &tabs), (Some(project.clone()), vec![project]));
    }

    #[test]
    fn select_probe_decision_prevents_stale_popups_and_double_release() {
        use super::{SelectProbeAction, decide_select_probe};
        // Normal non-select click: ignored (mousePressed/Released already dispatched once).
        assert_eq!(decide_select_probe(false, true, true, true), SelectProbeAction::Ignore);
        assert_eq!(decide_select_probe(false, true, true, false), SelectProbeAction::Ignore);
        // Select hit while user still holds button: opens menu and balances the press once.
        assert_eq!(decide_select_probe(true, true, true, true), SelectProbeAction::Open { release_button: true });
        // Select hit after user already released: opens menu without sending a duplicate release.
        assert_eq!(decide_select_probe(true, true, true, false), SelectProbeAction::Open { release_button: false });
        // Stale probe after a newer click or tab switch: ignored.
        assert_eq!(decide_select_probe(true, false, true, false), SelectProbeAction::Ignore);
        assert_eq!(decide_select_probe(true, true, false, false), SelectProbeAction::Ignore);
    }

    #[test]
    fn decoder_queue_pipelines_and_accounts_acks_exactly() {
        use super::DecoderQueue;
        let mut q = DecoderQueue::default();
        let mut acks = 0usize;

        // 1. Idle push: wakes worker and acks immediately (1-frame pipelining).
        let (wake, ack) = q.push(vec![1]);
        assert!(wake && ack);
        acks += usize::from(ack);
        let (f1, pop_ack) = q.pop().unwrap();
        assert_eq!(f1, vec![1]);
        assert!(!pop_ack, "already acked on idle push");

        // 2. While busy: first pending frame holds backpressure (no ack yet).
        let (wake, ack) = q.push(vec![2]);
        assert!(!wake && !ack);

        // 3. Second frame while still busy supersedes [2] and acks the dropped frame.
        let (wake, ack) = q.push(vec![3]);
        assert!(!wake && ack);
        acks += usize::from(ack);

        // 4. Worker finishes [1] and pops newest [3], acking [3] as decode starts.
        let (f3, pop_ack) = q.pop().unwrap();
        assert_eq!(f3, vec![3]);
        assert!(pop_ack);
        acks += usize::from(pop_ack);

        // 5. Queue empty -> transitions back to idle.
        assert!(q.pop().is_none());
        assert_eq!(acks, 3, "every pushed frame accounted for 1:1");

        // 6. Closing drops pending and ignores further pushes.
        let (wake, _) = q.push(vec![4]);
        assert!(wake);
        q.close();
        assert!(q.pop().is_none());
        assert_eq!(q.push(vec![5]), (false, false));
    }

    #[test]
    fn decode_produces_correct_bgra_pixels_and_orientation() {
        // Top half pure red (255, 0, 0), bottom half pure blue (0, 0, 255).
        let mut rgb = image::RgbImage::new(32, 32);
        for (x, y, p) in rgb.enumerate_pixels_mut() {
            let _ = x;
            *p = if y < 16 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) };
        }
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&rgb)
            .unwrap();
        let jpeg = jpeg.into_inner();

        for (name, img) in [
            ("decode", super::decode(&jpeg).expect("decode")),
            ("decode_zune", super::decode_zune(&jpeg).expect("decode_zune")),
        ] {
            let sz = img.size(0);
            assert_eq!((sz.width.0, sz.height.0), (32, 32), "{name} size");
            let bytes = img.as_bytes(0).unwrap();
            // Sample inside top-red region (y=4, x=16): BGRA should be [~0, ~0, ~255, 255].
            let top = (4 * 32 + 16) * 4;
            assert!(bytes[top] < 20 && bytes[top + 1] < 20 && bytes[top + 2] > 235 && bytes[top + 3] == 255,
                "{name} top pixel BGRA = {:?}", &bytes[top..top + 4]);
            // Sample inside bottom-blue region (y=28, x=16): BGRA should be [~255, ~0, ~0, 255].
            let bot = (28 * 32 + 16) * 4;
            assert!(bytes[bot] > 235 && bytes[bot + 1] < 20 && bytes[bot + 2] < 20 && bytes[bot + 3] == 255,
                "{name} bottom pixel BGRA = {:?}", &bytes[bot..bot + 4]);
        }
    }

    #[gpui_kit::test]
    fn browser_panel_releases_replaced_and_hidden_images_from_atlas(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext;
        use std::sync::Arc;

        cx.update(gpui_kit::init);
        let state = cx.new(|_| crate::model::AppState::default());
        let (panel, vcx) = cx.add_window_view(move |window, cx| super::BrowserPanel::new(state, window, cx));

        let make_frame = |val: u8| {
            let img = image::RgbaImage::from_raw(16, 16, vec![val; 16 * 16 * 4]).unwrap();
            Arc::new(gpui_kit::RenderImage::new(smallvec::smallvec![image::Frame::new(img)]))
        };
        let f1 = make_frame(10);
        let f2 = make_frame(20);

        // Draw frame 1: uploaded to the window's sprite atlas.
        let latest = panel.read_with(vcx, |p, _| p.latest.clone());
        *latest.lock() = Some(f1.clone());
        panel.update(vcx, |_, cx| cx.notify());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(window.has_image_atlas_entry(&f1), "frame 1 should be in atlas");
        });

        // Draw frame 2: frame 1 must be evicted from the atlas when replaced.
        *latest.lock() = Some(f2.clone());
        panel.update(vcx, |_, cx| cx.notify());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(!window.has_image_atlas_entry(&f1), "replaced frame 1 must be dropped from atlas");
            assert!(window.has_image_atlas_entry(&f2), "frame 2 should be in atlas");
        });

        // Hide the panel: frame 2 must be evicted from the atlas immediately.
        vcx.update(|window, cx| {
            panel.update(cx, |p, cx| p.set_visible(false, window, cx));
            assert!(!window.has_image_atlas_entry(&f2), "hidden panel must drop shown frame from atlas");
        });
    }

    /// A panel of `ws` with one tab in front, "t".
    fn panel_with_tab(ws: &str, cx: &mut gpui_kit::TestAppContext) -> gpui_kit::Entity<super::BrowserPanel> {
        use gpui_kit::AppContext;
        cx.update(gpui_kit::init);
        let state = cx.new(|_| crate::model::AppState::default());
        let (panel, vcx) = cx.add_window_view(move |window, cx| super::BrowserPanel::new(state, window, cx));
        let tabs = serde_json::from_value(serde_json::json!([{"id": "t", "url": "https://a.dev/", "title": "A"}])).unwrap();
        panel.update(vcx, |p, _| {
            p.workspace = Some(ws.to_string());
            p.tabs.insert(ws.to_string(), tabs);
            p.active_tab.insert(ws.to_string(), "t".to_string());
        });
        panel
    }

    #[gpui_kit::test]
    fn a_page_of_this_machine_is_fitted_while_another_has_its_size(cx: &mut gpui_kit::TestAppContext) {
        let panel = panel_with_tab("w", cx);
        panel.update(cx, |p, _| {
            // An agent's size, then a watching machine's over it, which moves on and leaves.
            p.size_told("t", Some((1280, 720)), false, false);
            p.size_told("t", Some((500, 900)), true, false);
            assert_eq!(p.own_size(), Some((500, 900)));
            p.size_told("t", Some((520, 900)), true, false);
            assert_eq!(p.own_size(), Some((520, 900)));
            p.size_told("t", None, false, false);
            assert_eq!(p.own_size(), Some((520, 900)), "the agent let go of its own");
            p.size_told("t", None, true, false);
            assert_eq!(p.own_size(), None);
        });
    }

    #[gpui_kit::test]
    fn another_machines_page_is_this_panels_again_once_it_is_resized(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{px, size};
        let panel = panel_with_tab("peer|w", cx);
        let (room, wider) = (size(px(600.0), px(800.0)), size(px(640.0), px(800.0)));
        panel.update(cx, |p, _| {
            // A third machine has it: fitted here, while that one resizes too.
            p.size_told("t", Some((1300, 800)), true, true);
            p.keep_held("t", true, room);
            p.size_told("t", Some((1310, 800)), true, true);
            p.keep_held("t", true, room);
            assert_eq!(p.own_size(), Some((1310, 800)));
            p.keep_held("t", true, wider);
            assert_eq!(p.own_size(), None);
            // It leaves, or this panel comes back to the tab, or its user sizes the page.
            p.size_told("t", Some((1300, 800)), true, true);
            p.size_told("t", None, false, true);
            assert_eq!(p.own_size(), None);
            p.size_told("t", Some((1300, 800)), true, true);
            p.keep_held("t", false, room);
            assert_eq!(p.own_size(), None);
            p.size_told("t", Some((1300, 800)), true, true);
            p.take_size_back();
            assert_eq!(p.own_size(), None);
            // An agent's stays, as before, and one tells from the other.
            p.size_told("t", Some((375, 812)), false, true);
            p.keep_held("t", true, wider);
            assert_eq!(p.own_size(), Some((375, 812)));
            p.size_told("t", Some((1300, 800)), true, true);
            p.size_told("t", None, false, true);
            assert_eq!(p.own_size(), None);
        });
    }

    fn make_test_jpeg(w: u32, h: u32, quality: u8) -> Vec<u8> {
        let mut img = image::RgbImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            // Mix smooth gradients + high-frequency stripes (like text/cards) for realistic JPEG size.
            let stripe = if (y / 16) % 2 == 0 && (x % 7) < 3 { 40u8 } else { 0u8 };
            *p = image::Rgb([
                ((x * 255 / w.max(1)) as u8).saturating_add(stripe),
                ((y * 255 / h.max(1)) as u8).saturating_add(stripe),
                (((x ^ y) & 0xff) as u8).saturating_sub(stripe),
            ]);
        }
        let mut out = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
            .encode_image(&img)
            .unwrap();
        out.into_inner()
    }

    #[test]
    #[ignore = "performance measurement"]
    fn bench_decode_and_capture() {
        use std::time::Instant;
        for (label, w, h) in [("1x 1200x800", 1200, 800), ("2x 2400x1600", 2400, 1600)] {
            let jpeg = make_test_jpeg(w, h, 80);
            let mut total = Vec::new();
            let mut step_jpeg = Vec::new();
            let mut step_rgba = Vec::new();
            let mut step_swap = Vec::new();
            let mut step_wrap = Vec::new();
            let mut step_cap = Vec::new();
            // Warmup
            let _ = super::decode(&jpeg).unwrap();
            for _ in 0..10 {
                let t0 = Instant::now();
                super::super::capture::offer_encoded(super::super::capture::Source::Browser, &jpeg);
                let t1 = Instant::now();
                let dyn_img = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
                let t2 = Instant::now();
                let mut rgba = dyn_img.into_rgba8();
                let t3 = Instant::now();
                for pixel in rgba.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                let t4 = Instant::now();
                let img = std::sync::Arc::new(gpui_kit::RenderImage::new(smallvec::smallvec![image::Frame::new(rgba)]));
                let t5 = Instant::now();
                std::hint::black_box(&img);
                step_cap.push((t1 - t0).as_secs_f64() * 1000.0);
                step_jpeg.push((t2 - t1).as_secs_f64() * 1000.0);
                step_rgba.push((t3 - t2).as_secs_f64() * 1000.0);
                step_swap.push((t4 - t3).as_secs_f64() * 1000.0);
                step_wrap.push((t5 - t4).as_secs_f64() * 1000.0);
                total.push((t5 - t0).as_secs_f64() * 1000.0);
            }
            let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
            println!(
                "BEFORE {label:<14} ({:5.1} KB): total={:6.2}ms [cap={:.2} jpeg_rgb={:.2} to_rgba={:.2} rb_swap={:.2} wrap={:.2}]",
                jpeg.len() as f64 / 1024.0,
                avg(&total), avg(&step_cap), avg(&step_jpeg), avg(&step_rgba), avg(&step_swap), avg(&step_wrap)
            );
        }
        if let Ok(jpeg) = std::fs::read("/tmp/winfer-bench-2x.jpg") {
            let mut total = Vec::new();
            let _ = super::decode(&jpeg).unwrap();
            for _ in 0..20 {
                let bytes = jpeg.clone();
                let t0 = Instant::now();
                let img = super::decode(&bytes).unwrap();
                super::super::capture::offer_encoded_owned(super::super::capture::Source::Browser, bytes);
                std::hint::black_box(&img);
                total.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
            println!(
                "AFTER real-chrome-2x ({:5.1} KB): total={:6.2}ms",
                jpeg.len() as f64 / 1024.0,
                avg(&total)
            );
        }
        for (label, w, h) in [("1x 1200x800", 1200, 800), ("2x 2400x1600", 2400, 1600)] {
            let jpeg = make_test_jpeg(w, h, 80);
            let mut total = Vec::new();
            let _ = super::decode(&jpeg).unwrap();
            for _ in 0..10 {
                let bytes = jpeg.clone();
                let t0 = Instant::now();
                let img = super::decode(&bytes).unwrap();
                super::super::capture::offer_encoded_owned(super::super::capture::Source::Browser, bytes);
                std::hint::black_box(&img);
                total.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
            println!(
                "AFTER {label:<14} ({:5.1} KB): total={:6.2}ms",
                jpeg.len() as f64 / 1024.0,
                avg(&total)
            );
        }
    }

    #[gpui_kit::test]
    #[ignore = "performance measurement"]
    fn bench_ui_frame_draw(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext;
        use std::sync::Arc;
        use std::time::Instant;

        cx.update(gpui_kit::init);
        let state = cx.new(|_| crate::model::AppState::default());
        let (panel, vcx) = cx.add_window_view(move |window, cx| super::BrowserPanel::new(state, window, cx));
        // Pre-populate 30 decoded frames (1200x800 BGRA).
        let frames: Vec<Arc<gpui_kit::RenderImage>> = (0..30)
            .map(|i| {
                let buf = vec![(i * 7) as u8; 1200 * 800 * 4];
                let img = image::RgbaImage::from_raw(1200, 800, buf).unwrap();
                Arc::new(gpui_kit::RenderImage::new(smallvec::smallvec![image::Frame::new(img)]))
            })
            .collect();
        // Warmup draw.
        vcx.update(|window, cx| { let _ = window.draw(cx); });
        let mut draw_ms = Vec::new();
        for frame in &frames {
            let latest = panel.read_with(vcx, |p, _| p.latest.clone());
            *latest.lock() = Some(frame.clone());
            let t0 = Instant::now();
            panel.update(vcx, |_, cx| cx.notify());
            vcx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            draw_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        draw_ms.sort_by(|a, b| a.total_cmp(b));
        let avg = draw_ms.iter().sum::<f64>() / draw_ms.len() as f64;
        let p50 = draw_ms[draw_ms.len() / 2];
        let p95 = draw_ms[(draw_ms.len() * 95) / 100];
        println!("UI thread BrowserPanel frame draw+atlas (1200x800, n=30): avg={avg:6.2}ms  p50={p50:6.2}ms  p95={p95:6.2}ms  max={:6.2}ms", draw_ms.last().unwrap());
    }
}
