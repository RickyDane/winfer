//! The app's side: starting the helper so it is its own responsible process for macOS privacy,
//! handing it the per-launch secret, and talking to it.
//!
//! macOS attributes a process's privacy permissions (TCC) to its *responsible* process, which a
//! child inherits from its parent: everything winfer starts (shells, agents) runs with winfer's
//! permissions. The helper is started with `posix_spawn` and
//! `responsibility_spawnattrs_setdisclaim`, as terminals start their shells, so it answers for
//! itself: its permissions are its own and nothing winfer starts gets them. It inherits only
//! stdin (the secret, and its EOF when winfer goes), stdout (its "ready" line) and stderr.
//!
//! Being its own responsible process isn't enough: macOS's privacy service (tccd) attributes an
//! executable anywhere inside an app bundle to the outermost app ("BUNDLE_ATTRIBUTION … resolves
//! to attributed bundle: winfer.app"), so Screen Recording and Calendars would be asked for,
//! granted and listed as winfer's. The helper's signed bundle is therefore copied unchanged to a
//! private folder in its data folder (on the internal disk, which also keeps a winfer run from an
//! external volume working) and started from there, told which app to take requests from.

//!
//! Unix only: elsewhere there is no helper, and starting or reaching one says so.

#[cfg(unix)]
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::fd::FromRawFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use winfer_core::jarvis_policy::{GrantId, ProposedAction};

#[cfg(unix)]
use crate::peer::new_secret;
#[cfg(unix)]
use crate::proto::PROTOCOL;
use crate::proto::{Request, Response, TurnInfo, UiRequest, read_frame, write_frame};
#[cfg(unix)]
use crate::server::SOCKET;

/// How long a request may take.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the helper may take to come up.
pub const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Where the helper runs from and keeps its things.
#[derive(Clone, Debug)]
pub struct Launch {
    pub exe: PathBuf,
    /// The socket's private folder.
    pub runtime_dir: PathBuf,
    /// Where the helper keeps the never-touch list.
    pub data_dir: PathBuf,
}

#[cfg(unix)]
/// The identity (device, inode) of the socket's folder and of the socket, taken when the helper
/// said it listens. A process running as the user could otherwise swap the folder (or the
/// socket in it) for its own and receive the secret and the user's answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    dir: (u64, u64),
    socket: (u64, u64),
}

#[cfg(unix)]
/// The socket's folder and socket as they are now, if they are safe: a real folder (not a
/// symlink) owned by us with mode 0700, and a socket owned by us that nobody else can open.
pub fn place_of(socket: &Path) -> Result<Place, String> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let me = unsafe { libc::geteuid() };
    let dir = socket.parent().ok_or("the socket has no folder")?;
    let d = std::fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !d.file_type().is_dir() {
        return Err(format!("{} isn't a folder (a link?)", dir.display()));
    }
    if d.uid() != me {
        return Err(format!("{} belongs to another user", dir.display()));
    }
    if d.mode() & 0o777 != 0o700 {
        return Err(format!("{} isn't private (mode {:o})", dir.display(), d.mode() & 0o777));
    }
    let s = std::fs::symlink_metadata(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    if !s.file_type().is_socket() {
        return Err(format!("{} isn't a socket", socket.display()));
    }
    if s.uid() != me || s.mode() & 0o077 != 0 {
        return Err(format!("{} isn't private", socket.display()));
    }
    Ok(Place { dir: (d.dev(), d.ino()), socket: (s.dev(), s.ino()) })
}

#[cfg(unix)]
/// Whether the socket is still the one the helper made.
pub fn check_place(expected: &Place, socket: &Path) -> Result<(), String> {
    let now = place_of(socket)?;
    if now.dir != expected.dir {
        return Err("the desktop helper's folder was replaced".into());
    }
    if now.socket != expected.socket {
        return Err("the desktop helper's socket was replaced".into());
    }
    Ok(())
}

/// The pid at the other end of a connected Unix socket.
#[cfg(target_os = "macos")]
pub fn peer_pid(stream: &UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    let rc = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&raw mut pid).cast(), &mut len) };
    (rc == 0).then_some(pid)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn peer_pid(_: &UnixStream) -> Option<i32> {
    None
}

#[cfg(unix)]
/// A running helper.
pub struct HelperProcess {
    pid: libc::pid_t,
    /// Open while winfer is: the helper quits on its EOF.
    _stdin: File,
    secret: String,
    socket: PathBuf,
    /// Started as its own responsible process.
    pub disclaimed: bool,
    exited: bool,
    place: Option<Place>,
    /// How it ended (a `waitpid` status), once reaped.
    status: Option<i32>,
}

#[cfg(unix)]
type DisclaimFn = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int;

#[cfg(unix)]
/// `responsibility_spawnattrs_setdisclaim` (libsystem, private but stable since macOS 10.14 and
/// used by terminals and debuggers).
fn disclaim_fn() -> Option<DisclaimFn> {
    #[cfg(target_os = "macos")]
    unsafe {
        let f = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_spawnattrs_setdisclaim".as_ptr());
        (!f.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, DisclaimFn>(f))
    }
    #[cfg(not(target_os = "macos"))]
    None
}

#[cfg(unix)]
fn cstr(s: &std::ffi::OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(s.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))
}

#[cfg(unix)]
fn pipe() -> io::Result<(libc::c_int, libc::c_int)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    for fd in fds {
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    Ok((fds[0], fds[1]))
}

#[cfg(unix)]
/// A spawned child: its pid, stdin, stdout and stderr, and whether it disclaimed.
struct Spawned {
    pid: libc::pid_t,
    stdin: File,
    stdout: File,
    stderr: File,
    disclaimed: bool,
}

#[cfg(unix)]
/// Spawns `exe args` with stdin, stdout and stderr piped, nothing else inherited, and (where it
/// can) as its own responsible process.
fn spawn(exe: &Path, args: &[&std::ffi::OsStr], disclaim: bool) -> io::Result<Spawned> {
    let (in_r, in_w) = pipe()?;
    let (out_r, out_w) = pipe()?;
    let (err_r, err_w) = pipe()?;
    let close = |fds: &[libc::c_int]| fds.iter().for_each(|fd| unsafe { libc::close(*fd); });
    let path = cstr(exe.as_os_str())?;
    let mut argv_c = vec![path.clone()];
    for a in args {
        argv_c.push(cstr(a)?);
    }
    let mut argv: Vec<*mut libc::c_char> = argv_c.iter().map(|a| a.as_ptr() as *mut _).collect();
    argv.push(std::ptr::null_mut());
    // A small, clean environment: nothing of the app's (tokens, agent settings) leaks in.
    let env_c: Vec<std::ffi::CString> = ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "PATH"]
        .iter()
        .filter_map(|k| std::env::var_os(k).map(|v| (k, v)))
        .filter_map(|(k, v)| std::ffi::CString::new(format!("{k}={}", v.to_string_lossy())).ok())
        .collect();
    let mut envp: Vec<*mut libc::c_char> = env_c.iter().map(|e| e.as_ptr() as *mut _).collect();
    envp.push(std::ptr::null_mut());
    unsafe {
        let mut fa: libc::posix_spawn_file_actions_t = std::mem::zeroed();
        let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
        libc::posix_spawn_file_actions_init(&mut fa);
        libc::posix_spawnattr_init(&mut attr);
        libc::posix_spawn_file_actions_adddup2(&mut fa, in_r, 0);
        libc::posix_spawn_file_actions_adddup2(&mut fa, out_w, 1);
        libc::posix_spawn_file_actions_adddup2(&mut fa, err_w, 2);
        // Every other descriptor of winfer's (terminals, sockets) stays behind.
        #[cfg(target_os = "macos")]
        libc::posix_spawnattr_setflags(&mut attr, libc::POSIX_SPAWN_CLOEXEC_DEFAULT as libc::c_short);
        let disclaimed = match disclaim_fn().filter(|_| disclaim) {
            Some(f) => f(&mut attr, 1) == 0,
            None => false,
        };
        let mut pid: libc::pid_t = 0;
        let rc = libc::posix_spawn(&mut pid, path.as_ptr(), &fa, &attr, argv.as_ptr(), envp.as_ptr());
        libc::posix_spawn_file_actions_destroy(&mut fa);
        libc::posix_spawnattr_destroy(&mut attr);
        close(&[in_r, out_w, err_w]);
        if rc != 0 {
            close(&[in_w, out_r, err_r]);
            return Err(io::Error::from_raw_os_error(rc));
        }
        Ok(Spawned { pid, stdin: File::from_raw_fd(in_w), stdout: File::from_raw_fd(out_r), stderr: File::from_raw_fd(err_r), disclaimed })
    }
}

#[cfg(unix)]
impl HelperProcess {
    /// Starts the helper and waits for it to listen.
    pub fn start(launch: &Launch) -> io::Result<Self> {
        Self::start_with(launch, true)
    }

    /// [`Self::start`]; `disclaim`: as its own responsible process (tests can say no).
    pub fn start_with(launch: &Launch, disclaim: bool) -> io::Result<Self> {
        // The app it was shipped in: whose signature it checks callers against once copied out.
        let app = crate::containing_app(&launch.exe);
        let exe = runnable(launch, disclaim)?;
        let launch = &Launch { exe, ..launch.clone() };
        let mut args = vec![std::ffi::OsStr::new("--runtime-dir"), launch.runtime_dir.as_os_str(), std::ffi::OsStr::new("--data-dir"), launch.data_dir.as_os_str()];
        if let Some(app) = app.as_ref().filter(|_| crate::containing_app(&launch.exe).is_none()) {
            args.extend([std::ffi::OsStr::new("--app"), app.as_os_str()]);
        }
        let Spawned { pid, mut stdin, stdout, stderr, disclaimed } = spawn(&launch.exe, &args, disclaim)
            .map_err(|e| io::Error::new(e.kind(), format!("couldn't start {}: {e}", launch.exe.display())))?;
        let secret = new_secret();
        let mut this = Self { pid, _stdin: stdin.try_clone()?, secret: secret.clone(), socket: launch.runtime_dir.join(SOCKET), disclaimed, exited: false, place: None, status: None };
        // What it says on stderr: passed on to ours, and the last lines kept for the error.
        let said = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        {
            let said = said.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    eprintln!("{line}");
                    let mut s = said.lock().unwrap_or_else(|p| p.into_inner());
                    if s.len() >= 8 {
                        s.remove(0);
                    }
                    s.push(line);
                }
            });
        }
        // A helper that quit already can't take the secret: that's no reason to fail here.
        let _ = writeln!(stdin, "{secret}").and_then(|_| stdin.flush());
        // "ready" on stdout once it listens; read on a thread to bound the wait.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let ok = BufReader::new(stdout).read_line(&mut line).is_ok() && line.trim() == "ready";
            let _ = tx.send(ok);
        });
        let ready = rx.recv_timeout(START_TIMEOUT);
        if ready == Ok(true) {
            return match place_of(&this.socket) {
                Ok(p) => {
                    this.place = Some(p);
                    Ok(this)
                }
                Err(e) => {
                    this.stop();
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, e))
                }
            };
        }
        let timed_out = ready.is_err();
        // Why: how it ended (or that it hung), and what it said.
        let ended = if timed_out { None } else { this.wait_briefly() };
        this.stop();
        let ended = ended.or(this.status);
        std::thread::sleep(Duration::from_millis(50));
        let said = said.lock().unwrap_or_else(|p| p.into_inner()).join(" / ");
        Err(io::Error::other(start_error(&launch.exe, timed_out, ended, &said)))
    }

    /// The exit status if it ends within a moment.
    fn wait_briefly(&mut self) -> Option<i32> {
        for _ in 0..40 {
            if !self.alive() {
                return self.status;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        None
    }

    pub fn pid(&self) -> u32 {
        self.pid as u32
    }

    /// Whether it still runs (reaps it once it ended).
    pub fn alive(&mut self) -> bool {
        if self.exited {
            return false;
        }
        let mut status = 0;
        let r = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
        if r == self.pid {
            self.status = Some(status);
        }
        if r == self.pid || r < 0 {
            self.exited = true;
        }
        !self.exited
    }

    /// A new authenticated connection: to the socket the helper made, served by the helper
    /// itself (checked before the secret goes out).
    pub fn connect(&self) -> io::Result<Connection> {
        let denied = |e: String| io::Error::new(io::ErrorKind::PermissionDenied, e);
        let place = self.place.as_ref().ok_or_else(|| denied("the desktop helper's socket wasn't checked".into()))?;
        check_place(place, &self.socket).map_err(denied)?;
        Connection::open_to(&self.socket, &self.secret, Some(self.pid))
    }

    pub fn stop(&mut self) {
        if self.alive() {
            unsafe { libc::kill(self.pid, libc::SIGTERM) };
            let mut status = 0;
            for _ in 0..20 {
                let r = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
                if r == self.pid {
                    self.status.get_or_insert(status);
                }
                if r != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            self.exited = true;
        }
    }
}

#[cfg(unix)]
impl Drop for HelperProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(unix)]
/// Where to start the helper from, as its own responsible process (`disclaim`; otherwise in
/// place). A helper shipped inside winfer.app runs from a copy of its signed bundle in the data
/// folder's private `bin` (see the module's comment). A helper bundle elsewhere (that copy) runs
/// in place. A dev build's bare executable is copied there too: on a protected location (an
/// external volume, Desktop, Documents, Downloads) dyld's open of its own executable would
/// otherwise wait forever for an access prompt it can't show.
pub fn runnable(launch: &Launch, disclaim: bool) -> io::Result<PathBuf> {
    if !disclaim {
        return Ok(launch.exe.clone());
    }
    let bin = launch.data_dir.join("bin");
    match crate::helper_bundle(&launch.exe) {
        Some(bundle) if crate::containing_app(&launch.exe).is_some() => {
            let staged = stage_bundle(&bundle, &bin)?;
            let rel = launch.exe.strip_prefix(&bundle).map_err(|_| io::Error::other("the helper isn't in its bundle"))?;
            Ok(staged.join(rel))
        }
        Some(_) => Ok(launch.exe.clone()),
        None => stage(&launch.exe, &bin),
    }
}

/// The copy of the helper's bundle a helper shipped in winfer.app runs from (see [`runnable`]);
/// `None` for a bare dev build. It's what the user adds in System Settings → Screen Recording,
/// which macOS doesn't list by itself.
pub fn staged_bundle(launch: &Launch) -> Option<PathBuf> {
    crate::containing_app(&launch.exe)?;
    Some(launch.data_dir.join("bin").join(crate::HELPER_APP))
}

#[cfg(unix)]
/// Copies the helper bundle `src` into `dir` (made private) as it is, byte for byte (its code
/// signature stays valid), unless an identical copy is there; returns the copy.
pub fn stage_bundle(src: &Path, dir: &Path) -> io::Result<PathBuf> {
    crate::service::create_private_dir(dir)?;
    let name = src.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the helper bundle has no name"))?;
    let dst = dir.join(name);
    if same_tree(src, &dst).unwrap_or(false) {
        return Ok(dst);
    }
    let tmp = dir.join(format!(".{}.{}", name.to_string_lossy(), std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_tree(src, &tmp).map_err(|e| io::Error::new(e.kind(), format!("couldn't copy {} to {}: {e}", src.display(), dir.display())))?;
    if dst.exists() {
        std::fs::remove_dir_all(&dst)?;
    }
    std::fs::rename(&tmp, &dst)?;
    Ok(dst)
}

#[cfg(unix)]
/// The entries of `dir` (sorted by name).
fn entries(dir: &Path) -> io::Result<Vec<std::fs::DirEntry>> {
    let mut v = std::fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    v.sort_by_key(std::fs::DirEntry::file_name);
    Ok(v)
}

#[cfg(unix)]
/// Whether `b` holds exactly what `a` does (names, kinds, contents, modes, link targets).
fn same_tree(a: &Path, b: &Path) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    let (ma, mb) = (std::fs::symlink_metadata(a)?, std::fs::symlink_metadata(b)?);
    if ma.file_type() != mb.file_type() {
        return Ok(false);
    }
    if ma.file_type().is_symlink() {
        return Ok(std::fs::read_link(a)? == std::fs::read_link(b)?);
    }
    if ma.is_file() {
        return Ok(ma.len() == mb.len() && ma.permissions().mode() & 0o777 == mb.permissions().mode() & 0o777 && std::fs::read(a)? == std::fs::read(b)?);
    }
    let (ea, eb) = (entries(a)?, entries(b)?);
    if ea.len() != eb.len() {
        return Ok(false);
    }
    for (x, y) in ea.iter().zip(&eb) {
        if x.file_name() != y.file_name() || !same_tree(&x.path(), &y.path())? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(unix)]
/// Copies the tree `src` to `dst` (new): folders, files with their modes, symlinks as links.
fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        return std::os::unix::fs::symlink(std::fs::read_link(src)?, dst);
    }
    if meta.is_file() {
        std::fs::copy(src, dst)?;
        return Ok(());
    }
    std::fs::create_dir(dst)?;
    for e in entries(src)? {
        copy_tree(&e.path(), &dst.join(e.file_name()))?;
    }
    std::fs::set_permissions(dst, meta.permissions())
}

#[cfg(unix)]
/// Runs `exe args` to its end as its own responsible process (where macOS lets it), its stdout and
/// stderr copied to ours; its exit code, and whether it disclaimed. For `--self-test`, so the
/// permissions checked are the helper's and not the terminal's.
pub fn run_disclaimed(exe: &Path, args: &[&std::ffi::OsStr]) -> io::Result<(i32, bool)> {
    let Spawned { pid, stdin, mut stdout, mut stderr, disclaimed } = spawn(exe, args, true)?;
    drop(stdin);
    let err = std::thread::spawn(move || {
        let _ = io::copy(&mut stderr, &mut io::stderr());
    });
    let _ = io::copy(&mut stdout, &mut io::stdout());
    let _ = err.join();
    let mut status = 0;
    if unsafe { libc::waitpid(pid, &mut status, 0) } != pid {
        return Err(io::Error::last_os_error());
    }
    let code = if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 128 + libc::WTERMSIG(status) };
    Ok((code, disclaimed))
}

#[cfg(unix)]
/// Copies `exe` into `dir` (made private) unless an identical copy is there; returns the copy.
pub fn stage(exe: &Path, dir: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    crate::service::create_private_dir(dir)?;
    let name = exe.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the helper has no file name"))?;
    let dst = dir.join(name);
    let src = std::fs::read(exe).map_err(|e| io::Error::new(e.kind(), format!("couldn't read {}: {e}", exe.display())))?;
    if std::fs::read(&dst).is_ok_and(|have| have == src) {
        return Ok(dst);
    }
    let tmp = dir.join(format!(".{}.{}", name.to_string_lossy(), std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&tmp, &src)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700))?;
    std::fs::rename(&tmp, &dst)?;
    Ok(dst)
}

#[cfg(unix)]
/// Why the helper at `exe` didn't come up, for the user: hung or ended (and how), and what it
/// said on stderr.
pub fn start_error(exe: &Path, timed_out: bool, status: Option<i32>, said: &str) -> String {
    let how = match status {
        _ if timed_out => format!("it didn't say it was ready within {} s", START_TIMEOUT.as_secs()),
        Some(st) if libc::WIFEXITED(st) => format!("it exited with status {}", libc::WEXITSTATUS(st)),
        Some(st) if libc::WIFSIGNALED(st) => {
            let sig = libc::WTERMSIG(st);
            let name = match sig {
                libc::SIGKILL => " (SIGKILL: macOS refused to run it, e.g. its code signature)",
                libc::SIGABRT => " (SIGABRT)",
                libc::SIGSEGV => " (SIGSEGV)",
                _ => "",
            };
            format!("it was killed by signal {sig}{name}")
        }
        _ => "it ended".to_string(),
    };
    let said = said.trim();
    let said = if said.is_empty() { String::new() } else { format!("; it said: {said}") };
    let hint = if timed_out && said.is_empty() && exe.starts_with("/Volumes") {
        " (on an external volume macOS asks the helper itself for access to it: allow it, or run winfer from the internal disk)"
    } else {
        ""
    };
    format!("the desktop helper ({}) didn't start: {how}{said}{hint}", exe.display())
}

/// An authenticated connection. Requests go through [`ToolPort`] (what tool calls may ask) or
/// [`UiPort`] (what only the user's hand in winfer's UI may ask).
pub struct Connection {
    stream: Stream,
}

#[cfg(unix)]
type Stream = UnixStream;
/// Never connected: without the helper no [`Connection`] is made.
#[cfg(not(unix))]
type Stream = std::io::Cursor<Vec<u8>>;

/// What starting or reaching the helper says where there is none.
#[cfg(not(unix))]
pub const UNSUPPORTED: &str = "the desktop helper is not available on this platform";

#[cfg(not(unix))]
fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, UNSUPPORTED)
}

/// No helper runs here: [`HelperProcess::start`] always fails.
#[cfg(not(unix))]
pub struct HelperProcess {
    pub disclaimed: bool,
}

#[cfg(not(unix))]
impl HelperProcess {
    pub fn start(_: &Launch) -> io::Result<Self> {
        Err(unsupported())
    }
    pub fn start_with(_: &Launch, _: bool) -> io::Result<Self> {
        Err(unsupported())
    }
    pub fn pid(&self) -> u32 {
        0
    }
    pub fn alive(&mut self) -> bool {
        false
    }
    pub fn connect(&self) -> io::Result<Connection> {
        Err(unsupported())
    }
    pub fn stop(&mut self) {}
}

impl Connection {
    #[cfg(not(unix))]
    pub fn open(_: &std::path::Path, _: &str) -> io::Result<Self> {
        Err(unsupported())
    }

    #[cfg(unix)]
    pub fn open(socket: &Path, secret: &str) -> io::Result<Self> {
        Self::open_to(socket, secret, None)
    }

    #[cfg(unix)]
    /// [`Self::open`], refusing a server that isn't process `server` (where that can be read).
    pub fn open_to(socket: &Path, secret: &str, server: Option<i32>) -> io::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        if let (Some(want), Some(got)) = (server, peer_pid(&stream))
            && want != got
        {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("the socket is served by pid {got}, not the desktop helper")));
        }
        stream.set_read_timeout(Some(CALL_TIMEOUT))?;
        stream.set_write_timeout(Some(CALL_TIMEOUT))?;
        let mut c = Self { stream };
        match c.call(&Request::Hello { secret: secret.to_string(), protocol: PROTOCOL })? {
            Response::Welcome { .. } => Ok(c),
            Response::Error { message } => Err(io::Error::new(io::ErrorKind::PermissionDenied, message)),
            other => Err(io::Error::other(format!("unexpected answer {other:?}"))),
        }
    }

    fn call(&mut self, req: &Request) -> io::Result<Response> {
        write_frame(&mut self.stream, req)?;
        read_frame(&mut self.stream)?.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "the desktop helper hung up"))
    }

    /// For the conductor's tool path: reads, checks and performs. It can't produce UI requests.
    pub fn tool(&mut self) -> ToolPort<'_> {
        ToolPort(self)
    }

    /// For winfer's own UI (settings, confirmation cards): answers and list changes.
    pub fn ui(&mut self) -> UiPort<'_> {
        UiPort(self)
    }
}

pub struct ToolPort<'a>(&'a mut Connection);

impl ToolPort<'_> {
    pub fn status(&mut self) -> io::Result<Response> {
        self.0.call(&Request::Status)
    }
    /// The calendar's events overlapping `from`…`to` (Unix milliseconds).
    pub fn calendar_events(&mut self, from: i64, to: i64) -> io::Result<Response> {
        self.0.call(&Request::CalendarEvents { from, to })
    }
    pub fn never_touch(&mut self) -> io::Result<Response> {
        self.0.call(&Request::NeverTouch)
    }
    pub fn log(&mut self, limit: usize) -> io::Result<Response> {
        self.0.call(&Request::Log { limit })
    }
    pub fn check(&mut self, action: ProposedAction, turn: TurnInfo) -> io::Result<Response> {
        self.0.call(&Request::Check { action, turn })
    }
    pub fn perform(&mut self, action: ProposedAction, turn: TurnInfo, grant: Option<GrantId>) -> io::Result<Response> {
        self.0.call(&Request::Perform { action, turn, grant })
    }
    /// Where an allowed computer action will land (for the overlay).
    pub fn locate(&mut self, action: ProposedAction) -> io::Result<Response> {
        self.0.call(&Request::Locate { action })
    }
}

pub struct UiPort<'a>(&'a mut Connection);

impl UiPort<'_> {
    pub fn send(&mut self, req: UiRequest) -> io::Result<Response> {
        self.0.call(&Request::Ui(req))
    }
    pub fn status(&mut self) -> io::Result<Response> {
        self.0.call(&Request::Status)
    }
    pub fn never_touch(&mut self) -> io::Result<Response> {
        self.0.call(&Request::NeverTouch)
    }
    pub fn log(&mut self, limit: usize) -> io::Result<Response> {
        self.0.call(&Request::Log { limit })
    }
    /// Observation's look; only the app's own observer asks (no tool path has this).
    pub fn observe(&mut self, text: bool, sharing: bool) -> io::Result<Response> {
        self.0.call(&Request::Observe { text, sharing })
    }
}

#[cfg(all(test, unix))]
mod start_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn start_errors_say_why() {
        let exe = Path::new("/x/winfer-desktop-helper");
        assert!(start_error(exe, true, None, "").contains("didn't say it was ready within 5 s"));
        let exited = 3 << 8;
        assert!(start_error(exe, false, Some(exited), "can't listen in /x: denied").ends_with("it exited with status 3; it said: can't listen in /x: denied"));
        assert!(start_error(exe, false, Some(libc::SIGKILL), "").contains("signal 9 (SIGKILL"));
        assert!(start_error(Path::new("/Volumes/Ext/h"), true, None, "").contains("external volume"));
    }

    #[test]
    fn dev_helpers_and_shipped_bundles_are_staged() {
        let root = PathBuf::from(format!("/tmp/wdh stage ({})", rand::random::<u32>()));
        let src_dir = root.join("target (dev)");
        std::fs::create_dir_all(&src_dir).unwrap();
        let exe = src_dir.join("winfer-desktop-helper");
        std::fs::write(&exe, b"v1").unwrap();
        let l = Launch { exe: exe.clone(), runtime_dir: root.join("run"), data_dir: root.join("data (x)") };
        let staged = runnable(&l, true).unwrap();
        assert_eq!(staged, root.join("data (x)/bin/winfer-desktop-helper"));
        assert_eq!(std::fs::read(&staged).unwrap(), b"v1");
        // A new build replaces the copy; an unchanged one keeps it.
        std::fs::write(&exe, b"v2").unwrap();
        assert_eq!(std::fs::read(runnable(&l, true).unwrap()).unwrap(), b"v2");
        assert_eq!(runnable(&l, false).unwrap(), exe);
        // A shipped helper bundle is copied out of the app whole (and runs from there).
        let shipped = root.join("A (b)/w.app/Contents/Helpers/WinferDesktopHelper.app");
        std::fs::create_dir_all(shipped.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(shipped.join("Contents/_CodeSignature")).unwrap();
        std::fs::write(shipped.join("Contents/Info.plist"), b"plist").unwrap();
        std::fs::write(shipped.join("Contents/_CodeSignature/CodeResources"), b"seal 1").unwrap();
        let shipped_exe = shipped.join("Contents/MacOS/winfer-desktop-helper");
        std::fs::write(&shipped_exe, b"helper").unwrap();
        std::fs::set_permissions(&shipped_exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bundled = Launch { exe: shipped_exe.clone(), ..l.clone() };
        let out = runnable(&bundled, true).unwrap();
        let copy = root.join("data (x)/bin/WinferDesktopHelper.app");
        assert_eq!(out, copy.join("Contents/MacOS/winfer-desktop-helper"));
        assert_eq!(staged_bundle(&bundled).unwrap(), copy);
        assert_eq!(staged_bundle(&l), None);
        assert!(same_tree(&shipped, &copy).unwrap());
        assert_eq!(std::fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o755);
        // Unchanged: kept (same inode); a new build's seal: replaced, nothing stale left.
        use std::os::unix::fs::MetadataExt;
        let ino = std::fs::metadata(&out).unwrap().ino();
        assert_eq!(std::fs::metadata(runnable(&bundled, true).unwrap()).unwrap().ino(), ino);
        std::fs::write(shipped.join("Contents/_CodeSignature/CodeResources"), b"seal 2").unwrap();
        runnable(&bundled, true).unwrap();
        assert_eq!(std::fs::read(copy.join("Contents/_CodeSignature/CodeResources")).unwrap(), b"seal 2");
        assert_eq!(std::fs::read_dir(root.join("data (x)/bin")).unwrap().count(), 2);
        // The copy itself (the self-test runs it) runs in place; without disclaiming, the original.
        assert_eq!(runnable(&Launch { exe: out.clone(), ..l.clone() }, true).unwrap(), out);
        assert_eq!(runnable(&bundled, false).unwrap(), shipped_exe);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(all(test, unix))]
mod place_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn setup() -> (PathBuf, PathBuf, std::os::unix::net::UnixListener) {
        let root = PathBuf::from(format!("/tmp/wdh-place-{}", rand::random::<u32>()));
        let dir = root.join("run");
        let l = crate::server::bind(&dir).unwrap();
        (root, dir.join(SOCKET), l)
    }

    #[test]
    fn the_helpers_own_socket_passes() {
        let (root, sock, _l) = setup();
        let p = place_of(&sock).unwrap();
        assert_eq!(check_place(&p, &sock), Ok(()));
        let _ = std::fs::remove_dir_all(root);
    }

    // Linux reuses a freed inode at once, so a swap can look like the original there.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_swapped_socket_or_folder_is_refused() {
        let (root, sock, l) = setup();
        let p = place_of(&sock).unwrap();
        // Another socket in its place.
        drop(l);
        std::fs::remove_file(&sock).unwrap();
        let _other = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(check_place(&p, &sock).unwrap_err().contains("socket was replaced"));
        // The folder moved away and a new one (same name, same mode) put there.
        let dir = sock.parent().unwrap().to_path_buf();
        std::fs::rename(&dir, root.join("old")).unwrap();
        let _l2 = crate::server::bind(&dir).unwrap();
        assert!(check_place(&p, &sock).unwrap_err().contains("folder was replaced"));
        // A link to another folder.
        std::fs::remove_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(root.join("old"), &dir).unwrap();
        assert!(check_place(&p, &sock).unwrap_err().contains("isn't a folder"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_open_folder_is_refused() {
        let (root, sock, _l) = setup();
        std::fs::set_permissions(sock.parent().unwrap(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(place_of(&sock).unwrap_err().contains("isn't private"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_server_that_isnt_the_helper_gets_no_secret() {
        let (root, sock, l) = setup();
        let t = std::thread::spawn(move || {
            // Accepts, and reads whatever comes: nothing should.
            let (mut s, _) = l.accept().unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
            let mut buf = [0u8; 8];
            std::io::Read::read(&mut s, &mut buf).unwrap_or(0)
        });
        let err = Connection::open_to(&sock, "secret-secret-secret-secret-secret", Some(1)).err().unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        #[cfg(target_os = "macos")]
        assert_eq!(t.join().unwrap(), 0, "the secret went out");
        #[cfg(not(target_os = "macos"))]
        let _ = (err, t);
        let _ = std::fs::remove_dir_all(root);
    }
}
