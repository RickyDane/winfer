//! Settings → Accounts → Git on other machines, and the agents' `push_git_login`: gives a paired
//! machine the git logins of this one (`winfer_core::git_logins`), so agents there can clone,
//! fetch, push and open pull requests.

use super::connect_ui::ToolOutcome;
use super::*;
use crate::theme::{ICON_XS, SP_3, T_XS};
use serde_json::{Value, json};
use std::collections::HashMap;
use winfer_connect::pairing::Kind;
use winfer_core::git_logins::{self, Given, Login};

pub(super) const TOOL: &str = "push_git_login";

/// How long the other machine may take to answer.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Every ten minutes logins that changed here go to the machines that have them.
const CHECK_EVERY: u32 = 600;

#[derive(Default)]
pub struct GitLogins {
    /// URL and user of the logins here; None until they were first looked up.
    here: Option<Vec<(String, String)>>,
    looking: bool,
    given: Vec<Given>,
    /// On their way to a machine, by request id (or, while they're read here, by its peer id).
    sending: HashMap<String, Sending>,
    /// `WINFER_NATIVE_CONNECT_GIT` did its part.
    #[cfg(debug_assertions)]
    dev_sent: bool,
}

struct Sending {
    peer: String,
    machine: String,
    /// None: they're being taken back.
    logins: Option<Vec<Login>>,
    /// Only what changed here since that machine took it; nobody asked for it.
    renewal: bool,
    /// The agent's MCP call waiting on it.
    call: Option<String>,
}

pub(super) fn tool_schema(machine: Value) -> Value {
    json!({"name": TOOL, "description": "Let a paired machine use this machine's git logins (the GitHub CLI's accounts and git's stored credentials for the repositories here, never SSH keys), so agents there can clone, fetch, push and use gh. They stay in step with this machine and leave when the two are unpaired. The user approves each call in a dialog.", "inputSchema": {"type": "object", "properties": {
        "machine": machine,
        "remove": {"type": "boolean", "description": "Take the logins back from that machine instead"}
    }, "required": ["machine"]}})
}

/// "github.com as ann, gitlab.com as bee"
fn names<'a>(logins: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    logins.map(|(url, user)| git_logins::label(url, user)).collect::<Vec<_>>().join(", ")
}

/// The lines of `list_sign_ins` about git: each login here and the machines that have it. Slow.
pub(super) fn tool_rows(repos: &[String], machines: &HashMap<String, String>) -> Vec<String> {
    let given = git_logins::given();
    git_logins::find(repos)
        .iter()
        .map(|l| {
            let there: Vec<String> = given.iter().filter(|g| g.url == l.url).filter_map(|g| Some(format!("{}{}", machines.get(&g.peer)?, if g.confirmed() { "" } else { " (no answer yet)" }))).collect();
            let on = if there.is_empty() { String::new() } else { format!(" · pushed to {}", there.join(", ")) };
            format!("git · {}{on}", l.label())
        })
        .collect()
}

/// What Settings says about a machine, and whether it has everything there is to give.
fn status(here: Option<&[(String, String)]>, there: &[&Given], up: bool, sending: bool) -> (String, bool) {
    if !up {
        return ("Offline".into(), false);
    }
    if sending {
        return ("Sending…".into(), false);
    }
    match here {
        None if there.is_empty() => return ("Looking for git logins here…".into(), false),
        Some([]) if there.is_empty() => return ("No git login found here: sign in with “gh auth login” first".into(), false),
        _ => {}
    }
    let given = |confirmed: bool| names(there.iter().filter(|g| g.confirmed() == confirmed).map(|g| (g.url.as_str(), g.user.as_str())));
    let missing = |(url, user): &&(String, String)| !there.iter().any(|g| g.url == *url && g.user == *user);
    let missing = names(here.unwrap_or_default().iter().filter(missing).map(|(url, user)| (url.as_str(), user.as_str())));
    let (mut text, waiting) = (given(true), given(false));
    let done = waiting.is_empty() && missing.is_empty();
    for (what, logins) in [("no answer yet", waiting), ("not there yet", missing)] {
        if !logins.is_empty() {
            text = if text.is_empty() { format!("N{}: {logins}", &what[1..]) } else { format!("{text} · {what}: {logins}") };
        }
    }
    (if done { format!("{text} · kept in step") } else { text }, done)
}

/// What the user (or the agent that asked) hears once a machine answered.
fn outcome(s: &Sending, msg: &Value) -> (bool, String) {
    let machine = &s.machine;
    if msg["ok"] != true {
        let why = msg["error"].as_str().unwrap_or("it didn't work");
        let why = if why.starts_with("unknown request") { "it needs a newer winfer" } else { why };
        return (false, format!("Git logins on {machine}: {why}"));
    }
    match &s.logins {
        Some(l) => (true, format!("Git on {machine} works with {} now. It stays in step with this machine.", names(l.iter().map(|l| (l.url.as_str(), l.user.as_str()))))),
        None => (true, format!("{machine} no longer has your git logins.")),
    }
}

impl Root {
    /// Folders whose remotes say which hosts matter.
    pub(super) fn git_repos(&self, cx: &App) -> Vec<String> {
        self.state.read(cx).workspaces.iter().filter(|w| w.remote.is_none() && !w.is_no_project()).map(|w| w.root_dir.clone()).collect()
    }

    /// Looks up the logins here (for Settings).
    pub(super) fn reload_git_logins(&mut self, cx: &mut Context<Self>) {
        let git = &mut self.connect.git;
        if git.looking || crate::connect::get().is_none_or(|c| c.peers().is_empty()) {
            return;
        }
        git.looking = true;
        let repos = self.git_repos(cx);
        cx.spawn(async move |this, cx| {
            let found = crate::backend::background(move || (git_logins::find(&repos), git_logins::given())).await;
            let _ = this.update(cx, |this, cx| {
                let git = &mut this.connect.git;
                git.looking = false;
                if let Ok((here, given)) = found {
                    git.here = Some(here.into_iter().map(|l| (l.url, l.user)).collect());
                    git.given = given;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Settings has the page open: looks when it opens and then every minute.
    pub(super) fn tick_git_logins_page(&mut self, seconds: u64, cx: &mut Context<Self>) {
        if self.connect.git.here.is_none() || seconds.is_multiple_of(60) {
            self.reload_git_logins(cx);
        }
    }

    /// Once a second: now and then a changed login goes to the machines that have it.
    pub(super) fn tick_git_logins(&mut self, ticks: u32, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        let every = self.dev_git_logins(cx).unwrap_or(CHECK_EVERY);
        #[cfg(not(debug_assertions))]
        let every = CHECK_EVERY;
        if ticks % every == every / 2 {
            cx.spawn(async move |this, cx| {
                let changed = crate::backend::background(git_logins::renewals).await.unwrap_or_default();
                let _ = this.update(cx, |this, cx| {
                    for (peer, logins) in changed {
                        this.renew_git_logins(&peer, logins, cx);
                    }
                });
            })
            .detach();
        }
    }

    /// Sends `peer` logins it has that changed here; when that doesn't work, the next check finds
    /// them again.
    fn renew_git_logins(&mut self, peer: &str, mut logins: Vec<Login>, cx: &mut Context<Self>) {
        if !crate::connect::get().is_some_and(|c| c.is_up(peer)) || self.connect.git.sending.values().any(|s| s.peer == peer) {
            return;
        }
        // Taken back while they were looked up: they stay here.
        let given = git_logins::given();
        logins.retain(|l| given.iter().any(|g| g.peer == peer && g.url == l.url));
        if logins.is_empty() {
            return;
        }
        let machine = crate::connect::peer_name(peer).unwrap_or_default();
        let msg = json!({"t": "git.login", "logins": logins});
        self.request_git_logins(msg, Sending { peer: peer.into(), machine, logins: Some(logins), renewal: true, call: None }, cx);
    }

    /// Sends `msg` and waits for the answer.
    fn request_git_logins(&mut self, msg: Value, s: Sending, cx: &mut Context<Self>) {
        let id = self.connect_request(&s.peer, msg, None);
        self.connect.git.sending.insert(id.clone(), s);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TIMEOUT).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.connect.git.sending.remove(&id) {
                    this.git_done(s, &json!({"error": "it didn't answer in time. It may need a newer winfer"}), cx);
                }
            });
        })
        .detach();
    }

    /// Development aid: gives the first machine that's up the git logins here, or takes them back
    /// (`WINFER_NATIVE_CONNECT_GIT=sync` or `remove`), and looks for changed ones every 10 s.
    #[cfg(debug_assertions)]
    fn dev_git_logins(&mut self, cx: &mut Context<Self>) -> Option<u32> {
        let what = std::env::var("WINFER_NATIVE_CONNECT_GIT").ok()?;
        if !self.connect.git.dev_sent
            && let Some(c) = crate::connect::get()
            && let Some(p) = c.peers().into_iter().find(|p| c.is_up(&p.peer_id))
        {
            self.connect.git.dev_sent = true;
            self.send_git_logins(&p.peer_id, None, what == "remove", None, cx);
        }
        Some(10)
    }

    /// Gives `peer` the git logins here (`logins`: already looked up), or takes them back.
    pub(super) fn send_git_logins(&mut self, peer: &str, logins: Option<Vec<Login>>, remove: bool, call: Option<String>, cx: &mut Context<Self>) {
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        if self.connect.git.sending.values().any(|s| s.peer == peer) {
            if let Some(call) = call {
                super::agent_api::respond(&call, false, format!("Git logins are already on their way to {machine}."));
            }
            return;
        }
        let peer = peer.to_string();
        self.connect.git.sending.insert(peer.clone(), Sending { peer: peer.clone(), machine: machine.clone(), logins: None, renewal: false, call });
        cx.notify();
        let repos = self.git_repos(cx);
        cx.spawn(async move |this, cx| {
            let to = peer.clone();
            let read = crate::backend::background(move || {
                let logins = if remove { Vec::new() } else { logins.unwrap_or_else(|| git_logins::find(&repos)) };
                let msg = git_logins::message(&logins);
                git_logins::sending(&to, &logins);
                (logins, msg, git_logins::given())
            }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(mut s) = this.connect.git.sending.remove(&peer) else { return };
                let Ok((logins, msg, given)) = read else {
                    return this.git_done(s, &json!({"error": "the logins here couldn't be read"}), cx);
                };
                if logins.is_empty() && !remove {
                    return this.git_done(s, &json!({"error": "no git login found here. Sign in with “gh auth login”, or push to a repository over HTTPS once; SSH keys aren't sent"}), cx);
                }
                this.connect.git.given = given;
                s.logins = (!remove).then_some(logins);
                this.request_git_logins(msg, s, cx);
            });
        })
        .detach();
    }

    /// An `ack` or `error` from `peer`, if it answers logins sent to it.
    pub(super) fn on_git_reply(&mut self, peer: &str, id: &str, msg: &Value, cx: &mut Context<Self>) {
        if self.connect.git.sending.get(id).is_none_or(|s| s.peer != peer) {
            return;
        }
        let Some(s) = self.connect.git.sending.remove(id) else { return };
        let (peer, msg, logins, renewal) = (s.peer.clone(), msg.clone(), s.logins.clone(), s.renewal);
        // Nothing else goes to that machine until this is written down.
        self.connect.git.sending.insert(peer.clone(), s);
        cx.spawn(async move |this, cx| {
            let (to, ok) = (peer.clone(), msg["ok"] == true);
            let given = crate::backend::background(move || {
                let sent = logins.as_deref().unwrap_or_default();
                match (ok, renewal) {
                    (true, true) => git_logins::renewed(&to, sent),
                    (true, false) => git_logins::gave(&to, sent),
                    (false, _) => git_logins::refused(&to, sent),
                }
                git_logins::given()
            }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(given) = given {
                    this.connect.git.given = given;
                }
                if let Some(s) = this.connect.git.sending.remove(&peer) {
                    this.git_done(s, &msg, cx);
                }
            });
        })
        .detach();
    }

    /// Tells whoever asked for it how it went.
    fn git_done(&mut self, s: Sending, msg: &Value, cx: &mut Context<Self>) {
        let (ok, text) = outcome(&s, msg);
        match &s.call {
            Some(call) => super::agent_api::respond(call, ok, text),
            None if s.renewal => {}
            None => self.toast(text, cx),
        }
        cx.notify();
    }

    /// `git.login` from another of the user's computers.
    pub(super) fn on_git_login(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let (peer, msg) = (peer.to_string(), msg.clone());
        cx.spawn(async move |this, cx| {
            let from = peer.clone();
            // Not each time one is renewed.
            let (id, tell) = (msg["id"].clone(), msg["all"] == true);
            let Ok(mut answer) = crate::backend::background(move || git_logins::on_login(&peer, &msg)).await else { return };
            if id.is_null() {
                return;
            }
            answer["id"] = id;
            let shared = answer["urls"].as_array().map(|u| u.iter().filter_map(Value::as_str).map(git_logins::host).collect::<Vec<_>>().join(", ")).filter(|u| tell && !u.is_empty());
            crate::connect::send(&from, answer);
            if let Some(hosts) = shared {
                let _ = this.update(cx, |this, cx| {
                    let name = crate::connect::peer_name(&from).unwrap_or_else(|| "Another machine".into());
                    this.toast(format!("{name} shared its git login for {hosts} with this machine"), cx);
                });
            }
        })
        .detach();
    }

    /// `push_git_login`: the user says yes first, every time.
    pub(super) fn git_login_tool(&mut self, call: &str, a: &Value, who: &str, window: &mut Window, cx: &mut Context<Self>) -> ToolOutcome {
        let (peer, name) = match self.online_machine(a) {
            Ok(m) => m,
            Err(e) => return ToolOutcome::Done(Err(e)),
        };
        if a["remove"] == true {
            self.send_git_logins(&peer, None, true, Some(call.to_string()), cx);
            return ToolOutcome::Later;
        }
        let (call, who, repos) = (call.to_string(), who.to_string(), self.git_repos(cx));
        cx.spawn_in(window, async move |this, cx| {
            let logins = crate::backend::background(move || git_logins::find(&repos)).await.unwrap_or_default();
            if logins.is_empty() {
                return super::agent_api::respond(&call, false, "No git login found on this machine. The user can sign in with “gh auth login”; SSH keys aren't sent.".into());
            }
            let list = logins.iter().map(|l| format!("• {}", l.label())).collect::<Vec<_>>().join("\n");
            let detail = format!("{who} wants to let {name} use your git logins:\n{list}\n\nAgents there can then read and change everything these logins can. They're kept in step with this machine and leave when you unpair. Only allow this for a machine you trust.");
            let asked = cx.update(|window, cx| window.prompt(PromptLevel::Warning, &format!("Send git logins to {name}?"), Some(&detail), &[PromptButton::Ok("Send".into()), PromptButton::Cancel("Don't send".into())], cx));
            let yes = match asked {
                Ok(answer) => answer.await == Ok(0),
                Err(_) => false,
            };
            if !yes {
                return super::agent_api::respond(&call, false, "The user didn't allow sending the git logins.".into());
            }
            let _ = this.update(cx, |this, cx| this.send_git_logins(&peer, Some(logins), false, Some(call), cx));
        })
        .detach();
        ToolOutcome::Later
    }

    /// Settings → Accounts → Git on other machines: which of the git logins here each paired
    /// machine has, with a button that gives it all of them and one that takes them back.
    pub(super) fn git_section(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<super::settings_kit::Sect> {
        use super::settings_kit::{badge, orow, rows, sect};
        use crate::ui::kit::{Look, button};
        let connect = crate::connect::get()?;
        let peers = connect.peers();
        if peers.is_empty() {
            return None;
        }
        let mut list = rows(c);
        for p in peers {
            let (peer, name, server, up) = (p.peer_id.clone(), p.name, p.kind == Kind::Server, connect.is_up(&p.peer_id));
            let git = &self.connect.git;
            let sending = git.sending.values().any(|s| s.peer == peer);
            let there: Vec<&Given> = git.given.iter().filter(|g| g.peer == peer).collect();
            let (text, done) = status(git.here.as_deref(), &there, up, sending);
            let ready = up && !sending && git.here.as_ref().is_some_and(|h| !h.is_empty());
            let removable = up && !sending && !there.is_empty();
            let look = if ready && !done { Look::Primary } else { Look::Line };
            let label = if sending { "Sending…" } else if done { "Sync again" } else { "Sync git logins" };
            let to = peer.clone();
            let sync = button(c, SharedString::from(format!("sync-git-{peer}")), look).child(label)
                .when(!ready, |d| d.opacity(0.45).cursor_default())
                .when(ready, |d| d.on_click(cx.listener(move |this, _, _, cx| this.send_git_logins(&to, None, false, None, cx))));
            let from = peer.clone();
            let remove = removable.then(|| button(c, SharedString::from(format!("remove-git-{peer}")), Look::Ghost).child("Remove").on_click(cx.listener(move |this, _, _, cx| this.send_git_logins(&from, None, true, None, cx))));
            let sub = div().flex().items_center().gap(SP_3).text_color(if up { c.muted } else { c.subtle }).when(done, |d| d.child(Icon::new(IconName::CircleCheck).size(ICON_XS))).child(text);
            let tile = match self.machine_view(&peer) {
                Some(m) => super::machines::tile(c, &m, 28.0),
                None => super::machines::device_tile(c, super::machines::machine_icon(None, &name, server), None, 28.0),
            };
            let mut row = orow(c, Some(tile.into_any_element()), name, None).when(server, |r| r.badge(badge(c.muted, "Server"))).sub_el(sub).dim(!up);
            if let Some(remove) = remove {
                row = row.right(remove);
            }
            list = list.child(row.right(sync));
        }
        let foot = div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(c.subtle)
            .child(Icon::new(IconName::Lock).size(ICON_XS))
            .child("Sent end-to-end encrypted, gone when you unpair. Agents there can do what these logins can. SSH keys stay here.");
        Some(sect(c, "Git on other machines").hint("Clone, fetch, push and open pull requests there with your GitHub and other git logins from here.").child(list).child(foot))
    }
}

#[cfg(test)]
mod tests {
    // By name: a glob brings gpui's own `test` along.
    use super::{Given, Login, Sending, outcome, status};
    use serde_json::json;

    fn given(url: &str, user: &str) -> Given {
        Given { peer: "p".into(), url: url.into(), user: user.into(), fp: "ab".into() }
    }

    #[test]
    fn a_machines_line_says_what_it_has_and_what_it_lacks() {
        let here = |l: &[(&str, &str)]| l.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        let both = here(&[("https://github.com", "ann"), ("https://git.example.com", "bee")]);
        let hub = given("https://github.com", "ann");
        let lab = given("https://git.example.com", "bee");
        assert_eq!(status(Some(&both), &[], false, false), ("Offline".into(), false));
        assert_eq!(status(Some(&both), &[&hub], true, true).0, "Sending…");
        assert_eq!(status(None, &[], true, false).0, "Looking for git logins here…");
        assert!(status(Some(&[]), &[], true, false).0.starts_with("No git login found here"));
        assert_eq!(status(Some(&both), &[], true, false), ("Not there yet: github.com as ann, git.example.com as bee".into(), false));
        assert_eq!(status(Some(&both), &[&hub], true, false), ("github.com as ann · not there yet: git.example.com as bee".into(), false));
        assert_eq!(status(Some(&both), &[&hub, &lab], true, false), ("github.com as ann, git.example.com as bee · kept in step".into(), true));
        // Another account since then counts as missing; a login that's gone here doesn't.
        assert!(!status(Some(&here(&[("https://github.com", "cee")])), &[&hub], true, false).1);
        assert!(status(Some(&[]), &[&hub], true, false).1);
        assert!(status(None, &[&hub], true, false).1);
        // Sent, but that machine never said it has it.
        let sent = Given { fp: String::new(), ..hub.clone() };
        assert_eq!(status(Some(&both), &[&sent], true, false), ("No answer yet: github.com as ann · not there yet: git.example.com as bee".into(), false));
        assert_eq!(status(Some(&both), &[&sent, &lab], true, false), ("git.example.com as bee · no answer yet: github.com as ann".into(), false));
    }

    #[test]
    fn answers_name_the_logins_never_their_secrets() {
        let mut s = Sending { peer: "p".into(), machine: "box".into(), logins: Some(vec![Login { url: "https://github.com".into(), user: "ann".into(), secret: "hunter2".into(), gh: true }]), renewal: false, call: None };
        let (ok, text) = outcome(&s, &json!({"t": "ack", "ok": true}));
        assert!(ok && text.contains("box works with github.com as ann") && !text.contains("hunter2"), "{text}");
        assert_eq!(outcome(&s, &json!({"t": "error", "error": "unknown request git.login"})), (false, "Git logins on box: it needs a newer winfer".into()));
        s.logins = None;
        assert_eq!(outcome(&s, &json!({"ok": true})).1, "box no longer has your git logins.");
    }
}
