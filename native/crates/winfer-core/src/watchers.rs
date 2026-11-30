//! Persistent watchers (the `watch` tool): commands winfer owns rather than a pane's session.
//! Their specs are kept on disk and started again with winfer, until each exits or prints its
//! `until` text (or is stopped); then it's reported and forgotten.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use winfer_backend::harness::bg;
use winfer_backend::harness::tools::{kill_group, kill_tree, shell_command, strip_ansi};

use crate::proactive::ci;
use crate::reminders::{now_ms, read_json, write_json};

/// Times winfer starts a watcher again after its first run, so one that never finishes (or takes
/// winfer down with it) doesn't come back forever.
pub const MAX_RESTARTS: u32 = 20;
const TAIL_LINES: usize = 20;
const TAIL_BYTES: u64 = 4_000;
/// A log past this starts over.
const LOG_MAX: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spec {
    pub id: String,
    pub cmd: String,
    pub cwd: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// "a|b": report (and end) once the output has either.
    #[serde(default)]
    pub until: String,
    /// A pane id or a Home orchestrator's.
    pub owner: String,
    pub created_at: i64,
    #[serde(default)]
    pub restarts: u32,
    /// The process it last ran as, to end one a crash left behind.
    #[serde(default)]
    pub process: Option<Process>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Process {
    /// Also its process group (`shell_command` starts one).
    pub pid: u32,
    /// When the system says it started, which tells it apart from a later process with its pid.
    pub started: String,
}

impl Process {
    /// Whether this record's group is still ours to kill: `now_started` is the start time of
    /// whatever has the pid now (None: nothing, or unknown).
    fn is_leftover(&self, now_started: Option<&str>, own_pid: u32) -> bool {
        // 0 and 1 would signal far more than one group.
        self.pid > 1 && self.pid != own_pid && !self.started.is_empty() && now_started == Some(self.started.as_str())
    }
}

/// A running process's start time, as `ps` prints it. Not on Windows, where nothing is killed.
fn start_time(pid: u32) -> Option<String> {
    if cfg!(windows) {
        return None;
    }
    let out = std::process::Command::new("ps").args(["-o", "lstart=", "-p", &pid.to_string()]).env("LC_ALL", "C").env("TZ", "UTC").output().ok()?;
    let started = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !started.is_empty()).then_some(started)
}

fn kill_leftover(process: &Process) {
    if process.is_leftover(start_time(process.pid).as_deref(), std::process::id()) {
        kill_group(process.pid);
    }
}

impl Spec {
    pub fn label(&self) -> String {
        bg::label(&self.name, &self.cmd)
    }

    /// `exit`: the code it ended with, unless its marker ended it.
    fn report(&self, what: &str, exit: Option<i32>, tail: &str) -> String {
        let ci = ci::mark(ci::passed(&self.cmd, exit, tail));
        let out = if tail.is_empty() { String::new() } else { format!(" Last output:\n{tail}") };
        format!("[winfer] Watcher {ci}{} {what}.{out}", bg::mention(&self.id, &self.name, &self.cmd))
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub next: u64,
    #[serde(default)]
    pub watchers: Vec<Spec>,
}

impl Registry {
    fn add(&mut self, mut spec: Spec) -> Spec {
        self.next += 1;
        spec.id = format!("w{}", self.next);
        self.watchers.push(spec.clone());
        spec
    }

    fn remove(&mut self, id: &str) -> Option<Spec> {
        let i = self.watchers.iter().position(|w| w.id == id)?;
        Some(self.watchers.remove(i))
    }

    fn set_process(&mut self, id: &str, process: Option<Process>) {
        if let Some(w) = self.watchers.iter_mut().find(|w| w.id == id) {
            w.process = process;
        }
    }

    /// Counts a restart of every watcher; those already at the cap are removed and returned.
    pub fn count_restarts(&mut self) -> Vec<Spec> {
        let (over, mut keep): (Vec<Spec>, Vec<Spec>) = std::mem::take(&mut self.watchers).into_iter().partition(|w| w.restarts >= MAX_RESTARTS);
        keep.iter_mut().for_each(|w| w.restarts += 1);
        self.watchers = keep;
        over
    }
}

/// Looks for any of the `until` markers in output that arrives in pieces.
struct Matcher {
    markers: Vec<String>,
    carry: Vec<u8>,
}

impl Matcher {
    fn new(until: &str) -> Self {
        Matcher { markers: until.split('|').filter(|m| !m.is_empty()).map(str::to_string).collect(), carry: Vec::new() }
    }

    fn feed(&mut self, new: &[u8]) -> Option<String> {
        let mut seen = std::mem::take(&mut self.carry);
        seen.extend_from_slice(new);
        let text = strip_ansi(&String::from_utf8_lossy(&seen));
        let hit = self.markers.iter().find(|m| text.contains(m.as_str())).cloned();
        // Enough of the end for a marker cut in two (escape codes included).
        let keep = self.markers.iter().map(String::len).max().unwrap_or(0) + 64;
        self.carry = seen.split_off(seen.len().saturating_sub(keep));
        hit
    }
}

struct Running {
    child: Child,
    log: PathBuf,
    read: u64,
    matcher: Matcher,
    /// When the watcher was first started (restarts included in what it reports).
    created_at: i64,
}

impl Running {
    fn process(&self) -> Option<Process> {
        let pid = self.child.id();
        start_time(pid).map(|started| Process { pid, started })
    }

    fn new_output(&mut self) -> Vec<u8> {
        let mut buf = Vec::new();
        if let Ok(mut f) = File::open(&self.log) {
            let len = f.metadata().map_or(0, |m| m.len());
            if len < self.read {
                self.read = 0;
            }
            if f.seek(SeekFrom::Start(self.read)).is_ok() {
                let _ = f.read_to_end(&mut buf);
            }
        }
        self.read += buf.len() as u64;
        if self.read > LOG_MAX && std::fs::OpenOptions::new().write(true).open(&self.log).and_then(|f| f.set_len(0)).is_ok() {
            self.read = 0;
        }
        buf
    }

    fn kill(&mut self) {
        kill_tree(&mut self.child);
        let _ = self.child.wait();
    }
}

/// The last lines of a watcher's log.
pub fn tail(log: &Path) -> String {
    let mut buf = Vec::new();
    if let Ok(mut f) = File::open(log) {
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)));
        let _ = f.read_to_end(&mut buf);
    }
    let text = strip_ansi(&String::from_utf8_lossy(&buf));
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
}

/// The watchers changed; `report` is what to tell `owner` about one that ended.
#[derive(Clone, Debug)]
pub struct Event {
    pub owner: String,
    /// (the watcher's label, the message)
    pub report: Option<(String, String)>,
}

struct Inner {
    registry: Registry,
    running: HashMap<String, Running>,
    /// winfer is quitting: nothing new starts.
    closed: bool,
}

pub struct Supervisor {
    dir: PathBuf,
    inner: Mutex<Inner>,
    notify: Box<dyn Fn(Event) + Send + Sync>,
}

impl Supervisor {
    /// Reads the saved watchers from `dir`; [`Self::resume`] starts them.
    pub fn new(dir: &Path, notify: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let registry = read_json(&dir.join("watchers.json"));
        Supervisor { dir: dir.to_path_buf(), inner: Mutex::new(Inner { registry, running: HashMap::new(), closed: false }), notify: Box::new(notify) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, registry: &Registry) -> std::io::Result<()> {
        write_json(&self.dir.join("watchers.json"), registry)
    }

    pub fn log_path(&self, id: &str) -> PathBuf {
        self.dir.join("watchers").join(format!("{id}.log"))
    }

    pub fn list(&self) -> Vec<Spec> {
        self.lock().registry.watchers.clone()
    }

    fn spawn(&self, spec: &Spec) -> Result<Running, String> {
        let cwd = Path::new(&spec.cwd);
        if !cwd.is_dir() {
            return Err(format!("its folder {} is gone", spec.cwd));
        }
        let log = self.log_path(&spec.id);
        let open = || -> std::io::Result<(File, File)> {
            std::fs::create_dir_all(self.dir.join("watchers"))?;
            File::create(&log)?;
            let out = std::fs::OpenOptions::new().append(true).open(&log)?;
            Ok((out.try_clone()?, out))
        };
        let (out, err) = open().map_err(|e| format!("couldn't create its log: {e}"))?;
        let mut command = shell_command(&spec.cmd, cwd);
        command.stdin(Stdio::null()).stdout(Stdio::from(out)).stderr(Stdio::from(err));
        let child = command.spawn().map_err(|e| format!("couldn't start: {e}"))?;
        Ok(Running { child, log, read: 0, matcher: Matcher::new(&spec.until), created_at: spec.created_at })
    }

    /// Starts every saved watcher again (winfer starting).
    pub fn resume(&self) {
        let mut ended = Vec::new();
        {
            let mut inner = self.lock();
            // After a crash the old processes still run: end them, or they'd run twice.
            inner.registry.watchers.iter().filter_map(|w| w.process.as_ref()).for_each(kill_leftover);
            for spec in inner.registry.count_restarts() {
                ended.push((spec.clone(), spec.report(&format!("was dropped after {MAX_RESTARTS} restarts"), None, "")));
            }
            // Saved before they run, so a restart counts even if winfer dies right after.
            let _ = self.save(&inner.registry);
            for spec in inner.registry.watchers.clone() {
                match self.spawn(&spec) {
                    Ok(running) => {
                        inner.registry.set_process(&spec.id, running.process());
                        // At once, so a crash while the others start doesn't lose it.
                        let _ = self.save(&inner.registry);
                        inner.running.insert(spec.id.clone(), running);
                    }
                    Err(e) => {
                        inner.registry.remove(&spec.id);
                        ended.push((spec.clone(), spec.report(&format!("couldn't be restarted: {e}"), None, "")));
                    }
                }
            }
            let _ = self.save(&inner.registry);
        }
        self.report(ended);
    }

    /// Starts a new watcher and saves it; `spec.id` and `created_at` are filled in.
    pub fn start(&self, mut spec: Spec) -> Result<Spec, String> {
        spec.created_at = now_ms();
        spec.restarts = 0;
        spec.process = None;
        let spec = {
            let mut inner = self.lock();
            if inner.closed {
                return Err("winfer is quitting".into());
            }
            let spec = inner.registry.add(spec);
            let started = self.spawn(&spec).and_then(|mut running| {
                inner.registry.set_process(&spec.id, running.process());
                match self.save(&inner.registry) {
                    Ok(()) => Ok(running),
                    Err(e) => {
                        running.kill();
                        Err(format!("couldn't save it: {e}"))
                    }
                }
            });
            match started {
                Ok(running) => inner.running.insert(spec.id.clone(), running),
                Err(e) => {
                    inner.registry.remove(&spec.id);
                    return Err(e);
                }
            };
            spec
        };
        (self.notify)(Event { owner: spec.owner.clone(), report: None });
        Ok(spec)
    }

    /// Ends and forgets a watcher; None when there's no such one.
    pub fn stop(&self, id: &str) -> Option<Spec> {
        let spec = {
            let mut inner = self.lock();
            let spec = inner.registry.remove(id)?;
            if let Some(mut running) = inner.running.remove(id) {
                running.kill();
            }
            let _ = self.save(&inner.registry);
            spec
        };
        let _ = std::fs::remove_file(self.log_path(id));
        (self.notify)(Event { owner: spec.owner.clone(), report: None });
        Some(spec)
    }

    /// Reports and forgets the watchers that printed their marker or exited.
    pub fn poll(&self) {
        let mut ended = Vec::new();
        {
            let mut inner = self.lock();
            let mut done = Vec::new();
            for (id, running) in &mut inner.running {
                // Checked before reading, so an exit's last output is always seen.
                let exit = running.child.try_wait().ok().flatten().map(|s| s.code().unwrap_or(-1));
                let new = running.new_output();
                let hit = running.matcher.feed(&new);
                let secs = (now_ms() - running.created_at).max(0) / 1000;
                let what = match (hit, exit) {
                    (Some(marker), _) => format!("saw \"{marker}\" after {secs}s"),
                    (None, Some(code)) => {
                        let missing = if running.matcher.markers.is_empty() { String::new() } else { " without printing its marker".to_string() };
                        format!("exited with code {code} after {secs}s{missing}")
                    }
                    (None, None) => continue,
                };
                done.push((id.clone(), what, exit));
            }
            for (id, what, exit) in done {
                let Some(mut running) = inner.running.remove(&id) else { continue };
                running.kill();
                if let Some(spec) = inner.registry.remove(&id) {
                    let text = spec.report(&what, exit, &tail(&running.log));
                    ended.push((spec, text));
                }
            }
            if !ended.is_empty() {
                let _ = self.save(&inner.registry);
            }
        }
        self.report(ended);
    }

    fn report(&self, ended: Vec<(Spec, String)>) {
        for (spec, text) in ended {
            (self.notify)(Event { report: Some((spec.label(), text)), owner: spec.owner });
        }
    }

    /// Ends the processes but keeps the watchers, for the next start (winfer quitting).
    pub fn shutdown(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.running.drain().for_each(|(_, mut running)| running.kill());
    }
}

static GLOBAL: OnceLock<Arc<Supervisor>> = OnceLock::new();

pub fn get() -> Option<&'static Arc<Supervisor>> {
    GLOBAL.get()
}

/// The app's watchers: restarts the saved ones, follows them, and lets `bg` list, read and stop
/// them.
pub fn init(dir: &Path, notify: impl Fn(Event) + Send + Sync + 'static) {
    if GLOBAL.get().is_some() {
        return;
    }
    let supervisor = GLOBAL.get_or_init(|| Arc::new(Supervisor::new(dir, notify))).clone();
    bg::set_external(bg_call);
    std::thread::spawn(move || {
        supervisor.resume();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            supervisor.poll();
        }
    });
}

pub fn shutdown() {
    if let Some(s) = get() {
        s.shutdown();
    }
}

/// One line per watcher, for `watch list` and `bg list`.
pub fn line(spec: &Spec) -> String {
    let about = if spec.description.is_empty() { String::new() } else { format!(" — {}", spec.description) };
    let until = if spec.until.is_empty() { String::new() } else { format!(" · until \"{}\"", spec.until) };
    format!("{} persistent watcher · {}{until}{about}", spec.id, bg::mention("", &spec.name, &spec.cmd).trim_start())
}

/// `bg`'s read, stop and list for watchers; None leaves the call to `bg`.
fn bg_call(action: &str, id: &str, owner: &str) -> Option<(bool, String)> {
    let supervisor = get()?;
    let all = supervisor.list();
    match action {
        "list" => {
            let lines: Vec<String> = all.iter().filter(|w| w.owner == owner).map(line).collect();
            (!lines.is_empty()).then(|| (true, lines.join("\n")))
        }
        "stop" => supervisor.stop(id).map(|w| (true, format!("stopped {id} ({})", w.label()))),
        "read" => all.iter().find(|w| w.id == id).map(|w| {
            let out = tail(&supervisor.log_path(id));
            (true, format!("{}\n{}", line(w), if out.is_empty() { "(no output yet)" } else { &out }))
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("winfer-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn spec(cmd: &str, until: &str) -> Spec {
        Spec { cmd: cmd.into(), until: until.into(), cwd: std::env::temp_dir().to_string_lossy().into_owned(), owner: "p-1".into(), ..Default::default() }
    }

    fn supervisor(dir: &Path) -> (Supervisor, Arc<Mutex<Vec<String>>>) {
        let reports: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = reports.clone();
        (Supervisor::new(dir, move |e| sink.lock().unwrap().extend(e.report.map(|r| r.1))), reports)
    }

    fn poll_until(s: &Supervisor, done: impl Fn() -> bool) {
        for _ in 0..200 {
            s.poll();
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("the watcher never ended");
    }

    #[test]
    fn markers_are_found_across_pieces() {
        let mut m = Matcher::new("ready|FAIL");
        assert_eq!(m.feed(b"booting\nrea"), None);
        assert_eq!(m.feed(b"dy\n"), Some("ready".into()));
        assert_eq!(Matcher::new("").feed(b"anything"), None);
    }

    #[test]
    fn only_the_recorded_process_is_a_leftover() {
        let record = |pid| Process { pid, started: "Sat Nov 28 22:00:00 2026".into() };
        let same = Some("Sat Nov 28 22:00:00 2026");
        assert!(record(500).is_leftover(same, 7));
        // Gone, or its pid went to a later process.
        assert!(!record(500).is_leftover(None, 7));
        assert!(!record(500).is_leftover(Some("Sat Nov 28 23:00:00 2026"), 7));
        // Never groups that would take more with them.
        assert!(!record(0).is_leftover(same, 7) && !record(1).is_leftover(same, 7) && !record(7).is_leftover(same, 7));
        assert!(!Process { pid: 500, started: String::new() }.is_leftover(Some(""), 7));
    }

    #[cfg(unix)]
    #[test]
    fn resuming_after_a_crash_ends_the_old_process() {
        let dir = temp("crash");
        let (crashed, reports) = supervisor(&dir);
        crashed.start(spec("sleep 30", "")).unwrap();
        let old = crashed.list()[0].process.clone().unwrap();

        let (next, _) = supervisor(&dir);
        next.resume();
        assert_ne!(next.list()[0].process.as_ref().unwrap().pid, old.pid);
        // The first one still holds the child, so it sees how it ended.
        poll_until(&crashed, || !reports.lock().unwrap().is_empty());
        assert!(reports.lock().unwrap()[0].contains("exited with code -1"));
        next.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn restarts_are_capped() {
        let mut reg = Registry::default();
        reg.add(spec("true", ""));
        for _ in 0..MAX_RESTARTS {
            assert!(reg.count_restarts().is_empty());
        }
        assert_eq!(reg.watchers[0].restarts, MAX_RESTARTS);
        assert_eq!(reg.count_restarts().len(), 1);
        assert!(reg.watchers.is_empty());
    }

    #[test]
    fn specs_survive_a_round_trip_through_the_file() {
        let dir = temp("file");
        let mut reg = Registry::default();
        reg.add(Spec { name: "ci".into(), description: "Waits for CI".into(), created_at: 7, restarts: 2, ..spec("gh run watch", "done") });
        write_json(&dir.join("watchers.json"), &reg).unwrap();
        assert_eq!(read_json::<Registry>(&dir.join("watchers.json")), reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_watcher_survives_a_restart_and_ends_on_its_marker() {
        let dir = temp("restart");
        let (first, reports) = supervisor(&dir);
        let id = first.start(spec("sleep 30", "")).unwrap().id;
        first.shutdown();
        assert!(reports.lock().unwrap().is_empty());

        let (second, _) = supervisor(&dir);
        second.resume();
        assert_eq!(second.list().iter().map(|w| (w.id.clone(), w.restarts)).collect::<Vec<_>>(), [(id.clone(), 1)]);
        assert!(second.stop(&id).is_some() && second.stop(&id).is_none());

        let (third, reports) = supervisor(&dir);
        assert!(third.list().is_empty(), "stopping removes it from disk");
        third.start(spec("echo ready; sleep 30", "ready")).unwrap();
        poll_until(&third, || !reports.lock().unwrap().is_empty());
        assert!(reports.lock().unwrap()[0].starts_with("[winfer] Watcher w2 (`echo ready; sleep 30`) saw \"ready\""));
        assert!(third.list().is_empty() && Supervisor::new(&dir, |_| {}).list().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_report_counts_the_time_before_a_restart() {
        let dir = temp("age");
        let mut reg = Registry::default();
        reg.add(Spec { created_at: now_ms() - 100_000, ..spec("echo ready", "ready") });
        write_json(&dir.join("watchers.json"), &reg).unwrap();
        let (s, reports) = supervisor(&dir);
        s.resume();
        poll_until(&s, || !reports.lock().unwrap().is_empty());
        assert!(reports.lock().unwrap()[0].contains("saw \"ready\" after 10"), "{:?}", reports.lock().unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_exit_is_reported_once_with_its_output() {
        let dir = temp("exit");
        let (s, reports) = supervisor(&dir);
        s.start(spec("echo oops; exit 3", "ready")).unwrap();
        poll_until(&s, || !reports.lock().unwrap().is_empty());
        s.poll();
        let got = reports.lock().unwrap().clone();
        assert!(got.len() == 1 && got[0].contains("exited with code 3") && got[0].contains("without printing") && got[0].ends_with("oops"), "{got:?}");
        assert!(s.list().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
