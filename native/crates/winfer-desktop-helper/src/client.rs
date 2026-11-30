//! The app's side: starting the helper so it is its own responsible process for macOS privacy,
//! handing it the per-launch secret, and talking to it.
//!
//! macOS attributes a process's privacy permissions (TCC) to its *responsible* process, which a
//! child inherits from its parent: everything winfer starts (shells, agents) runs with winfer's
//! permissions. The helper is started with `posix_spawn` and
//! `responsibility_spawnattrs_setdisclaim`, as terminals start their shells, so it answers for
//! itself: its permissions are its own and nothing winfer starts gets them. It inherits only
//! stdin (the secret, and its EOF when winfer goes), stdout (its "ready" line) and stderr.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use winfer_core::jarvis_policy::{GrantId, ProposedAction};

use crate::peer::new_secret;
use crate::proto::{PROTOCOL, Request, Response, TurnInfo, UiRequest, read_frame, write_frame};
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

/// The identity (device, inode) of the socket's folder and of the socket, taken when the helper
/// said it listens. A process running as the user could otherwise swap the folder (or the
/// socket in it) for its own and receive the secret and the user's answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    dir: (u64, u64),
    socket: (u64, u64),
}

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

#[cfg(not(target_os = "macos"))]
pub fn peer_pid(_: &UnixStream) -> Option<i32> {
    None
}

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
}

type DisclaimFn = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int;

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

fn cstr(s: &std::ffi::OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(s.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))
}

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

/// Spawns `exe args` with stdin/stdout piped, only fds 0–2 inherited, and (where it can) as its
/// own responsible process. Returns the pid, the child's stdin and stdout, and whether it
/// disclaimed.
fn spawn(exe: &Path, args: &[&std::ffi::OsStr]) -> io::Result<(libc::pid_t, File, File, bool)> {
    let (in_r, in_w) = pipe()?;
    let (out_r, out_w) = pipe()?;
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
        #[cfg(target_os = "macos")]
        {
            unsafe extern "C" {
                fn posix_spawn_file_actions_addinherit_np(fa: *mut libc::posix_spawn_file_actions_t, fd: libc::c_int) -> libc::c_int;
            }
            posix_spawn_file_actions_addinherit_np(&mut fa, 2);
            // Every other descriptor of winfer's (terminals, sockets) stays behind.
            libc::posix_spawnattr_setflags(&mut attr, libc::POSIX_SPAWN_CLOEXEC_DEFAULT as libc::c_short);
        }
        let disclaimed = match disclaim_fn() {
            Some(f) => f(&mut attr, 1) == 0,
            None => false,
        };
        let mut pid: libc::pid_t = 0;
        let rc = libc::posix_spawn(&mut pid, path.as_ptr(), &fa, &attr, argv.as_ptr(), envp.as_ptr());
        libc::posix_spawn_file_actions_destroy(&mut fa);
        libc::posix_spawnattr_destroy(&mut attr);
        close(&[in_r, out_w]);
        if rc != 0 {
            close(&[in_w, out_r]);
            return Err(io::Error::from_raw_os_error(rc));
        }
        Ok((pid, File::from_raw_fd(in_w), File::from_raw_fd(out_r), disclaimed))
    }
}

impl HelperProcess {
    /// Starts the helper and waits for it to listen.
    pub fn start(launch: &Launch) -> io::Result<Self> {
        let args = [std::ffi::OsStr::new("--runtime-dir"), launch.runtime_dir.as_os_str(), std::ffi::OsStr::new("--data-dir"), launch.data_dir.as_os_str()];
        let (pid, mut stdin, stdout, disclaimed) = spawn(&launch.exe, &args)?;
        let secret = new_secret();
        let mut this = Self { pid, _stdin: stdin.try_clone()?, secret: secret.clone(), socket: launch.runtime_dir.join(SOCKET), disclaimed, exited: false, place: None };
        writeln!(stdin, "{secret}")?;
        stdin.flush()?;
        // "ready" on stdout once it listens; read on a thread to bound the wait.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let ok = BufReader::new(stdout).read_line(&mut line).is_ok() && line.trim() == "ready";
            let _ = tx.send(ok);
        });
        match rx.recv_timeout(START_TIMEOUT) {
            Ok(true) => match place_of(&this.socket) {
                Ok(p) => {
                    this.place = Some(p);
                    Ok(this)
                }
                Err(e) => {
                    this.stop();
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, e))
                }
            },
            _ => {
                this.stop();
                Err(io::Error::other("the desktop helper didn't start"))
            }
        }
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
                if unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) } != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            self.exited = true;
        }
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

/// An authenticated connection. Requests go through [`ToolPort`] (what tool calls may ask) or
/// [`UiPort`] (what only the user's hand in winfer's UI may ask).
pub struct Connection {
    stream: UnixStream,
}

impl Connection {
    pub fn open(socket: &Path, secret: &str) -> io::Result<Self> {
        Self::open_to(socket, secret, None)
    }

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
}

#[cfg(test)]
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
