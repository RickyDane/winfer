//! Windows: what an agent does in the shown tab, in a window of its own over the page. WebView2
//! shows the page above all its window paints, so the panel can't draw there while the page is
//! live; while a still stands in for it (a menu is over it, say), the panel does after all.
//!
//! The window is there from when an agent uses the shown tab until no agent uses any.

use super::{BrowserPanel, native};
use crate::theme;
use gpui_kit::*;

pub struct Overlay {
    /// The window whose page it is over.
    host: WindowId,
    /// None until it opens, or when it couldn't.
    window: Option<AnyWindowHandle>,
}

impl BrowserPanel {
    /// Sees to it that the overlay is over the page in `window`, if an agent uses that. While the
    /// panel renders there.
    pub(super) fn keep_overlay(&mut self, window: &Window, cx: &mut Context<Self>) {
        let host = window.window_handle().window_id();
        let used = self.active().is_some_and(|(_, tab)| self.agents.in_tab(&tab.id));
        // A window just opened has no page to be over yet: it renders again once it has.
        if !used || !native::page_on_top(window) || self.overlay.as_ref().is_some_and(|o| o.host == host) {
            return;
        }
        self.close_overlay(cx);
        self.overlay = Some(Overlay { host, window: None });
        let panel = cx.entity();
        // Not from inside a frame, nor from the panel: the window draws as it opens.
        cx.defer(move |cx| match open(host, &panel, cx) {
            Ok(opened) => panel.update(cx, |p, _| _ = p.overlay.as_mut().map(|o| o.window = Some(opened))),
            Err(e) => winfer_backend::browser::log::write("error", &format!("no window over the page for what agents do: {e:#}")),
        });
    }

    pub(super) fn close_overlay(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay { host, window: Some(window) }) = self.overlay.take() else { return };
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
        let agent = self.0.upgrade().and_then(|p| {
            let p = p.read(cx);
            p.render_agent(page, theme::colors(&p.state.read(cx).theme))
        });
        div().size_full().font_family(crate::fonts::sans(cx)).children(agent)
    }
}
