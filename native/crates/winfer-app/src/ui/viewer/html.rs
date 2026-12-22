//! Rendered HTML files and videos: a wry webview placed over the viewer's body. The page and the
//! files next to it (styles, scripts, images, media) come from disk (or over Winfer Connect for
//! remote files) through the `winferfile` protocol, limited to the page's own folder; web links
//! open in the system browser.

use super::{Content, ViewerPanel, expand, extension, percent_decode, video};
use crate::theme::Colors;
use crate::ui::web_views;
use base64::Engine as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use parking_lot::Mutex;
use serde_json::json;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use winfer_core::connect_files;
use wry::{NewWindowResponse, Rect, RequestAsyncResponder, WebView, WebViewBuilder, dpi};

const SCHEME: &str = "winferfile";
const REMOTE_PREFIX: &str = "/__remote__/";

/// The main window's raw handle, so the webview can be built while nothing borrows the window.
struct ParentWindow(wry::raw_window_handle::RawWindowHandle);

impl wry::raw_window_handle::HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<wry::raw_window_handle::WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        // SAFETY: taken from the live window right before the synchronous build (see the plugin host).
        Ok(unsafe { wry::raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

/// Sends clicks on links to other sites to the host instead of navigating the viewer away.
const LINKS_JS: &str = r#"document.addEventListener('click', function (e) {
  if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
  var a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
  if (!a) return;
  var u;
  try { u = new URL(a.href, location.href); } catch (_) { return; }
  if (u.protocol === 'mailto:' || ((u.protocol === 'http:' || u.protocol === 'https:') && u.origin !== location.origin)) {
    e.preventDefault();
    window.ipc.postMessage(u.href);
  }
});"#;

#[derive(Clone, Debug)]
enum HtmlRoot {
    Local(PathBuf),
    Remote { peer: String, dir: String },
}

impl HtmlRoot {
    /// A chat's `show_html` page: no links out, no navigating away, the sandbox's policy on every
    /// response (on top of the one in the page).
    fn sandboxed(&self) -> bool {
        matches!(self, Self::Local(dir) if crate::ui::media::is_chat_page_dir(dir))
    }
}

/// Whether a page in `root` may navigate to `url`: anywhere, except for a chat's page, which stays
/// on its own folder's files.
fn may_navigate(root: &HtmlRoot, url: &str) -> bool {
    if !root.sandboxed() {
        return true;
    }
    let HtmlRoot::Local(dir) = root else { return false };
    let Some(path) = url.strip_prefix(&origin()) else { return url == "about:blank" };
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.clone());
    file_for(path).and_then(|f| f.canonicalize().ok()).is_some_and(|f| f.starts_with(dir))
}

impl Default for HtmlRoot {
    fn default() -> Self {
        Self::Local(PathBuf::new())
    }
}

#[derive(Default)]
pub(super) struct HtmlView {
    webview: Option<WebView>,
    starting: bool,
    failed: Option<String>,
    /// The folder the protocol serves from: the shown page's.
    root: Arc<Mutex<HtmlRoot>>,
    /// The page and modification time the webview shows.
    pub(super) loaded: Option<(String, u64)>,
    bounds: Bounds<Pixels>,
    /// Last observed window DPI scale factor.
    scale_factor: f32,
    /// The bounds and DPI scale factor the webview was last given.
    placed: Option<(Bounds<Pixels>, u32)>,
    /// Whether the viewer is on screen with nothing drawn over it (set by the root view).
    allowed: bool,
    visible: bool,
    /// The window the webview is (or is being) built in: the viewer can move to a window of its own.
    host: Option<WindowId>,
    /// Counts the webviews started, so one built for a window the viewer has left since is dropped.
    build: u64,
}

pub(super) fn is_html(path: &str) -> bool {
    matches!(extension(path).as_str(), "html" | "htm" | "xhtml")
}

/// The protocol's origin (wry maps custom protocols to `http://<name>.localhost` on Windows).
fn origin() -> String {
    if cfg!(any(target_os = "windows", target_os = "android")) { format!("http://{SCHEME}.localhost") } else { format!("{SCHEME}://localhost") }
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encode_remote_url_path(peer: &str, remote_path: &str) -> String {
    let normalized = remote_path.replace('\\', "/");
    let stripped = normalized.trim_start_matches('/');
    let encoded: Vec<String> = stripped.split('/').map(percent_encode_segment).collect();
    format!("{REMOTE_PREFIX}{peer}/{}", encoded.join("/"))
}

/// Decodes a `/__remote__/<peer>/<path>` URI path back into `(peer, remote_path)`.
fn remote_for(uri_path: &str) -> Option<(String, String)> {
    let rest = uri_path.strip_prefix(REMOTE_PREFIX)?;
    let (peer, raw) = rest.split_once('/')?;
    if peer.is_empty() || raw.is_empty() {
        return None;
    }
    let decoded = percent_decode(raw);
    let bytes = decoded.as_bytes();
    let path = if bytes.len() >= 2 && bytes[1] == b':' {
        decoded
    } else {
        format!("/{decoded}")
    };
    Some((peer.to_string(), path))
}

/// A page's URL; a video's is that of its player page.
fn page_url(doc: &str) -> Option<String> {
    let query = if video::is_video(doc) { format!("?{}", video::PLAYER) } else { String::new() };
    match connect_files::split_doc(doc) {
        (Some(peer), rpath) => Some(format!("{}{}{query}", origin(), encode_remote_url_path(peer, rpath))),
        (None, local) => url::Url::from_file_path(expand(local)).ok().map(|u| format!("{}{}{query}", origin(), u.path())),
    }
}

/// The file a protocol URL path names (percent-decoded, drive letters kept on Windows).
fn file_for(uri_path: &str) -> Option<PathBuf> {
    url::Url::parse(&format!("file://{uri_path}")).ok()?.to_file_path().ok()
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("xhtml") => "application/xhtml+xml",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "text/javascript; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("bmp") => "image/bmp",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("pdf") => "application/pdf",
        Some("wasm") => "application/wasm",
        Some("txt" | "md" | "csv") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml",
        _ => "application/octet-stream",
    }
}

fn respond(mime: &str, status: u16, body: Vec<u8>) -> wry::http::Response<Cow<'static, [u8]>> {
    wry::http::Response::builder().status(status).header("Content-Type", mime).header("Cache-Control", "no-store").body(Cow::Owned(body)).unwrap()
}

/// Serves a local file under `root`, or the part of it a `Range` header asks for; anything outside
/// it (`..`, symlinks out) is refused.
fn serve(root: &Path, uri_path: &str, query: Option<&str>, range: Option<&str>) -> wry::http::Response<Cow<'static, [u8]>> {
    let Some(file) = file_for(uri_path).and_then(|f| f.canonicalize().ok()) else {
        return respond("text/plain", 404, b"Not found".to_vec());
    };
    if !root.canonicalize().is_ok_and(|r| file.starts_with(r)) {
        return respond("text/plain", 403, b"Outside the page's folder".to_vec());
    }
    if query == Some(video::PLAYER) && video::is_video(&file.to_string_lossy()) {
        return respond("text/html; charset=utf-8", 200, video::player_page(uri_path).into_bytes());
    }
    let served = match range {
        Some(range) => video::serve_range(&file, mime_for(&file), range),
        None => std::fs::read(&file).map(|bytes| respond(mime_for(&file), 200, bytes)),
    };
    served.unwrap_or_else(|e| respond("text/plain", 404, e.to_string().into_bytes()))
}

/// Parses a direct `bytes=start-end` or `bytes=start-` range (not suffix ranges).
fn parse_direct_range(header: &str) -> Option<(u64, Option<u64>)> {
    let (from, to) = header.trim().strip_prefix("bytes=")?.split(',').next()?.trim().split_once('-')?;
    if from.is_empty() {
        return None;
    }
    let start: u64 = from.parse().ok()?;
    let end = if to.is_empty() { None } else { Some(to.parse().ok()?) };
    Some((start, end))
}

fn serve_remote_async(
    peer: String,
    dir: String,
    uri_path: String,
    query: Option<String>,
    range: Option<String>,
    responder: RequestAsyncResponder,
) {
    let Some((req_peer, req_path)) = remote_for(&uri_path) else {
        responder.respond(respond("text/plain", 404, b"Not found".to_vec()));
        return;
    };
    if req_peer != peer {
        responder.respond(respond("text/plain", 403, b"Outside the page's folder".to_vec()));
        return;
    }
    if query.as_deref() == Some(video::PLAYER) && video::is_video(&req_path) {
        responder.respond(respond("text/html; charset=utf-8", 200, video::player_page(&uri_path).into_bytes()));
        return;
    }
    let mime = mime_for(Path::new(&req_path));
    tauri::async_runtime::spawn(async move {
        let reply = if let Some(range_hdr) = range {
            serve_remote_range(&peer, &dir, &req_path, mime, &range_hdr).await
        } else {
            match connect_files::call(&peer, "read_bytes", json!({ "path": req_path, "root": dir })).await {
                Ok(v) => match v["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) {
                    Some(bytes) => respond(mime, 200, bytes),
                    None => respond("text/plain", 500, b"Invalid response".to_vec()),
                },
                Err(e) if e.contains("Outside") => respond("text/plain", 403, e.into_bytes()),
                Err(e) => respond("text/plain", 404, e.into_bytes()),
            }
        };
        responder.respond(reply);
    });
}

async fn serve_remote_range(peer: &str, dir: &str, path: &str, mime: &str, header: &str) -> wry::http::Response<Cow<'static, [u8]>> {
    let (start, want_len) = match parse_direct_range(header) {
        Some((s, Some(e))) if e >= s => (s, (e - s + 1).min(video::CHUNK)),
        Some((_, Some(_))) => return respond("text/plain", 416, Vec::new()),
        Some((s, None)) => (s, video::CHUNK),
        None => {
            // Suffix range (e.g. `bytes=-500`): ask size first.
            let Ok(st) = connect_files::call(peer, "stat", json!({ "path": path })).await else {
                return respond("text/plain", 404, b"Not found".to_vec());
            };
            let total = st["size"].as_u64().unwrap_or(0);
            let Some((s, e)) = video::byte_range(header, total) else {
                return wry::http::Response::builder()
                    .status(416)
                    .header("Content-Type", mime)
                    .header("Content-Range", format!("bytes */{total}"))
                    .body(Cow::Owned(Vec::new()))
                    .unwrap();
            };
            (s, e - s + 1)
        }
    };
    let res = connect_files::call(peer, "read_bytes", json!({ "path": path, "root": dir, "offset": start, "len": want_len })).await;
    let Ok(v) = res else {
        let err = res.unwrap_err();
        let status = if err.contains("Outside") { 403 } else { 404 };
        return respond("text/plain", status, err.into_bytes());
    };
    let total = v["size"].as_u64().unwrap_or(0);
    let Some(bytes) = v["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) else {
        return respond("text/plain", 500, b"Invalid response".to_vec());
    };
    if total == 0 || start >= total || bytes.is_empty() {
        return wry::http::Response::builder()
            .status(416)
            .header("Content-Type", mime)
            .header("Content-Range", format!("bytes */{total}"))
            .body(Cow::Owned(Vec::new()))
            .unwrap();
    }
    let end = start + bytes.len() as u64 - 1;
    wry::http::Response::builder()
        .status(206)
        .header("Content-Type", mime)
        .header("Cache-Control", "no-store")
        .header("Accept-Ranges", "bytes")
        .header("Content-Range", format!("bytes {start}-{end}/{total}"))
        .header("Content-Length", bytes.len())
        .body(Cow::Owned(bytes))
        .unwrap()
}

impl ViewerPanel {
    /// The page the webview should show: a video, or an HTML file rendered (not its source,
    /// editor, diff, or while browsing remote files).
    fn wanted_html(&self) -> Option<(String, u64)> {
        if self.remote_browser.is_some() {
            return None;
        }
        let path = self.shown.as_ref()?;
        match &self.content {
            Content::Video { modified } if video::is_video(path) => Some((path.clone(), *modified)),
            Content::Text { modified, .. } if is_html(path) && !self.editing && !self.source && !self.diff.on => Some((path.clone(), *modified)),
            _ => None,
        }
    }

    /// Called by the root view every frame: whether the viewer is on screen and uncovered.
    pub fn set_html_allowed(&mut self, allowed: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.html.allowed = allowed;
        self.sync_html(window, cx);
    }

    /// Gives keyboard focus back to GPUI after a click in the page (see `Root::reclaim_keyboard`).
    pub fn reclaim_keyboard(&self) {
        if let Some(webview) = &self.html.webview {
            let _ = webview.focus_parent();
        }
    }

    /// Drops the HTML page's webview, a native view inside the window it was built in, as when
    /// the viewer leaves that window; the window it shows in next builds its own.
    pub fn release_html(&mut self, cx: &mut Context<Self>) {
        if let Some(webview) = self.html.webview.take() {
            let _ = webview.focus_parent();
            web_views::show(&webview, false);
        }
        // A webview still being built for the old window is dropped when it's done (`start_html`).
        self.html.host = None;
        self.html.build += 1;
        self.html.starting = false;
        self.html.failed = None;
        self.html.visible = false;
        self.html.placed = None;
        self.html.loaded = None;
        cx.notify();
    }

    pub(super) fn sync_html(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle().window_id();
        if self.html.host.is_some_and(|host| host != here) {
            self.release_html(cx);
        }
        let want = self.wanted_html();
        if want.is_some() && self.html.webview.is_none() && !self.html.starting && self.html.failed.is_none() {
            self.start_html(window, cx);
        }
        if let (Some(webview), Some((path, modified))) = (&self.html.webview, &want) {
            if self.html.loaded.as_ref() != Some(&(path.clone(), *modified)) {
                let same_page = self.html.loaded.as_ref().is_some_and(|(p, _)| p == path);
                *self.html.root.lock() = match connect_files::split_doc(path) {
                    (Some(peer), rpath) => HtmlRoot::Remote {
                        peer: peer.to_string(),
                        dir: connect_files::remote_parent(rpath).unwrap_or_else(|| "/".to_string()),
                    },
                    (None, local) => HtmlRoot::Local(PathBuf::from(expand(local)).parent().map(Path::to_path_buf).unwrap_or_default()),
                };
                // Reloading the same page keeps its scroll position.
                let _ = if same_page { webview.reload() } else { page_url(path).map_or(Ok(()), |url| webview.load_url(&url)) };
                self.html.loaded = Some((path.clone(), *modified));
            }
        }
        self.html.scale_factor = window.scale_factor();
        self.apply_html();
    }

    /// Places the webview over the viewer's body, or hides it.
    fn apply_html(&mut self) {
        let Some(webview) = &self.html.webview else { return };
        let b = self.html.bounds;
        let scale = self.html.scale_factor;
        // The page is a native view over GPUI's: it would cover an open menu.
        let show = self.html.allowed && !self.more && !self.tree.menu && self.wanted_html().is_some() && b.size.width > px(1.0) && b.size.height > px(1.0);
        // Only when they change: this runs every frame, and moving a video that plays full screen
        // would pull it back to the panel's size.
        if show && crate::ui::live_html::wry_placement_changed(self.html.placed, b, scale) {
            self.html.placed = Some((b, scale.to_bits()));
            web_views::place(webview, crate::ui::live_html::wry_rect(b));
        }
        if self.html.visible != show {
            if !show {
                let _ = webview.evaluate_script(video::PAUSE_JS);
                // Hiding the webview while it's first responder would leave keys going nowhere.
                let _ = webview.focus_parent();
            }
            web_views::show(webview, show);
            self.html.visible = show;
        }
    }

    /// Builds the webview from a task, as the plugin host does (WebView2 pumps messages while building).
    fn start_html(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.html.starting = true;
        self.html.host = Some(window.window_handle().window_id());
        self.html.build += 1;
        let build = self.html.build;
        let root = self.html.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(parent) = cx.update(|window, _| wry::raw_window_handle::HasWindowHandle::window_handle(window).map(|h| ParentWindow(h.as_raw()))) else {
                return;
            };
            let (tx, rx) = async_channel::unbounded::<String>();
            let popup = tx.clone();
            let (nav_root, link_root) = (root.clone(), root.clone());
            let built = parent.map_err(|err| err.to_string()).and_then(|parent| {
                WebViewBuilder::new()
                    .with_asynchronous_custom_protocol(SCHEME.into(), move |_, request, responder| {
                        let root = root.lock().clone();
                        let uri_path = request.uri().path().to_string();
                        let query = request.uri().query().map(str::to_string);
                        let range = request.headers().get("range").and_then(|v| v.to_str().ok()).map(str::to_string);
                        match root {
                            HtmlRoot::Local(dir) => {
                                let mut res = serve(&dir, &uri_path, query.as_deref(), range.as_deref());
                                if crate::ui::media::is_chat_page_dir(&dir) {
                                    res.headers_mut().insert("Content-Security-Policy", wry::http::HeaderValue::from_static(winfer_backend::media::CSP));
                                }
                                responder.respond(res);
                            }
                            HtmlRoot::Remote { peer, dir } => {
                                serve_remote_async(peer, dir, uri_path, query, range, responder);
                            }
                        }
                    })
                    .with_ipc_handler(move |request| {
                        let _ = tx.try_send(request.into_body());
                    })
                    .with_navigation_handler(move |url| may_navigate(&nav_root.lock(), &url))
                    .with_new_window_req_handler(move |url, _| {
                        let _ = popup.try_send(url);
                        NewWindowResponse::Deny
                    })
                    .with_initialization_script(LINKS_JS)
                    .with_visible(false)
                    .with_focused(false)
                    .with_devtools(cfg!(debug_assertions))
                    .with_bounds(Rect { position: dpi::LogicalPosition::new(0.0, 0.0).into(), size: dpi::LogicalSize::new(1.0, 1.0).into() })
                    .build_as_child(&parent)
                    .map_err(|err| err.to_string())
            });
            let ok = this.update(cx, |this, cx| {
                if this.html.build != build || this.html.host.is_none() {
                    // The viewer moved to another window while this was built: that one builds its own.
                    return false;
                }
                this.html.starting = false;
                match built {
                    Ok(webview) => this.html.webview = Some(webview),
                    Err(err) => this.html.failed = Some(format!("Can't show HTML pages or videos: {err}")),
                }
                this.html.visible = false;
                this.html.placed = None;
                this.html.loaded = None;
                cx.notify();
                this.html.failed.is_none()
            });
            if !matches!(ok, Ok(true)) {
                return;
            }
            // Links to other sites (and popups) go to the system browser; local/remote pages open as tabs.
            while let Ok(url) = rx.recv().await {
                if link_root.lock().sandboxed() {
                    continue;
                }
                let path_part = url.strip_prefix(&origin()).map(|p| p.split(['?', '#']).next().unwrap_or(p));
                let remote = path_part.and_then(remote_for);
                let local = if remote.is_none() { path_part.and_then(file_for) } else { None };
                let done = this.update(cx, |this, cx| match (remote, local) {
                    (Some((peer, rpath)), _) => this.open_remote(&peer, rpath, None, false, cx),
                    (_, Some(file)) => this.open(file.display().to_string(), None, false, cx),
                    (None, None) if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") => cx.open_url(&url),
                    _ => {}
                });
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The viewer's body while a page shows: a placeholder the webview is laid over.
    pub(super) fn render_html(&mut self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let measure = cx.entity();
        div().relative().size_full().bg(c.panel)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        measure.update(cx, |this, _| {
                            if this.html.bounds != bounds || this.html.scale_factor.to_bits() != scale.to_bits() {
                                this.html.bounds = bounds;
                                this.html.scale_factor = scale;
                                this.apply_html();
                            }
                        })
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(self.html.failed.clone(), |d, err| d.p_4().text_xs().text_color(c.danger).child(err))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{file_for, is_html, page_url, remote_for, serve};
    use winfer_core::connect_files::remote_doc;

    #[test]
    fn recognizes_html_files() {
        assert!(is_html("/a/index.html"));
        assert!(is_html("/a/PAGE.HTM"));
        assert!(is_html(&remote_doc("p1", "/a/index.html")));
        assert!(!is_html("/a/notes.md"));
    }

    #[cfg(unix)]
    #[test]
    fn page_urls_round_trip() {
        let url = page_url("/tmp/my site/index.html").unwrap();
        assert_eq!(url, "winferfile://localhost/tmp/my%20site/index.html");
        let path = url.strip_prefix("winferfile://localhost").unwrap();
        assert_eq!(file_for(path).unwrap().display().to_string(), "/tmp/my site/index.html");

        let rurl = page_url(&remote_doc("peer1", "/home/u/my site/index.html")).unwrap();
        assert_eq!(rurl, "winferfile://localhost/__remote__/peer1/home/u/my%20site/index.html");
        let rpath = rurl.strip_prefix("winferfile://localhost").unwrap();
        assert_eq!(remote_for(rpath), Some(("peer1".to_string(), "/home/u/my site/index.html".to_string())));
    }

    #[test]
    fn chat_pages_stay_on_their_folder() {
        use super::{HtmlRoot, may_navigate, origin};
        let pages = winfer_core::backend::data_dir().join(winfer_backend::media::HTML_DIR);
        let dir = pages.join(format!("test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "x").unwrap();
        let root = HtmlRoot::Local(dir.clone());
        assert!(root.sandboxed());
        let own = format!("{}{}", origin(), url::Url::from_file_path(dir.join("index.html").canonicalize().unwrap()).unwrap().path());
        assert!(may_navigate(&root, &own));
        assert!(may_navigate(&root, &format!("{own}#part")));
        assert!(!may_navigate(&root, "https://example.com/"));
        assert!(!may_navigate(&root, &format!("{}/etc/hosts", origin())));
        assert!(!may_navigate(&root, "data:text/html,hi"));
        // Other pages the viewer shows are as before.
        let other = HtmlRoot::Local(std::env::temp_dir());
        assert!(!other.sandboxed() && may_navigate(&other, "https://example.com/"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serves_only_the_pages_folder() {
        let dir = std::env::temp_dir().join(format!("winfer-html-{}", std::process::id()));
        let site = dir.join("site");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(site.join("style.css"), "body{}").unwrap();
        std::fs::write(dir.join("secret.txt"), "no").unwrap();
        let path_of = |p: &std::path::Path| url::Url::from_file_path(p).unwrap().path().to_string();
        let get = |uri_path: &str| serve(&site, uri_path, None, None);
        let ok = get(&path_of(&site.join("style.css")));
        assert_eq!(ok.status(), 200);
        assert_eq!(ok.headers()["Content-Type"], "text/css; charset=utf-8");
        assert_eq!(get(&path_of(&dir.join("secret.txt"))).status(), 403);
        assert_eq!(get(&format!("{}/../secret.txt", path_of(&site))).status(), 403);
        assert_eq!(serve(&site, &path_of(&dir.join("secret.txt")), None, Some("bytes=0-1")).status(), 403);
        std::fs::write(site.join("demo.mp4"), "video").unwrap();
        let video = path_of(&site.join("demo.mp4"));
        assert_eq!(serve(&site, &video, Some("player"), None).headers()["Content-Type"], "text/html; charset=utf-8");
        assert_eq!(get(&video).headers()["Content-Type"], "video/mp4");
        assert_eq!(serve(&site, &video, None, Some("bytes=0-1")).status(), 206);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
