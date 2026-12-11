//! Finding, installing and launching the browser that backs the embedded panel.
//!
//! Order: `WINFER_CHROME` → managed Chrome for Testing headless shell (app data) → an installed
//! Chrome/Edge/Chromium/Brave run with `--headless=new`. If none exists the UI offers to download
//! the headless shell (~100 MB) from Google's Chrome for Testing feed.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Executable {
    pub path: PathBuf,
    /// "env", "managed", "system", or "embedded" (the app's own, `embedded`).
    pub source: &'static str,
}

impl Executable {
    fn is_headless_shell(&self) -> bool {
        self.source == "managed"
    }
}

const PLATFORM: &str = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "mac-arm64"
} else if cfg!(target_os = "macos") {
    "mac-x64"
} else if cfg!(target_os = "windows") {
    "win64"
} else {
    "linux64"
};

const SHELL_BIN: &str = if cfg!(windows) {
    "chrome-headless-shell.exe"
} else {
    "chrome-headless-shell"
};

fn managed_exe(dir: &Path) -> PathBuf {
    dir.join(format!("chrome-headless-shell-{PLATFORM}"))
        .join(SHELL_BIN)
}

fn system_candidates() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ]
        .map(PathBuf::from)
        .to_vec()
    } else if cfg!(windows) {
        let mut out = Vec::new();
        for var in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(base) = std::env::var(var) {
                out.push(Path::new(&base).join(r"Google\Chrome\Application\chrome.exe"));
                out.push(Path::new(&base).join(r"Microsoft\Edge\Application\msedge.exe"));
            }
        }
        out
    } else {
        // Linux (servers: Debian's `chromium` package, which the winferd image ships).
        [
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/microsoft-edge",
            "/usr/bin/brave-browser",
            "/snap/bin/chromium",
        ]
        .map(PathBuf::from)
        .to_vec()
    }
}

pub fn find(managed_dir: &Path) -> Option<Executable> {
    if let Some(path) = std::env::var_os("WINFER_CHROME")
        .map(PathBuf::from)
        .filter(|p| p.exists())
    {
        return Some(Executable {
            path,
            source: "env",
        });
    }
    let managed = managed_exe(managed_dir);
    if managed.exists() {
        return Some(Executable {
            path: managed,
            source: "managed",
        });
    }
    system_candidates()
        .into_iter()
        .find(|p| p.exists())
        .map(|path| Executable {
            path,
            source: "system",
        })
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let out = crate::env::no_window(cmd).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Downloads the Chrome for Testing headless shell into `managed_dir`. Uses curl and tar,
/// which ship with macOS and Windows 10+.
pub fn install(managed_dir: &Path) -> Result<Executable, String> {
    const FEED: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
    crate::net_lock::check(FEED, "the Chrome download")?;
    let feed: serde_json::Value =
        serde_json::from_str(&run(Command::new("curl").args(["-fsSL", FEED]))?)
            .map_err(|e| format!("bad Chrome for Testing feed: {e}"))?;
    let url = feed["channels"]["Stable"]["downloads"]["chrome-headless-shell"]
        .as_array()
        .and_then(|list| list.iter().find(|d| d["platform"] == PLATFORM))
        .and_then(|d| d["url"].as_str())
        .ok_or_else(|| format!("no headless shell download for {PLATFORM}"))?
        .to_string();

    std::fs::create_dir_all(managed_dir).map_err(|e| e.to_string())?;
    let zip = managed_dir.join("download.zip");
    run(Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&zip)
        .arg(&url))?;
    // Not `tar -xf`: GNU tar (Linux) doesn't read zip files. Keeps the files' Unix modes.
    let extracted = std::fs::File::open(&zip)
        .map_err(|e| e.to_string())
        .and_then(|f| zip::ZipArchive::new(f).map_err(|e| format!("bad browser download: {e}")))
        .and_then(|mut a| a.extract(managed_dir).map_err(|e| format!("couldn't unpack the browser: {e}")));
    let _ = std::fs::remove_file(&zip);
    extracted?;

    let exe = managed_exe(managed_dir);
    if !exe.exists() {
        return Err(format!(
            "download finished but {} is missing",
            exe.display()
        ));
    }
    Ok(Executable {
        path: exe,
        source: "managed",
    })
}

/// Unprivileged user namespaces are off (Ubuntu 23.10+ restricts them with AppArmor unless a
/// profile allows the program): the downloaded Chromium has no such profile, and without them its
/// sandbox can't start ("No usable sandbox!"). Installed browsers bring their own (a profile or
/// a setuid sandbox).
#[cfg(target_os = "linux")]
fn userns_restricted() -> bool {
    let on = |path: &str| std::fs::read_to_string(path).ok().map(|v| v.trim() == "1");
    on("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") == Some(true) || on("/proc/sys/kernel/unprivileged_userns_clone") == Some(false)
}

pub struct Launched {
    pub child: Child,
    pub port: u16,
}

/// A free port on 127.0.0.1 for the browser's DevTools endpoint.
fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| format!("no free port for the browser: {e}"))
}

/// Holds the DevTools port of the browser last started on a profile (Chrome only writes its own
/// `DevToolsActivePort` when it picks the port).
const PORT_FILE: &str = "winfer-devtools-port";

/// Chrome's exit code when another browser holds the profile (`RESULT_CODE_PROFILE_IN_USE`).
pub const PROFILE_IN_USE: i32 = 21;

/// Only explicitly trusted, exact hostnames may receive the user's ambient domain credentials.
/// No wildcard, URL, port or command-line fragments are accepted.
fn sso_hosts(value: &str) -> Result<String, String> {
    let mut hosts = Vec::new();
    for host in value.split(',').map(str::trim).filter(|host| !host.is_empty()) {
        if host.len() > 253 || !host.split('.').all(|label| {
            !label.is_empty() && label.len() <= 63
                && !label.starts_with('-') && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) {
            return Err("WINFER_BROWSER_SSO_HOSTS must contain comma-separated exact hostnames, not URLs or wildcards".into());
        }
        hosts.push(host.to_ascii_lowercase());
    }
    Ok(hosts.join(","))
}

/// The ones the user trusts (`WINFER_BROWSER_SSO_HOSTS`).
pub(super) fn trusted_hosts() -> Result<String, String> {
    sso_hosts(&std::env::var("WINFER_BROWSER_SSO_HOSTS").unwrap_or_default())
}

/// Whether headless Chromium launches with GPU/hardware acceleration enabled (default: true).
/// Turning it off passes `--disable-gpu` on the next browser launch.
static HARDWARE_ACCELERATION: AtomicBool = AtomicBool::new(true);

pub fn hardware_acceleration() -> bool {
    HARDWARE_ACCELERATION.load(Ordering::Relaxed)
}

pub fn set_hardware_acceleration(enabled: bool) {
    HARDWARE_ACCELERATION.store(enabled, Ordering::Relaxed);
}

fn launch_args(exe: &Executable, profile_dir: &Path, port: u16, trusted_hosts: &str, gpu: bool) -> Vec<String> {
    let mut args = vec![
        format!("--remote-debugging-port={port}"),
        "--remote-debugging-address=127.0.0.1".into(),
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-features=Translate,MediaRouter,CalculateNativeWinOcclusion".into(),
        "--disable-smooth-scrolling".into(),
        "--disable-background-timer-throttling".into(),
        "--disable-renderer-backgrounding".into(),
        "--disable-ipc-flooding-protection".into(),
        "--mute-audio".into(),
    ];
    if !gpu {
        args.push("--disable-gpu".into());
    }
    if !trusted_hosts.is_empty() {
        // Enables Negotiate/NTLM with the current OS login for these hosts only. No Kerberos
        // delegation and no password storage; the OS must already have usable credentials.
        args.push(format!("--auth-server-allowlist={trusted_hosts}"));
    }
    if !exe.is_headless_shell() {
        args.push("--headless=new".into());
    }
    // Servers and containers: Chromium's sandbox refuses to run as root, and Docker's /dev/shm
    // is too small for it.
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::geteuid() } == 0 || (exe.source == "managed" && userns_restricted()) {
            args.push("--no-sandbox".into());
        }
        args.push("--disable-dev-shm-usage".into());
    }
    args.push("about:blank".into());
    args
}

/// Starts the browser with its DevTools endpoint on a port chosen up front. Returns as soon as
/// the process runs: callers (terminal spawns on the UI thread) must never wait for the
/// browser. Use `ws_url` to get the endpoint once it's up.
pub fn launch(exe: &Executable, profile_dir: &Path) -> Result<Launched, String> {
    let port = free_port()?;
    let child = spawn(exe, profile_dir, port)?;
    Ok(Launched { child, port })
}

/// Starts the browser on `port`, first freeing the profile from any browser still on it. Also
/// used to retry on the same port, so the CDP URL agents already got stays valid.
pub fn spawn(exe: &Executable, profile_dir: &Path, port: u16) -> Result<Child, String> {
    let trusted_hosts = trusted_hosts()?;
    std::fs::create_dir_all(profile_dir).map_err(|e| e.to_string())?;
    // The startup sweep would end this browser as an orphan if it ran after the launch.
    wait_startup_reclaim();
    reclaim(profile_dir);
    let mut cmd = Command::new(&exe.path);
    cmd.args(launch_args(exe, profile_dir, port, &trusted_hosts, hardware_acceleration()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Own process group, so `terminate` can take the helpers down with the browser.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    crate::env::no_window(&mut cmd);
    #[cfg(windows)]
    let child = job::spawn(&mut cmd);
    #[cfg(not(windows))]
    let child = cmd.spawn().map_err(|e| e.to_string());
    let child = child.map_err(|e| format!("couldn't start {}: {e}", exe.path.display()))?;
    let _ = std::fs::write(profile_dir.join(PORT_FILE), port.to_string());
    #[cfg(unix)]
    {
        holders::record_group(profile_dir, child.id(), &exe.path);
        watchdog::guard(child.id());
    }
    Ok(child)
}

/// Asks the browser on `port` to quit (so it flushes cookies and the profile), then force-kills
/// it and its helpers. Blocks for a few seconds at most.
pub fn terminate(child: &mut Child, port: u16) {
    if child.try_wait().ok().flatten().is_none() {
        #[cfg(unix)]
        let _ = port;
        #[cfg(unix)]
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        #[cfg(windows)]
        close_over_cdp(port);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while child.try_wait().ok().flatten().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    // Helpers that outlived the browser.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    job::kill_tree(child.id());
    // Ended normally: its watchdog goes without touching anything.
    #[cfg(unix)]
    watchdog::release(child.id());
}

/// Frees a profile for a new browser: ends whatever browser still runs on it (an earlier run's
/// orphan, or one still shutting down), which would otherwise take the launch over and make
/// the new browser exit with `PROFILE_IN_USE`, and clears the lock it left behind.
fn reclaim(profile_dir: &Path) {
    close_running(profile_dir);
    #[cfg(unix)]
    if holders::end(|dir| dir == profile_dir, &[profile_dir.to_path_buf()]).is_empty() {
        holders::clear_lock(profile_dir);
    }
    #[cfg(windows)]
    job::end_holders(profile_dir);
}

/// Ends browsers left on any profile in `profiles_dir` by a run that didn't exit cleanly and
/// clears their locks. Waits until they're gone, so launches right after don't race them.
pub fn reclaim_all(profiles_dir: &Path) {
    let profiles: Vec<PathBuf> = std::fs::read_dir(profiles_dir).map(|e| e.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    // One process listing for all profiles: one per profile took ~50 ms each.
    #[cfg(unix)]
    let busy = holders::end(|dir| dir.parent() == Some(profiles_dir), &profiles);
    for profile in &profiles {
        #[cfg(unix)]
        if !busy.contains(profile) {
            holders::clear_lock(profile);
        }
        #[cfg(windows)]
        job::end_holders(profile);
    }
}

/// Whether the startup sweep (`reclaim_all_in_background`) hasn't started, runs, or is done.
static STARTUP_RECLAIM: Mutex<Option<bool>> = Mutex::new(None);
static STARTUP_RECLAIMED: Condvar = Condvar::new();

/// `reclaim_all` off the calling thread, so the app's window doesn't wait for it; browser
/// launches do (see `spawn`).
pub fn reclaim_all_in_background(profiles_dir: PathBuf) {
    *STARTUP_RECLAIM.lock().unwrap() = Some(false);
    std::thread::spawn(move || {
        reclaim_all(&profiles_dir);
        *STARTUP_RECLAIM.lock().unwrap() = Some(true);
        STARTUP_RECLAIMED.notify_all();
    });
}

fn wait_startup_reclaim() {
    let state = STARTUP_RECLAIM.lock().unwrap();
    // Bounded: ending a hung browser takes 5 s at most.
    let _ = STARTUP_RECLAIMED.wait_timeout_while(state, Duration::from_secs(15), |s| *s == Some(false));
}

/// Browser processes found by their `--user-data-dir`, so ones from earlier runs (which winfer
/// no longer holds a handle to) are found too. Their helpers (GPU, network, renderers) don't all
/// carry the flag, so a browser is ended with its process group and descendants; and a group
/// whose browser is already gone is found through the record its launch left in the profile.
#[cfg(unix)]
mod holders {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    const FLAG: &str = "--user-data-dir=";
    /// The launched browser's process group and the path its processes run from.
    const GROUP_FILE: &str = "winfer-browser-group";

    /// The profile a command line runs on. The path may contain spaces; the next `--` flag
    /// (or our trailing `about:blank`) ends it.
    fn profile_of(command: &str) -> Option<&Path> {
        let rest = &command[command.find(FLAG)? + FLAG.len()..];
        let value = rest.find(" --").map_or(rest, |i| &rest[..i]);
        Some(Path::new(value.strip_suffix(" about:blank").unwrap_or(value)))
    }

    #[derive(Debug, Clone, PartialEq)]
    pub(super) struct Proc {
        pub pid: i32,
        pub ppid: i32,
        pub pgid: i32,
        pub zombie: bool,
        pub command: String,
    }

    /// `ps` output (`pid ppid pgid stat command`) as processes.
    pub(super) fn parse_table(out: &str) -> Vec<Proc> {
        out.lines()
            .filter_map(|line| {
                let mut rest = line.trim_start();
                let mut next = || {
                    let (field, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                    rest = tail.trim_start();
                    field
                };
                let (pid, ppid, pgid, stat) = (next().parse().ok()?, next().parse().ok()?, next().parse().ok()?, next());
                Some(Proc { pid, ppid, pgid, zombie: stat.starts_with('Z'), command: rest.to_string() })
            })
            .collect()
    }

    fn table() -> Vec<Proc> {
        let Ok(out) = Command::new("ps").args(["-axww", "-o", "pid=,ppid=,pgid=,stat=,command="]).output() else {
            return Vec::new();
        };
        parse_table(&String::from_utf8_lossy(&out.stdout))
    }

    /// Where a browser's processes run from: its `.app` bundle on macOS (helpers live inside
    /// it), else the executable itself (Linux helpers re-run the same binary).
    pub(super) fn install_root(exe: &Path) -> PathBuf {
        exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).unwrap_or(exe).to_path_buf()
    }

    /// Notes the launched browser's process group in its profile, so a later run can end
    /// helpers it left behind even once the browser itself (the one carrying the flag) is gone.
    pub fn record_group(profile_dir: &Path, pgid: u32, exe: &Path) {
        let _ = std::fs::write(profile_dir.join(GROUP_FILE), format!("{pgid}\n{}", install_root(exe).display()));
    }

    fn recorded(profile_dir: &Path) -> Option<(i32, PathBuf)> {
        let text = std::fs::read_to_string(profile_dir.join(GROUP_FILE)).ok()?;
        let (pgid, root) = text.split_once('\n')?;
        Some((pgid.trim().parse().ok()?, PathBuf::from(root.trim_end())))
    }

    /// What to end: the browsers on profiles `on` accepts (with their profiles), the process
    /// groups they lead (`spawn` starts each in its own), their descendants, and recorded groups
    /// that still have a process running from the browser's install. Never `me` (pid, group).
    pub(super) fn targets(procs: &[Proc], on: &impl Fn(&Path) -> bool, records: &[(i32, PathBuf)], me: (i32, i32)) -> (Vec<(i32, PathBuf)>, Vec<i32>, Vec<(i32, i32)>) {
        let live = || procs.iter().filter(|p| !p.zombie && p.pid != me.0 && p.pgid != me.1);
        let holders: Vec<(i32, PathBuf)> = live().filter_map(|p| Some((p.pid, profile_of(&p.command).filter(|d| on(d))?.to_path_buf()))).collect();
        let mut groups: Vec<i32> = live().filter(|p| p.pgid == p.pid && holders.iter().any(|(h, _)| *h == p.pid)).map(|p| p.pgid).collect();
        for (pgid, root) in records {
            let root = root.to_string_lossy();
            if *pgid > 1 && !groups.contains(pgid) && live().any(|p| p.pgid == *pgid && p.command.starts_with(&*root)) {
                groups.push(*pgid);
            }
        }
        // Holders and group members, then everything they started.
        let mut tracked: Vec<(i32, i32)> = Vec::new();
        let mut seen = HashSet::new();
        for p in live().filter(|p| groups.contains(&p.pgid) || holders.iter().any(|(h, _)| *h == p.pid)) {
            if seen.insert(p.pid) {
                tracked.push((p.pid, p.pgid));
            }
        }
        let mut i = 0;
        while i < tracked.len() {
            let parent = tracked[i].0;
            for p in live().filter(|p| p.ppid == parent) {
                if seen.insert(p.pid) {
                    tracked.push((p.pid, p.pgid));
                }
            }
            i += 1;
        }
        (holders, groups, tracked)
    }

    /// Which of `tracked` (pid, group) still run (a zombie has ended; a pid now in another
    /// group was reused).
    fn alive(tracked: &[(i32, i32)]) -> Vec<(i32, i32)> {
        let now = table();
        tracked.iter().copied().filter(|&(pid, pgid)| now.iter().any(|p| p.pid == pid && p.pgid == pgid && !p.zombie)).collect()
    }

    fn signal(groups: &[i32], tracked: &[(i32, i32)], signal: i32) {
        for &g in groups {
            unsafe { libc::kill(-g, signal) };
        }
        for &(pid, _) in tracked {
            unsafe { libc::kill(pid, signal) };
        }
    }

    fn signal_until_gone(groups: &[i32], tracked: &[(i32, i32)], sig: i32, wait: Duration) -> bool {
        signal(groups, tracked, sig);
        let deadline = Instant::now() + wait;
        loop {
            if alive(tracked).is_empty() {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Ends the browsers on profiles `on` accepts, with all their helpers, and helpers whose
    /// browser is gone from launches recorded in `profiles`: SIGTERM, then SIGKILL for the ones
    /// that hang. Returns at once when none run. Returns the profiles a browser still runs on:
    /// none, unless one survived SIGKILL.
    pub fn end(on: impl Fn(&Path) -> bool, profiles: &[PathBuf]) -> HashSet<PathBuf> {
        let records: Vec<(i32, PathBuf)> = profiles.iter().filter_map(|p| recorded(p)).collect();
        let me = (std::process::id() as i32, unsafe { libc::getpgrp() });
        let (holders, groups, tracked) = targets(&table(), &on, &records, me);
        if !tracked.is_empty()
            && !signal_until_gone(&groups, &tracked, libc::SIGTERM, Duration::from_secs(3))
            && !signal_until_gone(&groups, &tracked, libc::SIGKILL, Duration::from_secs(2))
        {
            let left = alive(&tracked);
            return holders.into_iter().filter(|(pid, _)| left.iter().any(|(p, _)| p == pid)).map(|(_, dir)| dir).collect();
        }
        for p in profiles {
            let _ = std::fs::remove_file(p.join(GROUP_FILE));
        }
        HashSet::new()
    }

    /// Removes a profile's singleton lock; only for a profile no browser runs on (see `end`).
    /// Chrome treats a lock naming a live process as in use, and after a crash that pid may
    /// belong to anything by now.
    pub fn clear_lock(profile_dir: &Path) {
        for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(profile_dir.join(name));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_profile_from_a_command_line() {
            let cmd = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --remote-debugging-port=1 --user-data-dir=/Users/a/Library/Application Support/x/browser-profiles/ws-1 --no-first-run about:blank";
            assert_eq!(
                profile_of(cmd),
                Some(Path::new("/Users/a/Library/Application Support/x/browser-profiles/ws-1"))
            );
            assert_eq!(
                profile_of("chrome --user-data-dir=/p/ws-1 about:blank"),
                Some(Path::new("/p/ws-1"))
            );
            assert_eq!(profile_of("chrome --user-data-dir=/p/ws-12"), Some(Path::new("/p/ws-12")));
            assert_eq!(profile_of("chrome --type=renderer"), None);
        }

        #[test]
        fn parses_the_process_table() {
            let out = "    1     0     1 Ss   /sbin/launchd\n  420   1  420 S+   /Applications/Google Chrome.app/Contents/MacOS/Google Chrome --user-data-dir=/p/shared about:blank\n  421  420  420 Z    (Google Chrome He)\nbogus line\n";
            let t = parse_table(out);
            assert_eq!(t.len(), 3);
            assert_eq!((t[1].pid, t[1].ppid, t[1].pgid, t[1].zombie), (420, 1, 420, false));
            assert!(t[1].command.starts_with("/Applications/Google Chrome.app/"));
            assert!(t[2].zombie);
        }

        #[test]
        fn install_roots() {
            assert_eq!(install_root(Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")), Path::new("/Applications/Google Chrome.app"));
            assert_eq!(install_root(Path::new("/d/browser/chrome-headless-shell-mac-arm64/chrome-headless-shell")), Path::new("/d/browser/chrome-headless-shell-mac-arm64/chrome-headless-shell"));
        }

        fn p(pid: i32, ppid: i32, pgid: i32, command: &str) -> Proc {
            Proc { pid, ppid, pgid, zombie: false, command: command.into() }
        }

        #[test]
        fn targets_take_helpers_without_the_flag_but_nothing_else() {
            let exe = "/opt/shell/chrome-headless-shell";
            let procs = vec![
                p(1, 0, 1, "/sbin/launchd"),
                // winfer itself and a browser that somehow shares its group: never touched.
                p(50, 1, 50, "winfer"),
                p(51, 50, 50, &format!("{exe} --user-data-dir=/p/shared about:blank")),
                // The shared browser leads its own group; its GPU helper has no flag, the
                // crashpad handler was reparented but kept the group, a renderer forked a child.
                p(100, 1, 100, &format!("{exe} --user-data-dir=/p/shared about:blank")),
                p(101, 100, 100, &format!("{exe} --type=gpu-process")),
                p(102, 1, 100, &format!("{exe} --type=crashpad-handler")),
                p(103, 100, 100, &format!("{exe} --type=renderer --user-data-dir=/p/shared")),
                p(104, 103, 777, "/bin/sh -c something-it-started"),
                // A browser on another profile, and an unrelated group.
                p(200, 1, 200, &format!("{exe} --user-data-dir=/p/other about:blank")),
                p(300, 1, 300, "/usr/bin/vim notes"),
                // Helpers of a browser that's gone (recorded group 400), and a recorded group whose
                // pid was reused by something else (500).
                p(401, 1, 400, &format!("{exe} --type=utility")),
                p(501, 1, 500, "/usr/bin/python3 server.py"),
                Proc { zombie: true, ..p(600, 100, 100, &format!("{exe} --type=renderer")) },
            ];
            let records = vec![(400, PathBuf::from(exe)), (500, PathBuf::from(exe)), (100, PathBuf::from(exe))];
            let (holders, groups, tracked) = targets(&procs, &|d: &Path| d == Path::new("/p/shared"), &records, (50, 50));
            let holder_pids: Vec<i32> = holders.iter().map(|(pid, _)| *pid).collect();
            assert_eq!(holder_pids, [100, 103]);
            assert_eq!(groups, [100, 400]);
            let mut pids: Vec<i32> = tracked.iter().map(|(pid, _)| *pid).collect();
            pids.sort();
            assert_eq!(pids, [100, 101, 102, 103, 104, 401]);
            // Nothing on the profile and no record: nothing to do.
            let (h, g, t) = targets(&procs, &|d: &Path| d == Path::new("/p/none"), &[], (50, 50));
            assert!(h.is_empty() && g.is_empty() && t.is_empty());
        }

        fn wait_gone(pid: i32) -> bool {
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until {
                if table().iter().all(|p| p.pid != pid || p.zombie) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        }

        /// A stand-in browser (`sh` with the profile flag) leading its own group, with a helper
        /// that lacks the flag: both go.
        #[test]
        fn ending_a_browser_takes_its_helpers() {
            use std::os::unix::process::CommandExt;
            let dir = std::env::temp_dir().join(format!("winfer-holders-{:x}", rand::random::<u32>()));
            let profile = dir.join("profile");
            std::fs::create_dir_all(&profile).unwrap();
            let mut browser = Command::new("/bin/sh")
                .args(["-c", "sleep 300 & echo $!; wait", "fake-browser", &format!("{FLAG}{}", profile.display()), "about:blank"])
                .stdout(std::process::Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap();
            let mut line = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(browser.stdout.take().unwrap()), &mut line).unwrap();
            let helper: i32 = line.trim().parse().unwrap();
            let still = end(|d| d == profile, std::slice::from_ref(&profile));
            assert!(still.is_empty());
            assert!(browser.try_wait().unwrap().is_some() || wait_gone(browser.id() as i32));
            assert!(wait_gone(helper), "the helper without the flag survived");
            let _ = browser.wait();
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// The browser is gone, its flagless helper is not: the launch's record finds it.
        #[test]
        fn a_recorded_group_without_its_browser_is_ended() {
            use std::os::unix::process::CommandExt;
            let dir = std::env::temp_dir().join(format!("winfer-holders-{:x}", rand::random::<u32>()));
            let profile = dir.join("profile");
            std::fs::create_dir_all(&profile).unwrap();
            // `sleep` stands in for the browser binary: the group's helper runs from it.
            let sleep = Path::new("/bin/sleep");
            let mut group = Command::new(sleep).arg("300").process_group(0).spawn().unwrap();
            record_group(&profile, group.id(), sleep);
            assert!(profile.join(GROUP_FILE).exists());
            let still = end(|d| d == profile, std::slice::from_ref(&profile));
            assert!(still.is_empty());
            assert!(group.try_wait().unwrap().is_some() || wait_gone(group.id() as i32));
            assert!(!profile.join(GROUP_FILE).exists(), "the record goes with the group");
            let _ = group.wait();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// Unix: ends a browser whose winfer died without stopping it (crash, SIGKILL, a dev server or
/// `winferd` being stopped). The browser runs in its own process group, so `terminate` can end
/// its helpers and a Ctrl-C meant for winfer doesn't hit it, which also means nothing ends it
/// with winfer: it's reparented to init and runs on. macOS has no parent-death signal, and
/// Linux's `PR_SET_PDEATHSIG` fires when the spawning *thread* ends (here a short-lived worker),
/// so neither is used.
///
/// Instead each browser gets a watchdog: `/bin/sh` blocked reading a pipe whose only write end
/// winfer holds (close-on-exec, so no other child inherits it). However winfer ends, the kernel
/// closes that end: the read sees EOF and the watchdog ends the browser's group (SIGTERM so it
/// can flush its profile, SIGKILL after 2 s). A normal stop writes a line first and the
/// watchdog exits at once, touching nothing, and is reaped. It ignores job-control signals and
/// sits in its own group, so the Ctrl-C or hangup that stops winfer can't end it first. Costs
/// one idle `sh` (~1 MB) per browser and no polling.
#[cfg(unix)]
mod watchdog {
    use std::collections::HashMap;
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// `$1`: the browser's process group.
    const SCRIPT: &str = r#"trap '' HUP INT QUIT TERM PIPE
if read -r line; then exit 0; fi
kill -s TERM -- "-$1" 2>/dev/null || exit 0
i=0
while [ "$i" -lt 20 ] && kill -s 0 -- "-$1" 2>/dev/null; do sleep 0.1; i=$((i + 1)); done
kill -s KILL -- "-$1" 2>/dev/null
exit 0"#;

    pub(super) struct Watchdog {
        pub(super) child: Child,
        /// The write end: a line means "stopped normally", EOF without one "winfer is gone".
        pub(super) pipe: Option<ChildStdin>,
    }

    impl Watchdog {
        pub(super) fn spawn(group: u32) -> std::io::Result<Self> {
            let mut child = Command::new("/bin/sh")
                .args(["-c", SCRIPT, "winfer-browser-watchdog", &group.to_string()])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()?;
            let pipe = child.stdin.take();
            Ok(Watchdog { child, pipe })
        }
    }

    impl Drop for Watchdog {
        /// The browser was stopped normally: lets the watchdog go and reaps it.
        fn drop(&mut self) {
            if let Some(mut pipe) = self.pipe.take() {
                let _ = pipe.write_all(b"\n");
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Watchdogs by the pid of the browser they guard.
    static WATCHDOGS: Mutex<Option<HashMap<u32, Watchdog>>> = Mutex::new(None);

    /// Starts the watchdog for the browser `pid` (the leader of its process group).
    pub fn guard(pid: u32) {
        match Watchdog::spawn(pid) {
            Ok(w) => {
                let old = WATCHDOGS.lock().unwrap().get_or_insert_with(HashMap::new).insert(pid, w);
                drop(old);
            }
            Err(e) => crate::browser::log::warning!("no watchdog for the browser (it may outlive a crash): {e}"),
        }
    }

    /// The browser `pid` was ended: its watchdog exits without doing anything.
    pub fn release(pid: u32) {
        let w = WATCHDOGS.lock().unwrap().as_mut().and_then(|m| m.remove(&pid));
        drop(w);
    }

    #[cfg(test)]
    pub(super) fn guarded(pid: u32) -> bool {
        WATCHDOGS.lock().unwrap().as_ref().is_some_and(|m| m.contains_key(&pid))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn alive(pid: u32) -> bool {
            unsafe { libc::kill(pid as i32, 0) == 0 }
        }

        fn group_alive(pgid: u32) -> bool {
            unsafe { libc::kill(-(pgid as i32), 0) == 0 }
        }

        fn until(mut what: impl FnMut() -> bool, secs: u64) -> bool {
            let deadline = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < deadline {
                if what() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        }

        /// A stand-in browser: `sh` leading its own group with a helper `sleep` in it, which
        /// ignores SIGTERM like a hung renderer.
        fn fake_browser() -> Child {
            Command::new("/bin/sh").args(["-c", "trap '' TERM; sleep 300 & wait"]).process_group(0).spawn().unwrap()
        }

        fn end(mut browser: Child) {
            unsafe { libc::kill(-(browser.id() as i32), libc::SIGKILL) };
            let _ = browser.wait();
        }

        #[test]
        fn a_normal_stop_lets_the_watchdog_go_and_leaves_the_browser_alone() {
            let browser = fake_browser();
            let w = Watchdog::spawn(browser.id()).unwrap();
            let dog = w.child.id();
            let start = Instant::now();
            drop(w);
            assert!(start.elapsed() < Duration::from_millis(900), "it exited on the line, not on the kill");
            assert!(!alive(dog), "the watchdog was reaped");
            std::thread::sleep(Duration::from_millis(200));
            assert!(group_alive(browser.id()), "a normal stop doesn't touch the browser");
            end(browser);
        }

        /// The process holding the pipe's write end is SIGKILLed (winfer crashing): the kernel
        /// closes the pipe and the watchdog takes the browser's whole group down, SIGKILL
        /// included for the helper that ignores SIGTERM, then exits itself.
        #[test]
        fn the_holder_dying_ends_the_browser_group() {
            let mut browser = fake_browser();
            let mut w = Watchdog::spawn(browser.id()).unwrap();
            // Hand the only write end to a stand-in winfer, then kill that one.
            let pipe = w.pipe.take().unwrap();
            let mut holder = Command::new("/bin/sleep").arg("300").stdout(Stdio::from(pipe)).spawn().unwrap();
            std::thread::sleep(Duration::from_millis(200));
            assert!(group_alive(browser.id()), "nothing happens while the holder lives");
            unsafe { libc::kill(holder.id() as i32, libc::SIGKILL) };
            let _ = holder.wait();
            assert!(until(|| matches!(browser.try_wait(), Ok(Some(_))), 5), "the browser outlived its parent");
            assert!(until(|| !group_alive(browser.id()), 5), "a helper outlived the browser");
            assert!(until(|| matches!(w.child.try_wait(), Ok(Some(_))), 5), "the watchdog didn't exit");
        }

        #[test]
        fn release_ends_the_registered_watchdog() {
            let browser = fake_browser();
            guard(browser.id());
            assert!(guarded(browser.id()));
            let dog = WATCHDOGS.lock().unwrap().as_ref().unwrap()[&browser.id()].child.id();
            release(browser.id());
            assert!(!guarded(browser.id()));
            assert!(!alive(dog));
            release(browser.id());
            end(browser);
        }
    }
}

/// Windows: every browser runs in its own job object that kills its whole process tree when
/// closed, which Windows does when winfer exits, crash included. Orphans of runs where that
/// failed are found the way Chrome itself finds the profile's owner, not by a process sweep
/// (PowerShell/WMI), which endpoint protection (Sophos "Lockdown") blocks.
#[cfg(windows)]
mod job {
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, Command};
    use std::sync::{LazyLock, Mutex};

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
        RmStartSession,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, ResumeThread,
        THREAD_SUSPEND_RESUME, TerminateProcess, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, HWND_MESSAGE,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Browser pid → its job. Stored as usize because raw handles aren't Send.
    static JOBS: LazyLock<Mutex<HashMap<u32, usize>>> = LazyLock::new(Mutex::default);

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain([0]).collect()
    }

    fn new_job() -> Option<HANDLE> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            );
            Some(job)
        }
    }

    /// Starts the browser suspended and only lets it run once it's in its job, so no helper it
    /// starts early (crashpad, GPU, network) escapes the job and outlives winfer.
    pub fn spawn(cmd: &mut Command) -> Result<Child, String> {
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        if let Some(job) = new_job() {
            if unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as _) } != 0 {
                JOBS.lock().unwrap().insert(child.id(), job as usize);
            } else {
                unsafe { CloseHandle(job) };
            }
        }
        if !resume(child.id()) {
            kill_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return Err("couldn't resume the browser process".into());
        }
        Ok(child)
    }

    fn resume(pid: u32) -> bool {
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed = false;
            let mut more = Thread32First(snapshot, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !thread.is_null() {
                        resumed |= ResumeThread(thread) != u32::MAX;
                        CloseHandle(thread);
                    }
                }
                more = Thread32Next(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
            resumed
        }
    }

    /// Kills the browser's whole process tree, helpers included.
    pub fn kill_tree(pid: u32) {
        if let Some(job) = JOBS.lock().unwrap().remove(&pid) {
            unsafe {
                TerminateJobObject(job as HANDLE, 1);
                CloseHandle(job as HANDLE);
            }
        }
    }

    /// The browser owning the profile, found as Chrome finds it before handing a launch over:
    /// its message window, titled with the profile path.
    fn window_owner(profile_dir: &Path) -> Option<u32> {
        let class = wide(OsStr::new("Chrome_MessageWindow"));
        let title = wide(profile_dir.as_os_str());
        let mut pid = 0;
        unsafe {
            let hwnd = FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), class.as_ptr(), title.as_ptr());
            if hwnd.is_null() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        (pid != 0).then_some(pid)
    }

    /// Processes holding the profile's `lockfile` open, via the Restart Manager.
    fn lock_holders(lockfile: &Path) -> Vec<u32> {
        if !lockfile.exists() {
            return Vec::new();
        }
        let path = wide(lockfile.as_os_str());
        let mut out = Vec::new();
        unsafe {
            let mut session = 0;
            let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
            if RmStartSession(&mut session, 0, key.as_mut_ptr()) != 0 {
                return out;
            }
            let files = [path.as_ptr()];
            if RmRegisterResources(session, 1, files.as_ptr(), 0, std::ptr::null(), 0, std::ptr::null()) == 0 {
                let mut infos: Vec<RM_PROCESS_INFO> = Vec::new();
                for _ in 0..3 {
                    let (mut needed, mut count, mut reasons) = (0, infos.len() as u32, 0);
                    let res = RmGetList(session, &mut needed, &mut count, infos.as_mut_ptr(), &mut reasons);
                    if res == ERROR_MORE_DATA {
                        infos = vec![std::mem::zeroed(); needed as usize];
                        continue;
                    }
                    if res == 0 {
                        out = infos[..count as usize].iter().map(|i| i.Process.dwProcessId).collect();
                    }
                    break;
                }
            }
            RmEndSession(session);
        }
        out
    }

    /// Only browsers get killed: a virus scanner may hold the lockfile for a moment too.
    fn is_browser(process: HANDLE) -> bool {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) } == 0 {
            return false;
        }
        let image = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
        let name = image.rsplit('\\').next().unwrap_or_default().to_string();
        let custom = std::env::var_os("WINFER_CHROME").and_then(|p| {
            Path::new(&p).file_name().map(|n| n.to_string_lossy().to_lowercase())
        });
        ["chrome.exe", "msedge.exe", "brave.exe", "chromium.exe", super::SHELL_BIN]
            .contains(&name.as_str())
            || custom.as_deref() == Some(name.as_str())
    }

    /// Ends browsers still on the profile (orphans of an earlier run, or one still shutting
    /// down) and waits until they're gone. Returns at once when there are none.
    pub fn end_holders(profile_dir: &Path) {
        let mut pids = lock_holders(&profile_dir.join("lockfile"));
        pids.extend(window_owner(profile_dir));
        pids.sort_unstable();
        pids.dedup();
        for pid in pids {
            if pid == std::process::id() {
                continue;
            }
            unsafe {
                let access = PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
                let process = OpenProcess(access, 0, pid);
                if process.is_null() {
                    continue;
                }
                if is_browser(process) {
                    TerminateProcess(process, 1);
                    WaitForSingleObject(process, 5000);
                }
                CloseHandle(process);
            }
        }
        // Deletable only once nobody holds it.
        let _ = std::fs::remove_file(profile_dir.join("lockfile"));
    }
}

/// Quits a browser left running on this profile by an earlier run (crash, force quit, or a
/// version without the Windows job object). It holds the profile lock, so a new browser would
/// hand its launch over to it and exit at once. Found through the `DevToolsActivePort` file
/// recorded in the profile at launch and told to close over CDP: no process sweep, which endpoint
/// protection blocks on Windows. Returns quickly when nothing is running.
fn close_running(profile_dir: &Path) {
    let Some(port) = std::fs::read_to_string(profile_dir.join(PORT_FILE))
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
    else {
        return;
    };
    close_over_cdp(port);
}

/// Tells the browser on `port` to close over CDP and waits (up to ~3 s) until it has. Anything
/// else on a reused port has no DevTools endpoint and is left alone.
fn close_over_cdp(port: u16) {
    use std::net::{SocketAddr, TcpStream};
    use tokio_tungstenite::tungstenite::{self, Message};

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let answers = || TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok();
    if !answers() {
        return;
    }
    let Some(url) = ws_url(port) else {
        return;
    };
    let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let Ok((mut ws, _)) = tungstenite::client(url, stream) else {
        return;
    };
    let _ = ws.send(Message::text(r#"{"id":1,"method":"Browser.close"}"#));
    let _ = ws.read();
    // The port closes as the browser shuts down; give it a moment to release the profile.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while answers() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
}

/// One attempt at reading the browser-level WebSocket URL from `/json/version`.
pub fn ws_url(port: u16) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(2)))
        .build()
        .into();
    let mut res = agent
        .get(&format!("http://127.0.0.1:{port}/json/version"))
        .call()
        .ok()?;
    let json: serde_json::Value = res.body_mut().read_json().ok()?;
    json["webSocketDebuggerUrl"].as_str().map(String::from)
}

/// Waits (blocking) until the endpoint answers.
#[cfg(test)]
pub fn wait_ws_url(port: u16, timeout: Duration) -> Result<String, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(url) = ws_url(port) {
            return Ok(url);
        }
        if std::time::Instant::now() > deadline {
            return Err("the browser didn't open its DevTools endpoint".into());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Kills a test's browser even when an assertion panics, so failed runs don't leak Chrome.
#[cfg(test)]
pub(crate) struct ChromeGuard(pub Child);

#[cfg(test)]
impl Drop for ChromeGuard {
    fn drop(&mut self) {
        terminate(&mut self.0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sso_requires_explicit_exact_hosts() {
        assert_eq!(sso_hosts("").unwrap(), "");
        assert_eq!(sso_hosts(" d-inf-devops01.medata.de, INTRANET ").unwrap(), "d-inf-devops01.medata.de,intranet");
        for invalid in ["*", "*.medata.de", "https://host", "host:443", "host/path", "host --flag", "-host", "host.", "a..b"] {
            assert!(sso_hosts(invalid).is_err(), "accepted {invalid}");
        }
    }

    /// Needs a local Chrome (or WINFER_CHROME); skipped otherwise.
    #[test]
    fn launches_and_reports_endpoint() {
        let tmp = std::env::temp_dir().join(format!("winfer-chrome-{:x}", rand::random::<u32>()));
        let Some(exe) = find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let launched = launch(&exe, &tmp.join("profile")).unwrap();
        let _guard = ChromeGuard(launched.child);
        let url = wait_ws_url(launched.port, Duration::from_secs(45)).unwrap();
        assert!(url.starts_with(&format!("ws://127.0.0.1:{}/", launched.port)), "{url}");
    }

    /// A browser left running on the profile would take over the next launch; it gets closed.
    #[test]
    fn closes_a_leftover_browser_on_the_profile() {
        let tmp = std::env::temp_dir().join(format!("winfer-chrome-{:x}", rand::random::<u32>()));
        let Some(exe) = find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let profile = tmp.join("profile");
        let first = launch(&exe, &profile).unwrap();
        let mut leftover = ChromeGuard(first.child);
        wait_ws_url(first.port, Duration::from_secs(45)).unwrap();

        let second = launch(&exe, &profile).unwrap();
        let _guard = ChromeGuard(second.child);
        assert!(
            leftover.0.try_wait().unwrap().is_some(),
            "the leftover browser still runs"
        );
        wait_ws_url(second.port, Duration::from_secs(45)).unwrap();
    }

    /// A hung leftover answers neither CDP nor SIGTERM; it still gets killed and its lock cleared.
    #[cfg(unix)]
    #[test]
    fn kills_a_hung_leftover_browser() {
        let tmp = std::env::temp_dir().join(format!("winfer-chrome-{:x}", rand::random::<u32>()));
        let Some(exe) = find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let profile = tmp.join("profile");
        let first = launch(&exe, &profile).unwrap();
        let mut leftover = ChromeGuard(first.child);
        wait_ws_url(first.port, Duration::from_secs(45)).unwrap();
        unsafe { libc::kill(leftover.0.id() as i32, libc::SIGSTOP) };

        let second = launch(&exe, &profile).unwrap();
        let _guard = ChromeGuard(second.child);
        assert!(
            leftover.0.try_wait().unwrap().is_some(),
            "the hung browser still runs"
        );
        wait_ws_url(second.port, Duration::from_secs(45)).unwrap();
    }

    /// The startup sweep ends orphans on any profile and clears every profile's stale lock.
    #[cfg(unix)]
    #[test]
    fn startup_sweep_ends_orphans_and_clears_locks() {
        let tmp = std::env::temp_dir().join(format!("winfer-chrome-{:x}", rand::random::<u32>()));
        let Some(exe) = find(&tmp.join("managed")) else {
            eprintln!("no Chrome found; skipping");
            return;
        };
        let profiles = tmp.join("profiles");
        let orphan = launch(&exe, &profiles.join("ws-1")).unwrap();
        let mut orphan = ChromeGuard(orphan.child);
        let stale = profiles.join("ws-2");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("SingletonLock"), "").unwrap();

        reclaim_all_in_background(profiles.clone());
        wait_startup_reclaim();
        assert!(orphan.0.try_wait().unwrap().is_some(), "the orphan still runs");
        assert!(!stale.join("SingletonLock").exists(), "the stale lock is still there");
    }

    #[test]
    fn launch_args_include_disable_gpu_only_when_disabled() {
        let exe = Executable { path: PathBuf::from("/usr/bin/chromium"), source: "system" };
        let profile = PathBuf::from("/tmp/winfer-profile");
        let with_gpu = launch_args(&exe, &profile, 9222, "", true);
        assert!(!with_gpu.iter().any(|a| a == "--disable-gpu"));
        assert!(with_gpu.iter().any(|a| a == "--headless=new"));
        assert!(with_gpu.iter().any(|a| a == "--disable-smooth-scrolling"));
        assert!(with_gpu.iter().any(|a| a == "--disable-background-timer-throttling"));
        assert!(with_gpu.iter().any(|a| a == "--disable-renderer-backgrounding"));

        let without_gpu = launch_args(&exe, &profile, 9222, "", false);
        assert!(without_gpu.iter().any(|a| a == "--disable-gpu"));
        assert!(without_gpu.iter().any(|a| a == "--headless=new"));

        let managed = Executable { path: PathBuf::from("/tmp/chrome-headless-shell"), source: "managed" };
        let managed_args = launch_args(&managed, &profile, 9222, "", false);
        assert!(managed_args.iter().any(|a| a == "--disable-gpu"));
        assert!(!managed_args.iter().any(|a| a == "--headless=new"));
    }
}
