//! "Alles lokal" (docs/plans/jarvis-desktop.md 2.11): while locked, winfer's own code refuses
//! requests to anything but this machine and the model server configured under Settings →
//! winfer code → Local models (that host and port only, wherever it is: this network, Tailscale,
//! …). Nothing else on the network is allowed. Winfer Connect's traffic to paired machines is
//! its own end-to-end encrypted transport and doesn't pass through here.
//!
//! A request's host name is never looked up (that would already leave the machine). Only the
//! configured server's name is, to recognise a request made to its address.
//!
//! Environment: `WINFER_LOCAL_ONLY=1` locks a child process (a `winfer code` session);
//! `WINFER_LOCAL_CONDUCTOR=1` also narrows its tools to Home's local conductor.

use std::net::{IpAddr, ToSocketAddrs};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub const LOCAL_ENV: &str = "WINFER_LOCAL_ONLY";
pub const CONDUCTOR_ENV: &str = "WINFER_LOCAL_CONDUCTOR";
/// Tools winfer's MCP server offers (comma-separated, `*` ends a prefix); unset: all.
pub const TOOLS_ENV: &str = "WINFER_MCP_ONLY";

static LOCKED: AtomicBool = AtomicBool::new(false);
static REFUSED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CONDUCTOR_TOOLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
const KEPT_REFUSALS: usize = 50;

pub fn set_locked(on: bool) {
    LOCKED.store(on, Ordering::SeqCst);
}

pub fn locked() -> bool {
    LOCKED.load(Ordering::SeqCst) || std::env::var_os(LOCAL_ENV).is_some_and(|v| v == "1")
}

/// Whether this process is Home's local conductor.
pub fn conductor() -> bool {
    std::env::var_os(CONDUCTOR_ENV).is_some_and(|v| v == "1")
}

/// The tools the app lets Home's local conductor have (from its capability profile).
pub fn set_conductor_tools(tools: Vec<String>) {
    if let Ok(mut t) = CONDUCTOR_TOOLS.lock() {
        *t = tools;
    }
}

pub fn conductor_tools() -> String {
    CONDUCTOR_TOOLS.lock().map(|t| t.join(",")).unwrap_or_default()
}

/// Whether `name` is among `list` ([`TOOLS_ENV`]'s format).
pub fn listed(list: &str, name: &str) -> bool {
    list.split(',').any(|e| match e.strip_suffix('*') {
        Some(prefix) => !prefix.is_empty() && name.starts_with(prefix),
        None => e == name,
    })
}

/// The latest refused requests, oldest first.
pub fn refused() -> Vec<String> {
    REFUSED.lock().map(|r| r.clone()).unwrap_or_default()
}

/// `Ok` when `url` may be asked: not locked, this machine, or the configured model server.
/// `what` names the caller in the log and the message.
pub fn check(url: &str, what: &str) -> Result<(), String> {
    if !locked() || allowed(url) {
        return Ok(());
    }
    Err(refuse(what, host_of(url).as_deref().unwrap_or("an unreadable address")))
}

/// Whether `url` may be asked while locked.
pub fn allowed(url: &str) -> bool {
    let apis = crate::harness::config::Config::load().enabled_local_apis();
    allowed_apis(url, &apis, resolve)
}

fn allowed_apis(url: &str, apis: &[crate::harness::config::LocalLlm], resolve: impl Fn(&str) -> Vec<IpAddr>) -> bool {
    let configured: Vec<String> = apis
        .iter()
        .filter(|s| s.enabled && !crate::local_llm::is_cloud_provider(s))
        .map(crate::local_llm::base_url)
        .collect();
    allowed_with_many(url, &configured, resolve)
}

fn resolve(host: &str) -> Vec<IpAddr> {
    (host, 0).to_socket_addrs().map(|a| a.map(|a| a.ip()).collect()).unwrap_or_default()
}

/// [`allowed`] against the `configured` server's URL; `resolve` is only ever asked for that
/// server's host name.
#[cfg_attr(not(test), allow(dead_code))]
fn allowed_with(url: &str, configured: Option<&str>, resolve: impl Fn(&str) -> Vec<IpAddr>) -> bool {
    let list: Vec<String> = configured.into_iter().map(str::to_string).collect();
    allowed_with_many(url, &list, resolve)
}

fn allowed_with_many(url: &str, configured: &[String], resolve: impl Fn(&str) -> Vec<IpAddr>) -> bool {
    let Some(host) = host_of(url) else { return false };
    if is_this_machine(&host) {
        return true;
    }
    let url_port = port_of(url);
    for c in configured {
        let Some((server, port)) = host_of(c).zip(port_of(c)) else { continue };
        if url_port != Some(port) {
            continue;
        }
        if host == server {
            return true;
        }
        let Some(asked) = address(&host) else { continue };
        let matched = match address(&server) {
            Some(ip) => ip == asked,
            None => resolve(&server).into_iter().any(|ip| ip.to_canonical() == asked),
        };
        if matched {
            return true;
        }
    }
    false
}

/// A literal address, IPv4-mapped ones as IPv4.
fn address(host: &str) -> Option<IpAddr> {
    host.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// The port a URL goes to: its own, else its scheme's (none: http).
fn port_of(url: &str) -> Option<u16> {
    let (scheme, rest) = url.trim().split_once("://").unwrap_or(("http", url.trim()));
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let port = match host_port.strip_prefix('[') {
        Some(v6) => v6.split_once(']').and_then(|(_, after)| after.strip_prefix(':')),
        // More than one colon without brackets: a bare IPv6 address.
        None => host_port.split_once(':').map(|(_, p)| p).filter(|p| !p.contains(':')),
    };
    match port {
        Some(p) if !p.is_empty() => p.parse().ok(),
        _ => match scheme.to_ascii_lowercase().as_str() {
            "https" | "wss" => Some(443),
            "http" | "ws" => Some(80),
            _ => None,
        },
    }
}

/// For work that always leaves the machine (a cloud CLI, a download with several hosts).
pub fn check_cloud(what: &str) -> Result<(), String> {
    if !locked() {
        return Ok(());
    }
    Err(refuse(what, "the internet"))
}

fn refuse(what: &str, host: &str) -> String {
    let line = format!("{what} → {host}");
    if let Ok(mut r) = REFUSED.lock() {
        // A poller asks again and again: one line for a run of the same.
        if r.last() == Some(&line) {
            return format!("Refused while “Alles lokal” is on: {what} would reach {host}.");
        }
        eprintln!("[alles-lokal] refused: {line}");
        r.push(line);
        let over = r.len().saturating_sub(KEPT_REFUSALS);
        r.drain(..over);
    }
    format!("Refused while “Alles lokal” is on: {what} would reach {host}.")
}

/// The host of a URL (or of `host[:port][/path]`), lowercase, without brackets or trailing dot.
pub fn host_of(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    // A backslash ends the authority too, as browsers and the URL standard read it.
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = normalize(&strip_port(host_port));
    (!host.is_empty()).then_some(host)
}

fn strip_port(host_port: &str) -> String {
    let h = host_port.trim();
    if let Some(rest) = h.strip_prefix('[') {
        return rest.split(']').next().unwrap_or_default().to_string();
    }
    match h.split_once(':') {
        // More than one colon without brackets: a bare IPv6 address.
        Some((host, port)) if !port.contains(':') => host.to_string(),
        _ => h.to_string(),
    }
}

fn normalize(host: &str) -> String {
    host.trim().trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase()
}

/// Whether `host` (a name or literal address, no port) is this machine.
pub fn is_this_machine(host: &str) -> bool {
    let host = normalize(host);
    match address(&host) {
        Some(ip) => ip.is_loopback() || ip.is_unspecified(),
        None => host == "localhost" || host.len() > ".localhost".len() && host.ends_with(".localhost") && !host.contains(['%', ':', '/', '@', ' ']),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_machine_without_a_configured_server() {
        let none = |_: &str| -> Vec<IpAddr> { panic!("looked up a name") };
        for url in ["http://localhost:11434", "http://LocalHost./v1", "http://box.localhost:1", "http://127.8.9.1:80", "http://0.0.0.0:8000", "http://[::1]:9", "http://[::ffff:127.0.0.1]:9"] {
            assert!(allowed_with(url, None, none), "{url}");
        }
        for url in ["http://192.168.1.20:11434", "http://10.0.0.1", "http://studio.local:1234", "http://box.lan:1234", "http://100.101.1.2:8000", "http://[fd00::1]:80", "http://[fe80::1]:80", "https://api.openai.com", "http://localhost.evil.com", "http://2130706433", "http://"] {
            assert!(!allowed_with(url, None, none), "{url}");
        }
    }

    #[test]
    fn exactly_the_configured_host_and_port() {
        let dns = |h: &str| if h == "box.lan" { vec!["192.168.1.30".parse().unwrap()] } else { panic!("looked up {h}") };
        let lan = Some("http://box.lan:1234/v1");
        for url in ["http://box.lan:1234/v1/models", "https://BOX.lan.:1234", "http://192.168.1.30:1234/v1/responses", "http://[::ffff:192.168.1.30]:1234"] {
            assert!(allowed_with(url, lan, dns), "{url}");
        }
        for url in ["http://box.lan:1235", "http://box.lan", "http://192.168.1.30:80", "http://192.168.1.31:1234", "http://other.lan:1234", "http://box.lan@evil.com:1234"] {
            assert!(!allowed_with(url, lan, dns), "{url}");
        }
        let none = |_: &str| -> Vec<IpAddr> { Vec::new() };
        let ip = Some("http://192.168.1.20:11434/v1");
        assert!(allowed_with("http://192.168.1.20:11434/v1/models", ip, none));
        // Another host on the same network, the same host on another port.
        assert!(!allowed_with("http://192.168.1.21:11434", ip, none));
        assert!(!allowed_with("http://192.168.1.20:22", ip, none));
        // A name is never looked up, even if it'd point there.
        assert!(!allowed_with("http://nas.lan:11434", ip, |h| panic!("looked up {h}")));
        // Tailscale: only when configured.
        let tailscale = "http://100.101.1.2:8000/v1/models";
        assert!(allowed_with(tailscale, Some("http://100.101.1.2:8000/v1"), none));
        assert!(!allowed_with(tailscale, ip, none));
        assert!(!allowed_with(tailscale, None, none));
        // The scheme's own port when none is given.
        assert!(allowed_with("https://box.lan:443/v1", Some("https://box.lan/v1"), none));
        assert!(!allowed_with("http://box.lan/v1", Some("https://box.lan/v1"), none));
    }

    #[test]
    fn reads_the_host_of_a_url() {
        let cases = [
            ("http://127.0.0.1:11434/v1/models", "127.0.0.1"),
            ("https://user:pw@api.openai.com/v1", "api.openai.com"),
            ("http://localhost@evil.com/", "evil.com"),
            ("http://evil.com/@localhost", "evil.com"),
            ("http://evil.com\\@localhost/", "evil.com"),
            ("wss://[fd00::2]:9000/x", "fd00::2"),
            ("studio.local:1234", "studio.local"),
            ("fe80::1", "fe80::1"),
        ];
        for (url, host) in cases {
            assert_eq!(host_of(url).as_deref(), Some(host), "{url}");
        }
        assert_eq!(host_of("http://"), None);
    }

    /// One test for everything that touches the global lock.
    #[test]
    fn refuses_and_logs_only_while_locked() {
        assert!(check("https://api.fish.audio/v1/tts", "speech").is_ok());
        set_locked(true);
        assert!(check("http://127.0.0.1:11434/v1", "model").is_ok());
        assert!(check("https://api.fish.audio/v1/tts", "speech").is_err());
        assert!(check_cloud("a cloud model").is_err());
        assert!(check("http://192.168.1.21:80/x", "an image").is_err());
        assert!(refused().iter().any(|l| l == "speech → api.fish.audio"));
        set_locked(false);
    }

    #[test]
    fn tool_lists_take_names_and_prefixes() {
        let list = "speak,memory_*,*";
        assert!(listed(list, "speak"));
        assert!(listed(list, "memory_search"));
        assert!(!listed(list, "speaker"));
        assert!(!listed(list, "bg"));
    }

    #[test]
    fn allows_multiple_enabled_local_endpoints_and_rejects_cloud_endpoints() {
        use crate::harness::config::LocalLlm;
        let none = |_: &str| -> Vec<IpAddr> { Vec::new() };
        let apis = vec![
            LocalLlm { id: "ollama".into(), enabled: true, host: "192.168.1.20".into(), port: 11434, path: "/v1".into(), ..Default::default() },
            LocalLlm { id: "studio".into(), enabled: true, host: "100.101.1.2".into(), port: 8000, path: "/v1".into(), ..Default::default() },
            LocalLlm { id: "disabled".into(), enabled: false, host: "192.168.1.99".into(), port: 8000, path: "/v1".into(), ..Default::default() },
            LocalLlm { id: "openrouter".into(), enabled: true, host: "https://openrouter.ai/api/v1".into(), port: 0, path: "".into(), ..Default::default() },
        ];
        assert!(allowed_apis("http://192.168.1.20:11434/v1/models", &apis, none));
        assert!(allowed_apis("http://100.101.1.2:8000/v1/chat/completions", &apis, none));
        assert!(!allowed_apis("http://192.168.1.99:8000/v1/models", &apis, none));
        assert!(!allowed_apis("https://openrouter.ai/api/v1/chat/completions", &apis, none));
    }
}
