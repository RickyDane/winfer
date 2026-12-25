//! Settings → Integrations → Microsoft Teams, and what happens in the app when a message arrives
//! (docs/plans/teams-integration.md). The connection itself is `winfer_core::teams`.

use crate::spoken::{Event, Kind};
use crate::theme::{SP_1, SP_3, SP_4, T_MD, T_SM, T_XS};
use crate::ui::code_view::spinner;
use super::settings_harness::ago;
use super::settings_integrations::{Health, TEAMS, logo};
use super::settings_kit::{banner, empty_state, empty_with, note, page_col, rows, sect, srow};
use super::settings_system::{Look, button};
use super::*;
use winfer_core::proactive::{Level, Source};
use winfer_core::reminders::now_ms;
use winfer_core::teams::{self, ChatKind, Groups, Message, Phase, Status};

/// The notification's id: this and the message's.
const NOTIFICATION: &str = "teams:";
const TEAMS_URL: &str = "https://teams.microsoft.com";

/// For the list of integrations.
pub(super) fn health() -> Health {
    let Some(s) = teams::get().map(|t| t.status()) else { return Health::Problem };
    if s.signing_in {
        return Health::Connecting;
    }
    if s.account.is_none() {
        return Health::New;
    }
    match s.phase {
        Phase::Live => Health::Connected,
        Phase::Connecting => Health::Connecting,
        Phase::Off => Health::Off,
        Phase::Waiting(_) | Phase::Stopped(_) => Health::Problem,
    }
}

/// "Ada", "Ada and Bob", "Ada, Bob and 3 others".
fn names_line(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} other{}", rest.len(), if rest.len() == 1 { "" } else { "s" }),
    }
}

fn message_words(from: &str, lang: &str) -> String {
    if lang == "de" { format!("Nachricht von {from}") } else { format!("message from {from}") }
}

fn missed_words(names: &[String], lang: &str) -> String {
    match (lang == "de", names.len()) {
        (true, 1) => format!("ungelesene Nachricht von {}", names[0]),
        (true, n) => format!("ungelesene Nachrichten von {n} Personen"),
        (false, _) => format!("unread messages from {}", names_line(names)),
    }
}

impl Root {
    pub(super) fn on_teams_changed(&mut self, cx: &mut Context<Self>) {
        // The settings page, and the prepared replies on Home and in threads.
        cx.notify();
    }

    /// `teams://message`: shown to the user, and with replies on, given to the decision model.
    /// Only the sender's name is spoken.
    pub(super) fn on_teams_message(&mut self, payload: &Value, cx: &mut Context<Self>) {
        let Ok(m) = serde_json::from_value::<Message>(payload.clone()) else { return };
        let words = message_words(&m.from, self.spoken_config(cx).lang);
        self.teams_notice(&m.id, &format!("{}: {}", m.from, m.text), &m.chat, words, cx);
        self.teams_prepare(&m, cx);
        self.on_teams_changed(cx);
    }

    /// `teams://missed`: who wrote while winfer was away.
    pub(super) fn on_teams_missed(&mut self, payload: &Value, cx: &mut Context<Self>) {
        let names: Vec<String> = serde_json::from_value(payload["names"].clone()).unwrap_or_default();
        if names.is_empty() {
            return;
        }
        let words = missed_words(&names, self.spoken_config(cx).lang);
        self.teams_notice("", &format!("Unread messages from {}", names_line(&names)), "missed", words, cx);
    }

    fn teams_notice(&mut self, id: &str, body: &str, about: &str, words: String, cx: &mut Context<Self>) {
        if !teams::get().is_some_and(|t| t.status().notify) {
            return;
        }
        crate::proactive::set_settings(self.proactive_settings(cx));
        if crate::proactive::level(Source::Teams) >= Level::Info {
            super::schedule::desktop_notify(&format!("{NOTIFICATION}{id}"), "Microsoft Teams", body);
        }
        self.proactive_announce(vec![Event { kind: Kind::Teams, source: format!("teams-{about}"), agent: None, pane: None, task: None, detail: Some(words) }], cx);
    }

    /// A click on a Teams notification opens the message there; false when it isn't one.
    pub(super) fn on_teams_notification(&mut self, payload: &Value, cx: &mut Context<Self>) -> bool {
        let Some(id) = payload["paneId"].as_str().and_then(|p| p.strip_prefix(NOTIFICATION)) else { return false };
        let link = teams::get().and_then(|t| t.recent().into_iter().find(|m| m.id == id)).map(|m| m.link());
        cx.open_url(link.as_deref().unwrap_or(TEAMS_URL));
        true
    }

    /// `replies`: Microsoft then also asks the user to let winfer send.
    fn teams_sign_in(&mut self, replies: bool, cx: &mut Context<Self>) {
        let Some(teams) = teams::get() else { return };
        // An error is in the status, which the page shows.
        if let Ok(url) = teams.sign_in(replies) {
            cx.open_url(&url);
        }
        cx.notify();
    }

    pub(super) fn page_teams(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let Some(teams) = teams::get() else {
            return div().child(empty_state(c, IconName::MessageSquare, "The Teams connection didn't start. See Diagnostics for the log."));
        };
        let s = teams.status();
        let page = page_col();
        if s.signing_in {
            let cancel = button(c, "teams-cancel", None, "Cancel", Look::Plain, true).on_click(cx.listener(|_, _, _, cx| {
                if let Some(t) = teams::get() {
                    t.cancel_sign_in();
                }
                cx.notify();
            }));
            return page
                .child(sect(c, "Account").child(rows(c).child(srow(c, "Waiting for your browser").desc("Sign in with your work or school account there, then come back.").control(cancel))))
                .child(self.teams_admin(c));
        }
        let Some(account) = s.account.clone() else {
            let action = button(c, "teams-sign-in", None, "Sign in with Microsoft", Look::Primary, true).on_click(cx.listener(|this, _, _, cx| this.teams_sign_in(false, cx)));
            return page
                .children(s.sign_in_error.clone().map(|e| div().mt(px(28.0)).child(banner(c.danger, IconName::TriangleAlert, e))))
                .child(empty_with(c, logo(&TEAMS, 34.0), Some("Connect Microsoft Teams".into()), "winfer tells you when someone writes to you or mentions you. It only reads your chats; drafting replies is a separate step you can turn on later. Work or school accounts only.", Some(action.into_any_element())))
                .child(self.teams_admin(c));
        };

        let (enabled, replies) = (s.enabled, s.replies);
        let (dot, words) = match &s.phase {
            Phase::Live => (c.success, "Connected. New messages arrive right away.".to_string()),
            Phase::Connecting => (c.subtle, "Connecting…".into()),
            Phase::Off => (c.subtle, "Off.".into()),
            Phase::Waiting(why) => (c.warning, format!("Trying again: {why}")),
            Phase::Stopped(why) => (c.danger, why.clone()),
        };
        let again = match &s.phase {
            Phase::Waiting(_) => Some(button(c, "teams-retry", None, "Try now", Look::Plain, true).on_click(cx.listener(|_, _, _, cx| {
                if let Some(t) = teams::get() {
                    t.retry();
                }
                cx.notify();
            }))),
            Phase::Stopped(_) => Some(button(c, "teams-again", None, "Sign in again", Look::Primary, true).on_click(cx.listener(move |this, _, _, cx| this.teams_sign_in(replies, cx)))),
            _ => None,
        };
        let state = div().flex().items_center().gap(SP_3).child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(dot)).child(div().min_w_0().child(words));
        let sign_out = button(c, "teams-sign-out", None, "Sign out", Look::Danger, true).on_click(cx.listener(|_, _, _, cx| {
            if let Some(t) = teams::get() {
                t.sign_out();
            }
            cx.notify();
        }));
        let who = if account.email.is_empty() { account.name.clone() } else { format!("{} · {}", account.name, account.email) };
        let connection = rows(c)
            .child(srow(c, "Teams connection").desc_el(state).control(div().flex().items_center().gap(SP_4).children(again).child(self.toggle("teams-enabled", enabled, c, cx, move |_, cx| {
                if let Some(t) = teams::get() {
                    t.set_enabled(!enabled);
                }
                cx.notify();
            }))))
            .child(srow(c, "Signed in").desc(who).control(sign_out));

        page
            .children(s.sign_in_error.clone().map(|e| div().mt(px(28.0)).child(banner(c.danger, IconName::TriangleAlert, e))))
            .child(sect(c, "Account").child(connection))
            .child(self.teams_rules(&s, c, cx))
            .child(self.teams_reply_settings(&s, c, cx))
            .child(self.teams_recent(c))
            .child(div().mt(px(28.0)).child(note(c, IconName::Lock, if replies {
                "Messages go straight from Microsoft to this computer, then to your AI provider to prepare replies. Messages with a prepared reply are saved on this computer until you send or discard it. winfer's relay sees the IDs of chats and messages, never their text."
            } else {
                "Messages go straight from Microsoft to this computer. winfer doesn't save them or give them to a model. Its relay sees the IDs of chats and messages, never their text."
            })))
    }

    fn teams_reply_settings(&mut self, s: &Status, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (on, can_send) = (s.replies, s.can_send);
        let mut list = rows(c).child(srow(c, "Draft replies").desc(if can_send {
            "A fast AI model looks at each message that counts and decides: do nothing, draft a short reply, or start an agent that looks into a project. You read and send every reply yourself."
        } else {
            "A fast AI model looks at each message that counts and decides: do nothing, draft a short reply, or start an agent that looks into a project. You read and send every reply yourself. Turning it on opens Microsoft's sign-in, which asks to let winfer send messages as you."
        }).control(self.toggle("teams-replies", on, c, cx, move |this, cx| {
            if !on && !can_send {
                return this.teams_sign_in(true, cx);
            }
            if let Some(t) = teams::get() {
                t.set_replies(!on);
            }
            cx.notify();
        })));
        if on {
            if crate::local_tier::on() {
                list = list.child(srow(c, "Paused").desc("“Local only” is on, so no AI provider gets your messages."));
            }
            let projects: Vec<(String, String)> = self.state.read(cx).workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| (w.id.clone(), w.name.clone())).collect();
            list = list.child(srow(c, "Projects agents may read").desc(if projects.is_empty() {
                "Open a project in winfer first."
            } else {
                "Agents started by a message can read these, but not change them. Without one, only short replies are drafted. At most 5 agents an hour and 20 a day; none for people outside your organization."
            }));
            for (id, name) in projects {
                let allowed = s.projects.contains(&id);
                let key = SharedString::from(format!("teams-project-{id}"));
                list = list.child(srow(c, name).control(self.toggle(key, allowed, c, cx, move |_, cx| {
                    if let Some(t) = teams::get() {
                        t.set_project(&id, !allowed);
                    }
                    cx.notify();
                })));
            }
        }
        sect(c, "Replies").child(list)
    }

    fn teams_rules(&mut self, s: &Status, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (external, notify) = (s.external, s.notify);
        let groups = self.seg_control("teams-groups", vec![(Groups::Mentions, "Mentions"), (Groups::All, "All"), (Groups::Off, "None")], s.groups, c, cx, |_, groups, cx| {
            if let Some(t) = teams::get() {
                t.set_groups(groups);
            }
            cx.notify();
        });
        sect(c, "Messages").child(rows(c)
            .child(srow(c, "Tell me about new messages").desc("A notification for each. Voice has their urgency and quiet times.").control(self.toggle("teams-notify", notify, c, cx, move |_, cx| {
                if let Some(t) = teams::get() {
                    t.set_notify(!notify);
                }
                cx.notify();
            })))
            .child(srow(c, "Group and meeting chats").desc("Which of their messages count. Direct messages always do.").control(groups))
            .child(srow(c, "People outside your organization").desc("Also count messages from guests and other organizations.").control(self.toggle("teams-external", external, c, cx, move |_, cx| {
                if let Some(t) = teams::get() {
                    t.set_external(!external);
                }
                cx.notify();
            }))))
    }

    fn teams_recent(&self, c: Colors) -> impl IntoElement + use<> {
        let recent = teams::get().map(|t| t.recent()).unwrap_or_default();
        let section = sect(c, "Recent messages").hint("Since winfer started.");
        if recent.is_empty() {
            return section.child(rows(c).child(empty_state(c, IconName::MessageSquare, "Nothing yet.")));
        }
        let now = now_ms();
        let mut list = rows(c);
        for (n, m) in recent.into_iter().enumerate() {
            let mut about = vec![ago(m.at as f64, now as f64)];
            match m.kind {
                ChatKind::Direct => {}
                ChatKind::Group => about.push("group chat".into()),
                ChatKind::Meeting => about.push("meeting chat".into()),
            }
            if m.external {
                about.push("outside your organization".into());
            }
            let link = m.link();
            let progress = super::teams_replies::progress(&m);
            let text: String = m.text.replace('\n', " ").chars().take(300).collect();
            list = list.child(div().flex().items_center().gap(SP_4).px(px(14.0)).py(px(10.0))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(SP_1)
                    .child(div().flex().items_center().gap(SP_3).min_w_0()
                        .child(div().truncate().text_size(T_MD).text_color(c.fg).child(m.from))
                        .child(div().flex_shrink_0().text_size(T_XS).text_color(c.subtle).child(about.join(" · "))))
                    .child(div().truncate().text_size(T_SM).text_color(c.muted).child(text))
                    .children(progress.map(|(busy, words)| div().flex().items_center().gap(SP_3).min_w_0()
                        .children(busy.then(|| div().flex_shrink_0().child(spinner(c.accent, 12.0, SharedString::from(format!("teams-busy-{n}"))))))
                        .child(div().truncate().text_size(T_XS).text_color(if busy { c.fg } else { c.subtle }).child(words)))))
                .child(button(c, SharedString::from(format!("teams-open-{n}")), None, "Open in Teams", Look::Ghost, true).on_click(move |_, _, cx| cx.open_url(&link))));
        }
        section.child(list)
    }

    /// For organizations that let only an admin approve apps: Microsoft's page then just says so.
    fn teams_admin(&self, c: Colors) -> impl IntoElement + use<> {
        let copy = button(c, "teams-admin-link", Some(IconName::Copy), "Copy link", Look::Plain, true).on_click(|_, _, cx| {
            if let Some(t) = teams::get() {
                cx.write_to_clipboard(ClipboardItem::new_string(t.admin_link()));
            }
        });
        sect(c, "If Microsoft asks for an admin").child(rows(c).child(
            srow(c, "Approval link").desc("Send it to your organization's admin, who approves winfer once for everyone. Their browser may show an empty page afterwards; the approval still counts.").control(copy),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{message_words, missed_words, names_line};

    #[test]
    fn names_and_words() {
        let names = |n: usize| ["Ada", "Bob", "Cy", "Di"][..n].iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(names_line(&names(1)), "Ada");
        assert_eq!(names_line(&names(2)), "Ada and Bob");
        assert_eq!(names_line(&names(3)), "Ada, Bob and 1 other");
        assert_eq!(names_line(&names(4)), "Ada, Bob and 2 others");
        assert_eq!(message_words("Ada", "de"), "Nachricht von Ada");
        assert_eq!(missed_words(&names(2), "en"), "unread messages from Ada and Bob");
        assert_eq!(missed_words(&names(2), "de"), "ungelesene Nachrichten von 2 Personen");
    }
}
