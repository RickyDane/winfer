//! WinferOS (https://github.com/RickyDane/WinferOS), the small system for machines that only run
//! agents: puts it in a VM on this Mac or on a server over SSH, and pairs that machine with this
//! winfer. WinferOS's own installer does the work and says what it's doing; `/os install`, the
//! palette and the `install_winfer_os` tool all come here.

use crate::version::Channel;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};
use winfer_backend::env::{login_env, no_window};
use winfer_connect::manager::PairStatus;

const INSTALLER: &str = "https://github.com/RickyDane/WinferOS/releases/latest/download/install.sh";
/// The Nebula channel's: the newest WinferOS, with the winferd that goes with a Nebula build of winfer.
const NEBULA_INSTALLER: &str = "https://github.com/RickyDane/WinferOS/releases/download/nebula/install.sh";
/// A path to use instead of these, for working on WinferOS itself.
const INSTALLER_ENV: &str = "WINFER_OS_INSTALLER";
/// Lima, the disk image and two agents over a slow line.
const INSTALL_WAIT: Duration = Duration::from_secs(45 * 60);
const PAIR_WAIT: Duration = Duration::from_secs(2 * 60);

pub const USAGE: &str = "`/os install [name]` makes a WinferOS machine for agents in a VM on this Mac and pairs it with winfer; `/os install user@server [name]` turns a Debian 13 server into one over SSH. Running it again updates the machine.";

/// Where a channel's newest installer is.
pub(crate) fn installer(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => INSTALLER,
        Channel::Nebula => NEBULA_INSTALLER,
    }
}

/// The channel this winfer's machines get. A development build is ahead of the release, and so must be the
/// winferd it talks to.
pub fn own_channel() -> Channel {
    if cfg!(debug_assertions) { Channel::Nebula } else { Channel::of_version(env!("CARGO_PKG_VERSION")) }
}

/// A version's disk image as Vultr takes it.
pub(crate) fn image(version: &str) -> String {
    format!("https://github.com/RickyDane/WinferOS/releases/download/v{version}/winfer-os-amd64.raw")
}

/// What to install: a VM on this Mac, or on `host`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Machine {
    pub name: Option<String>,
    pub host: Option<String>,
    /// "claude,codex", "none"; unset: both.
    pub agents: Option<String>,
    pub cpus: Option<u64>,
    pub memory_gb: Option<u64>,
}

impl Machine {
    /// `/os install`'s argument: a name, or a server's address and maybe a name for it.
    pub fn parse(arg: &str) -> Result<Self, String> {
        let arg = arg.trim();
        let (first, name) = arg.split_once(char::is_whitespace).map_or((arg, None), |(a, b)| (a, Some(b.trim().to_string())));
        let machine = if first.contains(['@', '.', ':']) {
            Self { host: Some(first.into()), name, ..Self::default() }
        } else {
            Self { name: Some(arg.to_string()).filter(|n| !n.is_empty()), ..Self::default() }
        };
        machine.checked()
    }

    /// The tool's arguments.
    pub fn from_args(a: &Value) -> Result<Self, String> {
        let text = |k: &str| a[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let number = |k: &str| match &a[k] {
            Value::Null => Ok(None),
            v => v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|n| *n > 0).map(Some).ok_or(format!("{k} takes a whole number.")),
        };
        Self { name: text("name"), host: text("host"), agents: text("agents"), cpus: number("cpus")?, memory_gb: number("memory_gb")? }.checked()
    }

    pub(crate) fn checked(self) -> Result<Self, String> {
        let word = |s: &str, more: &str| s.starts_with(|c: char| c.is_ascii_alphanumeric()) && s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
        if let Some(n) = &self.name
            && (n.len() > 40 || !word(n, "-"))
        {
            return Err(format!("“{n}” can't be a machine's name: letters, digits and dashes."));
        }
        if let Some(h) = &self.host
            && !word(h, "-_.@:")
        {
            return Err(format!("“{h}” isn't a server's address."));
        }
        if let Some(a) = &self.agents
            && !(a == "none" || a.split(',').all(|x| matches!(x.trim(), "claude" | "codex")))
        {
            return Err("agents takes claude, codex, both separated by a comma, or none.".into());
        }
        // It's a shell script that needs ssh and tar beside it.
        if cfg!(windows) {
            return Err("winfer can't install WinferOS from Windows. On a Debian 13 server, run its installer there: https://github.com/RickyDane/WinferOS".into());
        }
        if self.host.is_none() && !cfg!(target_os = "macos") {
            return Err("The VM is for Macs. Here, name a Debian 13 server winfer reaches over SSH.".into());
        }
        Ok(self)
    }

    /// The same machine by the name it got: the installer picks one for a VM that was given none.
    fn installed_as(&self, name: &str) -> Self {
        Self { name: Some(name.into()), ..self.clone() }
    }

    /// Which machine the installer is to work on.
    fn place(&self) -> Vec<String> {
        let mut out: Vec<String> = match &self.host {
            Some(h) => vec!["--host".into(), h.clone()],
            None => vec!["--vm".into()],
        };
        if let Some(n) = &self.name {
            out.extend(["--name".into(), n.clone()]);
        }
        out
    }

    fn install_args(&self) -> Vec<String> {
        let mut out = vec!["--yes".into(), "--json".into()];
        out.extend(self.place());
        for (flag, value) in [("--agents", self.agents.as_ref().map(|a| a.replace(' ', ""))), ("--cpus", self.cpus.map(|n| n.to_string())), ("--memory", self.memory_gb.map(|n| n.to_string()))] {
            if let Some(v) = value {
                out.extend([flag.into(), v]);
            }
        }
        out
    }

    pub fn label(&self) -> &str {
        self.name.as_deref().or(self.host.as_deref()).unwrap_or("winfer-os")
    }
}

/// A machine that's ready.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub name: String,
    pub ssh: String,
    pub seconds: u64,
    /// Whether winfer sees it now, or why not.
    pub paired: Result<(), String>,
    /// Agents nobody is signed in to there.
    pub signed_out: Vec<String>,
}

impl Installed {
    /// The installer's last word, and the names of who that machine is paired with.
    fn parse(v: &Value) -> Result<(Self, Vec<String>), String> {
        let status = &v["status"];
        let name = status["name"].as_str().filter(|n| !n.is_empty()).ok_or("The installer didn't say how it went.")?;
        let agents = status["agents"].as_object().cloned().unwrap_or_default();
        let signed_out = agents.iter().filter(|(_, s)| *s != "signed in").map(|(a, _)| a.clone()).collect();
        let peers = status["paired"].as_array().map(|p| p.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        Ok((Self { name: name.into(), ssh: v["ssh"].as_str().unwrap_or_default().into(), seconds: v["seconds"].as_u64().unwrap_or(0), paired: Ok(()), signed_out }, peers))
    }

    /// For the chat and the agent that asked.
    pub fn summary(&self) -> String {
        let mut out = format!("WinferOS is ready on {} ({} s).", self.name, self.seconds);
        match &self.paired {
            Ok(()) => out.push_str(" It's paired with this winfer: start agents there like here."),
            Err(e) => out.push_str(&format!(" It isn't paired yet: {e}")),
        }
        if self.paired.is_ok() && !self.signed_out.is_empty() {
            out.push_str(&format!(" Not signed in there yet: {}. Settings → Accounts sends your sign-ins to it.", self.signed_out.join(", ")));
        }
        if !self.ssh.is_empty() {
            out.push_str(&format!(" Shell: `{}`", self.ssh));
        }
        out
    }
}

static RUNNING: AtomicBool = AtomicBool::new(false);

struct Running;

impl Running {
    fn start() -> Result<Self, String> {
        if RUNNING.swap(true, Ordering::AcqRel) { Err("WinferOS is being installed already.".into()) } else { Ok(Self) }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

pub fn running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

/// Installs WinferOS (or updates it) and pairs the machine. Blocks for as long as that takes: some
/// 20 seconds, and the download the first time. `step` hears what's being done.
pub fn install(machine: &Machine, step: &mut dyn FnMut(&str)) -> Result<Installed, String> {
    let _running = Running::start()?;
    install_with(machine, None, None, step)
}

/// The same for a server that only `ssh`, a program in this folder, knows how to reach (cloud's).
/// Any number of them at once. `channel`: where WinferOS comes from, unless it's this winfer's.
pub fn install_with(machine: &Machine, ssh: Option<&Path>, channel: Option<Channel>, step: &mut dyn FnMut(&str)) -> Result<Installed, String> {
    step("Getting the installer");
    let channel = channel.unwrap_or_else(own_channel);
    let mut script = Script::get(channel)?;
    script.ssh = ssh.map(Path::to_path_buf);
    let mut args = machine.install_args();
    args.extend(fitting_winferd(channel, env!("CARGO_PKG_VERSION")));
    let out = script.run(&args, None, INSTALL_WAIT, step)?;
    let (mut done, peers) = Installed::parse(&out)?;
    done.paired = pair(&script, &machine.installed_as(&done.name), &peers, step);
    Ok(done)
}

/// A stable WinferOS brings the stable winferd, which may not know yet what a Nebula build of winfer asks
/// of it: then it gets the winferd of that build.
fn fitting_winferd(channel: Channel, own: &str) -> Vec<String> {
    if channel == Channel::Stable && Channel::of_version(own) == Channel::Nebula { vec!["--winferd-version".into(), format!("v{own}")] } else { Vec::new() }
}

/// Pairs the machine with this winfer, unless it is already; that turns on Winfer Connect. Comes last: a
/// link is good for 10 minutes, and making one ends a pairing the user has under way.
fn pair(script: &Script, machine: &Machine, peers: &[String], step: &mut dyn FnMut(&str)) -> Result<(), String> {
    const LATER: &str = "Settings → WinferConnect makes a link for it.";
    // Winfer Connect has one link at a time: machines set up side by side pair one after the other.
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let connect = crate::connect::get().ok_or("Winfer Connect isn't running.")?;
    let _one = ONE.lock();
    // It may be paired already, in a list the keychain didn't give away.
    connect.read_again().map_err(|e| unread(&e))?;
    let status = connect.status();
    if status.peers.iter().any(|p| Some(&p.name) == machine.name.as_ref()) && peers.contains(&status.name) {
        return Ok(());
    }
    if matches!(status.pairing, Some(PairStatus::Waiting { .. } | PairStatus::Code { .. })) {
        return Err(format!("another pairing is under way. {LATER}"));
    }
    step("Pairing it with winfer");
    // The link goes straight to our own machine and its key proves the other side: no code to compare.
    // So it's for nobody else, and goes through stdin: other accounts can read command lines.
    let link = connect.pair_create_link_with(true);
    let mut args = vec!["--json".to_string(), "--pair-only".into(), "-".into()];
    args.extend(machine.place());
    let out = script.run(&args, Some(&link), PAIR_WAIT, &mut |_| {});
    // Its answer can get lost after the pairing itself worked: what counts is whether it's here.
    let known = || connect.status().peers.iter().any(|p| Some(&p.name) == machine.name.as_ref());
    // The machine may be done a moment before we are, and the next link would end this pairing.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while out.is_ok() && !known() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    if out.is_err() && !status.peers.iter().any(|p| Some(&p.name) == machine.name.as_ref()) && known() {
        connect.pair_dismiss();
        return Ok(());
    }
    match connect.status().pairing {
        // Unused: it failed, or the machine knew this winfer already. Not if the user made another meanwhile.
        Some(PairStatus::Waiting { link: Some(l), .. }) if l == link => connect.pair_cancel(),
        _ => connect.pair_dismiss(),
    }
    match out {
        Err(e) => Err(format!("{e} {LATER}")),
        // An older winferd says yes when it has this winfer in its list, though it isn't in ours.
        Ok(_) if !known() => Err(format!("It still has an old pairing with this winfer. Run `winferd unpair '{}'` there first.", status.name)),
        Ok(_) => Ok(()),
    }
}

/// For the user, when the list of paired machines couldn't be read.
pub fn unread(why: &str) -> String {
    format!("winfer couldn't read its paired machines from the keychain ({}). They're still there: allow it when you're asked.", why.trim_end_matches('.'))
}

/// The installer, on disk while it's needed.
struct Script {
    path: PathBuf,
    temporary: bool,
    /// A folder whose programs come before all others.
    ssh: Option<PathBuf>,
}

impl Drop for Script {
    fn drop(&mut self) {
        if self.temporary {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Script {
    fn get(channel: Channel) -> Result<Self, String> {
        if let Some(path) = std::env::var_os(INSTALLER_ENV).filter(|p| !p.is_empty()) {
            return Ok(Self { path: path.into(), temporary: false, ssh: None });
        }
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().into();
        let get = |url: &str| agent.get(url).call().and_then(|mut r| r.body_mut().read_to_string());
        let text = match channel {
            // Until the channel has a build, the release will do.
            Channel::Nebula => get(NEBULA_INSTALLER).or_else(|e| if matches!(e, ureq::Error::StatusCode(404)) { get(INSTALLER) } else { Err(e) }),
            Channel::Stable => get(INSTALLER),
        };
        Self::written(&text.map_err(|e| format!("Couldn't download WinferOS's installer: {e}"))?)
    }

    fn written(text: &str) -> Result<Self, String> {
        // A sign-in or error page instead of the file.
        if !text.starts_with("#!") {
            return Err("What came for WinferOS's installer isn't a script.".into());
        }
        let path = std::env::temp_dir().join(format!("winfer-os-{:016x}.sh", rand::random::<u64>()));
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        open.open(&path).and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| format!("Couldn't save WinferOS's installer: {e}"))?;
        Ok(Self { path, temporary: true, ssh: None })
    }

    /// Runs it, with `input` as its stdin; the JSON it ends with, or its error.
    fn run(&self, args: &[String], input: Option<&str>, timeout: Duration, step: &mut dyn FnMut(&str)) -> Result<Value, String> {
        enum Line {
            Out(String),
            Said(String),
        }
        fn read(pipe: impl Read + Send + 'static, send: impl Fn(String) -> bool + Send + 'static) {
            std::thread::spawn(move || {
                let mut pipe = BufReader::new(pipe);
                let mut line = Vec::new();
                while pipe.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    if !send(String::from_utf8_lossy(&line).trim_end().to_string()) {
                        break;
                    }
                    line.clear();
                }
            });
        }

        // By its full path: looking a program up can crash a process with threads on macOS.
        let mut cmd = Command::new("/bin/sh");
        no_window(&mut cmd);
        cmd.arg(&self.path).args(args).envs(login_env()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(dir) = &self.ssh {
            let path = login_env().get("PATH").cloned().or_else(|| std::env::var("PATH").ok()).unwrap_or_default();
            cmd.env("PATH", format!("{}:{path}", dir.display()));
        }
        cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        // Its own group, so that running out of time ends what it started, too.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start WinferOS's installer: {e}"))?;
        if let (Some(mut to), Some(text)) = (child.stdin.take(), input) {
            // If it ended without reading, what it said counts.
            let _ = writeln!(to, "{text}");
        }
        let (tx, lines) = channel();
        let said = tx.clone();
        if let Some(p) = child.stdout.take() {
            read(p, move |l| tx.send(Line::Out(l)).is_ok());
        }
        if let Some(p) = child.stderr.take() {
            read(p, move |l| said.send(Line::Said(l)).is_ok());
        }

        let deadline = Instant::now() + timeout;
        let mut result = None;
        let mut last = Vec::new();
        let mut over = false;
        loop {
            match lines.recv_timeout(Duration::from_millis(300)) {
                Ok(Line::Out(l)) => result = serde_json::from_str::<Value>(&l).ok().or(result),
                Ok(Line::Said(l)) => {
                    if let Some(s) = l.strip_prefix("==> ") {
                        step(s);
                    } else if !l.trim().is_empty() {
                        last.push(l);
                        if last.len() > 5 {
                            last.remove(0);
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
                // It's over when it's over, even if the VM it started still holds the pipes.
                Err(RecvTimeoutError::Timeout) if over => break,
                Err(RecvTimeoutError::Timeout) => over = matches!(child.try_wait(), Ok(Some(_))),
            }
            if Instant::now() >= deadline {
                #[cfg(unix)]
                // SAFETY: signals the group made above, whose leader hasn't been waited for or just ended.
                unsafe {
                    libc::killpg(child.id() as i32, libc::SIGTERM);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("WinferOS's installer wasn't done after {} minutes.", timeout.as_secs() / 60));
            }
        }
        let ended = child.wait().map_err(|e| e.to_string())?;
        match result {
            Some(v) if v["ok"] == true && ended.success() => Ok(v),
            Some(v) if v["error"].is_string() => {
                let error = v["error"].as_str().unwrap_or_default();
                // It ends with what failed ("the setup failed"); why, e.g. a lost connection, came before.
                match last.iter().rev().map(|l| l.trim().trim_start_matches("error: ")).find(|l| !l.contains(error) && !error.contains(l)) {
                    Some(why) if error.contains("failed") => Err(format!("{} It said: {why}", sentence(error))),
                    _ => Err(sentence(error)),
                }
            }
            _ if last.is_empty() => Err(format!("WinferOS's installer failed ({ended}).")),
            _ => Err(sentence(&last.join(" · "))),
        }
    }
}

/// "can't log in" → "Can't log in."
fn sentence(s: &str) -> String {
    let s = s.trim().trim_start_matches("error: ");
    let mut c = s.chars();
    let start = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{start}{}{}", c.as_str(), if s.ends_with(['.', '!', '?']) { "" } else { "." })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(script: &str, timeout: Duration) -> (Result<Value, String>, Vec<String>) {
        let script = Script::written(&format!("#!/bin/sh\n{script}")).unwrap();
        let mut steps = Vec::new();
        let out = script.run(&["--name".into(), "a b".into()], Some("a link"), timeout, &mut |s| steps.push(s.to_string()));
        (out, steps)
    }

    #[test]
    fn a_failure_keeps_its_cause() {
        let failed = |said: &str| run(&format!("echo '==> Packages' >&2; echo '{said}' >&2; echo 'error: the setup failed' >&2; echo '{{\"ok\":false,\"error\":\"the setup failed\"}}'; exit 1"), Duration::from_secs(20)).0.unwrap_err();
        assert_eq!(failed("ssh: connect to host 1.2.3.4 port 22: Operation timed out"), "The setup failed. It said: ssh: connect to host 1.2.3.4 port 22: Operation timed out");
        assert_eq!(failed(""), "The setup failed.");
    }

    #[test]
    fn names_and_addresses_are_told_apart() {
        let host = |h: &str| Machine { host: Some(h.into()), ..Machine::default() };
        assert_eq!(Machine::parse("root@10.0.0.5"), Ok(host("root@10.0.0.5")));
        assert_eq!(Machine::parse("box.example.com"), Ok(host("box.example.com")));
        for bad in ["-oProxyCommand=x@y", "a b@c", "a b", "root@box a b", "root@box --yes", "box;rm", "--remove", "$(id).com"] {
            assert!(Machine::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(host("root@box").install_args(), ["--yes", "--json", "--host", "root@box"]);
        assert_eq!(Machine::parse("root@box  build").unwrap().install_args(), ["--yes", "--json", "--host", "root@box", "--name", "build"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_vm_takes_a_name_and_a_size() {
        assert_eq!(Machine::parse(" ").unwrap().install_args(), ["--yes", "--json", "--vm"]);
        assert_eq!(Machine::parse("box-2").unwrap().label(), "box-2");
        assert_eq!(Machine::parse("").unwrap().installed_as("winfer-os-2").place(), ["--vm", "--name", "winfer-os-2"]);
        let m = Machine::from_args(&json!({"name": "box", "agents": "claude, codex", "cpus": 4, "memory_gb": "8"})).unwrap();
        assert_eq!(m.install_args(), ["--yes", "--json", "--vm", "--name", "box", "--agents", "claude,codex", "--cpus", "4", "--memory", "8"]);
        assert!(Machine::from_args(&json!({"cpus": "many"})).is_err() && Machine::from_args(&json!({"agents": "vim"})).is_err());
    }

    #[test]
    fn the_installer_reports_steps_and_ends_with_json() {
        let (out, steps) = run(r#"echo "==> Making the VM" >&2; echo noise >&2; echo "{\"ok\":true,\"arg\":\"$2\"}""#, Duration::from_secs(20));
        assert_eq!((out, steps), (Ok(json!({"ok": true, "arg": "a b"})), vec!["Making the VM".to_string()]));
    }

    #[test]
    fn a_link_reaches_it_through_stdin() {
        assert_eq!(run(r#"read -r x; echo "{\"ok\":true,\"in\":\"$x\"}""#, Duration::from_secs(20)).0, Ok(json!({"ok": true, "in": "a link"})));
    }

    #[test]
    fn its_error_is_passed_on() {
        assert_eq!(run(r#"echo '{"ok":false,"error":"the VM needs macOS 13 or newer"}'; exit 1"#, Duration::from_secs(20)).0, Err("The VM needs macOS 13 or newer.".into()));
        assert_eq!(run("echo 'error: no curl' >&2; exit 1", Duration::from_secs(20)).0, Err("No curl.".into()));
        assert!(run("exit 3", Duration::from_secs(20)).0.unwrap_err().contains("failed"));
    }

    #[test]
    fn what_it_leaves_running_holds_nothing_up_and_time_runs_out() {
        let started = Instant::now();
        assert_eq!(run(r#"sleep 30 & echo '{"ok":true}'"#, Duration::from_secs(20)).0, Ok(json!({"ok": true})));
        assert!(run("sleep 30", Duration::from_millis(400)).0.unwrap_err().contains("wasn't done"));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_page_is_not_a_script() {
        assert!(Script::written("<!doctype html>").is_err());
    }

    #[test]
    fn the_result_says_what_is_left_to_do() {
        let v = json!({"ok": true, "ssh": "ssh agent@10.0.0.5", "seconds": 21, "status": {"name": "box", "paired": ["Mac"], "agents": {"claude": "signed in", "codex": "not signed in"}}});
        let (done, peers) = Installed::parse(&v).unwrap();
        assert_eq!((done.name.as_str(), peers), ("box", vec!["Mac".to_string()]));
        assert_eq!(done.signed_out, ["codex"]);
        assert!(done.summary().contains("codex") && done.summary().contains("ssh agent@10.0.0.5"));
        assert!(Installed::parse(&json!({"ok": true})).is_err());
    }
}
