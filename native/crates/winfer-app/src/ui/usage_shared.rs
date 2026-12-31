//! Limits of the accounts only a paired machine is signed in to (`winfer_core::usage_share`):
//! asking the machines for them, answering them, and showing them among this machine's.

use super::usage::{duration, is_demo};
use super::*;
use serde_json::json;
use crate::theme::{SP_1, SP_2, SP_3, SP_4, SP_5, SP_6, T_MD, T_XS};
use winfer_core::usage_share::{Foreign, Machine, SharedLimits, foreign, is_foreign, own_accounts, share};

/// How often a machine is asked; one from before shared limits, only now and then.
const ASK_MS: f64 = 55_000.0;
const ASK_OLD_MS: f64 = 30.0 * 60_000.0;

/// What a paired machine last said.
#[derive(Default)]
struct PeerUsage {
    limits: Option<SharedLimits>,
    asked_at: f64,
    /// The request whose answer is awaited.
    request: String,
    /// It answered without `limits`: an older winfer.
    old: bool,
}

#[derive(Default)]
pub struct SharedUsage {
    peers: HashMap<String, PeerUsage>,
    /// The hashed identity of each account here; None until read.
    who: Option<HashMap<String, String>>,
    /// The accounts to show.
    pub foreign: Foreign,
}

fn now_ms() -> f64 {
    winfer_core::usage::now_ms()
}

impl Root {
    /// Runs `f` (drawing, or a phone's answer) with the paired machines' accounts among this
    /// machine's numbers. Nothing that picks an account to run on may be inside.
    pub(super) fn with_shared_usage<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        if self.usage.shared.foreign.is_empty() {
            return f(self);
        }
        let u = &mut self.usage;
        let aside = u.shared.foreign.enter(&mut u.accounts, &mut u.snapshots, &mut u.samples);
        let out = f(self);
        let u = &mut self.usage;
        u.shared.foreign.leave(aside, &mut u.accounts, &mut u.snapshots, &mut u.samples);
        out
    }

    /// Asks the paired machines that are up for their accounts' limits.
    pub(super) fn ask_shared_usage(&mut self, refresh: bool) {
        let Some(connect) = crate::connect::get() else { return };
        let now = now_ms();
        let peers = connect.peers();
        self.usage.shared.peers.retain(|id, _| peers.iter().any(|p| p.peer_id == *id));
        for p in peers.iter().filter(|p| connect.is_up(&p.peer_id)) {
            let seen = self.usage.shared.peers.entry(p.peer_id.clone()).or_default();
            if now - seen.asked_at < if seen.old { ASK_OLD_MS } else if refresh { 0.0 } else { ASK_MS } {
                continue;
            }
            seen.asked_at = now;
            let request = self.connect_request(&p.peer_id, json!({"t": "usage.get", "limits": true, "refresh": refresh}), None);
            if let Some(seen) = self.usage.shared.peers.get_mut(&p.peer_id) {
                seen.request = request;
            }
        }
        self.rebuild_shared_usage();
    }

    /// A machine came up, maybe with a newer winfer: asked right away.
    pub(super) fn shared_usage_peer_up(&mut self, peer: &str) {
        if let Some(seen) = self.usage.shared.peers.get_mut(peer) {
            (seen.asked_at, seen.old) = (0.0, false);
        }
        self.ask_shared_usage(false);
    }

    /// A machine's `usage`: whether it answered [`Root::ask_shared_usage`].
    pub(super) fn on_shared_usage(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) -> bool {
        let Some(seen) = self.usage.shared.peers.get_mut(peer).filter(|s| !s.request.is_empty() && msg["id"].as_str() == Some(&s.request)) else { return false };
        seen.request.clear();
        let limits = msg.get("limits").and_then(|l| serde_json::from_value::<SharedLimits>(l.clone()).ok());
        seen.old = limits.is_none();
        seen.limits = limits.map(|mut l| {
            // Its clock may be off from this one.
            let skew = msg["now"].as_f64().map_or(0.0, |there| now_ms() - there);
            l.snapshots.values_mut().for_each(|s| s.at += skew);
            l
        });
        self.rebuild_shared_usage();
        cx.notify();
        true
    }

    /// The accounts here were read again, with their identities.
    pub(super) fn on_own_identities(&mut self, who: HashMap<String, String>) {
        self.usage.shared.who = Some(who);
        self.rebuild_shared_usage();
    }

    /// Works out which of the machines' accounts aren't also here.
    pub(super) fn rebuild_shared_usage(&mut self) {
        if is_demo() {
            return;
        }
        let u = &mut self.usage;
        // Not before this machine's own accounts are known, or they'd show twice for a moment.
        let (Some(who), Some(connect)) = (&u.shared.who, crate::connect::get()) else { return };
        let mut machines: Vec<(Machine, &SharedLimits)> = connect
            .peers()
            .into_iter()
            .filter_map(|p| Some((Machine { up: connect.is_up(&p.peer_id), name: p.name, peer: p.peer_id.clone() }, u.shared.peers.get(&p.peer_id)?.limits.as_ref()?)))
            .collect();
        machines.sort_by(|a, b| (&a.0.name, &a.0.peer).cmp(&(&b.0.name, &b.0.peer)));
        u.shared.foreign = foreign(&own_accounts(&u.accounts, &u.snapshots, who), &machines, now_ms());
    }

    /// The answer to a paired machine's `usage.get {limits}`: this machine's own accounts only.
    pub(super) fn own_limits(&self) -> Value {
        let u = &self.usage;
        let none = HashMap::new();
        json!({"t": "usage", "now": now_ms(), "limits": share(&u.accounts, &u.snapshots, &u.samples, u.shared.who.as_ref().unwrap_or(&none))})
    }

    /// "● hetzner": the machines another machine's account is on, hollow and with the reading's
    /// age when none of them is up. Nothing for an account of this machine.
    pub(super) fn machine_chips(&self, key: &str, now: f64, c: &Colors) -> Option<Div> {
        let machines = self.usage.shared.foreign.machines.get(key)?;
        let at = self.usage.snapshots.get(key).or_else(|| self.usage.shared.foreign.snapshots.get(key)).map(|s| s.at);
        let mut row = div().flex().flex_shrink_0().items_center().gap(SP_1);
        for m in machines {
            let age = at.filter(|_| !m.up).map_or(String::new(), |at| format!(" · {} ago", duration((now - at).max(60_000.0))));
            row = row.child(div().flex().items_center().gap(SP_2).h(px(16.0)).px(SP_3).rounded_full().border_1().border_color(c.edge).text_size(px(10.0)).text_color(if m.up { c.muted } else { c.subtle })
                .child(div().size(px(5.0)).rounded_full().map(|d| if m.up { d.bg(c.success) } else { d.border_1().border_color(c.subtle) }))
                .child(format!("{}{age}", m.name)));
        }
        Some(row)
    }

    /// " · on hetzner" for a title-bar ring that counts other machines' accounts (`keys`).
    pub(super) fn shared_note(&self, keys: &[String]) -> String {
        let mut names: Vec<&str> = keys.iter().filter_map(|k| self.usage.shared.foreign.machines.get(k)).flatten().map(|m| m.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        if names.is_empty() {
            return String::new();
        }
        format!(" · {} {}", if keys.iter().all(|k| is_foreign(k)) { "on" } else { "including" }, names.join(", "))
    }

    /// Settings → Accounts: `provider`'s accounts that only other machines have, to look at.
    pub(super) fn shared_account_rows(&self, provider: &str, now: f64, c: Colors) -> Option<Div> {
        let shared = &self.usage.shared.foreign;
        let mut list = div().flex().flex_col().child(div().pt(SP_5).pb(SP_2).text_size(T_XS).text_color(c.subtle).child("Signed in on other machines"));
        let mut any = false;
        for a in shared.accounts.iter().filter(|a| a.provider == provider) {
            any = true;
            let mut limits = div().flex_1().min_w_0().flex().flex_col().gap(SP_2);
            for w in shared.snapshots.get(&a.id).into_iter().flat_map(|s| &s.windows).filter(|w| w.kind != "month-credit").take(2) {
                limits = limits.child(super::accounts::account_limit(w, now, c));
            }
            list = list.child(div().flex().items_center().gap(SP_6).min_h(px(54.0)).py(SP_4).border_b_1().border_color(c.border)
                // In line with the accounts above: past their number, short of their buttons.
                .child(div().w(px(20.0)).flex_shrink_0())
                .child(div().w(px(240.0)).flex_shrink_0().min_w_0().flex().flex_col().items_start().gap(SP_1)
                    .child(div().max_w_full().truncate().text_size(T_MD).text_color(c.muted).child(a.label.clone()))
                    .children(self.machine_chips(&a.id, now, &c)))
                .child(limits)
                .child(div().w(px(100.0)).flex_shrink_0()));
        }
        any.then_some(list)
    }

    /// Each account only another machine has, for agents: (label, usage left).
    pub(super) fn shared_left_rows(&self, cx: &App) -> Vec<(String, f64)> {
        let (shared, s, now) = (&self.usage.shared.foreign, self.state.read(cx), now_ms());
        shared.accounts.iter().filter_map(|a| {
            let left = winfer_core::usage::overall_left(shared.snapshots.get(&a.id), now)?;
            Some((format!("{} · {} (only on {})", s.provider_name(&a.provider), a.label, shared.machine_names(&a.id)?), left))
        }).collect()
    }

    /// Development aid (`WINFER_NATIVE_USAGE_DEMO=shared`): a work machine with a Codex plan, and
    /// a private Claude plan on a paired one.
    #[cfg(debug_assertions)]
    pub(super) fn demo_shared_usage(&mut self) {
        let now = now_ms();
        let claude: Vec<_> = self.usage.snapshots.extract_if(|k, _| !k.starts_with("codex")).collect();
        let account = |id: &str, email: &str| winfer_core::usage::Account { id: id.into(), provider: id.split(':').next().unwrap_or_default().into(), label: "Default".into(), enabled: true, signed_in: true, email: Some(email.into()), exhausted_until: None, dir: String::new(), memory: None };
        self.usage.accounts = vec![account("codex:default", "dane@work.example.com")];
        let mut snapshots: HashMap<_, _> = self.usage.snapshots.clone();
        if let Some((_, s)) = claude.into_iter().find(|(k, _)| k == "a3") {
            snapshots.insert("claude".into(), s);
        }
        let theirs = share(&[account("claude:default", "dane@example.com"), account("codex:default", "dane@work.example.com")], &snapshots, &HashMap::new(), &HashMap::new());
        let own = own_accounts(&self.usage.accounts, &self.usage.snapshots, &HashMap::new());
        self.usage.shared.foreign = foreign(&own, &[(Machine { peer: "demo".into(), name: "home-mac".into(), up: true }, &theirs)], now);
    }
}
