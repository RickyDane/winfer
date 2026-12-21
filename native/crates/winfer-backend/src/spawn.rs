//! Starting processes with `posix_spawn` instead of `fork` (macOS).
//!
//! Once the browser engine (Chromium Embedded Framework) is loaded, a plain `fork()` runs
//! libSystem's atfork child handlers in the child (libxpc, Network.framework), which touch
//! objects CEF set up and crash (SIGSEGV in `xpc_atfork_child`) or deadlock in the child before
//! it gets to `exec`. `posix_spawn` creates the process in the kernel and runs none of them.
//!
//! `std::process::Command` already uses `posix_spawn`, except with `pre_exec` closures, a
//! `PATH` in its env and a bare program name, or a relative program with a cwd. What it can't
//! do on macOS is start a new session (setsid) and give it a controlling terminal, which every
//! PTY child needs (without one, a resize sends no SIGWINCH and Ctrl-C no SIGINT): [`spawn_pty`]
//! does that here. POSIX_SPAWN_SETSID makes the child a session leader; a session leader that
//! opens a terminal gets it as its controlling terminal, but posix_spawn opens its files before
//! it starts the session, so `/bin/sh` opens the PTY slave once more and execs the program.

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// `<sys/spawn.h>`; not in the libc crate.
const POSIX_SPAWN_SETSID: libc::c_int = 0x0400;

/// What a child's file descriptor `fd` is set up as.
pub enum Stdio {
    /// A file opened in the child (`/dev/null`, a PTY slave).
    Open(PathBuf, libc::c_int),
    /// A copy of a descriptor (a pipe end). Set up in order, so `Fd(0)` for descriptor 1 copies
    /// what descriptor 0 was just set up as.
    Fd(libc::c_int),
}

/// A process to start: the program (an absolute path or one relative to `cwd`), its argv
/// (argv[0] included), its whole environment and descriptors 0..=2. Every other descriptor is
/// closed in the child (POSIX_SPAWN_CLOEXEC_DEFAULT).
pub struct Spawn<'a> {
    pub program: &'a Path,
    pub argv: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub cwd: Option<&'a Path>,
    pub stdio: [Stdio; 3],
    /// A new session (setsid), so the child has no controlling terminal of this process.
    pub setsid: bool,
}

fn cstring(s: &OsStr) -> io::Result<CString> {
    CString::new(s.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul byte in argument"))
}

fn check(code: libc::c_int) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code)) }
}

struct Attr(libc::posix_spawnattr_t);
impl Drop for Attr {
    fn drop(&mut self) {
        unsafe { libc::posix_spawnattr_destroy(&mut self.0) };
    }
}
struct Actions(libc::posix_spawn_file_actions_t);
impl Drop for Actions {
    fn drop(&mut self) {
        unsafe { libc::posix_spawn_file_actions_destroy(&mut self.0) };
    }
}

impl Spawn<'_> {
    pub fn spawn(&self) -> io::Result<Process> {
        let program = cstring(self.program.as_os_str())?;
        let argv: Vec<CString> = self.argv.iter().map(|a| cstring(a)).collect::<io::Result<_>>()?;
        let env: Vec<CString> = self
            .env
            .iter()
            .map(|(k, v)| {
                let mut kv = k.clone();
                kv.push("=");
                kv.push(v);
                cstring(&kv)
            })
            .collect::<io::Result<_>>()?;
        let cwd = self.cwd.map(|c| cstring(c.as_os_str())).transpose()?;
        let paths: Vec<Option<CString>> = self
            .stdio
            .iter()
            .map(|s| match s {
                Stdio::Open(path, _) => cstring(path.as_os_str()).map(Some),
                Stdio::Fd(_) => Ok(None),
            })
            .collect::<io::Result<_>>()?;
        let mut argv_ptrs: Vec<*mut libc::c_char> = argv.iter().map(|a| a.as_ptr() as *mut _).collect();
        argv_ptrs.push(std::ptr::null_mut());
        let mut env_ptrs: Vec<*mut libc::c_char> = env.iter().map(|e| e.as_ptr() as *mut _).collect();
        env_ptrs.push(std::ptr::null_mut());

        unsafe {
            let mut attr = Attr(std::ptr::null_mut());
            check(libc::posix_spawnattr_init(&mut attr.0))?;
            let mut actions = Actions(std::ptr::null_mut());
            check(libc::posix_spawn_file_actions_init(&mut actions.0))?;

            // Default dispositions for every signal (1..NSIG; this process ignores SIGPIPE), none blocked.
            let mut default: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut default);
            for sig in 1..32 {
                if sig != libc::SIGKILL && sig != libc::SIGSTOP {
                    libc::sigaddset(&mut default, sig);
                }
            }
            check(libc::posix_spawnattr_setsigdefault(&mut attr.0, &default))?;
            let mut empty: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut empty);
            check(libc::posix_spawnattr_setsigmask(&mut attr.0, &empty))?;
            let mut flags = libc::POSIX_SPAWN_SETSIGDEF | libc::POSIX_SPAWN_SETSIGMASK | libc::POSIX_SPAWN_CLOEXEC_DEFAULT;
            if self.setsid {
                flags |= POSIX_SPAWN_SETSID;
            }
            check(libc::posix_spawnattr_setflags(&mut attr.0, flags as libc::c_short))?;

            for (target, (s, path)) in self.stdio.iter().zip(&paths).enumerate() {
                let target = target as libc::c_int;
                match (s, path) {
                    (Stdio::Open(_, oflag), Some(path)) => check(libc::posix_spawn_file_actions_addopen(&mut actions.0, target, path.as_ptr(), *oflag, 0))?,
                    (Stdio::Fd(fd), _) => check(libc::posix_spawn_file_actions_adddup2(&mut actions.0, *fd, target))?,
                    _ => {}
                }
            }
            if let Some(cwd) = &cwd {
                check(libc::posix_spawn_file_actions_addchdir_np(&mut actions.0, cwd.as_ptr()))?;
            }

            let mut pid: libc::pid_t = 0;
            check(libc::posix_spawn(&mut pid, program.as_ptr(), &actions.0, &attr.0, argv_ptrs.as_ptr(), env_ptrs.as_ptr()))?;
            Ok(Process { pid, reaped: Arc::new(AtomicBool::new(false)) })
        }
    }
}

/// A started process. Reap it with [`Process::wait`] (or a `try_wait` that returns its status).
#[derive(Debug)]
pub struct Process {
    pid: libc::pid_t,
    reaped: Arc<AtomicBool>,
}

impl Process {
    pub fn id(&self) -> u32 {
        self.pid as u32
    }

    fn waitpid(&self, flags: libc::c_int) -> io::Result<Option<ExitStatus>> {
        if self.reaped.load(Ordering::SeqCst) {
            return Err(io::Error::other("process already reaped"));
        }
        let mut status = 0;
        loop {
            let r = unsafe { libc::waitpid(self.pid, &mut status, flags) };
            if r == 0 {
                return Ok(None);
            }
            if r == self.pid {
                self.reaped.store(true, Ordering::SeqCst);
                return Ok(Some(ExitStatus::from_raw(status)));
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }

    pub fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.waitpid(libc::WNOHANG)
    }

    pub fn wait(&self) -> io::Result<ExitStatus> {
        self.waitpid(0).map(|s| s.expect("blocking waitpid returns a status"))
    }

    /// Sends `signal`, unless the process was already reaped (its pid may be reused by now).
    pub fn signal(&self, signal: libc::c_int) -> io::Result<()> {
        signal_pid(self.pid, &self.reaped, signal)
    }

    pub fn killer(&self) -> Killer {
        Killer { pid: self.pid, reaped: self.reaped.clone() }
    }
}

fn signal_pid(pid: libc::pid_t, reaped: &AtomicBool, signal: libc::c_int) -> io::Result<()> {
    if reaped.load(Ordering::SeqCst) {
        return Ok(());
    }
    if unsafe { libc::kill(pid, signal) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Signals a [`Process`] from another thread than the one waiting for it.
#[derive(Debug, Clone)]
pub struct Killer {
    pid: libc::pid_t,
    reaped: Arc<AtomicBool>,
}

impl portable_pty::ChildKiller for Killer {
    fn kill(&mut self) -> io::Result<()> {
        signal_pid(self.pid, &self.reaped, libc::SIGHUP)
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(self.clone())
    }
}

impl portable_pty::ChildKiller for Process {
    /// Like portable-pty's own children: a hangup, a short grace period, then SIGKILL.
    fn kill(&mut self) -> io::Result<()> {
        self.signal(libc::SIGHUP)?;
        for attempt in 0..5 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if matches!(self.try_wait(), Ok(Some(_)) | Err(_)) {
                return Ok(());
            }
        }
        self.signal(libc::SIGKILL)
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(self.killer())
    }
}

impl portable_pty::Child for Process {
    fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
        Process::try_wait(self).map(|s| s.map(Into::into))
    }

    fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
        Process::wait(self).map(Into::into)
    }

    fn process_id(&self) -> Option<u32> {
        Some(self.id())
    }
}

/// The program `cmd` runs, found like portable-pty finds it: absolute paths as they are, `./x`
/// against the cwd, bare names on the command's own PATH.
fn resolve_program(exe: &OsStr, cwd: &Path, path: Option<&OsStr>) -> io::Result<PathBuf> {
    let exe_path = Path::new(exe);
    if exe_path.is_absolute() {
        return Ok(exe_path.to_path_buf());
    }
    if exe_path.components().count() > 1 {
        return Ok(cwd.join(exe_path));
    }
    which::which_in(exe, path, cwd).map_err(|e| io::Error::new(io::ErrorKind::NotFound, format!("Unable to spawn {}: {e}", exe_path.display())))
}

/// Opens the PTY slave (`$1`) in the new session, making it the controlling terminal, and
/// execs the program and its arguments.
const PTY_TRAMPOLINE: &str = r#"tty=$1; shift; exec "$@" 0<>"$tty" 1>&0 2>&0"#;

/// Starts `cmd` on the PTY whose slave is at `tty`: in a new session with the PTY as its
/// controlling terminal and as stdin, stdout and stderr. What portable-pty's
/// `SlavePty::spawn_command` does, without forking.
pub fn spawn_pty(cmd: &portable_pty::CommandBuilder, tty: &Path) -> io::Result<Process> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let cwd = cmd.get_cwd().map(PathBuf::from).filter(|d| d.is_dir()).unwrap_or(home);
    let shell = cmd.get_shell();
    let (program, args) = if cmd.is_default_prog() {
        (PathBuf::from(&shell), vec![OsString::from("-l")])
    } else {
        let argv = cmd.get_argv();
        (resolve_program(&argv[0], &cwd, cmd.get_env("PATH"))?, argv[1..].to_vec())
    };
    let mut env: Vec<(OsString, OsString)> = cmd.iter_full_env_as_str().map(|(k, v)| (k.into(), v.into())).collect();
    if cmd.get_env("SHELL").is_none() {
        env.push(("SHELL".into(), shell.into()));
    }
    // sh sets PWD for what it runs; keep the environment as given. (bash's SHLVL=0 where none
    // was set is what a shell assumes anyway.)
    let script = if cmd.get_env("PWD").is_none() { format!("unset PWD; {PTY_TRAMPOLINE}") } else { PTY_TRAMPOLINE.to_string() };
    let mut argv: Vec<OsString> = vec!["/bin/sh".into(), "-c".into(), script.into(), "winfer-pty".into(), tty.as_os_str().into(), program.into()];
    argv.extend(args);
    Spawn {
        program: Path::new("/bin/sh"),
        argv,
        env,
        cwd: Some(&cwd),
        // Where sh's own errors go (a program that can't be executed).
        stdio: [Stdio::Open(tty.to_path_buf(), libc::O_RDWR), Stdio::Fd(0), Stdio::Fd(0)],
        setsid: true,
    }
    .spawn()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};
    use std::io::{Read, Write};

    #[test]
    fn pty_child_runs_as_session_leader_with_the_pty_as_controlling_terminal() {
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
        let tty = pair.master.tty_name().unwrap();
        let mut cmd = CommandBuilder::new("sh");
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.env("WINFER_TEST", "hello");
        cmd.cwd("/tmp");
        // `+` in ps's STAT: in the foreground process group of its controlling terminal.
        cmd.args(["-c", "echo \"[$WINFER_TEST $(pwd -P) $(tty) $(ps -o stat=,pgid= -p $$)]\""]);
        let child = spawn_pty(&cmd, &tty).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut out = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.contains(']') && std::time::Instant::now() < deadline {
            if let Ok(chunk) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
                out.push_str(&String::from_utf8_lossy(&chunk));
            }
        }
        assert!(child.wait().unwrap().success(), "{out}");
        let line = out.split('[').nth(1).and_then(|l| l.split(']').next()).unwrap_or_default();
        let fields: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(fields.len(), 5, "{out}");
        assert_eq!(fields[..3], ["hello", "/private/tmp", &*tty.to_string_lossy()], "{out}");
        assert!(fields[3].contains('s') && fields[3].contains('+'), "not the session leader in the foreground: {out}");
        // A session leader's process group is its own pid.
        assert_eq!(fields[4], child.id().to_string(), "{out}");
    }

    #[test]
    fn pty_child_gets_ctrl_c_as_sigint() {
        // Not a shell: shells take the terminal themselves, other programs need it given.
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
        let tty = pair.master.tty_name().unwrap();
        let mut cmd = CommandBuilder::new("/bin/sleep");
        cmd.arg("30");
        let child = spawn_pty(&cmd, &tty).unwrap();
        drop(pair.slave);
        let mut writer = pair.master.take_writer().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        writer.write_all(b"\x03").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(std::time::Instant::now() < deadline, "Ctrl-C didn't reach the child: no controlling terminal?");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(status.signal(), Some(libc::SIGINT));
    }

    thread_local! {
        static FORKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// How many times this thread forked while running `f` (atfork handlers run on fork() only,
    /// in the forking thread; never on posix_spawn).
    pub(crate) fn forks_in(f: impl FnOnce()) -> u32 {
        extern "C" fn prepare() {
            FORKS.with(|n| n.set(n.get() + 1));
        }
        static REGISTER: std::sync::Once = std::sync::Once::new();
        REGISTER.call_once(|| unsafe {
            libc::pthread_atfork(Some(prepare), None, None);
        });
        let before = FORKS.with(|n| n.get());
        f();
        FORKS.with(|n| n.get()) - before
    }

    #[test]
    fn spawns_never_fork() {
        // The detector works: std forks for a pre_exec closure.
        let forked = forks_in(|| {
            use std::os::unix::process::CommandExt;
            let mut cmd = std::process::Command::new("/usr/bin/true");
            unsafe { cmd.pre_exec(|| Ok(())) };
            cmd.status().unwrap();
        });
        assert_eq!(forked, 1);

        let forked = forks_in(|| {
            let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
            let mut cmd = CommandBuilder::new("true");
            cmd.env("PATH", "/usr/bin:/bin");
            let child = spawn_pty(&cmd, &pair.master.tty_name().unwrap()).unwrap();
            assert!(child.wait().unwrap().success());
            // A PATH in the env and a full program path: std's Command uses posix_spawn.
            let status = std::process::Command::new(crate::env::program("true")).env("PATH", crate::env::path_var()).status().unwrap();
            assert!(status.success());
        });
        assert_eq!(forked, 0);
    }

    #[test]
    fn missing_program_is_an_error() {
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
        let tty = pair.master.tty_name().unwrap();
        let mut cmd = CommandBuilder::new("winfer-no-such-program");
        cmd.env("PATH", "/usr/bin:/bin");
        assert!(spawn_pty(&cmd, &tty).is_err());
    }
}
