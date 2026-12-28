//! Starting, showing and using the screens: Xvfb, and an X connection for input and windows.

use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::{Instant, SystemTime};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::{DefaultStream, RustConnection};

/// Long, as the first screen may install Xvfb and openbox first (WinferOS does on first use).
const START: Duration = Duration::from_secs(240);

#[derive(Serialize, Deserialize)]
struct State {
    display: u32,
    server: Process,
    cookie: String,
    width: u32,
    height: u32,
    /// The pane whose agent opened it (None: somebody in a shell of their own).
    owner: Option<String>,
    /// The keyboard's keys that had nothing on them at the start: what it lacks goes there.
    spare: Vec<u8>,
}

/// A process by its number and when it started, as numbers are used again.
#[derive(Clone, Serialize, Deserialize)]
struct Process {
    pid: i32,
    started: u64,
}

impl Process {
    fn of(pid: i32) -> Option<Self> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The name in brackets may have spaces and brackets itself.
        let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
        let state = fields.next()?;
        let started = fields.nth(18)?.parse().ok()?;
        (state != "Z").then_some(Self { pid, started })
    }

    fn alive(&self) -> bool {
        Self::of(self.pid).is_some_and(|p| p.started == self.started)
    }

    /// Whether it or something it started runs: it leads a process group of its own (`detached`), whose
    /// number isn't used again as long as anything is in it.
    fn group_alive(&self) -> bool {
        match Self::of(self.pid) {
            Some(p) => p.started == self.started,
            // SAFETY: signal 0 only asks whether the group exists.
            None => unsafe { libc::kill(-self.pid, 0) == 0 },
        }
    }

    fn signal(&self, signal: i32) {
        if self.group_alive() {
            // SAFETY: kill has no memory effects; the group is one we made.
            unsafe { libc::kill(-self.pid, signal) };
        }
    }
}

pub struct Screen {
    pub id: String,
    dir: PathBuf,
    state: State,
}

/// A program started on a screen.
pub struct Started {
    pub pid: u32,
    pub log: PathBuf,
    /// The window it opened, if it did in time.
    pub window: Option<Window>,
    /// It ended already, with this exit code (None: by a signal).
    pub ended: Option<Option<i32>>,
}

/// The user's runtime folder, wherever this is called from: a shell may not have XDG_RUNTIME_DIR.
fn root() -> Result<PathBuf, String> {
    // SAFETY: getuid can't fail and touches no memory.
    let uid = unsafe { libc::getuid() };
    let run = PathBuf::from(format!("/run/user/{uid}"));
    let root = if run.is_dir() { run.join("winfer-screens") } else { std::env::temp_dir().join(format!("winfer-screens-{uid}")) };
    let _ = fs::DirBuilder::new().mode(0o700).create(&root);
    // In /tmp somebody else could have made it.
    let meta = fs::symlink_metadata(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(format!("{} isn't this user's own folder", root.display()));
    }
    Ok(root)
}

struct Lock(#[allow(dead_code)] File);

/// One at a time starts or ends the screen `id`. Not to `wait` is an error while another does.
fn lock(id: &str, wait: bool) -> Result<Lock, String> {
    let path = root()?.join(format!("{id}.lock"));
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // SAFETY: the descriptor is open for as long as `file` lives.
    if unsafe { libc::flock(file.as_raw_fd(), if wait { libc::LOCK_EX } else { libc::LOCK_EX | libc::LOCK_NB }) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(Lock(file))
}

/// A command that outlives this process and whoever ends its process group.
fn detached(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    cmd
}

fn log_file(path: &Path) -> Result<(File, File), String> {
    let file = fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let other = file.try_clone().map_err(|e| e.to_string())?;
    Ok((file, other))
}

fn tail(path: &Path, max: u64) -> String {
    let mut out = Vec::new();
    if let Ok(mut f) = File::open(path) {
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
        let _ = f.take(max).read_to_end(&mut out);
    }
    String::from_utf8_lossy(&out).trim().to_string()
}

/// The screen `id`, if it runs.
pub fn find(id: &str) -> Option<Screen> {
    if !valid_id(id) {
        return None;
    }
    let dir = root().ok()?.join(id);
    let state: State = serde_json::from_slice(&fs::read(dir.join("state.json")).ok()?).ok()?;
    state.server.alive().then(|| Screen { id: id.to_string(), dir, state })
}

/// Every screen that runs.
pub fn all() -> Vec<Screen> {
    let mut out: Vec<Screen> = root().ok().and_then(|r| fs::read_dir(r).ok()).into_iter().flatten().flatten().filter_map(|e| find(e.file_name().to_str()?)).collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Notes a program in the screen's folder, to end with the screen.
fn note(dir: &Path, pid: u32) {
    if let Some(p) = Process::of(pid as i32) {
        let line = format!("{}\n", serde_json::to_string(&p).unwrap_or_default());
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir.join("programs")) {
            let _ = std::io::Write::write_all(&mut f, line.as_bytes());
        }
    }
}

/// Ends what's noted in a screen's folder, Xvfb last, and deletes the folder. Call it with the lock:
/// the folder may have become another screen's before.
fn clear(dir: &Path) {
    // Xvfb is the first (`start`).
    let noted: Vec<Process> = fs::read_to_string(dir.join("programs")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let (server, programs) = noted.split_at(noted.len().min(1));
    for group in [programs, server] {
        group.iter().for_each(|p| p.signal(libc::SIGTERM));
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until && group.iter().any(Process::group_alive) {
            std::thread::sleep(Duration::from_millis(20));
        }
        group.iter().for_each(|p| p.signal(libc::SIGKILL));
    }
    let _ = fs::remove_dir_all(dir);
}

/// The screen `id`, started for the pane `owner` if it doesn't run yet; `true` when it was.
pub fn open(id: &str, size: Option<(u32, u32)>, owner: Option<String>) -> Result<(Screen, bool), String> {
    if !valid_id(id) {
        return Err(format!("not a screen's name: {id}"));
    }
    let _lock = lock(id, true)?;
    if let Some(screen) = find(id) {
        screen.used();
        return Ok((screen, false));
    }
    let dir = root()?.join(id);
    // One that crashed, or whose start was cut off, left things running.
    clear(&dir);
    fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    match start(id, &dir, size.unwrap_or(DEFAULT_SIZE), owner) {
        Ok(screen) => Ok((screen, true)),
        Err(e) => {
            clear(&dir);
            Err(e)
        }
    }
}

fn start(id: &str, dir: &Path, (width, height): (u32, u32), owner: Option<String>) -> Result<Screen, String> {
    let cookie: [u8; 16] = rand::random();
    let auth = dir.join("Xauthority");
    let mut file = fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&auth).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut file, &xauthority(&cookie)).map_err(|e| e.to_string())?;
    let log = dir.join("xvfb.log");
    let mut server = detached("Xvfb")
        // It picks a free display and says which on its stdout.
        .args(["-displayfd", "1", "-screen", "0", &format!("{width}x{height}x24"), "-dpi", "96", "-noreset", "-nolisten", "tcp"])
        .arg("-auth").arg(&auth).arg("-fbdir").arg(dir)
        .stdout(Stdio::piped()).stderr(log_file(&log)?.0)
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "Xvfb isn't installed here (Debian, Ubuntu: apt-get install xvfb openbox)".to_string() } else { format!("Xvfb: {e}") })?;
    note(dir, server.id());
    let (tx, rx) = mpsc::channel();
    let stdout = server.stdout.take().expect("piped");
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let display = rx.recv_timeout(START).ok().and_then(|l| l.trim().parse::<u32>().ok());
    let process = Process::of(server.id() as i32);
    let (Some(display), Some(process)) = (display, process) else {
        // SAFETY: the group is Xvfb's own, which we just started and haven't waited for.
        unsafe { libc::kill(-(server.id() as i32), libc::SIGKILL) };
        let _ = server.wait();
        return Err(format!("Xvfb didn't start: {}", tail(&log, 600)));
    };
    reap(server);
    let state = State { display, server: process, cookie: cookie.iter().map(|b| format!("{b:02x}")).collect(), width, height, owner, spare: Vec::new() };
    let mut screen = Screen { id: id.to_string(), dir: dir.to_path_buf(), state };
    screen.window_manager();
    screen.state.spare = screen.connect()?.keymap()?.spare();
    // Last, whole at once: who finds it finds a screen that's ready.
    let write = || -> std::io::Result<()> {
        fs::write(dir.join("state.new"), serde_json::to_vec(&screen.state)?)?;
        fs::rename(dir.join("state.new"), dir.join("state.json"))
    };
    write().map_err(|e| e.to_string())?;
    screen.used();
    Ok(screen)
}

/// Waits for a child that outlives its caller, so it doesn't stay behind as a zombie.
fn reap(mut child: Child) {
    std::thread::spawn(move || child.wait());
}

impl Screen {
    pub fn size(&self) -> (u32, u32) {
        (self.state.width, self.state.height)
    }

    pub fn display(&self) -> String {
        format!(":{}", self.state.display)
    }

    /// Whether it still runs. Another one may have its name, and so its folder, by now.
    pub fn alive(&self) -> bool {
        self.state.server.alive()
    }

    /// Where a picture of it goes that nobody else on the machine may see.
    pub fn picture_file(&self) -> PathBuf {
        self.dir.join("shot.png")
    }

    /// What a program needs to show on this screen, and not on another one.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        vec![("DISPLAY", self.display()), ("XAUTHORITY", self.dir.join("Xauthority").display().to_string())]
    }

    /// Somebody uses or watches it (see [`tidy`]).
    pub fn used(&self) {
        let _ = fs::write(self.dir.join("used"), b"");
    }

    fn unused(&self) -> Duration {
        fs::metadata(self.dir.join("used")).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).unwrap_or_default()
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = detached(program);
        cmd.envs(self.env()).env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET");
        cmd
    }

    /// Without one, no window gets the keyboard and dialogs can't be moved. A screen still works for
    /// pictures and clicks if there's none.
    fn window_manager(&self) {
        let Ok((out, err)) = log_file(&self.dir.join("openbox.log")) else { return };
        let Ok(mut child) = self.command("openbox").stdout(out).stderr(err).spawn() else { return };
        note(&self.dir, child.id());
        let until = Instant::now() + START;
        while Instant::now() < until && matches!(child.try_wait(), Ok(None)) {
            if self.connect().is_ok_and(|x| x.managed()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        reap(child);
    }

    /// Starts `args` here, detached, and waits up to `wait` for its window. One argument with
    /// spaces is a shell's command line.
    pub fn run(&self, args: &[String], wait: Duration) -> Result<Started, String> {
        self.used();
        let x = self.connect()?;
        let before: Vec<u32> = x.windows()?.into_iter().map(|w| w.id).collect();
        let n = fs::read_dir(&self.dir).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("run-")).count());
        let log = self.dir.join(format!("run-{}.log", n + 1));
        let (out, err) = log_file(&log)?;
        let mut cmd = match args {
            [] => return Err("nothing to run".into()),
            [line] if line.contains(char::is_whitespace) => {
                let mut c = self.command("sh");
                c.args(["-c", line]);
                c
            }
            [program, rest @ ..] => {
                let mut c = self.command(program);
                c.args(rest);
                c
            }
        };
        // Toolkits that prefer Wayland or have no display of their own to go by.
        cmd.env("GDK_BACKEND", "x11").env("QT_QPA_PLATFORM", "xcb").env("ELECTRON_OZONE_PLATFORM_HINT", "x11");
        let mut child = cmd.stdout(out).stderr(err).spawn().map_err(|e| format!("{}: {e}", args[0]))?;
        note(&self.dir, child.id());
        let mut started = Started { pid: child.id(), log, window: None, ended: None };
        let until = Instant::now() + wait;
        // Some programs only start another one, whose window takes a moment longer.
        let mut late = None;
        while Instant::now() < late.unwrap_or(until).min(until) {
            started.window = x.windows()?.into_iter().find(|w| !before.contains(&w.id));
            if started.window.is_some() {
                break;
            }
            if started.ended.is_none()
                && let Ok(Some(status)) = child.try_wait()
            {
                started.ended = Some(status.code());
                if !status.success() {
                    break;
                }
                late = Some(Instant::now() + Duration::from_secs(3));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        reap(child);
        Ok(started)
    }

    /// What it shows now, with its pointer.
    pub fn picture(&self) -> Result<Pixels, String> {
        read_xwd(&fs::read(self.dir.join("Xvfb_screen0")).map_err(|_| "the screen has ended")?)
    }

    /// Waits until the picture hasn't changed for `still`, at most `most`, and returns it.
    pub fn settled(&self, still: Duration, most: Duration) -> Result<Pixels, String> {
        let begin = Instant::now();
        let (mut last, mut since) = (self.picture()?, Instant::now());
        while since.elapsed() < still && begin.elapsed() < most {
            std::thread::sleep(Duration::from_millis(40));
            let now = self.picture()?;
            if now != last {
                (last, since) = (now, Instant::now());
            }
        }
        Ok(last)
    }

    pub fn connect(&self) -> Result<X, String> {
        X::connect(self.state.display, &self.state.cookie, self.state.spare.clone())
    }
}

/// Its windows and its input.
pub struct X {
    conn: RustConnection,
    root: u32,
    spare: Vec<u8>,
    /// Which of `spare` is used next, so the ones used last keep theirs the longest.
    next: std::cell::Cell<Option<usize>>,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("the screen doesn't answer: {e}")
}

impl X {
    fn connect(display: u32, cookie: &str, spare: Vec<u8>) -> Result<Self, String> {
        let cookie: Vec<u8> = (0..cookie.len() / 2).filter_map(|i| u8::from_str_radix(cookie.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
        let stream = std::os::unix::net::UnixStream::connect(format!("/tmp/.X11-unix/X{display}")).map_err(err)?;
        let (stream, _) = DefaultStream::from_unix_stream(stream).map_err(err)?;
        let conn = RustConnection::connect_to_stream_with_auth_info(stream, 0, b"MIT-MAGIC-COOKIE-1".to_vec(), cookie).map_err(err)?;
        let root = conn.setup().roots.first().ok_or("the screen has no root window")?.root;
        Ok(Self { conn, root, spare, next: Default::default() })
    }

    fn atom(&self, name: &str) -> Result<u32, String> {
        Ok(self.conn.intern_atom(false, name.as_bytes()).map_err(err)?.reply().map_err(err)?.atom)
    }

    fn property(&self, window: u32, name: u32) -> Result<Vec<u8>, String> {
        Ok(self.conn.get_property(false, window, name, AtomEnum::ANY, 0, 4096).map_err(err)?.reply().map_err(err)?.value)
    }

    /// Whether a window manager took over.
    fn managed(&self) -> bool {
        self.atom("_NET_SUPPORTING_WM_CHECK").and_then(|a| self.property(self.root, a)).is_ok_and(|v| !v.is_empty())
    }

    /// The programs' windows, oldest first.
    pub fn windows(&self) -> Result<Vec<Window>, String> {
        let ids: Vec<u32> = if self.managed() {
            let list = self.atom("_NET_CLIENT_LIST")?;
            self.property(self.root, list)?.chunks_exact(4).map(|b| u32::from_ne_bytes(b.try_into().unwrap())).collect()
        } else {
            self.conn.query_tree(self.root).map_err(err)?.reply().map_err(err)?.children
        };
        let name = self.atom("_NET_WM_NAME")?;
        let mut out = Vec::new();
        for id in ids {
            // One can close meanwhile.
            let Some(window) = (|| {
                let shown = self.conn.get_window_attributes(id).ok()?.reply().ok()?.map_state == x11rb::protocol::xproto::MapState::VIEWABLE;
                let size = self.conn.get_geometry(id).ok()?.reply().ok()?;
                let at = self.conn.translate_coordinates(id, self.root, 0, 0).ok()?.reply().ok()?;
                let title = [name, AtomEnum::WM_NAME.into()].into_iter().find_map(|a| self.property(id, a).ok().filter(|t| !t.is_empty())).unwrap_or_default();
                shown.then(|| Window { id, title: String::from_utf8_lossy(&title).into_owned(), x: at.dst_x.into(), y: at.dst_y.into(), width: size.width.into(), height: size.height.into() })
            })() else { continue };
            out.push(window);
        }
        Ok(out)
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), String> {
        self.conn.xtest_fake_input(kind, detail, 0, self.root, x, y, 0).map_err(err)?;
        Ok(())
    }

    /// Until the server has done everything asked so far.
    pub fn sync(&self) -> Result<(), String> {
        self.conn.get_input_focus().map_err(err)?.reply().map_err(err)?;
        Ok(())
    }

    pub fn pointer(&self, x: i32, y: i32) -> Result<(), String> {
        self.fake(6, 0, x.clamp(0, i16::MAX.into()) as i16, y.clamp(0, i16::MAX.into()) as i16)?;
        self.sync()
    }

    /// 1 left, 2 middle, 3 right.
    pub fn button(&self, button: u8, down: bool) -> Result<(), String> {
        self.fake(if down { 4 } else { 5 }, button, 0, 0)?;
        self.sync()
    }

    pub fn click(&self, button: u8, times: u32) -> Result<(), String> {
        for _ in 0..times {
            self.button(button, true)?;
            self.button(button, false)?;
        }
        Ok(())
    }

    /// Wheel notches: positive is right and up.
    pub fn scroll(&self, h: i32, v: i32) -> Result<(), String> {
        self.click(if v > 0 { 4 } else { 5 }, v.unsigned_abs().min(50))?;
        self.click(if h > 0 { 7 } else { 6 }, h.unsigned_abs().min(50))
    }

    fn keymap(&self) -> Result<Keymap, String> {
        let (first, last) = (self.conn.setup().min_keycode, self.conn.setup().max_keycode);
        let map = self.conn.get_keyboard_mapping(first, last - first + 1).map_err(err)?.reply().map_err(err)?;
        Ok(Keymap { first, per_key: map.keysyms_per_keycode.into(), syms: map.keysyms })
    }

    fn press(&self, code: u8, held: &[u8]) -> Result<(), String> {
        for h in held {
            self.fake(2, *h, 0, 0)?;
        }
        self.fake(2, code, 0, 0)?;
        self.fake(3, code, 0, 0)?;
        for h in held.iter().rev() {
            self.fake(3, *h, 0, 0)?;
        }
        self.sync()
    }

    /// Presses the keys for `syms` one after another, each with `held` down.
    fn keys(&self, held: &[u32], syms: &[u32]) -> Result<(), String> {
        let mut map = self.keymap()?;
        let code_of = |map: &Keymap, sym: u32| map.find(sym).map(|(code, _)| code).ok_or("the screen's keyboard lacks a modifier");
        let held = held.iter().map(|s| code_of(&map, *s)).collect::<Result<Vec<u8>, _>>()?;
        let shift = code_of(&map, 0xffe1)?;
        let spare = &self.spare;
        for (i, sym) in syms.iter().enumerate() {
            if map.find(*sym).is_none() {
                // What the keyboard lacks goes on keys that have nothing, as many at once as there are,
                // since programs need a moment to learn of it.
                if spare.is_empty() {
                    return Err("the screen's keyboard has no free key for this character".into());
                }
                let empty = map.spare();
                let from = self.next.get().or_else(|| spare.iter().position(|code| empty.contains(code))).unwrap_or(0);
                let mut missing: Vec<u32> = Vec::new();
                for s in &syms[i..] {
                    if map.find(*s).is_none() && !missing.contains(s) && missing.len() < spare.len() {
                        missing.push(*s);
                    }
                }
                let codes: Vec<u8> = (0..missing.len()).map(|n| spare[(from + n) % spare.len()]).collect();
                self.next.set(Some((from + missing.len()) % spare.len()));
                if codes.iter().any(|code| !empty.contains(code)) {
                    // A program may still have to read what was typed with the key's last character.
                    std::thread::sleep(Duration::from_millis(80));
                }
                for (code, s) in codes.iter().zip(&missing) {
                    self.conn.change_keyboard_mapping(1, *code, 2, &[*s, *s]).map_err(err)?;
                }
                self.sync()?;
                std::thread::sleep(Duration::from_millis(80));
                map = self.keymap()?;
            }
            let (code, shifted) = map.find(*sym).ok_or("the screen's keyboard has no key for this character")?;
            let mut down = held.clone();
            if shifted && !down.contains(&shift) {
                down.push(shift);
            }
            self.press(code, &down)?;
        }
        Ok(())
    }

    pub fn text(&self, text: &str) -> Result<(), String> {
        let text = text.replace("\r\n", "\n");
        self.keys(&[], &text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')).map(char_keysym).collect::<Vec<_>>())
    }

    pub fn chord(&self, chord: &str) -> Result<(), String> {
        let (held, key) = parse_chord(chord)?;
        self.keys(&held, &[key])
    }
}

// ---- for paired desktops ----

type PaneOf = Box<dyn Fn(&str) -> (Pane, Option<String>) + Send + Sync>;
static PANES: OnceLock<PaneOf> = OnceLock::new();

/// How the daemon says what a screen's pane is doing, and its name.
pub fn set_panes(of: impl Fn(&str) -> (Pane, Option<String>) + Send + Sync + 'static) {
    let _ = PANES.set(Box::new(of));
}

/// `[{id, name?, width, height, window?}]`, `window` being the newest one's title.
pub fn list() -> Value {
    all().into_iter().map(|s| {
        let window = s.connect().and_then(|x| x.windows()).ok().and_then(|w| w.last().map(|w| w.title.clone())).filter(|t| !t.is_empty());
        // An agent's further screens have its name and their own.
        let name = PANES.get().and_then(|of| of(s.state.owner.as_deref()?).1).map(|n| if s.state.owner.as_ref() == Some(&s.id) { n } else { format!("{n} · {}", s.id) });
        json!({"id": s.id, "name": name, "width": s.state.width, "height": s.state.height, "window": window})
    }).collect()
}

/// Ends the screen `id` and what runs on it; whether there was one.
pub fn stop(id: &str) -> Result<bool, String> {
    if !valid_id(id) {
        return Err(format!("not a screen's name: {id}"));
    }
    let _lock = lock(id, true)?;
    let ran = find(id).is_some();
    clear(&root()?.join(id));
    Ok(ran)
}

/// Ends the screens nobody needs, and what's left of crashed ones. The daemon calls it now and then.
pub fn tidy() {
    let Some(of) = PANES.get() else { return };
    let Ok(root) = root() else { return };
    let ids: Vec<String> = fs::read_dir(&root).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|id| valid_id(id)).collect();
    for id in ids {
        // One that's just starting or ending is looked at next time.
        let Ok(_lock) = lock(&id, false) else { continue };
        let ends = find(&id).is_none_or(|s| ends(s.state.owner.as_deref().map_or(Pane::Idle, |o| of(o).0), s.unused()));
        if ends {
            eprintln!("screens: {id} ends, nobody uses it");
            clear(&root.join(&id));
        }
    }
}

/// Applies what a watching desktop sends (`device.call input`) until it's gone.
pub fn apply_input(screen: &Screen, rx: &mpsc::Receiver<Value>) {
    let mut x = None;
    let (mut h, mut v) = (0.0, 0.0);
    let mut held: Option<u8> = None;
    while let Ok(msg) = rx.recv() {
        if x.is_none() {
            x = screen.connect().ok();
        }
        let Some(conn) = &x else { continue };
        if let Err(e) = apply(conn, screen.size(), &msg, (&mut h, &mut v), &mut held) {
            eprintln!("screens: input failed: {e}");
            x = None;
        }
    }
    // It left with a button down.
    if let (Some(x), Some(button)) = (&x, held) {
        let _ = x.button(button, false);
    }
}

fn apply(x: &X, (width, height): (u32, u32), msg: &Value, rest: (&mut f32, &mut f32), held: &mut Option<u8>) -> Result<(), String> {
    let text = |key: &str| msg[key].as_str().unwrap_or_default();
    let at = |key: &str, size: u32| ((msg[key].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) * f64::from(size)) as i32).min(size as i32 - 1);
    let go = || x.pointer(at("x", width), at("y", height));
    match text("kind") {
        // The pointer without a button: menus and tooltips follow it.
        "move" => go(),
        "touch" => {
            go()?;
            let button = match text("button") {
                "right" => 3,
                "middle" => 2,
                _ => 1,
            };
            match text("action") {
                "down" => {
                    if let Some(old) = held.replace(button) {
                        x.button(old, false)?;
                    }
                    x.button(button, true)
                }
                "up" => held.take().map_or(Ok(()), |b| x.button(b, false)),
                _ => Ok(()),
            }
        }
        "scroll" => {
            go()?;
            let part = |key: &str| msg[key].as_f64().unwrap_or(0.0) as f32;
            x.scroll(notches(rest.0, part("h")), notches(rest.1, part("v")))
        }
        "text" => x.text(text("text")),
        // A key nobody knows is no reason to connect anew.
        "key" if parse_chord(text("key")).is_ok() => x.chord(text("key")),
        _ => Ok(()),
    }
}
