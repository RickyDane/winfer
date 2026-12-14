//! The chat's pictures and pages: what a `show_image` or `show_html` call draws instead of a tool
//! row. A page can't be drawn by GPUI, so it's rendered offscreen (the browser panel's headless
//! Chromium, sandboxed) to an image; clicking it opens the page interactive in the file viewer.
//! See docs/plans/inline-images-html.md.

use crate::theme::{T_SM, T_XS};
use super::code_view::{CodeView, Env, OpenLink, OpenWith, alpha, enter, spinner, tip};
use crate::code::media::{self as calc, Shown};
use crate::code::state::Item;
use crate::theme::Colors;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use winfer_backend::media::{self, HtmlSpec};

#[derive(Clone, Debug)]
enum Snap {
    Loading,
    /// The PNG (twice the size) and the CSS px it covers.
    Ready { file: PathBuf, w: u32, h: u32 },
    /// Why, and when (it is tried again a while later: a browser may have been installed since).
    Failed(String, std::time::Instant),
}

thread_local! {
    static DIMS: RefCell<HashMap<PathBuf, Option<(u32, u32)>>> = RefCell::default();
    static SNAPS: RefCell<HashMap<String, Snap>> = RefCell::default();
    /// Each page's (html id) last ready snapshot, shown scaled while one for a new width or theme renders.
    static LAST: RefCell<HashMap<String, String>> = RefCell::default();
    /// The snapshot each view (by entity) last asked for per page: an older one still waiting is dropped.
    static WANTED: RefCell<HashMap<(EntityId, String), String>> = RefCell::default();
    /// Each page's id by item key (hashing the page every frame would be wasted work).
    static IDS: RefCell<HashMap<String, (usize, String)>> = RefCell::default();
    /// The theme's CSS for pages, and whether it's dark (set by `CodeView::render`).
    static THEME: RefCell<(String, bool)> = RefCell::default();
    /// Bumped when a snapshot finishes, so rows showing one are measured again.
    static REVISION: Cell<u64> = const { Cell::new(0) };
    /// Pictures another machine's chat shows, copied here over Winfer Connect: (peer, its path) → state.
    static FETCHED: RefCell<HashMap<(String, PathBuf), Fetched>> = RefCell::default();
}

/// A picture of another machine's chat, on its way here.
#[derive(Clone, Debug)]
enum Fetched {
    Loading,
    Ready(PathBuf),
    /// When (it is tried again a while later: the machine may have come back).
    Failed(std::time::Instant),
}

fn data_dir() -> PathBuf {
    winfer_core::backend::data_dir()
}

/// Part of a media row's signature: changes when a snapshot arrives.
pub(super) fn revision() -> u64 {
    REVISION.with(Cell::get)
}

fn dims(file: &Path) -> Option<(u32, u32)> {
    DIMS.with(|d| *d.borrow_mut().entry(file.to_path_buf()).or_insert_with(|| image::image_dimensions(file).ok()))
}

fn hex(h: Hsla) -> String {
    let r = Rgba::from(h);
    format!("#{:02x}{:02x}{:02x}", (r.r * 255.0).round() as u8, (r.g * 255.0).round() as u8, (r.b * 255.0).round() as u8)
}

/// The theme pages get: `media::theme_css` of the chat's colors and fonts.
pub(super) fn page_theme(c: &Colors, sans: &str, mono: &str) -> (String, bool) {
    let (bg, card, fg, muted, accent, border, good, warn, bad) = (hex(c.panel), hex(c.raised), hex(c.fg), hex(c.muted), hex(c.accent), hex(c.edge), hex(c.success), hex(c.warning), hex(c.danger));
    let t = calc::ThemeColors { bg: &bg, card: &card, fg: &fg, muted: &muted, accent: &accent, border: &border, good: &good, warn: &warn, bad: &bad };
    let dark = !c.light;
    (media::theme_css(&calc::theme_vars(&t, sans, mono), dark), dark)
}

/// The theme desktop HTML cards get: same CSS variables, but `html, body` default to a transparent
/// background so graphics float directly over the desktop.
pub(super) fn desktop_page_theme(c: &Colors, sans: &str, mono: &str) -> (String, bool) {
    let (bg, card, fg, muted, accent, border, good, warn, bad) = (hex(c.panel), hex(c.raised), hex(c.fg), hex(c.muted), hex(c.accent), hex(c.edge), hex(c.success), hex(c.warning), hex(c.danger));
    let t = calc::ThemeColors { bg: &bg, card: &card, fg: &fg, muted: &muted, accent: &accent, border: &border, good: &good, warn: &warn, bad: &bad };
    let dark = !c.light;
    (calc::transparent_theme_css(&calc::theme_vars(&t, sans, mono), dark), dark)
}

fn page_id(key: &str, spec: &HtmlSpec) -> String {
    IDS.with(|ids| {
        let mut ids = ids.borrow_mut();
        match ids.get(key) {
            Some((len, id)) if *len == spec.html.len() => id.clone(),
            _ => {
                let id = spec.id();
                ids.insert(key.to_string(), (spec.html.len(), id.clone()));
                id
            }
        }
    })
}

fn image_format(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match media::format_of(bytes)? {
        "png" => ImageFormat::Png,
        "jpg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        _ => ImageFormat::Webp,
    })
}

/// Opens `file` in the chat's full-size preview.
fn enlarge(view: &WeakEntity<CodeView>, file: &Path, cx: &mut App) {
    let Some(image) = std::fs::read(file).ok().and_then(|b| Some(Arc::new(Image::from_bytes(image_format(&b)?, b)))) else { return };
    let _ = view.update(cx, |v, cx| v.show_preview(image, cx));
}

fn open_link(view: &WeakEntity<CodeView>, link: String, cx: &mut App) {
    let _ = view.update(cx, |_, cx| cx.emit(OpenLink(link)));
}

/// A small round button over a picture or page's corner, shown on hover.
fn corner_button(c: Colors, id: SharedString, icon: IconName, label: &'static str, group: SharedString, on_click: impl Fn(&mut App) + 'static) -> Stateful<Div> {
    div().id(id).absolute().top(px(8.0)).right(px(8.0)).size(px(26.0)).flex().items_center().justify_center().rounded_md().cursor_pointer()
        .bg(alpha(c.panel, 0.88)).border_1().border_color(c.edge).text_color(c.fg).opacity(0.0).group_hover(group, |s| s.opacity(1.0))
        .hover(move |d| d.bg(c.hover)).tooltip(tip(label))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_click(cx);
        })
        .child(Icon::new(icon).size(px(14.0)))
}

fn caption(c: Colors, text: Option<&str>) -> Option<Div> {
    text.map(|t| div().text_size(T_SM).line_height(relative(1.45)).text_color(c.muted).child(t.to_string()))
}

/// Where a clicked picture or page of `env`'s goes: its own way, else the chat's viewer.
fn opener(env: &Env) -> OpenWith {
    env.open.clone().unwrap_or_else(|| {
        let view = env.view.clone();
        std::rc::Rc::new(move |link, cx| open_link(&view, link, cx))
    })
}

/// A picture or page of another machine's chat while its file comes over from `peer`.
pub(super) fn fetching_row(env: &Env, key: &str, peer: &str, label: &str, caption_text: Option<&str>) -> AnyElement {
    let c = env.c;
    let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
    let loading = div().flex().items_center().gap_2().px_3().py_2().rounded_lg().border_1().border_color(c.edge).bg(c.raised).text_size(T_SM).text_color(c.muted)
        .child(spinner(c.muted, 14.0, SharedString::from(format!("cw-fetch-spin-{key}"))))
        .child(format!("Loading {label} from {machine}…"));
    let row = div().w_full().py(px(if env.compact { 3.0 } else { 6.0 })).flex().flex_col().gap_1p5().items_start();
    enter(env, key, row.child(loading).children(caption(c, caption_text)))
}

/// What a `show_html` row shows.
pub(super) enum Page {
    Ready(HtmlSpec),
    /// Another machine's page, its file on the way here.
    Fetching,
}

/// The page a `show_html` call shows in a chat of this machine or of `remote`'s: None when it
/// shows none (a failed call, or a copy that couldn't be fetched), so it's drawn as a tool row.
pub(super) fn page_of(remote: Option<&str>, name: &str, input: &serde_json::Value, output: &str, ok: Option<bool>) -> Option<Page> {
    let (Some(peer), Some(there)) = (remote, calc::html_file(name, input, output, ok)) else { return calc::html_of(name, input, output, ok).map(Page::Ready) };
    match fetched(peer, &there) {
        Some(Fetched::Ready(here)) => calc::html_of_copy(name, input, output, ok, &here).map(Page::Ready),
        Some(Fetched::Failed(_)) => None,
        Some(Fetched::Loading) | None => Some(Page::Fetching),
    }
}

fn fetched(peer: &str, there: &Path) -> Option<Fetched> {
    FETCHED.with(|f| f.borrow().get(&(peer.to_string(), there.to_path_buf())).cloned())
}

/// A `show_image` call: the picture sized to the column, click to enlarge.
pub(super) fn image_row(env: &Env, key: &str, s: &Shown) -> AnyElement {
    let c = env.c;
    // Another machine's chat: its picture is a file over there, shown from the copy fetched here.
    let here;
    let s = match (&env.remote, &s.file) {
        (Some(peer), Some(there)) => match fetched(peer, there) {
            Some(Fetched::Ready(file)) => {
                here = Shown { file: Some(file), ..s.clone() };
                &here
            }
            Some(Fetched::Failed(_)) => {
                here = Shown { file: None, url: None, ..s.clone() };
                &here
            }
            _ => return fetching_row(env, key, peer, &s.label, s.caption.as_deref()),
        },
        _ => s,
    };
    // In a desktop card (its own opener and height) the picture fills the card, caption below.
    let card = env.open.is_some() && env.height > 0.0;
    let max = if card {
        (env.width, (env.height - if s.caption.is_some() { 34.0 } else { 6.0 }).max(60.0))
    } else {
        (env.width.min(calc::MAX_WIDTH), calc::MAX_IMAGE_HEIGHT)
    };
    let group = SharedString::from(format!("cw-img-g-{key}"));
    let frame = |id: &str, w: f32, h: f32| div().id(SharedString::from(format!("{id}-{key}"))).group(group.clone()).relative().w(px(w)).h(px(h)).flex_shrink_0().rounded_lg().overflow_hidden().border_1().border_color(c.edge).bg(c.raised).cursor_pointer();
    let body = match (&s.file, s.file.as_deref().and_then(dims), &s.url) {
        (Some(file), Some((w, h)), _) => {
            let (w, h) = calc::fit((w as f32, h as f32), max);
            let (view, outside, big, open, open_file) = (env.view.clone(), env.open.clone(), file.clone(), file.display().to_string(), opener(env));
            frame("cw-img", w, h)
                .when_some(s.alt.clone(), |d, alt| d.tooltip(tip(alt)))
                .on_click(move |_, _, cx| match &outside {
                    Some(open) => open(big.display().to_string(), cx),
                    None => enlarge(&view, &big, cx),
                })
                .child(img(file.clone()).size_full().object_fit(ObjectFit::Contain))
                .child(corner_button(c, SharedString::from(format!("cw-img-open-{key}")), IconName::PanelRight, "Open in the file viewer", group.clone(), move |cx| open_file(open.clone(), cx)))
                .into_any_element()
        }
        (None, _, Some(url)) => {
            let (w, h) = (max.0, (max.0 * 0.5625).min(max.1));
            let (open, link) = (opener(env), url.clone());
            frame("cw-img", w, h)
                .tooltip(tip(s.alt.clone().unwrap_or_else(|| url.clone())))
                .on_click(move |_, _, cx| open(link.clone(), cx))
                .child(img(SharedUri::from(url.clone())).size_full().object_fit(ObjectFit::Contain))
                .into_any_element()
        }
        _ => div().flex().items_center().gap_2().px_3().py_2().rounded_lg().border_1().border_color(c.edge).bg(c.raised).text_size(T_SM).text_color(c.muted)
            .child(Icon::new(IconName::Image).size(px(14.0)))
            .child(format!("{} isn't available any more", s.label))
            .into_any_element(),
    };
    let row = div().w_full().py(px(if env.compact { 3.0 } else { 6.0 })).flex().flex_col().gap_1p5();
    let row = if card { row.items_center() } else { row.items_start() };
    enter(env, key, row.child(body).children(caption(c, s.caption.as_deref())))
}

/// Which snapshot a page shows now: the one for this width and theme, else its last one (scaled).
fn current(id: &str, want: &str) -> Snap {
    SNAPS.with(|s| {
        let s = s.borrow();
        match s.get(want) {
            Some(snap @ Snap::Ready { .. }) => snap.clone(),
            other => {
                let last = LAST.with(|l| l.borrow().get(id).cloned()).and_then(|k| s.get(&k).cloned()).filter(|s| matches!(s, Snap::Ready { .. }));
                last.unwrap_or_else(|| other.cloned().unwrap_or(Snap::Loading))
            }
        }
    })
}

fn want_key(id: &str, width: f32) -> String {
    THEME.with(|t| calc::snapshot_key(id, &t.borrow().0, calc::render_width(width)))
}

/// A `show_html` call: its snapshot, click (or the corner button) to open it interactive.
pub(super) fn html_row(env: &Env, key: &str, spec: &HtmlSpec, done: bool) -> AnyElement {
    let c = env.c;
    let id = page_id(key, spec);
    let snap = if done { current(&id, &want_key(&id, env.width)) } else { Snap::Loading };
    let max_w = env.width;
    let group = SharedString::from(format!("cw-html-g-{key}"));
    // Without a snapshot the live page gets the asked height, else a default for content with none.
    let placeholder_h = spec.height.unwrap_or(360) as f32;
    let (view, page, show) = (env.view.clone(), spec.clone(), opener(env));
    let open = move |cx: &mut App| match write_page(&page) {
        Ok(file) => show(file.display().to_string(), cx),
        Err(e) => {
            let _ = view.update(cx, |v, cx| v.notice(format!("Couldn't open the page: {e}"), cx));
        }
    };
    let body = match snap {
        Snap::Ready { file, w, h } => {
            let (dw, dh) = calc::fit((w as f32, h as f32), (max_w, f32::MAX));
            div().w(px(dw)).h(px(dh)).child(img(file).size_full().object_fit(ObjectFit::Contain))
        }
        Snap::Loading => div().w(px(max_w)).h(px(placeholder_h)).flex().items_center().justify_center().gap_2().text_size(T_SM).text_color(c.muted)
            .child(spinner(c.muted, 14.0, SharedString::from(format!("cw-html-spin-{key}"))))
            .child(if done { "Rendering…" } else { "Writing the page…" }),
        Snap::Failed(e, _) => div().w(px(max_w)).h(px(placeholder_h)).flex().flex_col().items_center().justify_center().gap_1().px_4().text_size(T_SM).text_color(c.muted)
            .child("No preview here: use \"Open in side panel\".")
            .child(div().text_size(T_XS).text_color(c.subtle).child(e)),
    };
    let title = spec.title.clone().unwrap_or_else(|| "HTML".into());
    // The page itself takes no clicks from us: only the header's button opens it in the side panel.
    // The live page (see `live_html`) lays itself over the snapshot while the row is fully on screen.
    let live = env.viewport.clone().filter(|_| done && env.remote.is_none()).map(|list| {
        let (pane, key, html) = (env.view.entity_id(), key.to_string(), THEME.with(|t| { let t = t.borrow(); media::page(&spec.html, &t.0, t.1, media::Fit::Width) }));
        canvas(move |bounds, window, cx| super::live_html::place(pane, &key, &html, bounds, &list, window, cx), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
    });
    let card = div().id(SharedString::from(format!("cw-html-{key}"))).relative().flex_shrink_0().rounded_lg().overflow_hidden().border_1().border_color(c.edge).bg(c.panel).child(body).children(live);
    let open_btn = div().id(SharedString::from(format!("cw-html-open-{key}"))).flex().items_center().gap_1().px_1p5().py(px(2.0)).rounded_md().cursor_pointer().text_size(px(11.5)).text_color(c.muted)
        .hover(move |d| d.bg(c.hover).text_color(c.fg)).tooltip(tip("Open interactive in the side panel"))
        .when(done, |d| d.on_click(move |_, _, cx| open(cx)))
        .child(Icon::new(IconName::PanelRight).size(px(13.0))).child("Open in side panel");
    let head = div().flex().items_center().gap_1p5().text_size(px(12.5)).text_color(c.muted).child(Icon::new(IconName::Code).size(px(13.0))).child(div().text_color(c.fg).child(title)).child(div().flex_1()).child(open_btn);
    let _ = group;
    enter(env, key, div().w_full().py(px(if env.compact { 3.0 } else { 6.0 })).flex().flex_col().items_start().gap_1p5().child(div().w(px(max_w)).child(head)).child(card))
}

/// The page as the viewer opens it: alone in its own folder (all the viewer serves it), with the
/// theme of now.
fn write_page(spec: &HtmlSpec) -> Result<PathBuf, String> {
    let dir = data_dir().join(media::HTML_DIR).join(spec.id());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join("index.html");
    let (css, dark) = THEME.with(|t| t.borrow().clone());
    let page = media::page(&spec.html, &css, dark, media::Fit::Width);
    if std::fs::read_to_string(&file).ok().as_deref() != Some(page.as_str()) {
        std::fs::write(&file, page).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

/// Whether a folder the viewer serves is a chat page's (sandboxed harder: see `viewer/html.rs`).
pub fn is_chat_page_dir(dir: &Path) -> bool {
    let root = data_dir().join(media::HTML_DIR);
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canon(dir).starts_with(canon(&root))
}

impl CodeView {
    /// Starts the snapshots the chat's finished pages need at `width` in `theme` (from disk when
    /// rendered before).
    pub(super) fn request_snapshots(&mut self, items: &[Item], remote: Option<&str>, width: f32, theme: (String, bool), cx: &mut Context<Self>) {
        for item in items {
            let Item::Tool { key, name, input, output, ok: Some(true), .. } = item else { continue };
            let Some(Page::Ready(spec)) = page_of(remote, name, input, output, Some(true)) else { continue };
            request_snapshot(key, &spec, width, theme.clone(), cx);
        }
    }
}

impl CodeView {
    /// Copies the pictures and pages `peer`'s chat shows (files on that machine) here, once
    /// each; the view is redrawn as each arrives.
    pub(super) fn request_remote_media(&mut self, items: &[Item], peer: &str, cwd: Option<&str>, cx: &mut Context<Self>) {
        for item in items {
            let Item::Tool { name, input, output, ok, .. } = item else { continue };
            let picture = calc::image_of(name, input, output, *ok, cwd).and_then(|s| s.file);
            let Some(there) = picture.clone().or_else(|| calc::html_file(name, input, output, *ok)) else { continue };
            let picture = picture.is_some();
            let k = (peer.to_string(), there.clone());
            let retry = |f: &Fetched| matches!(f, Fetched::Failed(at) if at.elapsed() > std::time::Duration::from_secs(15));
            if FETCHED.with(|f| f.borrow().get(&k).is_some_and(|f| !retry(f))) {
                continue;
            }
            let cache = data_dir().join("chat-remote-media").join(remote_file_name(peer, &there));
            if cache.is_file() {
                FETCHED.with(|f| f.borrow_mut().insert(k, Fetched::Ready(cache)));
                REVISION.with(|r| r.set(r.get() + 1));
                continue;
            }
            FETCHED.with(|f| f.borrow_mut().insert(k.clone(), Fetched::Loading));
            let (peer, path) = (peer.to_string(), there.to_string_lossy().into_owned());
            cx.spawn(async move |this, cx| {
                let read = winfer_core::connect_files::call(&peer, "read_bytes", serde_json::json!({ "path": path })).await;
                let saved = read.and_then(|v| {
                    use base64::Engine as _;
                    let bytes = base64::engine::general_purpose::STANDARD.decode(v["data"].as_str().unwrap_or_default()).map_err(|e| e.to_string())?;
                    if picture {
                        image::guess_format(&bytes).map_err(|e| e.to_string())?;
                    }
                    std::fs::create_dir_all(cache.parent().unwrap()).map_err(|e| e.to_string())?;
                    std::fs::write(&cache, bytes).map_err(|e| e.to_string())?;
                    Ok(cache)
                });
                FETCHED.with(|f| f.borrow_mut().insert(k, saved.map_or_else(|_| Fetched::Failed(std::time::Instant::now()), Fetched::Ready)));
                REVISION.with(|r| r.set(r.get() + 1));
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
    }
}

/// The file a picture or page of `peer`'s (at `there` on it) is kept in here: named by both,
/// its extension kept so it's opened as what it is.
fn remote_file_name(peer: &str, there: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (peer, there).hash(&mut h);
    let ext = there.extension().and_then(|e| e.to_str()).filter(|e| e.len() <= 5 && e.chars().all(char::is_alphanumeric)).unwrap_or("img");
    format!("{:016x}.{ext}", h.finish())
}

/// Starts the snapshot a page (`key` names where it's shown) needs at `width` in `theme`, unless
/// it's there or on its way; `cx`'s view is redrawn once it is.
pub(super) fn request_snapshot<T: 'static>(key: &str, spec: &HtmlSpec, width: f32, theme: (String, bool), cx: &mut Context<T>) {
    THEME.with(|t| *t.borrow_mut() = theme.clone());
    let (css, dark) = theme;
    let id = page_id(key, spec);
    let render_w = calc::render_width(width);
    let want = calc::snapshot_key(&id, &css, render_w);
    let view = (cx.entity_id(), id.clone());
    WANTED.with(|w| w.borrow_mut().insert(view.clone(), want.clone()));
    let retry = |s: &Snap| matches!(s, Snap::Failed(_, at) if at.elapsed() > std::time::Duration::from_secs(15));
    if SNAPS.with(|s| s.borrow().get(&want).is_some_and(|snap| !retry(snap))) {
        return;
    }
    let cache = data_dir().join("chat-html-cache").join(format!("{want}.png"));
    if let Ok((pw, ph)) = image::image_dimensions(&cache) {
        ready(&id, &want, Snap::Ready { file: cache, w: pw / 2, h: ph / 2 });
        return;
    }
    SNAPS.with(|s| s.borrow_mut().insert(want.clone(), Snap::Loading));
    let page = media::page(&spec.html, &css, dark, media::Fit::Width);
    let height = spec.height;
    // Shown already, so a resize or new theme: wait until it settles (the old one shows meanwhile).
    let settle = LAST.with(|l| l.borrow().contains_key(&id));
    cx.spawn(async move |this, cx| {
        if settle {
            cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            if WANTED.with(|w| w.borrow().get(&view) != Some(&want)) {
                SNAPS.with(|s| s.borrow_mut().remove(&want));
                return;
            }
        }
        let result = tauri::async_runtime::spawn(async move {
            use tauri::Manager as _;
            let app = crate::backend::app();
            let manager = app.state::<winfer_backend::browser::BrowserManager>();
            let (png, w, h) = winfer_backend::browser::render_html(app, &manager, &page, render_w, height, calc::MAX_HTML_HEIGHT, dark).await?;
            std::fs::create_dir_all(cache.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(&cache, png).map_err(|e| e.to_string())?;
            Ok::<_, String>((cache, w, h))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        let snap = match result {
            Ok((file, w, h)) => Snap::Ready { file, w, h },
            Err(e) => Snap::Failed(short_error(&e), std::time::Instant::now()),
        };
        ready(&id, &want, snap);
        let _ = this.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

fn ready(id: &str, want: &str, snap: Snap) {
    if matches!(snap, Snap::Ready { .. }) {
        LAST.with(|l| l.borrow_mut().insert(id.to_string(), want.to_string()));
    }
    SNAPS.with(|s| s.borrow_mut().insert(want.to_string(), snap));
    REVISION.with(|r| r.set(r.get() + 1));
}

fn short_error(e: &str) -> String {
    let e = e.lines().next().unwrap_or(e).trim();
    if e == "no browser installed" {
        // Previews use winfer's own headless Chrome (or an installed Chrome, Edge, Brave), not the
        // browser the user browses with.
        return "winfer's preview browser isn't downloaded yet: open winfer's browser panel and click Install (about 100 MB)".into();
    }
    if e.chars().count() > 140 { format!("{}…", e.chars().take(140).collect::<String>()) } else { e.to_string() }
}

/// Where a markdown image in the chat's text comes from: web and data URLs as they are; files
/// (absolute, `~/`, `file://` or relative to the chat's folder) from disk.
pub(super) fn markdown_image(uri: &SharedUri, cwd: Option<&str>) -> ImageSource {
    let u = uri.as_ref();
    if u.starts_with("http://") || u.starts_with("https://") || u.starts_with("data:") {
        return ImageSource::from(uri.clone());
    }
    let path = super::viewer::percent_decode(u.trim_start_matches("file://"));
    let path = winfer_core::folders::strip_drive_slash(&path);
    ImageSource::from(media::resolve(&path, Path::new(cwd.filter(|c| !c.is_empty()).unwrap_or("/"))))
}
