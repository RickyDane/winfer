//! Windows: what an agent does in the shown tab, and the app's toasts, in a window of its own over
//! the page. WebView2 shows the page above all its window paints, so neither can be drawn there
//! while the page is live; while a still stands in for it (a menu is over it, say), they are after
//! all.
//!
//! The window is there from when an agent uses the shown tab, or a toast shows beside it, until no
//! agent uses any and no toast shows.

use super::{BrowserPanel, native};
use crate::theme;
use gpui_kit::*;

pub struct Overlay {
    /// The window whose page it is over.
    host: WindowId,
    /// None until it opens, or when it couldn't.
    window: Option<AnyWindowHandle>,
    failed: bool,
}

impl BrowserPanel {
    /// Sees to it that the overlay is over the page in `window`, if an agent uses that. While the
    /// panel renders there.
    pub(super) fn keep_overlay(&mut self, window: &Window, cx: &mut Context<Self>) {
        let host = window.window_handle().window_id();
        let used = self.toasts_over_page() || self.active().is_some_and(|(_, tab)| self.agents.in_tab(&tab.id));
        // A window just opened has no page to be over yet: it renders again once it has.
        if !used || !native::shows_pages(window) || self.overlay.as_ref().is_some_and(|o| o.host == host) {
            return;
        }
        self.close_overlay(cx);
        self.overlay = Some(Overlay { host, window: None, failed: false });
        let panel = cx.entity();
        // Not from inside a frame, nor from the panel: the window draws as it opens.
        cx.defer(move |cx| match open(host, &panel, cx) {
            Ok(opened) => panel.update(cx, |p, cx| {
                _ = p.overlay.as_mut().map(|o| o.window = Some(opened));
                // Its toasts look different below the overlay's ([`BrowserPanel::shows_toasts`]).
                _ = p.app.as_ref().map(|app| app.update(cx, |_, cx| cx.notify()));
            }),
            Err(e) => {
                winfer_backend::browser::log::write("error", &format!("no window over the page for what agents do and toasts: {e:#}"));
                panel.update(cx, |p, _| _ = p.overlay.as_mut().map(|o| o.failed = true));
                // Toasts are like a menu then: they show over a still of the page.
                native::toasts_at(host, None);
            }
        });
    }

    /// The app's window has toasts, and a page they may be over.
    fn toasts_over_page(&self) -> bool {
        self.toasts.is_some() && self.visible && !self.undocked && self.is_native()
    }

    /// Whether the overlay shows the toasts that `window` has too, not a still of the page.
    pub fn shows_toasts(&self, window: &Window) -> bool {
        let host = window.window_handle().window_id();
        self.toasts_over_page() && self.overlay.as_ref().is_some_and(|o| o.host == host && o.window.is_some()) && !native::paints_still(window)
    }

    /// Closes the overlay once neither an agent nor a toast needs it.
    pub(super) fn drop_overlay(&mut self, cx: &mut Context<Self>) {
        if self.agents.is_empty() && self.toasts.is_none() {
            self.close_overlay(cx);
        }
    }

    /// The app's window, of this size, shows toasts, or (None) it doesn't. While it renders.
    pub fn show_toasts(&mut self, size: Option<Size<Pixels>>, window: &Window, cx: &mut Context<Self>) {
        if self.toasts == size {
            return;
        }
        self.toasts = size;
        if size.is_some() {
            self.keep_overlay(window, cx);
        } else {
            native::toasts_at(window.window_handle().window_id(), None);
            self.drop_overlay(cx);
        }
        self.redraw_overlay(cx);
    }

    /// Draws the overlay again: the page has another place in its window, or the window another size.
    pub(super) fn redraw_overlay(&self, cx: &mut App) {
        let Some(window) = self.overlay.as_ref().and_then(|o| o.window) else { return };
        cx.defer(move |cx| _ = window.update(cx, |_, window, _| window.refresh()));
    }

    /// Hands the overlay the mouse of the window it is over, for what looks different under it: it
    /// lets the mouse itself through. Presses stay with that window, which has the same toasts.
    fn hover_overlay(panel: &Entity<Self>, event: &MouseMoveEvent, window: &Window, cx: &mut App) {
        let p = panel.read(cx);
        let Some(Overlay { host, window: Some(overlay), .. }) = &p.overlay else { return };
        if *host != window.window_handle().window_id() {
            return;
        }
        let (overlay, event) = (*overlay, MouseMoveEvent { position: event.position - p.bounds.origin, ..event.clone() });
        _ = overlay.update(cx, |_, window, cx| window.dispatch_event(PlatformInput::MouseMove(event), cx));
    }

    pub(super) fn close_overlay(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay { host, window: Some(window), .. }) = self.overlay.take() else { return };
        native::cover(host, None);
        cx.defer(move |cx| _ = window.update(cx, |_, window, _| window.remove_window()));
    }
}

fn open(host: WindowId, panel: &Entity<BrowserPanel>, cx: &mut App) -> anyhow::Result<AnyWindowHandle> {
    // The page gives it its place, and shows it.
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(Point::default(), size(px(100.0), px(100.0))))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        native::cover(host, Some(window));
        cx.new(|cx| {
            cx.observe(panel, |_, _, cx| cx.notify()).detach();
            if let Some(app) = panel.read(cx).app.as_ref().and_then(WeakEntity::upgrade) {
                // The toasts are the app's root view's.
                cx.observe(&app, |this: &mut OverPage, _, cx| {
                    if this.0.upgrade().is_some_and(|p| p.read(cx).toasts.is_some()) {
                        cx.notify();
                    }
                })
                .detach();
            }
            OverPage(panel.downgrade())
        })
    })?;
    Ok(opened.into())
}

/// What the overlay shows: it is as large as the page.
struct OverPage(WeakEntity<BrowserPanel>);

impl Render for OverPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = Bounds::new(Point::default(), window.viewport_size());
        let Some(panel) = self.0.upgrade() else { return div() };
        let panel = panel.read(cx);
        let c = theme::colors(&panel.state.read(cx).theme);
        let agent = panel.render_agent(page, c);
        let toasts = panel.toasts.filter(|_| !panel.undocked).zip(panel.app.clone()).map(|(size, app)| (size, panel.bounds.origin, app));
        // Laid out in all of the app's window, so they are exactly where it has them, under the page
        // and beside it.
        let toasts = toasts.and_then(|(size, page, app)| {
            let toasts = app.update(cx, |app, cx| app.render_toasts(&c, true, cx)).ok()??;
            Some(div().absolute().left(-page.x).top(-page.y).w(size.width).h(size.height).text_color(c.fg).child(toasts))
        });
        div().size_full().font_family(crate::fonts::sans(cx)).children(agent).children(toasts)
    }
}

/// Lies over the app's toasts, all of them: tells the page where they are, so it stays live under
/// them, and the overlay where the mouse is.
pub fn toasts_place(panel: Entity<BrowserPanel>) -> impl IntoElement {
    let shown = panel.clone();
    canvas(
        move |bounds, window, cx| {
            if !shown.read(cx).overlay.as_ref().is_some_and(|o| o.failed) {
                native::toasts_at(window.window_handle().window_id(), Some(bounds));
            }
        },
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    BrowserPanel::hover_overlay(&panel, event, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}
