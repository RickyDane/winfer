//! Plan limits shared between paired machines (`usage.get {limits: true}`): each machine sends its
//! own accounts' readings, and shows another's only for accounts it isn't signed in to itself (a
//! work machine with a Codex plan also shows the private machine's Claude plan).
//!
//! They're for looking at: [`Foreign::enter`] puts them among this machine's numbers while
//! something is drawn and [`Foreign::leave`] takes them out, so failover and new agents never see
//! an account they can't run on.

use crate::usage::{Account, Snapshot, is_snapshot_unusable, snapshot_provider, usage_key, window_key};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

type Samples = HashMap<String, Vec<(f64, f64)>>;

/// Whose limits a reading is about.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SharedAccount {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub email: Option<String>,
    /// The hashed identity ([`crate::accounts_sync::who`]).
    pub who: Option<String>,
}

/// A machine's `limits`: its signed-in accounts with a reading, keyed as it keeps them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedLimits {
    pub accounts: Vec<SharedAccount>,
    pub snapshots: HashMap<String, Snapshot>,
    pub samples: Samples,
}

/// A paired machine an account is signed in on.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub peer: String,
    pub name: String,
    pub up: bool,
}

/// The accounts only other machines have, under keys of their own (see [`is_foreign`]).
#[derive(Clone, Debug, Default)]
pub struct Foreign {
    pub accounts: Vec<Account>,
    pub snapshots: HashMap<String, Snapshot>,
    pub samples: Samples,
    pub machines: HashMap<String, Vec<Machine>>,
}

/// What [`Foreign::enter`] set aside.
pub struct Aside {
    accounts: Vec<Account>,
    snapshots: Vec<(String, Snapshot)>,
}

/// Whether a usage key is another machine's account.
pub fn is_foreign(key: &str) -> bool {
    key.contains(":@")
}

/// Never ends in ":default", which [`usage_key`] would shorten to this machine's own key.
fn foreign_key(provider: &str, peer: &str, id: &str) -> String {
    format!("{provider}:@{peer}/{}", id.split_once(':').map_or(id, |(_, rest)| rest))
}

/// The accounts signed in here, with their hashed identities (`who`, by account id). An agent
/// with a reading but no account list (Antigravity) counts as one account.
pub fn own_accounts(accounts: &[Account], snapshots: &HashMap<String, Snapshot>, who: &HashMap<String, String>) -> Vec<SharedAccount> {
    let mut own: Vec<SharedAccount> = accounts
        .iter()
        .filter(|a| a.signed_in)
        .map(|a| SharedAccount { id: a.id.clone(), provider: a.provider.clone(), label: a.label.clone(), email: a.email.clone(), who: who.get(&a.id).cloned() })
        .collect();
    let mut unlisted: Vec<&String> = snapshots.iter().filter(|(k, s)| !k.contains(':') && !s.windows.is_empty() && !accounts.iter().any(|a| a.provider == **k)).map(|(k, _)| k).collect();
    unlisted.sort();
    own.extend(unlisted.into_iter().map(|p| SharedAccount { id: format!("{p}:default"), provider: p.clone(), label: "Default".into(), ..Default::default() }));
    own
}

/// What this machine tells its paired ones. Accounts switched off here are left out.
pub fn share(accounts: &[Account], snapshots: &HashMap<String, Snapshot>, samples: &Samples, who: &HashMap<String, String>) -> SharedLimits {
    let mut out = SharedLimits::default();
    for a in own_accounts(accounts, snapshots, who) {
        if accounts.iter().any(|x| x.id == a.id && !x.enabled) {
            continue;
        }
        let key = usage_key(&a.id);
        let Some(snap) = snapshots.get(&key).filter(|s| !s.windows.is_empty()) else { continue };
        for w in &snap.windows {
            let k = window_key(&key, w);
            if let Some(points) = samples.get(&k) {
                out.samples.insert(k, points.clone());
            }
        }
        out.snapshots.insert(key, snap.clone());
        out.accounts.push(a);
    }
    out
}

/// Whether two sign-ins are the same account; None when they don't say enough to tell.
fn same(a: &SharedAccount, b: &SharedAccount) -> Option<bool> {
    if a.provider != b.provider {
        return Some(false);
    }
    match (&a.who, &b.who) {
        (Some(x), Some(y)) => Some(x == y),
        _ => a.email.as_ref().zip(b.email.as_ref()).map(|(x, y)| x.eq_ignore_ascii_case(y)),
    }
}

/// The accounts in `peers`' limits that aren't `own`. One signed in on several machines comes
/// once, with the newest reading; one that can't be told from an own account is left out, as is a
/// reading with nothing current left in it.
pub fn foreign(own: &[SharedAccount], peers: &[(Machine, &SharedLimits)], now: f64) -> Foreign {
    struct Found<'a> {
        key: String,
        account: &'a SharedAccount,
        snapshot: &'a Snapshot,
        from: &'a SharedLimits,
        from_key: String,
        machines: Vec<Machine>,
    }
    let mut found: Vec<Found> = Vec::new();
    for (machine, limits) in peers {
        for account in &limits.accounts {
            if own.iter().any(|o| same(o, account) != Some(false)) {
                continue;
            }
            let from_key = usage_key(&account.id);
            let Some(snapshot) = limits.snapshots.get(&from_key).filter(|s| !is_snapshot_unusable(s, None, now)) else { continue };
            match found.iter_mut().find(|f| same(f.account, account) == Some(true)) {
                Some(f) => {
                    if !f.machines.contains(machine) {
                        f.machines.push(machine.clone());
                    }
                    if snapshot.at > f.snapshot.at {
                        (f.snapshot, f.from, f.from_key) = (snapshot, limits, from_key);
                    }
                }
                None => found.push(Found { key: foreign_key(&account.provider, &machine.peer, &account.id), account, snapshot, from: limits, from_key, machines: vec![machine.clone()] }),
            }
        }
    }
    let mut out = Foreign::default();
    for f in found {
        for w in &f.snapshot.windows {
            if let Some(points) = f.from.samples.get(&window_key(&f.from_key, w)) {
                out.samples.insert(window_key(&f.key, w), points.clone());
            }
        }
        // Banked resets are used on the machine that has the sign-in.
        out.snapshots.insert(f.key.clone(), Snapshot { provider: f.key.clone(), windows: f.snapshot.windows.clone(), at: f.snapshot.at, reset_credits: None, resets: Vec::new() });
        out.accounts.push(Account {
            id: f.key.clone(),
            provider: f.account.provider.clone(),
            label: f.account.email.clone().unwrap_or_else(|| f.account.label.clone()),
            enabled: true,
            signed_in: true,
            email: f.account.email.clone(),
            exhausted_until: None,
            dir: String::new(),
            memory: None,
        });
        out.machines.insert(f.key, f.machines);
    }
    out
}

impl Foreign {
    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }

    /// "hetzner", or "hetzner, laptop": the machines that have the account.
    pub fn machine_names(&self, key: &str) -> Option<String> {
        self.machines.get(key).map(|m| m.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "))
    }

    /// Adds these accounts to this machine's numbers. An agent nobody is signed in to here shows
    /// as the other machine's alone, without this machine's empty default sign-in.
    pub fn enter(&mut self, accounts: &mut Vec<Account>, snapshots: &mut HashMap<String, Snapshot>, samples: &mut Samples) -> Aside {
        let before = accounts.clone();
        let unused: Vec<String> = self.accounts.iter().map(|a| a.provider.clone()).filter(|p| !before.iter().any(|a| a.provider == *p && a.signed_in)).collect();
        accounts.retain(|a| !unused.contains(&a.provider));
        accounts.extend(self.accounts.iter().cloned());
        let hidden: Vec<String> = snapshots.iter().filter(|(k, s)| unused.iter().any(|p| p == snapshot_provider(k, s))).map(|(k, _)| k.clone()).collect();
        let set_aside = hidden.into_iter().filter_map(|k| snapshots.remove_entry(&k)).collect();
        snapshots.extend(self.snapshots.drain());
        samples.extend(self.samples.drain());
        Aside { accounts: before, snapshots: set_aside }
    }

    /// Undoes [`Foreign::enter`].
    pub fn leave(&mut self, aside: Aside, accounts: &mut Vec<Account>, snapshots: &mut HashMap<String, Snapshot>, samples: &mut Samples) {
        *accounts = aside.accounts;
        self.snapshots.extend(snapshots.extract_if(|k, _| is_foreign(k)));
        self.samples.extend(samples.extract_if(|k, _| is_foreign(k)));
        snapshots.extend(aside.snapshots);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{UsageWindow, group_limit_keys, pool_keys, pooled, start_account};

    const NOW: f64 = 1_000_000_000.0;

    fn account(id: &str, email: Option<&str>, signed_in: bool) -> Account {
        Account { id: id.into(), provider: id.split(':').next().unwrap().into(), label: "Default".into(), enabled: true, signed_in, email: email.map(Into::into), exhausted_until: None, dir: String::new(), memory: None }
    }

    fn snap(key: &str, used: f64, at: f64) -> (String, Snapshot) {
        let windows = vec![UsageWindow { kind: "session".into(), label: "5-hour".into(), used_percent: used, resets_at: Some(NOW + 3_600_000.0) }];
        (key.into(), Snapshot { provider: key.into(), windows, at, reset_credits: Some(2), resets: Vec::new() })
    }

    fn whos(list: &[(&str, &str)]) -> HashMap<String, String> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn limits(accounts: &[Account], snaps: Vec<(String, Snapshot)>, who: &[(&str, &str)]) -> SharedLimits {
        let snapshots: HashMap<_, _> = snaps.into_iter().collect();
        let samples = snapshots.iter().map(|(k, s)| (window_key(k, &s.windows[0]), vec![(NOW - 60_000.0, 1.0), (NOW, 2.0)])).collect();
        let shared = share(accounts, &snapshots, &samples, &whos(who));
        // As it arrives: through JSON.
        serde_json::from_value(serde_json::to_value(shared).unwrap()).unwrap()
    }

    fn machine(name: &str) -> Machine {
        Machine { peer: name.into(), name: name.into(), up: true }
    }

    #[test]
    fn a_work_machine_shows_the_private_machines_claude_plan_only() {
        // Here: a Codex work plan, no Claude sign-in (just its empty default account).
        let mut accounts = vec![account("claude:default", None, false), account("codex:default", Some("me@work.com"), true)];
        let mut snapshots: HashMap<_, _> = [snap("codex", 20.0, NOW), snap("claude", 99.0, NOW)].into();
        let mut samples = Samples::new();
        let own = own_accounts(&accounts, &snapshots, &whos(&[("codex:default", "w")]));
        // There: a private Claude plan, and the same Codex plan.
        let private = limits(
            &[account("claude:default", Some("me@home.com"), true), account("codex:default", Some("me@work.com"), true)],
            vec![snap("claude", 40.0, NOW), snap("codex", 20.0, NOW)],
            &[("claude:default", "h"), ("codex:default", "w")],
        );
        let mut f = foreign(&own, &[(machine("home"), &private)], NOW);
        assert_eq!(f.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["claude:@home/default"]);
        assert_eq!(f.machine_names("claude:@home/default").as_deref(), Some("home"));

        let before = (accounts.len(), snapshots.len());
        let aside = f.enter(&mut accounts, &mut snapshots, &mut samples);
        assert_eq!(pool_keys("claude", &accounts), ["claude:@home/default"]);
        let (claude, multi) = pooled("claude", &snapshots, &accounts, NOW).unwrap();
        assert_eq!((claude.windows[0].used_percent, multi, claude.reset_credits), (40.0, false, None));
        assert_eq!(group_limit_keys(&snapshots, &accounts).len(), 2);
        assert_eq!(samples.len(), 1);

        f.leave(aside, &mut accounts, &mut snapshots, &mut samples);
        assert_eq!((accounts.len(), snapshots.len(), samples.len()), (before.0, before.1, 0));
        assert_eq!((f.snapshots.len(), f.samples.len()), (1, 1));
        assert_eq!(snapshots["claude"].windows[0].used_percent, 99.0);
        // Nothing starts on the other machine's account.
        assert_eq!(start_account("claude", &accounts, NOW), None);
    }

    #[test]
    fn the_same_account_is_never_shown_twice() {
        let mine = |email, who: &[(&str, &str)]| own_accounts(&[account("claude:default", email, true)], &HashMap::new(), &whos(who));
        let theirs = |email, who: &[(&str, &str)]| limits(&[account("claude:default", email, true)], vec![snap("claude", 10.0, NOW)], who);
        let count = |own: &[SharedAccount], l: &SharedLimits| foreign(own, &[(machine("a"), l)], NOW).accounts.len();
        // By identity first: one email can have a private and a team plan.
        assert_eq!(count(&mine(Some("a@b.c"), &[("claude:default", "1")]), &theirs(Some("a@b.c"), &[("claude:default", "1")])), 0);
        assert_eq!(count(&mine(Some("a@b.c"), &[("claude:default", "1")]), &theirs(Some("a@b.c"), &[("claude:default", "2")])), 1);
        // Then by email, and left out when neither says.
        assert_eq!(count(&mine(Some("A@b.c"), &[]), &theirs(Some("a@b.c"), &[("claude:default", "1")])), 0);
        assert_eq!(count(&mine(Some("x@b.c"), &[]), &theirs(Some("a@b.c"), &[])), 1);
        assert_eq!(count(&mine(None, &[]), &theirs(Some("a@b.c"), &[])), 0);
    }

    #[test]
    fn an_account_on_two_machines_is_one_row_with_the_newest_reading() {
        let l = |used, at| limits(&[account("claude:default", Some("a@b.c"), true)], vec![snap("claude", used, at)], &[("claude:default", "1")]);
        let (old, new) = (l(10.0, NOW - 60_000.0), l(55.0, NOW));
        let f = foreign(&[], &[(machine("a"), &old), (machine("b"), &new)], NOW);
        assert_eq!(f.accounts.len(), 1);
        assert_eq!(f.snapshots["claude:@a/default"].windows[0].used_percent, 55.0);
        assert_eq!(f.machine_names("claude:@a/default").as_deref(), Some("a, b"));
        assert_eq!(f.samples.len(), 1);
    }

    #[test]
    fn only_usable_readings_are_shared_and_shown() {
        let mut off = account("claude:b", Some("b@b.c"), true);
        off.enabled = false;
        let l = limits(&[account("claude:default", None, false), off], vec![snap("claude", 1.0, NOW), snap("claude:b", 1.0, NOW), snap("agy", 5.0, NOW)], &[]);
        assert_eq!(l.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["agy:default"]);
        assert_eq!(foreign(&[], &[(machine("a"), &l)], NOW).accounts.len(), 1);
        // Its window has reset since, and no newer reading came.
        assert!(foreign(&[], &[(machine("a"), &l)], NOW + 7_200_000.0).is_empty());
    }
}
