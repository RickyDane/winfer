//! "Convert to WinferCode" in the menus of a Claude Code, Codex or Antigravity session: it goes
//! on as a WinferCode chat, in the same pane and thread (see `winfer_core::convert`).

use super::menu::MenuItem;
use super::*;
use winfer_core::convert::{self, Job};

const STEP: &str = "Convert to WinferCode";

impl Root {
    /// The menu step for `pane`; None where it can't be converted.
    pub(super) fn convert_step(&self, pane: &Pane, cx: &App) -> Option<MenuItem> {
        match &pane.remote {
            None => convert::offered(self.state.read(cx), pane).then_some(())?,
            Some(r) => {
                let mirror = self.connect.mirrors.get(&r.peer).filter(|m| m.converts_panes)?;
                let there = mirror.panes.iter().find(|p| p.id == r.pane && !p.archived)?;
                winfer_backend::harness::convert::converts(&there.provider).then_some(())?;
            }
        }
        let id = pane.id.clone();
        Some(
            MenuItem::run(STEP, move |this, window, cx| this.ask_convert(&id, window, cx))
                .tip(Some("Goes on with the same conversation as a WinferCode chat".into())),
        )
    }

    /// Converts a pane, here or on its machine; asks first when that interrupts it.
    fn ask_convert(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        let Some(pane) = s.pane(id).cloned() else { return };
        let name = s.provider_name(&pane.provider);
        let go = move |this: &mut Self, cx: &mut Context<Self>| match &pane.remote {
            Some(r) => {
                this.connect_request(&r.peer, serde_json::json!({ "t": "pane.convert", "paneId": r.pane }), Some(format!("Couldn't convert it on {}", r.machine)));
            }
            None => this.convert_pane(&pane.id, |_| {}, cx),
        };
        let what = match s.pane(id).map(|p| p.status) {
            Some(AgentStatus::Working) => "is still working",
            Some(AgentStatus::NeedsInput) => "is waiting for your answer",
            _ => return go(self, cx),
        };
        let detail = format!("{name} {what}. Converting stops it there; the conversation goes on in WinferCode.");
        self.confirm("Convert it now?", detail, "Convert", window, cx, go);
    }

    /// Converts a pane of this machine and tells `done` how it went (a failure also as a toast).
    pub(super) fn convert_pane(&mut self, id: &str, done: impl FnOnce(Result<(), String>) + 'static, cx: &mut Context<Self>) {
        let job = match Job::of(self.state.read(cx), id) {
            Ok(job) => job,
            Err(e) => {
                self.toast(format!("Couldn't convert it: {e}"), cx);
                return done(Err(e));
            }
        };
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let ready = backend::background(move || job.run()).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let converted = ready.and_then(|ready| {
                    let mut applied = Ok(());
                    this.update_state(cx, |s| applied = ready.apply(s));
                    applied
                });
                match &converted {
                    Ok(()) => this.show_converted(&id, cx),
                    Err(e) => this.toast(format!("Couldn't convert it: {e}"), cx),
                }
                done(converted);
            });
        })
        .detach();
    }

    /// Development aid: `WINFER_NATIVE_CONVERT=<text>`: once the first Claude Code, Codex or
    /// Antigravity pane is done with its prompt, opens its menu, converts it 5 seconds later and
    /// sends the chat this text.
    #[cfg(debug_assertions)]
    pub(super) fn dev_convert(&mut self, cx: &mut Context<Self>) {
        static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Ok(text) = std::env::var("WINFER_NATIVE_CONVERT") else { return };
        let s = self.state.read(cx);
        // Antigravity doesn't say when it's done.
        static SINCE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let waited = SINCE.get_or_init(std::time::Instant::now).elapsed() > Duration::from_secs(25);
        let done = |p: &Pane| p.status == AgentStatus::Done || (waited && p.provider == "agy" && p.status == AgentStatus::Idle);
        let Some(pane) = s.all_panes().find(|p| convert::offered(s, p) && done(p)).cloned() else { return };
        if STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let items = super::menu::arrange(self.pane_menu(&pane, cx));
        self.open_menu(point(px(420.0), px(140.0)), Some(pane.cwd.clone()), items, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |this, cx| {
                this.menu = None;
                this.convert_pane(&pane.id, |done| eprintln!("converted: {done:?}"), cx);
            });
            cx.background_executor().timer(Duration::from_secs(8)).await;
            let _ = this.update(cx, |this, cx| this.type_into(&pane.id, &text, true, cx));
        })
        .detach();
    }

    /// The pane's CLI is gone and the chat takes its place, in its thread too.
    fn show_converted(&mut self, id: &str, cx: &mut Context<Self>) {
        terminal::replaced(id);
        self.terminals.remove(id);
        self.forget_code(id);
        self.focused_view = None;
        self.meters.context.remove(id);
        self.meters.spend.remove(id);
        // What the CLI asked went with it.
        self.questions.retain(|q| q.pane_id != id);
        let Some(pane) = self.state.read(cx).pane(id).cloned() else { return };
        let mut changed = false;
        // The thread's own agent is its first; the others are its sub-agents.
        for t in self.home.tasks.iter_mut().filter(|t| t.machine.is_none() && t.panes.first().is_some_and(|p| p == id)) {
            (t.agent, t.model, t.effort) = (Some(pane.provider.clone()), pane.model.clone(), pane.effort.clone());
            changed = true;
        }
        if changed {
            self.save_home(cx);
        }
        self.update_state(cx, |s| s.log_activity(&pane.workspace_id, "Converted to WinferCode".to_string(), Some(pane.provider.clone())));
        self.mobile_broadcast(id, true, cx);
        cx.notify();
    }
}
