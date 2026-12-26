//! Git logins shared with paired machines: a desktop gives a machine the logins it uses for git
//! itself (`git.login`), so agents there can clone, fetch, push and open pull requests.
//!
//! What goes: for each host the active account of the GitHub CLI, else what git's credential
//! helper answers for the hosts of this machine's repositories, and the name and e-mail for
//! commits. Never an SSH key.
//!
//! Where it lands: one file per host (0600) in winfer's data folder and a git config of its own,
//! which the machine's `~/.gitconfig` includes. Repositories reached as `git@host:` go over HTTPS
//! there, unless that machine has SSH keys of its own. The GitHub CLI is signed in as well, unless
//! it already is. Everything leaves with the pairing (`retain_peers`).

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
    pub fp: String,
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

/// Another machine took these logins: they're kept in step from now on. None: it gave them back.
pub fn gave(peer: &str, logins: &[Login]) {
    let _guard = LOCK.lock();
    let me = here();
    let mut saved = me.load();
    saved.given.retain(|g| g.peer != peer);
    saved.given.extend(logins.iter().map(|l| Given { peer: peer.into(), url: l.url.clone(), user: l.user.clone(), fp: l.fingerprint() }));
    me.save(&saved);
}

/// `git.login` from a paired machine: puts its logins in place here. Only from one of the user's
/// computers: a server (or a phone) has no say in which login git uses.
pub fn on_login(peer: &str, msg: &Value) -> Value {
    let computer = crate::connect::get().is_some_and(|c| c.peers().iter().any(|p| p.peer_id == peer && p.kind == Kind::Desktop));
    if !computer {
        return json!({"t": "ack", "ok": false, "error": "Only a paired computer can give its git logins."});
    }
    let _guard = LOCK.lock();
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

/// Now and then: logins that changed here (a renewed token, another account) go to the machines
/// that have them. One that can't be read right now stays as it is there. `send` returns false
/// when the machine isn't reachable (tried again next time).
pub fn tick(send: impl Fn(&str, Value) -> bool) {
    let given = given();
    if given.is_empty() {
        return;
    }
    let me = here();
    let gh = me.gh_logins();
    let urls: BTreeSet<&str> = given.iter().map(|g| g.url.as_str()).collect();
    let now: Vec<Login> = urls.into_iter().filter_map(|url| gh.iter().find(|l| l.url == url).cloned().or_else(|| me.from_helper(url))).collect();
    for (peer, logins) in changed(&given, &now) {
        if !send(&peer, json!({"t": "git.login", "logins": logins})) {
            continue;
        }
        let _guard = LOCK.lock();
        let mut saved = me.load();
        for l in &logins {
            for g in saved.given.iter_mut().filter(|g| g.peer == peer && g.url == l.url) {
                g.user = l.user.clone();
                g.fp = l.fingerprint();
            }
        }
        me.save(&saved);
    }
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

    fn save(&self, saved: &Saved) {
        if let Err(e) = write_private(&self.state(), &serde_json::to_string_pretty(saved).unwrap_or_default()) {
            eprintln!("git logins: {e}");
        }
    }

    fn dir(&self) -> PathBuf {
        self.data.join("git")
    }

    /// The git config with the logins, which the user's own includes.
    fn config(&self) -> PathBuf {
        self.dir().join("config")
    }

    fn login_file(&self, url: &str) -> PathBuf {
        let name: String = url.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        self.dir().join(name)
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
        let mut saved = self.load();
        if msg["all"] == true {
            let gone: Vec<Received> = saved.received.iter().filter(|r| r.peer == peer && !logins.iter().any(|l| l.url == r.url)).cloned().collect();
            self.drop_logins(&mut saved, &gone);
        }
        if logins.is_empty() {
            if msg["logins"].as_array().is_some_and(|l| !l.is_empty()) {
                return Err("Those logins can't be used here.".into());
            }
            saved.identity = saved.identity.filter(|i| i.peer != peer);
            self.apply(&saved)?;
            self.save(&saved);
            return Ok(Vec::new());
        }
        self.command("git").ok_or("git isn't installed there.")?;
        for l in &logins {
            let file = self.login_file(&l.url);
            let before = std::fs::read_to_string(&file).ok().and_then(|t| t.lines().find_map(|l| l.strip_prefix("password=").map(str::to_string)));
            write_private(&file, &format!("username={}\npassword={}\n", l.user, l.secret))?;
            let gh = l.gh && self.gh_sign_in(l, before.as_deref());
            saved.received.retain(|r| r.url != l.url);
            saved.received.push(Received { peer: peer.into(), url: l.url.clone(), user: l.user.clone(), gh });
        }
        let field = |k: &str| msg[k].as_str().map(str::trim).filter(|v| !v.is_empty() && !v.chars().any(char::is_control)).map(str::to_string);
        if let (Some(name), Some(email)) = (field("name"), field("email"))
            && (saved.identity.is_some() || (self.setting("user.name").is_none() && self.setting("user.email").is_none()))
        {
            saved.identity = Some(Identity { peer: peer.into(), name, email });
        }
        self.apply(&saved)?;
        self.save(&saved);
        Ok(logins.into_iter().map(|l| l.url).collect())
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
        self.save(&saved);
    }

    fn drop_logins(&self, saved: &mut Saved, gone: &[Received]) {
        for r in gone {
            let file = self.login_file(&r.url);
            let secret = std::fs::read_to_string(&file).ok().and_then(|t| t.lines().find_map(|l| l.strip_prefix("password=").map(str::to_string)));
            if r.gh
                && let Some(secret) = secret
                && let Ok(text) = std::fs::read_to_string(self.gh_hosts())
                && let Some(left) = gh_without(&text, host(&r.url), &secret)
            {
                let _ = write_private(&self.gh_hosts(), &left);
            }
            let _ = std::fs::remove_file(file);
            saved.received.retain(|x| x != r);
        }
    }

    /// Signs the GitHub CLI in; not when it has an account of its own for that host.
    fn gh_sign_in(&self, login: &Login, before: Option<&str>) -> bool {
        let path = self.gh_hosts();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        gh_with(&text, login, before).is_some_and(|t| write_private(&path, &t).is_ok())
    }

    /// Writes the config for `saved` and has the user's own include it, or takes both away.
    fn apply(&self, saved: &Saved) -> Result<(), String> {
        let config = self.config();
        let path = config.display().to_string();
        let included = self.git(&["config", "--global", "--get-all", "include.path"]).unwrap_or_default().lines().any(|l| l == path);
        if saved.received.is_empty() && saved.identity.is_none() {
            if included {
                self.git(&["config", "--global", "--unset-all", "include.path", &format!("^{}$", regex::escape(&path))])?;
            }
            let _ = std::fs::remove_file(config);
            return Ok(());
        }
        write_private(&config, &self.config_text(saved, own_ssh_key(&self.home())))?;
        if !included {
            self.git(&["config", "--global", "--add", "include.path", &path])?;
        }
        Ok(())
    }

    fn config_text(&self, saved: &Saved, ssh: bool) -> String {
        let mut out = String::from("# Written by winfer: the git logins a paired machine gave this one.\n# They change with it and leave when the two are unpaired.\n");
        for r in &saved.received {
            let file = self.login_file(&r.url).display().to_string();
            let file = if cfg!(windows) { file.replace('\\', "/") } else { file };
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
        if let Some(i) = &saved.identity {
            out += &format!("[user]\n\tname = {}\n\temail = {}\n", quoted(&i.name), quoted(&i.email));
        }
        out
    }
}

/// A value in a git config, whatever is in it.
fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The machine's user has an SSH key of their own: `git@` addresses stay as they are.
fn own_ssh_key(home: &Path) -> bool {
    let Ok(dir) = std::fs::read_dir(home.join(".ssh")) else { return false };
    dir.filter_map(Result::ok).any(|e| {
        let name = e.file_name().to_string_lossy().to_string();
        name.starts_with("id_") && !name.ends_with(".pub")
    }) || std::fs::read_to_string(home.join(".ssh/config")).is_ok_and(|t| t.to_lowercase().contains("identityfile"))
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

/// A host's entry in gh's `hosts.yml`: its name and all of its lines.
fn gh_blocks(text: &str) -> Vec<(String, String)> {
    let mut blocks: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let top = !line.is_empty() && !line.starts_with([' ', '\t', '#']);
        if top || blocks.is_empty() {
            let name = if top { line.split_once(": ").map_or(line.trim_end().trim_end_matches(':'), |(k, _)| k) } else { "" };
            blocks.push((name.trim_matches(['"', '\'']).to_string(), String::new()));
        }
        if let Some((_, lines)) = blocks.last_mut() {
            *lines += line;
            lines.push('\n');
        }
    }
    blocks
}

fn gh_value(line: &str, key: &str) -> Option<String> {
    let v = line.trim().strip_prefix(key)?.strip_prefix(':')?.trim().trim_matches(['"', '\'']);
    (!v.is_empty()).then(|| v.to_string())
}

/// Host, active user and, when it's kept there, the token of each account in `hosts.yml`.
fn gh_accounts(text: &str) -> Vec<(String, String, Option<String>)> {
    gh_blocks(text)
        .into_iter()
        .filter_map(|(host, lines)| {
            // The host's own keys are one level in; those further in belong to its other accounts.
            let indent = lines.lines().skip(1).find(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len())?;
            let own = |key: &str| lines.lines().skip(1).filter(|l| l.len() - l.trim_start().len() == indent).find_map(|l| gh_value(l, key));
            Some((host, own("user")?, own("oauth_token")))
        })
        .collect()
}

/// `hosts.yml` signed in with `login`; `None` when the host has an account that isn't from us
/// (`before`: the token we wrote last).
fn gh_with(text: &str, login: &Login, before: Option<&str>) -> Option<String> {
    let host = host(&login.url);
    let mut out = String::new();
    for (name, lines) in gh_blocks(text) {
        if name != host {
            out += &lines;
        } else if !before.is_some_and(|b| lines.contains(b)) {
            return None;
        }
    }
    let (user, token) = (yaml(&login.user), yaml(&login.secret));
    out += &format!("{host}:\n    users:\n        {user}:\n            oauth_token: {token}\n    git_protocol: https\n    oauth_token: {token}\n    user: {user}\n");
    Some(out)
}

/// `hosts.yml` without the host we signed in with `secret`; `None` when it's someone else's.
fn gh_without(text: &str, host: &str, secret: &str) -> Option<String> {
    let blocks = gh_blocks(text);
    blocks.iter().any(|(n, lines)| n == host && lines.contains(secret)).then(|| blocks.into_iter().filter(|(n, _)| n != host).map(|(_, lines)| lines).collect())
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
        assert_eq!(std::fs::read_to_string(p.home().join(".gitconfig")).unwrap().matches("path =").count(), 1);

        // The whole list again, without one: it goes.
        p.take("mac", &msg(&two[..1], true)).unwrap();
        assert_eq!(fill(&p, "http://127.0.0.1:3000"), None);
        assert!(!p.login_file("http://127.0.0.1:3000").exists());

        // Still paired: nothing changes. Unpaired: as it was before.
        p.retain(&["mac".into()]);
        assert!(fill(&p, "https://github.com").is_some());
        p.retain(&["phone".into()]);
        assert_eq!(fill(&p, "https://github.com"), None);
        assert_eq!(std::fs::read_to_string(p.home().join(".gitconfig")).unwrap(), "[alias]\n\tst = status\n");
        assert_eq!(std::fs::read_to_string(p.gh_hosts()).unwrap(), "");
        assert_eq!(std::fs::read_dir(p.dir()).unwrap().count(), 0);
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
        assert_eq!(std::fs::read_to_string(p.home().join(".gitconfig")).unwrap(), "[user]\n\tname = Own\n\temail = own@example.com\n");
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
    fn only_changed_logins_go_again() {
        let (gh, lab) = (login("https://github.com", "ann", "one"), login("https://gitlab.com", "ann", "two"));
        let given = |peer: &str, l: &Login| Given { peer: peer.into(), url: l.url.clone(), user: l.user.clone(), fp: l.fingerprint() };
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
        let out = gh_with(text, &new, Some("gho_old")).unwrap();
        assert!(out.starts_with("# mine\nghe.example.com:\n    user: ann\n    oauth_token: x\ngithub.com:\n"), "{out}");
        assert!(out.contains("user: \"123\"") && !out.contains("gho_old"), "{out}");
        assert_eq!(gh_accounts(&out)[1], ("github.com".into(), "123".into(), Some("gho_new".into())));
        assert_eq!(gh_without(&out, "github.com", "else"), None);
        assert_eq!(gh_without(&out, "github.com", "gho_new").unwrap(), "# mine\nghe.example.com:\n    user: ann\n    oauth_token: x\n");
    }
}
