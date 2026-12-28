//! Introductions: two machines paired with the same desktop pair with each other through it, without
//! a code. S asks, M (a desktop paired with both) passes S's one-time pair link on, V joins with it:
//!
//! ```text
//! all    machines {machines: [{id, name, kind, up, ready}]}   to a desktop: the others I'm paired with;
//!                                                            again on machines.get, sent on every link up
//! S → M  machine.link   {id, machine: V, link}
//! M → V  machine.join   {id, machine: S, name, kind, link}    V is a server: joins; a desktop asks its user
//! V → M → S  machine.linked {id, ok, error?}
//! S → M → V  machine.unlink {id}                              S gave up waiting
//! ```
//! Only desktops are told of machines, ask for a link and introduce others: agents have a shell on
//! servers. The pairing itself is the usual one over a link; each side checks that the other says it's
//! the machine, and of the kind, that M named. M is trusted, as it controls both already: it doesn't
//! learn their key by passing the link on, but a hostile M could pair in the other's place.

use super::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

/// How long both sides wait, a desktop's user included.
const TTL_MS: u64 = 5 * 60 * 1000;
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
}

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
}

#[derive(Default)]
pub(super) struct Intro {
    /// What the paired desktops know, by their id.
    known: HashMap<String, Vec<Known>>,
    /// The paired machines that know introductions, while they're up.
    speaks: HashSet<String>,
    /// What each was told last.
    told: HashMap<String, Value>,
    /// This machine asked: with whom, and the request at the introducer.
    linking: Option<(Linking, Reply)>,
    /// This machine was asked and joins.
    joining: Option<Joining>,
    ask: Option<Ask>,
    passed: HashMap<String, Passed>,
}

fn is_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn name_of(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(64).collect()
}

impl Intro {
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
        *self.0.intro.lock().unwrap() = Intro::default();
        let session = self.0.introduced.lock().unwrap().take();
        self.end_session(session);
    }

    /// `id` was paired some other way: a link with it isn't waited for anymore.
    pub(super) fn intro_paired(&self, id: &str) {
        let linking = self.0.intro.lock().unwrap().linking.take_if(|l| l.0.id == id);
        if let Some((_, request)) = linking {
            self.end_introduced(&request.id);
            self.send(&request.via, json!({"t": "machine.unlink", "id": request.id}));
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
            let others: Vec<Known> = peers.iter().filter(|p| to.kind == Kind::Desktop && self.0.kind == Kind::Desktop && p.peer_id != to.peer_id)
                .map(|p| Known { id: p.peer_id.clone(), name: p.name.clone(), kind: p.kind, up: up.contains(p.peer_id.as_str()), ready: intro.speaks.contains(&p.peer_id) }).collect();
            let msg = json!({"t": "machines", "machines": others});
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
        let stranded: Vec<Passed> = {
            let mut intro = self.0.intro.lock().unwrap();
            intro.known.remove(peer);
            intro.speaks.remove(peer);
            intro.told.remove(peer);
            intro.ask.take_if(|a| a.reply.via == peer);
            let gone: Vec<String> = intro.passed.iter().filter(|(_, p)| p.to == peer).map(|(id, _)| id.clone()).collect();
            gone.iter().filter_map(|id| intro.passed.remove(id)).collect()
        };
        for p in stranded {
            self.send(&p.from, linked(&p.id, &Err("It went offline.".into())));
        }
        self.tell_machines();
    }

    /// The machines this one could be linked with, by name; each once.
    pub fn linkable(&self) -> Vec<Linkable> {
        let me = self.me().id;
        let intro = self.0.intro.lock().unwrap();
        let peers = self.peers();
        let mut out: Vec<Linkable> = Vec::new();
        for via in peers.iter().filter(|p| self.is_up(&p.peer_id)) {
            for k in intro.known.get(&via.peer_id).into_iter().flatten().filter(|k| k.id != me && !peers.iter().any(|p| p.peer_id == k.id)) {
                let new = Linkable { id: k.id.clone(), name: k.name.clone(), kind: k.kind, via: via.peer_id.clone(), via_name: via.name.clone(), up: k.up, ready: k.ready };
                match out.iter_mut().find(|l| l.id == k.id) {
                    // Through the one that can reach it now.
                    Some(l) if (new.up && new.ready) > (l.up && l.ready) => *l = new,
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
        {
            let mut intro = self.0.intro.lock().unwrap();
            if intro.busy() {
                return Err("Another machine is being linked. Try again in a moment.".into());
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
        self.send(&to.via, json!({"t": "machine.link", "id": request.id, "machine": to.id, "link": link.to_url()}));
        Ok(())
    }

    /// Stops waiting for a link, or clears why it failed.
    pub fn link_cancel(&self) {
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
        let (joining, linking) = {
            let mut intro = self.0.intro.lock().unwrap();
            let joining = intro.joining.take_if(|j| j.reply.id == request);
            let linking = intro.linking.take_if(|l| l.1.id == request);
            if let (Some((l, request)), Err(e)) = (&linking, &result) {
                intro.linking = Some((Linking { error: Some(e.clone()), ..l.clone() }, request.clone()));
            }
            (joining, linking)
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
            self.send(&request.via, json!({"t": "machine.unlink", "id": request.id}));
        } else if let (Some((l, _)), Ok(p)) = (linking, &result) {
            // As the user knows it from the machine that introduced them.
            if l.name != p.name {
                self.rename_peer(&p.peer_id, &l.name);
            }
            self.notice(true, format!("Linked with {}.", l.name));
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
                        intro.known.insert(peer.to_string(), known);
                    }
                }
                self.tell_machines();
                self.changed();
            }
            "machines.get" => self.tell_again(peer),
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
            "machine.unlink" => self.on_unlink(peer, &id),
            _ => return false,
        }
        true
    }

    /// `machine.link`: hands a desktop's link to the machine it wants.
    fn pass_on(&self, from: &str, desktop: bool, id: &str, msg: &Value) -> Result<(), String> {
        if !desktop || self.0.kind != Kind::Desktop {
            return Err("Only computers can ask for that.".into());
        }
        let requester = self.paired(from).ok_or("Not paired.")?;
        let to = msg["machine"].as_str().filter(|m| *m != from).and_then(|m| self.paired(m)).ok_or("It isn't paired with that machine anymore.")?;
        // Only a link to itself: not one that would pair the machine with somebody else.
        let link = msg["link"].as_str().filter(|l| PairLink::parse(l).is_some_and(|l| l.i == from)).ok_or("That link wasn't right.")?;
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
            intro.passed.insert(passed.clone(), Passed { from: from.to_string(), id: id.to_string(), to: to.peer_id.clone(), at: now_ms() });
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
            (passed, intro.linking.as_ref().is_some_and(|(l, r)| l.error.is_none() && r.id == id && r.via == peer))
        };
        if let Some(p) = passed {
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
    fn on_unlink(&self, peer: &str, id: &str) {
        let mut intro = self.0.intro.lock().unwrap();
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
        if asked || joins {
            self.changed();
        }
    }
}

/// An error from another machine, cut to what fits a line or two.
fn name_or(text: Option<&str>, or: &str) -> String {
    let text: String = text.unwrap_or_default().chars().filter(|c| !c.is_control()).take(200).collect();
    if text.is_empty() { or.into() } else { text }
}
