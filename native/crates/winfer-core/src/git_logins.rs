//! Git logins shared with paired machines: a desktop gives a machine the logins it uses for git
//! itself (`git.login`), so agents there can clone, fetch, push and open pull requests.
//!
//! What goes: for each host the active account of the GitHub CLI, else what git's credential
//! helper answers for the hosts of this machine's repositories, and the name and e-mail for
//! commits. Never an SSH key.
//!
//! Where it lands: one file per host (0600) in winfer's data folder and a git config of its own,
//! which the machine's `~/.gitconfig` includes; the name and e-mail are in a second one, included
//! first, so whatever the machine's user sets wins. Repositories reached as `git@host:` go over
//! HTTPS there, unless that machine has SSH keys of its own. The GitHub CLI is signed in as well,
//! unless it already is. Everything leaves with the pairing (`retain_peers`).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use winfer_backend::env;
use winfer_connect::pairing::Kind;

/// A keychain or a helper that wants something from the user doesn't hold things up for longer.
const TIMEOUT: Duration = Duration::from_secs(10);

/// A login git uses for a host. Its `Debug` leaves the secret out.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Login {
    /// `https://github.com`: scheme, host and port, nothing after it.
    pub url: String,
    pub user: String,
    pub secret: String,
    /// The GitHub CLI can use it, too.
    #[serde(default)]
    pub gh: bool,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Login({} as {})", self.url, self.user)
    }
}

impl Login {
    fn fingerprint(&self) -> String {
        let mut h = Sha256::new();
        for part in [&self.url, &self.user, &self.secret] {
            h.update(part.as_bytes());
            h.update([0]);
        }
        h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect()
    }

    /// "github.com as octocat"
    pub fn label(&self) -> String {
        label(&self.url, &self.user)
    }

    /// Safe to write into a git config, a credential file and gh's settings.
    fn checked(mut self) -> Option<Login> {
        self.url = clean_url(&self.url)?;
        let fine = |s: &str| !s.is_empty() && s.len() < 16_384 && !s.chars().any(char::is_control);
        (fine(&self.user) && fine(&self.secret)).then_some(self)
    }
}

pub fn label(url: &str, user: &str) -> String {
    format!("{} as {user}", host(url))
}

/// The host of a cleaned URL, with its port.
pub fn host(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, h)| h)
}

/// `https://host[:port]` of an http(s) address; `None` for anything that couldn't be one.
fn clean_url(url: &str) -> Option<String> {
    let u = url::Url::parse(url.trim()).ok()?;
    let host = u.host_str()?.to_lowercase();
    if !matches!(u.scheme(), "http" | "https") || host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_[]:".contains(c)) {
        return None;
    }
    Some(match u.port() {
        Some(p) => format!("{}://{host}:{p}", u.scheme()),
        None => format!("{}://{host}", u.scheme()),
    })
}

/// A login this machine gave another one.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Given {
    pub peer: String,
    pub url: String,
    pub user: String,
    /// What it was when that machine last said it has it; empty: sent, but not confirmed.
    pub fp: String,
}

impl Given {
    fn new(peer: &str, l: &Login, fp: String) -> Given {
        Given { peer: peer.into(), url: l.url.clone(), user: l.user.clone(), fp }
    }

    pub fn confirmed(&self) -> bool {
        !self.fp.is_empty()
    }
}

/// A login another machine gave this one.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Received {
    pub peer: String,
    pub url: String,
    pub user: String,
    #[serde(default)]
    pub gh: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Saved {
    given: Vec<Given>,
    received: Vec<Received>,
    /// The name and e-mail for commits that came with them, and from which machine.
    identity: Option<Identity>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct Identity {
    peer: String,
    name: String,
    email: String,
}

/// Where things are on this machine (a folder of their own in tests).
struct Place {
    /// `git-logins.json`, and `git/` with the config and the logins.
    data: PathBuf,
    /// The home folder; `None`: this process's own.
    home: Option<PathBuf>,
}

/// One change at a time: requests come on several threads.
static LOCK: Mutex<()> = Mutex::new(());

fn here() -> Place {
    Place { data: crate::backend::data_dir(), home: None }
}

/// The logins given to other machines.
pub fn given() -> Vec<Given> {
    here().load().given
}

/// The logins other machines gave this one.
pub fn received() -> Vec<Received> {
    here().load().received
}

/// The logins git uses here for `repos`' hosts and those the GitHub CLI has. Slow (runs `gh` and
/// git's credential helper); never asks the user for anything.
pub fn find(repos: &[String]) -> Vec<Login> {
    here().find(repos)
}

/// The `git.login` message with these logins; the receiver forgets others it had from here.
pub fn message(logins: &[Login]) -> Value {
    let me = here();
    json!({"t": "git.login", "logins": logins, "all": true, "name": me.setting("user.name"), "email": me.setting("user.email")})
}

/// These logins are about to go to another machine. Known from here on, so they can be taken back
/// (and are sent again) when its answer never comes.
pub fn sending(peer: &str, logins: &[Login]) {
    update_given(|given| note_sending(given, peer, logins));
}

/// Another machine took these logins and has no others from here: they're kept in step from now
/// on. None: it gave them back.
pub fn gave(peer: &str, logins: &[Login]) {
    update_given(|given| {
        given.retain(|g| g.peer != peer);
        given.extend(logins.iter().map(|l| Given::new(peer, l, l.fingerprint())));
    });
}

/// Another machine took these changed logins.
pub fn renewed(peer: &str, logins: &[Login]) {
    update_given(|given| note_renewed(given, peer, logins));
}

/// Another machine couldn't use these logins, and so has none of them now.
pub fn refused(peer: &str, logins: &[Login]) {
    update_given(|given| note_refused(given, peer, logins));
}

fn update_given(change: impl FnOnce(&mut Vec<Given>)) {
    let _guard = LOCK.lock();
    let me = here();
    let mut saved = me.load();
    change(&mut saved.given);
    if let Err(e) = me.save(&saved) {
        eprintln!("git logins: {e}");
    }
}

fn note_sending(given: &mut Vec<Given>, peer: &str, logins: &[Login]) {
    for l in logins {
        if !given.iter().any(|g| g.peer == peer && g.url == l.url) {
            given.push(Given::new(peer, l, String::new()));
        }
    }
}

/// Only what's still in the list: one taken back meanwhile stays gone.
fn note_renewed(given: &mut [Given], peer: &str, logins: &[Login]) {
    for l in logins {
        for g in given.iter_mut().filter(|g| g.peer == peer && g.url == l.url) {
            *g = Given::new(peer, l, l.fingerprint());
        }
    }
}

/// One that machine had goes once more with the next check; one it never took is forgotten.
fn note_refused(given: &mut Vec<Given>, peer: &str, logins: &[Login]) {
    let these = |g: &Given| g.peer == peer && logins.iter().any(|l| l.url == g.url);
    given.retain(|g| g.confirmed() || !these(g));
    given.iter_mut().filter(|g| these(g)).for_each(|g| g.fp.clear());
}

/// `git.login` from a paired machine: puts its logins in place here. Only from one of the user's
/// computers: a server (or a phone) has no say in which login git uses.
pub fn on_login(peer: &str, msg: &Value) -> Value {
    // First, so a machine unpaired while this waits is no longer one.
    let _guard = LOCK.lock();
    let computer = crate::connect::get().is_some_and(|c| c.peers().iter().any(|p| p.peer_id == peer && p.kind == Kind::Desktop));
    if !computer {
        return json!({"t": "ack", "ok": false, "error": "Only a paired computer can give its git logins."});
    }
    match here().take(peer, msg) {
        Ok(urls) => json!({"t": "ack", "ok": true, "urls": urls}),
        Err(e) => json!({"t": "ack", "ok": false, "error": e}),
    }
}

/// Forgets what was shared with machines no longer paired; their logins leave this machine.
pub fn retain_peers(paired: &[String]) {
    let _guard = LOCK.lock();
    here().retain(paired);
}

/// Per machine the logins that changed here since it took them (a renewed token, another account),
/// or that it never confirmed. One that can't be read right now stays as it is there. Slow, like
/// `find`.
pub fn renewals() -> Vec<(String, Vec<Login>)> {
    here().renewals()
}

/// Per machine the logins that differ from what it was given.
fn changed(given: &[Given], now: &[Login]) -> Vec<(String, Vec<Login>)> {
    let peers: BTreeSet<&String> = given.iter().map(|g| &g.peer).collect();
    peers
        .into_iter()
        .map(|peer| {
            let logins = now.iter().filter(|l| given.iter().any(|g| g.peer == *peer && g.url == l.url && g.fp != l.fingerprint())).cloned().collect::<Vec<_>>();
            (peer.clone(), logins)
        })
        .filter(|(_, logins)| !logins.is_empty())
        .collect()
}

impl Place {
    fn state(&self) -> PathBuf {
        self.data.join("git-logins.json")
    }

    fn load(&self) -> Saved {
        std::fs::read_to_string(self.state()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save(&self, saved: &Saved) -> Result<(), String> {
        write_private(&self.state(), &serde_json::to_string_pretty(saved).map_err(|e| e.to_string())?)
    }

    fn dir(&self) -> PathBuf {
        self.data.join("git")
    }

    /// The git config with the logins, which the user's own includes.
    fn config(&self) -> PathBuf {
        self.dir().join("config")
    }

    /// The one with the name and e-mail for commits.
    fn identity_config(&self) -> PathBuf {
        self.dir().join("identity")
    }

    /// The user's own git configs, in the order git reads them.
    fn global_configs(&self) -> Vec<PathBuf> {
        let var = |k: &str| if self.home.is_some() { None } else { env::env_var(k).filter(|v| !v.is_empty()).map(PathBuf::from) };
        if let Some(only) = var("GIT_CONFIG_GLOBAL") {
            return vec![only];
        }
        // Git goes by HOME on Windows, too, when there is one.
        let home = var("HOME").unwrap_or_else(|| self.home());
        vec![var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("git").join("config"), home.join(".gitconfig")]
    }

    fn login_file(&self, url: &str) -> PathBuf {
        let name: String = url.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        self.dir().join(name)
    }

    /// The secret of a login another machine gave this one.
    fn secret(&self, url: &str) -> Option<String> {
        std::fs::read_to_string(self.login_file(url)).ok()?.lines().find_map(|l| l.strip_prefix("password=").map(str::to_string))
    }

    fn home(&self) -> PathBuf {
        self.home.clone().or_else(dirs::home_dir).unwrap_or_default()
    }

    /// A program with the user's environment, away from any repository, that never asks anything.
    fn command(&self, program: &str) -> Option<Command> {
        let mut cmd = Command::new(env::find_command(program)?);
        cmd.envs(env::login_env()).current_dir(self.home());
        for var in ["GIT_DIR", "GIT_WORK_TREE", "GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"] {
            cmd.env_remove(var);
        }
        cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_ASKPASS", "").env("GCM_INTERACTIVE", "never").env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1");
        if let Some(home) = &self.home {
            cmd.env("HOME", home).env("GIT_CONFIG_NOSYSTEM", "1").env_remove("XDG_CONFIG_HOME").env_remove("GIT_CONFIG_GLOBAL").env_remove("GH_CONFIG_DIR");
        }
        env::no_window(&mut cmd);
        Some(cmd)
    }

    fn git(&self, args: &[&str]) -> Result<String, String> {
        let mut cmd = self.command("git").ok_or("git isn't installed there.")?;
        output(cmd.args(args), "")
    }

    fn setting(&self, key: &str) -> Option<String> {
        self.git(&["config", "--get", key]).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }

    // --- this machine's own logins ---

    fn find(&self, repos: &[String]) -> Vec<Login> {
        let mut logins = self.gh_logins();
        let mut urls: BTreeSet<String> = repos.iter().flat_map(|r| self.remotes(r)).collect();
        // The one most have, even with no repository open yet.
        urls.insert("https://github.com".into());
        // A login from another machine isn't this one's to pass on.
        let received = self.load().received;
        urls.retain(|u| !logins.iter().any(|l| l.url == *u) && !received.iter().any(|r| r.url == *u));
        logins.extend(urls.iter().filter_map(|u| self.from_helper(u)));
        logins.sort_by(|a, b| host(&a.url).cmp(host(&b.url)));
        logins
    }

    fn renewals(&self) -> Vec<(String, Vec<Login>)> {
        let saved = self.load();
        if saved.given.is_empty() {
            return Vec::new();
        }
        let gh = self.gh_logins();
        let urls: BTreeSet<&str> = saved.given.iter().map(|g| g.url.as_str()).collect();
        // Where another machine's login answers now, git's helper has nothing of this one's.
        let own = |url: &str| if saved.received.iter().any(|r| r.url == url) { None } else { self.from_helper(url) };
        let now: Vec<Login> = urls.into_iter().filter_map(|url| gh.iter().find(|l| l.url == url).cloned().or_else(|| own(url))).collect();
        changed(&saved.given, &now)
    }

    /// The web addresses of the hosts a repository's remotes are on.
    fn remotes(&self, repo: &str) -> Vec<String> {
        if !Path::new(repo).is_dir() {
            return Vec::new();
        }
        let list = self.git(&["-C", repo, "config", "--get-regexp", r"^remote\..*\.url$"]).unwrap_or_default();
        list.lines().filter_map(|l| web_url(l.split_once(' ')?.1)).collect()
    }

    /// What git's credential helper has for a host, or nothing.
    fn from_helper(&self, url: &str) -> Option<Login> {
        let (scheme, host) = url.split_once("://")?;
        let mut cmd = self.command("git")?;
        let said = output(cmd.args(["-c", "credential.interactive=false", "credential", "fill"]), &format!("protocol={scheme}\nhost={host}\n\n")).ok()?;
        let field = |name: &str| said.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=')).unwrap_or_default().to_string();
        Login { url: url.into(), user: field("username"), secret: field("password"), gh: url == "https://github.com" }.checked()
    }

    /// The active account of each host the GitHub CLI is signed in to here.
    fn gh_logins(&self) -> Vec<Login> {
        let received = self.load().received;
        let text = std::fs::read_to_string(self.gh_hosts()).unwrap_or_default();
        gh_accounts(&text)
            .into_iter()
            .filter_map(|(host, user, token)| {
                let url = format!("https://{host}");
                if received.iter().any(|r| r.gh && r.url == url) {
                    return None;
                }
                // The token is in the file or, usually, in the system's keychain.
                let secret = token.or_else(|| {
                    let ask = |args: &[&str]| output(self.command("gh")?.args(["auth", "token", "-h", &host]).args(args), "").ok();
                    // `--user` is newer than some installed ones.
                    ask(&["-u", &user]).or_else(|| ask(&[])).map(|t| t.trim().to_string())
                })?;
                Login { url, user, secret, gh: true }.checked()
            })
            .collect()
    }

    fn gh_hosts(&self) -> PathBuf {
        let var = |k: &str| if self.home.is_some() { None } else { env::env_var(k).map(PathBuf::from) };
        let dir = var("GH_CONFIG_DIR").or_else(|| var("XDG_CONFIG_HOME").map(|d| d.join("gh")));
        let dir = if cfg!(windows) { dir.or_else(|| var("AppData").map(|d| d.join("GitHub CLI"))) } else { dir };
        dir.unwrap_or_else(|| self.home().join(".config").join("gh")).join("hosts.yml")
    }

    // --- another machine's logins, here ---

    fn take(&self, peer: &str, msg: &Value) -> Result<Vec<String>, String> {
        let logins: Vec<Login> = serde_json::from_value::<Vec<Login>>(msg["logins"].clone()).map_err(|_| "Those logins can't be used here.")?.into_iter().filter_map(Login::checked).collect();
        if logins.is_empty() && msg["logins"].as_array().is_some_and(|l| !l.is_empty()) {
            return Err("Those logins can't be used here.".into());
        }
        if !logins.is_empty() {
            self.command("git").ok_or("git isn't installed there.")?;
        }
        let mut saved = self.load();
        if msg["all"] == true {
            let gone: Vec<Received> = saved.received.iter().filter(|r| r.peer == peer && !logins.iter().any(|l| l.url == r.url)).cloned().collect();
            self.drop_logins(&mut saved, &gone);
        }
        if logins.is_empty() {
            saved.identity = saved.identity.filter(|i| i.peer != peer);
            let applied = self.apply(&saved);
            self.save(&saved)?;
            return applied.map(|()| Vec::new());
        }
        let identity = saved.identity.clone();
        let field = |k: &str| msg[k].as_str().map(str::trim).filter(|v| !v.is_empty() && !v.chars().any(char::is_control)).map(str::to_string);
        if let (Some(name), Some(email)) = (field("name"), field("email"))
            && (saved.identity.is_some() || (self.setting("user.name").is_none() && self.setting("user.email").is_none()))
        {
            saved.identity = Some(Identity { peer: peer.into(), name, email });
        }
        if let Err(e) = self.put(&mut saved, peer, &logins) {
            let these: Vec<Received> = saved.received.iter().filter(|r| logins.iter().any(|l| l.url == r.url)).cloned().collect();
            self.drop_logins(&mut saved, &these);
            saved.identity = identity;
            for undone in [self.apply(&saved), self.save(&saved)] {
                if let Err(e) = undone {
                    eprintln!("git logins: {e}");
                }
            }
            return Err(e);
        }
        Ok(logins.into_iter().map(|l| l.url).collect())
    }

    /// Has git and gh use `logins`. After an error some may be in place.
    fn put(&self, saved: &mut Saved, peer: &str, logins: &[Login]) -> Result<(), String> {
        for l in logins {
            let gh = saved.received.iter().any(|r| r.url == l.url && r.gh);
            saved.received.retain(|r| r.url != l.url);
            saved.received.push(Received { peer: peer.into(), url: l.url.clone(), user: l.user.clone(), gh });
        }
        // Before the first secret is written, so none is left here that nobody knows of.
        self.save(saved)?;
        for l in logins {
            let before = self.secret(&l.url);
            write_private(&self.login_file(&l.url), &format!("username={}\npassword={}\n", l.user, l.secret))?;
            let gh = l.gh && self.gh_sign_in(l, before.as_deref());
            saved.received.iter_mut().filter(|r| r.url == l.url).for_each(|r| r.gh = gh);
        }
        self.apply(saved)?;
        self.save(saved)
    }

    fn retain(&self, paired: &[String]) {
        let mut saved = self.load();
        let before = saved.clone();
        saved.given.retain(|g| paired.contains(&g.peer));
        let gone: Vec<Received> = saved.received.iter().filter(|r| !paired.contains(&r.peer)).cloned().collect();
        self.drop_logins(&mut saved, &gone);
        saved.identity = saved.identity.filter(|i| paired.contains(&i.peer));
        if saved == before {
            return;
        }
        if (!gone.is_empty() || saved.identity != before.identity)
            && let Err(e) = self.apply(&saved)
        {
            eprintln!("git logins: {e}");
        }
        if let Err(e) = self.save(&saved) {
            eprintln!("git logins: {e}");
        }
    }

    fn drop_logins(&self, saved: &mut Saved, gone: &[Received]) {
        for r in gone {
            if r.gh
                && let Some(secret) = self.secret(&r.url)
            {
                self.gh_sign_out(host(&r.url), &secret);
            }
            let _ = std::fs::remove_file(self.login_file(&r.url));
            saved.received.retain(|x| x != r);
        }
    }

    /// Signs the GitHub CLI in; not when it has an account of its own for that host.
    fn gh_sign_in(&self, login: &Login, before: Option<&str>) -> bool {
        let path = self.gh_hosts();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        gh_with(&text, login, before).is_some_and(|(text, signed_in)| write_private(&path, &text).is_ok() && signed_in)
    }

    /// Signs the GitHub CLI out of the account we signed it in to with `secret`, and only of that.
    fn gh_sign_out(&self, host: &str, secret: &str) {
        let path = self.gh_hosts();
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        // Only gh can put a token from the system's keychain in place.
        if self.home.is_none()
            && let Some(next) = gh_next(&text, host, secret).filter(|a| a.token.is_none())
            && let Some(mut gh) = self.command("gh")
            && output(gh.args(["auth", "switch", "-h", host, "-u", &next.name]), "").is_ok()
        {
            text = std::fs::read_to_string(&path).unwrap_or_default();
        }
        if let Some(left) = gh_without(&text, host, secret)
            && let Err(e) = write_private(&path, &left)
        {
            eprintln!("git logins: {e}");
        }
    }

    /// Writes the configs for `saved` and has the user's own include them, or takes both away.
    fn apply(&self, saved: &Saved) -> Result<(), String> {
        // At the end: a helper the user has for all hosts isn't asked for these, nor told the login.
        let logins = (!saved.received.is_empty()).then(|| self.logins_text(saved, self.own_ssh_key()));
        self.include(&self.config(), logins, false)?;
        // At the top: what the user set or sets, for some folders or for all, counts instead.
        self.include(&self.identity_config(), saved.identity.as_ref().map(identity_text), true)
    }

    /// Writes `file` and has the user's git config include it; without a `text` both go.
    fn include(&self, file: &Path, text: Option<String>, top: bool) -> Result<(), String> {
        let path = slashed(file);
        let globals = self.global_configs();
        let there: Vec<&PathBuf> = globals.iter().filter(|g| g.exists()).collect();
        let including = there.iter().filter(|g| self.git(&["config", "--file", &g.display().to_string(), "--get-all", "include.path"]).is_ok_and(|all| all.lines().any(|l| l == path)));
        let Some(text) = text else {
            // The file first: git skips an include that isn't there, so the user's own settings
            // count again even when theirs can't be changed now.
            let _ = std::fs::remove_file(file);
            for global in including {
                if let Err(e) = self.take_include(global, &path) {
                    eprintln!("git logins: {e}");
                }
            }
            return Ok(());
        };
        write_private(file, &text)?;
        if including.count() > 0 {
            return Ok(());
        }
        let global = if top { there.first() } else { there.last() }.copied().or(globals.last()).ok_or("there's no git config")?;
        edit_config(global, |old| Some(with_include(old, &path, top))).map(|_| ())
    }

    fn take_include(&self, global: &Path, path: &str) -> Result<(), String> {
        if !edit_config(global, |old| without_include(old, path))? {
            self.git(&["config", "--file", &global.display().to_string(), "--unset-all", "include.path", &format!("^{}$", regex::escape(path))])?;
        }
        Ok(())
    }

    /// The machine reaches hosts over SSH by itself: `git@` addresses stay as they are.
    fn own_ssh_key(&self) -> bool {
        let ssh = self.home().join(".ssh");
        let file = std::fs::read_dir(&ssh).is_ok_and(|dir| {
            dir.filter_map(Result::ok).any(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.starts_with("id_") && !name.ends_with(".pub")
            })
        });
        let named = || std::fs::read_to_string(ssh.join("config")).map(|t| t.to_lowercase()).is_ok_and(|t| t.contains("identityfile") || t.contains("identityagent"));
        // A server's deploy key (`folders::deploy_key`), which it has cloned with.
        let deploy = || self.data.join("ssh").join("id_ed25519").exists();
        // Keys only an agent has; it fails when there are none.
        let agent = || self.home.is_none() && self.command("ssh-add").is_some_and(|mut c| output(c.arg("-l"), "").is_ok());
        file || named() || deploy() || agent()
    }

    fn logins_text(&self, saved: &Saved, ssh: bool) -> String {
        let mut out = String::from("# Written by winfer: the git logins a paired machine gave this one.\n# They change with it and leave when the two are unpaired.\n");
        for r in &saved.received {
            let file = slashed(&self.login_file(&r.url));
            // Only ever answers: git can't change or drop the login by a failed attempt.
            let helper = quoted(&format!("!f() {{ [ \"$1\" != get ] || cat '{}'; }}; f", file.replace('\'', r"'\''")));
            let mut urls = vec![r.url.clone()];
            if r.url == "https://github.com" {
                urls.push("https://gist.github.com".into());
            }
            for url in urls {
                // The empty one: for this host no other helper is asked.
                out += &format!("[credential \"{url}\"]\n\thelper =\n\thelper = {helper}\n");
                if !ssh && let Some(host) = url.strip_prefix("https://").filter(|h| !h.contains(':')) {
                    out += &format!("[url \"{url}/\"]\n\tinsteadOf = git@{host}:\n\tinsteadOf = ssh://git@{host}/\n");
                }
            }
        }
        out
    }
}

fn identity_text(i: &Identity) -> String {
    format!("# Written by winfer: the name and e-mail for commits a paired machine gave this one.\n# What you set yourself counts instead.\n[user]\n\tname = {}\n\temail = {}\n", quoted(&i.name), quoted(&i.email))
}

/// A path as git's configs have it.
fn slashed(path: &Path) -> String {
    let path = path.display().to_string();
    if cfg!(windows) { path.replace('\\', "/") } else { path }
}

fn include_text(path: &str) -> String {
    format!("[include]\n\tpath = {}\n", quoted(path))
}

/// A git config that includes `path` before or after all it has. (`git config --add` would put it
/// wherever another include already is.)
fn with_include(config: &[u8], path: &str, top: bool) -> Vec<u8> {
    let include = include_text(path);
    if top {
        // Git takes a byte order mark only at the very start.
        let start = if config.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
        return [&config[..start], include.as_bytes(), &config[start..]].concat();
    }
    let end: &[u8] = if config.is_empty() || config.ends_with(b"\n") { b"" } else { b"\n" };
    [config, end, include.as_bytes()].concat()
}

/// The config as it was before `with_include`; `None` when that part has changed since (git puts
/// the user's next include into it), which is for git to sort out.
fn without_include(config: &[u8], path: &str) -> Option<Vec<u8>> {
    let include = include_text(path);
    let at = config.windows(include.len()).position(|w| w == include.as_bytes())?;
    let (before, after) = (&config[..at], &config[at + include.len()..]);
    let next = after.split(|b| *b == b'\n').map(<[u8]>::trim_ascii).find(|l| !l.is_empty() && !l.starts_with(b"#") && !l.starts_with(b";"));
    next.is_none_or(|l| l.starts_with(b"[")).then(|| [before, after].concat())
}

/// Changes a git config the way git does: whoever makes its `.lock` file may write, and that file
/// takes its place. False when `change` has nothing to write.
fn edit_config(path: &Path, change: impl FnOnce(&[u8]) -> Option<Vec<u8>>) -> Result<bool, String> {
    // A link (settings kept in a dotfiles folder) stays one.
    let path = &path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    let mut lock = path.as_os_str().to_os_string();
    lock.push(".lock");
    let lock = PathBuf::from(lock);
    let end = Instant::now() + Duration::from_secs(1);
    let mut file = loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(file) => break file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(format!("{}: another program is changing it", path.display())),
            Err(e) => return Err(fail(e)),
        }
    };
    let write = || -> std::io::Result<bool> {
        let old = match std::fs::read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            old => old?,
        };
        let Some(new) = change(&old) else { return Ok(false) };
        file.write_all(&new)?;
        if let Ok(meta) = std::fs::metadata(path) {
            std::fs::set_permissions(&lock, meta.permissions())?;
        }
        std::fs::rename(&lock, path)?;
        Ok(true)
    };
    let done = write();
    drop(file);
    if !matches!(done, Ok(true)) {
        let _ = std::fs::remove_file(&lock);
    }
    done.map_err(fail)
}

/// A value in a git config, whatever is in it.
fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The web address of the host a remote is on: `git@host:a/b`, `ssh://git@host/a`, `https://host/a`.
fn web_url(remote: &str) -> Option<String> {
    let r = remote.trim();
    if r.starts_with("http://") || r.starts_with("https://") {
        return clean_url(r);
    }
    let host = match r.strip_prefix("ssh://") {
        Some(rest) => rest.split('/').next()?.rsplit('@').next()?.split(':').next()?,
        None if r.contains("://") => return None,
        // Not a path: a `:` before any `/`. One with a single letter before it is a Windows drive.
        None => r.split_once(':').map(|(h, _)| h).filter(|h| !h.contains(['/', '\\']) && h.len() > 1)?.rsplit('@').next()?,
    };
    // An alias from ~/.ssh/config has no dot.
    host.contains('.').then(|| clean_url(&format!("https://{host}")))?
}

/// A host's entry in gh's `hosts.yml`. Kept as its lines (the first names the host), so what's in
/// it besides the accounts stays as it is.
struct GhHost {
    name: String,
    lines: Vec<String>,
}

/// One of the accounts a host has under `users:`, and which of the host's lines are about it.
struct GhAccount {
    name: String,
    /// `None`: it's in the system's keychain.
    token: Option<String>,
    at: std::ops::Range<usize>,
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

impl GhHost {
    fn new(login: &Login) -> GhHost {
        let (host, user, token) = (host(&login.url), yaml(&login.user), yaml(&login.secret));
        let lines = [format!("{host}:"), "    users:".into(), format!("        {user}:"), format!("            oauth_token: {token}"), "    git_protocol: https".into(), format!("    oauth_token: {token}"), format!("    user: {user}")];
        GhHost { name: host.into(), lines: lines.into() }
    }

    /// How far in the host's own keys are; those further in belong to its accounts.
    fn depth(&self) -> usize {
        self.lines.iter().skip(1).find(|l| !l.trim().is_empty()).map_or(4, |l| indent(l))
    }

    fn line(&self, key: &str) -> Option<usize> {
        let depth = self.depth();
        (1..self.lines.len()).find(|&i| indent(&self.lines[i]) == depth && self.lines[i].trim_start().strip_prefix(key).is_some_and(|rest| rest.starts_with(':')))
    }

    fn get(&self, key: &str) -> Option<String> {
        gh_value(&self.lines[self.line(key)?], key)
    }

    fn set(&mut self, key: &str, value: Option<&str>) {
        let line = value.map(|v| format!("{}{key}: {}", " ".repeat(self.depth()), yaml(v)));
        match (self.line(key), line) {
            (Some(i), Some(line)) => self.lines[i] = line,
            (Some(i), None) => drop(self.lines.remove(i)),
            (None, Some(line)) => self.lines.push(line),
            (None, None) => {}
        }
    }

    fn accounts(&self) -> Vec<GhAccount> {
        let Some(users) = self.line("users") else { return Vec::new() };
        let inside: Vec<usize> = (users + 1..self.lines.len()).take_while(|&i| self.lines[i].trim().is_empty() || indent(&self.lines[i]) > self.depth()).filter(|&i| !self.lines[i].trim().is_empty()).collect();
        let Some(depth) = inside.first().map(|&i| indent(&self.lines[i])) else { return Vec::new() };
        let end = inside.last().map_or(users, |i| i + 1);
        let starts: Vec<usize> = inside.into_iter().filter(|&i| indent(&self.lines[i]) == depth && !self.lines[i].trim_start().starts_with('#')).collect();
        let ends = starts.iter().skip(1).copied().chain([end]);
        starts
            .iter()
            .zip(ends)
            .map(|(&at, end)| GhAccount {
                name: self.lines[at].split(':').next().unwrap_or_default().trim().trim_matches(['"', '\'']).to_string(),
                token: self.lines[at + 1..end].iter().find_map(|l| gh_value(l, "oauth_token")),
                at: at..end,
            })
            .collect()
    }

    /// The account signed in with this token.
    fn account(&self, token: &str) -> Option<GhAccount> {
        self.accounts().into_iter().find(|a| a.token.as_deref() == Some(token))
    }

    /// gh uses the account with this token.
    fn active(&self, token: &str) -> bool {
        match self.get("oauth_token") {
            Some(t) => t == token,
            None => self.account(token).is_some_and(|a| self.get("user").is_some_and(|u| u == a.name)),
        }
    }

    fn has(&self, token: &str) -> bool {
        self.active(token) || self.account(token).is_some()
    }

    fn drop_account(&mut self, token: &str) {
        if let Some(a) = self.account(token) {
            self.lines.drain(a.at);
        }
        if self.accounts().is_empty()
            && let Some(users) = self.line("users")
        {
            self.lines.remove(users);
        }
    }

    fn add_account(&mut self, login: &Login) {
        let depth = self.depth();
        let each = self.accounts().first().map_or(depth * 2, |a| indent(&self.lines[a.at.start]));
        let users = self.line("users").unwrap_or_else(|| {
            self.lines.insert(1, format!("{}users:", " ".repeat(depth)));
            1
        });
        let lines = [format!("{}{}:", " ".repeat(each), yaml(&login.user)), format!("{}oauth_token: {}", " ".repeat(each + depth), yaml(&login.secret))];
        self.lines.splice(users + 1..users + 1, lines);
    }
}

fn gh_entries(text: &str) -> Vec<GhHost> {
    let mut hosts: Vec<GhHost> = Vec::new();
    for line in text.lines() {
        let top = !line.is_empty() && !line.starts_with([' ', '\t', '#']);
        if top || hosts.is_empty() {
            let name = if top { line.split_once(": ").map_or(line.trim_end().trim_end_matches(':'), |(k, _)| k) } else { "" };
            hosts.push(GhHost { name: name.trim_matches(['"', '\'']).to_string(), lines: Vec::new() });
        }
        if let Some(host) = hosts.last_mut() {
            host.lines.push(line.to_string());
        }
    }
    hosts
}

fn gh_text(hosts: &[GhHost]) -> String {
    hosts.iter().flat_map(|h| &h.lines).map(|l| format!("{l}\n")).collect()
}

fn gh_value(line: &str, key: &str) -> Option<String> {
    let v = line.trim().strip_prefix(key)?.strip_prefix(':')?.trim().trim_matches(['"', '\'']);
    (!v.is_empty()).then(|| v.to_string())
}

/// Host, active user and, when it's kept there, the token of each account in `hosts.yml`.
fn gh_accounts(text: &str) -> Vec<(String, String, Option<String>)> {
    gh_entries(text).into_iter().filter_map(|h| Some((h.get("user")?, h.get("oauth_token"), h.name))).map(|(user, token, host)| (host, user, token)).collect()
}

/// `hosts.yml` with `login` in it, and whether it is; `None` when the host has only accounts that
/// aren't from us (`before`: the token we wrote last).
fn gh_with(text: &str, login: &Login, before: Option<&str>) -> Option<(String, bool)> {
    let host = host(&login.url);
    let mut hosts = gh_entries(text);
    // What `gh auth logout` leaves; gh would see nothing that comes after it.
    hosts.retain(|h| h.name != "{}");
    if let Some(i) = hosts.iter().position(|h| h.name == host) {
        let entry = &mut hosts[i];
        let before = before.filter(|b| entry.has(b))?;
        let active = entry.active(before);
        entry.drop_account(before);
        let others = entry.accounts();
        if others.iter().any(|a| a.name == login.user) || (!active && entry.get("user").is_some_and(|u| u == login.user)) {
            // The machine's user signed in to that account themselves.
            return Some((gh_without(text, host, before)?, false));
        }
        if !active || !others.is_empty() {
            entry.add_account(login);
            if active {
                entry.set("user", Some(&login.user));
                entry.set("oauth_token", Some(&login.secret));
            }
            return Some((gh_text(&hosts), true));
        }
        hosts.remove(i);
    }
    hosts.push(GhHost::new(login));
    Some((gh_text(&hosts), true))
}

/// The account that takes over when the one we signed in with `secret` goes, if gh uses that now.
fn gh_next(text: &str, host: &str, secret: &str) -> Option<GhAccount> {
    let entry = gh_entries(text).into_iter().find(|h| h.name == host && h.active(secret))?;
    entry.accounts().into_iter().find(|a| a.token.as_deref() != Some(secret))
}

/// `hosts.yml` without the account we signed in with `secret`; `None` when it isn't there.
fn gh_without(text: &str, host: &str, secret: &str) -> Option<String> {
    let next = gh_next(text, host, secret);
    let mut hosts = gh_entries(text);
    let i = hosts.iter().position(|h| h.name == host && h.has(secret))?;
    let active = hosts[i].active(secret);
    hosts[i].drop_account(secret);
    match next {
        Some(next) => {
            hosts[i].set("user", Some(&next.name));
            hosts[i].set("oauth_token", next.token.as_deref());
        }
        None if active => drop(hosts.remove(i)),
        None => {}
    }
    Some(gh_text(&hosts))
}

/// A plain word as it is, anything YAML could read as something else in quotes.
fn yaml(s: &str) -> String {
    let plain = s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !matches!(s.to_lowercase().as_str(), "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n");
    if plain { s.to_string() } else { serde_json::to_string(s).unwrap_or_default() }
}

/// Runs a command to its end (or `TIMEOUT`) and returns what it printed. What it says when it
/// fails is git's or gh's own message, never a secret.
fn output(cmd: &mut Command, input: &str) -> Result<String, String> {
    use std::io::Read;
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let read = |from: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut f) = from {
                let _ = f.read_to_string(&mut text);
            }
            text
        })
    };
    let out = read(child.stdout.take().map(|s| Box::new(s) as _));
    let err = read(child.stderr.take().map(|s| Box::new(s) as _));
    let end = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("it took too long".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if status.success() {
        return Ok(out.join().unwrap_or_default());
    }
    let said = err.join().unwrap_or_default();
    Err(said.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("it failed").trim().to_string())
}

/// Writes a file only its owner can read, whole or not at all.
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    // A link (settings kept in a dotfiles folder) stays one.
    let path = &path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    // A name of its own per writer, so two never write into the same one.
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&tmp).and_then(|mut f| f.write_all(text.as_bytes())).map_err(fail)?;
    std::fs::rename(&tmp, path).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str) -> Place {
        let root = std::env::temp_dir().join(format!("winfer-git-logins-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        Place { data: root.join("it's data"), home: Some(root.join("home")) }
    }

    fn login(url: &str, user: &str, secret: &str) -> Login {
        Login { url: url.into(), user: user.into(), secret: secret.into(), gh: url == "https://github.com" }
    }

    fn msg(logins: &[Login], all: bool) -> Value {
        json!({"t": "git.login", "logins": logins, "all": all, "name": "Ann \"A\" Bee; #1", "email": "ann@example.com"})
    }

    fn fill(p: &Place, url: &str) -> Option<(String, String)> {
        p.from_helper(url).map(|l| (l.user, l.secret))
    }

    fn gitconfig(p: &Place) -> String {
        std::fs::read_to_string(p.home().join(".gitconfig")).unwrap()
    }

    /// What's in the folder with the logins.
    fn files(p: &Place) -> usize {
        std::fs::read_dir(p.dir()).map_or(0, Iterator::count)
    }

    #[test]
    fn hosts_come_from_every_kind_of_remote() {
        for (remote, want) in [
            ("https://github.com/a/b.git", Some("https://github.com")),
            ("https://me@GitLab.example.com:8443/a/b", Some("https://gitlab.example.com:8443")),
            ("http://127.0.0.1:3000/a/b", Some("http://127.0.0.1:3000")),
            ("git@github.com:a/b.git", Some("https://github.com")),
            ("ssh://git@github.com/a/b.git", Some("https://github.com")),
            ("ssh://git@git.example.com:2222/a/b.git", Some("https://git.example.com")),
            ("work:a/b.git", None),
            ("/srv/git/a.git", None),
            ("../a.git", None),
            ("C:/code/a.git", None),
            ("file:///srv/a.git", None),
            ("", None),
        ] {
            assert_eq!(web_url(remote).as_deref(), want, "{remote}");
        }
    }

    #[test]
    fn a_login_that_could_change_a_file_is_refused() {
        assert!(login("https://github.com/x?y", "a", "b").checked().is_some_and(|l| l.url == "https://github.com"));
        for bad in [
            login("https://a\"]\n.com", "a", "b"),
            login("ssh://github.com", "a", "b"),
            login("file:///etc/passwd", "a", "b"),
            login("https://github.com", "a\npassword=x", "b"),
            login("https://github.com", "", "b"),
            login("https://github.com", "a", ""),
            login("https://github.com", "a", "b\nc"),
        ] {
            assert!(bad.clone().checked().is_none(), "{bad:?}");
        }
        assert_eq!(format!("{:?}", login("https://github.com", "a", "hunter2")), "Login(https://github.com as a)");
    }

    #[test]
    fn git_and_gh_use_a_login_until_it_leaves() {
        let p = place("use");
        assert_eq!(fill(&p, "https://github.com"), None);
        std::fs::write(p.home().join(".gitconfig"), "[alias]\n\tst = status\n").unwrap();
        let two = [login("https://github.com", "octo-cat", "gho_one"), login("http://127.0.0.1:3000", "ann", "p'a\"ss $HOME\\")];
        assert_eq!(p.take("mac", &msg(&two, true)).unwrap().len(), 2);
        assert_eq!(fill(&p, "https://github.com"), Some(("octo-cat".into(), "gho_one".into())));
        assert_eq!(fill(&p, "https://gist.github.com"), Some(("octo-cat".into(), "gho_one".into())));
        assert_eq!(fill(&p, "http://127.0.0.1:3000"), Some(("ann".into(), "p'a\"ss $HOME\\".into())));
        assert_eq!(fill(&p, "https://gitlab.com"), None);
        assert_eq!(p.setting("user.name").as_deref(), Some("Ann \"A\" Bee; #1"));
        assert_eq!(p.setting("alias.st").as_deref(), Some("status"));
        // `git@github.com:` goes over HTTPS: no SSH key here.
        assert_eq!(p.git(&["ls-remote", "--get-url", "git@github.com:a/b.git"]).unwrap().trim(), "https://github.com/a/b.git");
        assert_eq!(gh_accounts(&std::fs::read_to_string(p.gh_hosts()).unwrap()), [("github.com".into(), "octo-cat".into(), Some("gho_one".into()))]);
        #[cfg(unix)]
        for file in [p.login_file("https://github.com"), p.config(), p.gh_hosts()] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "{}", file.display());
        }
        // Not this machine's own: never passed on.
        assert!(p.find(&[]).is_empty());

        // A renewed token replaces that one and leaves the other.
        p.take("mac", &json!({"logins": [login("https://github.com", "octo-cat", "gho_two")]})).unwrap();
        assert_eq!(fill(&p, "https://github.com"), Some(("octo-cat".into(), "gho_two".into())));
        assert!(fill(&p, "http://127.0.0.1:3000").is_some());
        let hosts = std::fs::read_to_string(p.gh_hosts()).unwrap();
        assert!(hosts.contains("gho_two") && !hosts.contains("gho_one"), "{hosts}");
        // The name and e-mail before everything else, the logins after it.
        let config = gitconfig(&p);
        assert_eq!(config.matches("path =").count(), 2, "{config}");
        let at = |what: &str| config.find(what).unwrap();
        assert!(at("git/identity") < at("[alias]") && at("[alias]") < at("git/config"), "{config}");

        // The whole list again, without one: it goes.
        p.take("mac", &msg(&two[..1], true)).unwrap();
        assert_eq!(fill(&p, "http://127.0.0.1:3000"), None);
        assert!(!p.login_file("http://127.0.0.1:3000").exists());

        // Still paired: nothing changes. Unpaired: as it was before.
        p.retain(&["mac".into()]);
        assert!(fill(&p, "https://github.com").is_some());
        p.retain(&["phone".into()]);
        assert_eq!(fill(&p, "https://github.com"), None);
        assert_eq!(gitconfig(&p), "[alias]\n\tst = status\n");
        assert_eq!(std::fs::read_to_string(p.gh_hosts()).unwrap(), "");
        assert_eq!(files(&p), 0);
        assert_eq!(p.setting("user.name"), None);
    }

    #[test]
    fn what_the_machine_has_itself_stays() {
        let p = place("own");
        std::fs::write(p.home().join(".gitconfig"), "[user]\n\tname = Own\n\temail = own@example.com\n").unwrap();
        std::fs::create_dir_all(p.home().join(".ssh")).unwrap();
        std::fs::write(p.home().join(".ssh/id_ed25519"), "key").unwrap();
        let own = "github.com:\n    users:\n        own:\n    git_protocol: ssh\n    user: own\n";
        std::fs::create_dir_all(p.gh_hosts().parent().unwrap()).unwrap();
        std::fs::write(p.gh_hosts(), own).unwrap();
        p.take("mac", &msg(&[login("https://github.com", "octocat", "gho_one")], true)).unwrap();
        // Git uses the login it was given; the rest is the machine's own.
        assert_eq!(fill(&p, "https://github.com"), Some(("octocat".into(), "gho_one".into())));
        assert_eq!(p.setting("user.name").as_deref(), Some("Own"));
        assert_eq!(p.git(&["ls-remote", "--get-url", "git@github.com:a/b.git"]).unwrap().trim(), "git@github.com:a/b.git");
        assert_eq!(std::fs::read_to_string(p.gh_hosts()).unwrap(), own);
        // Taken back by the machine it came from.
        p.take("mac", &json!({"logins": [], "all": true})).unwrap();
        assert_eq!(fill(&p, "https://github.com"), None);
        assert_eq!(std::fs::read_to_string(p.gh_hosts()).unwrap(), own);
        assert_eq!(gitconfig(&p), "[user]\n\tname = Own\n\temail = own@example.com\n");
    }

    #[test]
    fn what_the_user_sets_counts_more_than_the_name_that_came_along() {
        let p = place("name");
        let work = p.home().join("work");
        p.git(&["init", "-q", &work.display().to_string()]).unwrap();
        std::fs::write(p.home().join("work.config"), "[user]\n\tname = Work\n").unwrap();
        let own = "# mine\n[user]\n\tsigningkey = abc\n[includeIf \"gitdir:~/work/\"]\n\tpath = work.config\n";
        std::fs::write(p.home().join(".gitconfig"), own).unwrap();
        p.take("mac", &msg(&[login("https://github.com", "octocat", "gho_one")], true)).unwrap();
        assert_eq!(p.setting("user.name").as_deref(), Some("Ann \"A\" Bee; #1"));
        // For one folder, set before; for all, set after.
        assert_eq!(p.git(&["-C", &work.display().to_string(), "config", "user.name"]).unwrap().trim(), "Work");
        p.git(&["config", "--global", "user.name", "Owner"]).unwrap();
        assert_eq!(p.setting("user.name").as_deref(), Some("Owner"));
        p.git(&["config", "--global", "--unset", "user.name"]).unwrap();
        p.retain(&[]);
        assert_eq!(gitconfig(&p), own);

        // Both files git may read: the name goes to the start of the first, the logins to the end of the last.
        let first = p.home().join(".config/git/config");
        std::fs::create_dir_all(first.parent().unwrap()).unwrap();
        std::fs::write(&first, "[includeIf \"gitdir:~/work/\"]\n\tpath = ../../work.config\n").unwrap();
        std::fs::write(p.home().join(".gitconfig"), "[alias]\n\tst = status").unwrap();
        p.take("mac", &msg(&[login("https://github.com", "octocat", "gho_one")], true)).unwrap();
        assert_eq!(p.git(&["-C", &work.display().to_string(), "config", "user.name"]).unwrap().trim(), "Work");
        assert!(gitconfig(&p).starts_with("[alias]\n\tst = status\n[include]\n"), "{}", gitconfig(&p));
        p.retain(&[]);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "[includeIf \"gitdir:~/work/\"]\n\tpath = ../../work.config\n");
        assert_eq!(gitconfig(&p), "[alias]\n\tst = status\n");
    }

    #[test]
    fn the_users_own_includes_stay() {
        let p = place("includes");
        std::fs::write(p.home().join(".gitconfig"), b"\xef\xbb\xbf[include]\n\tpath = mine\n").unwrap();
        std::fs::write(p.home().join("mine"), "[alias]\n\tst = status\n").unwrap();
        std::fs::write(p.home().join("later"), "[alias]\n\tci = commit\n").unwrap();
        p.take("mac", &msg(&[login("https://github.com", "octocat", "gho_one")], true)).unwrap();
        assert_eq!(fill(&p, "https://github.com"), Some(("octocat".into(), "gho_one".into())));
        // Git puts this one into the section with ours.
        p.git(&["config", "--global", "--add", "include.path", "later"]).unwrap();
        p.retain(&[]);
        assert_eq!((p.setting("alias.st").as_deref(), p.setting("alias.ci").as_deref()), (Some("status"), Some("commit")));
        let left = p.git(&["config", "--global", "--get-all", "include.path"]).unwrap();
        assert_eq!(left.lines().collect::<Vec<_>>(), ["mine", "later"]);
    }

    #[test]
    fn nothing_stays_when_a_login_cant_be_put_in_place() {
        let p = place("locked");
        let own = "[credential \"https://github.com\"]\n\thelper = \"!f() { echo username=own; echo password=mine; }; f\"\n";
        std::fs::write(p.home().join(".gitconfig"), own).unwrap();
        let lock = p.home().join(".gitconfig.lock");
        let one = msg(&[login("https://github.com", "octocat", "gho_one")], true);
        std::fs::write(&lock, "").unwrap();
        let said = p.take("mac", &one).unwrap_err();
        assert!(said.contains("another program is changing it"), "{said}");
        assert_eq!((files(&p), p.load()), (0, Saved::default()));
        assert_eq!(std::fs::read_to_string(p.gh_hosts()).unwrap(), "");
        assert_eq!(fill(&p, "https://github.com"), Some(("own".into(), "mine".into())));

        // Unpaired while it's locked: the line stays, but no longer leads anywhere.
        std::fs::remove_file(&lock).unwrap();
        p.take("mac", &one).unwrap();
        assert_eq!(fill(&p, "https://github.com"), Some(("octocat".into(), "gho_one".into())));
        std::fs::write(&lock, "").unwrap();
        p.retain(&[]);
        assert_eq!((files(&p), p.load()), (0, Saved::default()));
        assert_eq!(fill(&p, "https://github.com"), Some(("own".into(), "mine".into())));
        assert_eq!(p.setting("user.name"), None);
        // Used again by the next login.
        std::fs::remove_file(&lock).unwrap();
        p.take("mac", &one).unwrap();
        assert_eq!(gitconfig(&p).matches("path =").count(), 2);
        p.retain(&[]);
        assert_eq!(gitconfig(&p), own);
    }

    #[test]
    fn hosts_reached_over_ssh_stay_that_way() {
        for (name, file, text, own) in [
            ("none", "home/.ssh/known_hosts", "", false),
            ("public", "home/.ssh/id_ed25519.pub", "", false),
            ("key", "home/.ssh/id_ed25519", "", true),
            ("named", "home/.ssh/config", "Host *\n  IdentityFile ~/keys/a\n", true),
            ("agent", "home/.ssh/config", "Host *\n  IdentityAgent \"~/agent.sock\"\n", true),
            ("deploy", "it's data/ssh/id_ed25519", "", true),
        ] {
            let p = place(&format!("ssh-{name}"));
            let file = p.data.parent().unwrap().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
            assert_eq!(p.own_ssh_key(), own, "{name}");
        }
    }

    #[test]
    fn the_last_machine_to_give_a_login_owns_it() {
        let p = place("two");
        p.take("a", &msg(&[login("https://github.com", "ann", "one")], true)).unwrap();
        p.take("b", &msg(&[login("https://github.com", "bob", "two")], true)).unwrap();
        p.retain(&["b".into()]);
        assert_eq!(fill(&p, "https://github.com"), Some(("bob".into(), "two".into())));
        p.retain(&[]);
        assert_eq!(fill(&p, "https://github.com"), None);
        assert!(p.take("a", &json!({"logins": [{"url": "nonsense", "user": "a", "secret": "b"}]})).is_err());
        assert!(p.take("a", &json!({"logins": "x"})).is_err());
    }

    #[test]
    fn logins_here_come_from_gh_and_from_gits_helper() {
        let p = place("find");
        let repo = p.home().join("repo");
        p.git(&["init", "-q", &repo.display().to_string()]).unwrap();
        for (name, url) in [("origin", "git@git.example.com:a/b.git"), ("other", "https://nothing.example.com/a")] {
            p.git(&["-C", &repo.display().to_string(), "remote", "add", name, url]).unwrap();
        }
        std::fs::write(p.home().join(".gitconfig"), "[credential \"https://git.example.com\"]\n\thelper = \"!f() { echo username=ann; echo password=pat; }; f\"\n").unwrap();
        std::fs::create_dir_all(p.gh_hosts().parent().unwrap()).unwrap();
        std::fs::write(p.gh_hosts(), "github.com:\n    users:\n        second:\n            oauth_token: gho_other\n        octocat:\n            oauth_token: gho_x\n    oauth_token: gho_x\n    user: octocat\n").unwrap();
        let found = p.find(&[repo.display().to_string(), "/nowhere".into()]);
        assert_eq!(found, [Login { gh: false, ..login("https://git.example.com", "ann", "pat") }, login("https://github.com", "octocat", "gho_x")]);
    }

    #[test]
    fn another_machines_login_isnt_passed_on() {
        let p = place("on");
        std::fs::write(p.home().join(".gitconfig"), "[credential \"https://github.com\"]\n\thelper = \"!f() { echo username=ann; echo password=new; }; f\"\n").unwrap();
        let old = login("https://github.com", "ann", "old");
        p.save(&Saved { given: vec![Given::new("b", &old, old.fingerprint())], ..Default::default() }).unwrap();
        assert_eq!(p.renewals(), [("b".to_string(), vec![login("https://github.com", "ann", "new")])]);
        p.take("c", &msg(&[login("https://github.com", "cee", "theirs")], true)).unwrap();
        assert_eq!(fill(&p, "https://github.com"), Some(("cee".into(), "theirs".into())));
        assert!(p.renewals().is_empty());
        p.retain(&["b".into()]);
        assert_eq!(p.renewals().len(), 1);
    }

    #[test]
    fn a_login_counts_as_given_once_its_there() {
        let (gh, lab) = (login("https://github.com", "ann", "one"), login("https://gitlab.com", "ann", "two"));
        let both = [gh.clone(), lab.clone()];
        let mut given = vec![Given::new("b", &gh, gh.fingerprint())];
        note_sending(&mut given, "a", &both);
        note_sending(&mut given, "a", &both);
        assert_eq!(given.iter().map(|g| (g.peer.as_str(), g.confirmed())).collect::<Vec<_>>(), [("b", true), ("a", false), ("a", false)]);
        // No answer: they go again until there is one.
        assert_eq!(changed(&given, &both), [("a".to_string(), both.to_vec())]);
        note_renewed(&mut given, "a", &both);
        assert!(changed(&given, &both).is_empty() && given.iter().all(Given::confirmed));
        // A renewed one that machine couldn't use: once more, then it's forgotten.
        note_refused(&mut given, "a", &both[..1]);
        assert_eq!(changed(&given, &both), [("a".to_string(), vec![gh.clone()])]);
        note_refused(&mut given, "a", &both[..1]);
        assert_eq!(given.iter().map(|g| (g.peer.as_str(), g.url.as_str())).collect::<Vec<_>>(), [("b", "https://github.com"), ("a", "https://gitlab.com")]);
        // Taken back while a renewed one was on its way: not back in the list.
        note_renewed(&mut given, "a", &both[..1]);
        assert_eq!(given.len(), 2);
    }

    #[test]
    fn only_changed_logins_go_again() {
        let (gh, lab) = (login("https://github.com", "ann", "one"), login("https://gitlab.com", "ann", "two"));
        let given = |peer: &str, l: &Login| Given::new(peer, l, l.fingerprint());
        let all = [given("a", &gh), given("a", &lab), given("b", &lab)];
        assert!(changed(&all, &[gh.clone(), lab.clone()]).is_empty());
        // One that can't be read now isn't in the list, and isn't taken away.
        assert!(changed(&all, &[]).is_empty());
        let new = login("https://github.com", "ann", "three");
        assert_eq!(changed(&all, &[new.clone(), lab]), [("a".to_string(), vec![new])]);
    }

    #[test]
    fn ghs_other_hosts_stay_as_they_are() {
        let text = "# mine\nghe.example.com:\n    user: ann\n    oauth_token: x\ngithub.com:\n    user: octocat\n    oauth_token: gho_old\n";
        let new = login("https://github.com", "123", "gho_new");
        assert_eq!(gh_with(text, &new, None), None);
        let (out, signed_in) = gh_with(text, &new, Some("gho_old")).unwrap();
        assert!(signed_in);
        assert!(out.starts_with("# mine\nghe.example.com:\n    user: ann\n    oauth_token: x\ngithub.com:\n"), "{out}");
        assert!(out.contains("user: \"123\"") && !out.contains("gho_old"), "{out}");
        assert_eq!(gh_accounts(&out)[1], ("github.com".into(), "123".into(), Some("gho_new".into())));
        assert_eq!(gh_without(&out, "github.com", "else"), None);
        assert_eq!(gh_without(&out, "github.com", "gho_new").unwrap(), "# mine\nghe.example.com:\n    user: ann\n    oauth_token: x\n");
        // Signed out everywhere, gh leaves this, and reads nothing that comes after it.
        assert!(gh_with("{}\n", &new, None).unwrap().0.starts_with("github.com:\n"));
    }

    #[test]
    fn an_account_added_to_ours_in_gh_stays() {
        let own = |active: &str, token: &str| format!("github.com:\n    git_protocol: ssh\n    users:\n        octocat:\n            oauth_token: gho_ours\n        own:\n            oauth_token: gho_own\n            git_protocol: ssh\n    user: {active}\n    oauth_token: {token}\nghe.example.com:\n    user: ann\n");
        let left = "github.com:\n    git_protocol: ssh\n    users:\n        own:\n            oauth_token: gho_own\n            git_protocol: ssh\n    user: own\n    oauth_token: gho_own\nghe.example.com:\n    user: ann\n";
        let user = |text: &str| gh_accounts(text).swap_remove(0);
        for (active, token) in [("own", "gho_own"), ("octocat", "gho_ours")] {
            let text = own(active, token);
            assert_eq!(gh_without(&text, "github.com", "gho_ours").unwrap(), left, "{active}");
            // A renewed token, and another account on the machine it came from.
            for name in ["octocat", "hubot"] {
                let (out, signed_in) = gh_with(&text, &login("https://github.com", name, "gho_new"), Some("gho_ours")).unwrap();
                let want = if active == "own" { ("own", "gho_own") } else { (name, "gho_new") };
                assert_eq!(user(&out), ("github.com".into(), want.0.into(), Some(want.1.into())), "{out}");
                assert!(signed_in && !out.contains("gho_ours"), "{out}");
                assert_eq!(gh_without(&out, "github.com", "gho_new").unwrap(), left, "{out}");
            }
            // The very account the machine's user has: theirs stays, ours goes.
            assert_eq!(gh_with(&text, &login("https://github.com", "own", "gho_new"), Some("gho_ours")), Some((left.to_string(), false)));
        }
        // Their token is in the system's keychain.
        let kept = "github.com:\n    users:\n        own:\n        octocat:\n            oauth_token: gho_ours\n    oauth_token: gho_ours\n    user: octocat\n";
        assert_eq!(gh_next(kept, "github.com", "gho_ours").map(|a| (a.name, a.token)), Some(("own".into(), None)));
        assert_eq!(gh_without(kept, "github.com", "gho_ours").unwrap(), "github.com:\n    users:\n        own:\n    user: own\n");
        // Signed in by a gh that knows one account per host only.
        let older = "github.com:\n    users:\n        octocat:\n            oauth_token: gho_ours\n    oauth_token: gho_own\n    user: own\n";
        assert_eq!(gh_without(older, "github.com", "gho_ours").unwrap(), "github.com:\n    oauth_token: gho_own\n    user: own\n");
        assert_eq!(gh_with(older, &login("https://github.com", "octocat", "gho_new"), Some("gho_ours")).unwrap().0, older.replace("gho_ours", "gho_new"));
    }
}
