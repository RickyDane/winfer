//! What winfer asks of Hetzner Cloud (https://docs.hetzner.cloud), Vultr (https://www.vultr.com/api) and
//! instabox (https://instabox.sh/docs/api.md): sizes and prices, and servers with an SSH key and a
//! firewall. Everything winfer makes there carries its tag, and only what carries it is listed or deleted.
//!
//! instabox's machines have no address of their own: SSH goes through its gateway ([`Gate`]). They can
//! pause ([`Pauses`]), and cost nothing on its free plan.

use base64::Engine;
use super::identity::Identity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Hetzner,
    Vultr,
    Instabox,
}

impl Provider {
    pub const ALL: [Self; 3] = [Self::Hetzner, Self::Vultr, Self::Instabox];

    pub fn id(self) -> &'static str {
        match self {
            Self::Hetzner => "hetzner",
            Self::Vultr => "vultr",
            Self::Instabox => "instabox",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Hetzner => "Hetzner",
            Self::Vultr => "Vultr",
            Self::Instabox => "instabox",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id().eq_ignore_ascii_case(id.trim()))
    }

    /// Where the user makes a key.
    pub fn console(self) -> &'static str {
        match self {
            Self::Hetzner => "https://console.hetzner.com/projects",
            Self::Vultr => "https://my.vultr.com/settings/#settingsapi",
            Self::Instabox => "https://dashboard.instabox.sh/api-keys",
        }
    }

    fn base(self) -> &'static str {
        match self {
            Self::Hetzner => "https://api.hetzner.cloud/v1",
            Self::Vultr => "https://api.vultr.com/v2",
            Self::Instabox => "https://api.instabox.sh/v1",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Price {
    pub place: String,
    pub monthly: f64,
    pub hourly: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Size {
    pub id: String,
    pub cores: u64,
    pub memory_gb: u64,
    pub disk_gb: u64,
    pub arm: bool,
    /// Where it can be had right now.
    pub prices: Vec<Price>,
}

impl Size {
    pub fn price(&self, place: &str) -> Option<&Price> {
        self.prices.iter().find(|p| p.place == place)
    }

    pub fn label(&self) -> String {
        format!("{} cores · {} GB · {} GB disk{}", self.cores, self.memory_gb, self.disk_gb, if self.arm { " · ARM" } else { "" })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offers {
    pub places: Vec<Place>,
    /// The cheapest first.
    pub sizes: Vec<Size>,
    pub currency: String,
    /// Whether prices have the tax in them already.
    pub taxed: bool,
    pub pauses: Pauses,
}

/// Whether servers go to sleep when nobody works there; they cost next to nothing then, and are offline
/// until somebody wakes them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pauses {
    #[default]
    Never,
    /// Whoever orders one decides.
    Choice,
    /// The user's plan has it so.
    Always,
}

/// How long a server is idle before it pauses: the longest instabox has.
pub const PAUSE_AFTER: u32 = 1800;

/// The way to a machine that has no address: a server that passes SSH on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gate {
    pub host: String,
    pub port: u16,
    /// The user name to log in there with, which is the secret: whoever has it gets in.
    pub login: String,
    /// Who vouches for the gate's host key.
    pub authority: String,
}

impl Offers {
    pub fn money(&self, amount: f64, digits: usize) -> String {
        match self.currency.as_str() {
            "EUR" => format!("€{amount:.digits$}"),
            "USD" => format!("${amount:.digits$}"),
            other => format!("{amount:.digits$} {other}"),
        }
    }

    /// "€7.13 a month (€0.0114 an hour)"
    pub fn price_text(&self, p: &Price) -> String {
        if p.monthly == 0.0 {
            return "nothing".into();
        }
        format!("{} a month ({} an hour{})", self.money(p.monthly, 2), self.money(p.hourly, 4), if self.taxed { "" } else { ", plus tax" })
    }

    pub fn find(&self, size: &str, place: &str) -> Result<(&Size, &Place, &Price), String> {
        let s = self.sizes.iter().find(|s| s.id == size).ok_or(format!("There's no size “{size}”."))?;
        let l = self.places.iter().find(|l| l.id == place).ok_or(format!("There's no location “{place}”."))?;
        let p = s.price(place).ok_or(format!("{size} isn't available in {} right now.", l.label))?;
        Ok((s, l, p))
    }

    /// The cheapest one with room for a few agents.
    pub fn usual(&self) -> Option<(&Size, &Price)> {
        let cheapest = |s: &Size| s.prices.iter().map(|p| p.monthly).fold(f64::MAX, f64::min);
        let size = self.sizes.iter().filter(|s| s.memory_gb >= 4 && !s.prices.is_empty()).min_by(|a, b| cheapest(a).total_cmp(&cheapest(b)))?;
        Some((size, size.prices.iter().min_by(|a, b| a.monthly.total_cmp(&b.monthly))?))
    }
}

/// A server of ours, as the provider has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub ip: Option<String>,
    pub running: bool,
    pub size: String,
    pub place: String,
}

pub struct NewServer<'a> {
    pub name: &'a str,
    pub size: &'a str,
    pub place: &'a str,
    pub user_data: &'a str,
    pub ssh_key: &'a str,
    pub firewall: &'a str,
    /// One of [`Api::images`] to start from; None: the provider's Debian 13.
    pub image: Option<&'a str>,
    /// Whether it pauses when idle; None: there's no choice.
    pub pause: Option<bool>,
}

/// WinferOS's disk image in the user's account (at Vultr a snapshot).
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub id: String,
    pub version: String,
    /// Else the provider is still fetching it.
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fail {
    /// The answer's status; 0 if none came, so nobody knows whether it was done.
    pub status: u16,
    pub words: String,
}

impl From<Fail> for String {
    fn from(f: Fail) -> String {
        f.words
    }
}

pub struct Api {
    pub provider: Provider,
    key: String,
    base: String,
    /// This winfer's mark on what it makes.
    tag: String,
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

/// Hetzner sends numbers as text.
fn number(v: &Value) -> f64 {
    v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0.0)
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    v[key].as_array().into_iter().flatten()
}

impl Api {
    pub fn new(provider: Provider, key: String, tag: String) -> Self {
        // Development aid: a stand-in for every provider's API, each under its id.
        #[cfg(debug_assertions)]
        if let Ok(base) = std::env::var("WINFER_NATIVE_CLOUD_API") {
            return Self { provider, key, base: format!("{base}/{}", provider.id()), tag };
        }
        Self { provider, key, base: provider.base().into(), tag }
    }

    #[cfg(test)]
    pub fn at(provider: Provider, base: String, tag: &str) -> Self {
        Self { provider, key: "key".into(), base, tag: tag.into() }
    }

    pub(super) fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Fail> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(40))).http_status_as_error(false).build().into();
        let (url, auth) = (format!("{}/{path}", self.base), format!("Bearer {}", self.key));
        let name = self.provider.name();
        let sent = match (method, body) {
            ("POST", Some(body)) => {
                let mut ask = agent.post(&url).header("authorization", &auth);
                if self.provider == Provider::Instabox {
                    ask = ask.header("idempotency-key", format!("{:032x}", rand::random::<u128>()));
                }
                ask.send_json(body)
            }
            ("DELETE", _) => {
                let mut ask = agent.delete(&url).header("authorization", &auth);
                if self.provider == Provider::Instabox {
                    // It wants to hear once more which one.
                    ask = ask.header("idempotency-key", format!("{:032x}", rand::random::<u128>())).header("x-confirm-delete", path.rsplit('/').next().unwrap_or_default());
                }
                ask.call()
            }
            _ => agent.get(&url).header("authorization", &auth).call(),
        };
        let mut res = sent.map_err(|e| Fail { status: 0, words: format!("Couldn't reach {name}: {e}") })?;
        let status = res.status().as_u16();
        let body = res.body_mut().read_to_string().map_err(|e| Fail { status: 0, words: format!("{name}'s answer broke off: {e}") })?;
        let json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        if (200..300).contains(&status) {
            return Ok(json);
        }
        let said = json["error"]["message"].as_str().or(json["error"].as_str()).unwrap_or("no reason given");
        Err(Fail { status, words: match status {
            401 => format!("{name} doesn't take this API key ({said})."),
            403 => format!("This API key isn't allowed to do that at {name} ({said})."),
            // instabox also means its plan's limits by that.
            429 if json["error"]["code"].as_str().is_none_or(|c| c == "rate_limited") => format!("{name} says that was too many requests. Try again in a minute."),
            _ => format!("{name}: {said}"),
        } })
    }

    /// Whether the key works, and may read servers.
    pub fn check(&self) -> Result<(), Fail> {
        self.servers().map(drop)
    }

    pub fn offers(&self) -> Result<Offers, Fail> {
        match self.provider {
            Provider::Hetzner => Ok(hetzner_offers(&self.call("GET", "server_types?per_page=50", None)?, &self.call("GET", "locations?per_page=50", None)?, &self.call("GET", "pricing", None)?)),
            Provider::Vultr => Ok(vultr_offers(&self.call("GET", "plans?type=vc2&per_page=500", None)?, &self.call("GET", "regions?per_page=500", None)?)),
            Provider::Instabox => Ok(instabox_offers(&self.call("GET", "orgs", None)?)),
        }
    }

    fn mark(&self) -> String {
        format!("winfer-{}", self.tag)
    }

    /// The servers this winfer made.
    pub fn servers(&self) -> Result<Vec<Found>, Fail> {
        let (path, key) = match self.provider {
            Provider::Hetzner => (format!("servers?per_page=50&label_selector=winfer%3D{}", self.tag), "servers"),
            Provider::Vultr => (format!("instances?per_page=100&tag={}", self.mark()), "instances"),
            Provider::Instabox => (format!("machines?limit=100&metadata=winfer%3A{}", self.tag), "machines"),
        };
        let all = self.call("GET", &path, None)?;
        // Checked here, too: nothing without the mark may ever be taken for ours.
        Ok(list(&all, key).filter(|s| self.ours(s) && s["state"] != "deleting").map(|s| self.found(s)).collect())
    }

    /// The server with that id, whoever made it. None once it's gone.
    pub fn server(&self, id: &str) -> Result<Option<Found>, Fail> {
        Ok(self.look(id)?.map(|s| self.found(&s)))
    }

    fn look(&self, id: &str) -> Result<Option<Value>, Fail> {
        let (path, key) = match self.provider {
            Provider::Hetzner => (format!("servers/{id}"), "server"),
            Provider::Vultr => (format!("instances/{id}"), "instance"),
            Provider::Instabox => (format!("machines/{id}"), ""),
        };
        match self.call("GET", &path, None) {
            Ok(s) => Ok(Some(if key.is_empty() { s } else { s[key].clone() }).filter(|s| !text(&s["id"]).is_empty() && s["state"] != "deleting")),
            Err(f) if f.status == 404 => Ok(None),
            Err(f) => Err(f),
        }
    }

    /// The server a paired machine says it is, if it's in this account, and whether this winfer made it.
    pub fn whose(&self, who: &Identity) -> Result<Option<(Found, bool)>, Fail> {
        let there = match &who.id {
            Some(id) => self.look(id)?,
            // It doesn't know its id: its name has to do, if only one has it.
            None => {
                let all = self.call("GET", "machines?limit=100", None)?;
                let mut named = list(&all, "machines").filter(|s| s["state"] != "deleting" && !who.host.is_empty() && [&s["name"], &s["id"]].iter().any(|n| text(n).eq_ignore_ascii_case(&who.host)));
                named.next().filter(|_| named.next().is_none()).cloned()
            }
        };
        Ok(there.map(|s| (self.found(&s), self.ours(&s))))
    }

    fn ours(&self, s: &Value) -> bool {
        match self.provider {
            Provider::Hetzner => s["labels"]["winfer"] == self.tag.as_str(),
            Provider::Vultr => list(s, "tags").any(|t| t == self.mark().as_str()),
            Provider::Instabox => s["metadata"]["winfer"] == self.tag.as_str(),
        }
    }

    fn found(&self, s: &Value) -> Found {
        let ip = |v: &Value| v.as_str().filter(|ip| !ip.is_empty() && *ip != "0.0.0.0").map(str::to_string);
        match self.provider {
            Provider::Hetzner => Found {
                id: text(&s["id"]),
                name: text(&s["name"]),
                ip: ip(&s["public_net"]["ipv4"]["ip"]),
                running: s["status"] == "running",
                size: text(&s["server_type"]["name"]),
                place: text(if s["location"].is_object() { &s["location"]["name"] } else { &s["datacenter"]["location"]["name"] }),
            },
            Provider::Vultr => Found {
                id: text(&s["id"]),
                name: text(&s["label"]),
                ip: ip(&s["main_ip"]),
                running: s["power_status"] == "running",
                size: text(&s["plan"]),
                place: text(&s["region"]),
            },
            // Its id is what SSH's settings know it by.
            Provider::Instabox => Found {
                id: text(&s["id"]),
                name: text(&s["name"]),
                // (Ends up on SSH's command line.)
                ip: ip(&s["id"]).filter(|id| id.starts_with("m_") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')),
                running: matches!(s["state"].as_str(), Some("running" | "creating" | "starting" | "resuming")),
                size: instabox_size(&s["spec"]),
                place: INSTABOX_PLACE.into(),
            },
        }
    }

    /// The id of our SSH key there, made if it's missing.
    pub fn ssh_key(&self, public: &str) -> Result<String, Fail> {
        let (path, field, name) = match self.provider {
            Provider::Instabox => return Ok(String::new()),
            Provider::Hetzner => (format!("ssh_keys?name={}", self.mark()), "public_key", self.mark()),
            Provider::Vultr => ("ssh-keys?per_page=500".into(), "ssh_key", self.mark()),
        };
        // Without the comment, which not everybody keeps.
        let bare = |k: &str| k.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        let there = self.call("GET", &path, None)?;
        if let Some(k) = list(&there, "ssh_keys").find(|k| k["name"] == name.as_str() && k[field].as_str().is_some_and(|k| bare(k) == bare(public))) {
            return Ok(text(&k["id"]));
        }
        let made = match self.provider {
            Provider::Hetzner => self.call("POST", "ssh_keys", Some(&json!({"name": name, "public_key": public.trim(), "labels": {"winfer": self.tag}})))?,
            _ => self.call("POST", "ssh-keys", Some(&json!({"name": name, "ssh_key": public.trim()})))?,
        };
        Ok(text(&made["ssh_key"]["id"]))
    }

    /// The id of a firewall that lets SSH in and nothing else, made if it's missing.
    pub fn firewall(&self) -> Result<String, Fail> {
        let name = self.mark();
        if self.provider == Provider::Instabox {
            // Nothing gets in there but what its gate passes on.
            return Ok(String::new());
        }
        if self.provider == Provider::Hetzner {
            let there = self.call("GET", &format!("firewalls?name={name}"), None)?;
            if let Some(f) = list(&there, "firewalls").find(|f| f["name"] == name.as_str()) {
                return Ok(text(&f["id"]));
            }
            let all = json!(["0.0.0.0/0", "::/0"]);
            let made = self.call("POST", "firewalls", Some(&json!({"name": name, "labels": {"winfer": self.tag}, "rules": [
                {"direction": "in", "protocol": "tcp", "port": "22", "source_ips": all}, {"direction": "in", "protocol": "icmp", "source_ips": all},
            ]})))?;
            return Ok(text(&made["firewall"]["id"]));
        }
        let there = self.call("GET", "firewalls?per_page=500", None)?;
        let id = match list(&there, "firewall_groups").find(|f| f["description"] == name.as_str()) {
            Some(f) => text(&f["id"]),
            None => text(&self.call("POST", "firewalls", Some(&json!({"description": name})))?["firewall_group"]["id"]),
        };
        // The rules come one by one, so an earlier attempt may have left some out.
        let rules = self.call("GET", &format!("firewalls/{id}/rules"), None)?;
        for (ip_type, subnet) in [("v4", "0.0.0.0"), ("v6", "::")] {
            if !list(&rules, "firewall_rules").any(|r| r["ip_type"] == ip_type && text(&r["port"]) == "22") {
                self.call("POST", &format!("firewalls/{id}/rules"), Some(&json!({"ip_type": ip_type, "protocol": "tcp", "subnet": subnet, "subnet_size": 0, "port": "22"})))?;
            }
        }
        Ok(id)
    }

    /// The images of WinferOS this winfer brought there.
    pub fn images(&self) -> Result<Vec<Image>, Fail> {
        if self.provider != Provider::Vultr {
            return Ok(Vec::new());
        }
        let all = self.call("GET", "snapshots?per_page=500", None)?;
        Ok(list(&all, "snapshots").filter_map(|s| self.image(s)).collect())
    }

    fn image(&self, s: &Value) -> Option<Image> {
        let version = s["description"].as_str()?.strip_prefix(&self.mark())?.strip_prefix(" WinferOS ")?;
        Some(Image { id: text(&s["id"]), version: version.into(), ready: s["status"] == "complete" })
    }

    /// Has the provider fetch an image, which takes it about a minute (17 have been seen).
    pub fn fetch_image(&self, version: &str, url: &str) -> Result<Image, Fail> {
        let made = self.call("POST", "snapshots/create-from-url", Some(&json!({"url": url, "description": format!("{} WinferOS {version}", self.mark()), "uefi": true})))?;
        Ok(Image { id: text(&made["snapshot"]["id"]), version: version.into(), ready: false })
    }

    /// Servers made from it stay as they are.
    pub fn delete_image(&self, image: &Image) -> Result<(), Fail> {
        match self.call("DELETE", &format!("snapshots/{}", image.id), None) {
            Err(f) if f.status == 404 => Ok(()),
            other => other.map(drop),
        }
    }

    /// Orders a server. From here on it costs money.
    pub fn create(&self, s: &NewServer) -> Result<Found, Fail> {
        let made = match self.provider {
            Provider::Hetzner => {
                let id = |t: &str| t.parse::<u64>().map_or(json!(t), |n| json!(n));
                self.call("POST", "servers", Some(&json!({
                    "name": s.name, "server_type": s.size, "location": s.place, "image": "debian-13", "ssh_keys": [id(s.ssh_key)],
                    "firewalls": [{"firewall": id(s.firewall)}], "user_data": s.user_data, "labels": {"winfer": self.tag},
                })))?["server"].clone()
            }
            Provider::Vultr => {
                let image = s.image.ok_or(Fail { status: 404, words: "WinferOS's image isn't at Vultr.".into() })?;
                let data = base64::engine::general_purpose::STANDARD.encode(s.user_data);
                self.call("POST", "instances", Some(&json!({
                    "label": s.name, "hostname": s.name, "plan": s.size, "region": s.place, "snapshot_id": image, "sshkey_id": [s.ssh_key],
                    "firewall_group_id": s.firewall, "user_data": data, "tags": [self.mark()], "backups": "disabled",
                })))?["instance"].clone()
            }
            Provider::Instabox => {
                let (cores, memory) = s.size.split_once('x').and_then(|(c, m)| Some((c.parse::<u64>().ok()?, m.parse::<u64>().ok()?))).ok_or(Fail { status: 404, words: format!("There's no size “{}”.", s.size) })?;
                // Without room it says no at once, instead of making one that fails. Logins go with winfer's own
                // way of sending them, not through instabox's vault.
                let mut ask = json!({"name": s.name, "templateId": "agent-browser", "guestUser": "agent", "vcpus": cores, "memMiB": memory * 1024, "metadata": {"winfer": self.tag}, "vault": false, "secrets": [], "failFast": true});
                if let Some(pause) = s.pause {
                    ask["autoSuspendAfterSeconds"] = json!(if pause { PAUSE_AFTER } else { 0 });
                }
                let made = self.call("POST", "machines", Some(&ask))?;
                json!({"id": made["machineId"], "name": s.name, "state": "creating", "spec": {"vcpus": cores, "memMiB": memory * 1024}})
            }
        };
        Ok(self.found(&made))
    }

    /// Deletes a server, if it's one of ours. One that's gone already counts as deleted.
    pub fn delete(&self, id: &str) -> Result<(), Fail> {
        let (path, key) = match self.provider {
            Provider::Hetzner => (format!("servers/{id}"), "server"),
            Provider::Vultr => (format!("instances/{id}"), "instance"),
            Provider::Instabox => (format!("machines/{id}"), ""),
        };
        let there = match self.call("GET", &path, None) {
            Err(f) if f.status == 404 => return Ok(()),
            other => other?,
        };
        if !self.ours(if key.is_empty() { &there } else { &there[key] }) {
            return Err(Fail { status: 403, words: format!("That server at {} wasn't made by this winfer, so winfer leaves it alone.", self.provider.name()) });
        }
        self.remove(&path)
    }

    /// Deletes a server whoever made it: only for one the user linked by pairing it, and said yes to.
    pub fn delete_linked(&self, id: &str) -> Result<(), Fail> {
        self.remove(&format!("{}/{id}", match self.provider {
            Provider::Hetzner => "servers",
            Provider::Vultr => "instances",
            Provider::Instabox => "machines",
        }))
    }

    fn remove(&self, path: &str) -> Result<(), Fail> {
        match self.call("DELETE", path, None) {
            Err(f) if f.status == 404 => Ok(()),
            other => other.map(drop),
        }
    }

    /// Gets a machine of instabox's going, whether it's paused, stopped or still being made, and waits
    /// until it is.
    pub fn wake(&self, id: &str) -> Result<(), Fail> {
        let deadline = Instant::now() + Duration::from_secs(180);
        let mut asked = false;
        loop {
            let there = self.call("GET", &format!("machines/{id}"), None)?;
            let how = match there["state"].as_str().unwrap_or_default() {
                "running" if there["runtime"]["ready"] == true => return Ok(()),
                "suspended" => Some("resume"),
                "stopped" => Some("start"),
                "error" | "deleting" => return Err(Fail { status: 409, words: format!("instabox couldn't start it. Look at {}.", self.provider.console().trim_end_matches("/api-keys")) }),
                _ => None,
            };
            if let Some(how) = how.filter(|_| !asked) {
                match self.call("POST", &format!("machines/{id}/{how}"), Some(&json!({}))) {
                    Ok(_) => asked = true,
                    // It's still busy with something.
                    Err(f) if f.status == 409 && Instant::now() < deadline && !f.words.contains("cool") => {}
                    Err(f) => return Err(f),
                }
            }
            if Instant::now() > deadline {
                return Err(Fail { status: 0, words: "It didn't start within 3 minutes.".into() });
            }
            std::thread::sleep(Duration::from_millis(if cfg!(test) { 1 } else { 1500 }));
        }
    }

    /// A new way in, for as long as the machine is there; earlier ones end. `public`: any SSH key, for
    /// instabox to say who vouches for its gate.
    pub fn gate(&self, id: &str, public: &str) -> Result<Gate, Fail> {
        let way = self.call("POST", &format!("machines/{id}/connections"), Some(&json!({"publicKey": public.trim(), "ttlSeconds": 60})))?;
        let authority = way["hostTrust"]["publicKey"].as_str().filter(|k| k.starts_with("ssh-") && !k.contains('\n')).ok_or(Fail { status: 500, words: "instabox didn't say how to recognize its gate.".into() })?;
        self.call("DELETE", &format!("machines/{id}/ssh-tokens"), None)?;
        let token = self.call("POST", &format!("machines/{id}/ssh-tokens"), Some(&json!({"name": "winfer", "noExpiry": true})))?;
        // Both end up in SSH's settings, where a space or a line break would mean something.
        let word = |v: &Value| v.as_str().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))).map(str::to_string);
        let (host, login, port) = (word(&token["host"]), word(&token["token"]), token["port"].as_u64().and_then(|p| u16::try_from(p).ok()));
        match (host, login, port) {
            // The key has to be the one of the host that's logged in to.
            (Some(host), Some(login), Some(port)) if way["host"] == host.as_str() => Ok(Gate { host, port, login, authority: authority.split_whitespace().take(2).collect::<Vec<_>>().join(" ") }),
            _ => Err(Fail { status: 500, words: "instabox gave no login that winfer understands.".into() }),
        }
    }

    /// Takes our key and firewall out again, once no server needs them. False if one is still in use.
    pub fn tidy(&self) -> Result<bool, Fail> {
        let name = self.mark();
        let (keys, field) = match self.provider {
            Provider::Instabox => return Ok(true),
            Provider::Hetzner => ("ssh_keys", "name"),
            Provider::Vultr => ("ssh-keys", "description"),
        };
        let mut done = true;
        let mut remove = |path: String| match self.call("DELETE", &path, None) {
            Err(f) if f.status == 0 || f.status == 401 => Err(f),
            Err(f) if f.status != 404 => {
                done = false;
                Ok(())
            }
            _ => Ok(()),
        };
        for k in list(&self.call("GET", &format!("{keys}?per_page=50"), None)?, "ssh_keys").filter(|k| k["name"] == name.as_str()) {
            remove(format!("{keys}/{}", text(&k["id"])))?;
        }
        let walls = self.call("GET", "firewalls?per_page=50", None)?;
        for f in list(&walls, "firewalls").chain(list(&walls, "firewall_groups")).filter(|f| f[field] == name.as_str()) {
            remove(format!("firewalls/{}", text(&f["id"])))?;
        }
        Ok(done)
    }
}

/// Sizes agents can work on: smaller ones run out of memory, larger ones are a slip of the hand.
const MEMORY: std::ops::RangeInclusive<u64> = 2..=64;

fn by_price(mut sizes: Vec<Size>) -> Vec<Size> {
    let low = |s: &Size| s.prices.iter().map(|p| p.monthly).fold(f64::MAX, f64::min);
    sizes.retain(|s| MEMORY.contains(&s.memory_gb) && !s.prices.is_empty());
    sizes.sort_by(|a, b| low(a).total_cmp(&low(b)));
    sizes
}

fn places_with(places: Vec<Place>, sizes: &[Size]) -> Vec<Place> {
    places.into_iter().filter(|p| sizes.iter().any(|s| s.price(&p.id).is_some())).collect()
}

fn hetzner_offers(types: &Value, locations: &Value, pricing: &Value) -> Offers {
    let pricing = &pricing["pricing"];
    // Each server gets an IPv4 address, which is billed beside it.
    let address = |place: &str, per: &str| {
        list(pricing, "primary_ips").filter(|p| p["type"] == "ipv4").flat_map(|p| list(p, "prices")).find(|p| p["location"] == place).map_or(0.0, |p| number(&p[per]["gross"]))
    };
    let sizes = by_price(list(types, "server_types").filter(|t| t["deprecation"].is_null()).map(|t| {
        let there = |place: &str| list(t, "locations").any(|l| l["name"] == place && l["available"] == true && l["deprecation"].is_null());
        Size {
            id: text(&t["name"]),
            cores: number(&t["cores"]) as u64,
            memory_gb: number(&t["memory"]) as u64,
            disk_gb: number(&t["disk"]) as u64,
            arm: t["architecture"] == "arm",
            prices: list(t, "prices").filter_map(|p| p["location"].as_str().map(|l| (l, p))).filter(|(l, _)| there(l)).map(|(l, p)| Price {
                place: l.into(),
                monthly: number(&p["price_monthly"]["gross"]) + address(l, "price_monthly"),
                hourly: number(&p["price_hourly"]["gross"]) + address(l, "price_hourly"),
            }).collect(),
        }
    }).collect());
    let places = list(locations, "locations").map(|l| Place { id: text(&l["name"]), label: format!("{}, {}", text(&l["city"]), text(&l["country"])) }).collect();
    Offers { places: places_with(places, &sizes), sizes, currency: pricing["currency"].as_str().unwrap_or("EUR").into(), taxed: true, pauses: Pauses::Never }
}

fn vultr_offers(plans: &Value, regions: &Value) -> Offers {
    let sizes = by_price(list(plans, "plans").filter(|p| p["deploy_ondemand"] != false && number(&p["monthly_cost"]) > 0.0).map(|p| Size {
        id: text(&p["id"]),
        cores: number(&p["vcpu_count"]) as u64,
        memory_gb: number(&p["ram"]) as u64 / 1024,
        disk_gb: number(&p["disk"]) as u64,
        arm: false,
        prices: list(p, "locations").filter_map(Value::as_str).map(|l| {
            // Some regions cost more.
            let at = if p["location_cost"][l].is_object() { &p["location_cost"][l] } else { p };
            Price { place: l.into(), monthly: number(&at["monthly_cost"]), hourly: number(&at["hourly_cost"]) }
        }).collect(),
    }).collect());
    let places = list(regions, "regions").map(|r| Place { id: text(&r["id"]), label: format!("{}, {}", text(&r["city"]), text(&r["country"])) }).collect();
    Offers { places: places_with(places, &sizes), sizes, currency: "USD".into(), taxed: false, pauses: Pauses::Never }
}

/// instabox decides where a machine is.
const INSTABOX_PLACE: &str = "auto";
/// What running costs, in dollars an hour for a core and a GB of memory: https://instabox.sh/docs/pricing.md,
/// as its API doesn't say. Disks are within what the plans include.
const INSTABOX_CORE: f64 = 0.004;
const INSTABOX_GB: f64 = 0.00225;

fn instabox_size(spec: &Value) -> String {
    format!("{}x{}", number(&spec["vcpus"]), number(&spec["memMiB"]) as u64 / 1024)
}

/// A key belongs to one workspace, whose plan says which sizes there are.
fn instabox_offers(orgs: &Value) -> Offers {
    let org = list(orgs, "orgs").next().unwrap_or(&Value::Null);
    let free = org["tier"] == "free";
    let sizes = by_price(list(org, "allowedSpecs").map(|s| {
        let (cores, memory_gb) = (number(&s["vcpus"]) as u64, number(&s["memMiB"]) as u64 / 1024);
        let hourly = if free { 0.0 } else { cores as f64 * INSTABOX_CORE + memory_gb as f64 * INSTABOX_GB };
        Size { id: instabox_size(s), cores, memory_gb, disk_gb: number(&s["persistentDiskGiB"]) as u64, arm: false, prices: vec![Price { place: INSTABOX_PLACE.into(), monthly: hourly * 730.0, hourly }] }
    }).collect());
    let places = vec![Place { id: INSTABOX_PLACE.into(), label: "Chosen by instabox".into() }];
    Offers { places, sizes, currency: "USD".into(), taxed: false, pauses: if free { Pauses::Always } else { Pauses::Choice } }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::{Arc, Mutex};

    /// A stand-in for a provider: answers by method and path, and keeps what was asked.
    pub fn server(answer: impl Fn(&str, &str) -> (u16, Value) + Send + 'static) -> (String, Arc<Mutex<Vec<(String, Value)>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let seen = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut first = String::new();
                stream.read_line(&mut first).unwrap();
                let mut words = first.split_whitespace();
                let (method, path) = (words.next().unwrap_or_default().to_string(), words.next().unwrap_or_default().trim_start_matches('/').to_string());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).unwrap_or(0) < 3 {
                        break;
                    }
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                seen.lock().unwrap().push((format!("{method} {path}"), serde_json::from_slice(&body).unwrap_or(Value::Null)));
                let (status, json) = answer(&method, &path);
                let json = if json.is_null() { String::new() } else { json.to_string() };
                let _ = write!(stream.get_mut(), "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{json}", json.len());
            }
        });
        (base, asked)
    }

    #[test]
    fn hetzners_prices_have_the_address_in_them_and_only_what_is_there() {
        let price = |l: &str, m: &str| json!({"location": l, "price_hourly": {"gross": "0.0100"}, "price_monthly": {"gross": m}});
        let types = json!({"server_types": [
            {"name": "big", "cores": 4, "memory": 8.0, "disk": 80, "architecture": "x86", "deprecation": null, "prices": [price("fsn1", "10.0")], "locations": [{"name": "fsn1", "available": true, "deprecation": null}]},
            {"name": "arm", "cores": 2, "memory": 4.0, "disk": 40, "architecture": "arm", "deprecation": null, "prices": [price("fsn1", "7.1"), price("hel1", "7.104")],
                "locations": [{"name": "fsn1", "available": false, "deprecation": null}, {"name": "hel1", "available": true, "deprecation": null}]},
            {"name": "tiny", "cores": 1, "memory": 1.0, "disk": 20, "architecture": "x86", "deprecation": null, "prices": [price("fsn1", "3")], "locations": [{"name": "fsn1", "available": true}]},
            {"name": "old", "cores": 1, "memory": 4.0, "disk": 20, "architecture": "x86", "deprecation": {"announced": "x"}, "prices": [price("fsn1", "3")], "locations": [{"name": "fsn1", "available": true}]},
        ]});
        let places = json!({"locations": [{"name": "fsn1", "city": "Falkenstein", "country": "DE"}, {"name": "hel1", "city": "Helsinki", "country": "FI"}, {"name": "ash", "city": "Ashburn", "country": "US"}]});
        let ip = |l: &str| json!({"location": l, "price_hourly": {"gross": "0.0010"}, "price_monthly": {"gross": "0.5950"}});
        let pricing = json!({"pricing": {"currency": "EUR", "primary_ips": [{"type": "ipv4", "prices": [ip("fsn1"), ip("hel1")]}]}});
        let o = hetzner_offers(&types, &places, &pricing);
        assert_eq!(o.sizes.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["arm", "big"]);
        assert_eq!(o.places.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["fsn1", "hel1"]);
        let (size, _, price) = o.find("arm", "hel1").unwrap();
        assert_eq!(size.label(), "2 cores · 4 GB · 40 GB disk · ARM");
        assert_eq!(o.price_text(price), "€7.70 a month (€0.0110 an hour)");
        assert!(o.find("arm", "fsn1").unwrap_err().contains("isn't available in Falkenstein"));
        assert_eq!(o.usual().unwrap().0.id, "arm");
    }

    #[test]
    fn vultrs_prices_follow_the_region() {
        let plan = |id: &str, ram: u64, cost: f64| json!({"id": id, "vcpu_count": 2, "ram": ram, "disk": 80, "monthly_cost": cost, "hourly_cost": 0.027, "locations": ["fra", "sao"], "deploy_ondemand": true,
            "location_cost": {"sao": {"monthly_cost": 30, "hourly_cost": 0.041}}});
        let o = vultr_offers(&json!({"plans": [plan("two", 4096, 20.0), plan("free", 2048, 0.0)]}), &json!({"regions": [{"id": "fra", "city": "Frankfurt", "country": "DE"}, {"id": "sao", "city": "São Paulo", "country": "BR"}]}));
        assert_eq!(o.sizes.len(), 1);
        assert_eq!(o.price_text(o.find("two", "sao").unwrap().2), "$30.00 a month ($0.0410 an hour, plus tax)");
        assert_eq!(o.price_text(o.find("two", "fra").unwrap().2), "$20.00 a month ($0.0270 an hour, plus tax)");
    }

    #[test]
    fn a_server_without_our_mark_is_neither_listed_nor_deleted() {
        for provider in [Provider::Hetzner, Provider::Vultr] {
            let (base, asked) = server(move |method, path| match (method, path) {
                ("DELETE", _) => (204, Value::Null),
                (_, p) if p.ends_with("/1") => (200, json!({"server": {"id": 1, "labels": {"winfer": "abc"}}, "instance": {"id": "1", "tags": ["winfer-abc"]}})),
                (_, p) if p.ends_with("/2") => (200, json!({"server": {"id": 2, "labels": {}}, "instance": {"id": "2", "tags": ["winfer-other"]}})),
                (_, p) if p.ends_with("/3") => (404, json!({"error": {"message": "not found"}})),
                _ => (200, json!({
                    "servers": [{"id": 1, "name": "a", "labels": {"winfer": "abc"}, "status": "running", "public_net": {"ipv4": {"ip": "1.2.3.4"}}}, {"id": 2, "name": "shop", "labels": {}}],
                    "instances": [{"id": "1", "label": "a", "tags": ["winfer-abc"], "power_status": "running", "main_ip": "1.2.3.4"}, {"id": "2", "label": "shop", "tags": []}],
                })),
            });
            let api = Api::at(provider, base, "abc");
            let all = api.servers().unwrap();
            assert_eq!((all.len(), all[0].name.as_str(), all[0].ip.as_deref(), all[0].running), (1, "a", Some("1.2.3.4"), true));
            assert!(api.delete("2").unwrap_err().words.contains("leaves it alone"));
            assert_eq!(api.delete("3"), Ok(()));
            assert!(!asked.lock().unwrap().iter().any(|(a, _)| a.starts_with("DELETE")));
            assert_eq!(api.delete("1"), Ok(()));
            assert!(asked.lock().unwrap().last().unwrap().0.starts_with("DELETE"));
        }
    }

    #[test]
    fn instaboxs_machines_are_ours_by_their_label_and_say_whether_they_run() {
        let machine = |id: &str, name: &str, state: &str, tag: &str| json!({"id": id, "name": name, "state": state, "runtime": {"ready": true}, "spec": {"vcpus": 4, "memMiB": 8192}, "metadata": {"winfer": tag}});
        let all = json!({"machines": [machine("m_1", "a", "running", "abc"), machine("m_2", "b", "suspended", "abc"), machine("m_3", "c", "deleting", "abc"), machine("m_4", "d", "running", "other"), machine("-oProxyCommand=x", "e", "running", "abc")]});
        let (base, asked) = server(move |method, path| match (method, path) {
            ("GET", "machines/m_1") => (200, machine("m_1", "a", "running", "abc")),
            ("GET", "machines/m_4") => (200, machine("m_4", "d", "running", "other")),
            ("GET", _) => (200, all.clone()),
            _ => (202, json!({"id": "op_1"})),
        });
        let api = Api::at(Provider::Instabox, base, "abc");
        let found: Vec<_> = api.servers().unwrap().into_iter().map(|f| (f.name, f.ip, f.running, f.size)).collect();
        let one = |name: &str, ip: Option<&str>, running| (name.to_string(), ip.map(str::to_string), running, "4x8".to_string());
        assert_eq!(found, [one("a", Some("m_1"), true), one("b", Some("m_2"), false), one("e", None, true)]);
        assert!(api.delete("m_4").unwrap_err().words.contains("leaves it alone"));
        assert_eq!((api.delete("m_1"), api.wake("m_1")), (Ok(()), Ok(())));
        assert_eq!(asked.lock().unwrap().iter().filter(|(a, _)| !a.starts_with("GET")).map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["DELETE machines/m_1"]);
    }

    #[test]
    fn a_paused_machine_is_resumed_and_waited_for() {
        let looks = Arc::new(Mutex::new(vec!["running", "resuming", "suspended"]));
        let (base, asked) = server(move |method, _| match method {
            "GET" => (200, json!({"state": looks.lock().unwrap().pop().unwrap(), "runtime": {"ready": true}})),
            _ => (202, json!({})),
        });
        assert_eq!(Api::at(Provider::Instabox, base, "x").wake("m_1"), Ok(()));
        assert_eq!(asked.lock().unwrap().iter().filter(|(a, _)| a.starts_with("POST")).map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["POST machines/m_1/resume"]);
        let (base, _) = server(|method, _| if method == "GET" { (200, json!({"state": "suspended"})) } else { (409, json!({"error": {"code": "machine_cooldown", "message": "the machine is cooling down for 12 minutes"}})) });
        assert!(Api::at(Provider::Instabox, base, "x").wake("m_1").unwrap_err().words.contains("12 minutes"));
    }

    #[test]
    fn instaboxs_plan_says_what_there_is_and_whether_it_pauses() {
        let orgs = |tier: &str| json!({"orgs": [{"tier": tier, "allowedSpecs": [{"vcpus": 4, "memMiB": 8192, "persistentDiskGiB": 20}, {"vcpus": 2, "memMiB": 4096, "persistentDiskGiB": 20}]}]});
        let free = instabox_offers(&orgs("free"));
        assert_eq!((free.pauses, free.sizes[0].prices[0].monthly, free.price_text(&free.sizes[0].prices[0]).as_str()), (Pauses::Always, 0.0, "nothing"));
        let pro = instabox_offers(&orgs("pro"));
        assert_eq!((pro.pauses, pro.sizes[0].id.as_str(), pro.money(pro.sizes[0].prices[0].monthly, 2).as_str(), pro.money(pro.sizes[1].prices[0].monthly, 2).as_str()), (Pauses::Choice, "2x4", "$12.41", "$24.82"));
    }

    #[test]
    fn only_a_plan_with_a_choice_is_told_whether_to_pause() {
        let (base, asked) = server(|_, _| (202, json!({"machineId": "m_9"})));
        let api = Api::at(Provider::Instabox, base, "abc");
        for pause in [None, Some(true), Some(false)] {
            let made = api.create(&NewServer { name: "box", size: "4x8", place: "auto", user_data: "", ssh_key: "", firewall: "", image: None, pause }).unwrap();
            assert_eq!((made.ip.as_deref(), made.size.as_str()), (Some("m_9"), "4x8"));
        }
        let sent: Vec<_> = asked.lock().unwrap().iter().map(|(_, b)| b["autoSuspendAfterSeconds"].clone()).collect();
        assert_eq!(sent, [Value::Null, json!(1800), json!(0)]);
        assert_eq!(asked.lock().unwrap()[0].1["metadata"]["winfer"], "abc");
    }

    #[test]
    fn a_gate_is_taken_only_with_the_key_of_its_own_host() {
        let gate = |host: &'static str, token: &'static str| {
            let (base, _) = server(move |_, path| match path {
                p if p.ends_with("connections") => (201, json!({"host": "ssh.x", "hostTrust": {"publicKey": "ssh-ed25519 AAAA note"}})),
                _ => (201, json!({"host": host, "port": 2222, "token": token})),
            });
            Api::at(Provider::Instabox, base, "x").gate("m_1", "ssh-ed25519 KEY")
        };
        assert_eq!(gate("ssh.x", "ibssh_1"), Ok(Gate { host: "ssh.x".into(), port: 2222, login: "ibssh_1".into(), authority: "ssh-ed25519 AAAA".into() }));
        assert!(gate("evil.x", "ibssh_1").is_err() && gate("ssh.x", "a\n  ProxyCommand x").is_err());
    }

    #[test]
    fn a_plans_limit_is_not_called_too_many_requests() {
        let (base, _) = server(|_, _| (429, json!({"error": {"code": "quota_exceeded", "message": "your plan has 1 machine"}})));
        assert!(Api::at(Provider::Instabox, base, "x").check().unwrap_err().words.contains("1 machine"));
    }

    #[test]
    fn a_wrong_key_is_named_as_such() {
        let (base, _) = server(|_, _| (401, json!({"error": {"code": "unauthorized", "message": "the token is invalid"}})));
        assert!(Api::at(Provider::Hetzner, base, "x").check().unwrap_err().words.contains("doesn't take this API key"));
        let gone = Api::at(Provider::Vultr, "http://127.0.0.1:1".into(), "x").check().unwrap_err();
        assert_eq!(gone.status, 0);
    }

    #[test]
    fn vultrs_firewall_gets_the_rules_it_lacks() {
        let (base, asked) = server(|method, path| match (method, path) {
            ("GET", "firewalls?per_page=500") => (200, json!({"firewall_groups": [{"id": "f", "description": "winfer-abc"}]})),
            ("GET", _) => (200, json!({"firewall_rules": [{"ip_type": "v4", "port": "22"}]})),
            _ => (201, json!({})),
        });
        assert_eq!(Api::at(Provider::Vultr, base, "abc").firewall().unwrap(), "f");
        let posts: Vec<_> = asked.lock().unwrap().iter().filter(|(a, _)| a.starts_with("POST")).map(|(_, b)| b["ip_type"].clone()).collect();
        assert_eq!(posts, ["v6"]);
    }
}
