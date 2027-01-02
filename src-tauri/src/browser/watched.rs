//! The size of a tab that other machines watch (docs/connect/protocol.md, "Browser on another
//! machine"). Whoever asked last has it: a machine that started watching or resized its panel, or
//! an agent that sized the page. This machine's own panel shows the page fitted meanwhile, from a
//! stream, as it shows another machine's; it may take the size back ([`Who::Host`]), and has it
//! again when nobody watches. Where pages are native views, an agent's size counts without a watcher
//! too: the view would draw the page into its corner and nobody would know. So does the panel's own,
//! once agents use the tab, where it shows the page scaled down: their clicks would miss on a view
//! that is scaled, and their pictures show the page in a corner.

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
    /// This machine: its panel shows the page as if nobody watched, or fitted at a size of its own.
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
    /// What this machine's panel was told: the size, and whether that's its own.
    told: Option<((u32, u32), bool)>,
    /// An agent has used the tab.
    agents: bool,
    /// What this machine's panel last gave its native view: a size of its own, or the view's.
    panel: Option<super::OwnSize>,
    /// Pages are native views here: an agent's size counts though nobody watches. (A screencast's
    /// frames tell the panel of it otherwise, `Sizing`.)
    native: bool,
}

impl Watched {
    fn is_watched(&self) -> bool {
        self.asks.iter().any(|(who, _)| matches!(who, Who::Watcher(_)))
    }

    /// Whether the size is anyone's but the panel's to decide.
    fn is_shared(&self) -> bool {
        self.is_watched() || (self.native && self.asks.iter().any(|(who, size)| matches!(who, Who::Agent | Who::Host) && size.is_some()))
    }

    /// The panel gives the page `own`, or has it fill its view. Returns whether that's settled as
    /// what others ask for is (else it's for the native view), None if it isn't the panel's to say.
    fn panel_asks(&mut self, own: Option<super::OwnSize>) -> Option<bool> {
        if self.held().is_some() && self.holder() != Some(&Who::Host) {
            return None;
        }
        self.panel = own;
        let was_held = self.held().is_some();
        match own.filter(|o| self.native && self.agents && o.is_scaled()) {
            Some(o) => self.ask(Who::Host, Some(o.viewport())),
            None if was_held => {
                self.ask(Who::Host, None);
                self.forget_host();
            }
            None => return Some(false),
        }
        Some(true)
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
            None => {
                self.asks.retain(|(w, _)| *w != Who::Agent);
                self.forget_host();
            }
        }
    }

    /// The host's taking it back doesn't outlast those it took it from.
    fn forget_host(&mut self) {
        if !self.is_shared() {
            self.asks.retain(|(w, _)| *w != Who::Host);
        }
    }

    fn leave(&mut self, watcher: &str) {
        self.asks.retain(|(w, _)| !matches!(w, Who::Watcher(id) if id == watcher));
        self.forget_host();
    }

    fn holder(&self) -> Option<&Who> {
        self.asks.last().filter(|_| self.is_shared()).map(|(who, _)| who)
    }

    /// The size the page is to have, unless it's as this machine's panel shows it.
    fn held(&self) -> Option<&Viewport> {
        self.asks.last().filter(|_| self.is_shared())?.1.as_ref()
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
        let mut watched = self.watched.lock().unwrap();
        let w = watched.entry(target.to_string()).or_default();
        w.native = embedded::active();
        change(w)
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
        let counts = self.change_watched(target, |w| {
            w.agent(size);
            w.agents |= size.is_some();
            w.native || w.is_watched()
        });
        if counts {
            let (instance, target) = (self.clone(), target.to_string());
            tauri::async_runtime::spawn(async move {
                _ = instance.settle_size(&target, true).await;
                if size.is_none() {
                    // Chromium takes every emulation off with the agent's, which it hears of after
                    // this: also the size the panel has the page at (a drag's, the phone's).
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let again = if instance.held_size(&target).is_some() { instance.settle_size(&target, true).await } else { instance.size_as_panel(&target, true).await };
                    if let Err(err) = again {
                        log::warning!("[{}] sizing tab {} after an agent let go: {err}", instance.workspace_id, short(&target));
                    }
                }
            });
        }
    }

    /// The panel sizes the page: its native view's, or the one it's held at for agents.
    pub(super) async fn size_for_panel(self: &Arc<Self>, target: &str, own: Option<super::OwnSize>) -> Res<()> {
        match self.change_watched(target, |w| w.panel_asks(own)) {
            // The panel asks again once it's its own.
            None => Ok(()),
            Some(true) => self.settle_size(target, false).await,
            Some(false) => {
                let _guard = self.size_lock.lock().await;
                if self.held_size(target).is_some() {
                    return Ok(());
                }
                self.size_page(target, own).await
            }
        }
    }

    /// An agent acted on a tab: from now on the page isn't scaled in its view.
    pub(super) fn agent_uses(self: &Arc<Self>, target: &str) {
        if !self.has_tab(target) {
            return;
        }
        let scaled = self.change_watched(target, |w| {
            let first = !std::mem::replace(&mut w.agents, true);
            w.panel.filter(|o| first && o.is_scaled())
        });
        if let Some(own) = scaled {
            let (instance, target) = (self.clone(), target.to_string());
            tauri::async_runtime::spawn(async move { _ = instance.size_for_panel(&target, Some(own)).await });
        }
    }

    /// The page navigated. Chromium puts every DevTools session's emulation on the new document, so
    /// the size an agent gave it comes back over the one it has by now.
    pub(super) async fn size_after_navigation(self: &Arc<Self>, target: &str) -> Res<()> {
        let agents = |w: &Watched| w.native && w.agents_size().is_some();
        if !self.watched.lock().unwrap().get(target).is_some_and(agents) {
            return Ok(());
        }
        if self.held_size(target).is_some() {
            return self.settle_size(target, true).await;
        }
        self.size_as_panel(target, false).await
    }

    /// Gives a native view's page the size the panel last gave it again, unless someone else has it.
    /// `own_only`: only one that isn't the view's, which needs no emulation.
    async fn size_as_panel(self: &Arc<Self>, target: &str, own_only: bool) -> Res<()> {
        let _guard = self.size_lock.lock().await;
        let panel = match self.watched.lock().unwrap().get(target) {
            Some(w) if w.native && w.held().is_none() && (w.panel.is_some() || !own_only) => w.panel,
            _ => return Ok(()),
        };
        if panel.is_some() {
            self.clear_ours(target).await?;
        }
        self.size_page(target, panel).await
    }

    /// Gives the page the size it's to have by now, if it hasn't; `again`: even so, as something
    /// else may have taken it off. One at a time, so the last one asked for stays.
    pub(super) async fn settle_size(self: &Arc<Self>, target: &str, again: bool) -> Res<()> {
        let _guard = self.size_lock.lock().await;
        let (held, given, own) = match self.watched.lock().unwrap().get(target) {
            Some(w) => (w.held().cloned(), w.given.clone(), w.holder() == Some(&Who::Host)),
            None => return Ok(()),
        };
        match held {
            Some(size) if again || given.as_ref().is_none_or(|g| g.asked != size) => {
                // First, so the panel doesn't show it natively in the meantime.
                self.tell_panel(target, Some((size.width, size.height)), own);
                let emulated = self.hold(target, &size, given.map_or(1.0, |g| g.asked.device_scale_factor / g.emulated.device_scale_factor), again).await?;
                self.change_watched(target, |w| w.given = Some(Given { asked: size, emulated }));
            }
            Some(size) => self.tell_panel(target, Some((size.width, size.height)), own),
            None => {
                if given.is_some() {
                    self.change_watched(target, |w| w.given = None);
                    if let Err(err) = self.let_go(target).await {
                        log::warning!("[{}] giving tab {} its size back: {err}", self.workspace_id, short(target));
                    }
                }
                self.tell_panel(target, None, false);
            }
        }
        Ok(())
    }

    /// `own`: the size is what the panel asked for.
    fn tell_panel(&self, target: &str, size: Option<(u32, u32)>, own: bool) {
        let now = size.map(|s| (s, own));
        if self.change_watched(target, |w| std::mem::replace(&mut w.told, now)) == now {
            return;
        }
        let (width, height) = size.unwrap_or_default();
        let event = ViewportEvent { workspace_id: self.workspace_id.clone(), target_id: target.to_string(), width, height, held: true, own };
        let _ = crate::diagnostics::emit_logged(&self.app, "browser://viewport", event);
    }

    /// Emulates `size`, on a page that was zoomed by `zoom` last, and returns what that took.
    /// `over`: over an agent's emulation, which may be taking effect just now.
    async fn hold(self: &Arc<Self>, target: &str, size: &Viewport, zoom: f64, over: bool) -> Res<Viewport> {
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
        if over && embedded::active() {
            self.clear_ours(target).await?;
        }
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

    /// Before a size is set again over an agent's: Chromium ignores one that is as this session set
    /// it last, whatever another has set since. The agent's has landed by then, so ours is the last.
    async fn clear_ours(self: &Arc<Self>, target: &str) -> Res<()> {
        tokio::time::sleep(Duration::from_millis(30)).await;
        self.call_target(target, "Emulation.clearDeviceMetricsOverride", json!({})).await.map(drop)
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
        if !embedded::active() {
            let agents = self.watched.lock().unwrap().get(target).and_then(|w| w.agents_size().cloned());
            let Some(size) = agents else { return Ok(()) };
            let session = self.session(target).await?;
            return self.apply_viewport(&*self.cdp().await?, target, &session, &size, true).await;
        }
        self.call_target(target, "Emulation.setScrollbarsHidden", json!({ "hidden": false })).await?;
        // An agent's size would be held still, unless the panel took it back.
        self.size_page(target, None).await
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

/// This machine's panel takes a tab's size back, until another machine or an agent asks for one:
/// to give the page `own`, or have it fill the panel.
pub async fn browser_take_size_back(manager: &super::BrowserManager, workspace_id: &str, target_id: &str, own: Option<super::OwnSize>) -> Res<()> {
    let Some(instance) = manager.instances.lock().unwrap().get(workspace_id).cloned() else { return Ok(()) };
    let shared = instance.change_watched(target_id, |w| {
        let shared = w.is_shared();
        if shared {
            w.ask(Who::Host, None);
            // Without a moment at the view's size in between.
            if own.is_some() {
                w.panel_asks(own);
            }
        }
        shared
    });
    if !shared {
        return Ok(());
    }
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
    fn an_agents_size_counts_unwatched_where_pages_are_native_views() {
        let mut w = Watched { native: true, ..Default::default() };
        w.agent(Some((390, 844)));
        assert_eq!((held(&w), w.holder()), (Some((390, 844)), Some(&Who::Agent)));
        // The panel fits the page again, until the agent sizes it anew.
        w.ask(Who::Host, None);
        assert_eq!(held(&w), None);
        w.agent(Some((768, 1024)));
        assert_eq!(held(&w), Some((768, 1024)));
        // A watcher that comes and goes leaves the agent's, or what the panel took back.
        w.ask(watcher("a"), Some(size(800, 600)));
        assert_eq!(held(&w), Some((800, 600)));
        w.leave("a");
        assert_eq!(held(&w), Some((768, 1024)));
        w.ask(Who::Host, None);
        w.ask(watcher("a"), Some(size(800, 600)));
        w.leave("a");
        assert_eq!((held(&w), w.holder()), (None, Some(&Who::Host)));
        // The agent lets go, or its connection ends.
        w.agent(None);
        assert_eq!(w.asks, vec![]);
    }

    #[test]
    fn the_panel_holds_a_scaled_page_once_agents_use_it() {
        let own = |width, scale| Some(crate::browser::OwnSize { width, height: 844, scale, density: 2.0, mobile: false });
        let mut w = Watched { native: true, ..Default::default() };
        // Nobody's but the user's: scaled in its native view.
        assert_eq!((w.panel_asks(own(390, 0.8)), held(&w)), (Some(false), None));
        w.agents = true;
        assert_eq!((w.panel_asks(own(390, 0.8)), held(&w)), (Some(true), Some((390, 844))));
        assert_eq!(w.held().unwrap().device_scale_factor, 2.0);
        assert_eq!((w.panel_asks(own(300, 0.8)), held(&w), w.asks.len()), (Some(true), Some((300, 844)), 1));
        // Not scaled, or filling the view: native again.
        assert_eq!((w.panel_asks(own(300, 1.0)), held(&w), w.asks.len()), (Some(true), None, 0));
        assert_eq!(w.panel_asks(None), Some(false));
        // An agent's size over it isn't the panel's to change, until the user takes it back.
        w.panel_asks(own(300, 0.8));
        w.agent(Some((768, 1024)));
        assert_eq!((w.panel_asks(own(310, 0.8)), held(&w)), (None, Some((768, 1024))));
        w.ask(Who::Host, None);
        w.panel_asks(own(310, 0.8));
        assert_eq!((held(&w), w.holder()), (Some((310, 844)), Some(&Who::Host)));
        w.agent(None);
        assert_eq!(held(&w), Some((310, 844)), "outlasts the agent's");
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
