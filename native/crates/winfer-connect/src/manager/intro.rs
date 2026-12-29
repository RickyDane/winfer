//! Introductions: two machines paired with the same desktop pair with each other through it, without
//! a code. S asks, M (a desktop paired with both) passes S's one-time pair link on, V joins with it:
//!
//! ```text
//! all    machines {machines: [{id, name, kind, up, ready}]}   to a desktop: the others I'm paired with;
//!                                                            again on machines.get, sent on every link up
//! S → M  machine.link   {id, machine: V, link}
//! M → V  machine.join   {id, machine: S, name, kind, link}    V is a server: joins; a desktop asks its user
//! V → M → S  machine.linked {id, ok, error?}
//! S → M → V  machine.unlink {id, error?, declined?}           S gave up waiting
//! ```
//! Only desktops introduce others, and what a server asks for is never passed on by itself: agents
//! have a shell there. An agent's request (`link_machine`), on a server or a desktop, says who asks
//! and why, and waits for the user's yes at M, or at S if that's a desktop:
//!
//! ```text
//! S → M  machine.link   {id, machine: V, link, ask: {agent, thread, reason}}   to every M that knows V
//! M → S  machine.approved {id}    the user said yes there: S takes it back from the others
//! S → M  machine.approve {id}     the user said yes at S (a desktop)
//! M → S  machine.linked {id, ok: false, error, declined: true}   the user said no, or did lately
//! ```
//! The pairing itself is the usual one over a link; each side checks that the other says it's
//! the machine, and of the kind, that M named. M is trusted, as it controls both already: it doesn't
//! learn their key by passing the link on, but a hostile M could pair in the other's place.

use super::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

/// How long both sides wait, a desktop's user included.
const TTL_MS: u64 = 5 * 60 * 1000;
/// How long agents can't ask again for two machines the user didn't want linked.
const DECLINED_MS: u64 = 10 * 60 * 1000;
/// How long a new link may take to come up before the agent hears of it anyway.
const UP_WAIT: Duration = Duration::from_secs(20);
/// A machine that lists more is not believed.
const MOST: usize = 200;
/// Links passed on at once.
const MOST_PASSED: usize = 20;

/// A machine that another one is paired with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Known {
    id: String,
    name: String,
    #[serde(default)]
    kind: Kind,
    #[serde(default)]
    up: bool,
    /// Its winfer is new enough to be introduced.
    #[serde(default)]
    ready: bool,
}

/// A machine this one can be linked with, through one both are paired with.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Linkable {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// The one that introduces them.
    pub via: String,
    pub via_name: String,
    pub up: bool,
    /// False: its winfer is too old for it.
    pub ready: bool,
    /// The one between them can ask its user for an agent.
    pub asks: bool,
}

/// The agent that asks for a link. All of it is the other machine's word.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkBy {
    /// "Claude Code".
    pub agent: String,
    /// The title of its chat, if it has one.
    pub thread: String,
    pub reason: String,
}

impl LinkBy {
    /// Cut to what the dialog shows, without characters that could rearrange its text.
    fn tidy(&self) -> LinkBy {
        LinkBy { agent: plain(&self.agent, 40), thread: plain(&self.thread, 80), reason: plain(&self.reason, 300) }
    }
}

/// One of the two machines of a [`LinkRequest`], as this machine knows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LinkEnd {
    pub id: String,
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum LinkStage {
    Asking,
    Linking,
    /// `retry`: whoever asked still waits, so it can be tried again.
    Failed { error: String, retry: bool },
}

/// An agent wants two machines linked: the user decides ([`Connect::answer_request`]).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequest {
    pub id: String,
    /// Where the agent runs.
    pub from: LinkEnd,
    pub to: LinkEnd,
    pub by: LinkBy,
    pub stage: LinkStage,
}

/// Hears how an agent's request ended, in words for the agent.
pub type LinkDone = Box<dyn FnOnce(Result<String, String>) + Send>;

/// The link under way, or why the last one failed.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Linking {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub error: Option<String>,
}

/// Another machine wants to link with this one: the user decides ([`Connect::answer_link`]).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkAsk {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub via_name: String,
}

/// Who hears how joining went: the introducer, and its request.
#[derive(Clone)]
struct Reply {
    via: String,
    id: String,
}

struct Ask {
    reply: Reply,
    machine: String,
    name: String,
    kind: Kind,
    link: PairLink,
}

/// A machine this one was asked to pair with, and does.
struct Joining {
    reply: Reply,
    machine: String,
    name: String,
}

/// A link passed on, until it's answered: also when whoever asked is gone meanwhile, as the user is
/// told of the link that may still come of it.
struct Passed {
    from: String,
    id: String,
    to: String,
    at: u64,
    /// The [`Request`] it's for, if the user was asked.
    request: Option<String>,
}

/// An agent's request at the introducer.
struct Request {
    view: LinkRequest,
    /// The id S gave it.
    id: String,
    link: String,
    at: u64,
    /// The user said yes at S, which shows how it goes.
    there: bool,
}

/// An agent's request at the machine it runs on.
struct Asked {
    id: String,
    to: LinkEnd,
    by: LinkBy,
    /// Those asked; only the one that links once the user said yes.
    vias: Vec<String>,
    approved: bool,
    done: LinkDone,
}

#[derive(Default)]
pub(super) struct Intro {
    /// What the paired desktops know, by their id.
    known: HashMap<String, Vec<Known>>,
    /// The paired machines that know introductions, while they're up.
    speaks: HashSet<String>,
    /// Those of them that ask their user for an agent.
    asks: HashSet<String>,
    /// What each was told last.
    told: HashMap<String, Value>,
    /// This machine asked: with whom, and the request at the introducer.
    linking: Option<(Linking, Reply)>,
    /// This machine was asked and joins.
    joining: Option<Joining>,
    ask: Option<Ask>,
    passed: HashMap<String, Passed>,
    requests: Vec<Request>,
    asked: Option<Asked>,
    /// The machines the user didn't want linked, and when.
    declined: HashMap<(String, String), u64>,
}

fn is_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn name_of(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(64).collect()
}

/// One line of at most `most` characters, without control or text direction characters.
fn plain(text: &str, most: usize) -> String {
    let hidden = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let line = text.chars().filter(|c| !hidden(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= most { line } else { line.chars().take(most - 1).chain(['…']).collect() }
}

fn pair_of(a: &str, b: &str) -> (String, String) {
    if a < b { (a.into(), b.into()) } else { (b.into(), a.into()) }
}

fn declined_text(from: &str, to: &str) -> String {
    format!("The user doesn't want {from} and {to} linked. Don't ask again now: do it another way, or tell the user what you need.")
}

impl Intro {
    fn decline(&mut self, a: &str, b: &str) {
        self.declined.retain(|_, at| now_ms() < *at + DECLINED_MS);
        self.declined.insert(pair_of(a, b), now_ms());
    }

    fn was_declined(&self, a: &str, b: &str) -> bool {
        self.declined.get(&pair_of(a, b)).is_some_and(|at| now_ms() < at + DECLINED_MS)
    }

    /// Linking with another machine already: one at a time.
    fn busy(&self) -> bool {
        self.joining.is_some() || self.linking.as_ref().is_some_and(|l| l.0.error.is_none())
    }
}

fn linked(id: &str, result: &Result<(), String>) -> Value {
    json!({"t": "machine.linked", "id": id, "ok": result.is_ok(), "error": result.as_ref().err()})
}

impl Connect {
    // Locks: `intro` first, then `peers` and `links`; never the other way round. `introduced` is
    // held on its own.

    fn notice(&self, ok: bool, text: String) {
        (self.0.on)(Event::Notice { ok, text });
    }

    /// Drops the introduced pairing of `request`, not another one that began since.
    fn end_introduced(&self, request: &str) {
        let session = self.0.introduced.lock().unwrap().take_if(|s| s.expects.as_ref().is_some_and(|e| e.request == request));
        self.end_session(session);
    }

    /// Connect was switched off, and all links with it.
    pub(super) fn intro_off(&self) {
        let before = std::mem::take(&mut *self.0.intro.lock().unwrap());
        if let Some(asked) = before.asked {
            (asked.done)(Err("Winfer Connect was switched off.".into()));
        }
        let session = self.0.introduced.lock().unwrap().take();
        self.end_session(session);
    }

    /// `id` was paired some other way: a link with it isn't waited for anymore.
    pub(super) fn intro_paired(&self, id: &str) {
        let (linking, asked) = {
            let mut intro = self.0.intro.lock().unwrap();
            (intro.linking.take_if(|l| l.0.id == id), intro.asked.take_if(|a| a.to.id == id))
        };
        if let Some((_, request)) = linking {
            self.end_introduced(&request.id);
            for via in asked.as_ref().map_or(vec![request.via.clone()], |a| a.vias.clone()) {
                self.send(&via, json!({"t": "machine.unlink", "id": request.id}));
            }
        }
        if let Some(asked) = asked {
            self.asked_over(asked, Ok(()));
        }
    }

    fn paired(&self, id: &str) -> Option<Peer> {
        self.0.peers.lock().unwrap().iter().find(|p| p.peer_id == id).cloned()
    }

    /// Tells each machine that's up which others it can be linked with, when that changed.
    pub(super) fn tell_machines(&self) {
        let mut intro = self.0.intro.lock().unwrap();
        let peers = self.peers();
        let up: HashSet<&str> = peers.iter().map(|p| p.peer_id.as_str()).filter(|p| self.is_up(p)).collect();
        for to in peers.iter().filter(|p| up.contains(p.peer_id.as_str())) {
            let others: Vec<Known> = peers.iter().filter(|p| self.0.kind == Kind::Desktop && p.peer_id != to.peer_id)
                .map(|p| Known { id: p.peer_id.clone(), name: p.name.clone(), kind: p.kind, up: up.contains(p.peer_id.as_str()), ready: intro.speaks.contains(&p.peer_id) }).collect();
            let msg = json!({"t": "machines", "machines": others, "asks": self.0.kind == Kind::Desktop});
            if intro.told.get(&to.peer_id) != Some(&msg) {
                self.send(&to.peer_id, msg.clone());
                intro.told.insert(to.peer_id.clone(), msg);
            }
        }
    }

    /// A machine's link came up: it may be another version of itself, and hears everything again. It
    /// may not have noticed that the link was gone, so it's asked, too.
    pub(super) fn intro_up(&self, peer: &str) {
        self.send(peer, json!({"t": "machines.get"}));
        self.tell_again(peer);
    }

    fn tell_again(&self, peer: &str) {
        self.0.intro.lock().unwrap().told.remove(peer);
        self.tell_machines();
    }

    /// A machine went away, with what only it could do.
    pub(super) fn intro_down(&self, peer: &str) {
        let (stranded, asked): (Vec<Passed>, _) = {
            let mut intro = self.0.intro.lock().unwrap();
            intro.known.remove(peer);
            intro.speaks.remove(peer);
            intro.asks.remove(peer);
            intro.told.remove(peer);
            // Nobody waits for the answer anymore.
            intro.requests.retain(|r| r.view.from.id != peer);
            // Approved, it may still work without the one between them.
            let asked = intro.asked.take_if(|a| {
                let among = a.vias.iter().any(|v| v == peer);
                a.vias.retain(|v| a.approved || v != peer);
                among && a.vias.is_empty()
            });
            intro.ask.take_if(|a| a.reply.via == peer);
            let gone: Vec<String> = intro.passed.iter().filter(|(_, p)| p.to == peer).map(|(id, _)| id.clone()).collect();
            (gone.iter().filter_map(|id| intro.passed.remove(id)).collect(), asked)
        };
        for p in stranded {
            match &p.request {
                Some(key) => self.request_failed(key, "It went offline.".into()),
                None => self.send(&p.from, linked(&p.id, &Err("It went offline.".into()))),
            }
        }
        if let Some(asked) = asked {
            self.intro_drop(&asked.id);
            self.asked_over(asked, Err("The machine that would have linked them went offline.".into()));
        }
        self.tell_machines();
        self.changed();
    }

    /// The machines this one could be linked with, by name; each once.
    pub fn linkable(&self) -> Vec<Linkable> {
        let me = self.me().id;
        let intro = self.0.intro.lock().unwrap();
        let peers = self.peers();
        let mut out: Vec<Linkable> = Vec::new();
        for via in peers.iter().filter(|p| self.is_up(&p.peer_id)) {
            for k in intro.known.get(&via.peer_id).into_iter().flatten().filter(|k| k.id != me && !peers.iter().any(|p| p.peer_id == k.id)) {
                let new = Linkable { id: k.id.clone(), name: k.name.clone(), kind: k.kind, via: via.peer_id.clone(), via_name: via.name.clone(), up: k.up, ready: k.ready, asks: intro.asks.contains(&via.peer_id) };
                match out.iter_mut().find(|l| l.id == k.id) {
                    // Through the one that can reach it now.
                    Some(l) if (new.up && new.ready, new.asks) > (l.up && l.ready, l.asks) => *l = new,
                    Some(_) => {}
                    None => out.push(new),
                }
            }
        }
        out.sort_by_key(|l| (l.name.to_lowercase(), l.id.clone()));
        out
    }

    pub(super) fn linking(&self) -> Option<Linking> {
        self.0.intro.lock().unwrap().linking.as_ref().map(|l| l.0.clone())
    }

    pub(super) fn link_ask(&self) -> Option<LinkAsk> {
        let intro = self.0.intro.lock().unwrap();
        let a = intro.ask.as_ref().filter(|a| now_ms() < a.link.x)?;
        let via_name = self.paired(&a.reply.via)?.name;
        Some(LinkAsk { id: a.reply.id.clone(), name: a.name.clone(), kind: a.kind, via_name })
    }

    /// Whether [`Self::link_machine`] has to wait for another link.
    pub fn link_busy(&self) -> bool {
        self.0.intro.lock().unwrap().busy()
    }

    /// Pairs with a machine of [`Self::linkable`] through the one that knows it.
    pub fn link_machine(&self, id: &str) -> Result<(), String> {
        self.start_link(id, None)
    }

    /// `asked`: for an agent, once the user says yes.
    fn start_link(&self, id: &str, asked: Option<(LinkBy, LinkDone)>) -> Result<(), String> {
        let to = self.linkable().into_iter().find(|l| l.id == id).ok_or("That machine can't be linked anymore.")?;
        if !to.up {
            return Err(format!("{} is offline.", to.name));
        }
        if !to.ready {
            return Err(format!("Update winfer on {} first.", to.name));
        }
        let me = self.me();
        let relay_url = self.config().relay_url();
        let (mut link, key) = PairLink::new(&me, &relay_url, now_ms());
        link.x = now_ms() + TTL_MS;
        let request = Reply { via: to.via.clone(), id: crate::crypto::b64(&crate::crypto::random::<16>()) };
        let mut msg = json!({"t": "machine.link", "id": request.id, "machine": to.id, "link": link.to_url()});
        let mut vias = vec![to.via.clone()];
        {
            let mut intro = self.0.intro.lock().unwrap();
            if intro.busy() {
                return Err("Another machine is being linked. Try again in a moment.".into());
            }
            if let Some((by, done)) = asked {
                if !to.asks {
                    return Err(format!("Update winfer on {} first: it can't ask the user about this yet.", to.via_name));
                }
                if intro.was_declined(&me.id, &to.id) {
                    return Err(declined_text(&me.name, &to.name));
                }
                // The user may sit at any of those that know both.
                vias = intro.known.iter().filter(|(via, known)| intro.asks.contains(*via) && known.iter().any(|k| k.id == to.id && k.up && k.ready)).map(|(via, _)| via.clone()).collect();
                let by = by.tidy();
                msg["ask"] = json!(by);
                intro.asked = Some(Asked { id: request.id.clone(), to: LinkEnd { id: to.id.clone(), name: to.name.clone(), kind: to.kind }, by, vias: vias.clone(), approved: false, done });
            }
            intro.linking = Some((Linking { id: to.id.clone(), name: to.name.clone(), kind: to.kind, error: None }, request.clone()));
        }
        let status = PairStatus::Waiting { side: "host", link: None, expires_at: Some(link.x) };
        self.start_link_pairing(Side::Host, me, key, &relay_url, status, true, link.x, Some(Expected { id: to.id.clone(), kind: to.kind, request: request.id.clone() }));
        // Cancelled in this moment: its session is over, too.
        if !self.0.intro.lock().unwrap().linking.as_ref().is_some_and(|l| l.1.id == request.id) {
            self.end_introduced(&request.id);
            return Ok(());
        }
        for via in vias {
            self.send(&via, msg.clone());
        }
        self.changed();
        Ok(())
    }

    /// Links with the machine an agent names, if the user agrees; `done` hears how it ended. An
    /// error: they weren't asked, and `done` isn't called.
    pub fn request_link(&self, machine: &str, by: LinkBy, done: LinkDone) -> Result<(), String> {
        let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let is = |id: &str, name: &str| id == machine || norm(name) == norm(machine);
        if by.reason.trim().is_empty() {
            return Err("Say in `reason` what you need the machine for: the user reads it.".into());
        }
        let all = self.linkable();
        let found: Vec<&Linkable> = all.iter().filter(|l| is(&l.id, &l.name)).collect();
        match found[..] {
            [one] => self.start_link(&one.id, Some((by, done))),
            [] => {
                if let Some(p) = self.peers().iter().find(|p| is(&p.peer_id, &p.name)) {
                    return Err(format!("{} is linked with this machine already.", p.name));
                }
                let names: Vec<&str> = all.iter().map(|l| l.name.as_str()).collect();
                Err(format!("No machine called “{machine}” that could be linked. {}", if names.is_empty() { "There are none.".into() } else { format!("Could be: {}.", names.join(", ")) }))
            }
            _ => Err(format!("Several machines are called “{machine}”. Use one's id: {}.", found.iter().map(|l| format!("{} (via {})", l.id, l.via_name)).collect::<Vec<_>>().join(", "))),
        }
    }

    /// Tells the agent how its request ended.
    fn asked_over(&self, asked: Asked, result: Result<(), String>) {
        let Asked { to, approved, done, .. } = asked;
        match result {
            Ok(()) => {
                let this = self.clone();
                // Its tools work once the new link is up.
                self.0.rt.spawn(async move {
                    let start = Instant::now();
                    while !this.is_up(&to.id) && start.elapsed() < UP_WAIT {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    let name = this.paired(&to.id).map_or(to.name, |p| p.name);
                    let up = if this.is_up(&to.id) { "Its panes and workspaces are reachable now: list_remote_panes, spawn_remote_agent." } else { "It isn't online yet; list_machines shows when it is." };
                    done(Ok(format!("The user agreed: {name} is linked with this machine. {up}")));
                });
            }
            Err(e) => {
                if approved && self.0.kind == Kind::Desktop {
                    self.notice(false, format!("Couldn't link with {}: {e}", to.name));
                }
                done(Err(e));
            }
        }
    }

    /// Ends the pairing an agent's request `id` waits on.
    fn intro_drop(&self, id: &str) {
        self.0.intro.lock().unwrap().linking.take_if(|l| l.1.id == id);
        self.end_introduced(id);
    }

    /// The agents' requests the user can answer here, the oldest first.
    pub fn link_requests(&self) -> Vec<LinkRequest> {
        let me = self.me();
        let intro = self.0.intro.lock().unwrap();
        let own = intro.asked.as_ref().filter(|_| self.0.kind == Kind::Desktop).map(|a| LinkRequest {
            id: a.id.clone(),
            from: LinkEnd { id: me.id, name: me.name, kind: self.0.kind },
            to: a.to.clone(),
            by: a.by.clone(),
            stage: if a.approved { LinkStage::Linking } else { LinkStage::Asking },
        });
        intro.requests.iter().filter(|r| !r.there && now_ms() < r.at + TTL_MS).map(|r| r.view.clone()).chain(own).collect()
    }

    /// The user's answer to a [`LinkRequest`]: yes links them, or tries again; no declines, cancels
    /// or closes it, whatever it's at.
    pub fn answer_request(&self, id: &str, yes: bool) {
        let own = self.0.intro.lock().unwrap().asked.as_ref().is_some_and(|a| a.id == id);
        match (own, yes) {
            (true, true) => self.approve_own(id),
            (true, false) => self.decline_own(id),
            (false, true) => self.approve(id, false),
            (false, false) => self.decline(id),
        }
        self.changed();
    }

    /// Yes, here where the agent runs: one of those asked links them.
    fn approve_own(&self, id: &str) {
        let vias = {
            let mut intro = self.0.intro.lock().unwrap();
            let Some(a) = intro.asked.as_mut().filter(|a| a.id == id && !a.approved) else { return };
            a.approved = true;
            let vias = a.vias.clone();
            a.vias.truncate(1);
            vias
        };
        for (i, via) in vias.iter().enumerate() {
            self.send(via, json!({"t": if i == 0 { "machine.approve" } else { "machine.unlink" }, "id": id}));
        }
    }

    fn decline_own(&self, id: &str) {
        let me = self.me();
        let asked = {
            let mut intro = self.0.intro.lock().unwrap();
            let Some(a) = intro.asked.take_if(|a| a.id == id) else { return };
            intro.decline(&me.id, &a.to.id);
            a
        };
        self.intro_drop(id);
        for via in &asked.vias {
            self.send(via, json!({"t": "machine.unlink", "id": id, "declined": true}));
        }
        let text = declined_text(&me.name, &asked.to.name);
        // Their own no needs no notice.
        self.asked_over(Asked { approved: false, ..asked }, Err(text));
    }

    /// `machine.link` with `ask`: the user here decides. The error's flag: they already did.
    fn on_request(&self, from: &str, id: &str, msg: &Value) -> Result<(), (String, bool)> {
        let no = |e: String| (e, false);
        if self.0.kind != Kind::Desktop {
            return Err(no("Only a computer can ask its user.".into()));
        }
        let (requester, to, link) = self.link_ends(from, msg).map_err(no)?;
        {
            let mut intro = self.0.intro.lock().unwrap();
            if intro.was_declined(from, &to.peer_id) {
                return Err((declined_text(&requester.name, &to.name), true));
            }
            if !intro.speaks.contains(&to.peer_id) {
                return Err(no(format!("Update winfer on {} first.", to.name)));
            }
            // A machine asks one at a time: what it asked before is over.
            intro.requests.retain(|r| r.view.from.id != from && now_ms() < r.at + TTL_MS);
            if intro.requests.len() >= MOST_PASSED {
                return Err(no("Too many machines are being linked. Try again in a moment.".into()));
            }
            let end = |p: &Peer| LinkEnd { id: p.peer_id.clone(), name: p.name.clone(), kind: p.kind };
            let by: LinkBy = serde_json::from_value(msg["ask"].clone()).unwrap_or_default();
            let view = LinkRequest { id: crate::crypto::b64(&crate::crypto::random::<16>()), from: end(&requester), to: end(&to), by: by.tidy(), stage: LinkStage::Asking };
            intro.requests.push(Request { view, id: id.to_string(), link, at: now_ms(), there: false });
        }
        self.changed();
        Ok(())
    }

    /// Passes the link of a request on. `there`: the user said yes at the machine that asks.
    fn approve(&self, key: &str, there: bool) {
        let (from, to, link, id) = {
            let mut intro = self.0.intro.lock().unwrap();
            let Some(r) = intro.requests.iter_mut().find(|r| r.view.id == key) else { return };
            if !matches!(r.view.stage, LinkStage::Asking | LinkStage::Failed { retry: true, .. }) {
                return;
            }
            r.view.stage = LinkStage::Linking;
            r.there = there;
            (r.view.from.id.clone(), r.view.to.id.clone(), r.link.clone(), r.id.clone())
        };
        if !there {
            self.send(&from, json!({"t": "machine.approved", "id": id}));
        }
        if let Err(e) = self.hand_on(&from, &to, &link, &id, Some(key.to_string())) {
            self.request_failed(key, e);
        }
    }

    /// No to a request, or enough of it.
    fn decline(&self, key: &str) {
        let (r, passed) = {
            let mut intro = self.0.intro.lock().unwrap();
            let Some(i) = intro.requests.iter().position(|r| r.view.id == key) else { return };
            let r = intro.requests.remove(i);
            if !matches!(r.view.stage, LinkStage::Failed { .. }) {
                intro.decline(&r.view.from.id, &r.view.to.id);
            }
            // Kept: it may be too late, and then the user hears of the link.
            let passed: Vec<(String, String)> = intro.passed.iter().filter(|(_, p)| p.request.as_deref() == Some(key)).map(|(k, p)| (k.clone(), p.to.clone())).collect();
            (r, passed)
        };
        for (k, to) in passed {
            self.send(&to, json!({"t": "machine.unlink", "id": k}));
        }
        let (error, declined) = match r.view.stage {
            LinkStage::Failed { error, .. } => (format!("The user agreed, but {} couldn't be linked: {error}", r.view.to.name), false),
            _ => (declined_text(&r.view.from.name, &r.view.to.name), true),
        };
        let mut msg = linked(&r.id, &Err(error));
        msg["declined"] = json!(declined);
        self.send(&r.view.from.id, msg);
    }

    /// A request that was agreed to came to nothing: the user can try again while S waits.
    fn request_failed(&self, key: &str, error: String) {
        let tell = {
            let mut intro = self.0.intro.lock().unwrap();
            let Some(i) = intro.requests.iter().position(|r| r.view.id == key) else { return };
            if intro.requests[i].there {
                let r = intro.requests.remove(i);
                Some((r.view.from.id, linked(&r.id, &Err(error))))
            } else {
                // Whoever asked gave up first, and said why.
                if !matches!(intro.requests[i].view.stage, LinkStage::Failed { .. }) {
                    intro.requests[i].view.stage = LinkStage::Failed { error, retry: true };
                }
                None
            }
        };
        if let Some((to, msg)) = tell {
            self.send(&to, msg);
        }
        self.changed();
    }

    /// `machine.approved`: the user agreed at `via`, which links them; the others stop asking.
    fn on_approved(&self, via: &str, id: &str) {
        let not: Vec<String> = {
            let mut intro = self.0.intro.lock().unwrap();
            match intro.asked.as_mut().filter(|a| a.id == id && a.vias.iter().any(|v| v == via)) {
                Some(a) => {
                    a.approved = true;
                    std::mem::replace(&mut a.vias, vec![via.to_string()]).into_iter().filter(|v| v != via).collect()
                }
                // Agreed to elsewhere already, or given up.
                None => vec![via.to_string()],
            }
        };
        for v in not {
            self.send(&v, json!({"t": "machine.unlink", "id": id}));
        }
        self.changed();
    }

    /// Stops waiting for a link, or clears why it failed.
    pub fn link_cancel(&self) {
        let own = self.0.intro.lock().unwrap().asked.as_ref().map(|a| a.id.clone());
        if let Some(id) = own {
            self.decline_own(&id);
            return self.changed();
        }
        let linking = self.0.intro.lock().unwrap().linking.take();
        if let Some((l, request)) = linking
            && l.error.is_none()
        {
            self.end_introduced(&request.id);
            self.send(&request.via, json!({"t": "machine.unlink", "id": request.id}));
        }
        self.changed();
    }

    /// The user's answer to [`LinkAsk`]; the error says why a yes came to nothing.
    pub fn answer_link(&self, id: &str, yes: bool) -> Result<(), String> {
        let ask = self.0.intro.lock().unwrap().ask.take_if(|a| a.reply.id == id).ok_or("It no longer waits for that answer.")?;
        let result = if yes {
            self.join(ask)
        } else {
            self.send(&ask.reply.via, linked(&ask.reply.id, &Err(format!("{} declined.", self.me().name))));
            Ok(())
        };
        self.changed();
        result
    }

    /// Joins with the link, or says why not, here and to the introducer.
    fn join(&self, ask: Ask) -> Result<(), String> {
        let refuse = |why: &str| {
            let result = Err(why.to_string());
            self.send(&ask.reply.via, linked(&ask.reply.id, &result));
            result
        };
        // A pairing that's there isn't replaced: the introducer could put itself in its place.
        if self.paired(&ask.machine).is_some() {
            return refuse("It's paired with this machine already. Unpair it there first.");
        }
        let Some(key) = ask.link.key().filter(|_| now_ms() < ask.link.x) else { return refuse("It took too long.") };
        {
            let mut intro = self.0.intro.lock().unwrap();
            if intro.busy() {
                drop(intro);
                return refuse("It's linking with another machine. Try again in a moment.");
            }
            intro.joining = Some(Joining { reply: ask.reply.clone(), machine: ask.machine.clone(), name: ask.name.clone() });
        }
        let status = PairStatus::Waiting { side: "joiner", link: None, expires_at: Some(ask.link.x) };
        // The introducer doesn't choose how long.
        let expires = ask.link.x.min(now_ms() + TTL_MS);
        self.start_link_pairing(Side::Joiner, self.me(), key, &ask.link.u, status, true, expires, Some(Expected { id: ask.machine.clone(), kind: ask.kind, request: ask.reply.id.clone() }));
        // Taken back in this moment.
        if !self.0.intro.lock().unwrap().joining.as_ref().is_some_and(|j| j.reply.id == ask.reply.id) {
            self.end_introduced(&ask.reply.id);
        }
        Ok(())
    }

    /// How the introduced pairing of `request` ended here.
    pub(super) fn intro_over(&self, request: &str, result: Result<Paired, String>) {
        let (joining, linking, asked) = {
            let mut intro = self.0.intro.lock().unwrap();
            let joining = intro.joining.take_if(|j| j.reply.id == request);
            let linking = intro.linking.take_if(|l| l.1.id == request);
            let asked = intro.asked.take_if(|a| a.id == request);
            // An agent hears it itself.
            if let (Some((l, request)), Err(e), None) = (&linking, &result, &asked) {
                intro.linking = Some((Linking { error: Some(e.clone()), ..l.clone() }, request.clone()));
            }
            (joining, linking, asked)
        };
        if let Some(Joining { reply, name, .. }) = joining {
            self.send(&reply.via, linked(&reply.id, &result.as_ref().map(|_| ()).map_err(Clone::clone)));
            match &result {
                Ok(p) => {
                    let via = self.paired(&reply.via).map_or("another machine".into(), |p| p.name);
                    self.notice(true, format!("{} is now linked with this machine, through {via}.", p.name));
                }
                Err(e) => self.notice(false, format!("Couldn't link with {name}: {e}")),
            }
        } else if let (Some((_, request)), Err(_)) = (&linking, &result) {
            // The other side may still wait: the word on the pairing's own connection can get lost.
            for via in asked.as_ref().map_or(vec![request.via.clone()], |a| a.vias.clone()) {
                self.send(&via, json!({"t": "machine.unlink", "id": request.id, "error": result.as_ref().err()}));
            }
        } else if let (Some((l, _)), Ok(p)) = (linking, &result) {
            // As the user knows it from the machine that introduced them.
            if l.name != p.name {
                self.rename_peer(&p.peer_id, &l.name);
            }
            self.notice(true, format!("Linked with {}.", l.name));
        }
        if let Some(asked) = asked {
            let unanswered = !asked.approved;
            self.asked_over(asked, result.map(|_| ()).map_err(|e| if unanswered && e == EXPIRED { "The user didn't answer within 5 minutes.".into() } else { e }));
        }
        self.changed();
    }

    /// Takes the messages about introductions; false for all others.
    pub(super) fn on_intro(&self, peer: &str, msg: &Value) -> bool {
        let id = msg["id"].as_str().filter(|i| i.len() <= 64).unwrap_or_default().to_string();
        let desktop = self.paired(peer).is_some_and(|p| p.kind == Kind::Desktop);
        match msg["t"].as_str().unwrap_or_default() {
            "machines" => {
                let mut known: Vec<Known> = msg["machines"].as_array().into_iter().flatten().take(MOST).filter_map(|m| serde_json::from_value(m.clone()).ok()).filter(|k: &Known| is_id(&k.id)).collect();
                known.iter_mut().for_each(|k| k.name = name_of(&k.name));
                {
                    let mut intro = self.0.intro.lock().unwrap();
                    intro.speaks.insert(peer.to_string());
                    if desktop {
                        if msg["asks"] == true {
                            intro.asks.insert(peer.to_string());
                        }
                        intro.known.insert(peer.to_string(), known);
                    }
                }
                self.tell_machines();
                self.changed();
            }
            "machines.get" => self.tell_again(peer),
            "machine.link" if msg["ask"].is_object() => {
                if let Err((e, declined)) = self.on_request(peer, &id, msg) {
                    let mut msg = linked(&id, &Err(e));
                    msg["declined"] = json!(declined);
                    self.send(peer, msg);
                }
            }
            "machine.approve" => {
                // Only a user's machine can say what its user wants.
                let key = self.0.intro.lock().unwrap().requests.iter().find(|r| r.view.from.id == peer && r.id == id).map(|r| r.view.id.clone()).filter(|_| desktop);
                if let Some(key) = key {
                    self.approve(&key, true);
                    self.changed();
                }
            }
            "machine.approved" => self.on_approved(peer, &id),
            "machine.link" => {
                if let Err(e) = self.pass_on(peer, desktop, &id, msg) {
                    self.send(peer, linked(&id, &Err(e)));
                }
            }
            "machine.join" => {
                let link = msg["link"].as_str().and_then(PairLink::parse);
                let machine = msg["machine"].as_str().unwrap_or_default().to_string();
                let ask = link.filter(|l| desktop && is_id(&machine) && l.i == machine && machine != self.me().id && machine != peer)
                    .map(|link| Ask { reply: Reply { via: peer.to_string(), id: id.clone() }, name: name_of(msg["name"].as_str().unwrap_or("winfer")), kind: serde_json::from_value(msg["kind"].clone()).unwrap_or_default(), machine, link });
                let Some(ask) = ask else {
                    self.send(peer, linked(&id, &Err("That link wasn't right.".into())));
                    return true;
                };
                // Asked again for the same machine: whoever asked before gave up.
                let before = self.0.intro.lock().unwrap().joining.take_if(|j| j.reply.via == peer && j.machine == ask.machine);
                if let Some(j) = before {
                    self.end_introduced(&j.reply.id);
                }
                if self.0.kind == Kind::Server || self.paired(&ask.machine).is_some() {
                    let _ = self.join(ask);
                    return true;
                }
                {
                    let mut intro = self.0.intro.lock().unwrap();
                    intro.ask.take_if(|a| a.reply.via == peer && a.machine == ask.machine);
                    if intro.ask.as_ref().is_some_and(|a| now_ms() < a.link.x) {
                        drop(intro);
                        self.send(peer, linked(&id, &Err("It's being asked about another machine. Try again in a moment.".into())));
                        return true;
                    }
                    intro.ask = Some(ask);
                }
                self.changed();
            }
            "machine.linked" => self.on_linked(peer, &id, msg),
            "machine.unlink" => self.on_unlink(peer, &id, msg),
            _ => return false,
        }
        true
    }

    /// `machine.link`: hands a desktop's link to the machine it wants.
    fn pass_on(&self, from: &str, desktop: bool, id: &str, msg: &Value) -> Result<(), String> {
        if !desktop || self.0.kind != Kind::Desktop {
            return Err("Only computers can ask for that.".into());
        }
        let (_, to, link) = self.link_ends(from, msg)?;
        self.hand_on(from, &to.peer_id, &link, id, None)
    }

    /// Who wants to be linked with whom, and the link for it.
    fn link_ends(&self, from: &str, msg: &Value) -> Result<(Peer, Peer, String), String> {
        let requester = self.paired(from).ok_or("Not paired.")?;
        let to = msg["machine"].as_str().filter(|m| *m != from).and_then(|m| self.paired(m)).ok_or("It isn't paired with that machine anymore.")?;
        // Only a link to itself: not one that would pair the machine with somebody else.
        let link = msg["link"].as_str().filter(|l| PairLink::parse(l).is_some_and(|l| l.i == from)).ok_or("That link wasn't right.")?.to_string();
        if !self.is_up(&to.peer_id) {
            return Err(format!("{} is offline.", to.name));
        }
        Ok((requester, to, link))
    }

    /// Passes the link of `from`'s request `id` on to `to`.
    fn hand_on(&self, from: &str, to: &str, link: &str, id: &str, request: Option<String>) -> Result<(), String> {
        let requester = self.paired(from).ok_or("Not paired.")?;
        let to = self.paired(to).ok_or("It isn't paired with that machine anymore.")?;
        if !self.is_up(&to.peer_id) {
            return Err(format!("{} is offline.", to.name));
        }
        let passed = crate::crypto::b64(&crate::crypto::random::<16>());
        {
            let mut intro = self.0.intro.lock().unwrap();
            if !intro.speaks.contains(&to.peer_id) {
                return Err(format!("Update winfer on {} first.", to.name));
            }
            intro.passed.retain(|_, p| now_ms() < p.at + TTL_MS);
            if intro.passed.len() >= MOST_PASSED {
                return Err("Too many machines are being linked. Try again in a moment.".into());
            }
            intro.passed.insert(passed.clone(), Passed { from: from.to_string(), id: id.to_string(), to: to.peer_id.clone(), at: now_ms(), request });
        }
        self.send(&to.peer_id, json!({"t": "machine.join", "id": passed, "machine": from, "name": requester.name, "kind": requester.kind, "link": link}));
        Ok(())
    }

    /// `machine.linked`: for a link this machine passed on, or for its own.
    fn on_linked(&self, peer: &str, id: &str, msg: &Value) {
        let error = (msg["ok"] != true).then(|| name_or(msg["error"].as_str(), "It didn't work."));
        let (passed, own) = {
            let mut intro = self.0.intro.lock().unwrap();
            let passed = intro.passed.get(id).is_some_and(|p| p.to == peer).then(|| intro.passed.remove(id)).flatten();
            let own = match intro.asked.as_mut().filter(|a| a.id == id) {
                // One of several that were asked can't: the others may. The user's no counts for all.
                Some(a) => {
                    let among = a.vias.iter().any(|v| v == peer);
                    if among && msg["declined"] != true && a.vias.len() > 1 {
                        a.vias.retain(|v| v != peer);
                        return;
                    }
                    among
                }
                None => intro.linking.as_ref().is_some_and(|(l, r)| l.error.is_none() && r.id == id && r.via == peer),
            };
            (passed, own)
        };
        if let Some(p) = passed {
            if let Some(key) = &p.request {
                // Whoever asked still waits, and the user can try again.
                let there = self.0.intro.lock().unwrap().requests.iter().any(|r| r.view.id == *key);
                if let (Some(e), true) = (&error, there) {
                    return self.request_failed(key, e.clone());
                }
                self.0.intro.lock().unwrap().requests.retain(|r| r.view.id != *key);
                self.changed();
            }
            self.send(&p.from, linked(&p.id, &error.clone().map_or(Ok(()), Err)));
            if let (None, Some(a), Some(b)) = (&error, self.paired(&p.from), self.paired(&p.to)) {
                self.notice(true, format!("{} is now linked with {}.", a.name, b.name));
            }
        } else if let Some(e) = error.filter(|_| own) {
            self.end_introduced(id);
            self.intro_over(id, Err(e));
        }
    }

    /// `machine.unlink`: whoever asked doesn't wait anymore.
    fn on_unlink(&self, peer: &str, id: &str, msg: &Value) {
        let mut intro = self.0.intro.lock().unwrap();
        let mut requests = false;
        if let Some(i) = intro.requests.iter().position(|r| r.view.from.id == peer && r.id == id) {
            requests = true;
            let desktop = self.paired(peer).is_some_and(|p| p.kind == Kind::Desktop);
            let (from, to) = (intro.requests[i].view.from.id.clone(), intro.requests[i].view.to.id.clone());
            if msg["declined"] == true && desktop {
                intro.decline(&from, &to);
            }
            // What the user agreed to here ends where they see it; a question just goes away.
            let r = &mut intro.requests[i];
            match &mut r.view.stage {
                LinkStage::Failed { retry, .. } => *retry = false,
                LinkStage::Linking if !r.there && msg["declined"] != true && msg["error"].is_string() => r.view.stage = LinkStage::Failed { error: name_or(msg["error"].as_str(), "It didn't work."), retry: false },
                _ => {
                    intro.requests.remove(i);
                }
            }
        }
        let asked = intro.ask.take_if(|a| a.reply.via == peer && a.reply.id == id).is_some();
        let joins = intro.joining.take_if(|j| j.reply.via == peer && j.reply.id == id).is_some();
        // Kept: it may be too late, and then the user hears of the link.
        let passed: Vec<(String, String)> = intro.passed.iter().filter(|(_, p)| p.from == peer && p.id == id).map(|(k, p)| (k.clone(), p.to.clone())).collect();
        drop(intro);
        for (k, to) in passed {
            self.send(&to, json!({"t": "machine.unlink", "id": k}));
        }
        if joins {
            self.end_introduced(id);
        }
        if asked || joins || requests {
            self.changed();
        }
    }
}

/// An error from another machine, cut to what fits a line or two.
fn name_or(text: Option<&str>, or: &str) -> String {
    let text: String = text.unwrap_or_default().chars().filter(|c| !c.is_control()).take(200).collect();
    if text.is_empty() { or.into() } else { text }
}

/// The agents' tool for [`Connect::request_link`].
pub const LINK_TOOL: &str = "link_machine";

pub fn link_tool() -> Value {
    json!({"name": LINK_TOOL, "description": "Link this machine with another of the user's machines that isn't paired with it yet, but with one that is: list_machines shows them under \"Could be linked\". Use it when the user wants something done on such a machine. The user is asked in winfer and has to agree; this waits up to 5 minutes for the answer, and then the machine is reachable like any paired one. Agents on the two machines can control each other from then on, so ask only when the task needs it, and don't ask again after a no.", "inputSchema": {"type": "object", "properties": {
        "machine": {"type": "string", "description": "Its name from list_machines"},
        "reason": {"type": "string", "description": "What you need it for, in one short sentence the user reads, e.g. \"Run the release tests on atlas.\""}
    }, "required": ["machine", "reason"]}})
}

/// The line of `list_machines` about those that [`LINK_TOOL`] can link.
pub fn linkable_line(all: &[Linkable]) -> Option<String> {
    let row = |l: &Linkable| {
        let kind = if l.kind == Kind::Server { "server" } else { "desktop" };
        let state = if !l.up { ", offline" } else if !l.ready { ", needs a newer winfer" } else { "" };
        format!("{} ({kind}, via {}{state})", l.name, l.via_name)
    };
    (!all.is_empty()).then(|| format!("Could be linked ({LINK_TOOL}; the user is asked): {}", all.iter().map(row).collect::<Vec<_>>().join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agents_words_cant_disguise_the_question() {
        let by = LinkBy { agent: "Claude\nCode".into(), thread: "a\u{202e}b\u{200b}".into(), reason: format!("  x\t\r\n y {}", "z".repeat(400)) }.tidy();
        assert_eq!((by.agent.as_str(), by.thread.as_str()), ("Claude Code", "ab"));
        assert!(by.reason.starts_with("x y zz") && by.reason.ends_with('…') && by.reason.chars().count() == 300);
    }

    #[test]
    fn a_no_counts_for_both_directions_and_not_forever() {
        let mut intro = Intro::default();
        intro.decline("a", "b");
        assert!(intro.was_declined("b", "a") && !intro.was_declined("a", "c"));
        intro.declined.insert(pair_of("a", "b"), now_ms() - DECLINED_MS - 1);
        assert!(!intro.was_declined("a", "b"));
    }
}
