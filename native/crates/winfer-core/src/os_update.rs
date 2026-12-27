//! Updating WinferOS on the machine this runs on (a winferd there). To paired winfers it's one more
//! thing `updates.get` lists beside the agent CLIs and `provider.update` updates (remote_updates.rs),
//! so also those from before this can do it.

use crate::remote_updates::Agent;
use crate::version::{Channel, compare_versions};
use crate::winfer_os;
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Its id among the agents.
pub const ID: &str = "winfer-os";
const CONF: &str = "/etc/winfer-os.conf";
/// The program behind `winfer-os update`, which 2.1 brings.
const UPDATER: &str = "/usr/local/lib/winfer-os/upgrade";
/// Less than winfer waits for an answer (machine_updates.rs).
const WAIT: Duration = Duration::from_secs(14 * 60);

/// What `winfer-os update` does, for machines that don't have it yet and whose agents can become root:
/// the installer, in a unit of its own, so that it finishes whatever happens to winferd. winferd itself
/// stays as it is (a version to install is only for machines without one): it's updated on its own, as
/// its restart ends the agents at work.
const BEFORE: &str = r#"set -e
dir="$(mktemp -d)"
curl -fsSL --retry 3 --max-time 60 "$1" -o "$dir/install.sh"
exec sudo -n systemd-run --quiet --collect --wait --pipe --unit=winfer-os-upgrade --setenv=HOME=/root sh "$dir/install.sh" --here --yes --json --winferd-version "$2""#;

/// This machine's WinferOS, if it runs one. Blocking: asks for the channel's newest.
pub fn here(channel: Option<Channel>) -> Option<Agent> {
    if !cfg!(target_os = "linux") || !Path::new(CONF).exists() {
        return None;
    }
    let current = version(&std::fs::read_to_string("/etc/os-release").ok()?)?;
    let latest = newest(channel.unwrap_or_else(own_channel)).ok();
    Some(agent(current, latest, can_update()))
}

fn agent(current: String, latest: Option<String>, updatable: bool) -> Agent {
    let outdated = latest.as_deref().is_some_and(|l| compare_versions(l, &current).is_gt());
    // An older one is no news: back on the stable channel, a Nebula build stays until a release is newer.
    let latest = latest.filter(|_| outdated).or_else(|| Some(current.clone()));
    Agent { id: ID.into(), name: "WinferOS".into(), current: Some(current), latest, outdated, updatable }
}

/// Puts the channel's newest WinferOS on this machine; what it runs then. Blocking, about a minute.
pub fn update(channel: Option<Channel>) -> Result<Agent, String> {
    let channel = channel.unwrap_or_else(own_channel);
    let mut cmd = if Path::new(UPDATER).exists() {
        let mut c = Command::new("sudo");
        // Word for word what /etc/sudoers.d/winfer-os allows.
        c.args(["-n", "/usr/local/bin/winfer-os", "update", "--channel", channel.id(), "--json"]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", BEFORE, "sh", winfer_os::installer(channel), concat!("v", env!("CARGO_PKG_VERSION"))]);
        c
    };
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("Couldn't start the update: {e}"))?;
    let read = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = pipe.read_to_end(&mut text);
            String::from_utf8_lossy(&text).into_owned()
        })
    };
    let (out, said) = (read(Box::new(child.stdout.take().unwrap())), read(Box::new(child.stderr.take().unwrap())));
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < WAIT => std::thread::sleep(Duration::from_millis(200)),
            // It goes on in its unit.
            _ => return Err("It takes longer than expected and goes on by itself. Check again in a few minutes.".into()),
        }
    }
    result(&out.join().unwrap_or_default(), &said.join().unwrap_or_default())?;
    here(Some(channel)).ok_or("This machine no longer says what it runs.".into())
}

/// The same for somebody to run on a machine whose agents can't become root (2.0's, unless allowed),
/// where winferd `winferd` runs.
pub fn by_hand(channel: Channel, winferd: &str) -> String {
    format!("curl -fsSL {} | sudo sh -s -- --here --yes --winferd-version v{winferd}", winfer_os::installer(channel))
}

/// The updater's last line of JSON, or what else it said.
fn result(out: &str, said: &str) -> Result<(), String> {
    let answer = out.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok().filter(Value::is_object));
    match answer {
        Some(v) if v["ok"] == true => Ok(()),
        Some(v) => Err(v["error"].as_str().unwrap_or("The update failed.").to_string()),
        None => Err(said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("The update ended without a word.").trim().to_string()),
    }
}

/// Whether the user winferd runs as may do it.
fn can_update() -> bool {
    Path::new(UPDATER).exists() || Command::new("sudo").args(["-n", "true"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn own_channel() -> Channel {
    let conf = std::fs::read_to_string(CONF).unwrap_or_default();
    if conf.lines().any(|l| l == "CHANNEL=nebula") { Channel::Nebula } else { Channel::Stable }
}

/// "2.1-3", from os-release.
fn version(release: &str) -> Option<String> {
    let value = |key: &str| release.lines().find_map(|l| l.strip_prefix(key)).map(|v| v.trim_matches('"').to_string());
    (value("IMAGE_ID=")? == "winfer-os").then(|| value("IMAGE_VERSION=")).flatten().filter(|v| !v.is_empty())
}

/// The version of a channel's newest build: its installer carries it.
pub(crate) fn newest(channel: Channel) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
    let script = agent.get(winfer_os::installer(channel)).call().and_then(|mut r| r.body_mut().read_to_string()).map_err(|e| e.to_string())?;
    installers_version(&script).ok_or("That's not WinferOS's installer.".into())
}

fn installers_version(script: &str) -> Option<String> {
    let v = script.lines().find_map(|l| l.strip_prefix("RELEASE=\"${WINFER_OS_VERSION:-v")?.strip_suffix("}\""))?;
    (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b".-".contains(&b))).then(|| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_where_they_are_written() {
        assert_eq!(version("ID=debian\nIMAGE_ID=winfer-os\nIMAGE_VERSION=2.1-3\n").as_deref(), Some("2.1-3"));
        assert_eq!(version("ID=debian\nIMAGE_VERSION=7\n"), None);
        assert_eq!(installers_version("#!/bin/sh\nRELEASE=\"${WINFER_OS_VERSION:-v2.1-3}\"\n").as_deref(), Some("2.1-3"));
        for not in ["RELEASE=\"${WINFER_OS_VERSION:-}\"", "RELEASE=\"${WINFER_OS_VERSION:-v}\"", "<html>", "RELEASE=\"${WINFER_OS_VERSION:-v$(x)}\""] {
            assert_eq!(installers_version(not), None, "{not}");
        }
    }

    #[test]
    fn only_a_newer_one_is_news() {
        let outdated = |now: &str, new: Option<&str>| agent(now.into(), new.map(str::to_string), true).outdated;
        assert!(outdated("2.0", Some("2.1-3")) && outdated("2.1-3", Some("2.1-10")) && outdated("2.1-10", Some("2.1")));
        // Back on stable, and nothing newer there yet; offline.
        assert!(!outdated("2.1-3", Some("2.0")) && !outdated("2.1", Some("2.1")) && !outdated("2.1", None));
        assert_eq!(agent("2.1-3".into(), Some("2.0".into()), true).latest.as_deref(), Some("2.1-3"));
    }

    #[test]
    fn the_command_to_run_by_hand_leaves_winferd_as_it_is() {
        let cmd = by_hand(Channel::Stable, "0.1.113");
        assert_eq!(cmd, "curl -fsSL https://github.com/RickyDane/WinferOS/releases/latest/download/install.sh | sudo sh -s -- --here --yes --winferd-version v0.1.113");
    }

    #[test]
    fn the_updaters_answer_counts_else_its_last_words() {
        assert_eq!(result("==> x\n{\"ok\":true,\"updated\":false}\n", ""), Ok(()));
        assert_eq!(result("{\"ok\":false,\"error\":\"checksum mismatch\"}\n", "noise"), Err("checksum mismatch".into()));
        assert_eq!(result("", "sudo: a password is required\n\n"), Err("sudo: a password is required".into()));
        assert!(result("", "").is_err());
    }
}
