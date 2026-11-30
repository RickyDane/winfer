//! "Alles lokal" (docs/plans/jarvis-desktop.md 2.11): while locked, winfer's own code refuses
//! requests to hosts that aren't this machine, the local network or a paired machine.
//!
//! Hosts are judged by their name or literal address, without asking DNS (a lookup would already
//! leave the machine): `localhost`, `*.localhost`, `*.local` (mDNS), `*.home.arpa`, loopback,
//! private and link-local addresses. Everything else is refused unless [`allow_peers`] named it.
//!
//! Environment: `WINFER_LOCAL_ONLY=1` locks a child process (a `winfer code` session);
//! `WINFER_LOCAL_CONDUCTOR=1` also narrows its tools to Home's local conductor.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub const LOCAL_ENV: &str = "WINFER_LOCAL_ONLY";
pub const CONDUCTOR_ENV: &str = "WINFER_LOCAL_CONDUCTOR";
/// Paired machines' hosts (comma-separated), for a locked child process.
pub const PEERS_ENV: &str = "WINFER_LOCAL_PEERS";
/// Tools winfer's MCP server offers (comma-separated, `*` ends a prefix); unset: all.
pub const TOOLS_ENV: &str = "WINFER_MCP_ONLY";

static LOCKED: AtomicBool = AtomicBool::new(false);
static PEERS: Mutex<Vec<String>> = Mutex::new(Vec::new());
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

/// Addresses of paired machines (hosts or `host:port`), allowed while locked.
pub fn allow_peers(hosts: Vec<String>) {
    if let Ok(mut p) = PEERS.lock() {
        *p = hosts.iter().map(|h| normalize(&strip_port(h))).filter(|h| !h.is_empty()).collect();
    }
}

pub fn peers() -> String {
    PEERS.lock().map(|p| p.join(",")).unwrap_or_default()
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

/// `Ok` when `url` may be asked: not locked, or its host is local or paired. `what` names the
/// caller in the log and the message.
pub fn check(url: &str, what: &str) -> Result<(), String> {
    if !locked() {
        return Ok(());
    }
    if allowed(url) {
        return Ok(());
    }
    Err(refuse(what, host_of(url).as_deref().unwrap_or("an unreadable address")))
}

/// Whether `url`'s host is this machine, the local network or a paired machine.
pub fn allowed(url: &str) -> bool {
    let Some(host) = host_of(url) else { return false };
    is_local_host(&host)
        || PEERS.lock().is_ok_and(|p| p.contains(&host))
        || std::env::var(PEERS_ENV).is_ok_and(|p| p.split(',').any(|h| h == host))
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

/// Whether `host` (a name or literal address, no port) stays on this machine or its network.
pub fn is_local_host(host: &str) -> bool {
    let host = normalize(host);
    // A link-local IPv6 address may name its interface: fe80::1%en0.
    let address = host.split('%').next().unwrap_or_default();
    if let Ok(ip) = address.parse::<IpAddr>() {
        return is_local_ip(ip);
    }
    if host.contains(['%', ':', '/', '@']) || host.contains(char::is_whitespace) {
        return false;
    }
    host == "localhost" || [".localhost", ".local", ".home.arpa"].iter().any(|s| host.len() > s.len() && host.ends_with(s))
}

fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_local_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_local_v4(v4),
            None => is_local_v6(v6),
        },
    }
}

fn is_local_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
}

fn is_local_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    // ::1, ::, unique local fc00::/7, link-local fe80::/10.
    ip.is_loopback() || ip.is_unspecified() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_hosts() {
        let local = [
            "localhost", "LocalHost.", "box.localhost", "studio.local", "nas.home.arpa", "127.0.0.1", "127.8.9.1", "0.0.0.0",
            "10.1.2.3", "172.16.0.1", "172.31.255.254", "192.168.1.20", "169.254.10.1", "::1", "[::1]", "fd12:3456::1", "fc00::1",
            "fe80::1", "fe80::1%en0", "::ffff:192.168.0.1",
        ];
        let remote = [
            "", "api.openai.com", "api.fish.audio", "example.com", "local", ".local", "local.example.com", "localhost.evil.com",
            "box", "box.lan", "8.8.8.8", "172.32.0.1", "11.0.0.1", "192.169.0.1", "100.64.0.1", "2001:4860:4860::8888",
            "::ffff:8.8.8.8", "fec0::1", "2130706433", "evil.com%.local", "a b.local",
        ];
        for h in local {
            assert!(is_local_host(h), "{h}");
        }
        for h in remote {
            assert!(!is_local_host(h), "{h}");
        }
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
        assert!(check("https://peer.example.net/x", "mirror").is_err());
        allow_peers(vec!["Peer.example.net:4455".into()]);
        assert!(check("https://peer.example.net/x", "mirror").is_ok());
        assert!(refused().iter().any(|l| l == "speech → api.fish.audio"));
        allow_peers(Vec::new());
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
}
