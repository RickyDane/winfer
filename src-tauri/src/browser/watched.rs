//! The size of a tab that other machines watch (docs/connect/protocol.md, "Browser on another
//! machine"). Whoever asked last has it: a machine that started watching or resized its panel, or
//! an agent that sized the page. This machine's own panel shows the page fitted meanwhile, from a
//! stream, as it shows another machine's; it may take the size back ([`Who::Host`]), and has it
//! again when nobody watches.

use super::{Instance, Res, Viewport, ViewportEvent, embedded, front, log, short};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Who decides a watched tab's size.
#[derive(Debug, Clone, PartialEq)]
pub enum Who {
    /// A machine that watches it, by its attach id.
    Watcher(String),
    /// An agent that sized the page itself.
    Agent,
    /// This machine: its panel shows the page as if nobody watched.
    Host,
}

/// The size `asked` for, as given to the page. A page zoomed in the panel (Chromium keeps that by
/// site) gets a larger one and a lower density, which come out as asked.
#[derive(Debug, Clone, PartialEq)]
struct Given {
    asked: Viewport,
    emulated: Viewport,
}

/// What a tab's size depends on.
#[derive(Debug, Default)]
pub(super) struct Watched {
    /// The sizes asked for, the newest last; the host's is its panel's.
    asks: Vec<(Who, Option<Viewport>)>,
    given: Option<Given>,
    /// What this machine's panel was told.
    told: Option<(u32, u32)>,
}

impl Watched {
    fn is_watched(&self) -> bool {
        self.asks.iter().any(|(who, _)| matches!(who, Who::Watcher(_)))
    }

    fn ask(&mut self, who: Who, size: Option<Viewport>) {
        self.asks.retain(|(w, _)| *w != who);
        self.asks.push((who, size));
    }

    /// An agent gave the page `size`, or let go of it.
    fn agent(&mut self, size: Option<(u32, u32)>) {
        match size {
            // As sharp as it was.
            Some((width, height)) => {
                let device_scale_factor = self.held().map_or(1.0, |v| v.device_scale_factor);
                self.ask(Who::Agent, Some(Viewport { width, height, device_scale_factor, mobile: false, keep: false }));
            }
            None => self.asks.retain(|(w, _)| *w != Who::Agent),
        }
    }

    fn leave(&mut self, watcher: &str) {
        self.asks.retain(|(w, _)| !matches!(w, Who::Watcher(id) if id == watcher));
        if !self.is_watched() {
            self.asks.retain(|(w, _)| *w != Who::Host);
        }
    }

    fn holder(&self) -> Option<&Who> {
        self.asks.last().filter(|_| self.is_watched()).map(|(who, _)| who)
    }

    /// The size the page is to have, unless it's as this machine's panel shows it.
    fn held(&self) -> Option<&Viewport> {
        self.asks.last().filter(|_| self.is_watched())?.1.as_ref()
    }

    fn agents_size(&self) -> Option<&Viewport> {
        self.asks.iter().find(|(who, _)| *who == Who::Agent)?.1.as_ref()
    }
}

/// `v` for a page zoomed by `zoom`.
fn zoomed(v: &Viewport, zoom: f64) -> Viewport {
    let side = |s: u32| (f64::from(s) * zoom).round() as u32;
    Viewport { width: side(v.width), height: side(v.height), device_scale_factor: v.device_scale_factor / zoom, ..v.clone() }
}

impl Instance {
    /// Changes what the size of `target` depends on; [`Self::settle_size`] applies it.
    fn change_watched<R>(&self, target: &str, change: impl FnOnce(&mut Watched) -> R) -> R {
        change(self.watched.lock().unwrap().entry(target.to_string()).or_default())
    }

    /// The size other machines have the tab at, as it's to be emulated.
    pub(super) fn held_size(&self, target: &str) -> Option<Viewport> {
        let watched = self.watched.lock().unwrap();
        let w = watched.get(target)?;
        let held = w.held()?;
        Some(w.given.as_ref().filter(|g| g.asked == *held).map_or_else(|| held.clone(), |g| g.emulated.clone()))
    }

    pub(super) fn is_watched(&self, target: &str) -> bool {
        self.watched.lock().unwrap().get(target).is_some_and(Watched::is_watched)
    }

    /// An agent sized the page, or let go of it (which clears every emulation).
    pub(super) fn agent_sized(self: &Arc<Self>, target: &str, size: Option<(u32, u32)>) {
        if !self.has_tab(target) {
            return;
        }
        let watched = self.change_watched(target, |w| {
            w.agent(size);
            w.is_watched()
        });
        if watched {
            let (instance, target) = (self.clone(), target.to_string());
            tauri::async_runtime::spawn(async move { _ = instance.settle_size(&target, true).await });
        }
    }

    /// Gives the page the size it's to have by now, if it hasn't; `again`: even so, as something
    /// else may have taken it off. One at a time, so the last one asked for stays.
    pub(super) async fn settle_size(self: &Arc<Self>, target: &str, again: bool) -> Res<()> {
        let _guard = self.size_lock.lock().await;
        let (held, given) = match self.watched.lock().unwrap().get(target) {
            Some(w) => (w.held().cloned(), w.given.clone()),
            None => return Ok(()),
        };
        match held {
            Some(size) if again || given.as_ref().is_none_or(|g| g.asked != size) => {
                // First, so the panel doesn't show it natively in the meantime.
                self.tell_panel(target, Some((size.width, size.height)));
                let emulated = self.hold(target, &size, given.map_or(1.0, |g| g.asked.device_scale_factor / g.emulated.device_scale_factor)).await?;
                self.change_watched(target, |w| w.given = Some(Given { asked: size, emulated }));
            }
            Some(_) => {}
            None => {
                if given.is_some() {
                    self.change_watched(target, |w| w.given = None);
                    if let Err(err) = self.let_go(target).await {
                        log::warning!("[{}] giving tab {} its size back: {err}", self.workspace_id, short(target));
                    }
                }
                self.tell_panel(target, None);
            }
        }
        Ok(())
    }

    fn tell_panel(&self, target: &str, size: Option<(u32, u32)>) {
        if self.change_watched(target, |w| std::mem::replace(&mut w.told, size)) == size {
            return;
        }
        let (width, height) = size.unwrap_or_default();
        let event = ViewportEvent { workspace_id: self.workspace_id.clone(), target_id: target.to_string(), width, height, held: true };
        let _ = crate::diagnostics::emit_logged(&self.app, "browser://viewport", event);
    }

    /// Emulates `size`, on a page that was zoomed by `zoom` last, and returns what that took.
    async fn hold(self: &Arc<Self>, target: &str, size: &Viewport, zoom: f64) -> Res<Viewport> {
        log::info!("[{}] tab {} is watched at {}x{}", self.workspace_id, short(target), size.width, size.height);
        let session = self.session(target).await?;
        let cdp = self.cdp().await?;
        let mut emulated = if embedded::active() { zoomed(size, zoom) } else { size.clone() };
        if embedded::active() {
            // It paints and takes typing though no window shows it; its scrollbars would take from
            // the width.
            for (method, params) in [("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })), ("Emulation.setScrollbarsHidden", json!({ "hidden": true }))] {
                cdp.call(method, params, Some(&session)).await?;
            }
        }
        let watch = self.resize_screencast(&session, &emulated);
        self.apply_viewport(&cdp, target, &session, &emulated, true).await?;
        if embedded::active()
            && let Some(real) = self.zoom_of(&cdp, &session, &emulated).await
            && (real - zoom).abs() > 0.01
        {
            emulated = zoomed(size, real);
            self.resize_screencast(&session, &emulated);
            self.apply_viewport(&cdp, target, &session, &emulated, false).await?;
        }
        if let Some((_, watch)) = watch {
            self.picture_after_resize(cdp, session, watch);
        }
        Ok(emulated)
    }

    /// How much the page is zoomed, once it has the size `emulated`; None if it doesn't say (a
    /// dialog is open).
    async fn zoom_of(&self, cdp: &super::Cdp, session: &str, emulated: &Viewport) -> Option<f64> {
        let width = f64::from(emulated.width) * emulated.device_scale_factor;
        for _ in 0..10 {
            let read = cdp.call("Runtime.evaluate", json!({ "expression": "[innerWidth, devicePixelRatio]", "returnByValue": true }), Some(session));
            let read = tokio::time::timeout(Duration::from_millis(500), read).await.ok()?.ok()?;
            let value = |i: usize| read["result"]["value"].get(i).and_then(Value::as_f64);
            let (css, ratio) = (value(0)?, value(1)?);
            // Its width in device pixels is the emulated one at any zoom.
            if (css * ratio - width).abs() <= ratio + 1.0 {
                return Some((ratio / emulated.device_scale_factor).clamp(0.25, 5.0));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        None
    }

    /// Nobody else has the page's size now. A streaming panel gives it its own again; one that
    /// shows it natively, or not at all, has it at the view's.
    async fn let_go(self: &Arc<Self>, target: &str) -> Res<()> {
        log::info!("[{}] tab {} has its own size again", self.workspace_id, short(target));
        let agents = self.watched.lock().unwrap().get(target).and_then(|w| w.agents_size().cloned());
        if !embedded::active() {
            let Some(size) = agents else { return Ok(()) };
            let session = self.session(target).await?;
            return self.apply_viewport(&*self.cdp().await?, target, &session, &size, true).await;
        }
        self.call_target(target, "Emulation.setScrollbarsHidden", json!({ "hidden": false })).await?;
        self.size_page(target, agents.map(|a| super::OwnSize { width: a.width, height: a.height, scale: 1.0, mobile: false })).await
    }

    /// Another machine starts watching a tab: it takes typing, and goes in front unless that would
    /// hide the one this machine's panel shows (pictures of a tab behind it come out all the same).
    async fn wake(self: &Arc<Self>, target: &str) -> Res<()> {
        self.resend_dialog(target);
        let _guard = self.attach_lock.lock().await;
        let shows_another = self.screencast.lock().unwrap().as_ref().is_some_and(|sc| sc.target_id != target);
        if embedded::active() || shows_another {
            self.call_target(target, "Emulation.setFocusEmulationEnabled", json!({ "enabled": true })).await?;
        } else {
            let session = self.session(target).await?;
            front(&*self.cdp().await?, target, &session, &self.workspace_id).await;
        }
        Ok(())
    }
}

/// Another machine watches a tab under `watcher`, and shows it at `viewport` from now on.
pub async fn browser_watched(app: &super::AppHandle, manager: &super::BrowserManager, workspace_id: &str, target_id: &str, watcher: &str, viewport: Viewport) -> Res<()> {
    let instance = super::instance(app, manager, workspace_id).await?;
    if !instance.is_watched(target_id) {
        instance.wake(target_id).await?;
    }
    instance.change_watched(target_id, |w| w.ask(Who::Watcher(watcher.to_string()), Some(viewport.sane())));
    instance.settle_size(target_id, false).await
}

/// `watcher` is gone: the tab goes back to the size of who asked before it, or this machine's own.
pub async fn browser_unwatched(manager: &super::BrowserManager, workspace_id: &str, target_id: &str, watcher: &str) {
    let Some(instance) = manager.instances.lock().unwrap().get(workspace_id).cloned() else { return };
    // Its tab may have closed: nothing to size, and no browser to start for it.
    if !instance.has_tab(target_id) || instance.live_cdp().is_none() {
        instance.watched.lock().unwrap().remove(target_id);
        return;
    }
    instance.change_watched(target_id, |w| w.leave(watcher));
    if let Err(err) = instance.settle_size(target_id, false).await {
        log::warning!("[{workspace_id}] tab {} after a watcher left: {err}", short(target_id));
    }
}

/// This machine's panel takes a watched tab's size back, until another machine asks for one.
pub async fn browser_take_size_back(manager: &super::BrowserManager, workspace_id: &str, target_id: &str) -> Res<()> {
    let Some(instance) = manager.instances.lock().unwrap().get(workspace_id).cloned() else { return Ok(()) };
    if !instance.is_watched(target_id) {
        return Ok(());
    }
    instance.change_watched(target_id, |w| w.ask(Who::Host, None));
    instance.settle_size(target_id, false).await
}

/// Gives a watched tab its size again, which something took off (an agent's disconnect, a page
/// whose process was swapped, a zoom).
pub async fn browser_size_again(manager: &super::BrowserManager, workspace_id: &str, target_id: &str) -> Res<()> {
    let Some(instance) = manager.instances.lock().unwrap().get(workspace_id).cloned() else { return Ok(()) };
    instance.settle_size(target_id, true).await
}

/// Who has a watched tab's size.
pub fn browser_size_holder(manager: &super::BrowserManager, workspace_id: &str, target_id: &str) -> Option<Who> {
    let instance = manager.instances.lock().unwrap().get(workspace_id).cloned()?;
    let watched = instance.watched.lock().unwrap();
    watched.get(target_id)?.holder().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: u32, height: u32) -> Viewport {
        Viewport { width, height, device_scale_factor: 2.0, mobile: false, keep: false }
    }

    fn watcher(id: &str) -> Who {
        Who::Watcher(id.into())
    }

    fn held(w: &Watched) -> Option<(u32, u32)> {
        w.held().map(|v| (v.width, v.height))
    }

    #[test]
    fn the_last_to_ask_has_the_size_and_leaving_gives_it_back() {
        let mut w = Watched::default();
        assert_eq!((held(&w), w.holder()), (None, None));
        w.ask(watcher("a"), Some(size(800, 600)));
        assert_eq!(held(&w), Some((800, 600)));
        // A second one takes it, a resize of the first takes it back.
        w.ask(watcher("b"), Some(size(500, 900)));
        assert_eq!((held(&w), w.holder()), (Some((500, 900)), Some(&watcher("b"))));
        w.ask(watcher("a"), Some(size(820, 600)));
        assert_eq!(held(&w), Some((820, 600)));
        // One without it leaves: nothing changes. Then the one with it: this machine's own.
        w.leave("b");
        assert_eq!(held(&w), Some((820, 600)));
        w.leave("a");
        assert_eq!((held(&w), w.holder()), (None, None));
    }

    #[test]
    fn a_watcher_that_leaves_hands_it_to_the_one_before() {
        let mut w = Watched::default();
        w.ask(watcher("a"), Some(size(800, 600)));
        w.ask(watcher("b"), Some(size(500, 900)));
        w.leave("b");
        assert_eq!((held(&w), w.holder()), (Some((800, 600)), Some(&watcher("a"))));
    }

    #[test]
    fn the_host_takes_it_back_until_a_watcher_asks_again() {
        let mut w = Watched::default();
        w.ask(watcher("a"), Some(size(800, 600)));
        w.ask(Who::Host, None);
        assert_eq!((held(&w), w.holder()), (None, Some(&Who::Host)));
        w.ask(watcher("a"), Some(size(810, 600)));
        assert_eq!(held(&w), Some((810, 600)));
        // It doesn't outlast the watchers: the next one starts with its size.
        w.ask(Who::Host, None);
        w.leave("a");
        w.ask(watcher("c"), Some(size(400, 700)));
        w.leave("c");
        assert_eq!(w.asks, vec![]);
    }

    #[test]
    fn an_agents_size_counts_while_it_is_the_newest() {
        let mut w = Watched::default();
        // Unwatched, it's the panel's to follow.
        w.agent(Some((1280, 720)));
        assert_eq!(held(&w), None);
        w.ask(watcher("a"), Some(size(800, 600)));
        assert_eq!(held(&w), Some((800, 600)));
        w.agent(Some((375, 812)));
        assert_eq!((held(&w), w.holder()), (Some((375, 812)), Some(&Who::Agent)));
        assert_eq!(w.held().unwrap().device_scale_factor, 2.0, "as sharp as before");
        w.agent(None);
        assert_eq!(held(&w), Some((800, 600)));
        // The agent's size is still there once nobody watches.
        w.agent(Some((375, 812)));
        w.leave("a");
        assert_eq!(held(&w), None);
        assert_eq!(w.agents_size().map(|v| v.width), Some(375));
    }

    #[test]
    fn a_zoomed_page_comes_out_at_the_size_asked_for() {
        let v = zoomed(&size(500, 900), 1.25);
        assert_eq!((v.width, v.height, v.device_scale_factor), (625, 1125, 1.6));
        assert_eq!(zoomed(&size(500, 900), 1.0), size(500, 900));
    }

    #[test]
    fn sizes_from_elsewhere_are_kept_within_reason() {
        let v = Viewport { width: 0, height: 90_000, device_scale_factor: 40.0, mobile: false, keep: true }.sane();
        assert_eq!((v.width, v.height, v.device_scale_factor, v.keep), (50, 8192, 4.0, false));
        assert_eq!(Viewport { device_scale_factor: 0.0, ..size(800, 600) }.sane().device_scale_factor, 1.0);
        assert_eq!(size(800, 600).sane(), size(800, 600));
    }
}
