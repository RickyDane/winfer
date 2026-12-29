//! The dialog that asks whether two machines may be linked, when an agent wants it (`link_machine`;
//! winfer-connect's `intro.rs`): on the computer paired with both, and where the agent runs if that's
//! a computer. It stays open while they're linked and says why if that fails.

use super::connect_ui::ToolOutcome;
use super::*;
use crate::theme::{SP_4, SP_5, T_MD, T_SM, T_XS};
use crate::ui::kit::{self, Look, Size};
use serde_json::{Value, json};
use std::collections::HashSet;
use winfer_connect::pairing::Kind;
use winfer_connect::{LinkBy, LinkEnd, LinkRequest, LinkStage};

pub(super) const NOTIFICATION: &str = "connect:link";

#[derive(Default)]
pub struct LinkUi {
    requests: Vec<LinkRequest>,
    /// Put away while they're linked; a failure shows again.
    hidden: HashSet<String>,
    /// Those the user was notified of.
    told: HashSet<String>,
}

impl LinkUi {
    /// What the dialog is about: the first that needs the user, else the first there is.
    fn shown(&self) -> Option<&LinkRequest> {
        let open = || self.requests.iter().filter(|r| r.stage != LinkStage::Linking || !self.hidden.contains(&r.id));
        open().find(|r| r.stage != LinkStage::Linking).or_else(|| open().next())
    }
}

/// "Claude Code on forge asks in “Release checks”:"
fn asker(r: &LinkRequest) -> String {
    let agent = if r.by.agent.is_empty() { "An agent" } else { &r.by.agent };
    let thread = if r.by.thread.is_empty() { String::new() } else { format!(", in “{}”", r.by.thread) };
    format!("{agent} on {} is asking{thread}:", r.from.name)
}

fn title(r: &LinkRequest) -> String {
    match r.stage {
        LinkStage::Asking => format!("Link {} with {}?", r.from.name, r.to.name),
        LinkStage::Linking => format!("Linking {} with {}", r.from.name, r.to.name),
        LinkStage::Failed { .. } => format!("Couldn’t link {} with {}", r.from.name, r.to.name),
    }
}

impl Root {
    pub(super) fn link_dialog_open(&self) -> bool {
        self.connect.links.shown().is_some()
    }

    /// `connect://changed`: what agents want linked now.
    pub(super) fn link_requests_changed(&mut self, requests: Vec<LinkRequest>, cx: &mut Context<Self>) {
        let links = &mut self.connect.links;
        if links.requests == requests {
            return;
        }
        let is = |id: &String| requests.iter().any(|r| r.id == *id);
        links.hidden.retain(is);
        links.told.retain(is);
        for r in requests.iter().filter(|r| r.stage == LinkStage::Asking) {
            if links.told.insert(r.id.clone()) && !status::window_focused() {
                let notification = json!({ "paneId": NOTIFICATION, "title": title(r), "body": format!("{} {}", asker(r), r.by.reason), "kind": "info" });
                backend::background(move || {
                    if let Ok(n) = serde_json::from_value(notification) {
                        let _ = winfer_backend::notify::notify_action(backend::app().clone(), n);
                    }
                });
            }
        }
        links.requests = requests;
        cx.notify();
    }

    fn answer_link_request(&mut self, id: &str, yes: bool, cx: &mut Context<Self>) {
        if let Some(connect) = crate::connect::get() {
            connect.answer_request(id, yes);
            self.link_requests_changed(connect.link_requests(), cx);
        }
    }

    /// Escape and the close button: no to a question, but linking goes on without the dialog.
    pub(super) fn close_link_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((id, stage)) = self.connect.links.shown().map(|r| (r.id.clone(), r.stage.clone())) else { return false };
        if stage == LinkStage::Linking {
            self.connect.links.hidden.insert(id);
            cx.notify();
        } else {
            self.answer_link_request(&id, false, cx);
        }
        true
    }

    /// Development aid: answers the dialog as a click would (`WINFER_NATIVE_LINK_ANSWER=<file>`, once
    /// the file says `yes`, `no` or `esc`; it's emptied then).
    #[cfg(debug_assertions)]
    pub(super) fn dev_link_answer(&mut self, cx: &mut Context<Self>) {
        let Ok(file) = std::env::var("WINFER_NATIVE_LINK_ANSWER") else { return };
        let Some((id, what)) = self.connect.links.shown().map(|r| r.id.clone()).zip(std::fs::read_to_string(&file).ok()) else { return };
        match what.trim() {
            "esc" => {
                self.close_link_dialog(cx);
            }
            yes @ ("yes" | "no") => self.answer_link_request(&id, yes == "yes", cx),
            _ => return,
        }
        let _ = std::fs::write(&file, "");
    }

    /// `link_machine`: the user is asked first, every time.
    pub(super) fn link_tool(&mut self, call: &str, a: &Value, pane: &str, who: &str, cx: &mut Context<Self>) -> ToolOutcome {
        let Some(connect) = crate::connect::get().filter(|c| c.status().enabled) else {
            return ToolOutcome::Done(Err("Winfer Connect is off (Settings → WinferConnect).".into()));
        };
        let s = self.state.read(cx);
        let (agent, thread) = s.pane(pane).map_or((who.to_string(), String::new()), |p| (s.provider_name(&p.provider), s.pane_label(p)));
        // An untitled pane is labelled by its agent.
        let thread = if thread == agent { String::new() } else { thread };
        let by = LinkBy { agent, thread, reason: a["reason"].as_str().unwrap_or_default().into() };
        let id = call.to_string();
        let done = move |r: Result<String, String>| super::agent_api::respond(&id, r.is_ok(), r.unwrap_or_else(|e| e));
        match connect.request_link(a["machine"].as_str().unwrap_or_default(), by, Box::new(done)) {
            Ok(()) => ToolOutcome::Later,
            Err(e) => ToolOutcome::Done(Err(e)),
        }
    }

    pub(super) fn render_link_dialog(&self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = *c;
        let r = self.connect.links.shown()?;
        let more = self.connect.links.requests.iter().filter(|o| o.id != r.id && o.stage != LinkStage::Linking).count();
        let act = |id: &'static str, label: &'static str, look: Look, yes: bool| {
            let request = r.id.clone();
            kit::btn(c, id, look, Size::Md, true).child(label).on_click(cx.listener(move |this, _, _, cx| this.answer_link_request(&request, yes, cx)))
        };
        let machine = |m: &LinkEnd| {
            let server = m.kind == Kind::Server;
            let icon = self.machine_view(&m.id).map_or_else(|| super::machines::machine_icon(None, &m.name, server), |v| v.icon());
            div().flex_1().min_w_0().flex().flex_col().items_center().text_center()
                .child(super::machines::device_tile(c, icon, None, 44.0))
                .child(div().mt(SP_4).max_w_full().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(m.name.clone()))
                .child(div().text_size(T_XS).text_color(c.subtle).child(if server { "Server" } else { "Computer" }))
        };
        let dash = || div().flex_1().flex().justify_between().children((0..4).map(|_| div().w(px(3.0)).h(px(1.5)).bg(c.border_strong)));
        let between = match r.stage {
            LinkStage::Asking => Icon::new(IconName::Link).size(px(16.0)).text_color(c.subtle).into_any_element(),
            LinkStage::Linking => super::updates_ui::spinning_icon(IconName::LoaderCircle, 16.0, Some(c.subtle), "link-spin").into_any_element(),
            LinkStage::Failed { .. } => Icon::new(IconName::Unlink).size(px(16.0)).text_color(c.danger).into_any_element(),
        };
        let text = |t: String| div().text_size(T_SM).text_color(c.muted).child(t);
        let mut body = div().id("link-body").flex_1().min_h_0().overflow_y_scroll().p(px(20.0)).flex().flex_col()
            .child(div().flex().items_start()
                .child(machine(&r.from))
                .child(div().w(px(72.0)).h(px(44.0)).flex_shrink_0().flex().items_center().gap(px(7.0)).child(dash()).child(between).child(dash()))
                .child(machine(&r.to)));
        body = match &r.stage {
            LinkStage::Asking => body
                .child(div().mt(px(18.0)).pt(px(16.0)).border_t_1().border_color(c.border).flex().flex_col().gap(px(4.0)).text_size(T_MD)
                    .child(div().text_color(c.fg).child(asker(r)))
                    .child(div().text_color(c.muted).child(format!("“{}”", r.by.reason))))
                .child(div().mt(px(14.0)).flex().flex_col().gap(px(2.0)).text_size(T_SM)
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(c.fg).child("This works in both directions."))
                    .child(text("Agents on either machine get full control of the other: files, terminals and agents. It stays until you unpair them.".into()))),
            LinkStage::Linking => body.child(text(if r.to.kind == Kind::Desktop {
                format!("{} is a computer, so it asks for a yes on its own screen, too. You can close this meanwhile; the agent waits.", r.to.name)
            } else {
                "This takes a few seconds. You can close this meanwhile; the agent continues once they’re linked.".into()
            }).mt(px(14.0))),
            LinkStage::Failed { error, .. } => body.child(text(error.clone()).mt(px(14.0))),
        };
        let foot = kit::modal_foot()
            .child(div().flex_1().min_w_0().pl(SP_4).text_size(T_XS).text_color(c.subtle).when(more > 0, |d| d.child(format!("{more} more waiting"))));
        let foot = match &r.stage {
            LinkStage::Asking => foot.child(act("link-no", "Don’t link", Look::Ghost, false)).child(act("link-yes", "Link machines", Look::Primary, true)),
            LinkStage::Linking => foot.child(act("link-cancel", "Cancel", Look::Ghost, false)),
            LinkStage::Failed { retry, .. } => foot.child(act("link-close", "Close", Look::Ghost, false)).when(*retry, |d| d.child(act("link-retry", "Try again", Look::Primary, true))),
        };
        let head = kit::modal_head(c, Some(IconName::Link), title(r))
            .child(kit::kbd_key(c, "esc"))
            .child(kit::modal_close(c, "link-x").on_click(cx.listener(|this, _, _, cx| {
                this.close_link_dialog(cx);
            })));
        let frame = kit::modal_frame(c, "link-dialog").w(px(478.0)).max_w(relative(0.94)).max_h(relative(0.86)).gap_0().child(head).child(kit::modal_inset(c).child(body)).child(foot);
        Some(kit::modal_backdrop(c, "link-backdrop").p(SP_5).child(frame).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{LinkBy, LinkEnd, LinkRequest, LinkStage, LinkUi, asker, title};
    use winfer_connect::pairing::Kind;

    fn request(id: &str, stage: LinkStage) -> LinkRequest {
        let end = |n: &str| LinkEnd { id: n.into(), name: n.into(), kind: Kind::Server };
        LinkRequest { id: id.into(), from: end("forge"), to: end("atlas"), by: LinkBy { agent: "Claude Code".into(), thread: "Release checks".into(), reason: "Run the tests.".into() }, stage }
    }

    #[test]
    fn it_says_who_asks_for_what() {
        let mut r = request("1", LinkStage::Asking);
        assert_eq!((title(&r).as_str(), asker(&r).as_str()), ("Link forge with atlas?", "Claude Code on forge is asking, in “Release checks”:"));
        r.by = LinkBy::default();
        assert_eq!(asker(&r), "An agent on forge is asking:");
    }

    #[test]
    fn a_question_comes_before_what_only_takes_time() {
        let failed = LinkStage::Failed { error: "It went offline.".into(), retry: true };
        let mut ui = LinkUi { requests: vec![request("1", LinkStage::Linking), request("2", LinkStage::Asking)], ..Default::default() };
        let shown = |ui: &LinkUi| ui.shown().map(|r| r.id.clone());
        assert_eq!(shown(&ui).as_deref(), Some("2"));
        ui.requests.pop();
        assert_eq!(shown(&ui).as_deref(), Some("1"));
        // Put away while it links, back when it fails.
        ui.hidden.insert("1".into());
        assert_eq!(shown(&ui), None);
        ui.requests[0].stage = failed;
        assert_eq!(shown(&ui).as_deref(), Some("1"));
    }
}
