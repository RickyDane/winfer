//! How much of their plan's usage limits the agents have left.
//!
//! - Claude Code hands its status line command the account's rate limits (5-hour and weekly
//!   windows). winfer registers `winfer statusline` as the status line: it reports them to the
//!   app and then runs the user's own status line, so that keeps working.
//!   The app also polls Claude's account usage endpoint with Claude Code's existing sign-in,
//!   so limits stay current when Claude is used outside winfer or status reports stop.
//! - Codex: asked live from ChatGPT's usage endpoint with Codex's own sign-in
//!   (`~/.codex/auth.json`), the numbers `/status` shows. Falls back to the rate limits Codex
//!   records after every turn in its session logs (`~/.codex/sessions`), which go stale when
//!   Codex is used elsewhere (another machine, the IDE extension, the cloud).
//! - Antigravity: asked live from Google's Code Assist quota endpoints with Antigravity's own
//!   sign-in (the system keyring) and CLI `User-Agent`, the 5-hour and weekly limits its
//!   `/usage` shows.
//! - Grok Build: its own `grok usage --json`, the weekly (or monthly) limit its `/usage` shows.
//!   Cursor's CLI is the same program since the two merged, on the same sign-in and plan.
//! - OpenCode has no plan limits of its own (it uses whatever model providers are set up), so
//!   it reports today's tokens and cost.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    /// "session" (5-hour), "week", or another window's id.
    pub kind: String,
    pub label: String,
    pub used_percent: f64,
    /// Unix time in milliseconds.
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub provider: String,
    pub windows: Vec<Window>,
    /// When the numbers were measured (unix ms).
    pub at: i64,
    /// Codex: banked rate limit resets the account holds. None: this reading doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_credits: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resets: Vec<ResetCredit>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// How full an agent session's context window is.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub used_percent: f64,
    /// Tokens in the context now.
    pub tokens: u64,
    /// The model's context window.
    pub window: u64,
    /// Unix ms.
    pub at: i64,
    /// Where the session's conversation is kept, for the breakdown (Claude's transcript, Codex's
    /// session log, OpenCode's session id).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

// Claude Code ------------------------------------------------------------------------------------

/// The status line input's `context_window`.
/// `total_input_tokens` is cumulative across the session (and excludes cache reads/writes);
/// prefer `current_usage` (last request's full prompt), else `used_percentage * window`.
pub fn claude_context(input: &Value) -> Option<Context> {
    let c = &input["context_window"];
    let window = c["context_window_size"].as_u64().filter(|w| *w > 0)?;
    let current = c["current_usage"].as_object().map(|u| {
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens")
    });
    let tokens = current
        .or_else(|| c["used_percentage"].as_f64().map(|p| (p.clamp(0.0, 100.0) * window as f64 / 100.0).round() as u64))
        .unwrap_or_else(|| c["total_input_tokens"].as_u64().unwrap_or(0));
    let used_percent = c["used_percentage"].as_f64().unwrap_or(tokens as f64 * 100.0 / window as f64);
    let source = input["transcript_path"].as_str().filter(|p| !p.is_empty()).map(String::from);
    Some(Context { used_percent, tokens, window, at: now_ms(), source })
}

const CLAUDE_WINDOWS: [(&str, &str, &str); 4] = [
    ("five_hour", "session", "5-hour"),
    ("seven_day", "week", "Weekly"),
    ("seven_day_opus", "week-opus", "Weekly (Opus)"),
    ("seven_day_sonnet", "week-sonnet", "Weekly (Sonnet)"),
];

/// Parses JSON while tolerating a leading UTF-8 BOM (common on Windows).
fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// The windows in a status line input's `rate_limits` (null for API-key sessions).
/// Both statusLine (`used_percentage`) and `/api/oauth/usage` / `cachedUsageUtilization`
/// (`utilization`) report percentages in `0..=100` (e.g. `1.0` means 1%, not 100%).
pub fn claude_windows(input: &Value) -> Vec<Window> {
    let limits = &input["rate_limits"];
    CLAUDE_WINDOWS
        .iter()
        .filter_map(|(key, kind, label)| {
            let w = &limits[*key];
            let used = w["used_percentage"].as_f64().or_else(|| w["utilization"].as_f64())?.clamp(0.0, 100.0);
            let resets_at = seconds_or_date(&w["resets_at"]).or_else(|| seconds_or_date(&w["resetsAt"]));
            Some(Window {
                kind: kind.to_string(),
                label: label.to_string(),
                used_percent: used,
                resets_at,
            })
        })
        .collect()
}

/// Parses a single window from Claude Code's `stream-json` `rate_limit_event.rate_limit_info`.
/// Unlike `/api/oauth/usage`, stream-json `rate_limit_info.utilization` comes from Anthropic's
/// unified rate-limit headers as a fraction in `0.0..=1.0` (or a percentage `> 1.0` in some
/// versions), and `status: "rejected"` means the window is exhausted (`100.0%`).
pub(crate) fn claude_window_from_rate_limit(info: &Value) -> Option<Window> {
    let rate_type = info["rateLimitType"].as_str().or_else(|| info["rate_limit_type"].as_str())?;
    let (_, kind, label) = CLAUDE_WINDOWS.iter().find(|(key, _, _)| *key == rate_type)?;
    let used = if let Some(p) = info["used_percentage"].as_f64() {
        p
    } else if let Some(u) = info["utilization"].as_f64() {
        if u <= 1.0 { u * 100.0 } else { u }
    } else if info["status"].as_str() == Some("rejected") {
        100.0
    } else {
        return None;
    };
    let resets_at = seconds_or_date(&info["resetsAt"]).or_else(|| seconds_or_date(&info["resets_at"]));
    Some(Window {
        kind: (*kind).to_string(),
        label: (*label).to_string(),
        used_percent: used.clamp(0.0, 100.0),
        resets_at,
    })
}

/// Canonical window ordering for Claude rate-limit windows (5-hour, Weekly, Weekly Opus, Weekly Sonnet).
pub(crate) fn claude_window_order(kind: &str) -> usize {
    CLAUDE_WINDOWS.iter().position(|(_, k, _)| *k == kind).unwrap_or(CLAUDE_WINDOWS.len())
}

/// `resets_at` comes as unix seconds, unix milliseconds, or an ISO date.
pub(crate) fn seconds_or_date(v: &Value) -> Option<i64> {
    v.as_f64()
        .map(|s| if s.abs() >= 100_000_000_000.0 { s as i64 } else { (s * 1000.0) as i64 })
        .or_else(|| v.as_str().and_then(parse_rfc3339))
}

/// Parses `claudeAiOauth.expiresAt`: unix ms (int or float), unix seconds (when `now` is unix ms),
/// or RFC 3339 timestamp.
fn parse_expires_at_ms(v: &Value, now: i64) -> Option<i64> {
    if let Some(at) = v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)) {
        return Some(if (1_000_000_000..100_000_000_000).contains(&at) && now >= 100_000_000_000 {
            at * 1000
        } else {
            at
        });
    }
    v.as_str().and_then(parse_rfc3339)
}

/// Read Claude Code's existing sign-in without rotating or persisting its tokens.
fn claude_token(auth: &Value, now: i64) -> Option<String> {
    let oauth = &auth["claudeAiOauth"];
    if parse_expires_at_ms(&oauth["expiresAt"], now).is_some_and(|at| at <= now) {
        return None;
    }
    oauth["accessToken"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

/// The sign-in of a Claude account (see accounts.rs; None = the default one).
/// Checks macOS Keychain first, then `.credentials.json`, and finally `CLAUDE_CODE_OAUTH_TOKEN`
/// for the default account.
fn claude_access_token(account: Option<&str>, now: i64) -> Option<String> {
    let id = account.map_or_else(|| crate::accounts::default_id("claude"), String::from);
    let config = crate::accounts::dir(&id)?;
    #[cfg(target_os = "macos")]
    {
        use sha2::{Digest, Sha256};
        let suffix = crate::accounts::overridden(&id)
            .then(|| format!("-{}", &hex::encode(Sha256::digest(config.to_string_lossy().as_bytes()))[..8]))
            .unwrap_or_default();
        // Claude Code names it "Claude Code-credentials-<hash>"; older builds put the hash first.
        for service in [format!("Claude Code-credentials{suffix}"), format!("Claude Code{suffix}-credentials")] {
            let out = Command::new("/usr/bin/security")
                .args(["find-generic-password", "-s", &service, "-w"])
                .stdin(Stdio::null()).stderr(Stdio::null()).output().ok();
            if let Some(out) = out.filter(|o| o.status.success()) {
                if let Some(auth) = parse_json(&String::from_utf8_lossy(&out.stdout)) {
                    if let Some(token) = claude_token(&auth, now) {
                        return Some(token);
                    }
                }
            }
            if suffix.is_empty() {
                break;
            }
        }
    }
    if let Some(token) = std::fs::read_to_string(config.join(".credentials.json"))
        .ok()
        .and_then(|text| parse_json(&text))
        .and_then(|file| claude_token(&file, now))
    {
        return Some(token);
    }
    if id == crate::accounts::default_id("claude") {
        if let Some(token) = crate::env::env_var("CLAUDE_CODE_OAUTH_TOKEN")
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
        {
            return Some(token);
        }
    }
    None
}

fn claude_usage_snapshot(body: &Value, at: i64) -> Option<Snapshot> {
    let windows = claude_windows(&json!({ "rate_limits": body }));
    (!windows.is_empty()).then(|| Snapshot { provider: "claude".into(), windows, at, reset_credits: None, resets: Vec::new() })
}

/// Read-only fallback from Claude Code's own `.claude.json` (`cachedUsageUtilization`), when the
/// live usage endpoint is rate-limited, offline, or the account's OAuth token expired while idle.
fn claude_cached_snapshot(state: &Value) -> Option<Snapshot> {
    let cached = &state["cachedUsageUtilization"];
    let at = cached["fetchedAtMs"].as_i64().or_else(|| cached["fetchedAtMs"].as_f64().map(|f| f as i64)).filter(|&t| t > 0)?;
    if let (Some(cached_uuid), Some(account_uuid)) = (
        cached["accountUuid"].as_str().filter(|s| !s.is_empty()),
        state["oauthAccount"]["accountUuid"].as_str().filter(|s| !s.is_empty()),
    ) {
        if cached_uuid != account_uuid {
            return None;
        }
    }
    claude_usage_snapshot(&cached["utilization"], at)
}

/// Last usage reading Claude Code itself cached in the account's `.claude.json` (read-only).
pub fn claude_cached_usage(account: Option<&str>) -> Option<Snapshot> {
    let id = account.map_or_else(|| crate::accounts::default_id("claude"), String::from);
    let dir = crate::accounts::dir(&id)?;
    let mut files = vec![dir.join(".claude.json")];
    if !crate::accounts::overridden(&id) {
        if let Some(home) = dirs::home_dir() {
            files.insert(0, home.join(".claude.json"));
        }
    }
    files.iter().find_map(|path| {
        let text = std::fs::read_to_string(path).ok()?;
        let state = parse_json(&text)?;
        claude_cached_snapshot(&state)
    })
}

const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage?skip_spend=1";
const CLAUDE_FALLBACK_VERSION: &str = "2.1.330";

fn parse_claude_version(output: &str) -> Option<String> {
    let cleaned = output.trim_start_matches('\u{feff}');
    cleaned.split_whitespace().find_map(|raw| {
        let token = raw.strip_prefix('v').or_else(|| raw.strip_prefix('V')).unwrap_or(raw);
        if !token.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')) {
            return None;
        }
        let mut parts = token.split('.');
        let major = parts.next()?;
        let minor = parts.next()?;
        if !major.is_empty()
            && major.chars().all(|c| c.is_ascii_digit())
            && !minor.is_empty()
            && minor.chars().all(|c| c.is_ascii_digit())
        {
            Some(token.to_string())
        } else {
            None
        }
    })
}

/// Claude Code's own `User-Agent` (`claude-code/<version>`). Anthropic's gateway immediately
/// rate-limits (`429 Retry-After: 0`) the older `claude-cli` header on `/api/oauth/usage`.
fn claude_user_agent() -> &'static str {
    static UA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    UA.get_or_init(|| {
        let version = crate::env::launcher("claude")
            .and_then(|launcher| {
                crate::env::no_window(
                    Command::new(&launcher.program)
                        .args(&launcher.args)
                        .arg("--version")
                        .env("PATH", crate::env::path_var())
                        .stdin(Stdio::null())
                        .stderr(Stdio::null()),
                )
                .output()
                .ok()
            })
            .filter(|o| o.status.success())
            .and_then(|o| parse_claude_version(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_else(|| CLAUDE_FALLBACK_VERSION.to_string());
        format!("claude-code/{version}")
    })
}

fn parse_retry_after_secs(header: Option<&str>) -> Option<u64> {
    header.and_then(|v| v.trim().parse::<u64>().ok()).filter(|&s| s > 0)
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeUsageError {
    RateLimited { retry_after_secs: Option<u64>, message: String },
    AuthExpired(String),
    Transient(String),
}

impl ClaudeUsageError {
    pub fn message(&self) -> &str {
        match self {
            Self::RateLimited { message, .. } | Self::AuthExpired(message) | Self::Transient(message) => message,
        }
    }
}

fn claude_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(12)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn fetch_claude_usage_once(agent: &ureq::Agent, token: &str) -> Result<Snapshot, (u16, ClaudeUsageError)> {
    let mut response = agent
        .get(CLAUDE_USAGE_URL)
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", claude_user_agent())
        .header("Accept", "application/json")
        .call()
        .map_err(|_| (0, ClaudeUsageError::Transient("Couldn't refresh Claude limits. Check your connection and Claude Code sign-in.".into())))?;
    let status = response.status().as_u16();
    match status {
        200..=299 => {
            let body: Value = response
                .body_mut()
                .read_json()
                .map_err(|_| (status, ClaudeUsageError::Transient("Claude returned an invalid usage response.".into())))?;
            claude_usage_snapshot(&body, now_ms())
                .ok_or_else(|| (status, ClaudeUsageError::Transient("Claude returned no plan limits.".into())))
        }
        429 => {
            let retry_after_secs = parse_retry_after_secs(response.headers().get("retry-after").and_then(|v| v.to_str().ok()));
            Err((status, ClaudeUsageError::RateLimited {
                retry_after_secs,
                message: "Claude is limiting how often usage can be read; trying again later.".into(),
            }))
        }
        401 | 403 => Err((status, ClaudeUsageError::AuthExpired("Claude sign-in expired. Use Claude Code once to renew it, then refresh.".into()))),
        _ => Err((status, ClaudeUsageError::Transient("Couldn't refresh Claude limits. Check your connection and Claude Code sign-in.".into()))),
    }
}

/// Account-wide limits with structured error info for callers that implement per-account backoff.
pub async fn usage_claude_detailed(account: Option<String>) -> Result<Snapshot, ClaudeUsageError> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::net_lock::check_cloud("the usage meters").map_err(ClaudeUsageError::Transient)?;
        let token = claude_access_token(account.as_deref(), now_ms())
            .ok_or_else(|| ClaudeUsageError::AuthExpired("Claude sign-in unavailable or expired. Sign in through Claude Code, then refresh.".into()))?;
        let agent = claude_agent();
        match fetch_claude_usage_once(&agent, &token) {
            Ok(snapshot) => Ok(snapshot),
            // Claude Code may have rotated the bearer token concurrently; re-read once and retry if it changed.
            Err((401 | 403, err)) => {
                if let Some(fresh) = claude_access_token(account.as_deref(), now_ms()).filter(|t| t != &token) {
                    fetch_claude_usage_once(&agent, &fresh).map_err(|(_, e)| e)
                } else {
                    Err(err)
                }
            }
            // Retry once on transient network/5xx/timeout errors (never on 429).
            Err((status, _)) if status == 0 || status == 408 || status >= 500 => {
                std::thread::sleep(std::time::Duration::from_millis(1200));
                fetch_claude_usage_once(&agent, &token).map_err(|(_, e)| e)
            }
            Err((_, err)) => Err(err),
        }
    })
    .await
    .map_err(|_| ClaudeUsageError::Transient("Claude usage refresh failed.".into()))?
}

/// Account-wide limits, including use outside winfer. Errors keep the previous reading visible.
#[tauri::command]
pub async fn usage_claude(account: Option<String>) -> Result<Snapshot, String> {
    usage_claude_detailed(account).await.map_err(|e| e.message().to_string())
}

/// Entry point for `winfer statusline`, Claude Code's status line command inside winfer:
/// reports the rate limits, then prints whatever the user's own status line prints.
pub fn run_statusline() {
    let mut input = String::new();
    let _ = std::io::stdin().take(1024 * 1024).read_to_string(&mut input);
    let parsed: Value = parse_json(&input).unwrap_or(Value::Null);

    let windows = claude_windows(&parsed);
    let context = claude_context(&parsed);
    let report = (!windows.is_empty() || context.is_some()).then(|| {
        let body = json!({ "windows": windows, "context": context }).to_string();
        std::thread::spawn(move || {
            let var = |k: &str| std::env::var(k).unwrap_or_default();
            crate::hooks::send_hook(&var("WINFER_HOOK"), &var("WINFER_TOKEN"), &var("WINFER_PANE_ID"), "claude", "usage", body);
        })
    });

    let cwd = parsed["workspace"]["current_dir"].as_str().or_else(|| parsed["cwd"].as_str()).map(PathBuf::from);
    if let Some(command) = user_statusline(cwd.as_deref()) {
        if let Some(out) = run_shell(&command, &input) {
            let _ = std::io::stdout().write_all(&out);
        }
    }
    if let Some(report) = report {
        let _ = report.join();
    }
}

/// The status line command the user configured (project settings first, like Claude Code).
fn user_statusline(cwd: Option<&Path>) -> Option<String> {
    let mut files = Vec::new();
    if let Some(dir) = cwd {
        files.push(dir.join(".claude/settings.local.json"));
        files.push(dir.join(".claude/settings.json"));
    }
    if let Some(dir) = crate::accounts::default_dir("claude") {
        files.push(dir.join("settings.json"));
    }
    files.iter().find_map(|f| {
        let v = parse_json(&std::fs::read_to_string(f).ok()?)?;
        let line = &v["statusLine"];
        (line["type"].as_str() == Some("command")).then(|| line["command"].as_str().map(String::from)).flatten()
    })
}

/// Windows ships a WSL launcher at `System32\bash.exe` ahead of Git Bash on PATH; running
/// Claude Code status line commands through WSL breaks Windows paths and tools.
#[cfg(any(windows, test))]
fn is_wsl_bash(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    norm.ends_with("/windows/system32/bash.exe")
        || norm.ends_with("/windows/syswow64/bash.exe")
        || norm.ends_with("/windows/sysnative/bash.exe")
        || norm.ends_with("/microsoft/windowsapps/bash.exe")
}

#[cfg(windows)]
fn find_git_bash() -> Option<PathBuf> {
    if let Some(custom) = crate::env::env_var("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from) {
        if custom.is_file() {
            return Some(custom);
        }
    }
    if let Some(bash) = crate::env::find_command("bash") {
        if !is_wsl_bash(&bash) {
            return Some(bash);
        }
    }
    if let Some(git) = crate::env::find_command("git") {
        if let Some(dir) = git.parent() {
            for candidate in [
                dir.join("bash.exe"),
                dir.parent().map(|p| p.join("bin/bash.exe")).unwrap_or_default(),
                dir.parent().map(|p| p.join("usr/bin/bash.exe")).unwrap_or_default(),
            ] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    for root in [
        crate::env::env_var("ProgramFiles").map(|p| PathBuf::from(p).join("Git")),
        crate::env::env_var("ProgramFiles(x86)").map(|p| PathBuf::from(p).join("Git")),
        crate::env::env_var("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Programs/Git")),
    ]
    .into_iter()
    .flatten()
    {
        for rel in ["bin/bash.exe", "usr/bin/bash.exe"] {
            let candidate = root.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn uses_powershell_on_windows() -> bool {
    #[cfg(windows)]
    {
        let forced = crate::env::env_var("CLAUDE_CODE_USE_POWERSHELL_TOOL")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        forced || find_git_bash().is_none()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn run_shell(command: &str, input: &str) -> Option<Vec<u8>> {
    #[cfg(windows)]
    let mut cmd = if uses_powershell_on_windows() {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        c
    } else if let Some(bash) = find_git_bash() {
        let mut c = Command::new(bash);
        c.args(["-c", command]);
        c
    } else {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    let mut child = crate::env::no_window(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())).spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait_with_output().ok().map(|o| o.stdout)
}

fn is_windows_path(exe: &str) -> bool {
    exe.contains('\\') || (exe.len() >= 2 && exe.as_bytes()[0].is_ascii_alphabetic() && exe.as_bytes()[1] == b':')
}

fn normalize_windows_exe(exe: &str) -> String {
    let stripped = if let Some(rest) = exe.strip_prefix(r"\\?\UNC\") {
        format!("//{rest}")
    } else if let Some(rest) = exe.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        exe.to_string()
    };
    stripped.replace('\\', "/")
}

fn needs_shell_quoting(path: &str) -> bool {
    path.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"' | '$' | '`' | '(' | ')' | '&' | ';' | '|' | '<' | '>' | '!' | '#' | '*' | '?' | '[' | ']' | '{' | '}' | '~' | '^' | '%' | ','
            )
    })
}

fn claude_statusline_command(exe: &str, windows: bool, powershell: bool) -> String {
    if windows || is_windows_path(exe) {
        // Git Bash strips unquoted backslashes (`C:\Users\...` -> `C:Users...`), while forward
        // slashes work in Git Bash, PowerShell, and quoted cmd.exe.
        let path = normalize_windows_exe(exe);
        if !needs_shell_quoting(&path) {
            format!("{path} statusline")
        } else if powershell {
            // In PowerShell, a quoted path at command position needs `&` to invoke it.
            format!("& '{}' statusline", path.replace('\'', "''"))
        } else {
            let escaped = path.replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`");
            format!("\"{escaped}\" statusline")
        }
    } else if !needs_shell_quoting(exe) {
        format!("{exe} statusline")
    } else {
        format!("'{}' statusline", exe.replace('\'', "'\\''"))
    }
}

/// The status line entry for winfer's Claude settings file.
pub fn claude_statusline_setting(exe: &str) -> Value {
    let command = claude_statusline_command(exe, cfg!(windows), uses_powershell_on_windows());
    json!({ "type": "command", "command": command, "padding": 0 })
}

// Codex -----------------------------------------------------------------------------------------

fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
}

fn codex_sessions() -> Option<PathBuf> {
    Some(codex_home()?.join("sessions"))
}

const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

/// The account's limits right now, from the endpoint Codex's `/status` reads. Needs a ChatGPT
/// sign-in (API-key users have no plan limits); None when signed out or the token has expired
/// (Codex refreshes it on its next run).
/// Falls back to OpenCode's ChatGPT sign-in: the same plan limits, used through OpenCode.
fn codex_live(account: Option<&str>) -> Option<Snapshot> {
    crate::net_lock::check_cloud("the usage meters").ok()?;
    let (token, account) = codex_auth(account)?;
    let req = with_codex_auth(codex_agent().get(CODEX_USAGE_URL), &token, account.as_deref());
    let body: Value = req.call().ok()?.body_mut().read_json().ok()?;
    codex_usage_snapshot(&body, now_ms())
}

type CodexResetCache = std::sync::Mutex<std::collections::HashMap<String, (i64, i64, Vec<ResetCredit>)>>;

/// Per account: (count the usage endpoint reported, when listed, the list).
fn codex_reset_cache() -> &'static CodexResetCache {
    static CACHE: std::sync::OnceLock<CodexResetCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The resets behind the usage endpoint's count, listed again only when the count changes or
/// after ten minutes.
fn codex_listed_resets(account: Option<&str>, count: i64) -> Vec<ResetCredit> {
    if count <= 0 {
        return Vec::new();
    }
    let key = account.map_or_else(|| crate::accounts::default_id("codex"), String::from);
    let now = now_ms();
    if let Some((cached_count, at, list)) = codex_reset_cache().lock().ok().and_then(|c| c.get(&key).cloned()) {
        if cached_count == count && now - at < 10 * 60_000 {
            return list;
        }
    }
    let Ok(body) = codex_call(CODEX_RESETS_URL, None, account) else { return Vec::new() };
    let list = codex_reset_credits(&body);
    if let Ok(mut cache) = codex_reset_cache().lock() {
        cache.insert(key, (count, now, list.clone()));
    }
    list
}

/// A Codex account's ChatGPT sign-in (access token, account id); for the default account,
/// OpenCode's when Codex has none.
fn codex_auth(account: Option<&str>) -> Option<(String, Option<String>)> {
    let default = account.is_none_or(|a| a == crate::accounts::default_id("codex"));
    let home = if default { codex_home() } else { crate::accounts::dir(account?) };
    let own = home
        .and_then(|home| std::fs::read_to_string(home.join("auth.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|auth| {
            let token = auth["tokens"]["access_token"].as_str().filter(|t| !t.is_empty())?.to_string();
            Some((token, auth["tokens"]["account_id"].as_str().map(String::from)))
        });
    if default { own.or_else(opencode_chatgpt_token) } else { own }
}

fn codex_agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(15))).http_status_as_error(false).build().into()
}

fn with_codex_auth<B>(req: ureq::RequestBuilder<B>, token: &str, account: Option<&str>) -> ureq::RequestBuilder<B> {
    let req = req.header("Authorization", &format!("Bearer {token}")).header("User-Agent", "codex-cli");
    match account {
        Some(account) => req.header("ChatGPT-Account-Id", account),
        None => req,
    }
}

/// The usage endpoint's answer as a snapshot.
pub fn codex_usage_snapshot(body: &Value, at: i64) -> Option<Snapshot> {
    let limits = &body["rate_limit"];
    let mut windows: Vec<Window> = ["primary_window", "secondary_window"]
        .iter()
        .filter_map(|key| {
            let w = &limits[*key];
            let used = w["used_percent"].as_f64()?;
            let minutes = w["limit_window_seconds"].as_i64().unwrap_or(0) / 60;
            let resets_at = seconds_or_date(&w["reset_at"]).or_else(|| w["reset_after_seconds"].as_i64().map(|s| at + s * 1000));
            let (kind, label) = window_label(minutes);
            Some(Window { kind, label, used_percent: used, resets_at })
        })
        .collect();
    windows.extend(credit_window(&body["spend_control"]["individual_limit"]));
    let reset_credits = body["rate_limit_reset_credits"]["available_count"].as_i64();
    (!windows.is_empty()).then(|| Snapshot { provider: "codex".into(), windows, at, reset_credits, resets: Vec::new() })
}

/// Workspace plans: the member's monthly credit limit. None when no credits are allotted (a
/// limit of 0), which isn't "used up".
fn credit_window(credit: &Value) -> Option<Window> {
    let limit = &credit["limit"];
    let amount = limit.as_f64().or_else(|| limit.as_str().and_then(|s| s.trim().parse().ok()));
    if amount.is_some_and(|a| a <= 0.0) {
        return None;
    }
    let left = credit["remaining_percent"].as_f64()?;
    Some(Window {
        kind: "month-credit".into(),
        label: "Monthly credit".into(),
        used_percent: 100.0 - left,
        resets_at: seconds_or_date(&credit["resets_at"]),
    })
}

/// Session logs, newest first (sessions/YYYY/MM/DD/rollout-*.jsonl).
fn newest_logs(root: &Path, max: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let sorted_dirs = |dir: &Path| {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        entries.sort();
        entries.reverse();
        entries
    };
    'outer: for year in sorted_dirs(root) {
        for month in sorted_dirs(&year) {
            for day in sorted_dirs(&month) {
                let mut logs: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&day)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                    .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
                    .collect();
                logs.sort_by(|a, b| b.0.cmp(&a.0));
                files.extend(logs.into_iter().map(|(_, p)| p));
                if files.len() >= max {
                    break 'outer;
                }
            }
        }
    }
    files.truncate(max);
    files
}

/// The end of a file (rate limit events are near it); the first, likely partial, line dropped.
fn tail(path: &Path, bytes: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(bytes);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Some(if start > 0 { text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default() } else { text })
}

fn window_label(minutes: i64) -> (String, String) {
    match minutes {
        300 => ("session".into(), "5-hour".into()),
        10080 => ("week".into(), "Weekly".into()),
        m if m % 1440 == 0 => (format!("{}d", m / 1440), format!("{}-day", m / 1440)),
        m if m % 60 == 0 => (format!("{}h", m / 60), format!("{}-hour", m / 60)),
        m => (format!("{m}m"), format!("{m}-minute")),
    }
}

/// The last rate limit snapshot in a Codex session log. Codex logs several limit buckets
/// (`codex`, `codex_other`, per-model ones); only the main `codex` bucket is the plan's limits,
/// the one `/status` shows (no `limit_id` means `codex`).
pub fn codex_snapshot_in(log: &str) -> Option<Snapshot> {
    log.lines().rev().filter(|l| l.contains("\"rate_limits\"")).find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        let at = v["timestamp"].as_str().and_then(parse_rfc3339).unwrap_or_else(now_ms);
        let limits = &v["payload"]["rate_limits"];
        if limits["limit_id"].as_str().is_some_and(|id| id != "codex") {
            return None;
        }
        let mut windows: Vec<Window> = ["primary", "secondary"]
            .iter()
            .filter_map(|key| {
                let w = &limits[*key];
                let used = w["used_percent"].as_f64()?;
                let minutes = w["window_minutes"].as_i64().unwrap_or(0);
                let resets_at = seconds_or_date(&w["resets_at"]).or_else(|| w["resets_in_seconds"].as_i64().map(|s| at + s * 1000));
                let (kind, label) = window_label(minutes);
                Some(Window { kind, label, used_percent: used, resets_at })
            })
            .collect();
        windows.extend(credit_window(&limits["individual_limit"]));
        (!windows.is_empty()).then(|| Snapshot { provider: "codex".into(), windows, at, reset_credits: None, resets: Vec::new() })
    })
}

/// A session's context use at its last turn (from the newest `token_count` event).
pub fn codex_context_in(log: &str) -> Option<Context> {
    log.lines().rev().filter(|l| l.contains("\"model_context_window\"")).find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        let info = &v["payload"]["info"];
        let window = info["model_context_window"].as_u64().filter(|w| *w > 0)?;
        let tokens = info["last_token_usage"]["total_tokens"].as_u64()?;
        let at = v["timestamp"].as_str().and_then(parse_rfc3339).unwrap_or_else(now_ms);
        Some(Context { used_percent: tokens as f64 * 100.0 / window as f64, tokens, window, at, source: None })
    })
}

/// The session log for a pane: by session id (Codex's `thread-id`, the end of the log's file
/// name) when known, else the newest session started in `cwd`.
fn codex_log_for(root: &Path, session: Option<&str>, cwd: &str) -> Option<PathBuf> {
    let logs = newest_logs(root, 40);
    if let Some(id) = session.filter(|s| !s.is_empty()) {
        if let Some(log) = logs.iter().find(|p| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(id))) {
            return Some(log.clone());
        }
    }
    let wanted = Path::new(cwd);
    logs.into_iter().find(|log| {
        let Ok(file) = std::fs::File::open(log) else { return false };
        let mut first = String::new();
        let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(file.take(64 * 1024)), &mut first);
        serde_json::from_str::<Value>(&first).ok().and_then(|v| v["payload"]["cwd"].as_str().map(|c| Path::new(c) == wanted)).unwrap_or(false)
    })
}

/// The session log of exactly the Codex thread `session`, however old.
// Only the native app converts sessions (harness/convert.rs).
#[allow(dead_code)]
pub fn codex_log_of(session: &str) -> Option<PathBuf> {
    let log = |p: &PathBuf| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(session));
    newest_logs(&codex_sessions()?, usize::MAX).into_iter().find(log).filter(|_| !session.is_empty())
}

/// A Codex thread's session log (for `winfer code`'s Codex backend).
pub fn codex_log(session: Option<&str>, cwd: &str) -> Option<PathBuf> {
    codex_log_for(&codex_sessions()?, session, cwd)
}

/// A Claude Code session's transcript: `projects/<cwd, non-alphanumerics as ->/<id>.jsonl`,
/// else wherever a transcript with that id is (the folder naming may differ).
pub fn claude_transcript(session: &str, cwd: &str) -> Option<PathBuf> {
    if session.is_empty() {
        return None;
    }
    let config = crate::accounts::default_dir("claude")?;
    let projects = config.join("projects");
    let file = format!("{session}.jsonl");
    let folder: String = cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let direct = projects.join(folder).join(&file);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(&projects).ok()?.flatten().map(|e| e.path().join(&file)).find(|p| p.is_file())
}

#[tauri::command]
pub async fn usage_codex_context(session: Option<String>, cwd: String) -> Option<Context> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = codex_sessions()?;
        let log = codex_log_for(&root, session.as_deref(), &cwd)?;
        let context = codex_context_in(&tail(&log, 1024 * 1024)?)?;
        Some(Context { source: Some(log.to_string_lossy().into_owned()), ..context })
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub async fn usage_codex(account: Option<String>) -> Option<Snapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(mut live) = codex_live(account.as_deref()) {
            live.resets = codex_listed_resets(account.as_deref(), live.reset_credits.unwrap_or(0));
            return Some(live);
        }
        // Session logs are shared by all accounts, so they only stand in for the default one.
        if account.is_some_and(|a| a != crate::accounts::default_id("codex")) {
            return None;
        }
        let root = codex_sessions()?;
        // The newest reading of the last few sessions (a session started yesterday may still be
        // running, so folder order alone isn't enough).
        newest_logs(&root, 8).iter().filter_map(|log| codex_snapshot_in(&tail(log, 512 * 1024)?)).max_by_key(|s| s.at)
    })
    .await
    .ok()
    .flatten()
}

const CODEX_RESETS_URL: &str = "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits";

/// A banked rate limit reset the account can redeem: refills the plan's windows right away.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ResetCredit {
    pub id: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Unix ms.
    pub granted_at: Option<i64>,
    pub expires_at: Option<i64>,
}

fn codex_reset_credits(body: &Value) -> Vec<ResetCredit> {
    body["credits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["status"].as_str().is_none_or(|s| s == "available"))
        .filter_map(|c| {
            Some(ResetCredit {
                id: c["id"].as_str().filter(|s| !s.is_empty())?.to_string(),
                title: c["title"].as_str().map(String::from),
                description: c["description"].as_str().map(String::from),
                granted_at: seconds_or_date(&c["granted_at"]),
                expires_at: seconds_or_date(&c["expires_at"]),
            })
        })
        .collect()
}

/// What redeeming a reset did: "reset", "nothing_to_reset", "no_credit" or "already_redeemed".
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ResetOutcome {
    pub code: String,
    pub windows_reset: i64,
}

fn codex_call(url: &str, body: Option<Value>, account: Option<&str>) -> Result<Value, String> {
    crate::net_lock::check_cloud("the usage meters")?;
    let (token, account) = codex_auth(account).ok_or("Sign in to Codex with ChatGPT to use rate limit resets.")?;
    let agent = codex_agent();
    let result = match body {
        Some(body) => with_codex_auth(agent.post(url), &token, account.as_deref()).send_json(body),
        None => with_codex_auth(agent.get(url), &token, account.as_deref()).call(),
    };
    let mut response = result.map_err(|e| format!("Couldn't reach ChatGPT: {e}"))?;
    let status = response.status().as_u16();
    let value: Value = response.body_mut().read_json().unwrap_or(Value::Null);
    match status {
        200..=299 => Ok(value),
        401 | 403 => Err("Codex's sign-in has expired. Run Codex once to refresh it, then try again.".into()),
        _ => Err(value["detail"].as_str().or(value["error"]["message"].as_str()).map(String::from).unwrap_or_else(|| format!("ChatGPT answered {status}."))),
    }
}

#[tauri::command]
pub async fn usage_codex_resets(account: Option<String>) -> Result<Vec<ResetCredit>, String> {
    tauri::async_runtime::spawn_blocking(move || codex_call(CODEX_RESETS_URL, None, account.as_deref()).map(|body| codex_reset_credits(&body)))
        .await
        .map_err(|e| e.to_string())?
}

/// Redemptions whose outcome we never learned: retrying within ten minutes sends the same
/// request id, so the provider can't spend a second reset on it.
fn unsettled_redeems() -> &'static std::sync::Mutex<std::collections::HashMap<String, (String, i64)>> {
    static PENDING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, (String, i64)>>> = std::sync::OnceLock::new();
    PENDING.get_or_init(Default::default)
}

fn redeem_request_id(key: &str) -> String {
    let now = now_ms();
    let fresh = || format!("winfer-{:016x}", rand::random::<u64>());
    let Ok(mut pending) = unsettled_redeems().lock() else { return fresh() };
    pending.retain(|_, (_, at)| now - *at < 10 * 60_000);
    pending.entry(key.to_string()).or_insert_with(|| (fresh(), now)).0.clone()
}

fn settle_redeem(key: &str) {
    if let Ok(mut pending) = unsettled_redeems().lock() {
        pending.remove(key);
    }
}

/// Redeems a reset (the given one, else whichever the server picks).
#[tauri::command]
pub async fn usage_codex_redeem_reset(credit_id: Option<String>, account: Option<String>) -> Result<ResetOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let credit_id = credit_id.filter(|s| !s.is_empty());
        let key = format!("codex/{}/{}", account.as_deref().unwrap_or_default(), credit_id.as_deref().unwrap_or_default());
        let mut request = json!({ "redeem_request_id": redeem_request_id(&key) });
        if let Some(id) = credit_id {
            request["credit_id"] = json!(id);
        }
        let body = codex_call(&format!("{CODEX_RESETS_URL}/consume"), Some(request), account.as_deref())?;
        let code = body["code"].as_str().unwrap_or("unknown").to_string();
        if code != "unknown" {
            settle_redeem(&key);
        }
        if let Ok(mut cache) = codex_reset_cache().lock() {
            cache.clear();
        }
        Ok(ResetOutcome { code, windows_reset: body["windows_reset"].as_i64().unwrap_or(0) })
    })
    .await
    .map_err(|e| e.to_string())?
}

// Antigravity -----------------------------------------------------------------------------------

const AGY_QUOTA_URL: &str = "https://aicode.googleapis.com/v1alpha:fetchQuotaStatus";
const AGY_DAILY_QUOTA_URL: &str = "https://daily-cloudcode-pa.googleapis.com/v1internal";

/// Antigravity's sign-in in the system keyring (go-keyring: service "gemini", user "antigravity"),
/// as `{ token: { access_token, expiry, … }, … }`: the default one's. Antigravity renews it itself
/// while it runs. Any account's: [`crate::accounts::agy_sign_in`].
pub fn agy_keyring() -> Option<Value> {
    #[cfg(target_os = "macos")]
    let out = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", "gemini", "-a", "antigravity", "-w"])
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    #[cfg(target_os = "linux")]
    let out = Command::new("secret-tool")
        .args(["lookup", "service", "gemini", "username", "antigravity"])
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return None;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        if !out.status.success() {
            return None;
        }
        agy_decode_secret(String::from_utf8_lossy(&out.stdout).trim())
    }
}

/// go-keyring stores the secret as "go-keyring-base64:<base64 JSON>" (or plain JSON).
fn agy_decode_secret(secret: &str) -> Option<Value> {
    use base64::Engine;
    match secret.strip_prefix("go-keyring-base64:") {
        Some(encoded) => serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(encoded).ok()?).ok(),
        None => serde_json::from_str(secret).ok(),
    }
}

/// The access token, unless it has expired.
fn agy_token(auth: &Value, now: i64) -> Option<String> {
    let token = &auth["token"];
    if token["expiry"].as_str().and_then(parse_rfc3339).is_some_and(|at| at <= now) {
        return None;
    }
    token["access_token"].as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn agy_summary_root(body: &Value) -> &Value {
    if body["quotaSummary"].is_object() { &body["quotaSummary"] } else { body }
}

fn agy_summary_groups(body: &Value) -> &[Value] {
    agy_summary_root(body)["groups"].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn agy_is_gemini_group(group: &Value) -> bool {
    group["displayName"].as_str().is_some_and(|n| n.to_ascii_lowercase().contains("gemini"))
        || group["buckets"].as_array().is_some_and(|bs| {
            bs.iter().any(|b| b["bucketId"].as_str().is_some_and(|id| id.to_ascii_lowercase().starts_with("gemini")))
        })
}

fn agy_gemini_group(body: &Value) -> Option<&Value> {
    agy_summary_groups(body).iter().find(|g| agy_is_gemini_group(g))
}

/// Whether the summary has a Gemini group that shows anything used.
fn agy_gemini_used(body: &Value) -> bool {
    agy_gemini_group(body).is_some_and(|g| agy_summary_windows(&json!({ "groups": [g] })).iter().any(|w| w.used_percent > 0.0))
}

/// The plan's windows from whichever sources answered: Cloud Code Assist's summary (`daily`, what
/// `/usage` shows), AI Code's quota status (`aicode`) and the per-model buckets (`per_model`).
/// A source that doesn't meter an account's Gemini use still answers with an untouched (100% left)
/// Gemini group, so a Gemini figure showing real use always wins over an untouched one.
pub fn agy_windows(daily: Option<&Value>, aicode: Option<&Value>, per_model: Option<&Value>) -> Vec<Window> {
    let summaries = || [daily, aicode].into_iter().flatten();
    let per_model = per_model.and_then(agy_gemini_window);
    let gemini = summaries()
        .find(|s| agy_gemini_used(s))
        .or_else(|| match &per_model {
            Some(w) if w.used_percent > 0.0 => None,
            _ => summaries().find(|s| agy_gemini_group(s).is_some()),
        })
        .and_then(agy_gemini_group);
    let others = summaries()
        .map(|s| agy_summary_groups(s).iter().filter(|g| !agy_is_gemini_group(g)))
        .map(|groups| groups.cloned().collect::<Vec<_>>())
        .find(|groups| !groups.is_empty())
        .unwrap_or_default();
    let groups: Vec<Value> = gemini.cloned().into_iter().chain(others).collect();
    let mut ws = agy_summary_windows(&json!({ "groups": groups }));
    if gemini.is_none() {
        ws.extend(per_model);
    }
    ws
}

/// Groups of models sharing a 5-hour and a weekly limit, from `fetchQuotaStatus`'s `quotaSummary`
/// (with `refreshWindowLabel`) or legacy `retrieveUserQuotaSummary` (with `window`). With more
/// than one group, each group's windows are named after it.
pub fn agy_summary_windows(body: &Value) -> Vec<Window> {
    let groups = agy_summary_groups(body);
    let many = groups.len() > 1;
    groups
        .iter()
        .enumerate()
        .flat_map(|(i, group)| {
            let name = group["displayName"].as_str().unwrap_or("Models").to_string();
            group["buckets"].as_array().into_iter().flatten().filter_map(move |b| {
                if b["disabled"].as_bool() == Some(true) {
                    return None;
                }
                let win = b["refreshWindowLabel"].as_str().or_else(|| b["window"].as_str()).unwrap_or_default();
                let left = match b["remainingFraction"].as_f64() {
                    Some(f) => f,
                    // proto3 JSON omits 0.0: a bucket with a reset time or window label and no remainingFraction is exhausted.
                    None if !b["resetTime"].is_null() || !win.is_empty() => 0.0,
                    None => return None,
                };
                let (kind, label) = match win {
                    "5h" => ("session".to_string(), "5-hour".to_string()),
                    "weekly" => ("week".to_string(), "Weekly".to_string()),
                    other => (other.to_string(), b["displayName"].as_str().unwrap_or(other).to_string()),
                };
                let (kind, label) = if many { (format!("{kind}-{i}"), format!("{label} ({name})")) } else { (kind, label) };
                Some(Window { kind, label, used_percent: ((1.0 - left) * 100.0).clamp(0.0, 100.0), resets_at: seconds_or_date(&b["resetTime"]) })
            })
        })
        .collect()
}

/// Per-model buckets (`retrieveUserQuota`). Used when no summary has a trustworthy Gemini group:
/// picks the Gemini model with the least left.
pub fn agy_gemini_window(body: &Value) -> Option<Window> {
    let (bucket, left) = body["buckets"]
        .as_array()?
        .iter()
        .filter(|b| {
            b["modelId"]
                .as_str()
                .or_else(|| b["model"]["modelId"].as_str())
                .is_some_and(|m| m.starts_with("gemini"))
        })
        .filter_map(|b| {
            let left = match b["remainingFraction"].as_f64() {
                Some(f) => f,
                None if !b["resetTime"].is_null() => 0.0,
                None => return None,
            };
            Some((b, left))
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))?;
    Some(Window { kind: "gemini".into(), label: "Gemini models".into(), used_percent: ((1.0 - left) * 100.0).clamp(0.0, 100.0), resets_at: seconds_or_date(&bucket["resetTime"]) })
}

const AGY_FALLBACK_VERSION: &str = "1.5.20";

/// The installed Antigravity CLI's version. Asked again every ten minutes: it updates itself.
pub fn agy_version() -> Option<String> {
    static SEEN: std::sync::Mutex<Option<(std::time::Instant, Option<String>)>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap();
    // Without an answer sooner, in case it just didn't start.
    if let Some((_, version)) = seen.as_ref().filter(|(at, v)| at.elapsed().as_secs() < if v.is_some() { 600 } else { 30 }) {
        return version.clone();
    }
    let version = crate::env::launcher("agy")
        .and_then(|launcher| {
            crate::env::no_window(
                Command::new(&launcher.program)
                    .args(&launcher.args)
                    .arg("--version")
                    .env("PATH", crate::env::path_var())
                    .stdin(Stdio::null())
                    .stderr(Stdio::null()),
            )
            .output()
            .ok()
        })
        .filter(|o| o.status.success())
        .and_then(|o| parse_claude_version(&String::from_utf8_lossy(&o.stdout)));
    *seen = Some((std::time::Instant::now(), version.clone()));
    version
}

/// The Antigravity CLI's own `User-Agent` (`antigravity/cli/<version>`). Cloud Code Assist leaves
/// the Gemini group out of the quota summary for any other client, including plain `antigravity`.
fn agy_user_agent() -> String {
    format!("antigravity/cli/{}", agy_version().unwrap_or_else(|| AGY_FALLBACK_VERSION.to_string()))
}

fn agy_fetch_quota_status(agent: &ureq::Agent, token: &str) -> Result<Value, ureq::Error> {
    agent.get(AGY_QUOTA_URL)
        .header("Authorization", &format!("Bearer {token}"))
        .header("User-Agent", agy_user_agent())
        .call()?
        .body_mut()
        .read_json()
}

fn agy_daily_call(agent: &ureq::Agent, token: &str, method: &str) -> Result<Value, ureq::Error> {
    agent.post(&format!("{AGY_DAILY_QUOTA_URL}:{method}"))
        .header("Authorization", &format!("Bearer {token}"))
        // The quota endpoints only answer Antigravity's own clients.
        .header("User-Agent", agy_user_agent())
        .send_json(json!({}))?
        .body_mut()
        .read_json()
}

fn agy_error_message(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(429) => "Antigravity is limiting how often usage can be read; trying again later.",
        ureq::Error::StatusCode(401 | 403) => "Antigravity sign-in expired. Run agy once to renew it, then refresh.",
        _ => "Couldn't refresh Antigravity limits. Check your connection and Antigravity sign-in.",
    }
    .to_string()
}

/// Antigravity's plan limits, as its `/usage` shows them, with an account's own sign-in (None: the
/// default one's).
#[tauri::command]
pub async fn usage_agy(account: Option<String>) -> Result<Snapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::net_lock::check_cloud("the usage meters")?;
        let id = account.unwrap_or_else(|| crate::accounts::default_id("agy"));
        let token = crate::accounts::agy_sign_in(&id).and_then(|a| agy_token(&a, now_ms()))
            .ok_or("Antigravity sign-in unavailable or expired. Run agy once to renew it, then refresh.")?;
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(10))).build().into();
        let daily = match agy_daily_call(&agent, &token, "retrieveUserQuotaSummary") {
            // A passing failure: keep the last reading rather than trust the other sources alone.
            Err(e) if !matches!(e, ureq::Error::StatusCode(400 | 401 | 403 | 404)) => return Err(agy_error_message(e)),
            daily => daily,
        };
        // Real Gemini use in the summary settles it; otherwise ask the other sources too.
        let (aicode, per_model) = if daily.as_ref().is_ok_and(agy_gemini_used) {
            (None, None)
        } else {
            (Some(agy_fetch_quota_status(&agent, &token)), agy_daily_call(&agent, &token, "retrieveUserQuota").ok())
        };
        let windows = agy_windows(daily.as_ref().ok(), aicode.as_ref().and_then(|r| r.as_ref().ok()), per_model.as_ref());
        if windows.is_empty() {
            return Err(match (daily, aicode) {
                (Err(e), _) | (_, Some(Err(e))) => agy_error_message(e),
                _ => "Antigravity returned no plan limits.".to_string(),
            });
        }
        Ok(Snapshot { provider: "agy".into(), windows, at: now_ms(), reset_credits: None, resets: Vec::new() })
    }).await.map_err(|_| "Antigravity usage refresh failed.".to_string())?
}

// Grok Build ------------------------------------------------------------------------------------

/// The agents whose plan limits winfer reads, in the order they're shown. Grok's has no accounts
/// to switch between (see [`crate::accounts::PROVIDERS`]), just the one it's signed in to.
pub const PLANS: [&str; 4] = ["claude", "codex", "agy", "grok"];

/// Whether the installed `cursor-agent` is Grok Build, found out when the limits are read.
static CURSOR_IS_GROK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether an agent (or WinferCode backend) is signed in to Grok's plan.
pub fn on_grok_plan(provider: &str) -> bool {
    provider == "grok" || (provider == "cursor" && CURSOR_IS_GROK.load(std::sync::atomic::Ordering::Relaxed))
}

/// Whether Grok's plan limit counts `model` ("grok/grok-4.7", "composer-2.5"): it's for xAI's own
/// models, the other vendors' are billed apart.
pub fn grok_plan_covers(model: &str) -> bool {
    let model = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    matches!(model.as_str(), "" | "default" | "auto") || model.starts_with("grok") || model.starts_with("composer")
}

pub(crate) fn grok_home() -> Option<PathBuf> {
    std::env::var_os("GROK_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".grok")))
}

/// What `grok usage --json` printed.
pub fn grok_snapshot(body: &Value, at: i64) -> Result<Snapshot, String> {
    match body["status"].as_str() {
        Some("ok") => {}
        Some("managedByTeam") => return Err("Grok's usage limits are managed by your team.".into()),
        Some("apiKey") => return Err("Grok runs on an API key, which has no plan limits.".into()),
        Some("modelEndpoint" | "selfMetered") => return Err("Grok runs on your own endpoint, which has no plan limits.".into()),
        _ => return Err("Grok has no plan usage to report.".into()),
    }
    let used = body["usedPercent"].as_f64().ok_or("Grok didn't say how much of its plan is used.")?;
    let (kind, label) = match body["period"].as_str() {
        Some("monthly") => ("month", "Monthly"),
        _ => ("week", "Weekly"),
    };
    let window = Window { kind: kind.into(), label: label.into(), used_percent: used.clamp(0.0, 100.0), resets_at: body["resetsAt"].as_str().and_then(parse_rfc3339) };
    Ok(Snapshot { provider: "grok".into(), windows: vec![window], at, reset_credits: None, resets: Vec::new() })
}

const GROK_SIGN_IN: &str = "Grok isn't signed in, or its sign-in expired. Run grok login, then refresh.";

/// Grok's plan limits, as its `/usage` shows them. None: it isn't installed.
#[tauri::command]
pub async fn usage_grok() -> Result<Option<Snapshot>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let cursor = crate::harness::backend::grok::unified();
        CURSOR_IS_GROK.store(cursor, std::sync::atomic::Ordering::Relaxed);
        let program = match crate::env::find_command("grok") {
            Some(_) => "grok",
            None if cursor => "cursor-agent",
            None => return Ok(None),
        };
        crate::net_lock::check_cloud("the usage meters")?;
        // Spares starting it just to hear that it's signed out.
        if !grok_home().is_some_and(|h| h.join("auth.json").is_file()) {
            return Err(GROK_SIGN_IN.to_string());
        }
        let (ok, out, err) = crate::env::run_with_timeout(program, &["usage", "--json"], Some(&std::env::temp_dir()), std::time::Duration::from_secs(20))
            .ok_or("Grok took too long to report its usage.")?;
        match parse_json(&out).filter(|_| ok) {
            Some(body) => grok_snapshot(&body, now_ms()).map(Some),
            None if err.to_ascii_lowercase().contains("not signed in") => Err(GROK_SIGN_IN.to_string()),
            None => Err("Couldn't refresh Grok's limits. Update Grok Build (grok update) if this keeps happening.".to_string()),
        }
    })
    .await
    .map_err(|_| "Grok usage refresh failed.".to_string())?
}

// OpenCode --------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spend {
    pub tokens: u64,
    pub cost: f64,
    pub sessions: u64,
}

fn opencode_stats_spend(v: &Value) -> Spend {
    let t = &v["tokens"];
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    Spend {
        tokens: n(&t["input"]) + n(&t["output"]) + n(&t["reasoning"]) + n(&t["cache"]["read"]) + n(&t["cache"]["write"]),
        cost: v["cost"].as_f64().unwrap_or(0.0),
        sessions: n(&v["sessions"]),
    }
}

/// Today's tokens and cost from `opencode stats` (OpenCode 2; older versions return None).
#[tauri::command]
pub async fn usage_opencode() -> Option<Spend> {
    tauri::async_runtime::spawn_blocking(|| {
        let launcher = crate::env::launcher("opencode")?;
        let out = crate::env::no_window(
            Command::new(&launcher.program)
                .args(&launcher.args)
                .args(["stats", "--days", "0", "--cost", "--json"])
                .env("PATH", crate::env::path_var())
                .stdin(Stdio::null())
                .stderr(Stdio::null()),
        )
        .output()
        .ok()?;
        let v: Value = serde_json::from_slice(&out.stdout).ok()?;
        Some(opencode_stats_spend(&v))
    })
    .await
    .ok()
    .flatten()
}

fn opencode_data() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".local/share")))?;
    Some(data.join("opencode"))
}

/// OpenCode's sign-ins per model provider (`auth.json`).
fn opencode_auth() -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(opencode_data()?.join("auth.json")).ok()?).ok()
}

/// Whether OpenCode signs in to a model provider with an account (a plan with usage limits,
/// like ChatGPT or Claude) rather than an API key.
fn opencode_signed_in(auth: &Value, provider: &str) -> bool {
    auth[provider]["type"].as_str() == Some("oauth")
}

/// OpenCode's ChatGPT access token and account, unless it has expired (OpenCode refreshes it
/// on its next run).
fn opencode_chatgpt_token() -> Option<(String, Option<String>)> {
    let auth = opencode_auth()?;
    let openai = &auth["openai"];
    if !opencode_signed_in(&auth, "openai") || openai["expires"].as_i64().is_some_and(|e| e <= now_ms()) {
        return None;
    }
    let token = openai["access"].as_str().filter(|t| !t.is_empty())?.to_string();
    Some((token, openai["accountId"].as_str().map(String::from)))
}

/// The model an OpenCode session uses and whether its provider is signed in with a plan.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OpencodeModel {
    pub provider: String,
    pub model: String,
    pub plan: bool,
}

/// The model of the newest OpenCode session (not a subagent's) started in `cwd`: its last
/// answer's model, else the session's.
fn opencode_model_at(conn: &rusqlite::Connection, cwd: &str) -> Option<Value> {
    let mut stmt = conn
        .prepare("select id, directory, model from session_v2 where parent_id is null order by time_updated desc limit 200")
        .ok()?;
    let (session, model): (String, Option<String>) = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))
        .ok()?
        .flatten()
        .find(|(_, dir, _)| same_dir(dir, cwd))
        .map(|(id, _, model)| (id, model))?;
    let mut stmt = conn
        .prepare("select data from session_message where session_id = ?1 and type = 'assistant' order by seq desc limit 1")
        .ok()?;
    let last = stmt
        .query_map([&session], |r| r.get::<_, String>(0))
        .ok()?
        .flatten()
        .find_map(|raw| serde_json::from_str::<Value>(&raw).ok().map(|d| d["model"].clone()).filter(Value::is_object));
    last.or_else(|| model.and_then(|m| serde_json::from_str(&m).ok()))
}

/// Which model the OpenCode session in a pane's folder uses (OpenCode 2; older versions: None).
#[tauri::command]
pub async fn usage_opencode_model(cwd: String) -> Option<OpencodeModel> {
    tauri::async_runtime::spawn_blocking(move || {
        let model = opencode_model_at(&opencode_db()?, &cwd)?;
        let provider = model["providerID"].as_str()?.to_string();
        let plan = opencode_auth().is_some_and(|auth| opencode_signed_in(&auth, &provider));
        Some(OpencodeModel { provider, model: model["id"].as_str().unwrap_or_default().into(), plan })
    })
    .await
    .ok()
    .flatten()
}

/// OpenCode 2's database (sessions, messages, the models catalog), read-only.
pub(crate) fn opencode_db() -> Option<rusqlite::Connection> {
    let path = opencode_data()?.join("opencode.db");
    if !path.exists() {
        return None;
    }
    let conn = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    Some(conn)
}

fn same_dir(a: &str, b: &str) -> bool {
    let norm = |p: &str| p.trim_end_matches(['/', '\\']).replace('\\', "/");
    if cfg!(windows) { norm(a).eq_ignore_ascii_case(&norm(b)) } else { norm(a) == norm(b) }
}

/// Tokens in the context after an assistant message: everything the model saw and wrote.
fn opencode_message_tokens(data: &Value) -> Option<u64> {
    let t = &data["tokens"];
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let total = n(&t["input"]) + n(&t["output"]) + n(&t["reasoning"]) + n(&t["cache"]["read"]) + n(&t["cache"]["write"]);
    (total > 0).then_some(total)
}

/// A model's context window from OpenCode's cached models.dev catalog. Parsed once (it's large).
fn opencode_model_window(conn: &rusqlite::Connection, provider: &str, model: &str) -> Option<u64> {
    static CATALOG: std::sync::Mutex<Option<std::collections::HashMap<String, u64>>> = std::sync::Mutex::new(None);
    let mut catalog = CATALOG.lock().ok()?;
    if catalog.is_none() {
        let raw: String = conn.query_row("select value from kv where key = 'models-dev:catalog'", [], |r| r.get(0)).ok()?;
        let outer: Value = serde_json::from_str(&raw).ok()?;
        let body: Value = match &outer["body"] {
            Value::String(s) => serde_json::from_str(s).ok()?,
            v => v.clone(),
        };
        let mut windows = std::collections::HashMap::new();
        for (pid, p) in body.as_object()? {
            for (mid, m) in p["models"].as_object().into_iter().flatten() {
                if let Some(ctx) = m["limit"]["context"].as_u64() {
                    windows.insert(format!("{pid}/{mid}"), ctx);
                }
            }
        }
        *catalog = Some(windows);
    }
    catalog.as_ref()?.get(&format!("{provider}/{model}")).copied()
}

/// Context use of the newest OpenCode session (not a subagent's) started in `cwd`.
fn opencode_context_at(conn: &rusqlite::Connection, cwd: &str) -> Option<Context> {
    let mut stmt = conn
        .prepare("select id, directory, model from session_v2 where parent_id is null order by time_updated desc limit 200")
        .ok()?;
    let (session, model): (String, Option<String>) = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))
        .ok()?
        .flatten()
        .find(|(_, dir, _)| same_dir(dir, cwd))
        .map(|(id, _, model)| (id, model))?;
    let mut stmt = conn
        .prepare("select data, time_updated from session_message where session_id = ?1 and type = 'assistant' order by seq desc limit 20")
        .ok()?;
    let (tokens, data, at) = stmt
        .query_map([&session], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .ok()?
        .flatten()
        .find_map(|(raw, at)| {
            let data: Value = serde_json::from_str(&raw).ok()?;
            Some((opencode_message_tokens(&data)?, data, at))
        })?;
    // The message names its model; the session's model is the fallback.
    let model = Some(data["model"].clone()).filter(|m| m.is_object()).or_else(|| model.and_then(|m| serde_json::from_str(&m).ok()))?;
    let window = opencode_model_window(conn, model["providerID"].as_str()?, model["id"].as_str()?)?;
    Some(Context { used_percent: tokens as f64 * 100.0 / window as f64, tokens, window, at, source: Some(session) })
}

/// Context use of the OpenCode session in a pane's folder (OpenCode 2; older versions: None).
#[tauri::command]
pub async fn usage_opencode_context(cwd: String) -> Option<Context> {
    tauri::async_runtime::spawn_blocking(move || opencode_context_at(&opencode_db()?, &cwd)).await.ok().flatten()
}

// Dates -----------------------------------------------------------------------------------------

/// "2026-10-14T00:00:29.123Z" (or with an offset) → unix ms.
pub(crate) fn parse_rfc3339(s: &str) -> Option<i64> {
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, sec) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let rest = &s[19..];
    let (frac, zone) = match rest.strip_prefix('.') {
        Some(r) => {
            let end = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
            let digits = &r[..end.min(3)];
            let ms = format!("{digits:0<3}").parse::<i64>().ok()?;
            (ms, &r[end..])
        }
        None => (0, rest),
    };
    let offset = match zone {
        "" | "Z" | "z" => 0,
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let hh: i64 = z.get(1..3)?.parse().ok()?;
            let mm: i64 = z.get(4..6).and_then(|m| m.parse().ok()).unwrap_or(0);
            sign * (hh * 60 + mm)
        }
    };
    // Days from civil (Howard Hinnant).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + h * 3600 + mi * 60 + sec - offset * 60) * 1000) + frac)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dates() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2026-10-14T00:00:29.5Z"), Some(1791936029500));
        assert_eq!(parse_rfc3339("2026-10-14T02:00:29+02:00"), Some(1791936029000));
    }

    #[test]
    fn reads_claude_status_line_limits() {
        let input = json!({ "rate_limits": {
            "five_hour": { "used_percentage": 38.0, "resets_at": 1791936000 },
            "seven_day": { "used_percentage": 69.5, "resets_at": 1792500000 },
        }});
        let w = claude_windows(&input);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].kind, "session");
        assert_eq!(w[0].resets_at, Some(1791936000000));
        assert_eq!(w[1].used_percent, 69.5);
        assert!(claude_windows(&json!({ "rate_limits": null })).is_empty());
    }

    #[test]
    fn reads_live_claude_limits_including_exhausted_session() {
        let body = json!({
            "five_hour": { "utilization": 100.0, "resets_at": "2026-10-14T02:00:29+02:00" },
            "seven_day": { "utilization": 17.0, "resets_at": "2026-10-20T00:00:00Z" },
            "seven_day_opus": null,
            "seven_day_sonnet": { "utilization": 0, "resets_at": null }
        });
        let s = claude_usage_snapshot(&body, 123).unwrap();
        assert_eq!((s.provider.as_str(), s.at), ("claude", 123));
        assert_eq!(s.windows.len(), 3);
        assert_eq!((s.windows[0].used_percent, s.windows[0].resets_at), (100.0, Some(1791936029000)));
        assert_eq!(s.windows[1].used_percent, 17.0);
        assert_eq!(s.windows[2].used_percent, 0.0);
        assert!(claude_usage_snapshot(&json!({}), 0).is_none());
    }

    #[test]
    fn reads_only_unexpired_claude_oauth_tokens() {
        let auth = json!({ "claudeAiOauth": { "accessToken": "test-token", "expiresAt": 100 } });
        assert_eq!(claude_token(&auth, 99).as_deref(), Some("test-token"));
        assert!(claude_token(&auth, 100).is_none());
        assert!(claude_token(&json!({ "apiKey": "test-key" }), 0).is_none());
        assert!(claude_token(&json!({ "claudeAiOauth": { "accessToken": "" } }), 0).is_none());
    }

    #[test]
    fn parses_claude_cli_version_and_retry_after() {
        assert_eq!(parse_claude_version("2.1.330 (Claude Code)\n").as_deref(), Some("2.1.330"));
        assert_eq!(parse_claude_version("3.0.0-beta.1 (Claude Code)").as_deref(), Some("3.0.0-beta.1"));
        assert_eq!(parse_claude_version("unknown"), None);
        assert_eq!(parse_retry_after_secs(Some("0")), None);
        assert_eq!(parse_retry_after_secs(Some(" 120 ")), Some(120));
        assert_eq!(parse_retry_after_secs(Some("invalid")), None);
        assert_eq!(parse_retry_after_secs(None), None);
    }

    #[test]
    fn reads_claude_cached_usage_for_matching_account() {
        let state = json!({
            "oauthAccount": { "accountUuid": "acc-1" },
            "cachedUsageUtilization": {
                "fetchedAtMs": 1795283895492_i64,
                "accountUuid": "acc-1",
                "utilization": {
                    "five_hour": { "utilization": 58, "resets_at": "2026-11-21T19:50:00.408352+00:00" },
                    "seven_day": { "utilization": 21, "resets_at": "2026-11-27T18:00:00.408376+00:00" }
                }
            }
        });
        let snap = claude_cached_snapshot(&state).unwrap();
        assert_eq!(snap.at, 1795283895492);
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].used_percent, 58.0);
        assert_eq!(snap.windows[1].used_percent, 21.0);

        let mismatched = json!({
            "oauthAccount": { "accountUuid": "acc-2" },
            "cachedUsageUtilization": state["cachedUsageUtilization"]
        });
        assert!(claude_cached_snapshot(&mismatched).is_none());
    }

    #[test]
    fn claude_statusline_command_handles_windows_and_unix_paths() {
        // Per-user Windows path (no spaces, backslashes): forward slashes work in Git Bash & PowerShell.
        assert_eq!(
            claude_statusline_command(r"C:\Users\Alice\AppData\Local\winfer\winfer.exe", true, false),
            "C:/Users/Alice/AppData/Local/winfer/winfer.exe statusline"
        );
        assert_eq!(
            claude_statusline_command(r"C:\Users\Alice\AppData\Local\winfer\winfer.exe", true, true),
            "C:/Users/Alice/AppData/Local/winfer/winfer.exe statusline"
        );
        // System-wide Windows path (spaces + backslashes): double quotes for Git Bash, `& '...'` for PowerShell.
        assert_eq!(
            claude_statusline_command(r"C:\Program Files\winfer\winfer.exe", true, false),
            "\"C:/Program Files/winfer/winfer.exe\" statusline"
        );
        assert_eq!(
            claude_statusline_command(r"C:\Program Files\winfer\winfer.exe", true, true),
            "& 'C:/Program Files/winfer/winfer.exe' statusline"
        );
        // Extended-length Windows prefix stripped, and PowerShell single-quote escaping works.
        assert_eq!(
            claude_statusline_command(r"\\?\C:\Users\O'Brien\winfer.exe", true, true),
            "& 'C:/Users/O''Brien/winfer.exe' statusline"
        );
        // Git Bash double-quote escaping for `$` and backticks.
        assert_eq!(
            claude_statusline_command(r"C:\Users\Alice$1\winfer.exe", true, false),
            "\"C:/Users/Alice\\$1/winfer.exe\" statusline"
        );
        // Unix paths stay clean (and quote safely when needed).
        assert_eq!(
            claude_statusline_command("/Applications/Winfer.app/Contents/MacOS/winfer", false, false),
            "/Applications/Winfer.app/Contents/MacOS/winfer statusline"
        );
        assert_eq!(
            claude_statusline_command("/Users/alice/My Apps/winfer", false, false),
            "'/Users/alice/My Apps/winfer' statusline"
        );
        assert_eq!(
            claude_statusline_command("/Users/alice/O'Brien/winfer", false, false),
            "'/Users/alice/O'\\''Brien/winfer' statusline"
        );
    }

    #[test]
    fn identifies_wsl_bash_vs_git_bash() {
        assert!(is_wsl_bash(Path::new(r"C:\Windows\System32\bash.exe")));
        assert!(is_wsl_bash(Path::new(r"c:\windows\syswow64\bash.exe")));
        assert!(is_wsl_bash(Path::new(r"C:\Users\Alice\AppData\Local\Microsoft\WindowsApps\bash.exe")));
        assert!(!is_wsl_bash(Path::new(r"C:\Program Files\Git\bin\bash.exe")));
        assert!(!is_wsl_bash(Path::new(r"C:\Program Files\Git\usr\bin\bash.exe")));
    }

    #[test]
    fn claude_token_and_json_handle_windows_bom_and_expiry_formats() {
        // UTF-8 BOM from Windows editors / PowerShell Set-Content.
        let with_bom = "\u{feff}{\"claudeAiOauth\":{\"accessToken\":\"tok-bom\",\"expiresAt\":1795283895492.0}}";
        let parsed = parse_json(with_bom).unwrap();
        assert_eq!(claude_token(&parsed, 1795283895000).as_deref(), Some("tok-bom"));
        assert!(claude_token(&parsed, 1795283895492).is_none());

        // Unix seconds `expiresAt` compared against unix ms `now`.
        let secs = json!({ "claudeAiOauth": { "accessToken": "tok-sec", "expiresAt": 1_800_000_000 } });
        assert_eq!(claude_token(&secs, 1_795_000_000_000).as_deref(), Some("tok-sec"));
        assert!(claude_token(&secs, 1_800_000_000_000).is_none());

        // RFC 3339 string `expiresAt`.
        let iso = json!({ "claudeAiOauth": { "accessToken": "tok-iso", "expiresAt": "2026-10-20T00:00:00Z" } });
        let expiry = parse_rfc3339("2026-10-20T00:00:00Z").unwrap();
        assert_eq!(claude_token(&iso, expiry - 1).as_deref(), Some("tok-iso"));
        assert!(claude_token(&iso, expiry).is_none());
    }

    #[test]
    fn parses_claude_version_with_windows_bom_crlf_and_preamble() {
        assert_eq!(parse_claude_version("\u{feff}2.1.330 (Claude Code)\r\n").as_deref(), Some("2.1.330"));
        assert_eq!(parse_claude_version("v2.1.330 (Claude Code)\r\n").as_deref(), Some("2.1.330"));
        assert_eq!(parse_claude_version("Warning: something\r\n2.1.330 (Claude Code)\r\n").as_deref(), Some("2.1.330"));
    }

    #[test]
    fn preserves_one_percent_in_api_usage_and_scales_fractions_in_rate_limit_events() {
        // `/api/oauth/usage` sends 1.0 for 1% — must NOT be multiplied by 100.
        let api = json!({
            "five_hour": { "utilization": 1.0, "resets_at": "2026-10-14T02:00:29+02:00" },
            "seven_day": { "utilization": 0.5, "resets_at": 1792500000000_i64 }
        });
        let snap = claude_usage_snapshot(&api, 123).unwrap();
        assert_eq!(snap.windows[0].used_percent, 1.0);
        assert_eq!(snap.windows[1].used_percent, 0.5);
        // Unix ms resets_at must not be multiplied by 1000 again.
        assert_eq!(snap.windows[1].resets_at, Some(1792500000000));

        // `stream-json` `rate_limit_event` sends 0.0..=1.0 fractions (or `status: "rejected"`).
        let five = claude_window_from_rate_limit(&json!({
            "rateLimitType": "five_hour",
            "status": "allowed_warning",
            "utilization": 0.42,
            "resetsAt": 1791936000
        }))
        .unwrap();
        assert_eq!((five.kind.as_str(), five.used_percent, five.resets_at), ("session", 42.0, Some(1791936000000)));

        let rejected = claude_window_from_rate_limit(&json!({
            "rateLimitType": "seven_day",
            "status": "rejected",
            "resetsAt": 1792500000000_i64
        }))
        .unwrap();
        assert_eq!((rejected.kind.as_str(), rejected.used_percent, rejected.resets_at), ("week", 100.0, Some(1792500000000)));

        // `allowed` without utilization must not fabricate 0%.
        assert!(claude_window_from_rate_limit(&json!({ "rateLimitType": "five_hour", "status": "allowed" })).is_none());
    }

    /// Read-only integration check; never prints credentials.
    #[test]
    #[ignore]
    fn claude_live_on_this_machine() {
        let result = tauri::async_runtime::block_on(usage_claude(None));
        assert!(result.is_ok(), "{}", result.unwrap_err());
    }

    #[test]
    fn reads_context_use() {
        let input = json!({ "context_window": { "total_input_tokens": 84000, "context_window_size": 200000, "used_percentage": 42 } });
        let c = claude_context(&input).unwrap();
        assert_eq!((c.used_percent, c.tokens, c.window), (42.0, 84000, 200000));
        // Real statusLine payload: `total_input_tokens` is cumulative uncached input while `current_usage` is the active prompt.
        let with_current = json!({
            "context_window": {
                "total_input_tokens": 184,
                "context_window_size": 200000,
                "used_percentage": 65.0,
                "current_usage": {
                    "input_tokens": 100,
                    "cache_creation_input_tokens": 5000,
                    "cache_read_input_tokens": 124900,
                    "output_tokens": 400
                }
            }
        });
        let c = claude_context(&with_current).unwrap();
        assert_eq!((c.used_percent, c.tokens, c.window), (65.0, 130000, 200000));
        // Without `current_usage`, derive current tokens from `used_percentage` rather than cumulative `total_input_tokens`.
        let pct_only = json!({ "context_window": { "total_input_tokens": 500000, "context_window_size": 200000, "used_percentage": 30.0 } });
        let c = claude_context(&pct_only).unwrap();
        assert_eq!((c.used_percent, c.tokens, c.window), (30.0, 60000, 200000));
        assert!(claude_context(&json!({})).is_none());

        let spend = opencode_stats_spend(&json!({
            "sessions": 2,
            "cost": 1.25,
            "tokens": { "input": 1000, "output": 500, "reasoning": 200, "cache": { "read": 50000, "write": 3000 } }
        }));
        assert_eq!((spend.tokens, spend.sessions), (54700, 2));
        assert!((spend.cost - 1.25).abs() < 1e-9);

        let log = r#"{"timestamp":"2026-10-14T00:10:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":47500},"model_context_window":475000}}}"#;
        let c = codex_context_in(log).unwrap();
        assert_eq!((c.used_percent, c.tokens), (10.0, 47500));
    }

    #[test]
    fn reads_the_last_codex_rate_limits() {
        let log = [
            r#"{"timestamp":"2026-10-14T00:00:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":5.0,"window_minutes":300,"resets_at":1791929188},"secondary":{"used_percent":1.0,"window_minutes":10080,"resets_at":1792515988}}}}"#,
            r#"{"timestamp":"2026-10-14T00:10:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":12.0,"window_minutes":300,"resets_at":1791929188},"secondary":{"used_percent":3.0,"window_minutes":10080,"resets_at":1792515988}}}}"#,
            r#"{"timestamp":"2026-10-14T00:11:00.000Z","type":"response_item","payload":{}}"#,
        ]
        .join("\n");
        let s = codex_snapshot_in(&log).unwrap();
        assert_eq!(s.at, parse_rfc3339("2026-10-14T00:10:00.000Z").unwrap());
        assert_eq!(s.windows[0], Window { kind: "session".into(), label: "5-hour".into(), used_percent: 12.0, resets_at: Some(1791929188000) });
        assert_eq!(s.windows[1].kind, "week");
    }

    #[test]
    fn reads_only_the_main_codex_bucket() {
        let log = [
            r#"{"timestamp":"2026-10-14T00:00:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"codex","primary":null,"secondary":{"used_percent":8.0,"window_minutes":10080,"resets_at":1792515988},"individual_limit":{"limit":"100","used":"0","remaining_percent":100,"resets_at":1793000000}}}}"#,
            r#"{"timestamp":"2026-10-14T00:10:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"codex_other","primary":null,"secondary":{"used_percent":23.0,"window_minutes":10080,"resets_at":1792515988}}}}"#,
        ]
        .join("\n");
        let s = codex_snapshot_in(&log).unwrap();
        assert_eq!(s.windows.len(), 2);
        assert_eq!((s.windows[0].kind.as_str(), s.windows[0].used_percent), ("week", 8.0));
        assert_eq!((s.windows[1].kind.as_str(), s.windows[1].used_percent, s.windows[1].resets_at), ("month-credit", 0.0, Some(1793000000000)));
    }

    #[test]
    fn reads_the_codex_usage_endpoint() {
        let body = json!({
            "plan_type": "business",
            "rate_limit": {
                "primary_window": { "used_percent": 42, "limit_window_seconds": 18000, "reset_after_seconds": 600, "reset_at": 1792073479 },
                "secondary_window": { "used_percent": 7, "limit_window_seconds": 604800, "reset_after_seconds": 9000 }
            },
            "spend_control": { "reached": false, "individual_limit": { "remaining_percent": 75, "resets_at": 1793000000 } }
        });
        let s = codex_usage_snapshot(&body, 1_000_000).unwrap();
        assert_eq!(s.windows[0], Window { kind: "session".into(), label: "5-hour".into(), used_percent: 42.0, resets_at: Some(1792073479000) });
        assert_eq!((s.windows[1].kind.as_str(), s.windows[1].used_percent, s.windows[1].resets_at), ("week", 7.0, Some(1_000_000 + 9_000_000)));
        assert_eq!((s.windows[2].kind.as_str(), s.windows[2].used_percent), ("month-credit", 25.0));
        assert!(codex_usage_snapshot(&json!({ "rate_limit": null }), 0).is_none());
        assert_eq!(s.reset_credits, None);
        let with_resets = json!({ "rate_limit": body["rate_limit"], "rate_limit_reset_credits": { "available_count": 2 } });
        assert_eq!(codex_usage_snapshot(&with_resets, 0).unwrap().reset_credits, Some(2));
    }

    #[test]
    fn lists_available_codex_resets() {
        let body = json!({
            "credits": [
                { "id": "credit-1", "reset_type": "codex_rate_limits", "status": "available", "granted_at": "2026-06-17T00:00:00Z",
                  "expires_at": "2026-07-17T00:00:00Z", "title": "Full reset (Weekly + 5 hr)", "description": "Ready to redeem" },
                { "id": "credit-2", "status": "redeemed", "granted_at": "2026-06-18T00:00:00Z", "expires_at": null },
                { "id": "credit-3", "status": "available", "granted_at": "2026-06-18T00:00:00Z", "expires_at": null }
            ],
            "available_count": 2
        });
        let credits = codex_reset_credits(&body);
        assert_eq!(credits.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["credit-1", "credit-3"]);
        assert_eq!(credits[0].title.as_deref(), Some("Full reset (Weekly + 5 hr)"));
        assert!(credits[0].expires_at.is_some() && credits[1].expires_at.is_none());
    }

    #[test]
    fn retries_an_unsettled_redeem_with_the_same_id() {
        let first = redeem_request_id("test/retry");
        assert_eq!(redeem_request_id("test/retry"), first);
        settle_redeem("test/retry");
        assert_ne!(redeem_request_id("test/retry"), first);
    }

    #[test]
    fn skips_a_codex_credit_limit_of_zero() {
        let body = json!({
            "rate_limit": { "primary_window": { "used_percent": 10, "limit_window_seconds": 18000 } },
            "spend_control": { "reached": true, "individual_limit": { "limit": "0", "used": "0", "remaining_percent": 0 } }
        });
        let s = codex_usage_snapshot(&body, 0).unwrap();
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].kind, "session");
    }

    /// Asks the real endpoint with this machine's Codex sign-in: `cargo test codex_live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn codex_live_on_this_machine() {
        println!("{:#?}", codex_live(None));
    }

    #[test]
    fn reads_grok_limits() {
        let body = json!({ "status": "ok", "plan": "Premium", "period": "weekly", "usedPercent": 8.754062838569881, "resetsAt": "2027-01-07T22:48:07Z",
            "payAsYouGo": { "mode": "unlimited", "usedCents": 0 }, "partialFailure": null });
        let s = grok_snapshot(&body, 5).unwrap();
        assert_eq!((s.provider.as_str(), s.at), ("grok", 5));
        assert_eq!(s.windows, [Window { kind: "week".into(), label: "Weekly".into(), used_percent: 8.754062838569881, resets_at: parse_rfc3339("2027-01-07T22:48:07Z") }]);
        let monthly = grok_snapshot(&json!({ "status": "ok", "period": "monthly", "usedPercent": 100, "resetsAt": null }), 0).unwrap();
        assert_eq!((monthly.windows[0].kind.as_str(), monthly.windows[0].resets_at), ("month", None));
        // Nothing to show isn't "0% used".
        assert!(grok_snapshot(&json!({ "status": "ok", "period": "weekly", "usedPercent": null }), 0).is_err());
        for status in ["managedByTeam", "apiKey", "modelEndpoint", "selfMetered", "noBillingData", "new"] {
            assert!(grok_snapshot(&json!({ "status": status }), 0).is_err(), "{status}");
        }
    }

    #[test]
    fn groks_plan_is_for_its_own_models() {
        for m in ["grok/grok-4.7-fast", "cursor/composer-2.5", "grok/default", "grok-4.6"] {
            assert!(grok_plan_covers(m), "{m}");
        }
        for m in ["grok/claude-opus-5-5", "cursor/gpt-6.2-sol", "gemini-4-neon"] {
            assert!(!grok_plan_covers(m), "{m}");
        }
        assert!(on_grok_plan("grok") && !on_grok_plan("claude"));
    }

    /// The installed CLI's answer: `cargo test -p winfer-backend live_grok_limits -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_grok_limits() {
        let s = tauri::async_runtime::block_on(usage_grok()).unwrap().expect("installed");
        println!("{s:#?} cursor is grok: {}", on_grok_plan("cursor"));
        assert_eq!(s.windows.len(), 1);
    }

    #[test]
    fn reads_antigravity_limits() {
        // Modern `aicode.googleapis.com/v1alpha:fetchQuotaStatus` payload with both groups,
        // `refreshWindowLabel`, an exhausted bucket (omitted `remainingFraction`), and a disabled bucket.
        let status = json!({
            "quotaSummary": {
                "groups": [
                    {
                        "displayName": "Gemini Models",
                        "buckets": [
                            { "bucketId": "gemini-weekly", "refreshWindowLabel": "weekly", "resetTime": "2026-11-27T12:07:50Z", "remainingFraction": 0.67 },
                            { "bucketId": "gemini-5h", "refreshWindowLabel": "5h", "resetTime": "2026-11-20T22:07:50Z", "remainingFraction": 0.89 },
                            { "bucketId": "gemini-disabled", "refreshWindowLabel": "5h", "disabled": true, "remainingFraction": 0.5 },
                        ]
                    },
                    {
                        "displayName": "Claude and GPT models",
                        "buckets": [
                            { "bucketId": "3p-weekly", "refreshWindowLabel": "weekly", "resetTime": "2026-11-27T13:06:39Z", "remainingFraction": 0.93 },
                            { "bucketId": "3p-5h", "refreshWindowLabel": "5h", "resetTime": "2026-11-20T23:06:39Z" },
                        ]
                    }
                ]
            }
        });
        assert!(agy_gemini_used(&status));
        let ws = agy_summary_windows(&status);
        assert_eq!(ws.len(), 4);
        assert_eq!((ws[0].kind.as_str(), ws[0].label.as_str()), ("week-0", "Weekly (Gemini Models)"));
        assert!((ws[0].used_percent - 33.0).abs() < 1e-9);
        assert_eq!((ws[1].kind.as_str(), ws[1].label.as_str()), ("session-0", "5-hour (Gemini Models)"));
        assert!((ws[1].used_percent - 11.0).abs() < 1e-9);
        assert_eq!((ws[2].kind.as_str(), ws[2].label.as_str()), ("week-1", "Weekly (Claude and GPT models)"));
        assert!((ws[2].used_percent - 7.0).abs() < 1e-9);
        assert_eq!((ws[3].kind.as_str(), ws[3].used_percent), ("session-1", 100.0));
        assert_eq!(ws[0].resets_at, parse_rfc3339("2026-11-27T12:07:50Z"));

        // Legacy `retrieveUserQuotaSummary` + `retrieveUserQuota` format.
        let summary = json!({ "groups": [{ "displayName": "Claude and GPT models", "buckets": [
            { "window": "weekly", "resetTime": "2026-11-27T13:06:39Z", "remainingFraction": 0.75 },
            { "window": "5h", "resetTime": "2026-11-20T18:06:39Z", "remainingFraction": 0.5 },
        ]}]});
        assert!(agy_gemini_group(&summary).is_none());
        let ws = agy_summary_windows(&summary);
        assert_eq!(ws.iter().map(|w| (w.kind.as_str(), w.used_percent)).collect::<Vec<_>>(), [("week", 25.0), ("session", 50.0)]);
        assert_eq!(ws[1].resets_at, parse_rfc3339("2026-11-20T18:06:39Z"));
        let two = json!({ "groups": [summary["groups"][0].clone(), { "displayName": "Gemini", "buckets": [{ "window": "5h", "remainingFraction": 1 }] }] });
        assert_eq!(agy_summary_windows(&two)[2].kind, "session-1");
        let quota = json!({ "buckets": [
            { "modelId": "claude-opus-5-5-high", "remainingFraction": 0.1 },
            { "modelId": "gemini-3-flash", "remainingFraction": 0.9, "resetTime": "2026-11-20T22:07:50Z" },
            { "modelId": "gemini-2.5-pro", "remainingFraction": 0.6, "resetTime": "2026-11-20T22:07:50Z" },
            { "modelId": "tab_flash_lite_preview" },
        ]});
        assert!((agy_gemini_window(&quota).unwrap().used_percent - 40.0).abs() < 1e-9);
        let nested_quota = json!({ "buckets": [
            { "model": { "modelId": "gemini-3.8-flash" }, "remainingFraction": 0.8, "resetTime": "2026-11-20T22:07:50Z" },
        ]});
        assert!((agy_gemini_window(&nested_quota).unwrap().used_percent - 20.0).abs() < 1e-9);
        assert!(agy_gemini_window(&json!({ "buckets": [] })).is_none());
    }

    #[test]
    fn untouched_antigravity_gemini_buckets_never_mask_real_use() {
        let group = |name: &str, id: &str, weekly: f64, five: f64| {
            json!({ "displayName": name, "buckets": [
                { "bucketId": format!("{id}-weekly"), "window": "weekly", "resetTime": "2026-12-03T09:44:57Z", "remainingFraction": weekly },
                { "bucketId": format!("{id}-5h"), "window": "5h", "resetTime": "2026-11-29T19:12:27Z", "remainingFraction": five },
            ]})
        };
        let claude = group("Claude and GPT models", "3p", 0.5, 0.0);
        // AI Code answers with a Gemini group it doesn't meter.
        let aicode = json!({ "quotaSummary": { "groups": [group("Gemini Models", "gemini", 1.0, 1.0), claude.clone()] } });
        let daily = json!({ "groups": [group("Gemini Models", "gemini", 0.14, 0.0), claude.clone()] });
        let claude_only = json!({ "groups": [claude.clone()] });
        let per_model = json!({ "buckets": [{ "modelId": "gemini-4-neon-high", "remainingFraction": 0.14, "resetTime": "2026-12-03T09:44:57Z" }] });
        let used = |ws: Vec<Window>| ws.iter().map(|w| (w.kind.clone(), w.used_percent.round())).collect::<Vec<_>>();
        let expect = |list: &[(&str, f64)]| list.iter().map(|(k, u)| (k.to_string(), *u)).collect::<Vec<_>>();
        let real = expect(&[("week-0", 86.0), ("session-0", 100.0), ("week-1", 50.0), ("session-1", 100.0)]);

        assert_eq!(used(agy_windows(Some(&daily), Some(&aicode), Some(&per_model))), real);
        assert_eq!(used(agy_windows(Some(&daily), None, None)), real);
        // A summary without Gemini: the per-model use replaces AI Code's untouched group.
        assert_eq!(used(agy_windows(Some(&claude_only), Some(&aicode), Some(&per_model))), expect(&[("week", 50.0), ("session", 100.0), ("gemini", 86.0)]));
        // An account metered by AI Code, with an untouched or missing summary elsewhere.
        let untouched = json!({ "groups": [group("Gemini Models", "gemini", 1.0, 1.0), claude] });
        assert_eq!(used(agy_windows(Some(&untouched), Some(&daily), None)), real);
        assert_eq!(used(agy_windows(None, Some(&daily), None)), real);
        // Nothing used anywhere is a real 100% left.
        let fresh = json!({ "buckets": [{ "modelId": "gemini-4-neon-high", "remainingFraction": 1 }] });
        assert_eq!(used(agy_windows(Some(&claude_only), Some(&aicode), Some(&fresh)))[..2], expect(&[("week-0", 0.0), ("session-0", 0.0)]));
        assert!(agy_windows(None, None, None).is_empty());
    }

    #[test]
    fn reads_antigravity_keyring_secret() {
        use base64::Engine;
        let auth = json!({ "token": { "access_token": "tok", "expiry": "2026-11-20T19:25:40.818364+01:00" } });
        let secret = format!("go-keyring-base64:{}", base64::engine::general_purpose::STANDARD.encode(auth.to_string()));
        let decoded = agy_decode_secret(&secret).unwrap();
        let expiry = parse_rfc3339("2026-11-20T18:25:40.818Z").unwrap();
        assert_eq!(agy_token(&decoded, expiry - 1).as_deref(), Some("tok"));
        assert_eq!(agy_token(&decoded, expiry + 1), None);
    }

    /// Asks the real endpoint with this machine's Antigravity sign-in: `cargo test agy_live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn agy_live_on_this_machine() {
        println!("{:#?}", tauri::async_runtime::block_on(usage_agy(None)));
    }

    #[test]
    fn reads_opencode_context() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"create table kv (key text primary key, value text);
            create table session_v2 (id text, parent_id text, directory text, model text, time_updated integer);
            create table session_message (session_id text, type text, seq integer, time_updated integer, data text);
            insert into kv values ('models-dev:catalog', '{"updatedAt":1,"body":"{\"opencode\":{\"models\":{\"big\":{\"limit\":{\"context\":200000}}}}}"}');
            insert into session_v2 values ('s1', null, '/w/a', '{"id":"big","providerID":"opencode"}', 2);
            insert into session_v2 values ('s0', null, '/w/b', null, 3);
            insert into session_message values ('s1', 'assistant', 1, 10, '{"tokens":{"input":100,"output":0,"cache":{"read":0,"write":0}}}');
            insert into session_message values ('s1', 'assistant', 2, 20, '{"model":{"id":"big","providerID":"opencode"},"tokens":{"input":1000,"output":500,"reasoning":500,"cache":{"read":48000,"write":0}}}');"#,
        )
        .unwrap();
        assert_eq!(opencode_model_at(&conn, "/w/a").unwrap()["id"], "big");
        assert!(opencode_model_at(&conn, "/w/c").is_none());
        let c = opencode_context_at(&conn, "/w/a/").unwrap();
        assert_eq!((c.tokens, c.window, c.used_percent, c.at), (50000, 200000, 25.0, 20));
        assert!(opencode_context_at(&conn, "/w/c").is_none());
    }

    #[test]
    fn tells_plan_sign_ins_from_api_keys() {
        let auth = json!({ "openai": { "type": "oauth", "access": "a", "refresh": "r", "expires": 1 }, "anthropic": { "type": "api", "key": "k" } });
        assert!(opencode_signed_in(&auth, "openai"));
        assert!(!opencode_signed_in(&auth, "anthropic"));
        assert!(!opencode_signed_in(&auth, "opencode"));
    }

    fn opendb_context(dir: &str) -> Option<Context> {
        opencode_context_at(&opencode_db()?, dir)
    }

    /// Reads this machine's real Codex logs: `cargo test codex_logs -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn codex_logs_on_this_machine() {
        let root = codex_sessions().unwrap();
        let snapshot = newest_logs(&root, 4).iter().find_map(|log| codex_snapshot_in(&tail(log, 512 * 1024)?));
        println!("{snapshot:#?}");
        let log = codex_log_for(&root, None, "/Users/rickyperlick/Coding");
        let dir = "/Users/rickyperlick/Library/Application Support/dev.winfer.app/worktrees/cleadger-8999bec3/opencode-1";
        println!("opencode: {:#?}", opendb_context(dir));
        println!("{log:?} {:#?}", log.as_ref().and_then(|l| codex_context_in(&tail(l, 1024 * 1024)?)));
    }
}
