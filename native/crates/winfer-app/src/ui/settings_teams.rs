//! Settings → Integrations → Microsoft Teams, and what happens in the app when a message arrives
//! (docs/plans/teams-integration.md). The connection itself is `winfer_core::teams`.

use crate::spoken::{Event, Kind};
use crate::theme::{SP_1, SP_3, SP_4, T_MD, T_SM, T_XS};
use crate::ui::code_view::spinner;
use super::settings_harness::ago;
use super::settings_integrations::{Health, TEAMS, logo, open_in};
use super::settings_kit::{banner, checkbox, empty_state, empty_with, note, page_col, rows, sect, srow};
use super::settings_system::{Look, button};
use crate::theme::{H_BTN, ICON_SM, ICON_XS, R_SM, SP_2, SP_5};
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea};
use winfer_core::model::Workspace;
use winfer_core::proactive::{Level, Source};
use winfer_core::reminders::now_ms;
use winfer_core::teams::desk::{Limits, MAX_RULE, Rules};
use winfer_core::teams::{self, ChatKind, Groups, Message, Phase, Status};

/// The notification's id: this and the message's.
const NOTIFICATION: &str = "teams:";
const TEAMS_URL: &str = "https://teams.microsoft.com";

/// The saved rules for the decision model, or the default ones.
pub(super) fn saved_rules() -> Rules {
    teams::get().map(|t| t.status().rules).unwrap_or_default()
}

/// The rules in the order they're edited in.
pub(super) fn texts(rules: Rules) -> [String; 3] {
    [rules.agent, rules.ignore, rules.user]
}

/// The dropdown that picks the projects agents may read.
#[derive(Default)]
pub(super) struct ProjectPicker {
    open: Option<OpenPicker>,
    /// When a click elsewhere closed it: the same click on its button must not open it again.
    dismissed: Option<std::time::Instant>,
}

struct OpenPicker {
    search: Entity<InputState>,
    /// The projects allowed when it opened: listed first, and rows don't jump while ticking.
    first: Vec<String>,
    _events: Subscription,
}

#[derive(Clone, Debug, PartialEq)]
struct Project {
    id: String,
    name: String,
    /// The folder it's in, for projects of the same name.
    parent: Option<String>,
}

/// The projects matching `query`: those in `first` on top, each part by name.
fn find_projects(all: &[Project], first: &[String], query: &str) -> Vec<Project> {
    let query = query.trim().to_lowercase();
    let mut found: Vec<Project> = all.iter().filter(|p| p.name.to_lowercase().contains(&query)).cloned().collect();
    found.sort_by_key(|p| (!first.contains(&p.id), p.name.to_lowercase()));
    found
}

/// What the closed dropdown says.
fn projects_label(all: &[Project], allowed: &[String]) -> String {
    let on: Vec<&Project> = all.iter().filter(|p| allowed.contains(&p.id)).collect();
    match on.as_slice() {
        [] => "None".to_string(),
        [one] => one.name.clone(),
        many => format!("{} of {} projects", many.len(), all.len()),
    }
}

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
                "Messages go straight from Microsoft to this computer. To decide what to do with one, its text and up to 10 lines before it, with names, go through winfer's relay to a decision model at Cloudflare; the relay doesn't store or log them. Your AI provider gets them only when a reply is drafted. Messages with a prepared reply are saved on this computer until you send or discard it. Your own agents can draft a message when you ask for one: they learn which of your chats fit the name you gave, and only you can send it."
            } else {
                "Messages go straight from Microsoft to this computer. winfer doesn't save them or give them to a model. Its relay sees the IDs of chats and messages, never their text. Your own agents can draft a message when you ask for one: they learn which of your chats fit the name you gave, and only you can send it."
            })))
    }

    fn teams_reply_settings(&mut self, s: &Status, c: Colors, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (on, can_send) = (s.replies, s.can_send);
        let mut list = rows(c).child(srow(c, "Draft replies").desc(if can_send {
            "A decision model looks at each message that counts and decides: nothing to answer, an answer only you can give, or a question for an agent, which looks into a project and drafts the reply. You read and send every reply yourself."
        } else {
            "A decision model looks at each message that counts and decides: nothing to answer, an answer only you can give, or a question for an agent, which looks into a project and drafts the reply. You read and send every reply yourself. Turning it on opens Microsoft's sign-in, which asks to let winfer send messages as you."
        }).control(self.toggle("teams-replies", on, c, cx, move |this, cx| {
            if !on && !can_send {
                return this.teams_sign_in(true, cx);
            }
            if let Some(t) = teams::get() {
                t.set_replies(!on);
            }
            cx.notify();
        })));
        let mut risk = None;
        if on {
            if crate::local_tier::on() {
                list = list.child(srow(c, "Paused").desc("“Local only” is on, so no cloud model gets your messages."));
            }
            let projects = self.teams_all_projects(cx);
            let picker = (!projects.is_empty()).then(|| self.teams_project_picker(&projects, &s.projects, c, cx));
            let row = srow(c, "Projects agents may read").desc(if projects.is_empty() {
                "Open a project in winfer first."
            } else {
                "Home answers small questions about these in its own chat; anything bigger gets an agent and a thread. They read the project's files and look up its releases, commits, pull requests and builds on GitHub. Without a project, no agent starts, and none starts for people outside your organization."
            });
            list = list.child(match picker {
                Some(picker) => row.control(picker),
                None => row,
            });
            if !s.projects.is_empty() {
                let (l, max) = (s.limits, Limits::MAX);
                let set = |to: Limits| move |_: &mut Self, _: &mut Context<Self>| {
                    if let Some(t) = teams::get() {
                        t.set_limits(to);
                    }
                };
                let hour = self.stepper("teams-hour", l.hour.to_string(), c, cx, (l.hour > 1).then(|| set(l.with_hour(l.hour - 1))), (l.hour < max.hour).then(|| set(l.with_hour(l.hour + 1))));
                let day = self.stepper("teams-day", l.day.to_string(), c, cx, (l.day > 1).then(|| set(l.with_day((l.day - 1) / 5 * 5))), (l.day < max.day).then(|| set(l.with_day((l.day / 5 + 1) * 5))));
                let usual = Limits::default();
                let commands = s.commands;
                let desc = "They can then look up more, like the web or the project's history, without asking you. But anyone in your organization who writes to you could trick one into reading keys, changing files or sending data, before you see a draft. Off by default.";
                list = list.child(srow(c, "Let agents run commands").desc(desc).control(self.toggle("teams-commands", commands, c, cx, move |this, cx| this.teams_set_commands(!commands, cx))));
                risk = commands.then(|| div().mt(SP_3).child(banner(c.warning, IconName::TriangleAlert, "Agents run commands on this computer because of messages from others. They're told to only look things up, but nothing enforces that.")));
                list = list
                    .child(srow(c, "Agents per hour").desc(format!("How many agents messages may start at most, so a busy chat can't use up your AI plan. A reply you ask for yourself isn't counted. {} by default.", usual.hour)).control(hour))
                    .child(srow(c, "Agents per day").desc(format!("The same for 24 hours. {} by default.", usual.day)).control(day));
            }
        }
        let (rules, buttons) = on.then(|| self.teams_rules_editor(&s.rules, c, cx)).unwrap_or_default();
        sect(c, "Replies").child(list.children(rules)).children(buttons).children(risk)
    }

    /// Which messages go where: the descriptions the decision model chooses from, behind a row that
    /// opens them. The rows, and the buttons under them.
    fn teams_rules_editor(&self, saved: &Rules, c: Colors, cx: &mut Context<Self>) -> (Vec<AnyElement>, Option<Div>) {
        let Some(ui) = self.settings.as_ref() else { return Default::default() };
        let (inputs, open) = (ui.teams_rules.clone(), ui.teams_rules_open);
        let now = inputs.each_ref().map(|i| i.read(cx).value().trim().to_string());
        let dirty = now != texts(saved.clone());
        let long = now.each_ref().map(|t| t.encode_utf16().count() > MAX_RULE);
        let too_long = long.contains(&true);
        let fill = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if let Some(ui) = this.settings.as_ref() {
                for (input, text) in ui.teams_rules.iter().zip(texts(saved_rules())) {
                    input.update(cx, |e, cx| e.set_value(text, window, cx));
                }
            }
            cx.notify();
        };
        let save = cx.listener(move |this, _: &ClickEvent, window, cx| {
            let (Some(t), Some(ui)) = (teams::get(), this.settings.as_ref()) else { return };
            let [agent, ignore, user] = ui.teams_rules.each_ref().map(|i| i.read(cx).value().to_string());
            t.set_rules(Rules { agent, ignore, user });
            // One left empty is the default again.
            fill(this, window, cx);
            this.toast("Teams rules saved", cx);
        });
        let reset = cx.listener(move |this, _: &ClickEvent, window, cx| {
            if let Some(t) = teams::get() {
                t.set_rules(Rules::default());
            }
            fill(this, window, cx);
        });
        let discard = cx.listener(move |this, _: &ClickEvent, window, cx| fill(this, window, cx));
        let custom = saved.custom();
        let state = if too_long {
            format!("At most {MAX_RULE} characters each")
        } else if dirty {
            "Not saved yet".into()
        } else if custom {
            "Your own rules".into()
        } else {
            "Default".into()
        };
        // Also while it's closed: whether something is unsaved.
        let state = div().flex().items_center().gap(SP_3).text_size(T_SM).text_color(if too_long { c.danger } else { c.muted }).child(state)
            .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(ICON_SM).text_color(c.subtle));
        let toggle = cx.listener(|this, _: &ClickEvent, _, cx| {
            if let Some(ui) = this.settings.as_mut() {
                ui.teams_rules_open = !ui.teams_rules_open;
            }
            cx.notify();
        });
        let head = div().id("teams-rules-open").mx(px(-10.0)).px(px(10.0)).rounded(px(9.0)).cursor_pointer().hover(move |d| d.bg(c.hover)).on_click(toggle)
            .child(srow(c, "What gets an answer").desc(if open {
                "The decision model picks the description that fits a message best. Say which kinds of messages belong there rather than giving orders. “The developer” is you. Requests for passwords or keys are always left to you."
            } else {
                "Which messages an agent answers, which are ignored and which are left to you."
            }).control(state));
        let mut list = vec![head.into_any_element()];
        if !open {
            return (list, None);
        }
        for ((label, input), long) in ["An agent drafts a reply", "Ignore", "Leave to me"].into_iter().zip(inputs).zip(long) {
            list.push(div().flex().flex_col().gap(SP_3).py(px(10.0))
                .child(div().text_size(T_SM).text_color(c.muted).child(label))
                .child(div().p(SP_3).rounded(R_SM).border_1().border_color(if long { c.danger } else { c.border_strong }).child(Textarea::new(&input).h(px(76.0)).appearance(false).text_size(T_SM)))
                .into_any_element());
        }
        let buttons = (custom || dirty).then(|| div().mt(SP_3).flex().items_center().justify_end().gap(SP_3).h(H_BTN)
            .when(!dirty, |d| d.child(button(c, "teams-rules-reset", None, "Use default", Look::Ghost, true).on_click(reset)))
            .when(dirty, |d| d
                .child(button(c, "teams-rules-discard", None, "Discard", Look::Ghost, true).on_click(discard))
                .when(!too_long, |d| d.child(button(c, "teams-rules-save", None, "Save", Look::Primary, true).on_click(save)))));
        (list, buttons)
    }

    fn teams_all_projects(&self, cx: &App) -> Vec<Project> {
        let all: Vec<&Workspace> = self.state.read(cx).workspaces.iter().filter(|w| w.is_user_workspace()).collect();
        let twice = |w: &Workspace| all.iter().filter(|o| o.name.eq_ignore_ascii_case(&w.name)).count() > 1;
        let parent = |w: &Workspace| std::path::Path::new(&w.root_dir).parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        all.iter().map(|w| Project { id: w.id.clone(), name: w.name.clone(), parent: twice(w).then(|| parent(w)).flatten() }).collect()
    }

    pub(super) fn close_teams_projects(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.teams_projects.open.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    fn toggle_teams_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let just_closed = self.teams_projects.dismissed.take().is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(300));
        if just_closed || self.close_teams_projects(cx) {
            return;
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search projects…"));
        let events = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        search.read(cx).focus_handle(cx).focus(window, cx);
        let first = teams::get().map(|t| t.status().projects).unwrap_or_default();
        self.teams_projects.open = Some(OpenPicker { search, first, _events: events });
        cx.notify();
    }

    fn teams_project_picker(&self, all: &[Project], allowed: &[String], c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let open = self.teams_projects.open.as_ref();
        let trigger = div().id("teams-projects").w(px(260.0)).h(H_BTN).flex().items_center().gap(SP_4).rounded(R_SM).border_1()
            .border_color(if open.is_some() { c.accent } else { c.border_strong })
            .when(open.is_some(), |d| d.bg(c.hover))
            .pl(SP_5).pr(SP_4).text_size(T_SM).text_color(c.fg).cursor_pointer().hover(move |d| d.bg(c.hover))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_teams_projects(window, cx)))
            .child(div().flex_1().min_w_0().truncate().child(projects_label(all, allowed)))
            .child(Icon::new(IconName::ChevronDown).size(ICON_XS).flex_shrink_0().text_color(c.subtle));
        let wrap = div().relative().child(trigger);
        let Some(open) = open else { return wrap.into_any_element() };

        let query = open.search.read(cx).value().to_string();
        let found = find_projects(all, &open.first, &query);
        let mut list = div().id("teams-projects-list").max_h(px(280.0)).overflow_y_scroll().p(SP_2).flex().flex_col();
        if found.is_empty() {
            list = list.child(div().px(SP_4).py(SP_4).text_size(T_SM).text_color(c.subtle).child(format!("No project matches “{}”.", query.trim())));
        }
        for p in found {
            let on = allowed.contains(&p.id);
            list = list.child(
                div().id(SharedString::from(format!("teams-project-{}", p.id))).h(px(30.0)).flex_shrink_0().flex().items_center().gap(SP_4).px(SP_4).rounded(px(5.0))
                    .text_size(T_SM).text_color(c.fg).cursor_pointer().hover(move |d| d.bg(c.hover))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(t) = teams::get() {
                            t.set_project(&p.id, !on);
                        }
                        cx.notify();
                    }))
                    .child(checkbox(c, on))
                    .child(div().flex_1().min_w_0().truncate().child(p.name))
                    .children(p.parent.map(|dir| div().flex_shrink_0().max_w(px(110.0)).truncate().text_size(T_XS).text_color(c.subtle).child(dir))),
            );
        }
        let chosen: Vec<String> = all.iter().filter(|p| allowed.contains(&p.id)).map(|p| p.id.clone()).collect();
        let count = chosen.len();
        let foot = div().flex().items_center().h(px(34.0)).px(SP_5).border_t_1().border_color(c.border).text_size(T_XS).text_color(c.subtle)
            .child(div().flex_1().child(format!("{count} of {} allowed", all.len())))
            .when(count > 0, |d| d.child(
                div().id("teams-projects-clear").px(SP_3).py(SP_1).rounded(R_SM).text_color(c.muted).cursor_pointer().hover(move |d| d.bg(c.hover).text_color(c.fg))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(t) = teams::get() {
                            for id in &chosen {
                                t.set_project(id, false);
                            }
                        }
                        cx.notify();
                    }))
                    .child("Clear"),
            ));
        let panel = div().id("teams-projects-pop").mt(SP_1).w(px(260.0)).flex().flex_col().overflow_hidden().rounded(px(10.0)).bg(c.float).border_1().border_color(c.border_strong).shadow_lg()
            // It can hang outside the settings window: a click there must not reach what's behind.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.teams_projects.dismissed = Some(std::time::Instant::now());
                this.close_teams_projects(cx);
            }))
            .child(div().flex().items_center().gap(SP_3).h(px(36.0)).px(SP_5).border_b_1().border_color(c.border)
                .child(Icon::new(IconName::Search).size(ICON_SM).flex_shrink_0().text_color(c.subtle))
                .child(div().flex_1().min_w_0().text_color(c.fg).child(Input::new(&open.search).appearance(false).text_size(T_SM))))
            .child(list)
            .child(foot);
        wrap.child(deferred(anchored().snap_to_window_with_margin(px(8.0)).child(panel)).with_priority(5)).into_any_element()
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
                .child(open_in(c, SharedString::from(format!("teams-open-{n}")), &TEAMS, "Teams", link)));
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
    use super::{Project, find_projects, message_words, missed_words, names_line, projects_label};

    #[test]
    fn allowed_projects_come_first_and_the_search_narrows_them() {
        let all: Vec<Project> = ["webshop", "API", "docs", "web-api"].iter().map(|n| Project { id: format!("id-{n}"), name: n.to_string(), parent: None }).collect();
        let first = ["id-webshop".to_string(), "id-docs".to_string()];
        let names = |q: &str| find_projects(&all, &first, q).into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(""), ["docs", "webshop", "API", "web-api"]);
        assert_eq!(names(" api "), ["API", "web-api"]);
        assert!(names("nope").is_empty());
        assert_eq!(projects_label(&all, &[]), "None");
        // A project that was removed since doesn't count.
        assert_eq!(projects_label(&all, &["id-docs".into(), "id-gone".into()]), "docs");
        assert_eq!(projects_label(&all, &first), "2 of 4 projects");
    }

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
