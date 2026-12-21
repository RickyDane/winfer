//! Live `show_html` pages in the chat: a wry webview laid over a page's row while the row is fully
//! inside the transcript (so it never draws over the header or composer); otherwise the row keeps
//! showing its snapshot. The page keeps its own sandbox (the CSP in `media::page`, no navigation).
//! A wheel the page can't scroll any further is handed to the transcript.

use super::web_views;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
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
    placed: Option<(Bounds<Pixels>, u32)>,
    visible: bool,
    /// The pane's frame that last laid this page out.
    seen: u64,
}

/// Converts GPUI logical bounds to a `wry::Rect` covering the full right/bottom edge without
/// fractional-point truncation seams on Retina displays.
pub(crate) fn wry_rect(bounds: Bounds<Pixels>) -> Rect {
    let left = f64::from(bounds.origin.x / px(1.0));
    let top = f64::from(bounds.origin.y / px(1.0));
    let right = left + f64::from(bounds.size.width / px(1.0)).max(0.0);
    let bottom = top + f64::from(bounds.size.height / px(1.0)).max(0.0);
    let x = left.floor();
    let y = top.floor();
    let width = (right.ceil() - x).max(1.0);
    let height = (bottom.ceil() - y).max(1.0);
    Rect {
        position: dpi::LogicalPosition::new(x, y).into(),
        size: dpi::LogicalSize::new(width, height).into(),
    }
}

/// Returns whether a wry child webview needs `set_bounds` re-applied because either its logical
/// bounds or the window's DPI scale factor changed.
pub(crate) fn wry_placement_changed(placed: Option<(Bounds<Pixels>, u32)>, bounds: Bounds<Pixels>, scale_factor: f32) -> bool {
    placed != Some((bounds, scale_factor.to_bits()))
}

#[derive(Default)]
struct Pane {
    pages: HashMap<String, Live>,
    frame: u64,
    covered: bool,
    failed: bool,
    /// The transcript's bounds (last frame's: the list is borrowed while its rows lay out).
    viewport: Bounds<Pixels>,
    /// Whether the pane's transcript was laid out since the window's last `sweep`.
    rendered: bool,
    /// The window that last laid the pane out; only that window's sweep touches it.
    window: Option<WindowId>,
}

thread_local! {
    static PANES: RefCell<HashMap<EntityId, Pane>> = RefCell::default();
    /// A page's webview is being built (one at a time; the next starts once it's there).
    static BUILDING: Cell<bool> = const { Cell::new(false) };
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
            if !BUILDING.replace(true) {
                start(pane, key.to_string(), page.to_string(), viewport.clone(), window, cx);
            }
            return;
        }
        let frame = p.frame;
        let Some(live) = p.pages.get_mut(key) else { return };
        live.seen = frame;
        if live.page != page {
            live.page = page.to_string();
            live.allow.store(true, Ordering::SeqCst);
            let _ = live.webview.load_html(page);
        }
        let scale = window.scale_factor();
        apply(live, want.then_some((bounds, scale)));
    });
}

/// After the transcript is laid out: hides the pages whose rows weren't (scrolled out of the list).
pub(super) fn end_frame(pane: EntityId, window: WindowId) {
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
        pane.rendered = true;
        pane.window = Some(window);
    });
}

/// Panes whose transcript wasn't laid out since the last sweep (another session, workspace or
/// Home is shown instead); clears the marks for the next frame.
fn unrendered(panes: &mut HashMap<EntityId, Pane>, window: WindowId) -> Vec<EntityId> {
    let mine = |p: &Pane| p.window.is_none_or(|w| w == window);
    let gone = panes.iter().filter(|(_, p)| mine(p) && !p.rendered).map(|(id, _)| *id).collect();
    panes.values_mut().filter(|p| mine(p)).for_each(|p| p.rendered = false);
    gone
}

/// Called once per window frame after every pane: a native webview isn't part of GPUI's tree, so
/// a page whose chat isn't drawn anymore would stay on screen over whatever replaced it.
pub(crate) fn sweep(window: WindowId) {
    PANES.with(|p| {
        let mut p = p.borrow_mut();
        for id in unrendered(&mut p, window) {
            if let Some(pane) = p.get_mut(&id) {
                pane.pages.values_mut().for_each(|live| apply(live, None));
            }
        }
    });
}

/// The chat view is gone: its pages' webviews are dropped (removed from the window).
pub(crate) fn forget(pane: EntityId) {
    let gone = PANES.with(|p| p.borrow_mut().remove(&pane));
    gone.into_iter().flat_map(|p| p.pages.into_values()).for_each(|mut live| apply(&mut live, None));
}

fn apply(live: &mut Live, at: Option<(Bounds<Pixels>, f32)>) {
    match at {
        Some((b, scale)) => {
            if wry_placement_changed(live.placed, b, scale) {
                live.placed = Some((b, scale.to_bits()));
                web_views::place(&live.webview, wry_rect(b));
            }
            if !live.visible {
                live.visible = true;
                web_views::show(&live.webview, true);
            }
        }
        None if live.visible => {
            live.visible = false;
            // A hidden webview that has the keys would swallow them.
            let _ = live.webview.focus_parent();
            web_views::show(&live.webview, false);
        }
        None => {}
    }
}

/// Builds a page's webview from a task, never while a frame is laid out: WebView2 pumps the window's
/// messages while it's built, and a GPUI task run by that pump while the app is borrowed panics
/// inside the window procedure, which ends the process. Nothing here may be borrowed meanwhile.
fn start(pane: EntityId, key: String, page: String, list: ListState, window: &mut Window, cx: &mut App) {
    window.spawn(cx, async move |cx| {
        let (tx, rx) = async_channel::unbounded::<String>();
        let parent = cx.update(|window, _| wry::raw_window_handle::HasWindowHandle::window_handle(window).map(|h| ParentWindow(h.as_raw())));
        let built = match parent {
            Ok(Ok(parent)) => build(&page, &parent, tx),
            Ok(Err(e)) => Err(e.to_string()),
            // The window is gone, and its panes with it.
            Err(_) => {
                BUILDING.set(false);
                return;
            }
        };
        BUILDING.set(false);
        PANES.with(|p| {
            let mut p = p.borrow_mut();
            // The chat may have been closed meanwhile.
            let Some(p) = p.get_mut(&pane) else { return };
            match built {
                Ok((webview, allow)) => {
                    p.pages.insert(key, Live { webview, page, allow, placed: None, visible: false, seen: p.frame });
                }
                Err(_) => p.failed = true,
            }
        });
        // The next frame places the page, and starts the next one.
        let _ = cx.update(|_, cx| cx.refresh_windows());
        // Ends when the webview is dropped.
        while let Ok(msg) = rx.recv().await {
            if let Some(dy) = msg.strip_prefix("wheel:").and_then(|d| d.parse::<f32>().ok()) {
                // At the bottom `scroll_by` counts from the content's end, not the viewport's top:
                // a step up would land within the last screenful and snap back.
                if dy < 0.0 {
                    super::code_view::pin_top(&list);
                }
                list.scroll_by(px(dy));
                let _ = cx.update(|_, cx| cx.refresh_windows());
            }
        }
    })
    .detach();
}

fn build(page: &str, parent: &ParentWindow, tx: async_channel::Sender<String>) -> Result<(WebView, Arc<AtomicBool>), String> {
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
        .build_as_child(parent)
        .map_err(|e| e.to_string())?;
    Ok((webview, allow))
}

#[cfg(test)]
mod tests {
    use super::{Pane, unrendered, wry_placement_changed, wry_rect};
    use gpui_kit::{EntityId, WindowId};
    use std::collections::HashMap;
    use gpui_kit::{Bounds, point, px, size};
    use wry::dpi;

    #[test]
    fn unrendered_reports_panes_not_laid_out_since_last_sweep() {
        let (a, b) = (EntityId::from(1u64), EntityId::from(2u64));
        let mut panes = HashMap::new();
        panes.insert(a, Pane { rendered: true, ..Default::default() });
        panes.insert(b, Pane::default());
        assert_eq!(unrendered(&mut panes, WindowId::from(1u64)), vec![b]);
        // Marks reset: a pane not laid out in the next frame is reported too.
        let mut next = unrendered(&mut panes, WindowId::from(1u64));
        next.sort();
        assert_eq!(next, vec![a, b]);
    }

    #[test]
    fn unrendered_leaves_other_windows_panes_alone() {
        let (a, b) = (EntityId::from(1u64), EntityId::from(2u64));
        let (main, other) = (WindowId::from(1u64), WindowId::from(2u64));
        let mut panes = HashMap::new();
        panes.insert(a, Pane { window: Some(main), ..Default::default() });
        panes.insert(b, Pane { window: Some(other), rendered: true, ..Default::default() });
        assert_eq!(unrendered(&mut panes, main), vec![a]);
        // The main window's sweep didn't consume the other window's mark.
        assert!(panes[&b].rendered);
        assert!(unrendered(&mut panes, other).is_empty());
    }

    #[test]
    fn wry_rect_covers_fractional_bounds_and_clamps_minimum_size() {
        let exact = wry_rect(Bounds::new(point(px(10.0), px(20.0)), size(px(100.0), px(50.0))));
        assert_eq!(exact.position, dpi::LogicalPosition::new(10.0, 20.0).into());
        assert_eq!(exact.size, dpi::LogicalSize::new(100.0, 50.0).into());

        // Fractional `.5` origin/size rounds outward so WKWebView doesn't truncate and leave a 1-px seam.
        let frac = wry_rect(Bounds::new(point(px(10.5), px(20.5)), size(px(100.0), px(50.0))));
        assert_eq!(frac.position, dpi::LogicalPosition::new(10.0, 20.0).into());
        assert_eq!(frac.size, dpi::LogicalSize::new(101.0, 51.0).into());

        let half_size = wry_rect(Bounds::new(point(px(10.0), px(20.0)), size(px(100.5), px(50.5))));
        assert_eq!(half_size.position, dpi::LogicalPosition::new(10.0, 20.0).into());
        assert_eq!(half_size.size, dpi::LogicalSize::new(101.0, 51.0).into());

        let zero = wry_rect(Bounds::new(point(px(0.0), px(0.0)), size(px(0.0), px(0.0))));
        assert_eq!(zero.size, dpi::LogicalSize::new(1.0, 1.0).into());
    }

    #[test]
    fn wry_placement_invalidates_on_dpi_change_with_same_logical_bounds() {
        let b = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        assert!(wry_placement_changed(None, b, 1.0));
        let placed = Some((b, 1.0_f32.to_bits()));
        assert!(!wry_placement_changed(placed, b, 1.0));
        assert!(wry_placement_changed(placed, b, 2.0));
    }
}
