//! Servers for agents at a cloud provider (Settings → Integrations → Hetzner, Vultr, instabox, and the
//! `cloud_servers` tool): orders a Debian 13 server, puts WinferOS on it (winfer_os.rs) and pairs it
//! with this winfer; deletes it again.
//!
//! They cost money and are on the internet, so: whoever calls [`Cloud::create`] and [`Cloud::delete`]
//! has asked the user, the price that was shown is the most it may cost, there's a limit to how many
//! there are at each provider, and winfer only touches servers it made and those the user paired with it ([`Cloud::link`]). Logging in takes winfer's own SSH key,
//! and each server's host key is known before the first connection.

pub mod api;
pub mod identity;
pub mod setup;

use crate::reminders::write_json;
use crate::version::Channel;
use crate::winfer_os::{self, Installed, Machine, own_channel};
use identity::Identity;
use api::{Api, Found, Gate, Image, NewServer, Offers, Pauses, Provider};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use winfer_backend::env::no_window;
use winfer_connect::store::SecretStore;

/// How many servers there may be at a provider, unless the user says otherwise.
pub const USUAL_LIMIT: u32 = 3;
pub const MOST: u32 = 20;
/// Until a new server takes a login. Both take one to two minutes.
const LOGIN_WAIT: Duration = Duration::from_secs(6 * 60);
/// Puts WinferOS's image on a machine at instabox, which takes no images itself.
const INSTABOX: &str = include_str!("instabox.sh");

/// What winfer knows about a server beside what the provider says.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    provider: String,
    name: String,
    ip: Option<String>,
    /// The way there, for one without an address.
    gate: Option<Gate>,
    /// Two while it's getting another one.
    host_keys: Vec<String>,
    /// Its host key no longer is the one that went through the provider.
    own_key: bool,
    /// What it cost when it was ordered.
    price: String,
    /// Where it is, in words.
    place: String,
    /// Its size, in words.
    size: String,
    /// WinferOS is on it.
    ready: bool,
    peer: Option<String>,
    /// The channel its WinferOS comes from; empty: this winfer's.
    channel: String,
}

impl Known {
    fn channel(&self) -> Channel {
        Channel::parse(&self.channel).unwrap_or_else(own_channel)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    /// Marks what this winfer makes, so that another one with the same account leaves it alone.
    tag: String,
    connected: Vec<Provider>,
    /// How many there may be, by provider. `limit` was the one for all of them; it goes for those without
    /// their own.
    limits: BTreeMap<String, u32>,
    limit: Option<u32>,
    servers: Vec<Known>,
    /// Paired machines that are servers in the user's accounts, but not made by this winfer.
    linked: Vec<Linked>,
}

/// See [`Cloud::link`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Linked {
    provider: Provider,
    id: String,
    peer: String,
    /// As it's called here, whatever becomes of its name there: no other server here has it, as they're
    /// woken, updated and deleted by name.
    name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub provider: Provider,
    pub id: String,
    pub name: String,
    pub ip: Option<String>,
    pub running: bool,
    pub size: String,
    pub place: String,
    pub price: String,
    /// WinferOS is on it; else its setup didn't finish.
    pub ready: bool,
    /// The channel its WinferOS comes from.
    pub channel: Channel,
    /// The paired machine it is, if this winfer didn't make it: it's updated through Winfer Connect, as only its maker can log in there.
    pub linked: Option<String>,
}

/// A channel's newest WinferOS.
#[derive(Clone, Debug, PartialEq)]
pub struct System {
    pub channel: Channel,
    /// "2.1-5"; None if that couldn't be found out.
    pub version: Option<String>,
    /// It has no disk image, which the provider's servers start from.
    pub no_image: bool,
}

/// The one a server gets if nobody chooses: this winfer's channel, where it can be had.
pub fn usual_system(all: &[System]) -> Option<&System> {
    all.iter().find(|s| s.channel == own_channel() && !s.no_image).or_else(|| all.iter().find(|s| !s.no_image))
}

/// What's asked for; the rest is up to winfer.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wish<'a> {
    pub size: Option<&'a str>,
    pub place: Option<&'a str>,
    /// When it's idle, where that can be chosen.
    pub pause: bool,
    pub channel: Option<Channel>,
}

/// What the user said yes to.
#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub provider: Provider,
    pub name: String,
    pub size: String,
    pub place: String,
    /// The most it may cost a month: the price they saw.
    pub monthly: f64,
    /// It pauses when idle.
    pub pause: bool,
    /// Where its WinferOS comes from.
    pub channel: Channel,
}

/// An order in the user's words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// "Frankfurt"
    pub place: String,
    /// "4 cores · 8 GB · 160 GB disk"
    pub size: String,
    /// "$40.00", a month.
    pub price: String,
    /// Whether the tax is in it.
    pub taxed: bool,
    /// The WinferOS it gets, "2.1-5"; None if that couldn't be found out.
    pub os: Option<String>,
    /// It pauses when idle.
    pub pauses: bool,
}

/// What's done while the provider fetches the image: nothing is ordered yet.
pub const FETCHING: &str = "Vultr is fetching WinferOS's image";
/// Between two looks at how far that is, and how long it may take.
const IMAGE_LOOK: Duration = Duration::from_secs(10);
const IMAGE_WAIT: Duration = Duration::from_secs(45 * 60);

pub struct Cloud {
    dir: PathBuf,
    store: SecretStore,
    config: Mutex<Config>,
    /// Names of the servers being made, set up or deleted: any number at once, each by one only.
    working: Mutex<Vec<String>>,
    /// One order at a time, so that two can't both take the last place or the same name, and
    /// tidying up doesn't take the key and firewall from an order that's about to use them.
    ordering: Mutex<()>,
    /// Held while SSH's settings are written.
    files: Mutex<()>,
    /// Held while it's decided whether an image has to be fetched, so that nobody has it fetched twice.
    images: Mutex<()>,
    #[cfg(test)]
    base: Option<String>,
}

static CLOUD: OnceLock<Cloud> = OnceLock::new();

struct Working<'a>(&'a Cloud, String);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.0.working.lock().retain(|n| *n != self.1);
    }
}

pub fn get() -> &'static Cloud {
    CLOUD.get_or_init(|| Cloud::open(crate::backend::data_dir().join("cloud"), SecretStore::keychain(&format!("{}.cloud", crate::backend::identifier()))))
}

impl Cloud {
    fn open(dir: PathBuf, store: SecretStore) -> Self {
        let config = std::fs::read(dir.join("servers.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self {
            dir,
            store,
            config: Mutex::new(config),
            working: Mutex::default(),
            ordering: Mutex::default(),
            files: Mutex::default(),
            images: Mutex::default(),
            #[cfg(test)]
            base: None,
        }
    }

    fn save<T>(&self, change: impl FnOnce(&mut Config) -> T) -> Result<T, String> {
        let mut config = self.config.lock();
        let out = change(&mut config);
        if config.tag.is_empty() {
            config.tag = format!("{:08x}", rand::random::<u32>());
        }
        private_dir(&self.dir).and_then(|()| write_json(&self.dir.join("servers.json"), &*config)).map_err(|e| format!("Couldn't save the servers' list: {e}"))?;
        Ok(out)
    }

    pub fn connected(&self, p: Provider) -> bool {
        self.config.lock().connected.contains(&p)
    }

    pub fn limit(&self, p: Provider) -> u32 {
        let c = self.config.lock();
        c.limits.get(p.id()).copied().or(c.limit).unwrap_or(USUAL_LIMIT)
    }

    pub fn set_limit(&self, p: Provider, n: u32) -> Result<(), String> {
        self.save(|c| {
            c.limits.insert(p.id().into(), n.clamp(1, MOST));
        })
    }

    fn api_with(&self, p: Provider, key: String) -> Api {
        #[cfg(test)]
        if let Some(base) = &self.base {
            return Api::at(p, base.clone(), &self.config.lock().tag);
        }
        Api::new(p, key, self.config.lock().tag.clone())
    }

    fn api(&self, p: Provider) -> Result<Api, String> {
        if !self.connected(p) {
            return Err(format!("{0} isn't connected: Settings → Integrations → {0}.", p.name()));
        }
        let key = self.store.try_get(p.id()).map_err(|e| format!("winfer couldn't read {}'s API key from the keychain ({}). Try again, and allow it when you're asked.", p.name(), e.trim_end_matches('.')))?
            .ok_or(format!("{}'s API key is missing from the keychain. Connect it again.", p.name()))?;
        Ok(self.api_with(p, key))
    }

    /// Tries the key and keeps it in the keychain. Blocks.
    pub fn connect(&self, p: Provider, key: &str) -> Result<(), String> {
        if cfg!(windows) {
            return Err("winfer can't set servers up from Windows yet.".into());
        }
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("That doesn't look like an API key.".into());
        }
        // Gives this winfer its mark.
        self.save(|_| ())?;
        self.api_with(p, key.to_string()).check()?;
        self.store.set(p.id(), key)?;
        self.save(|c| {
            if !c.connected.contains(&p) {
                c.connected.push(p);
            }
        })
    }

    /// Forgets the key. Refused while there are servers, which would go on costing money unseen. Blocks.
    pub fn disconnect(&self, p: Provider) -> Result<(), String> {
        match self.servers(p) {
            Ok(s) if s.iter().any(|s| s.linked.is_none()) => return Err(format!("Delete your servers at {} first: they'd go on costing money without winfer showing them.", p.name())),
            // The key may be gone or revoked, which is no reason to keep it.
            _ => {}
        }
        if let Ok(api) = self.api(p) {
            for image in api.images().unwrap_or_default() {
                let _ = api.delete_image(&image);
            }
        }
        let _ = self.store.delete(p.id());
        self.save(|c| {
            c.connected.retain(|x| *x != p);
            c.linked.retain(|l| l.provider != p);
        })
    }

    /// Sizes, places and prices. Blocks.
    pub fn offers(&self, p: Provider) -> Result<Offers, String> {
        Ok(self.api(p)?.offers()?)
    }

    /// Whether winfer ordered one of that name there and hasn't deleted it, as far as it wrote down.
    pub fn knows(&self, provider: &str, name: &str) -> bool {
        let config = self.config.lock();
        config.servers.iter().any(|k| k.provider == provider && k.name == name) || config.linked.iter().any(|l| l.provider.id() == provider && l.name == name)
    }

    /// The paired machine that a linked server of that name is; None if this winfer made it.
    pub fn linked_peer(&self, name: &str) -> Option<String> {
        self.config.lock().linked.iter().find(|l| l.name == name).map(|l| l.peer.clone())
    }

    pub fn is_linked(&self, peer: &str) -> bool {
        self.config.lock().linked.iter().any(|l| l.peer == peer)
    }

    /// The channel a paired machine's WinferOS was ordered from, if it's a server from here: it stays there.
    pub fn os_channel(&self, peer: &str) -> Option<Channel> {
        self.config.lock().servers.iter().find(|k| k.peer.as_deref() == Some(peer)).and_then(|k| Channel::parse(&k.channel))
    }

    fn channel_of(&self, p: Provider, name: &str) -> Channel {
        self.config.lock().servers.iter().find(|k| k.provider == p.id() && k.name == name).map_or_else(own_channel, Known::channel)
    }

    /// Puts a paired machine on its provider's page, if that's connected and the machine is a server in the
    /// account. Its name there if that's news. Blocks.
    pub fn link(&self, peer: &str, who: &Identity) -> Result<Option<String>, String> {
        let p = who.provider;
        if !self.connected(p) {
            return Ok(None);
        }
        let found = self.api(p)?.whose(who)?;
        let paired = |peer: &str| crate::connect::get().is_none_or(|c| c.peers().iter().any(|m| m.peer_id == peer));
        // Unpaired or disconnected while it was looked up.
        if !paired(peer) || !self.connected(p) {
            return Ok(None);
        }
        let Some((found, ours)) = found else {
            self.unlink(|l| l.peer == peer)?;
            return Ok(None);
        };
        if ours {
            self.unlink(|l| l.peer == peer)?;
            // One of ours that was paired by hand, or once more.
            let lacks = |k: &Known| k.provider == p.id() && k.name == found.name && k.peer.as_deref().is_none_or(|old| old != peer && !paired(old));
            if self.config.lock().servers.iter().any(lacks) {
                self.on(p, &found.name, |k| k.peer = Some(peer.into()))?;
            }
            return Ok(None);
        }
        if self.config.lock().linked.iter().any(|l| l.provider == p && l.id == found.id && l.peer == peer) {
            return Ok(None);
        }
        // Not while an order takes a name.
        let _ordering = self.ordering.lock();
        self.save(|c| {
            c.linked.retain(|l| l.peer != peer && !(l.provider == p && l.id == found.id));
            // Another winfer may have used the same one.
            let taken = c.servers.iter().map(|k| &k.name).chain(c.linked.iter().map(|l| &l.name)).any(|n| n.eq_ignore_ascii_case(&found.name));
            let name = if taken || found.name.is_empty() { format!("{} ({})", found.name, found.id).trim().to_string() } else { found.name };
            c.linked.push(Linked { provider: p, id: found.id, peer: peer.into(), name: name.clone() });
            Some(name)
        })
    }

    fn unlink(&self, which: impl Fn(&Linked) -> bool) -> Result<(), String> {
        if !self.config.lock().linked.iter().any(&which) {
            return Ok(());
        }
        self.save(|c| c.linked.retain(|l| !which(l)))
    }

    /// Machines that are no longer paired leave the providers' pages.
    pub fn retain_peers(&self, paired: &[String]) {
        let _ = self.unlink(|l| !paired.contains(&l.peer));
    }

    /// The servers this winfer made there, then the linked ones. Blocks.
    pub fn servers(&self, p: Provider) -> Result<Vec<Server>, String> {
        let api = self.api(p)?;
        let mut all = self.made(p, api.servers()?);
        let linked: Vec<Linked> = self.config.lock().linked.iter().filter(|l| l.provider == p).cloned().collect();
        for l in linked {
            let Some(f) = api.server(&l.id)? else {
                self.unlink(|x| *x == l)?;
                continue;
            };
            all.push(Server { provider: p, id: f.id, name: l.name, ip: f.ip, running: f.running, size: f.size, place: f.place, price: String::new(), ready: true, channel: own_channel(), linked: Some(l.peer) });
        }
        Ok(all)
    }

    fn made(&self, p: Provider, found: Vec<Found>) -> Vec<Server> {
        let config = self.config.lock();
        found.into_iter().map(|f| {
            let known = config.servers.iter().find(|k| k.provider == p.id() && k.name == f.name).cloned().unwrap_or_default();
            let channel = known.channel();
            Server { provider: p, id: f.id, name: f.name, ip: f.ip, running: f.running, size: if known.size.is_empty() { f.size } else { known.size.clone() }, place: if known.place.is_empty() { f.place } else { known.place }, channel, price: known.price, ready: known.ready, linked: None }
        }).collect()
    }

    /// All of them. Fails if a provider doesn't answer: nobody may take that for “none”.
    pub fn all_servers(&self) -> Result<Vec<Server>, String> {
        let mut all = Vec::new();
        for p in Provider::ALL.into_iter().filter(|p| self.connected(*p)) {
            all.extend(self.servers(p)?);
        }
        Ok(all)
    }

    fn work_on(&self, name: &str) -> Result<Working<'_>, String> {
        let mut working = self.working.lock();
        if working.iter().any(|n| n == name) {
            return Err(format!("{name} is being set up or deleted right now."));
        }
        working.push(name.to_string());
        Ok(Working(self, name.to_string()))
    }

    /// The order as it would go out, with its price: for the question to the user, and checked again
    /// before it's placed. Blocks.
    pub fn quote(&self, p: Provider, name: &str, size: Option<&str>, place: Option<&str>) -> Result<(Order, String), String> {
        self.quote_facts(p, name, Wish { size, place, ..Wish::default() }).map(|(order, about, _)| (order, about))
    }

    /// The same, with what a card shows of it.
    pub fn quote_facts(&self, p: Provider, name: &str, wish: Wish) -> Result<(Order, String, Facts), String> {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err("Give the server a name.".into());
        }
        Machine { name: Some(name.clone()), host: Some("root@server".into()), ..Machine::default() }.checked()?;
        if name.ends_with('-') {
            return Err("A server's name can't end with a dash.".into());
        }
        // Meanwhile, as it's asked elsewhere.
        let systems = std::thread::spawn(self.systems(p));
        let servers = self.all_servers()?;
        let (limit, there) = (self.limit(p), servers.iter().filter(|s| s.provider == p && s.linked.is_none()).count());
        if there >= limit as usize {
            return Err(format!("Servers at {0}: {there} already, and {limit} allowed. Delete one, or allow more in Settings → Integrations → {0}.", p.name()));
        }
        if servers.iter().any(|s| s.name == name) || crate::connect::get().is_some_and(|c| c.peers().iter().any(|m| m.name.eq_ignore_ascii_case(&name))) {
            return Err(format!("There's a machine named {name} already."));
        }
        let offers = self.offers(p)?;
        let size = match wish.size {
            Some(s) => s.to_string(),
            None => offers.usual().ok_or(format!("{} has no server for that right now.", p.name()))?.0.id.clone(),
        };
        let place = match wish.place {
            Some(l) => l.to_string(),
            None => {
                let s = offers.sizes.iter().find(|s| s.id == size).ok_or(format!("There's no size “{size}”."))?;
                s.prices.iter().min_by(|a, b| a.monthly.total_cmp(&b.monthly)).map(|p| p.place.clone()).unwrap_or_default()
            }
        };
        let (s, l, price) = offers.find(&size, &place)?;
        let text = offers.price_text(price);
        let systems = systems.join().map_err(|_| "winfer couldn't look WinferOS up.")?;
        let os = match wish.channel {
            Some(c) => systems.iter().find(|s| s.channel == c),
            None => usual_system(&systems),
        };
        let os = os.ok_or("There's no WinferOS to be had right now.")?.clone();
        if os.no_image {
            return Err(format!("WinferOS {} ({}) has no disk image, which servers at {} start from. Choose the other channel.", os.version.unwrap_or_default(), os.channel.id(), p.name()));
        }
        let channel = os.channel;
        let first = p == Provider::Vultr && self.api(p)?.images().is_ok_and(|all| !all.iter().any(|i| i.ready && Channel::of_version(&i.version) == channel));
        let wait = if first { " Before the order, Vultr has to fetch WinferOS's image, once for all servers of that channel: that usually takes a minute or two and costs next to nothing." } else { "" };
        let pause = match offers.pauses {
            Pauses::Never => false,
            Pauses::Choice => wish.pause,
            Pauses::Always => true,
        };
        let idle = if pause { " It pauses after 30 idle minutes, and is offline then until somebody wakes it." } else { "" };
        let about = match p {
            Provider::Instabox if price.monthly == 0.0 => format!("{name} at instabox ({}): {}. It's free on your plan, which pauses it after 30 idle minutes and after 2 to 8 hours of running; then it's offline until somebody wakes it.", s.id, s.label()),
            Provider::Instabox => format!("{name} at instabox ({}): {}. It costs {text} while it runs, out of your plan's credits first.{idle}", s.id, s.label()),
            _ => format!("{} at {} in {} ({}): {}. It costs {text}, from the order until it's deleted.{wait}", name, p.name(), l.label, s.id, s.label()),
        };
        // Nobody can choose or tell where instabox puts it.
        let shown = if p == Provider::Instabox { String::new() } else { l.label.clone() };
        let facts = Facts { place: shown, size: s.label(), price: offers.money(price.monthly, 2), taxed: offers.taxed, os: os.version, pauses: pause };
        let about = format!("{about} It gets WinferOS{} from the {} channel.", facts.os.as_ref().map(|v| format!(" {v}")).unwrap_or_default(), if channel == Channel::Stable { "Stable" } else { "Nebula" });
        Ok((Order { provider: p, name, size: s.id.clone(), place: l.id.clone(), monthly: price.monthly, pause, channel }, about, facts))
    }

    /// Orders the server, puts WinferOS on it and pairs it. Blocks for two to four minutes; others
    /// can be made meanwhile.
    pub fn create(&self, order: &Order, step: &mut dyn FnMut(&str)) -> Result<Installed, String> {
        let _working = self.work_on(&order.name)?;
        let image = self.image(order.provider, order.channel, step)?;
        self.place(order, image.as_ref(), step)?;
        // For the next server; this one gets the newest WinferOS from the installer.
        let _ = self.fetch_newest(order.provider, order.channel);
        self.set_up_now(order.provider, &order.name, step).map_err(|e| {
            format!("{e} The server {} is there{}: set it up again or delete it in Settings → Integrations → {}.", order.name, if order.monthly == 0.0 { "" } else { " and costs money" }, order.provider.name())
        })
    }

    /// The channel's newest WinferOS. Blocks.
    pub fn newest_os(&self, channel: Channel) -> Option<String> {
        crate::os_update::newest(channel).ok()
    }

    /// Looks up each channel's newest WinferOS, which every setup ends with, whichever image the server
    /// starts from. Blocks when called.
    pub fn systems(&self, p: Provider) -> impl FnOnce() -> [System; 2] + Send + 'static {
        #[cfg(test)]
        let test = self.base.is_some();
        #[cfg(not(test))]
        let test = false;
        let look = move |channel| {
            let version = match channel {
                Channel::Stable if test => Some("2.0".to_string()),
                Channel::Nebula if test => Some("2.1-5".to_string()),
                _ => crate::os_update::newest(channel).ok(),
            };
            let missing = |v: &str| if test { v == "2.0" } else { matches!(find_image(v), Err(ureq::Error::StatusCode(404))) };
            System { channel, no_image: p != Provider::Hetzner && version.as_deref().is_some_and(missing), version }
        };
        move || {
            let nebula = std::thread::spawn(move || look(Channel::Nebula));
            [look(Channel::Stable), nebula.join().unwrap_or(System { channel: Channel::Nebula, version: None, no_image: false })]
        }
    }

    /// The channel's newest WinferOS and where its image is: the address GitHub leads to
    /// (good for less than an hour), as Vultr doesn't follow it there.
    fn release(&self, channel: Channel) -> Result<(String, String), String> {
        #[cfg(test)]
        if self.base.is_some() {
            return Ok(("2.1-5".into(), "https://github.com/image.raw".into()));
        }
        let version = crate::os_update::newest(channel)?;
        match find_image(&version) {
            Ok(url) => Ok((version, url)),
            Err(ureq::Error::StatusCode(404)) => Err(format!("WinferOS {version} has no disk image.")),
            Err(e) => Err(format!("Couldn't look for WinferOS's image: {e}")),
        }
    }

    /// Has the provider fetch the channel's newest image if it isn't there or on its way, and takes out
    /// older ones that nobody needs anymore. Doesn't wait for it. What's there then of that channel.
    pub fn fetch_newest(&self, p: Provider, channel: Channel) -> Result<Vec<Image>, String> {
        if p != Provider::Vultr {
            return Ok(Vec::new());
        }
        let _deciding = self.images.lock();
        let api = self.api(p)?;
        let mut all = images_of(&api, channel)?;
        let (version, url) = match self.release(channel) {
            Ok(r) => r,
            // The ones there are do, too.
            Err(_) if !all.is_empty() => return Ok(all),
            Err(e) => return Err(e),
        };
        match all.iter().find(|i| i.version == version) {
            None => all.push(api.fetch_image(&version, &url)?),
            // (An order under way may be about to use an older one.)
            Some(newest) if newest.ready && self.working.lock().len() < 2 => {
                let (keep, old): (Vec<Image>, Vec<Image>) = all.into_iter().partition(|i| i.version == version);
                for image in &old {
                    let _ = api.delete_image(image);
                }
                all = keep;
            }
            Some(_) => {}
        }
        Ok(all)
    }

    /// The image to start a server from: the newest that's ready, or else the one being fetched, once it
    /// is. None where the provider's Debian does.
    fn image(&self, p: Provider, channel: Channel, step: &mut dyn FnMut(&str)) -> Result<Option<Image>, String> {
        if p != Provider::Vultr {
            return Ok(None);
        }
        let newest = |all: &[Image]| all.iter().filter(|i| i.ready).max_by(|a, b| crate::version::compare_versions(&a.version, &b.version)).cloned();
        step("Looking for WinferOS's image");
        let api = self.api(p)?;
        if let Some(image) = newest(&images_of(&api, channel)?) {
            return Ok(Some(image));
        }
        self.fetch_newest(p, channel)?;
        step(FETCHING);
        let deadline = Instant::now() + IMAGE_WAIT;
        while Instant::now() < deadline {
            #[cfg(test)]
            let pause = if self.base.is_some() { Duration::ZERO } else { IMAGE_LOOK };
            #[cfg(not(test))]
            let pause = IMAGE_LOOK;
            std::thread::sleep(pause);
            match images_of(&api, channel) {
                Ok(all) if all.is_empty() => return Err("Vultr couldn't fetch WinferOS's image, so nothing was ordered. Try again.".into()),
                Ok(all) => {
                    if let Some(image) = newest(&all) {
                        return Ok(Some(image));
                    }
                }
                Err(f) if matches!(f.status, 401 | 403) => return Err(f.words),
                // One failed question isn't the end of it.
                Err(_) => {}
            }
        }
        // Stuck: the next try starts over.
        for image in images_of(&api, channel).unwrap_or_default().iter().filter(|i| !i.ready) {
            let _ = api.delete_image(image);
        }
        Err("Vultr didn't get done fetching WinferOS's image, so nothing was ordered. Try again.".into())
    }

    /// Which image is there, for the provider's page; None where there's none to have. Blocks.
    pub fn image_state(&self, p: Provider) -> Option<String> {
        if p != Provider::Vultr {
            return None;
        }
        let all = self.api(p).ok()?.images().ok()?;
        let say = |i: &Image| if i.ready { format!("WinferOS {} is there.", i.version) } else { format!("Vultr is fetching WinferOS {}, which usually takes a minute or two.", i.version) };
        Some(if all.is_empty() { "Fetched with the first order, which usually takes a minute or two.".into() } else { all.iter().map(say).collect::<Vec<_>>().join(" ") })
    }

    /// Orders it if everything still is as the user was told.
    fn place(&self, order: &Order, image: Option<&Image>, step: &mut dyn FnMut(&str)) -> Result<Found, String> {
        step("Checking the price");
        let _ordering = self.ordering.lock();
        let (mut now, _) = self.quote(order.provider, &order.name, Some(&order.size), Some(&order.place))?;
        // A plan may have it so.
        now.pause |= order.pause;
        now.channel = order.channel;
        if now.monthly > order.monthly + 0.005 {
            return Err("It costs more now than you were shown, so nothing was ordered. Try again.".into());
        }
        self.order(&now, image, step)
    }

    /// Up to where the provider has taken the order.
    fn order(&self, o: &Order, image: Option<&Image>, step: &mut dyn FnMut(&str)) -> Result<Found, String> {
        let api = self.api(o.provider)?;
        let gated = o.provider == Provider::Instabox;
        if !gated {
            step("Preparing its SSH key and firewall");
        }
        let public = self.key()?;
        let (ssh_key, firewall) = (api.ssh_key(&public)?, api.firewall()?);
        let (host_private, host_public) = self.host_key()?;
        // Written down first: whatever happens from here on, a server that's there can be reached.
        let offers = api.offers();
        let (price, place, size) = offers.as_ref().ok().and_then(|f| f.find(&o.size, &o.place).ok().map(|(s, l, p)| (if p.monthly == 0.0 { "free".into() } else { f.price_text(p) }, l.label.clone(), s.label()))).unwrap_or_default();
        self.save(|c| {
            c.servers.retain(|k| !(k.provider == o.provider.id() && k.name == o.name));
            c.servers.push(Known { provider: o.provider.id().into(), name: o.name.clone(), host_keys: if gated { Vec::new() } else { vec![host_public.clone()] }, price, place, size, channel: o.channel.id().into(), ..Known::default() });
        })?;
        step("Ordering the server");
        let data = user_data(&host_private, &host_public);
        let new = NewServer { name: &o.name, size: &o.size, place: &o.place, user_data: &data, ssh_key: &ssh_key, firewall: &firewall, image: image.map(|i| i.id.as_str()), pause: offers.is_ok_and(|f| f.pauses == Pauses::Choice).then_some(o.pause) };
        match api.create(&new) {
            Ok(found) => Ok(found),
            // No answer isn't a no.
            Err(f) if f.status == 0 || f.status >= 500 => {
                std::thread::sleep(Duration::from_secs(if cfg!(test) { 0 } else { 5 }));
                match api.servers() {
                    Ok(all) => match all.into_iter().find(|s| s.name == o.name) {
                        Some(found) => Ok(found),
                        None => {
                            self.forget(o.provider, &o.name)?;
                            Err(f.words)
                        }
                    },
                    Err(_) => Err(format!("{} It may have been ordered all the same: look at {}'s website.", f.words, o.provider.name())),
                }
            }
            Err(f) => {
                self.forget(o.provider, &o.name)?;
                Err(f.words)
            }
        }
    }

    /// Puts WinferOS on a server whose setup didn't finish, or a newer one on any. Blocks.
    pub fn set_up(&self, p: Provider, name: &str, step: &mut dyn FnMut(&str)) -> Result<Installed, String> {
        let _working = self.work_on(name)?;
        self.set_up_now(p, name, step)
    }

    fn set_up_now(&self, p: Provider, name: &str, step: &mut dyn FnMut(&str)) -> Result<Installed, String> {
        step("Waiting for the server to start");
        let api = self.api(p)?;
        let deadline = Instant::now() + LOGIN_WAIT;
        let ip = loop {
            // One failed question isn't the end of it.
            match api.servers() {
                Ok(all) => match all.into_iter().find(|s| s.name == name) {
                    Some(Found { ip: Some(ip), .. }) => break ip,
                    Some(_) => {}
                    None if Instant::now() + LOGIN_WAIT > deadline + Duration::from_secs(20) => return Err(format!("{} has no server named {name}.", p.name())),
                    None => {}
                },
                Err(f) if matches!(f.status, 401 | 403) => return Err(f.words),
                Err(_) => {}
            }
            if Instant::now() > deadline {
                return Err("The server got no address.".into());
            }
            std::thread::sleep(Duration::from_secs(3));
        };
        self.on(p, name, |k| k.ip = Some(ip.clone()))?;
        let gated = p == Provider::Instabox;
        if gated {
            self.through_gate(&api, name, &ip, step)?;
        }
        self.write_ssh()?;
        let mut last;
        while !gated {
            // Its own first setup has to be over: it writes SSH's keys and uses apt.
            match self.ssh(&ip, "cloud-init status --wait >/dev/null 2>&1; true") {
                Ok(_) => break,
                Err(e) => last = e,
            }
            if Instant::now() > deadline {
                return Err(format!("The server doesn't take a login: {last}"));
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        if !gated && self.on(p, name, |k| !k.own_key)? {
            self.own_host_key(p, name, &ip)?;
        }
        let machine = Machine { name: Some(name.into()), host: Some(if gated { ip.clone() } else { format!("root@{ip}") }), ..Machine::default() }.checked()?;
        let mut tries = 1;
        let mut done = loop {
            match winfer_os::install_with(&machine, Some(&self.dir.join("bin")), Some(self.channel_of(p, name)), step) {
                Ok(done) => break done,
                // New servers drop connections now and then; the installer picks up where it was.
                Err(e) if tries < 4 && dropped(&e) => step("It didn't answer, trying again"),
                Err(e) => return Err(e),
            }
            tries += 1;
            std::thread::sleep(Duration::from_secs(5));
        };
        done.ssh = self.ssh_command(&ip);
        let peer = crate::connect::get().and_then(|c| c.peers().into_iter().find(|m| m.name == done.name)).map(|m| m.peer_id);
        self.on(p, name, |k| {
            k.ready = true;
            k.peer = peer.or(k.peer.take());
        })?;
        Ok(done)
    }

    /// At instabox: gets a way in, and puts WinferOS's image on the machine if it isn't there.
    fn through_gate(&self, api: &Api, name: &str, id: &str, step: &mut dyn FnMut(&str)) -> Result<(), String> {
        api.wake(id)?;
        let public = self.key()?;
        let gate = api.gate(id, &public)?;
        self.on(api.provider, name, |k| k.gate = Some(gate))?;
        self.write_ssh()?;
        const THERE: &str = "grep -qx IMAGE_ID=winfer-os /etc/os-release && echo there || echo not";
        if self.ssh_sure(id, THERE)?.trim() == "there" {
            return Ok(());
        }
        step("Putting WinferOS on it");
        let (version, url) = self.release(self.channel_of(api.provider, name))?;
        // Comes from outside and goes into a command line there.
        let fine = |s: &str, more: &[u8]| s.bytes().all(|b| b.is_ascii_alphanumeric() || more.contains(&b));
        if !fine(&version, b".-") {
            return Err("WinferOS's version makes no sense.".into());
        }
        let args = [version.as_str(), &url, public.trim()].map(|a| quoted(Path::new(a))).join(" ");
        self.ssh_with(id, &format!("bash -s -- {args}"), Some(INSTABOX))?;
        // It restarts, which takes up to a minute.
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            std::thread::sleep(Duration::from_secs(2));
            match self.ssh(id, THERE) {
                Ok(s) if s.trim() == "there" => return Ok(()),
                _ if Instant::now() < deadline => {}
                Ok(_) => return Err("The server still has the system it came with.".into()),
                Err(e) => return Err(format!("The server didn't come back with WinferOS: {e}")),
            }
        }
    }

    /// Wakes a server that has paused. Blocks until it's running.
    pub fn wake(&self, p: Provider, name: &str) -> Result<(), String> {
        if p != Provider::Instabox {
            return Err(format!("Servers at {} don't pause.", p.name()));
        }
        let api = self.api(p)?;
        let linked = self.config.lock().linked.iter().find(|l| l.provider == p && l.name == name).cloned();
        if let Some(l) = linked {
            return Ok(api.wake(&l.id)?);
        }
        let server = api.servers()?.into_iter().find(|s| s.name == name).ok_or(format!("There's no server named {name} at {}.", p.name()))?;
        Ok(api.wake(&server.id)?)
    }

    /// For the user's own terminal.
    pub fn ssh_command(&self, ip: &str) -> String {
        // Who logs in at a gate is in SSH's settings.
        let user = if self.gated(ip) { "" } else { "agent@" };
        format!("ssh -F {} {user}{ip}", quoted(&self.dir.join("ssh_config")))
    }

    fn gated(&self, ip: &str) -> bool {
        self.config.lock().servers.iter().any(|k| k.ip.as_deref() == Some(ip) && k.gate.is_some())
    }

    /// Its first host key came through the provider's API, and any program on the server can ask for it
    /// there. So it makes one that nobody else has seen.
    fn own_host_key(&self, p: Provider, name: &str, ip: &str) -> Result<(), String> {
        let new = self.ssh_sure(ip, "umask 077; rm -f /root/.winfer-host-key*; ssh-keygen -q -t ed25519 -N '' -C '' -f /root/.winfer-host-key && cat /root/.winfer-host-key.pub")?;
        let new = new.lines().find(|l| l.starts_with("ssh-ed25519 ")).ok_or("The server made no host key.")?.trim().to_string();
        // Both count until it's changed over.
        self.on(p, name, |k| k.host_keys.push(new.clone()))?;
        self.write_ssh()?;
        // Right also when it runs twice, or stops halfway and runs again.
        self.ssh_sure(ip, "set -e; new=/root/.winfer-host-key; key=/etc/ssh/ssh_host_ed25519_key; if [ -f $new ]; then ssh-keygen -y -f $new > $key.pub; mv -f $new $key; fi; rm -f $new.pub /etc/ssh/ssh_host_rsa_key* /etc/ssh/ssh_host_ecdsa_key*; systemctl try-reload-or-restart ssh")?;
        self.on(p, name, |k| {
            k.host_keys = vec![new];
            k.own_key = true;
        })?;
        self.write_ssh()?;
        self.ssh_sure(ip, "true").map(|_| ()).map_err(|e| format!("The server didn't come back with its own host key: {e}"))
    }

    /// Deletes a server with everything on it, and unpairs it. Blocks.
    pub fn delete(&self, p: Provider, name: &str) -> Result<(), String> {
        let _working = self.work_on(name)?;
        let api = self.api(p)?;
        let linked = self.config.lock().linked.iter().find(|l| l.provider == p && l.name == name).cloned();
        if let Some(l) = linked {
            // Its key and firewall are its maker's.
            api.delete_linked(&l.id)?;
            if let Some(connect) = crate::connect::get() {
                connect.revoke(&l.peer);
            }
            return self.unlink(|x| x.provider == p && x.id == l.id);
        }
        let server = api.servers()?.into_iter().find(|s| s.name == name).ok_or(format!("There's no server named {name} at {} that winfer made.", p.name()))?;
        api.delete(&server.id)?;
        let peer = self.config.lock().servers.iter().find(|k| k.provider == p.id() && k.name == name).and_then(|k| k.peer.clone());
        if let (Some(peer), Some(connect)) = (peer, crate::connect::get()) {
            connect.revoke(&peer);
        }
        self.forget(p, name)?;
        self.write_ssh()?;
        // The last one takes key and firewall with it, which providers keep for as long as it's going.
        let wait = Duration::from_secs(if cfg!(test) { 0 } else { 4 });
        for _ in 0..8 {
            {
                let _ordering = self.ordering.lock();
                if !matches!(api.servers(), Ok(s) if s.iter().all(|s| s.name == name)) || matches!(api.tidy(), Ok(true)) {
                    break;
                }
            }
            std::thread::sleep(wait);
        }
        Ok(())
    }

    fn on<T>(&self, p: Provider, name: &str, change: impl FnOnce(&mut Known) -> T) -> Result<T, String> {
        self.save(|c| c.servers.iter_mut().find(|k| k.provider == p.id() && k.name == name).map(change))?
            .ok_or(format!("winfer lost its notes about {name}, so it can't log in there. Delete it and make a new one."))
    }

    fn forget(&self, p: Provider, name: &str) -> Result<(), String> {
        self.save(|c| c.servers.retain(|k| !(k.provider == p.id() && k.name == name)))
    }

    /// The public half of the key winfer logs in with, made on first use.
    fn key(&self) -> Result<String, String> {
        let path = self.dir.join("key");
        if !path.exists() {
            keygen(&path, "winfer")?;
        }
        std::fs::read_to_string(path.with_extension("pub")).map_err(|e| format!("Couldn't read winfer's SSH key: {e}"))
    }

    /// A new server's host key: the private and the public half.
    fn host_key(&self) -> Result<(String, String), String> {
        let path = self.dir.join(format!("host-{:016x}", rand::random::<u64>()));
        let public = path.with_extension("pub");
        let made = keygen(&path, "").and_then(|()| {
            let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("Couldn't read the server's host key: {e}"));
            Ok((read(&path)?, read(&public)?.trim().to_string()))
        });
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&public);
        made
    }

    /// SSH's settings for our servers, and an `ssh` that uses them: the user's own stay untouched.
    fn write_ssh(&self) -> Result<(), String> {
        let _files = self.files.lock();
        let bin = self.dir.join("bin");
        private_dir(&bin).map_err(|e| format!("Couldn't write SSH's settings: {e}"))?;
        let mut known: String = self.config.lock().servers.iter().filter_map(|k| Some((k.ip.as_ref()?, &k.host_keys))).flat_map(|(ip, keys)| {
            keys.iter().map(move |k| format!("{ip} {}\n", k.split_whitespace().take(2).collect::<Vec<_>>().join(" ")))
        }).collect();
        let mut gates = String::new();
        for (ip, g) in self.config.lock().servers.iter().filter_map(|k| Some((k.ip.as_ref()?, k.gate.as_ref()?))) {
            gates.push_str(&format!("Host {ip}\n  HostName {}\n  Port {}\n  User {}\n", g.host, g.port, g.login));
            let line = format!("@cert-authority [{}]:{} {}\n", g.host, g.port, g.authority);
            if !known.contains(&line) {
                known.push_str(&line);
            }
        }
        let file = |name: &str| format!("\"{}\"", self.dir.join(name).display());
        let config = gates + &format!(
            "Host *\n  IdentityFile {}\n  IdentitiesOnly yes\n  IdentityAgent none\n  UserKnownHostsFile {}\n  GlobalKnownHostsFile /dev/null\n  StrictHostKeyChecking yes\n  ConnectionAttempts 3\n  ServerAliveInterval 10\n  ServerAliveCountMax 6\n",
            file("key"), file("known_hosts"),
        );
        let ssh = format!("#!/bin/sh\nexec /usr/bin/ssh -F {} \"$@\"\n", quoted(&self.dir.join("ssh_config")));
        // Each at one go: another server's SSH may be reading it.
        let put = |path: PathBuf, text: String| -> std::io::Result<()> {
            let new = path.with_extension("new");
            std::fs::write(&new, text)?;
            #[cfg(unix)]
            std::fs::set_permissions(&new, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
            std::fs::rename(new, path)
        };
        put(self.dir.join("known_hosts"), known)
            .and_then(|()| put(self.dir.join("ssh_config"), config))
            .and_then(|()| put(bin.join("ssh"), ssh))
            .map_err(|e| format!("Couldn't write SSH's settings: {e}"))
    }

    /// [`Self::ssh`], again when it fails: for commands that may run twice.
    fn ssh_sure(&self, ip: &str, command: &str) -> Result<String, String> {
        let mut tries = 1;
        loop {
            match self.ssh(ip, command) {
                Err(_) if tries < 8 => tries += 1,
                result => return result,
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    /// Runs a command as root on a server; what it printed.
    fn ssh(&self, ip: &str, command: &str) -> Result<String, String> {
        self.ssh_with(ip, command, None)
    }

    /// The same, with something to read for it.
    fn ssh_with(&self, ip: &str, command: &str, input: Option<&'static str>) -> Result<String, String> {
        // A gate lets nobody in as root.
        let (to, command) = if self.gated(ip) { (ip.to_string(), format!("sudo -n sh -c {}", quoted(Path::new(command)))) } else { (format!("root@{ip}"), command.to_string()) };
        let mut cmd = Command::new("/usr/bin/ssh");
        no_window(&mut cmd);
        cmd.arg("-F").arg(self.dir.join("ssh_config")).args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", &to, &command]).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start ssh: {e}"))?;
        if let (Some(text), Some(mut pipe)) = (input, child.stdin.take()) {
            // Beside reading what it says, or both could wait for each other.
            std::thread::spawn(move || std::io::Write::write_all(&mut pipe, text.as_bytes()));
        }
        let out = child.wait_with_output().map_err(|e| format!("Couldn't run ssh: {e}"))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let said = String::from_utf8_lossy(&out.stderr);
        Err(said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no reason given").trim().to_string())
    }
}

/// Whether the installer failed over its SSH connection rather than on the server, or looked for
/// winferd just as that restarted.
fn dropped(error: &str) -> bool {
    ["inferd isn't running", "Can't work on ", "timed out", "Connection reset", "Connection closed", "closed by remote host", "Broken pipe"].iter().any(|w| error.contains(w))
}

/// Where a version's disk image is right now.
fn find_image(version: &str) -> Result<String, ureq::Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
    agent.head(&crate::winfer_os::image(version)).call().map(|r| ureq::ResponseExt::get_uri(&r).to_string())
}

/// WinferOS's images at the provider that are of this channel.
fn images_of(api: &Api, channel: Channel) -> Result<Vec<Image>, api::Fail> {
    Ok(api.images()?.into_iter().filter(|i| Channel::of_version(&i.version) == channel).collect())
}

/// For a shell.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

fn keygen(path: &Path, comment: &str) -> Result<(), String> {
    let mut cmd = Command::new("/usr/bin/ssh-keygen");
    no_window(&mut cmd);
    let out = cmd.args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"]).arg(path).stdin(Stdio::null()).output().map_err(|e| format!("Couldn't start ssh-keygen: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("ssh-keygen: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

/// For cloud-init, which Hetzner's Debian has, and WinferOS's image reads it the same way: the host key
/// we'll meet there.
fn user_data(private: &str, public: &str) -> String {
    let private: String = private.lines().map(|l| format!("    {l}\n")).collect();
    format!("#cloud-config\nssh_deletekeys: true\nssh_keys:\n  ed25519_private: |\n{private}  ed25519_public: {public}\n")
}

#[cfg(all(test, unix))]
mod tests {
    use super::api::tests::server;
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn cloud(base: String) -> (Cloud, PathBuf) {
        let dir = std::env::temp_dir().join(format!("winfer cloud {:016x}", rand::random::<u64>()));
        let mut c = Cloud::open(dir.clone(), SecretStore::memory());
        c.base = Some(base);
        c.config.lock().tag = "abc".into();
        c.connect(Provider::Hetzner, " key\n").unwrap();
        (c, dir)
    }

    fn shop(servers: Value) -> impl Fn(&str, &str) -> (u16, Value) {
        move |method, path| match (method, path.split('?').next().unwrap()) {
            ("GET", "servers") => (200, json!({"servers": servers})),
            ("GET", "server_types") => (200, json!({"server_types": [{"name": "cx", "cores": 2, "memory": 4.0, "disk": 40, "deprecation": null, "locations": [{"name": "fsn1", "available": true}],
                "prices": [{"location": "fsn1", "price_hourly": {"gross": "0.01"}, "price_monthly": {"gross": "6.53"}}]}]})),
            ("GET", "locations") => (200, json!({"locations": [{"name": "fsn1", "city": "Falkenstein", "country": "DE"}]})),
            ("GET", "pricing") => (200, json!({"pricing": {"currency": "EUR"}})),
            ("GET", _) => (200, json!({})),
            ("POST", "ssh_keys") => (201, json!({"ssh_key": {"id": 5}})),
            ("POST", "firewalls") => (201, json!({"firewall": {"id": 6}})),
            ("POST", "servers") => (201, json!({"server": {"id": 7, "name": "box", "public_net": {"ipv4": {"ip": "1.2.3.4"}}}})),
            _ => (204, Value::Null),
        }
    }

    fn made(name: &str) -> Value {
        json!({"id": 7, "name": name, "labels": {"winfer": "abc"}, "status": "running", "server_type": {"name": "cx"}, "public_net": {"ipv4": {"ip": "1.2.3.4"}}})
    }

    /// Orders a real server, sets it up and deletes it: a few cents. `CLOUD_LIVE=hetzner|vultr|instabox`, the
    /// key in `CLOUD_KEY`, optionally `CLOUD_SIZE`.
    #[test]
    #[ignore = "costs money"]
    fn live() {
        let p = Provider::from_id(&std::env::var("CLOUD_LIVE").unwrap()).unwrap();
        let dir = std::env::temp_dir().join(format!("winfer cloud live {}", p.id()));
        let c = Cloud::open(dir.clone(), SecretStore::memory());
        c.connect(p, &std::env::var("CLOUD_KEY").unwrap()).unwrap();
        let started = Instant::now();
        let say = move |s: &str| println!("{:>4} s  {s}", started.elapsed().as_secs());
        let size = std::env::var("CLOUD_SIZE").ok();
        let (order, about) = c.quote(p, &format!("winfer-live-{}", p.id()), size.as_deref(), None).unwrap();
        say(&about);
        let made = c.create(&order, &mut |s| say(s));
        let looked = made.as_ref().map_err(Clone::clone).and_then(|done| {
            say(&done.summary());
            let ip = c.servers(p)?.into_iter().find(|s| s.ready).and_then(|s| s.ip).ok_or("not listed as ready")?;
            let own = c.ssh(&ip, "cat /etc/ssh/ssh_host_*.pub; uname -m; systemctl is-active ssh; grep PRETTY /etc/os-release; uname -r; findmnt -no FSTYPE,SIZE /; dpkg-query -W | wc -l; systemctl --failed --no-legend")?;
            say(&own);
            let out = Command::new("/bin/sh").args(["-c", &format!("{} 'id -un; sudo -n id -un; cat ~/.ssh/authorized_keys | wc -l'", c.ssh_command(&ip))]).output().map_err(|e| e.to_string())?;
            say(&format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
            c.set_up(p, &order.name, &mut |s| say(s))?;
            if p == Provider::Instabox {
                c.api(p)?.call("POST", &format!("machines/{ip}/suspend"), Some(&json!({})))?;
                while c.servers(p)?.iter().any(|s| s.running) {
                    std::thread::sleep(Duration::from_secs(1));
                }
                say("Paused");
                c.wake(p, &order.name)?;
                say(&format!("Awake: {}", c.ssh(&ip, "runuser -u agent -- env XDG_RUNTIME_DIR=/run/user/$(id -u agent) systemctl --user is-active winferd; uptime -p")?));
            }
            Ok(own)
        });
        say(&format!("deleting: {:?}", c.delete(p, &order.name)));
        let left = c.servers(p).unwrap();
        say(&format!("left: {left:?}, key and firewall gone: {:?}", c.api(p).unwrap().tidy()));
        assert!(left.is_empty(), "DELETE BY HAND: {left:?}");
        // Its image goes, too.
        c.disconnect(p).unwrap();
        let own = looked.unwrap();
        // Ours has XFS; Vultr's Debian doesn't.
        assert_eq!(own.contains("xfs"), p == Provider::Vultr, "{own}");
        assert_eq!(own.matches("ssh-ed25519 ").count(), 1, "{own}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Vultr takes only an address that has the file itself.
    #[test]
    #[ignore = "needs the internet"]
    fn githubs_redirect_is_followed_to_the_file() {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
        let r = agent.head("https://github.com/RickyDane/WinferOS/releases/download/nebula/install.sh").call().unwrap();
        let url = ureq::ResponseExt::get_uri(&r).to_string();
        assert!(url.starts_with("https://release-assets.githubusercontent.com/") && url.contains("sig="), "{url}");
    }

    #[test]
    fn only_a_lost_connection_is_tried_again() {
        assert!(dropped("Can't work on root@1.2.3.4: Connection to 1.2.3.4 port 22 timed out") && dropped("client_loop: send disconnect: Broken pipe"));
        assert!(!dropped("This isn't Debian 13.") && !dropped("No space left on device"));
    }

    #[test]
    fn a_quote_says_what_and_how_much() {
        let (c, dir) = cloud(server(shop(json!([]))).0);
        let (order, about) = c.quote(Provider::Hetzner, " Box ", None, None).unwrap();
        assert_eq!(order, Order { provider: Provider::Hetzner, name: "box".into(), size: "cx".into(), place: "fsn1".into(), monthly: 6.53, pause: false, channel: Channel::Nebula });
        assert!(about.contains("box at Hetzner in Falkenstein, DE") && about.contains("€6.53 a month"), "{about}");
        for bad in ["", "a b", "-x", "x-", "a;b"] {
            assert!(c.quote(Provider::Hetzner, bad, None, None).is_err(), "{bad}");
        }
        assert!(c.quote(Provider::Vultr, "box", None, None).unwrap_err().contains("isn't connected"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_server_stays_on_the_channel_it_was_ordered_from() {
        let (c, dir) = cloud(server(shop(json!([]))).0);
        let wish = |channel| Wish { channel, ..Wish::default() };
        let (order, about, facts) = c.quote_facts(Provider::Hetzner, "box", wish(Some(Channel::Stable))).unwrap();
        assert!(order.channel == Channel::Stable && facts.os.as_deref() == Some("2.0") && about.contains("2.0 from the Stable channel"), "{about}");
        // A development build's own is Nebula.
        assert_eq!(c.quote_facts(Provider::Hetzner, "box", wish(None)).unwrap().0.channel, Channel::Nebula);
        c.save(|s| s.servers.extend([
            Known { provider: "hetzner".into(), name: "box".into(), peer: Some("p1".into()), channel: "stable".into(), ..Known::default() },
            Known { provider: "hetzner".into(), name: "old".into(), peer: Some("p2".into()), ..Known::default() },
        ])).unwrap();
        assert_eq!((c.channel_of(Provider::Hetzner, "box"), c.channel_of(Provider::Hetzner, "old")), (Channel::Stable, Channel::Nebula));
        // One from before there was a choice follows winfer's, as it did.
        assert_eq!((c.os_channel("p1"), c.os_channel("p2"), c.os_channel("p3")), (Some(Channel::Stable), None, None));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_channel_without_an_image_is_only_for_servers_that_need_none() {
        let (c, dir) = cloud(server(|_, path| (200, if path == "orgs" { json!({"orgs": [{"tier": "free", "allowedSpecs": [{"vcpus": 4, "memMiB": 8192, "persistentDiskGiB": 20}]}]}) } else { json!({"machines": []}) })).0);
        c.connect(Provider::Instabox, "key").unwrap();
        let e = c.quote_facts(Provider::Instabox, "box", Wish { channel: Some(Channel::Stable), ..Wish::default() }).unwrap_err();
        assert!(e.contains("2.0 (stable) has no disk image"), "{e}");
        let at = |p| c.systems(p)().map(|s| s.no_image);
        assert_eq!((at(Provider::Hetzner), at(Provider::Instabox)), ([false, false], [true, false]));
        // Where winfer's own can't be had, the other one will do.
        let system = |channel, no_image| System { channel, version: None, no_image };
        assert_eq!(usual_system(&[system(Channel::Stable, false), system(Channel::Nebula, true)]).unwrap().channel, Channel::Stable);
        assert_eq!(usual_system(&[system(Channel::Stable, true), system(Channel::Nebula, true)]), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_quote_says_when_a_server_pauses() {
        let quote = |tier: &'static str, pause: bool| {
            let (base, _) = server(move |_, path| (200, if path == "orgs" { json!({"orgs": [{"tier": tier, "allowedSpecs": [{"vcpus": 4, "memMiB": 8192, "persistentDiskGiB": 20}]}]}) } else { json!({"machines": []}) }));
            let (c, dir) = cloud(base);
            c.connect(Provider::Instabox, "key").unwrap();
            let got = c.quote_facts(Provider::Instabox, "box", Wish { pause, ..Wish::default() }).unwrap();
            let _ = std::fs::remove_dir_all(dir);
            (got.0.pause, got.2.pauses, got.1)
        };
        let (order, shown, about) = quote("free", false);
        assert!(order && shown && about.contains("free on your plan") && about.contains("2 to 8 hours"), "{about}");
        let (order, shown, about) = quote("pro", false);
        assert!(!order && !shown && about.contains("$24.82 a month") && !about.contains("pauses"), "{about}");
        let (order, shown, about) = quote("pro", true);
        assert!(order && shown && about.contains("pauses after 30 idle minutes"), "{about}");
    }

    #[test]
    fn the_limit_and_names_that_are_taken_stop_an_order() {
        let (c, dir) = cloud(server(shop(json!([made("one"), made("two")]))).0);
        assert!(c.quote(Provider::Hetzner, "one", None, None).unwrap_err().contains("already"));
        assert!(c.quote(Provider::Hetzner, "three", None, None).is_ok());
        // Another provider's limit is its own.
        c.set_limit(Provider::Vultr, 1).unwrap();
        assert!(c.quote(Provider::Hetzner, "three", None, None).is_ok());
        c.set_limit(Provider::Hetzner, 2).unwrap();
        assert!(c.quote(Provider::Hetzner, "three", None, None).unwrap_err().contains("2 allowed"));
        assert_eq!(Provider::ALL.map(|p| c.limit(p)), [2, 1, USUAL_LIMIT]);
        // The one from when all shared it goes for those without their own.
        c.save(|s| s.limit = Some(5)).unwrap();
        assert_eq!(Provider::ALL.map(|p| c.limit(p)), [2, 1, 5]);
        assert!(c.disconnect(Provider::Hetzner).unwrap_err().contains("costing money"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn servers_are_worked_on_side_by_side_but_each_only_once() {
        let (c, dir) = cloud(server(shop(json!([made("box")]))).0);
        let one = c.work_on("box").unwrap();
        let _two = c.work_on("other").unwrap();
        assert!(c.delete(Provider::Hetzner, "box").unwrap_err().contains("right now"));
        assert!(c.set_up(Provider::Hetzner, "box", &mut |_| {}).unwrap_err().contains("right now"));
        drop(one);
        assert!(c.work_on("box").is_ok() && c.work_on("other").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_orders_at_once_dont_share_the_last_place() {
        let there = AtomicBool::new(false);
        let (base, asked) = server(move |method, path| {
            if (method, path) == ("POST", "servers") {
                there.store(true, Ordering::SeqCst);
            }
            shop(if there.load(Ordering::SeqCst) { json!([made("box")]) } else { json!([]) })(method, path)
        });
        let (c, dir) = cloud(base);
        c.set_limit(Provider::Hetzner, 1).unwrap();
        let order = |name: &str| c.quote(Provider::Hetzner, name, None, None).unwrap().0;
        let orders = [order("a"), order("b")];
        let results: Vec<Result<(), String>> = std::thread::scope(|s| {
            let both: Vec<_> = orders.iter().map(|o| s.spawn(|| c.place(o, None, &mut |_| {}).map(drop))).collect();
            both.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "{results:?}");
        assert_eq!(asked.lock().unwrap().iter().filter(|(a, _)| a == "POST servers").count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn it_never_costs_more_than_was_shown() {
        let (base, asked) = server(shop(json!([])));
        let (c, dir) = cloud(base);
        let (mut order, _) = c.quote(Provider::Hetzner, "box", None, None).unwrap();
        order.monthly = 5.0;
        assert!(c.create(&order, &mut |_| {}).unwrap_err().contains("nothing was ordered"));
        assert!(!asked.lock().unwrap().iter().any(|(a, _)| a.starts_with("POST")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_order_brings_key_firewall_and_host_key() {
        let (base, asked) = server(shop(json!([])));
        let (c, dir) = cloud(base);
        let (order, _) = c.quote(Provider::Hetzner, "box", None, None).unwrap();
        c.order(&order, None, &mut |_| {}).unwrap();
        let sent = asked.lock().unwrap().iter().find(|(a, _)| a == "POST servers").unwrap().1.clone();
        assert_eq!((&sent["ssh_keys"], &sent["firewalls"], &sent["labels"]["winfer"]), (&json!([5]), &json!([{"firewall": 6}]), &json!("abc")));
        let data = sent["user_data"].as_str().unwrap();
        let known = c.config.lock().servers[0].clone();
        assert!(data.starts_with("#cloud-config\n") && data.contains("    -----BEGIN OPENSSH PRIVATE KEY-----\n") && data.contains(&known.host_keys[0]), "{data}");
        // SSH reads our settings, though there's a space in their folder's name.
        c.on(Provider::Hetzner, "box", |k| k.ip = Some("1.2.3.4".into())).unwrap();
        c.write_ssh().unwrap();
        let out = Command::new(dir.join("bin/ssh")).args(["-G", "root@1.2.3.4"]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
        assert!(text.contains("stricthostkeychecking true") && text.contains(&format!("identityfile {}", dir.join("key").display()).to_lowercase()), "{text} {}", String::from_utf8_lossy(&out.stderr));
        assert!(std::fs::read_to_string(dir.join("known_hosts")).unwrap().starts_with("1.2.3.4 ssh-ed25519 "));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn vultr_starts_from_our_image_which_it_fetches_once() {
        let images: Arc<Mutex<Vec<Value>>> = Arc::default();
        let looks = Arc::new(AtomicUsize::new(0));
        let (have, seen) = (images.clone(), looks.clone());
        let (base, asked) = server(move |method, path| {
            let path = path.split('?').next().unwrap();
            match (method, path) {
                ("GET", "snapshots") => {
                    // Fetched by the third look.
                    if seen.fetch_add(1, Ordering::SeqCst) == 4 {
                        have.lock().iter_mut().for_each(|i| i["status"] = json!("complete"));
                    }
                    (200, json!({"snapshots": *have.lock()}))
                }
                ("POST", "snapshots/create-from-url") => {
                    let image = json!({"id": "new", "description": "winfer-abc WinferOS 2.1-5", "status": "pending"});
                    have.lock().push(image.clone());
                    (202, json!({"snapshot": image}))
                }
                ("DELETE", id) => {
                    have.lock().retain(|i| format!("snapshots/{}", i["id"].as_str().unwrap()) != id);
                    (204, Value::Null)
                }
                ("POST", "instances") => (202, json!({"instance": {"id": "i", "label": "box", "main_ip": "0.0.0.0"}})),
                ("POST", "firewalls") => (201, json!({"firewall_group": {"id": "f"}})),
                ("POST", _) => (201, json!({"ssh_key": {"id": "k"}})),
                _ => (200, json!({})),
            }
        });
        let (c, dir) = cloud(base);
        c.connect(Provider::Vultr, "key").unwrap();
        // Somebody else's isn't ours.
        images.lock().push(json!({"id": "theirs", "description": "backup", "status": "complete"}));
        let mut steps = Vec::new();
        let image = c.image(Provider::Vultr, Channel::Nebula, &mut |s| steps.push(s.to_string())).unwrap().unwrap();
        assert_eq!((image.version.as_str(), steps.last().unwrap().as_str()), ("2.1-5", FETCHING));
        let order = Order { provider: Provider::Vultr, name: "box".into(), size: "s".into(), place: "fra".into(), monthly: 1.0, pause: false, channel: Channel::Nebula };
        c.order(&order, Some(&image), &mut |_| {}).unwrap();
        let sent = |what: &str| asked.lock().unwrap().iter().filter(|(a, _)| a == what).map(|(_, b)| b.clone()).collect::<Vec<_>>();
        let made = &sent("POST instances")[0];
        assert_eq!((&made["snapshot_id"], &made["os_id"]), (&json!("new"), &Value::Null));
        assert_eq!(sent("POST snapshots/create-from-url"), [json!({"url": "https://github.com/image.raw", "description": "winfer-abc WinferOS 2.1-5", "uefi": true})]);
        // An older one is used at once, and goes when the newest is there.
        images.lock()[1] = json!({"id": "old", "description": "winfer-abc WinferOS 2.1-4", "status": "complete"});
        assert_eq!(c.image(Provider::Vultr, Channel::Nebula, &mut |_| {}).unwrap().unwrap().id, "old");
        // The other channel's stays out of it.
        images.lock().push(json!({"id": "stable", "description": "winfer-abc WinferOS 2.0", "status": "complete"}));
        assert_eq!(c.image(Provider::Vultr, Channel::Nebula, &mut |_| {}).unwrap().unwrap().id, "old");
        assert_eq!(c.image(Provider::Vultr, Channel::Stable, &mut |_| {}).unwrap().unwrap().id, "stable");
        assert_eq!(c.fetch_newest(Provider::Vultr, Channel::Nebula).unwrap().len(), 2);
        images.lock()[3]["status"] = json!("complete");
        assert_eq!(c.fetch_newest(Provider::Vultr, Channel::Nebula).unwrap().len(), 1);
        assert!(images.lock().iter().any(|i| i["id"] == "stable"));
        assert_eq!(sent("POST snapshots/create-from-url").len(), 2);
        c.disconnect(Provider::Vultr).unwrap();
        assert_eq!(images.lock().iter().map(|i| i["id"].clone()).collect::<Vec<_>>(), [json!("theirs")]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_lost_answer_to_an_order_is_looked_into() {
        // The order arrives, the answer doesn't; then once more, and it didn't arrive.
        for arrived in [true, false] {
            let posted = Arc::new(AtomicUsize::new(0));
            let seen = posted.clone();
            let (base, _) = server(move |method, path| {
                if (method, path) == ("POST", "servers") {
                    seen.fetch_add(1, Ordering::SeqCst);
                    return (504, Value::Null);
                }
                shop(if arrived && seen.load(Ordering::SeqCst) > 0 { json!([made("box")]) } else { json!([]) })(method, path)
            });
            let (c, dir) = cloud(base);
            let (order, _) = c.quote(Provider::Hetzner, "box", None, None).unwrap();
            assert_eq!(c.order(&order, None, &mut |_| {}).is_ok(), arrived);
            assert_eq!(c.config.lock().servers.len(), arrived as usize);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn ssh_goes_through_a_gate_where_there_is_one() {
        let (c, dir) = cloud(server(shop(json!([]))).0);
        let gate = |login: &str| Some(Gate { host: "ssh.x".into(), port: 2222, login: login.into(), authority: "ssh-ed25519 CA".into() });
        c.save(|s| s.servers.extend([
            Known { provider: "instabox".into(), name: "a".into(), ip: Some("m_1".into()), gate: gate("ibssh_1"), ..Known::default() },
            Known { provider: "instabox".into(), name: "b".into(), ip: Some("m_2".into()), gate: gate("ibssh_2"), ..Known::default() },
            Known { provider: "hetzner".into(), name: "c".into(), ip: Some("1.2.3.4".into()), host_keys: vec!["ssh-ed25519 HK".into()], ..Known::default() },
        ])).unwrap();
        c.write_ssh().unwrap();
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        assert_eq!(read("known_hosts"), "1.2.3.4 ssh-ed25519 HK\n@cert-authority [ssh.x]:2222 ssh-ed25519 CA\n");
        // SSH takes the first value it finds, so what's for one host has to come before what's for all.
        let config = read("ssh_config");
        assert!(config.starts_with("Host m_1\n  HostName ssh.x\n  Port 2222\n  User ibssh_1\nHost m_2\n") && config.find("Host m_2") < config.find("Host *"), "{config}");
        // The login is a secret: it's in no command.
        assert!(c.ssh_command("m_1").ends_with(" m_1") && c.ssh_command("1.2.3.4").ends_with(" agent@1.2.3.4"));
        assert!(c.wake(Provider::Hetzner, "c").unwrap_err().contains("don't pause"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_paired_server_shows_at_its_provider_and_is_managed_from_here() {
        let other = |id: u32, name: &str| json!({"id": id, "name": name, "labels": {"winfer": "other"}, "status": "running", "server_type": {"name": "cx"}, "public_net": {"ipv4": {"ip": "5.6.7.8"}}});
        let gone = Arc::new(AtomicBool::new(false));
        let seen = gone.clone();
        let (base, asked) = server(move |method, path| match (method, path) {
            ("DELETE", "servers/8") => {
                seen.store(true, Ordering::SeqCst);
                (204, Value::Null)
            }
            ("GET", "servers/7") => (200, json!({"server": made("box")})),
            ("GET", "servers/8") if !seen.load(Ordering::SeqCst) => (200, json!({"server": other(8, "box")})),
            ("GET", p) if p.starts_with("servers/") => (404, json!({"error": {"message": "not found"}})),
            _ => shop(json!([made("box")]))(method, path),
        });
        let (c, dir) = cloud(base);
        let who = |id: &str| Identity { provider: Provider::Hetzner, id: Some(id.into()), host: "box".into() };
        // Its own is only told which machine it is.
        c.save(|s| s.servers.push(Known { provider: "hetzner".into(), name: "box".into(), ..Known::default() })).unwrap();
        assert_eq!(c.link("mine", &who("7")), Ok(None));
        assert_eq!(c.config.lock().servers[0].peer.as_deref(), Some("mine"));
        assert!(c.config.lock().linked.is_empty());
        // Not in this account, or at a provider that isn't connected.
        assert_eq!(c.link("p9", &who("9")), Ok(None));
        assert_eq!(c.link("p9", &Identity { provider: Provider::Vultr, ..who("8") }), Ok(None));
        // News only once.
        assert_eq!((c.link("p8", &who("8")), c.link("p8", &who("8"))), (Ok(Some("box (8)".into())), Ok(None)));
        assert_eq!((c.linked_peer("box (8)").as_deref(), c.linked_peer("box"), c.knows("hetzner", "box (8)")), (Some("p8"), None, true));
        let all = c.servers(Provider::Hetzner).unwrap();
        assert_eq!(all.iter().map(|s| (s.name.as_str(), s.linked.as_deref())).collect::<Vec<_>>(), [("box", None), ("box (8)", Some("p8"))]);
        // It takes no place.
        c.set_limit(Provider::Hetzner, 2).unwrap();
        assert!(c.quote(Provider::Hetzner, "new", None, None).is_ok());
        // It goes when it's unpaired, deleted elsewhere,
        c.retain_peers(&["mine".into()]);
        assert_eq!(c.servers(Provider::Hetzner).unwrap().len(), 1);
        c.link("p8", &who("8")).unwrap();
        gone.store(true, Ordering::SeqCst);
        assert_eq!(c.servers(Provider::Hetzner).unwrap().len(), 1);
        assert!(c.config.lock().linked.is_empty());
        // or deleted from here: it alone, never the one with the same name at the provider.
        gone.store(false, Ordering::SeqCst);
        c.link("p8", &who("8")).unwrap();
        c.delete(Provider::Hetzner, "box (8)").unwrap();
        let deleted: Vec<String> = asked.lock().unwrap().iter().filter(|(a, _)| a.starts_with("DELETE")).map(|(a, _)| a.clone()).collect();
        assert_eq!(deleted, ["DELETE servers/8"]);
        assert!(c.config.lock().linked.is_empty() && c.config.lock().servers.len() == 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_linked_machine_is_woken_too() {
        let machine = json!({"id": "m_1", "name": "dev", "state": "running", "runtime": {"ready": true}, "metadata": {"winfer": "other"}});
        let (base, asked) = server(move |_, path| if path.starts_with("machines/") { (200, machine.clone()) } else { (200, json!({"machines": [machine.clone()]})) });
        let (c, dir) = cloud(base);
        c.connect(Provider::Instabox, "key").unwrap();
        c.link("p", &Identity { provider: Provider::Instabox, id: None, host: "dev".into() }).unwrap();
        c.wake(Provider::Instabox, "dev").unwrap();
        assert_eq!(asked.lock().unwrap().last().unwrap().0, "GET machines/m_1");
        assert!(c.wake(Provider::Instabox, "other").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_instabox_machine_is_found_by_a_name_only_it_has() {
        let machine = |id: &str, name: &str| json!({"id": id, "name": name, "state": "running", "metadata": {}});
        let all = json!({"machines": [machine("m_1", "dev"), machine("m_2", "twin"), machine("m_3", "twin")]});
        let api = Api::at(Provider::Instabox, server(move |_, _| (200, all.clone())).0, "abc");
        let whose = |host: &str| api.whose(&Identity { provider: Provider::Instabox, id: None, host: host.into() }).unwrap().map(|(f, ours)| (f.id, ours));
        assert_eq!((whose("dev"), whose("twin"), whose("")), (Some(("m_1".into(), false)), None, None));
    }

    #[test]
    fn what_was_learned_survives_a_restart_and_goes_with_the_server() {
        let gone = Arc::new(AtomicBool::new(false));
        let seen = gone.clone();
        let (base, asked) = server(move |method, path| {
            if (method, path) == ("DELETE", "servers/7") {
                seen.store(true, Ordering::SeqCst);
            }
            if (method, path) == ("GET", "servers/7") {
                return (200, json!({"server": made("box")}));
            }
            shop(if seen.load(Ordering::SeqCst) { json!([]) } else { json!([made("box")]) })(method, path)
        });
        let (c, dir) = cloud(base.clone());
        c.save(|s| s.servers.push(Known { provider: "hetzner".into(), name: "box".into(), price: "€6.53 a month".into(), ready: true, ..Known::default() })).unwrap();
        let mut again = Cloud::open(dir.clone(), SecretStore::memory());
        again.base = Some(base);
        again.store.set("hetzner", "key").unwrap();
        let all = again.servers(Provider::Hetzner).unwrap();
        assert_eq!((all.len(), all[0].price.as_str(), all[0].ready), (1, "€6.53 a month", true));
        assert!(again.delete(Provider::Hetzner, "shop").is_err());
        again.delete(Provider::Hetzner, "box").unwrap();
        assert!(again.config.lock().servers.is_empty() && again.servers(Provider::Hetzner).unwrap().is_empty());
        assert_eq!(asked.lock().unwrap().iter().filter(|(a, _)| a.starts_with("DELETE")).count(), 1);
        again.disconnect(Provider::Hetzner).unwrap();
        assert!(!again.connected(Provider::Hetzner));
        let _ = std::fs::remove_dir_all(dir);
    }
}
