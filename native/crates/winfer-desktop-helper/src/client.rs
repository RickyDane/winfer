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
        let mut this = Self { pid, _stdin: stdin.try_clone()?, secret: secret.clone(), socket: launch.runtime_dir.join(SOCKET), disclaimed, exited: false };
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
            Ok(true) => Ok(this),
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

    /// A new authenticated connection.
    pub fn connect(&self) -> io::Result<Connection> {
        Connection::open(&self.socket, &self.secret)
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
        let stream = UnixStream::connect(socket)?;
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
