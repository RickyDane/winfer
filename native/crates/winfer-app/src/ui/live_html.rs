//! Live `show_html` pages in the chat: a wry webview laid over a page's row while the row is fully
//! inside the transcript (so it never draws over the header or composer); otherwise the row keeps
//! showing its snapshot. The page keeps its own sandbox (the CSP in `media::page`, no navigation).
//! A wheel the page can't scroll any further is handed to the transcript.

use gpui_kit::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wry::{NewWindowResponse, Rect, WebView, WebViewBuilder, dpi};

/// Posts `wheel:<dy>` when the page itself can't scroll that way, so the chat does.
const WHEEL_JS: &str = r#"addEventListener('wheel', function (e) {
  if (e.ctrlKey || e.defaultPrevented) return;
  var dy = e.deltaY, dx = e.deltaX;
  if (Math.abs(dx) > Math.abs(dy)) return;
  function can(el) {
    var up = dy < 0 ? el.scrollTop > 0 : el.scrollTop + el.clientHeight < el.scrollHeight - 1;
    return el.scrollHeight > el.clientHeight + 1 && up;
  }
  for (var el = e.target; el && el !== document.body && el !== document.documentElement; el = el.parentElement) {
    var o = getComputedStyle(el).overflowY;
    if ((o === 'auto' || o === 'scroll') && can(el)) return;
  }
  if (can(document.scrollingElement || document.documentElement)) return;
  window.ipc.postMessage('wheel:' + dy);
}, { passive: true });"#;

struct ParentWindow(wry::raw_window_handle::RawWindowHandle);

impl wry::raw_window_handle::HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<wry::raw_window_handle::WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        // SAFETY: taken from the live window right before the synchronous build.
        Ok(unsafe { wry::raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

struct Live {
    webview: WebView,
    page: String,
    allow: Arc<AtomicBool>,
    placed: Option<Bounds<Pixels>>,
    visible: bool,
    /// The pane's frame that last laid this page out.
    seen: u64,
}

#[derive(Default)]
struct Pane {
    pages: HashMap<String, Live>,
    frame: u64,
    covered: bool,
    failed: bool,
    /// The transcript's bounds (last frame's: the list is borrowed while its rows lay out).
    viewport: Bounds<Pixels>,
}

thread_local! {
    static PANES: RefCell<HashMap<EntityId, Pane>> = RefCell::default();
}

/// Whether something drawn over the transcript (a sheet, a menu) would hide a page's webview.
pub(super) fn set_state(pane: EntityId, covered: bool, viewport: Bounds<Pixels>) {
    PANES.with(|p| {
        let mut p = p.borrow_mut();
        let p = p.entry(pane).or_default();
        p.covered = covered;
        p.viewport = viewport;
    });
}

/// Keys belong to GPUI again after a click outside the pages.
pub(super) fn reclaim_keyboard() {
    PANES.with(|p| {
        for live in p.borrow().values().flat_map(|p| p.pages.values()) {
            let _ = live.webview.focus_parent();
        }
    });
}

/// Called while a page's row is laid out: shows its page live when the row lies wholly in
/// `viewport`, else hides it.
pub(super) fn place(pane: EntityId, key: &str, page: &str, bounds: Bounds<Pixels>, viewport: &ListState, window: &mut Window, cx: &mut App) {
    PANES.with(|panes| {
        let mut panes = panes.borrow_mut();
        let p = panes.entry(pane).or_default();
        let vp = p.viewport;
        let slack = px(1.0);
        let inside = vp.size.height > px(1.0) && bounds.size.width > px(40.0) && bounds.size.height > px(40.0)
            && bounds.top() >= vp.top() - slack && bounds.bottom() <= vp.bottom() + slack && bounds.left() >= vp.left() - slack && bounds.right() <= vp.right() + slack;
        let want = inside && !p.covered;
        if !p.pages.contains_key(key) {
            if !want || p.failed {
                return;
            }
            match build(page, viewport.clone(), window, cx) {
                Ok((webview, allow)) => {
                    p.pages.insert(key.to_string(), Live { webview, page: page.to_string(), allow, placed: None, visible: false, seen: 0 });
                }
                Err(_) => {
                    p.failed = true;
                    return;
                }
            }
        }
        let frame = p.frame;
        let Some(live) = p.pages.get_mut(key) else { return };
        live.seen = frame;
        if live.page != page {
            live.page = page.to_string();
            live.allow.store(true, Ordering::SeqCst);
            let _ = live.webview.load_html(page);
        }
        apply(live, want.then_some(bounds));
    });
}

/// After the transcript is laid out: hides the pages whose rows weren't (scrolled out of the list).
pub(super) fn end_frame(pane: EntityId) {
    PANES.with(|p| {
        let mut p = p.borrow_mut();
        let Some(pane) = p.get_mut(&pane) else { return };
        let frame = pane.frame;
        for live in pane.pages.values_mut().filter(|l| l.seen != frame) {
            apply(live, None);
        }
        // Pages long out of view are dropped (their animations stop and their memory is freed).
        if pane.pages.len() > 6 {
            pane.pages.retain(|_, l| l.seen == frame || l.visible);
        }
        pane.frame += 1;
    });
}

fn apply(live: &mut Live, at: Option<Bounds<Pixels>>) {
    match at {
        Some(b) => {
            if live.placed != Some(b) {
                live.placed = Some(b);
                let _ = live.webview.set_bounds(Rect {
                    position: dpi::LogicalPosition::new(f64::from(b.origin.x / px(1.0)), f64::from(b.origin.y / px(1.0))).into(),
                    size: dpi::LogicalSize::new(f64::from(b.size.width / px(1.0)), f64::from(b.size.height / px(1.0))).into(),
                });
            }
            if !live.visible {
                live.visible = true;
                let _ = live.webview.set_visible(true);
            }
        }
        None if live.visible => {
            live.visible = false;
            // A hidden webview that has the keys would swallow them.
            let _ = live.webview.focus_parent();
            let _ = live.webview.set_visible(false);
        }
        None => {}
    }
}

fn build(page: &str, list: ListState, window: &mut Window, cx: &mut App) -> Result<(WebView, Arc<AtomicBool>), String> {
    let parent = wry::raw_window_handle::HasWindowHandle::window_handle(window).map(|h| ParentWindow(h.as_raw())).map_err(|e| e.to_string())?;
    let (tx, rx) = async_channel::unbounded::<String>();
    let allow = Arc::new(AtomicBool::new(true));
    let nav = allow.clone();
    let webview = WebViewBuilder::new()
        .with_html(page)
        // Only the page's own load: no links out, no navigating away, no windows.
        .with_navigation_handler(move |_| nav.swap(false, Ordering::SeqCst))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |req| {
            let _ = tx.try_send(req.into_body());
        })
        .with_initialization_script(WHEEL_JS)
        .with_visible(false)
        .with_focused(false)
        .with_devtools(cfg!(debug_assertions))
        .with_bounds(Rect { position: dpi::LogicalPosition::new(0.0, 0.0).into(), size: dpi::LogicalSize::new(1.0, 1.0).into() })
        .build_as_child(&parent)
        .map_err(|e| e.to_string())?;
    cx.spawn(async move |cx| {
        while let Ok(msg) = rx.recv().await {
            if let Some(dy) = msg.strip_prefix("wheel:").and_then(|d| d.parse::<f32>().ok()) {
                list.scroll_by(px(dy));
                let _ = cx.update(|cx| cx.refresh_windows());
            }
        }
    })
    .detach();
    let _ = window;
    Ok((webview, allow))
}
