//! Automatic OAuth token renewal for usage polling (`native-gpui` / `winferd`).
//!
//! - **Claude Code**: access tokens expire after ~8 hours while refresh tokens stay valid for
//!   weeks. Idle accounts (overnight or backup accounts in multi-account rotation) therefore
//!   expire constantly until renewed. We renew them using Claude Code's OAuth token endpoint,
//!   coordinating with Claude Code's `.oauth_refresh.lock` directory lock and persisting the
//!   rotated credentials back to the exact store (macOS Keychain or `.credentials.json`) while
//!   preserving every existing field.
//! - **Antigravity (`agy`)**, each account: Google OAuth access tokens expire every hour. When expired and
//!   stored credentials have a refresh token, we fall back to `agy usage --json`, which renews
//!   the Keychain (or the account's file) token through `agy`'s own OAuth flow and returns live quota data.

use crate::usage::{Snapshot, UsageErrorKind, UsageWindow, now_ms};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use winfer_backend::accounts;

const CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_FALLBACK_VERSION: &str = "2.1.347";

/// Wait up to this long when another Claude Code process holds `.oauth_refresh.lock`.
const LOCK_WAIT_MAX: Duration = Duration::from_secs(6);
const LOCK_POLL_STEP: Duration = Duration::from_millis(200);
/// If a foreign `.oauth_refresh.lock` is younger than this, treat it as actively held.
const LOCK_FRESH_SECS: u64 = 60;

/// Per-account in-process mutex so concurrent polls inside winfer never race each other.
static CLAUDE_ACCOUNT_LOCKS: LazyLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
/// Serializes `agy usage --json` fallback calls.
static AGY_REFRESH_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn account_mutex(id: &str) -> Arc<Mutex<()>> {
    let mut map = CLAUDE_ACCOUNT_LOCKS.lock();
    map.entry(id.to_string()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

fn now_i64() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// Parses `expiresAt` / `refreshTokenExpiresAt` (unix ms, unix s, or RFC 3339).
pub(crate) fn parse_timestamp_ms(v: &Value, now: i64) -> Option<i64> {
    if let Some(at) = v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)) {
        return Some(if (1_000_000_000..100_000_000_000).contains(&at) && now >= 100_000_000_000 {
            at * 1000
        } else {
            at
        });
    }
    v.as_str().and_then(parse_rfc3339_ms)
}

/// Minimal RFC 3339 parser (matching `src-tauri/src/usage.rs`, UTC or numeric offset) -> unix ms.
pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date, rest) = s.split_once('T').or_else(|| s.split_once('t')).or_else(|| s.split_once(' '))?;
    let mut dp = date.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: u32 = dp.next()?.parse().ok()?;
    let day: u32 = dp.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (time_part, offset_secs) = if let Some(t) = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z')) {
        (t, 0i64)
    } else if let Some(idx) = rest.rfind(['+', '-']) {
        let (t, off) = rest.split_at(idx);
        let sign = if off.starts_with('-') { -1i64 } else { 1i64 };
        let off = &off[1..];
        let (oh, om) = off.split_once(':').unwrap_or((off.get(..2).unwrap_or("0"), off.get(2..).unwrap_or("0")));
        let secs = (oh.parse::<i64>().ok()? * 3600) + (om.parse::<i64>().ok()? * 60);
        (t, sign * secs)
    } else {
        (rest, 0i64)
    };
    let (hms, frac) = time_part.split_once('.').unwrap_or((time_part, ""));
    let mut tp = hms.split(':');
    let hour: i64 = tp.next()?.parse().ok()?;
    let min: i64 = tp.next()?.parse().ok()?;
    let sec: i64 = tp.next().unwrap_or("0").parse().ok()?;
    let ms: i64 = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).take(3).collect();
        let padded = format!("{digits:0<3}");
        padded.parse().unwrap_or(0)
    };
    let days = days_from_civil(year, month as i64, day as i64);
    let secs = days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs;
    Some(secs * 1000 + ms)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Where a Claude account's credentials JSON currently lives so refreshes write back in place.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StoreLocation {
    #[cfg(target_os = "macos")]
    Keychain { service: String, account: String },
    File(PathBuf),
}

#[derive(Clone, Debug)]
struct StoredCreds {
    location: StoreLocation,
    doc: Value,
}

#[cfg(target_os = "macos")]
fn keychain_service_candidates(id: &str, config: &Path) -> Vec<String> {
    use sha2::{Digest, Sha256};
    let suffix = accounts::overridden(id)
        .then(|| {
            let hash = Sha256::digest(config.to_string_lossy().as_bytes());
            let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
            format!("-{}", &hex[..8])
        })
        .unwrap_or_default();
    if suffix.is_empty() {
        vec!["Claude Code-credentials".into()]
    } else {
        vec![format!("Claude Code-credentials{suffix}"), format!("Claude Code{suffix}-credentials")]
    }
}

/// Parses the `"acct"<blob>="..."` line from `security find-generic-password -s <service>` output.
pub(crate) fn parse_keychain_acct(metadata: &str) -> Option<String> {
    for line in metadata.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("\"acct\"<blob>=") else { continue };
        let rest = rest.trim();
        if let Some(quoted) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            if !quoted.is_empty() {
                return Some(quoted.to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
pub(crate) fn default_keychain_user() -> String {
    if let Ok(u) = std::env::var("USER")
        && !u.trim().is_empty()
    {
        return u.trim().to_string();
    }
    if let Ok(out) = Command::new("/usr/bin/id").arg("-un").stdin(Stdio::null()).stderr(Stdio::null()).output()
        && out.status.success()
    {
        let u = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !u.is_empty() {
            return u;
        }
    }
    "winfer".into()
}

/// Reads the existing `"acct"` attribute of a macOS Keychain generic password item so updates target
/// the exact same entry instead of creating a shadow duplicate under a fallback user name.
#[cfg(target_os = "macos")]
pub(crate) fn keychain_item_account(service: &str) -> Option<String> {
    let out = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_keychain_acct(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(target_os = "macos")]
fn keychain_read_secret(service: &str) -> Option<String> {
    let out = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", service, "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(target_os = "macos")]
pub(crate) fn keychain_write_secret(service: &str, account: Option<&str>, secret: &str) -> Result<(), String> {
    use std::io::Write;
    let acct = account
        .filter(|a| !a.is_empty())
        .map(String::from)
        .or_else(|| keychain_item_account(service))
        .unwrap_or_else(default_keychain_user);
    if acct.contains(['"', '\n', '\r']) || service.contains(['"', '\n', '\r']) {
        return Err("Invalid Keychain item name.".into());
    }
    let hex: String = secret.bytes().map(|b| format!("{b:02x}")).collect();
    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    writeln!(child.stdin.take().ok_or("no stdin")?, "add-generic-password -U -a \"{acct}\" -s \"{service}\" -X {hex}")
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("Keychain: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[cfg(unix)]
fn write_private_file(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("winfer-tmp-{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    let _ = f.sync_all();
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

#[cfg(not(unix))]
fn write_private_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("winfer-tmp-{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

fn read_stored_claude_creds(id: &str, config: &Path) -> Option<StoredCreds> {
    #[cfg(target_os = "macos")]
    {
        for service in keychain_service_candidates(id, config) {
            if let Some(raw) = keychain_read_secret(&service)
                && let Some(doc) = parse_json(&raw)
                && doc.is_object()
            {
                let account = keychain_item_account(&service).unwrap_or_else(default_keychain_user);
                return Some(StoredCreds {
                    location: StoreLocation::Keychain { service, account },
                    doc,
                });
            }
        }
    }
    let file = config.join(".credentials.json");
    let raw = std::fs::read_to_string(&file).ok()?;
    let doc = parse_json(&raw).filter(Value::is_object)?;
    Some(StoredCreds { location: StoreLocation::File(file), doc })
}

fn write_stored_claude_creds(stored: &StoredCreds) -> Result<(), String> {
    let serialized = serde_json::to_string(&stored.doc).map_err(|e| e.to_string())?;
    match &stored.location {
        #[cfg(target_os = "macos")]
        StoreLocation::Keychain { service, account } => keychain_write_secret(service, Some(account), &serialized),
        StoreLocation::File(path) => write_private_file(path, &serialized),
    }
}

fn extract_access_token(doc: &Value) -> Option<String> {
    doc["claudeAiOauth"]["accessToken"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn extract_refresh_token(doc: &Value) -> Option<String> {
    doc["claudeAiOauth"]["refreshToken"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn is_access_token_valid(doc: &Value, now: i64) -> bool {
    let oauth = &doc["claudeAiOauth"];
    extract_access_token(doc).is_some()
        && !parse_timestamp_ms(&oauth["expiresAt"], now).is_some_and(|at| at <= now)
}

fn is_refresh_token_expired(doc: &Value, now: i64) -> bool {
    parse_timestamp_ms(&doc["claudeAiOauth"]["refreshTokenExpiresAt"], now).is_some_and(|at| at <= now)
}

/// Builds the JSON payload for `POST https://platform.claude.com/v1/oauth/token`, preserving the
/// scopes the refresh token was originally granted.
pub(crate) fn build_claude_refresh_body(oauth: &Value, refresh_token: &str) -> Value {
    let scopes: Vec<&str> = oauth["scopes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::trim))
        .filter(|s| !s.is_empty())
        .collect();
    let mut body = json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": CLAUDE_CLIENT_ID,
    });
    if !scopes.is_empty() {
        body["scope"] = json!(scopes.join(" "));
    }
    body
}

/// Merges Anthropic's OAuth token response into the full credentials document without dropping
/// existing keys (`mcpOAuth`, `subscriptionType`, `rateLimitTier`, `accountUuid`, etc.).
pub(crate) fn apply_claude_refresh_response(doc: &Value, resp: &Value, now_ms_val: i64) -> Result<(Value, String), String> {
    let access_token = resp["access_token"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Claude OAuth refresh returned no access_token.".to_string())?
        .to_string();

    let mut updated = doc.clone();
    let Some(root) = updated.as_object_mut() else {
        return Err("Stored Claude credentials are not a JSON object.".into());
    };
    let oauth_entry = root.entry("claudeAiOauth").or_insert_with(|| json!({}));
    if !oauth_entry.is_object() {
        *oauth_entry = json!({});
    }
    let oauth = oauth_entry.as_object_mut().unwrap();
    oauth.insert("accessToken".into(), json!(access_token));

    if let Some(rt) = resp["refresh_token"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        oauth.insert("refreshToken".into(), json!(rt));
    }
    if let Some(expires_in) = resp["expires_in"].as_i64().or_else(|| resp["expires_in"].as_f64().map(|f| f as i64)).filter(|&s| s > 0) {
        oauth.insert("expiresAt".into(), json!(now_ms_val + expires_in * 1000));
    }
    if let Some(rt_expires_in) = resp["refresh_token_expires_in"]
        .as_i64()
        .or_else(|| resp["refresh_token_expires_in"].as_f64().map(|f| f as i64))
        .filter(|&s| s > 0)
    {
        oauth.insert("refreshTokenExpiresAt".into(), json!(now_ms_val + rt_expires_in * 1000));
    }
    if let Some(scope_str) = resp["scope"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        let scopes: Vec<Value> = scope_str.split_whitespace().map(|s| json!(s)).collect();
        if !scopes.is_empty() {
            oauth.insert("scopes".into(), Value::Array(scopes));
        }
    }
    Ok((updated, access_token))
}

/// Cross-process lock coordinating with Claude Code's `.oauth_refresh.lock` directory.
/// Only removes the directory on Drop if THIS guard created it — never steals or deletes a
/// foreign Claude Code lock.
struct RefreshDirLock {
    path: PathBuf,
}

impl Drop for RefreshDirLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

enum LockAcquire {
    Acquired(RefreshDirLock),
    /// Another process held `.oauth_refresh.lock` for the full wait window.
    Busy,
}

fn acquire_claude_refresh_lock(config: &Path, wait_max: Duration) -> LockAcquire {
    let lock_path = config.join(".oauth_refresh.lock");
    let deadline = std::time::Instant::now() + wait_max;
    loop {
        match std::fs::create_dir(&lock_path) {
            Ok(()) => return LockAcquire::Acquired(RefreshDirLock { path: lock_path }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Respect locks held by Claude Code; if one looks abandoned (>60s), wait only briefly
                // and still never delete a lock we didn't create.
                let fresh = std::fs::metadata(&lock_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .is_none_or(|age| age.as_secs() < LOCK_FRESH_SECS);
                if !fresh || std::time::Instant::now() >= deadline {
                    return LockAcquire::Busy;
                }
                std::thread::sleep(LOCK_POLL_STEP);
            }
            // Config directory doesn't exist or isn't writable: don't block refresh on a missing dir.
            Err(_) => return LockAcquire::Busy,
        }
    }
}

/// Claude Code's OAuth token endpoint expects the `claude-cli/<version> (external, cli)`
/// User-Agent (unlike `/api/oauth/usage`, which expects `claude-code/<version>` and 429s
/// `claude-cli` — `platform.claude.com/v1/oauth/token` immediately 429s `claude-code/*`).
fn claude_token_user_agent() -> &'static str {
    static UA: OnceLock<String> = OnceLock::new();
    UA.get_or_init(|| {
        let version = winfer_backend::env::launcher("claude")
            .and_then(|launcher| {
                winfer_backend::env::no_window(
                    Command::new(&launcher.program)
                        .args(&launcher.args)
                        .arg("--version")
                        .env("PATH", winfer_backend::env::path_var())
                        .stdin(Stdio::null())
                        .stderr(Stdio::null()),
                )
                .output()
                .ok()
            })
            .filter(|o| o.status.success())
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .split_whitespace()
                    .find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains('.'))
                    .map(String::from)
            })
            .unwrap_or_else(|| CLAUDE_FALLBACK_VERSION.to_string());
        format!("claude-cli/{version} (external, cli)")
    })
}

fn parse_retry_after_secs(header: Option<&str>) -> Option<u64> {
    header.and_then(|v| v.trim().parse::<u64>().ok()).filter(|&s| s > 0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RefreshOutcome {
    /// We exchanged the refresh token with Anthropic and persisted the new credentials.
    Refreshed,
    /// Another process (Claude Code or `accounts_sync`) already wrote a fresh access token.
    UpdatedExternally,
    /// Token endpoint or local state cannot be renewed without signing in again.
    AuthExpired(String),
    /// Token endpoint rate-limited the refresh request.
    RateLimited { retry_after_secs: Option<u64>, message: String },
    /// Network, 5xx, timeout, or lock contention — keep credentials untouched and retry later.
    Transient(String),
}

fn call_claude_token_endpoint(body: &Value) -> Result<Value, (u16, Option<u64>, Option<Value>)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = agent
        .post(CLAUDE_TOKEN_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", claude_token_user_agent())
        .send_json(body)
        .map_err(|_| (0, None, None))?;
    let status = response.status().as_u16();
    let retry_after = parse_retry_after_secs(response.headers().get("retry-after").and_then(|v| v.to_str().ok()));
    let json_body = response.body_mut().read_json::<Value>().ok();
    if (200..=299).contains(&status) {
        json_body.ok_or((status, retry_after, None))
    } else {
        Err((status, retry_after, json_body))
    }
}

/// Classifies an HTTP failure from `POST /v1/oauth/token` into a structured refresh outcome.
pub(crate) fn classify_token_http_error(status: u16, retry_after_secs: Option<u64>, body: Option<&Value>) -> RefreshOutcome {
    if status == 429 {
        return RefreshOutcome::RateLimited {
            retry_after_secs,
            message: "Claude is limiting sign-in renewals right now; trying again later.".into(),
        };
    }
    if matches!(status, 400 | 401 | 403) {
        let err_code = body.and_then(|b| b["error"].as_str()).unwrap_or("");
        let msg = if err_code == "invalid_grant" || err_code.contains("expired") {
            "Claude sign-in expired. Sign in again in Claude Code, then refresh."
        } else {
            "Claude rejected sign-in renewal. Sign in again in Claude Code, then refresh."
        };
        return RefreshOutcome::AuthExpired(msg.into());
    }
    RefreshOutcome::Transient("Couldn't renew Claude sign-in. Check your connection and try again.".into())
}

/// Checks whether a re-read of credentials shows that another process rotated them while we were
/// waiting or racing on a refresh.
fn credentials_changed_to_valid(re_read: Option<&StoredCreds>, prior_access: Option<&str>, prior_refresh: Option<&str>, now: i64) -> bool {
    let Some(fresh) = re_read else { return false };
    if !is_access_token_valid(&fresh.doc, now) {
        return false;
    }
    let new_access = extract_access_token(&fresh.doc);
    let new_refresh = extract_refresh_token(&fresh.doc);
    new_access.as_deref() != prior_access || new_refresh.as_deref() != prior_refresh
}

/// Reads the current access token of a Claude account (even if near expiry) so callers can detect
/// whether the token changed after a 401/403 failure.
pub(crate) fn current_claude_access_token(account: Option<&str>) -> Option<String> {
    let id = account.map_or_else(|| accounts::default_id("claude"), String::from);
    let config = accounts::dir(&id)?;
    let stored = read_stored_claude_creds(&id, &config)?;
    extract_access_token(&stored.doc)
}

/// Attempts to renew an expired or rejected Claude Code OAuth access token for `account`
/// (`None` = default sign-in).
pub(crate) fn refresh_claude_account(account: Option<&str>, failed_access_token: Option<&str>) -> RefreshOutcome {
    if let Err(msg) = winfer_backend::net_lock::check_cloud("the usage meters") {
        return RefreshOutcome::Transient(msg);
    }
    let id = account.map_or_else(|| accounts::default_id("claude"), String::from);
    let Some(config) = accounts::dir(&id) else {
        return RefreshOutcome::AuthExpired("Claude sign-in unavailable. Sign in through Claude Code, then refresh.".into());
    };

    // Quick check before taking any cross-process lock: if there are no stored credentials at all
    // (unsigned-in account or env-only token), do nothing and touch no files.
    let Some(initial) = read_stored_claude_creds(&id, &config) else {
        return RefreshOutcome::AuthExpired("Claude sign-in unavailable or expired. Sign in through Claude Code, then refresh.".into());
    };
    if extract_refresh_token(&initial.doc).is_none() {
        return RefreshOutcome::AuthExpired("Claude sign-in expired. Sign in again in Claude Code, then refresh.".into());
    }

    let lock_arc = account_mutex(&id);
    let _in_proc = lock_arc.lock();

    let _dir_lock = match acquire_claude_refresh_lock(&config, LOCK_WAIT_MAX) {
        LockAcquire::Acquired(guard) => guard,
        LockAcquire::Busy => {
            // Another Claude Code process finished or is still refreshing; check if it updated credentials.
            let now = now_i64();
            let after = read_stored_claude_creds(&id, &config);
            if credentials_changed_to_valid(after.as_ref(), failed_access_token, extract_refresh_token(&initial.doc).as_deref(), now) {
                return RefreshOutcome::UpdatedExternally;
            }
            return RefreshOutcome::Transient("Another Claude Code session is refreshing sign-in; retrying shortly.".into());
        }
    };

    // Re-read credentials AFTER acquiring both locks: another process (Claude Code or `accounts_sync`)
    // may have already refreshed them while we waited.
    let now = now_i64();
    let Some(mut stored) = read_stored_claude_creds(&id, &config) else {
        return RefreshOutcome::AuthExpired("Claude sign-in unavailable. Sign in through Claude Code, then refresh.".into());
    };
    let current_access = extract_access_token(&stored.doc);
    if is_access_token_valid(&stored.doc, now) && current_access.as_deref() != failed_access_token {
        return RefreshOutcome::UpdatedExternally;
    }

    let Some(refresh_token) = extract_refresh_token(&stored.doc) else {
        return RefreshOutcome::AuthExpired("Claude sign-in expired. Sign in again in Claude Code, then refresh.".into());
    };
    if is_refresh_token_expired(&stored.doc, now) {
        return RefreshOutcome::AuthExpired("Claude sign-in expired. Sign in again in Claude Code, then refresh.".into());
    }

    let body = build_claude_refresh_body(&stored.doc["claudeAiOauth"], &refresh_token);
    match call_claude_token_endpoint(&body) {
        Ok(resp) => {
            let refreshed_at = now_i64();
            let (updated_doc, _) = match apply_claude_refresh_response(&stored.doc, &resp, refreshed_at) {
                Ok(pair) => pair,
                Err(e) => return RefreshOutcome::Transient(e),
            };
            stored.doc = updated_doc;
            if let Err(e) = write_stored_claude_creds(&stored) {
                eprintln!("winfer: failed to persist renewed Claude credentials for {id}: {e}");
                return RefreshOutcome::Transient("Renewed Claude sign-in couldn't be saved locally; retrying.".into());
            }
            accounts::clear_signed_out(&id);
            RefreshOutcome::Refreshed
        }
        Err((status, retry_after, err_body)) => {
            // If Anthropic rejected the refresh token, re-read once before failing: a concurrent
            // rotation (e.g. from a paired machine via `accounts_sync`) may have already updated
            // our local store with a valid token. Never delete or overwrite credentials on error.
            if matches!(status, 400 | 401 | 403) {
                let re_read = read_stored_claude_creds(&id, &config);
                if credentials_changed_to_valid(re_read.as_ref(), current_access.as_deref(), Some(&refresh_token), now_i64()) {
                    return RefreshOutcome::UpdatedExternally;
                }
            }
            classify_token_http_error(status, retry_after, err_body.as_ref())
        }
    }
}

// ---- Antigravity (`agy`) fallback renewal via `agy usage --json` ----

/// Whether an Antigravity account has a stored sign-in with a refresh token on this machine.
fn agy_has_stored_refresh_token(id: &str) -> bool {
    accounts::agy_sign_in(id).is_some_and(|v| v["token"]["refresh_token"].as_str().is_some_and(|s| !s.trim().is_empty()))
}

/// The arguments that ask an Antigravity account's usage: its folder goes before the subcommand.
fn agy_usage_args(id: &str) -> Vec<String> {
    let mut args = accounts::args_for(Some(id));
    args.extend(["usage".into(), "--json".into()]);
    args
}

/// Parses `agy usage --json` output into a [`Snapshot`] matching `winfer_backend::usage::agy_summary_windows`.
pub(crate) fn parse_agy_cli_usage(body: &Value, at: f64) -> Option<Snapshot> {
    let groups = body["command"]["data"]["groups"].as_array()?;
    let many = groups.len() > 1;
    let mut windows = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        let name = group["name"].as_str().or_else(|| group["displayName"].as_str()).unwrap_or("Models");
        let Some(buckets) = group["buckets"].as_array() else { continue };
        for b in buckets {
            if b["disabled"].as_bool() == Some(true) {
                continue;
            }
            let win = b["window"].as_str().or_else(|| b["refreshWindowLabel"].as_str()).unwrap_or_default();
            let reset_val = b.get("reset_time").or_else(|| b.get("resetTime"));
            let left = match b["remaining_fraction"].as_f64().or_else(|| b["remainingFraction"].as_f64()) {
                Some(f) => f,
                None if reset_val.is_some_and(|v| !v.is_null()) || !win.is_empty() => 0.0,
                None => continue,
            };
            let (base_kind, base_label) = match win {
                "5h" => ("session".to_string(), "5-hour".to_string()),
                "weekly" => ("week".to_string(), "Weekly".to_string()),
                other if !other.is_empty() => (other.to_string(), b["name"].as_str().unwrap_or(other).to_string()),
                _ => continue,
            };
            let (kind, label) = if many {
                (format!("{base_kind}-{i}"), format!("{base_label} ({name})"))
            } else {
                (base_kind, base_label)
            };
            let resets_at = reset_val.and_then(|v| parse_timestamp_ms(v, at as i64)).map(|ms| ms as f64);
            windows.push(UsageWindow {
                kind,
                label,
                used_percent: ((1.0 - left) * 100.0).clamp(0.0, 100.0),
                resets_at,
            });
        }
    }
    (!windows.is_empty()).then(|| Snapshot {
        provider: "agy".into(),
        windows,
        at,
        reset_credits: None,
        resets: Vec::new(),
    })
}

enum AgyCliRefresh {
    NotAttempted,
    Renewed(Snapshot),
    RanWithoutSnapshot,
}

/// Runs `agy usage --json` when Antigravity's short-lived access token expired, letting `agy`
/// renew the account's own token and returning the parsed quota snapshot.
fn refresh_agy_via_cli(account: Option<&str>) -> AgyCliRefresh {
    let id = account.map_or_else(|| accounts::default_id("agy"), String::from);
    if winfer_backend::net_lock::check_cloud("the usage meters").is_err() || accounts::check(Some(&id)).is_err() {
        return AgyCliRefresh::NotAttempted;
    }
    if !agy_has_stored_refresh_token(&id) {
        return AgyCliRefresh::NotAttempted;
    }
    let _guard = AGY_REFRESH_LOCK.lock();
    let Some(launcher) = winfer_backend::env::launcher("agy") else {
        return AgyCliRefresh::NotAttempted;
    };
    let mut cmd = Command::new(&launcher.program);
    cmd.args(&launcher.args)
        .args(agy_usage_args(&id))
        .envs(accounts::env_for(Some(&id)))
        .env("PATH", winfer_backend::env::path_var())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = winfer_backend::env::no_window(&mut cmd).spawn() else {
        return AgyCliRefresh::NotAttempted;
    };
    let stdout_reader = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    // Bound execution time so a hung CLI never stalls the usage poller.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = stdout_reader.and_then(|h| h.join().ok()).unwrap_or_default();
                if status.success()
                    && let Some(body) = parse_json(&String::from_utf8_lossy(&bytes))
                    && let Some(snap) = parse_agy_cli_usage(&body, now_ms())
                {
                    return AgyCliRefresh::Renewed(snap);
                }
                return AgyCliRefresh::RanWithoutSnapshot;
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return AgyCliRefresh::NotAttempted;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return AgyCliRefresh::NotAttempted,
        }
    }
}

/// Outcome of polling one account, including whether local OAuth credentials were rotated
/// (so paired machines can sync the new refresh token immediately).
pub struct FetchResult {
    pub outcome: crate::usage::Fetch,
    pub credentials_refreshed: bool,
}

/// Fetches usage limits for `provider` / `account` with automatic OAuth renewal when an access
/// token has expired (Claude Code & Antigravity). Blocking; call off the UI thread.
pub fn fetch_with_meta(provider: &str, account: Option<String>) -> FetchResult {
    use crate::usage::Fetch;
    use winfer_backend::usage;

    let parse = |v: Option<Value>| v.and_then(|v| serde_json::from_value::<Snapshot>(v).ok());

    match provider {
        "claude" => {
            // Remember the current access token before polling so we can distinguish a 401 on
            // this token from a token concurrently renewed by Claude Code / accounts_sync.
            let initial_token = current_claude_access_token(account.as_deref());
            match tauri::async_runtime::block_on(usage::usage_claude_detailed(account.clone())) {
                Ok(s) => FetchResult {
                    outcome: parse(serde_json::to_value(s).ok())
                        .map_or(Fetch::Err(UsageErrorKind::Transient, "Invalid usage response.".into(), None), Fetch::Ok),
                    credentials_refreshed: false,
                },
                Err(usage::ClaudeUsageError::RateLimited { retry_after_secs, message }) => FetchResult {
                    outcome: Fetch::Err(UsageErrorKind::RateLimited, message, retry_after_secs),
                    credentials_refreshed: false,
                },
                Err(usage::ClaudeUsageError::Transient(message)) => FetchResult {
                    outcome: Fetch::Err(UsageErrorKind::Transient, message, None),
                    credentials_refreshed: false,
                },
                Err(usage::ClaudeUsageError::AuthExpired(_)) => match refresh_claude_account(account.as_deref(), initial_token.as_deref()) {
                    outcome @ (RefreshOutcome::Refreshed | RefreshOutcome::UpdatedExternally) => {
                        let refreshed = outcome == RefreshOutcome::Refreshed;
                        let outcome = match tauri::async_runtime::block_on(usage::usage_claude_detailed(account)) {
                            Ok(s) => parse(serde_json::to_value(s).ok())
                                .map_or(Fetch::Err(UsageErrorKind::Transient, "Invalid usage response.".into(), None), Fetch::Ok),
                            Err(usage::ClaudeUsageError::RateLimited { retry_after_secs, message }) => {
                                Fetch::Err(UsageErrorKind::RateLimited, message, retry_after_secs)
                            }
                            Err(usage::ClaudeUsageError::AuthExpired(message)) => Fetch::Err(UsageErrorKind::AuthExpired, message, None),
                            Err(usage::ClaudeUsageError::Transient(message)) => Fetch::Err(UsageErrorKind::Transient, message, None),
                        };
                        FetchResult { outcome, credentials_refreshed: refreshed }
                    }
                    RefreshOutcome::RateLimited { retry_after_secs, message } => FetchResult {
                        outcome: Fetch::Err(UsageErrorKind::RateLimited, message, retry_after_secs),
                        credentials_refreshed: false,
                    },
                    RefreshOutcome::Transient(message) => FetchResult {
                        outcome: Fetch::Err(UsageErrorKind::Transient, message, None),
                        credentials_refreshed: false,
                    },
                    RefreshOutcome::AuthExpired(message) => FetchResult {
                        outcome: Fetch::Err(UsageErrorKind::AuthExpired, message, None),
                        credentials_refreshed: false,
                    },
                },
            }
        }
        "agy" => match tauri::async_runtime::block_on(usage::usage_agy(account.clone())) {
            Ok(s) => FetchResult {
                outcome: parse(serde_json::to_value(s).ok()).map_or(Fetch::None, Fetch::Ok),
                credentials_refreshed: false,
            },
            Err(msg) => {
                let kind = if msg.contains("limiting how often") {
                    UsageErrorKind::RateLimited
                } else if msg.contains("expired") || msg.contains("unavailable") {
                    UsageErrorKind::AuthExpired
                } else {
                    UsageErrorKind::Transient
                };
                if kind == UsageErrorKind::AuthExpired {
                    match refresh_agy_via_cli(account.as_deref()) {
                        AgyCliRefresh::Renewed(snap) => {
                            return FetchResult { outcome: Fetch::Ok(snap), credentials_refreshed: true };
                        }
                        AgyCliRefresh::RanWithoutSnapshot => {
                            // Older `agy` builds might refresh Keychain without matching the JSON schema; retry once.
                            if let Ok(s) = tauri::async_runtime::block_on(usage::usage_agy(account))
                                && let Some(snap) = parse(serde_json::to_value(s).ok())
                            {
                                return FetchResult { outcome: Fetch::Ok(snap), credentials_refreshed: true };
                            }
                        }
                        AgyCliRefresh::NotAttempted => {}
                    }
                }
                FetchResult { outcome: Fetch::Err(kind, msg, None), credentials_refreshed: false }
            }
        },
        "grok" => {
            let outcome = match tauri::async_runtime::block_on(usage::usage_grok()) {
                Ok(s) => s.and_then(|s| parse(serde_json::to_value(s).ok())).map_or(Fetch::None, Fetch::Ok),
                Err(msg) => Fetch::Err(if msg.contains("sign-in") { UsageErrorKind::AuthExpired } else { UsageErrorKind::Transient }, msg, None),
            };
            FetchResult { outcome, credentials_refreshed: false }
        }
        _ => FetchResult {
            outcome: parse(tauri::async_runtime::block_on(usage::usage_codex(account)).and_then(|s| serde_json::to_value(s).ok()))
                .map_or(Fetch::None, Fetch::Ok),
            credentials_refreshed: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_claude_refresh_body_includes_existing_scopes() {
        let oauth = json!({
            "scopes": ["user:profile", "user:inference", "user:sessions:claude_code"]
        });
        let body = build_claude_refresh_body(&oauth, "sk-ant-ort01-test");
        assert_eq!(body["grant_type"], "refresh_token");
        assert_eq!(body["client_id"], CLAUDE_CLIENT_ID);
        assert_eq!(body["refresh_token"], "sk-ant-ort01-test");
        assert_eq!(body["scope"], "user:profile user:inference user:sessions:claude_code");

        // Missing or empty scopes omits `scope` so Anthropic preserves original grant scopes.
        let bare = build_claude_refresh_body(&json!({}), "sk-ant-ort01-test");
        assert!(bare.get("scope").is_none());
    }

    #[test]
    fn apply_claude_refresh_response_preserves_metadata_and_rotates_tokens() {
        let existing = json!({
            "mcpOAuth": { "github": { "token": "keep-me" } },
            "claudeAiOauth": {
                "accessToken": "old-access",
                "refreshToken": "old-refresh",
                "expiresAt": 1000,
                "refreshTokenExpiresAt": 2000,
                "scopes": ["user:profile", "user:inference"],
                "subscriptionType": "pro",
                "rateLimitTier": "default_claude_pro",
                "accountUuid": "acc-123",
                "organizationUuid": "org-456"
            }
        });
        let resp = json!({
            "access_token": "new-access",
            "refresh_token": "new-refresh",
            "expires_in": 28800,
            "refresh_token_expires_in": 2592000,
            "scope": "user:profile user:inference user:mcp_servers"
        });
        let now = 1_800_000_000_000i64;
        let (updated, token) = apply_claude_refresh_response(&existing, &resp, now).unwrap();
        assert_eq!(token, "new-access");
        assert_eq!(updated["mcpOAuth"]["github"]["token"], "keep-me");
        let oa = &updated["claudeAiOauth"];
        assert_eq!(oa["accessToken"], "new-access");
        assert_eq!(oa["refreshToken"], "new-refresh");
        assert_eq!(oa["expiresAt"], now + 28_800_000);
        assert_eq!(oa["refreshTokenExpiresAt"], now + 2_592_000_000);
        assert_eq!(oa["scopes"], json!(["user:profile", "user:inference", "user:mcp_servers"]));
        assert_eq!(oa["subscriptionType"], "pro");
        assert_eq!(oa["rateLimitTier"], "default_claude_pro");
        assert_eq!(oa["accountUuid"], "acc-123");
        assert_eq!(oa["organizationUuid"], "org-456");

        // When response omits refresh_token / scope / refresh_token_expires_in, existing values stay intact.
        let minimal = json!({ "access_token": "newer-access", "expires_in": 3600 });
        let (updated2, _) = apply_claude_refresh_response(&updated, &minimal, now + 1000).unwrap();
        assert_eq!(updated2["claudeAiOauth"]["accessToken"], "newer-access");
        assert_eq!(updated2["claudeAiOauth"]["refreshToken"], "new-refresh");
        assert_eq!(updated2["claudeAiOauth"]["refreshTokenExpiresAt"], now + 2_592_000_000);
        assert_eq!(updated2["claudeAiOauth"]["scopes"], json!(["user:profile", "user:inference", "user:mcp_servers"]));
    }

    #[test]
    fn classify_token_http_error_distinguishes_auth_rate_limit_and_transient() {
        assert!(matches!(
            classify_token_http_error(400, None, Some(&json!({"error": "invalid_grant"}))),
            RefreshOutcome::AuthExpired(_)
        ));
        assert!(matches!(classify_token_http_error(401, None, None), RefreshOutcome::AuthExpired(_)));
        assert_eq!(
            classify_token_http_error(429, Some(120), None),
            RefreshOutcome::RateLimited {
                retry_after_secs: Some(120),
                message: "Claude is limiting sign-in renewals right now; trying again later.".into(),
            }
        );
        assert!(matches!(classify_token_http_error(503, None, None), RefreshOutcome::Transient(_)));
        assert!(matches!(classify_token_http_error(0, None, None), RefreshOutcome::Transient(_)));
    }

    #[test]
    fn parse_keychain_acct_extracts_existing_account_attribute() {
        let sample = r#"
keychain: "/Users/alice/Library/Keychains/login.keychain-db"
class: "genp"
attributes:
    0x00000007 <blob>="Claude Code-credentials"
    "acct"<blob>="alice"
    "svce"<blob>="Claude Code-credentials"
"#;
        assert_eq!(parse_keychain_acct(sample).as_deref(), Some("alice"));
        assert_eq!(parse_keychain_acct("    \"acct\"<blob>=<NULL>\n"), None);
    }

    #[test]
    fn dir_lock_acquires_releases_and_respects_existing_lock() {
        let tmp = std::env::temp_dir().join(format!("winfer-oauth-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let guard = match acquire_claude_refresh_lock(&tmp, Duration::from_millis(50)) {
            LockAcquire::Acquired(g) => g,
            LockAcquire::Busy => panic!("expected lock acquisition"),
        };
        assert!(tmp.join(".oauth_refresh.lock").is_dir());
        // Second acquire sees Busy and does NOT remove the held lock.
        assert!(matches!(acquire_claude_refresh_lock(&tmp, Duration::from_millis(50)), LockAcquire::Busy));
        assert!(tmp.join(".oauth_refresh.lock").is_dir());

        drop(guard);
        assert!(!tmp.join(".oauth_refresh.lock").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn credentials_changed_to_valid_detects_concurrent_rotation() {
        let now = 1_800_000_000_000i64;
        let fresh = StoredCreds {
            location: StoreLocation::File(PathBuf::from("/tmp/none")),
            doc: json!({ "claudeAiOauth": { "accessToken": "tok-new", "refreshToken": "rt-new", "expiresAt": now + 60_000 } }),
        };
        assert!(credentials_changed_to_valid(Some(&fresh), Some("tok-old"), Some("rt-old"), now));
        assert!(!credentials_changed_to_valid(Some(&fresh), Some("tok-new"), Some("rt-new"), now));
        // Still expired -> false even if token text differs.
        let expired = StoredCreds {
            location: StoreLocation::File(PathBuf::from("/tmp/none")),
            doc: json!({ "claudeAiOauth": { "accessToken": "tok-new", "refreshToken": "rt-new", "expiresAt": now - 1 } }),
        };
        assert!(!credentials_changed_to_valid(Some(&expired), Some("tok-old"), Some("rt-old"), now));
    }

    #[test]
    fn agy_asks_each_accounts_usage_in_its_own_folder() {
        assert_eq!(agy_usage_args("agy:default"), ["usage", "--json"]);
        let args = agy_usage_args("agy:account-9");
        assert!(args[0].starts_with("--gemini_dir=") && args[0].ends_with("account-9"), "before the subcommand");
        assert_eq!(args[1..], ["usage", "--json"]);
    }

    #[test]
    fn parse_agy_cli_usage_maps_groups_and_buckets() {
        let body = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                { "window": "weekly", "remaining_fraction": 0.86, "reset_time": "2026-12-25T19:56:55Z" },
                                { "window": "5h", "remaining_fraction": 0.95, "reset_time": "2026-12-20T19:51:43Z" }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                { "window": "weekly", "remaining_fraction": 1 },
                                { "window": "5h", "remaining_fraction": 1 }
                            ]
                        }
                    ]
                }
            }
        });
        let snap = parse_agy_cli_usage(&body, 1_797_778_400_000.0).unwrap();
        assert_eq!(snap.provider, "agy");
        assert_eq!(snap.windows.len(), 4);
        assert_eq!(snap.windows[0].kind, "week-0");
        assert_eq!(snap.windows[0].label, "Weekly (Gemini Models)");
        assert!((snap.windows[0].used_percent - 14.0).abs() < 1e-6);
        assert!(snap.windows[0].resets_at.is_some());
        assert_eq!(snap.windows[1].kind, "session-0");
        assert_eq!(snap.windows[1].label, "5-hour (Gemini Models)");
        assert_eq!(snap.windows[2].kind, "week-1");
        assert_eq!(snap.windows[2].used_percent, 0.0);
        assert_eq!(snap.windows[3].kind, "session-1");
    }

    #[test]
    fn parse_rfc3339_handles_utc_and_offsets() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("2026-12-20T16:07:56+01:00"), parse_rfc3339_ms("2026-12-20T15:07:56Z"));
    }

    #[test]
    fn token_expiry_helpers_handle_ms_secs_and_missing_fields() {
        let now = 1_800_000_000_000i64;
        assert_eq!(parse_timestamp_ms(&json!(1_800_000_000i64), now), Some(1_800_000_000_000));
        assert_eq!(parse_timestamp_ms(&json!(1_800_000_000_500i64), now), Some(1_800_000_000_500));

        let valid = json!({ "claudeAiOauth": { "accessToken": "tok", "expiresAt": now + 1000, "refreshTokenExpiresAt": now + 5000 } });
        assert!(is_access_token_valid(&valid, now));
        assert!(!is_refresh_token_expired(&valid, now));

        let expired_access = json!({ "claudeAiOauth": { "accessToken": "tok", "expiresAt": now - 1, "refreshTokenExpiresAt": now + 5000 } });
        assert!(!is_access_token_valid(&expired_access, now));
        assert!(!is_refresh_token_expired(&expired_access, now));

        let expired_refresh = json!({ "claudeAiOauth": { "accessToken": "tok", "expiresAt": now - 1, "refreshTokenExpiresAt": now - 1 } });
        assert!(is_refresh_token_expired(&expired_refresh, now));
    }

    #[test]
    fn write_private_file_replaces_atomically() {
        let dir = std::env::temp_dir().join(format!("winfer-write-private-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(".credentials.json");
        write_private_file(&path, "{\"v\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"v\":1}");
        write_private_file(&path, "{\"v\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"v\":2}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Manual live verification against a local Claude account (`WINFER_TEST_CLAUDE_ACCOUNT=claude:account-4`).
    /// Set `WINFER_TEST_FORCE_REFRESH=1` to exercise the real OAuth token refresh endpoint on a valid token.
    /// Never prints secrets.
    #[test]
    #[ignore]
    fn live_claude_fetch_with_auto_refresh() {
        let account = std::env::var("WINFER_TEST_CLAUDE_ACCOUNT").ok().filter(|s| !s.is_empty());
        if std::env::var("WINFER_TEST_FORCE_REFRESH").as_deref() == Ok("1") {
            let cur = current_claude_access_token(account.as_deref());
            assert!(cur.is_some(), "expected stored access token before forced refresh");
            let outcome = refresh_claude_account(account.as_deref(), cur.as_deref());
            assert_eq!(outcome, RefreshOutcome::Refreshed, "expected forced OAuth refresh to succeed");
            let after = current_claude_access_token(account.as_deref());
            assert!(after.is_some() && after != cur, "expected rotated access token to be persisted");
            println!("forced_refresh=ok");
        }
        let res = fetch_with_meta("claude", account);
        match res.outcome {
            crate::usage::Fetch::Ok(snap) => {
                assert!(!snap.windows.is_empty(), "expected at least one usage window");
                println!("ok: refreshed={} windows={}", res.credentials_refreshed, snap.windows.len());
            }
            crate::usage::Fetch::Err(kind, msg, _) => panic!("fetch failed ({kind:?}): {msg}"),
            crate::usage::Fetch::None => panic!("fetch returned None"),
        }
    }
}
