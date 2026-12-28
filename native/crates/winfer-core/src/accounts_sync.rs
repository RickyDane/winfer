//! Agent sign-ins shared between paired machines (headless H4): a desktop pushes an account's
//! sign-in to a server (`account.push`), and from then on the two are linked. Claude and Codex
//! rotate their refresh tokens, so whichever side refreshes sends the new sign-in to the other
//! (`account.sync`); otherwise each would sign the other out.
//!
//! Antigravity's (Google's) refresh token stays the same when it's used, on any number of machines:
//! each copy renews its own hourly access token, and only a new sign-in goes to the other side
//! ([`fingerprint`]).
//!
//! A sign-in travels as named parts: Claude `credentials` (the OAuth JSON Claude Code keeps in the
//! macOS Keychain or `.credentials.json`) and `account` (its `oauthAccount` record); Codex `auth`
//! (`auth.json`); Antigravity `oauth` (its token file, which is also what it keeps in the system
//! keyring for the default sign-in).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use winfer_backend::accounts;

pub type Parts = BTreeMap<String, String>;

/// A pushed account and the other machine's copy of it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub peer: String,
    pub local: String,
    pub remote: String,
    pub provider: String,
    /// Fingerprint of the sign-in both sides last had.
    pub fp: String,
    /// The other machine pushed it here (rather than this one pushing it there).
    #[serde(default)]
    pub received: bool,
    /// This machine's copy is signed out, as last told to the other one.
    #[serde(default)]
    pub out_here: bool,
    /// The other machine's copy is signed out (it said so): push again to fix.
    #[serde(default)]
    pub out_there: bool,
}

static LINKS: Mutex<Option<Vec<Link>>> = Mutex::new(None);

fn links_path() -> PathBuf {
    crate::backend::data_dir().join("account-links.json")
}

fn with_links<R>(f: impl FnOnce(&mut Vec<Link>) -> R) -> R {
    let mut guard = LINKS.lock().unwrap();
    let links = guard.get_or_insert_with(|| std::fs::read_to_string(links_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default());
    let before = links.clone();
    let out = f(links);
    if *links != before {
        let _ = std::fs::write(links_path(), serde_json::to_string_pretty(links).unwrap_or_default());
    }
    out
}

pub fn links() -> Vec<Link> {
    with_links(|l| l.clone())
}

/// Forgets the links with machines no longer paired. A server also signs out of what they
/// pushed to it: their sign-ins leave with them.
pub fn retain_peers(paired: &[String]) {
    let gone: Vec<Link> = links().into_iter().filter(|l| !paired.contains(&l.peer)).collect();
    if gone.is_empty() {
        return;
    }
    with_links(|l| l.retain(|x| paired.contains(&x.peer)));
    if crate::backend::profile().server {
        for link in gone.iter().filter(|l| l.received) {
            sign_out(&link.local);
        }
    }
}

/// Removes an account's sign-in here: the account itself, or the default account's credentials.
fn sign_out(id: &str) {
    if id != accounts::default_id(accounts::provider_of(id)) {
        let _ = accounts::accounts_remove(id.to_string());
        return;
    }
    let Some(dir) = accounts::dir(id) else { return };
    if accounts::provider_of(id) == "agy" {
        if let Some(file) = accounts::agy_token_file(id) {
            let _ = std::fs::remove_file(file);
        }
        agy_keyring_clear();
        return;
    }
    for file in [".credentials.json", "auth.json"] {
        let _ = std::fs::remove_file(dir.join(file));
    }
    #[cfg(target_os = "macos")]
    if accounts::provider_of(id) == "claude" {
        let _ = std::process::Command::new("security").args(["delete-generic-password", "-s", &claude_service(id, &dir)]).output();
    }
}

/// Tells whether a sign-in is another one than before. Antigravity's by its refresh token alone:
/// its access token changes every hour on each machine, which is no news to the other.
pub fn fingerprint(parts: &Parts) -> String {
    let mut h = Sha256::new();
    for (k, v) in parts {
        let oauth = (k == "oauth").then(|| accounts::agy_parse(v)).flatten();
        let v = oauth.as_ref().and_then(|o| o["token"]["refresh_token"].as_str()).unwrap_or(v);
        h.update((k.len() as u32).to_be_bytes());
        h.update(k.as_bytes());
        h.update((v.len() as u32).to_be_bytes());
        h.update(v.as_bytes());
    }
    h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect()
}


/// The Keychain item Claude Code keeps an account's sign-in in (macOS).
#[cfg(target_os = "macos")]
fn claude_service(id: &str, dir: &Path) -> String {
    if accounts::overridden(id) {
        let hash = Sha256::digest(dir.to_string_lossy().as_bytes());
        format!("Claude Code-credentials-{}", &hash.iter().map(|b| format!("{b:02x}")).collect::<String>()[..8])
    } else {
        "Claude Code-credentials".into()
    }
}

#[cfg(target_os = "macos")]
fn keychain_read(service: &str) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service, "-w"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

/// Writes the item as Claude Code does, through `security -i` so the secret isn't on a command line,
/// preserving the existing Keychain item's `acct` attribute when updating.
#[cfg(target_os = "macos")]
fn keychain_write(service: &str, secret: &str) -> Result<(), String> {
    crate::usage_auth::keychain_write_secret(service, None, secret)
}

/// go-keyring's (and so Antigravity's) form of a secret.
fn go_keyring(secret: &str) -> String {
    use base64::Engine as _;
    format!("go-keyring-base64:{}", base64::engine::general_purpose::STANDARD.encode(secret))
}

/// Replaces the default Antigravity sign-in in the system keyring. The secret goes in on stdin.
#[cfg(target_os = "macos")]
fn agy_keyring_write(secret: &str) -> Result<(), String> {
    crate::usage_auth::keychain_write_secret("gemini", Some("antigravity"), &go_keyring(secret))
}

#[cfg(target_os = "linux")]
fn agy_keyring_write(secret: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("secret-tool").args(["store", "--label=gemini", "service", "gemini", "username", "antigravity"])
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
    child.stdin.take().ok_or("no stdin")?.write_all(go_keyring(secret).as_bytes()).map_err(|e| e.to_string())?;
    if child.wait().is_ok_and(|s| s.success()) { Ok(()) } else { Err("The keyring didn't take the sign-in.".into()) }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn agy_keyring_write(_: &str) -> Result<(), String> {
    Err("The keyring can't be written here.".into())
}

fn agy_keyring_clear() {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/security").args(["delete-generic-password", "-s", "gemini", "-a", "antigravity"]).output();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("secret-tool").args(["clear", "service", "gemini", "username", "antigravity"]).output();
}

/// The token file's text in a pushed Antigravity sign-in, only what agy itself keeps in it.
fn agy_text(parts: &Parts) -> Result<String, String> {
    let v = accounts::agy_parse(parts.get("oauth").ok_or("no Antigravity sign-in in it")?).ok_or("a broken Antigravity sign-in")?;
    let kept: serde_json::Map<String, Value> = ["token", "auth_method", "id_token_email"].iter().filter(|k| !v[**k].is_null()).map(|k| (k.to_string(), v[*k].clone())).collect();
    Ok(Value::Object(kept).to_string())
}

/// This machine's sign-in for an account.
pub fn read(id: &str) -> Result<Parts, String> {
    let dir = accounts::dir(id).ok_or_else(|| format!("unknown account {id}"))?;
    let mut parts = Parts::new();
    match accounts::provider_of(id) {
        "claude" => {
            #[cfg(target_os = "macos")]
            let keychain = keychain_read(&claude_service(id, &dir));
            #[cfg(not(target_os = "macos"))]
            let keychain: Option<String> = None;
            let creds = keychain.or_else(|| std::fs::read_to_string(dir.join(".credentials.json")).ok()).ok_or("Not signed in to Claude Code on this account.")?;
            serde_json::from_str::<Value>(&creds).map_err(|_| "Claude Code's sign-in isn't readable.")?;
            parts.insert("credentials".into(), creds);
            let record = accounts::claude_record(id).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok());
            if let Some(account) = record.map(|r| r["oauthAccount"].clone()).filter(|a| a.is_object()) {
                parts.insert("account".into(), account.to_string());
            }
        }
        "codex" => {
            let auth = std::fs::read_to_string(dir.join("auth.json")).map_err(|_| "Not signed in to Codex on this account.")?;
            parts.insert("auth".into(), auth);
        }
        "agy" => {
            let v = accounts::agy_sign_in(id).ok_or("Not signed in to Antigravity on this account.")?;
            parts.insert("oauth".into(), v.to_string());
        }
        other => return Err(format!("{other} sign-ins can't be shared")),
    }
    Ok(parts)
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("winfer-tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// Puts a sign-in in place for an account on this machine.
pub fn write(id: &str, parts: &Parts) -> Result<(), String> {
    let dir = accounts::dir(id).ok_or_else(|| format!("unknown account {id}"))?;
    match accounts::provider_of(id) {
        "claude" => {
            let creds = parts.get("credentials").ok_or("no Claude sign-in in it")?;
            serde_json::from_str::<Value>(creds).map_err(|_| "a broken Claude sign-in")?;
            #[cfg(target_os = "macos")]
            keychain_write(&claude_service(id, &dir), creds)?;
            #[cfg(not(target_os = "macos"))]
            write_private(&dir.join(".credentials.json"), creds)?;
            // Claude Code's record: signed in as that account, its first-run setup done.
            if let Some(path) = accounts::claude_record(id) {
                let mut record: Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
                if let Some(account) = parts.get("account").and_then(|a| serde_json::from_str::<Value>(a).ok()) {
                    record["oauthAccount"] = account;
                }
                record["hasCompletedOnboarding"] = json!(true);
                if record.get("theme").is_none() {
                    record["theme"] = json!("dark");
                }
                write_private(&path, &serde_json::to_string_pretty(&record).unwrap_or_default())?;
            }
        }
        "codex" => write_private(&dir.join("auth.json"), parts.get("auth").ok_or("no Codex sign-in in it")?)?,
        "agy" => {
            let text = agy_text(parts)?;
            // agy asks the keyring first for its default sign-in: a one there has to go, too.
            if id == accounts::default_id("agy") && winfer_backend::usage::agy_keyring().is_some() {
                agy_keyring_write(&text)?;
            }
            write_private(&accounts::agy_token_file(id).ok_or("unknown account")?, &text)?;
        }
        other => return Err(format!("{other} sign-ins can't be shared")),
    }
    // Signed in now, whatever its agent said before.
    accounts::clear_signed_out(id);
    Ok(())
}

/// Who a sign-in belongs to, from its parts: Claude's account and organisation (one person can
/// have a personal and a team plan), Codex's email and ChatGPT account, Antigravity's Google
/// account. None when it doesn't say.
pub fn identity(provider: &str, parts: &Parts) -> Option<String> {
    match provider {
        "claude" => claude_identity(&serde_json::from_str(parts.get("account")?).ok()?),
        "codex" => codex_identity(&serde_json::from_str(parts.get("auth")?).ok()?),
        "agy" => agy_identity(accounts::agy_parse(parts.get("oauth")?)?["id_token_email"].as_str()?),
        _ => None,
    }
}

fn agy_identity(email: &str) -> Option<String> {
    Some(email.trim().to_lowercase()).filter(|e| !e.is_empty())
}

fn claude_identity(account: &Value) -> Option<String> {
    let s = |k: &str| account[k].as_str().map(str::trim).filter(|v| !v.is_empty());
    let who = s("accountUuid").or_else(|| s("emailAddress"))?;
    Some(format!("{who}/{}", s("organizationUuid").unwrap_or_default()))
}

fn codex_identity(auth: &Value) -> Option<String> {
    use base64::Engine as _;
    let email = auth["tokens"]["id_token"].as_str().and_then(|t| t.split('.').nth(1)).and_then(|p| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p.trim_end_matches('=')).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|c| c["email"].as_str().map(str::to_string));
    let account = auth["tokens"]["account_id"].as_str().map(str::to_string);
    if email.is_none() && account.is_none() {
        return None;
    }
    Some(format!("{}/{}", email.unwrap_or_default(), account.unwrap_or_default()))
}

/// Who this machine's account is signed in as, from its files (no Keychain prompt).
fn identity_here(id: &str) -> Option<String> {
    match accounts::provider_of(id) {
        "claude" => claude_identity(&serde_json::from_str::<Value>(&std::fs::read_to_string(accounts::claude_record(id)?).ok()?).ok()?["oauthAccount"]),
        "codex" => codex_identity(&serde_json::from_str(&std::fs::read_to_string(accounts::dir(id)?.join("auth.json")).ok()?).ok()?),
        "agy" => agy_identity(&accounts::email(id)?),
        _ => None,
    }
}

/// [`identity_here`], hashed: lets a paired machine tell whether it has the same sign-in without
/// being told whose it is (`usage.get {limits}`). Blocks (reads the sign-in's files).
pub fn who(id: &str) -> Option<String> {
    let who = identity_here(id)?;
    Some(Sha256::digest(format!("{}\n{who}", accounts::provider_of(id))).iter().map(|b| format!("{b:02x}")).collect())
}

/// [`who`] of each signed-in account, by its id.
pub fn who_of(accounts: &[crate::usage::Account]) -> std::collections::HashMap<String, String> {
    accounts.iter().filter(|a| a.signed_in).filter_map(|a| Some((a.id.clone(), who(&a.id)?))).collect()
}

/// This machine's accounts that can be pushed to `peer`, in failover order: signed in, and not
/// a copy `peer` pushed here (that one is kept in step already).
pub fn shareable(peer: &str) -> Vec<String> {
    let received: Vec<String> = links().into_iter().filter(|l| l.peer == peer && l.received).map(|l| l.local).collect();
    accounts::accounts_list().into_iter().filter(|e| e.signed_in && !received.contains(&e.account.id)).map(|e| e.account.id).filter(|id| read(id).is_ok()).collect()
}

/// The account a pushed sign-in goes to here: one already signed in as the same person (so
/// pushing again, or to a machine signed in itself, doesn't add duplicates), else the agent's
/// default one while it has no sign-in, else a new account (so failover can use both).
fn target_for(peer: &str, provider: &str, label: &str, who: Option<&str>) -> Result<String, String> {
    let list = accounts::accounts_list();
    // Not one that machine already links to another of its accounts (both the same person).
    let linked: Vec<String> = links().into_iter().filter(|l| l.peer == peer).map(|l| l.local).collect();
    if let Some(who) = who
        && let Some(e) = list.iter().find(|e| e.account.provider == provider && !linked.contains(&e.account.id) && identity_here(&e.account.id).as_deref() == Some(who))
    {
        return Ok(e.account.id.clone());
    }
    let default = accounts::default_id(provider);
    if !list.iter().any(|e| e.account.id == default && e.signed_in) && read(&default).is_err() {
        return Ok(default);
    }
    accounts::accounts_add(provider.to_string(), label.to_string()).map(|a| a.id)
}

/// The sign-in in an `account.push`, refused before an account is made for it if it's no use.
fn pushed_parts(provider: &str, msg: &Value) -> Result<Parts, String> {
    let parts: Parts = serde_json::from_value(msg["parts"].clone()).unwrap_or_default();
    if !accounts::PROVIDERS.contains(&provider) || parts.is_empty() {
        return Err("That sign-in can't be used here.".into());
    }
    if provider == "agy" {
        agy_text(&parts)?;
    }
    Ok(parts)
}

/// `account.push` from a paired machine: puts the sign-in here and links the two. The reply's
/// `accountId` is this machine's account.
pub fn on_push(peer: &str, msg: &Value) -> Value {
    let provider = msg["provider"].as_str().unwrap_or_default();
    let remote = msg["accountId"].as_str().unwrap_or_default().to_string();
    let label = msg["label"].as_str().unwrap_or("Pushed").to_string();
    let parts = match pushed_parts(provider, msg) {
        Ok(parts) => parts,
        Err(e) => return json!({"t": "ack", "ok": false, "error": e}),
    };
    // Pushed again: the same account here.
    let existing = with_links(|l| l.iter().find(|x| x.peer == peer && x.remote == remote).map(|x| x.local.clone()));
    let who = identity(provider, &parts);
    let local = match existing.map(Ok).unwrap_or_else(|| target_for(peer, provider, &label, who.as_deref())) {
        Ok(id) => id,
        Err(e) => return json!({"t": "ack", "ok": false, "error": e}),
    };
    if let Err(e) = write(&local, &parts) {
        return json!({"t": "ack", "ok": false, "error": e});
    }
    let fp = fingerprint(&parts);
    with_links(|l| {
        l.retain(|x| !(x.peer == peer && x.remote == remote));
        l.push(Link { peer: peer.into(), local: local.clone(), remote, provider: provider.into(), fp, received: true, out_here: false, out_there: false });
    });
    json!({"t": "ack", "ok": true, "accountId": local, "label": accounts::label(&local)})
}

/// The `account.push` message for one of this machine's accounts.
pub fn push_message(id: &str) -> Result<(Value, String), String> {
    let parts = read(id)?;
    let fp = fingerprint(&parts);
    Ok((json!({"t": "account.push", "provider": accounts::provider_of(id), "accountId": id, "label": accounts::label(id), "parts": parts}), fp))
}

/// The other machine took a push: link the two.
pub fn pushed(peer: &str, local: &str, remote: &str, fp: &str) {
    with_links(|l| {
        l.retain(|x| !(x.peer == peer && x.local == local));
        l.push(Link { peer: peer.into(), local: local.into(), remote: remote.into(), provider: accounts::provider_of(local).into(), fp: fp.into(), received: false, out_here: false, out_there: false });
    });
}

/// `account.sync`: the other machine refreshed a linked sign-in. Returns the local account id
/// when credentials were updated so callers can clear auth-expired state and refresh usage.
pub fn on_sync(peer: &str, msg: &Value) -> Option<String> {
    let id = msg["accountId"].as_str().unwrap_or_default();
    let parts: Parts = serde_json::from_value(msg["parts"].clone()).unwrap_or_default();
    let link = links().into_iter().find(|x| x.peer == peer && x.local == id)?;
    let fp = fingerprint(&parts);
    if fp == link.fp {
        return None;
    }
    match write(id, &parts) {
        Ok(()) => {
            with_links(|l| {
                if let Some(x) = l.iter_mut().find(|x| x.peer == peer && x.local == id) {
                    x.fp = fp;
                }
            });
            Some(id.to_string())
        }
        Err(e) => {
            eprintln!("account sync {id}: {e}");
            None
        }
    }
}

/// `account.state`: the other machine's copy of a linked sign-in is signed out (or back).
pub fn on_state(peer: &str, msg: &Value) {
    let id = msg["accountId"].as_str().unwrap_or_default();
    let out = msg["signedOut"] == true;
    with_links(|l| {
        if let Some(x) = l.iter_mut().find(|x| x.peer == peer && x.local == id) {
            x.out_there = out;
        }
    });
}

/// Every half minute or so: linked sign-ins that changed here (a refresh) go to the other side,
/// and so does a copy here that's signed out (or signed in again). `send` returns false when the
/// machine isn't reachable (tried again next time).
pub fn tick(send: impl Fn(&str, Value) -> bool) {
    for link in links() {
        let parts = read(&link.local);
        let out = parts.is_err();
        if out != link.out_here && send(&link.peer, json!({"t": "account.state", "accountId": link.remote, "signedOut": out})) {
            with_links(|l| {
                if let Some(x) = l.iter_mut().find(|x| x.peer == link.peer && x.local == link.local) {
                    x.out_here = out;
                }
            });
        }
        let Ok(parts) = parts else { continue };
        let fp = fingerprint(&parts);
        if fp != link.fp && send(&link.peer, json!({"t": "account.sync", "accountId": link.remote, "parts": parts})) {
            with_links(|l| {
                if let Some(x) = l.iter_mut().find(|x| x.peer == link.peer && x.local == link.local) {
                    x.fp = fp.clone();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_follow_the_content() {
        let mut a = Parts::new();
        a.insert("auth".into(), "{\"x\":1}".into());
        let mut b = a.clone();
        assert_eq!(fingerprint(&a), fingerprint(&b));
        b.insert("auth".into(), "{\"x\":2}".into());
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }

    #[test]
    fn identities_tell_people_and_plans_apart() {
        use base64::Engine as _;
        let claude = |org: &str| Parts::from([("account".into(), json!({"accountUuid": "u1", "emailAddress": "a@b.c", "organizationUuid": org}).to_string())]);
        assert_eq!(identity("claude", &claude("o1")), identity("claude", &claude("o1")));
        assert_ne!(identity("claude", &claude("o1")), identity("claude", &claude("o2")));
        assert_eq!(identity("claude", &Parts::from([("credentials".into(), "{}".into())])), None);
        let jwt = format!("h.{}.s", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"email":"a@b.c"}"#));
        let codex = Parts::from([("auth".into(), json!({"tokens": {"id_token": jwt, "account_id": "acc"}}).to_string())]);
        assert_eq!(identity("codex", &codex).as_deref(), Some("a@b.c/acc"));
        assert_eq!(identity("agy", &agy("r", "t")).as_deref(), Some("a@b.c"));
        assert_eq!(identity("agy", &Parts::from([("oauth".into(), json!({"token": {"refresh_token": "r"}}).to_string())])), None);
    }

    fn agy(refresh: &str, access: &str) -> Parts {
        let v = json!({"token": {"access_token": access, "refresh_token": refresh, "expiry": "2026-12-28T11:00:00Z", "token_type": "Bearer"}, "auth_method": "consumer", "id_token_email": "A@b.c"});
        Parts::from([("oauth".into(), v.to_string())])
    }

    #[test]
    fn an_antigravity_copy_is_only_news_when_signed_in_again() {
        // Each machine renews its own access token; sending those would only overwrite each other's.
        assert_eq!(fingerprint(&agy("r1", "monday")), fingerprint(&agy("r1", "tuesday")));
        assert_ne!(fingerprint(&agy("r1", "monday")), fingerprint(&agy("r2", "monday")));
        // Claude's and Codex's refresh tokens change with every renewal: all of it counts.
        let codex = |t: &str| Parts::from([("auth".into(), json!({"token": {"refresh_token": "r", "access_token": t}}).to_string())]);
        assert_ne!(fingerprint(&codex("a")), fingerprint(&codex("b")));
    }

    #[test]
    fn a_pushed_sign_in_is_checked_before_it_is_used() {
        let push = |provider: &str, parts: Value| pushed_parts(provider, &json!({"parts": parts}));
        assert!(push("agy", json!(agy("r", "t"))).is_ok());
        assert!(push("codex", json!({"auth": "{}"})).is_ok());
        for bad in [json!({}), json!(null), json!("x"), json!({"oauth": 1}), json!({"oauth": ""}), json!({"oauth": "{"}), json!({"oauth": "[]"}), json!({"auth": "{}"}), json!({"oauth": "{\"token\":{\"access_token\":\"t\"}}"}), json!({"oauth": "{\"token\":{\"refresh_token\":\" \"}}"})] {
            assert!(push("agy", bad.clone()).is_err(), "{bad}");
        }
        assert!(push("opencode", json!({"oauth": "{}"})).is_err());
        // Only what agy keeps is written, and it reads back as the same sign-in.
        let mut v: Value = serde_json::from_str(&agy("r", "t")["oauth"]).unwrap();
        v["extra"] = json!("no");
        let text = agy_text(&Parts::from([("oauth".into(), v.to_string())])).unwrap();
        assert!(!text.contains("extra"));
        assert_eq!(fingerprint(&Parts::from([("oauth".into(), text)])), fingerprint(&agy("r", "t")));
    }

    #[test]
    fn the_keyring_form_is_go_keyrings() {
        assert_eq!(go_keyring("{\"a\":1}"), "go-keyring-base64:eyJhIjoxfQ==");
    }
}
