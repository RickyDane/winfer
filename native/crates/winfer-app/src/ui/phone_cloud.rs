//! Settings → Integrations on a phone (`cloud.call` in docs/mobile/protocol.md): the same servers, orders and
//! questions as on this machine's pages. The phone shows what something costs, deletes or sends before the
//! user taps it, so that tap is the agreement; what it was about comes along and is checked again here.

use super::new_server::{Choice, look_up};
use super::server_page::{How, STEPS, Shown, billed, linked_text, list_hint, update_text, usually};
use super::*;
use std::rc::Rc;

/// Answers the phone.
type Done = Rc<dyn Fn(Result<Value, String>)>;

/// Another machine's folder, key or pairing, and a clone, which downloads.
const ASK: Duration = Duration::from_secs(20);
const CLONE: Duration = Duration::from_secs(600);

fn text(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The logins the phone showed: no others are sent.
fn agreed(req: &Value) -> Result<Vec<String>, String> {
    let names = req["logins"].as_array().ok_or("The phone didn't say which sign-ins you agreed to.")?;
    Ok(names.iter().filter_map(|n| n.as_str().map(str::to_string)).collect())
}

/// What there is to order. Prices are `[a month, an hour]` by size and place: some have thousands.
fn offers_json(p: Provider, at: &Choice, name: &str, problem: Option<String>, logins: &[String]) -> Value {
    let o = &at.offers;
    let places: Vec<Value> = o.places.iter().filter(|l| o.sizes.iter().any(|s| s.price(&l.id).is_some())).map(|l| json!({"id": l.id, "label": l.label})).collect();
    let sizes: Vec<Value> = o.sizes.iter().map(|s| {
        let prices: serde_json::Map<String, Value> = s.prices.iter().map(|x| (x.place.clone(), json!([x.monthly, x.hourly]))).collect();
        json!({"id": s.id, "cores": s.cores, "memory": s.memory_gb, "disk": s.disk_gb, "arm": s.arm, "prices": prices})
    }).collect();
    json!({
        "name": name, "size": at.size, "place": at.place, "problem": problem, "places": places, "sizes": sizes, "currency": o.currency, "taxed": o.taxed,
        "pauses": match o.pauses { Pauses::Never => "never", Pauses::Choice => "choice", Pauses::Always => "always" },
        "pausing": [server_card::pausing(false), server_card::pausing(true)],
        "systems": at.systems.iter().map(|s| json!({"channel": s.channel.id(), "version": s.version, "noImage": s.no_image})).collect::<Vec<_>>(),
        "channel": cloud::usual_system(&at.systems).map(|s| s.channel.id()),
        "made": server_card::made_from(p), "billed": [billed(p, false), billed(p, true)], "logins": logins,
    })
}

/// The parts of a setup, each with what it took (ms).
fn steps_json(s: &winfer_core::cloud::setup::Setup, now: u64) -> Value {
    let failed = matches!(s.state, Stage::Failed { .. });
    let over = matches!(s.state, Stage::Ready { .. });
    let first = s.again as usize;
    let at = s.part().max(first);
    json!((first..STEPS.len()).map(|i| {
        let (done, now_at) = (i < at || over, i == at && !over);
        let is = if done { "done" } else if now_at && failed { "failed" } else if now_at { "now" } else { "next" };
        let more = Some(&s.step).filter(|t| is == "now" && !t.is_empty() && **t != STEPS[i].1 && **t != "Starting");
        json!({"text": if done { STEPS[i].0 } else { STEPS[i].1 }, "is": is, "more": more, "took": s.part_took(i, now).filter(|_| done || now_at)})
    }).collect::<Vec<_>>())
}

fn server_json(p: Provider, s: &Shown, now: u64) -> Value {
    let (place, size) = s.place_and_size();
    let (is, why, there) = match &s.how {
        How::Making => ("making", None, true),
        How::Failed(why, there) => ("failed", Some(why.clone()), *there),
        How::Paused => ("paused", None, true),
        How::Off => ("off", None, true),
        How::Ready => ("ready", None, true),
        How::Waking => ("waking", None, true),
        How::Deleting => ("deleting", None, true),
    };
    let price = s.price();
    let free = server_card::free(&price);
    let setup = s.setup.as_ref().map(|x| json!({
        "id": x.id, "steps": steps_json(x, now), "took": x.took(now), "logins": x.logins, "os": x.os, "update": x.update,
        "ready": matches!(x.state, Stage::Ready { .. }),
    }));
    let trouble = s.trouble().filter(|_| s.ready()).map(|(text, again)| json!({"text": text, "again": again}));
    json!({
        "server": s.server.as_ref().map(|x| x.id.clone()), "is": is, "words": s.words(), "why": why, "there": there, "place": place, "size": size,
        // A linked one's price is nothing this winfer knows.
        "price": price, "free": free, "billed": (!price.is_empty()).then(|| billed(p, free)),
        "channel": s.server.as_ref().filter(|x| x.linked.is_none()).map(|x| x.channel.id()),
        "linked": s.linked().then(|| linked_text(p)), "ssh": s.ssh().filter(|_| s.ready()), "setup": setup, "trouble": trouble,
        "left": matches!(s.how, How::Failed(..)).then(|| s.left()), "pauses": s.pauses().then(|| server_card::pausing(free)),
        "updates": update_text(s.linked()),
    })
}

impl Root {
    pub(in crate::ui) fn on_phone_cloud(&mut self, req: &Value, reply: impl Fn(Value) + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let done: Done = Rc::new(move |r| {
            reply(match r {
                Ok(value) => json!({ "t": "ack", "ok": true, "value": value }),
                Err(e) => json!({ "t": "ack", "ok": false, "error": e }),
            })
        });
        if let Err(e) = self.phone_cloud_op(req, done.clone(), window, cx) {
            done(Err(e));
        }
    }

    /// Answers with `done`, now or later; an error that's returned is the answer.
    fn phone_cloud_op(&mut self, req: &Value, done: Done, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let op = req["op"].as_str().unwrap_or_default();
        if op == "get" {
            for p in Provider::ALL {
                let shop = self.cloud.shop(p);
                if !shop.loading && (req["refresh"] == p.id() || shop.asked.is_none_or(|t| t.elapsed() > FRESH)) {
                    self.load_cloud(p, cx);
                }
            }
            let mut all = self.phone_clouds();
            // The one whose page is open: the provider doesn't list it if its order failed.
            if let (Some(p), Some(name)) = (req["provider"].as_str().and_then(Provider::from_id), text(req, "name")) {
                let s = self.shown_server(p, &name);
                all["looked"] = if s.server.is_some() || s.setup.is_some() { self.phone_server(p, &name) } else { Value::Null };
            }
            done(Ok(all));
            return Ok(());
        }
        let p = req["provider"].as_str().and_then(Provider::from_id).ok_or("winfer doesn't know that provider.")?;
        match op {
            "connect" => {
                if cloud::get().connected(p) {
                    return Err(format!("{} is connected already.", p.name()));
                }
                let secret = text(req, "secret");
                // Only one it offered itself.
                if secret.as_ref().is_some_and(|s| !self.cloud.shop(p).secrets.contains(s)) {
                    return Err("That secret isn't there anymore.".into());
                }
                self.connect_cloud_with(p, secret, text(req, "key").unwrap_or_default(), move |r| done(r.map(|()| Value::Null)), window, cx);
                return Ok(());
            }
            "disconnect" => {
                if !self.can_leave(p) {
                    return Err("You can disconnect once the servers winfer made are gone.".into());
                }
                self.disconnect_cloud(p, move |r| done(r.map(|()| Value::Null)), cx);
                return Ok(());
            }
            "limit" => {
                let n = req["n"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("How many?")?;
                cloud::get().set_limit(p, n)?;
                cx.notify();
                done(Ok(json!(cloud::get().limit(p))));
                return Ok(());
            }
            "offers" => {
                let repos = self.git_repos(cx);
                let before = text(req, "size").zip(text(req, "place"));
                cx.spawn(async move |_, _| {
                    let got = crate::backend::background(move || {
                        let logins = std::thread::spawn(move || Logins::find(&repos).names());
                        let (at, name, problem) = look_up(p, before)?;
                        Ok(offers_json(p, &at, &name, problem, &logins.join().unwrap_or_default()))
                    });
                    done(got.await.unwrap_or_else(|_| Err("winfer couldn't look that up.".into())));
                })
                .detach();
                return Ok(());
            }
            _ => {}
        }
        let name = text(req, "name").ok_or("Say the server's name.")?;
        if op == "order" {
            return self.phone_order(p, name, req, done, cx);
        }
        // One of that name may have taken the place of the one the user saw.
        let there = self.cloud.shop(p).servers.iter().flatten().flatten().find(|s| s.name == name).map(|s| s.id.clone());
        if let (Some(there), Some(seen)) = (&there, req["server"].as_str())
            && there != seen
        {
            return Err(format!("{name} is another server now. Look at it again first."));
        }
        let busy = self.cloud.making(&name) || self.cloud.deleting.contains(&name) || self.cloud.waking.contains(&name);
        if busy && matches!(op, "quote" | "setup" | "logins" | "delete" | "wake") {
            return Err(format!("{name} is busy right now. Try again in a moment."));
        }
        match op {
            "quote" => self.phone_quote(p, name, done, cx),
            "setup" => return self.phone_set_up(p, name, agreed(req)?, done, cx),
            "logins" => {
                let id = self.shown_server(p, &name).trouble().and_then(|t| t.1).ok_or("Its sign-ins have arrived.")?;
                self.send_logins_again(id, cx);
                done(Ok(Value::Null));
            }
            "delete" => {
                if there.is_none() {
                    return Err(format!("There's no server named {name} at {} anymore.", p.name()));
                }
                self.delete_server(p, name, By::Phone, cx);
                done(Ok(Value::Null));
            }
            "wake" => {
                self.wake_server(p, name, By::Phone, cx);
                done(Ok(Value::Null));
            }
            "folders" | "open" | "clone" | "key" | "pair" => return self.phone_on_server(op, &name, req, done, cx),
            _ => return Err(format!("This winfer doesn't know “{op}”.")),
        }
        Ok(())
    }

    fn phone_server(&mut self, p: Provider, name: &str) -> Value {
        let s = self.shown_server(p, name);
        let peer = self.server_peer(name);
        let phones: Vec<&String> = peer.as_ref().and_then(|p| self.connect.mirrors.get(p)?.server.as_ref()).map(|s| s.phones.iter().map(|x| &x.0).collect()).unwrap_or_default();
        let mut row = server_json(p, &s, now_ms());
        (row["name"], row["up"], row["phones"]) = (json!(name), json!(peer.is_some()), json!(phones));
        (row["failed"], row["deletes"]) = (json!(self.cloud.failed.get(name)), json!(delete_text(p, name)));
        row
    }

    /// Everything the phone's pages show, but for what can be ordered.
    fn phone_clouds(&mut self) -> Value {
        let status = winfer_core::connect::get().map(|c| c.status());
        let on = status.as_ref().is_some_and(|s| s.enabled);
        // Which computers the phone lists as one.
        let (id, linked) = status.map(|s| (s.instance_id, s.peers.into_iter().map(|p| p.peer_id).collect::<Vec<_>>())).unzip();
        let providers: Vec<Value> = Provider::ALL.into_iter().map(|p| {
            let connected = cloud::get().connected(p) || self.cloud.is_demo();
            let names = if connected { self.listed(p) } else { Vec::new() };
            let servers: Vec<Value> = names.iter().map(|name| self.phone_server(p, name)).collect();
            let can_leave = self.can_leave(p);
            let shop = self.cloud.shop(p);
            let error = match &shop.servers { Some(Err(e)) => Some(e.clone()), _ => None };
            json!({
                "id": p.id(), "name": p.name(), "connected": connected, "connecting": shop.connecting, "loading": shop.loading, "problem": shop.problem,
                "secrets": shop.secrets, "console": p.console(), "keyHint": key_hint(p), "limit": cloud::get().limit(p), "most": MOST, "canLeave": can_leave,
                "asked": shop.servers.is_some(), "error": error, "image": shop.image, "hint": list_hint(p), "usually": usually(p), "servers": servers,
            })
        }).collect();
        json!({ "on": on, "id": id, "linked": linked, "providers": providers })
    }

    /// As [`Self::order_new_server`]: the provider is asked once more, and it's only ordered if it costs no
    /// more than the phone showed.
    fn phone_order(&mut self, p: Provider, name: String, req: &Value, done: Done, cx: &mut Context<Self>) -> Result<(), String> {
        let names = agreed(req)?;
        let seen = req["monthly"].as_f64().ok_or("The phone didn't say which price you agreed to.")?;
        let (size, place) = text(req, "size").zip(text(req, "place")).ok_or("Pick a size and a location.")?;
        let (pause, channel) = (req["pause"] == true, req["channel"].as_str().and_then(Channel::parse));
        let repos = self.git_repos(cx);
        cx.spawn(async move |this, cx| {
            let quote = crate::backend::background(move || {
                let (order, _, facts) = cloud::get().quote_facts(p, &name, Wish { size: Some(&size), place: Some(&place), pause, channel })?;
                if order.monthly > seen + 0.004 {
                    return Err(format!("The price went up to {} a month. Nothing was ordered.", facts.price));
                }
                Ok((order, facts, Logins::find(&repos)))
            });
            let quote = quote.await.unwrap_or_else(|_| Err("winfer couldn't look that up.".into()));
            let started = this.update(cx, |this, cx| {
                let (order, facts, mut logins) = quote?;
                logins.keep(&names);
                let name = order.name.clone();
                this.phone_make(p, Job::Create(order), facts, logins, cx).map(|()| json!({ "name": name }))
            });
            done(started.unwrap_or_else(|_| Err("winfer is closing.".into())));
        })
        .detach();
        Ok(())
    }

    /// What updating it or setting it up again does, for the phone's question.
    fn phone_quote(&mut self, p: Provider, name: String, done: Done, cx: &mut Context<Self>) {
        let want = Want::Again(name);
        let (stops, repos) = (self.stops(&want), self.git_repos(cx));
        cx.spawn(async move |_, _| {
            let got = crate::backend::background(move || want.look_at(p, stops, &repos)).await.unwrap_or_else(|_| Err("winfer couldn't look that up.".into()));
            done(got.map(|(job, about, _, logins)| json!({ "about": about, "update": job.updates(), "logins": logins.names() })));
        })
        .detach();
    }

    fn phone_set_up(&mut self, p: Provider, name: String, names: Vec<String>, done: Done, cx: &mut Context<Self>) -> Result<(), String> {
        let want = Want::Again(name);
        let (stops, repos) = (self.stops(&want), self.git_repos(cx));
        cx.spawn(async move |this, cx| {
            let got = crate::backend::background(move || want.look_at(p, stops, &repos)).await.unwrap_or_else(|_| Err("winfer couldn't look that up.".into()));
            let started = this.update(cx, |this, cx| {
                let (job, _, facts, mut logins) = got?;
                logins.keep(&names);
                this.phone_make(p, job, facts, logins, cx).map(|()| Value::Null)
            });
            done(started.unwrap_or_else(|_| Err("winfer is closing.".into())));
        })
        .detach();
        Ok(())
    }

    /// Starts what the user agreed to on the phone.
    fn phone_make(&mut self, p: Provider, job: Job, facts: Facts, logins: Logins, cx: &mut Context<Self>) -> Result<(), String> {
        // Before there's a setup, which would take the place of the one under way.
        let name = job.name().to_string();
        if self.cloud.making(&name) || self.cloud.deleting.contains(&name) {
            return Err(format!("{name} is being set up or deleted already."));
        }
        let (again, update) = (matches!(job, Job::SetUp { .. }), job.updates());
        let id = server_card::change(|s| s.add(p, &name, facts, logins.names(), again, None, now_ms()));
        server_card::change(|s| s.change(&id, |s| s.update = update));
        self.make_server(job, logins, None, id.clone(), cx).inspect_err(|e| server_card::change(|s| s.failed(&id, e, now_ms())))
    }

    /// What goes on to the server itself, which this machine is paired with.
    fn phone_on_server(&mut self, op: &str, name: &str, req: &Value, done: Done, cx: &mut Context<Self>) -> Result<(), String> {
        let peer = self.server_peer(name).ok_or_else(|| format!("{name} isn't connected right now."))?;
        let path = || text(req, "path").unwrap_or_else(|| "~".into());
        let (msg, wait) = match op {
            "folders" => (json!({"t": "fs.list", "path": path()}), ASK),
            "open" => (json!({"t": "workspace.new", "path": path()}), ASK),
            "clone" => (json!({"t": "git.clone", "url": text(req, "url").ok_or("Which repository?")?, "parent": path()}), CLONE),
            "key" => (json!({"t": "server.key"}), ASK),
            _ => (json!({"t": "mobile.pair"}), ASK),
        };
        let (opens, of) = (matches!(op, "open" | "clone"), peer.clone());
        let then = move |this: &mut Self, answer: Result<Value, String>, _: &mut Context<Self>| {
            done(answer.and_then(|a| on_server(&a)));
            if opens {
                // Its mirror comes with the workspace in it.
                this.connect_request(&of, json!({"t": "panes.get"}), None);
            }
        };
        self.ask_peer(&peer, msg, wait, Box::new(then), cx);
        Ok(())
    }
}

/// A server's answer, without what only this machine needs.
fn on_server(a: &Value) -> Result<Value, String> {
    if let Some(e) = a["error"].as_str() {
        return Err(e.to_string());
    }
    if a["ok"] == false || a["t"] == "error" {
        return Err("That didn't work on the server.".into());
    }
    let mut out = serde_json::Map::new();
    for key in ["path", "parent", "dirs", "truncated", "key", "link", "name"] {
        if !a[key].is_null() {
            out.insert(key.into(), a[key].clone());
        }
    }
    // (A phone with several machines takes a `workspaceId` for one of the machine that answers.)
    if let Some(id) = a["workspaceId"].as_str() {
        out.insert("workspace".into(), json!(id));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::super::tests::offers;
    use super::{Channel, Choice, Facts, Provider, agreed, offers_json, on_server, steps_json};
    use serde_json::json;
    use winfer_core::cloud::System;
    use winfer_core::cloud::setup::Setups;

    #[test]
    fn the_phone_gets_every_price_and_what_is_picked() {
        let systems = [System { channel: Channel::Stable, version: Some("2.0".into()), no_image: true }, System { channel: Channel::Nebula, version: Some("2.1-5".into()), no_image: false }];
        let at = Choice { offers: offers(), size: "m".into(), place: "a".into(), systems };
        let v = offers_json(Provider::Vultr, &at, "agents", None, &["Codex: Work".into()]);
        assert_eq!((&v["size"], &v["place"], &v["name"], &v["channel"]), (&json!("m"), &json!("a"), &json!("agents"), &json!("nebula")));
        for (s, row) in at.offers.sizes.iter().zip(v["sizes"].as_array().unwrap()) {
            assert_eq!(row["id"], json!(s.id));
            for x in &s.prices {
                assert_eq!(row["prices"][&x.place], json!([x.monthly, x.hourly]));
            }
        }
        assert_eq!(v["logins"], json!(["Codex: Work"]));
    }

    #[test]
    fn a_setups_steps_say_which_is_at_work_and_where_it_failed() {
        let mut all = Setups::default();
        let id = all.add(Provider::Vultr, "agents", Facts::default(), Vec::new(), false, None, 0);
        all.start(&id, 1_000);
        all.step(&id, "Waiting for the server to start", 4_000);
        let is = |all: &Setups| steps_json(all.get(&id).unwrap(), 9_000).as_array().unwrap().iter().map(|s| s["is"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(is(&all), ["done", "now", "next", "next", "next"]);
        assert_eq!(steps_json(all.get(&id).unwrap(), 9_000)[0]["took"], json!(3_000));
        all.failed(&id, "No.", 9_000);
        assert_eq!(is(&all), ["done", "failed", "next", "next", "next"]);
        all.ready(&id, String::new(), None, 9_000);
        assert_eq!(is(&all), ["done"; 5]);
    }

    #[test]
    fn nothing_is_ordered_without_the_logins_that_were_shown() {
        assert!(agreed(&json!({})).is_err());
        assert_eq!(agreed(&json!({"logins": []})).unwrap(), Vec::<String>::new());
        assert_eq!(agreed(&json!({"logins": ["Git: a", 3]})).unwrap(), ["Git: a"]);
    }

    #[test]
    fn a_servers_answer_is_passed_on_without_the_rest() {
        assert_eq!(on_server(&json!({"t": "mobile.pairing", "id": "c1", "link": "https://x/#p=1", "qrSvg": "<svg>"})).unwrap(), json!({"link": "https://x/#p=1"}));
        assert_eq!(on_server(&json!({"t": "fs", "path": "~/x", "error": "gone"})).unwrap_err(), "gone");
        assert!(on_server(&json!({"t": "ack", "ok": false})).is_err());
        assert_eq!(on_server(&json!({"t": "ack", "ok": true, "workspaceId": "w1", "name": "api"})).unwrap(), json!({"workspace": "w1", "name": "api"}));
    }
}
