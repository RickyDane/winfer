//! A server's setup as its card in the chat shows it: from the question to the user until it's ready.
//! Kept in a file, so that the cards of older chats still say how it went.

use super::Facts;
use super::api::Provider;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The parts of a setup, in order.
pub const PARTS: [&str; 5] = ["Order", "Start", "WinferOS", "Pair", "Sign-ins"];
/// Older setups than this many are forgotten; their calls show as plain ones again.
const KEPT: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "is")]
pub enum State {
    /// The user hasn't said yes yet.
    Asking,
    Running,
    /// `trouble`: what didn't work beside it.
    Ready { trouble: Option<Trouble> },
    /// `there`: the server exists and costs money.
    Failed { why: String, there: bool },
    Declined,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "is", content = "why")]
pub enum Trouble {
    Unpaired(String),
    /// Not all sign-ins arrived.
    Logins(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Setup {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub place: String,
    pub size: String,
    /// "$40", a month.
    pub price: String,
    pub taxed: bool,
    /// The sign-ins it gets: "Codex: Work".
    pub logins: Vec<String>,
    /// The server is there already.
    pub again: bool,
    /// And it worked: this only brings it up to date.
    #[serde(default)]
    pub update: bool,
    /// The WinferOS it gets: "2.1-5".
    #[serde(default)]
    pub os: Option<String>,
    /// It pauses when idle.
    #[serde(default)]
    pub pauses: bool,
    /// The pane whose chat shows it.
    pub chat: Option<String>,
    pub state: State,
    /// What's being done, in the setup's own words.
    pub step: String,
    /// When each part so far began (unix ms); the last is the one at work.
    pub began: Vec<u64>,
    pub asked: u64,
    pub ended: Option<u64>,
    pub ssh: Option<String>,
    /// The paired machine it is, if this winfer didn't make it.
    #[serde(default)]
    pub peer: Option<String>,
}

/// Which part a step belongs to; None: whichever is at work.
fn part_of(step: &str) -> Option<usize> {
    let starts = |of: &[&str]| of.iter().any(|s| step.starts_with(s));
    match step {
        _ if starts(&["Starting", "Looking for", super::FETCHING, "Checking the price", "Preparing its SSH key", "Ordering"]) => Some(0),
        _ if starts(&["Waiting for the server"]) => Some(1),
        _ if starts(&["Getting the installer", "Downloading WinferOS", "Updating", "Putting WinferOS"]) => Some(2),
        _ if starts(&["Pairing"]) => Some(3),
        _ if starts(&["Sending your"]) => Some(4),
        _ => None,
    }
}

impl Setup {
    pub fn provider(&self) -> Option<Provider> {
        Provider::from_id(&self.provider)
    }

    /// The part at work, or the one it ended in.
    pub fn part(&self) -> usize {
        self.began.len().saturating_sub(1)
    }

    /// From the yes on (ms).
    pub fn took(&self, now: u64) -> u64 {
        self.began.first().map_or(0, |b| self.ended.unwrap_or(now).saturating_sub(*b))
    }

    /// How long a part took, or has been at work (ms, whole seconds); None when it wasn't reached. Cut
    /// so that together they are what [`Self::took`] shows.
    pub fn part_took(&self, part: usize, now: u64) -> Option<u64> {
        let since = |at: u64| at.saturating_sub(self.began[0]) / 1000;
        let began = *self.began.get(part)?;
        let over = self.began.get(part + 1).copied().or(self.ended).unwrap_or(now);
        Some(since(over).saturating_sub(since(began)) * 1000)
    }

    pub fn costs(&self) -> bool {
        match self.state {
            State::Running => self.again || self.part() > 0,
            State::Ready { .. } => true,
            State::Failed { there, .. } => there,
            State::Asking | State::Declined | State::Deleted => false,
        }
    }

    fn reach(&mut self, part: usize, now: u64) {
        // Trying again after a lost connection doesn't go back.
        while self.began.len() <= part {
            self.began.push(now);
        }
    }

    fn run(&mut self, now: u64) {
        (self.state, self.began, self.ended, self.step) = (State::Running, vec![now], None, "Starting".into());
    }
}

/// Every setup there was, the newest last.
#[derive(Default)]
pub struct Setups {
    all: Vec<Setup>,
    made: u64,
}

impl Setups {
    /// What the file has. Those that were being made when winfer ended didn't finish; `exists` knows
    /// (by provider and name) whether there's a server all the same.
    pub fn load(file: &Path, exists: impl Fn(&str, &str) -> bool) -> Self {
        let mut all: Vec<Setup> = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        all.retain(|s| s.state != State::Asking);
        for s in all.iter_mut().filter(|s| s.state == State::Running) {
            s.ended = s.began.last().copied();
            let there = s.costs() || exists(&s.provider, &s.name);
            if there {
                s.reach(1, s.ended.unwrap_or(s.asked));
            }
            s.state = State::Failed { why: "winfer was closed before it was done.".into(), there };
        }
        Self { all, made: 0 }
    }

    pub fn save(&self, file: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(&self.all).map_err(|e| e.to_string())?;
        let new = file.with_extension("json.new");
        std::fs::write(&new, bytes).and_then(|_| std::fs::rename(&new, file)).map_err(|e| e.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(&mut self, p: Provider, name: &str, facts: Facts, logins: Vec<String>, again: bool, chat: Option<String>, now: u64) -> String {
        self.made += 1;
        let id = format!("srv-{now:x}-{}", self.made);
        let price = facts.price.strip_suffix(".00").unwrap_or(&facts.price).to_string();
        self.all.push(Setup {
            id: id.clone(), provider: p.id().into(), name: name.into(), place: facts.place, size: facts.size, price, taxed: facts.taxed, os: facts.os, pauses: facts.pauses, logins, again, update: false, chat,
            state: State::Asking, step: String::new(), began: Vec::new(), asked: now, ended: None, ssh: None, peer: None,
        });
        let old = self.all.len().saturating_sub(KEPT);
        self.all.drain(..old);
        id
    }

    pub fn get(&self, id: &str) -> Option<&Setup> {
        self.all.iter().find(|s| s.id == id)
    }

    pub fn change(&mut self, id: &str, f: impl FnOnce(&mut Setup)) {
        if let Some(s) = self.all.iter_mut().find(|s| s.id == id) {
            f(s);
        }
    }

    /// The newest of a server of that name.
    pub fn of_server(&self, name: &str) -> Option<&Setup> {
        self.all.iter().rev().find(|s| s.name == name)
    }

    pub fn running(&self) -> bool {
        self.all.iter().any(|s| s.state == State::Running)
    }

    /// What's being done at a provider ("Setting up 2 servers"), and how long the first of them has
    /// been at it (ms); None when nothing is.
    pub fn under_way(&self, p: Provider, now: u64) -> Option<(String, u64)> {
        let busy: Vec<&Setup> = self.all.iter().filter(|s| s.state == State::Running && s.provider() == Some(p)).collect();
        let took = busy.iter().map(|s| s.took(now)).max()?;
        let what = if busy.iter().all(|s| s.update) { "Updating" } else { "Setting up" };
        Some((if busy.len() == 1 { format!("{what} a server") } else { format!("{what} {} servers", busy.len()) }, took))
    }

    pub fn start(&mut self, id: &str, now: u64) {
        self.change(id, |s| s.run(now));
    }

    /// Goes on where it ended; the time between doesn't count.
    pub fn resume(&mut self, id: &str, now: u64) {
        self.change(id, |s| {
            let idle = s.ended.take().map_or(0, |e| now.saturating_sub(e));
            s.began.iter_mut().for_each(|b| *b += idle);
            s.state = State::Running;
        });
    }

    pub fn step(&mut self, id: &str, step: &str, now: u64) {
        self.change(id, |s| {
            if let Some(part) = part_of(step) {
                s.reach(part, now);
            }
            s.step = step.into();
        });
    }

    pub fn ready(&mut self, id: &str, ssh: String, trouble: Option<Trouble>, now: u64) {
        self.change(id, |s| {
            if !matches!(trouble, Some(Trouble::Unpaired(_))) {
                s.reach(PARTS.len() - 1, now);
            }
            (s.ssh, s.ended, s.state) = (Some(ssh).filter(|t| !t.is_empty()).or(s.ssh.take()), Some(now), State::Ready { trouble });
        });
    }

    pub fn failed(&mut self, id: &str, why: &str, now: u64) {
        self.change(id, |s| {
            let there = s.costs();
            // The card says the rest itself.
            let why = why.split(&format!(" The server {} is there", s.name)).next().unwrap_or(why).trim().to_string();
            (s.ended, s.state) = (Some(now), State::Failed { why, there });
        });
    }

    /// The server is gone, whichever setups it had.
    pub fn deleted(&mut self, name: &str) {
        for s in self.all.iter_mut().filter(|s| s.name == name && matches!(s.state, State::Ready { .. } | State::Failed { there: true, .. })) {
            s.state = State::Deleted;
        }
    }

    /// The setup a `cloud_servers` call is about: by the mark in its answer, and as long as there is
    /// none, the one its question was asked for since `started`.
    pub fn of_call(&self, action: &str, name: &str, started: u64, output: &str) -> Option<&Setup> {
        if !matches!(action, "create" | "set_up") {
            return None;
        }
        if !output.is_empty() {
            return self.get(marked(output)?);
        }
        let name = name.trim();
        self.all.iter().rev().find(|s| s.name.eq_ignore_ascii_case(name) && s.asked >= started && matches!(s.state, State::Asking | State::Running))
    }
}

/// Ends the answer to a call that has a card.
pub fn mark(id: &str) -> String {
    format!("\n[card {id}]")
}

fn marked(output: &str) -> Option<&str> {
    let (_, id) = output.rsplit_once("[card ")?;
    id.split_once(']').map(|(id, _)| id).filter(|id| id.starts_with("srv-"))
}

/// What these cost a month together; None if that can't be added up.
pub fn total<'a>(setups: impl Iterator<Item = &'a Setup>) -> Option<String> {
    let mut sum = 0.0;
    let mut unit: Option<&str> = None;
    for s in setups.filter(|s| s.costs()) {
        let at = s.price.find(|c: char| c.is_ascii_digit())?;
        let (sign, amount) = s.price.split_at(at);
        if sign.is_empty() || unit.is_some_and(|u| u != sign) {
            return None;
        }
        unit = Some(sign);
        sum += amount.parse::<f64>().ok()?;
    }
    let text = format!("{}{sum:.2}", unit?);
    Some(text.strip_suffix(".00").unwrap_or(&text).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(price: &str) -> Facts {
        Facts { place: "Frankfurt".into(), size: "4 cores".into(), price: price.into(), ..Facts::default() }
    }

    #[test]
    fn a_provider_is_busy_with_its_own_setups_until_they_end() {
        let mut all = Setups::default();
        let mut add = |p, name| all.add(p, name, facts("$1"), Vec::new(), false, None, 0);
        let (a, b, c) = (add(Provider::Vultr, "a"), add(Provider::Vultr, "b"), add(Provider::Hetzner, "c"));
        // Those still asking don't count.
        assert_eq!(all.under_way(Provider::Vultr, 9000), None);
        all.start(&a, 1000);
        all.start(&b, 4000);
        all.start(&c, 2000);
        assert_eq!(all.under_way(Provider::Vultr, 9000), Some(("Setting up 2 servers".into(), 8000)));
        assert_eq!(all.under_way(Provider::Hetzner, 9000), Some(("Setting up a server".into(), 7000)));
        all.change(&c, |s| s.update = true);
        assert_eq!(all.under_way(Provider::Hetzner, 9000), Some(("Updating a server".into(), 7000)));
        assert_eq!(all.under_way(Provider::Instabox, 9000), None);
        all.ready(&a, String::new(), None, 9000);
        assert_eq!(all.under_way(Provider::Vultr, 9000), Some(("Setting up a server".into(), 5000)));
        all.failed(&b, "no", 9000);
        assert_eq!(all.under_way(Provider::Vultr, 9000), None);
    }

    fn one(all: &mut Setups, name: &str, price: &str) -> String {
        all.add(Provider::Vultr, name, facts(price), vec!["Codex: Work".into()], false, Some("p1".into()), 1000)
    }

    #[test]
    fn goes_through_its_parts_and_never_back() {
        let mut all = Setups::default();
        let id = one(&mut all, "box", "$40.00");
        assert_eq!((all.get(&id).unwrap().price.as_str(), all.get(&id).unwrap().costs()), ("$40", false));
        all.start(&id, 2000);
        for (step, at, part) in [("Ordering the server", 3000, 0), ("Waiting for the server to start", 5000, 1), ("Putting WinferOS on it", 9000, 2), ("winferd", 9500, 2), ("Pairing it with winfer", 10000, 3), ("Getting the installer", 11000, 3), ("Sending your logins", 12000, 4)] {
            all.step(&id, step, at);
            assert_eq!((all.get(&id).unwrap().part(), all.get(&id).unwrap().step.as_str()), (part, step));
        }
        assert!(all.get(&id).unwrap().costs() && all.get(&id).unwrap().part_took(4, 13999) == Some(1000));
        all.ready(&id, "ssh box".into(), None, 15000);
        let s = all.get(&id).unwrap();
        assert_eq!((s.took(99999), s.part_took(1, 99999), s.part_took(4, 99999)), (13000, Some(4000), Some(3000)));
        assert_eq!((0..5).filter_map(|i| s.part_took(i, 99999)).sum::<u64>(), 13000);
        all.resume(&id, 60000);
        assert_eq!(all.get(&id).unwrap().took(62000), 15000);
    }

    #[test]
    fn a_failure_says_whether_there_is_a_server() {
        let mut all = Setups::default();
        let (a, b) = (one(&mut all, "a", "$1"), one(&mut all, "b", "$1"));
        all.start(&a, 1);
        all.failed(&a, "Sold out.", 2);
        assert_eq!(all.get(&a).unwrap().state, State::Failed { why: "Sold out.".into(), there: false });
        all.start(&b, 1);
        all.step(&b, "Waiting for the server to start", 2);
        assert_eq!(all.get(&b).unwrap().part_took(2, 9), None);
        all.failed(&b, "No login. The server b is there and costs money: set it up again or delete it in Settings.", 3);
        assert_eq!(all.get(&b).unwrap().state, State::Failed { why: "No login.".into(), there: true });
        all.deleted("a");
        all.deleted("b");
        assert!(matches!(all.get(&a).unwrap().state, State::Failed { .. }) && all.get(&b).unwrap().state == State::Deleted);
    }

    #[test]
    fn a_call_finds_its_card_and_no_other() {
        let mut all = Setups::default();
        let id = one(&mut all, "box", "$40");
        let of = |all: &Setups, action: &str, name: &str, started: u64, out: &str| all.of_call(action, name, started, out).map(|s| s.id.clone());
        assert_eq!(of(&all, "create", " Box ", 900, ""), Some(id.clone()));
        assert_eq!((of(&all, "create", "box", 1001, ""), of(&all, "delete", "box", 900, ""), of(&all, "create", "other", 900, "")), (None, None, None));
        all.change(&id, |s| s.state = State::Declined);
        assert_eq!(of(&all, "create", "box", 900, ""), None);
        assert_eq!(of(&all, "create", "box", 0, &format!("No.{}", mark(&id))), Some(id));
        assert_eq!((of(&all, "create", "box", 900, "It failed."), of(&all, "create", "box", 900, "[card srv-0-0]")), (None, None));
    }

    #[test]
    fn what_was_running_when_winfer_ended_did_not_finish() {
        let dir = std::env::temp_dir().join(format!("winfer-setups-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.json");
        let mut all = Setups::default();
        let (asked, ran, done) = (one(&mut all, "a", "$1"), one(&mut all, "b", "$1"), one(&mut all, "c", "$1"));
        all.start(&ran, 5);
        all.step(&ran, "Waiting for the server to start", 6);
        all.start(&done, 5);
        all.ready(&done, String::new(), Some(Trouble::Logins("No answer.".into())), 9);
        all.save(&file).unwrap();
        // Ended while it was ordered, before that was written down.
        let early = one(&mut all, "d", "$1");
        all.start(&early, 5);
        all.save(&file).unwrap();
        let there = |known: bool| matches!(Setups::load(&file, |p, n| known && (p, n) == ("vultr", "d")).get(&early).unwrap().state, State::Failed { there: true, .. });
        assert!(there(true) && !there(false));
        let back = Setups::load(&file, |_, _| false);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(back.get(&asked).is_none() && !back.running());
        assert!(matches!(&back.get(&ran).unwrap().state, State::Failed { there: true, .. }));
        assert_eq!(back.get(&done), all.get(&done));
    }

    #[test]
    fn prices_add_up_in_one_currency() {
        let mut all = Setups::default();
        let ids = [one(&mut all, "a", "$40.00"), one(&mut all, "b", "$11.50"), one(&mut all, "c", "€7.13")];
        ids.iter().for_each(|id| all.ready(id, String::new(), None, 1));
        let of = |n: &[usize]| total(n.iter().map(|i| all.get(&ids[*i]).unwrap()));
        assert_eq!((of(&[0, 1]).as_deref(), of(&[0]).as_deref(), of(&[0, 2]), of(&[])), (Some("$51.50"), Some("$40"), None, None));
    }
}
