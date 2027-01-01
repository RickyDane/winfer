//! Resolves the environment agent processes should run with.
//!
//! GUI apps on macOS are launched by launchd and don't inherit the user's shell PATH,
//! so `claude`, `codex`, … installed via npm/brew/~/.local/bin would not be found.
//! We run the login shell once and capture its environment.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

static LOGIN_ENV: OnceLock<HashMap<String, String>> = OnceLock::new();

/// Environment of an interactive login shell, falling back to this process's env.
pub fn login_env() -> &'static HashMap<String, String> {
    LOGIN_ENV.get_or_init(|| resolve().unwrap_or_else(|| std::env::vars().collect()))
}

/// Uses this process's own environment instead of a login shell's: for CLI modes started from
/// a terminal, which already has the user's environment (and where an interactive shell would
/// take over the terminal).
pub fn use_process_env() {
    let _ = LOGIN_ENV.set(std::env::vars().collect());
}

/// Reads a non-interactive login shell (its profile, not its rc file): for a server, where an
/// interactive shell's rc file may restart the user's own services (`pkill screen`, …) and leave
/// them in the server's service, to be stopped with it.
#[allow(dead_code)]
pub fn skip_interactive_rc() {
    NON_INTERACTIVE.store(true, std::sync::atomic::Ordering::Relaxed);
}

static NON_INTERACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The login PATH. Looked up case-insensitively: Windows spells it `Path`.
pub fn path_var() -> String {
    login_env()
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.clone())
        .unwrap_or_default()
}

/// Looks up a non-empty environment variable: process env first, then the login environment
/// (case-insensitively on Windows).
pub fn env_var(name: &str) -> Option<String> {
    if let Ok(value) = std::env::var(name) {
        if !value.is_empty() {
            return Some(value);
        }
    }
    login_env()
        .iter()
        .find(|(key, value)| {
            !value.is_empty()
                && if cfg!(windows) {
                    key.eq_ignore_ascii_case(name)
                } else {
                    key.as_str() == name
                }
        })
        .map(|(_, value)| value.clone())
}

/// `CLAUDE_CODE_ENTRYPOINT` for Claude Code that winfer runs headlessly (`-p`, stream-json): the
/// user's own when their environment sets one, else "winfer". Headless Claude Code otherwise
/// reports `sdk-cli`, which uses up the 5-hour window about 1.8x faster for the same work
/// (anthropics/claude-code#97074). Interactive panes keep Claude Code's own `cli`.
pub fn claude_entrypoint() -> (&'static str, String) {
    claude_entrypoint_from(env_var(CLAUDE_ENTRYPOINT))
}

pub const CLAUDE_ENTRYPOINT: &str = "CLAUDE_CODE_ENTRYPOINT";

/// [`claude_entrypoint`] given the host environment's value.
pub fn claude_entrypoint_from(host: Option<String>) -> (&'static str, String) {
    (CLAUDE_ENTRYPOINT, host.filter(|v| !v.is_empty()).unwrap_or_else(|| "winfer".into()))
}

/// Turns off Claude Code's claude.ai artifacts: their ~50 tools and instructions cost every session
/// about 8k tokens of context, and agents in winfer show pages in its own panels. A user who wants
/// them sets the variable to 0 themselves.
pub const CLAUDE_NO_ARTIFACTS: (&str, &str) = ("CLAUDE_CODE_DISABLE_ARTIFACT", "1");

/// Full path of a program on the login PATH. On Windows this also finds npm shims like
/// `codex.cmd`, which `Command::new("codex")` would miss.
pub fn find_command(command: &str) -> Option<PathBuf> {
    // winfer's own agent (`winfer code`) is this binary.
    if command == "winfer" {
        return std::env::current_exe().ok();
    }
    let cwd = dirs::home_dir().unwrap_or_default();
    which::which_in(command, Some(path_var()), cwd).ok()
}

/// `name` as its full path when it's on the login PATH, else as given. For commands that set
/// PATH in their environment: std's `Command` searches a PATH it was given by forking instead of
/// using posix_spawn, and on macOS a forked child crashes once the browser engine is loaded
/// (see `spawn.rs`).
pub fn program(name: &str) -> PathBuf {
    find_command(name).unwrap_or_else(|| name.into())
}

/// How to start a CLI found on PATH.
#[derive(Debug, Clone, PartialEq)]
pub struct Launcher {
    pub program: PathBuf,
    /// Arguments that go before the CLI's own (the script, when a shim was unwrapped).
    pub args: Vec<String>,
    /// Still a `.cmd`/`.bat`: arguments pass through cmd.exe, which mangles newlines, quotes
    /// and `& | % < >`, and Rust refuses ones it can't escape. Pass only simple arguments.
    pub batch: bool,
}

/// Resolves `command` for spawning. On Windows, npm installs CLIs (codex, claude, opencode…)
/// as `.cmd` shims that just run `node <script> %*`; those are unwrapped to run Node directly,
/// so prompts and JSON arguments reach the CLI intact instead of going through cmd.exe.
pub fn launcher(command: &str) -> Option<Launcher> {
    find_command(command).map(launcher_at)
}

fn launcher_at(path: PathBuf) -> Launcher {
    let batch = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if batch {
        let dir = path.parent().unwrap_or(std::path::Path::new("."));
        if let Some(target) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| node_shim_script(&text))
            .map(|rel| dir.join(rel))
            .filter(|p| p.exists())
        {
            match shim_target(&target) {
                // Native CLIs (opencode ships opencode.exe): run them directly.
                ShimTarget::Executable => {
                    return Launcher {
                        program: target,
                        args: Vec::new(),
                        batch: false,
                    };
                }
                ShimTarget::Node => {
                    let node = Some(dir.join("node.exe"))
                        .filter(|p| p.exists())
                        .or_else(|| find_command("node"));
                    if let Some(node) = node {
                        return Launcher {
                            program: node,
                            args: vec![target.to_string_lossy().into_owned()],
                            batch: false,
                        };
                    }
                }
                // A shell script or something else: only the shim knows how to run it.
                ShimTarget::Other => {}
            }
        }
    }
    Launcher {
        program: path,
        args: Vec::new(),
        batch,
    }
}

#[derive(Debug, PartialEq)]
enum ShimTarget {
    Executable,
    Node,
    Other,
}

/// What an npm shim's target is: a native program, a Node script, or something else.
fn shim_target(target: &std::path::Path) -> ShimTarget {
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "exe" | "com") {
        return ShimTarget::Executable;
    }
    if matches!(ext.as_str(), "js" | "cjs" | "mjs") {
        return ShimTarget::Node;
    }
    // Extensionless bins say how they run in their first line ("#!/usr/bin/env node").
    let mut head = [0u8; 128];
    let n = std::fs::File::open(target)
        .and_then(|mut f| std::io::Read::read(&mut f, &mut head))
        .unwrap_or(0);
    let first_line = String::from_utf8_lossy(&head[..n]);
    let first_line = first_line.lines().next().unwrap_or("");
    if first_line.starts_with("#!") && first_line.contains("node") {
        ShimTarget::Node
    } else {
        ShimTarget::Other
    }
}

/// The script an npm/pnpm `.cmd` shim hands to Node, relative to the shim's folder:
/// the last `"%dp0%\…"` (or `"%~dp0\…"`) path before `%*` that isn't node.exe itself.
fn node_shim_script(text: &str) -> Option<String> {
    let line = text.lines().rev().find(|l| l.contains("%*"))?;
    line.split('"')
        .filter_map(|part| {
            part.strip_prefix("%dp0%\\")
                .or_else(|| part.strip_prefix("%~dp0\\"))
                .or_else(|| part.strip_prefix("%~dp0"))
        })
        .filter(|rel| !rel.eq_ignore_ascii_case("node.exe") && !rel.is_empty())
        .last()
        .map(|rel| rel.replace('\\', std::path::MAIN_SEPARATOR_STR))
}

/// Runs an installed command to its end and returns whether it succeeded, its output and its
/// errors; None when it isn't installed, doesn't start or takes longer than `timeout`.
pub fn run_with_timeout(command: &str, args: &[&str], cwd: Option<&std::path::Path>, timeout: std::time::Duration) -> Option<(bool, String, String)> {
    use std::process::Stdio;
    fn read(mut from: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = from.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        })
    }
    let launcher = launcher(command)?;
    let mut child = no_window(&mut std::process::Command::new(&launcher.program))
        .args(&launcher.args)
        .args(args)
        .current_dir(cwd.unwrap_or(std::path::Path::new(".")))
        .envs(login_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let (stdout, stderr) = (read(child.stdout.take()?), read(child.stderr.take()?));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    Some((status.success(), stdout.join().ok()?, stderr.join().ok()?))
}

/// Console programs started from the GUI app (curl, git, the headless browser…) would each
/// open a console window on Windows; closing one kills the program.
pub fn no_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// The shell when `$SHELL` isn't set (servers, containers): zsh, else bash, else sh.
#[cfg(unix)]
pub fn default_shell() -> String {
    ["/bin/zsh", "/usr/bin/zsh", "/bin/bash", "/usr/bin/bash"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .unwrap_or("/bin/sh")
        .to_string()
}

/// The user's shell (used for the "shell" provider).
pub fn user_shell() -> String {
    #[cfg(unix)]
    {
        login_env()
            .get("SHELL")
            .cloned()
            .unwrap_or_else(default_shell)
    }
    #[cfg(windows)]
    {
        // PowerShell 7 (pwsh) when installed, else the Windows PowerShell every Windows has.
        static PWSH: OnceLock<String> = OnceLock::new();
        PWSH.get_or_init(|| {
            find_command("pwsh").map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "powershell.exe".into())
        })
        .clone()
    }
}

/// The user's shell as a short name for the UI: `pwsh`/`powershell` on Windows, else
/// `zsh`/`bash`/`fish`/… from `$SHELL`.
pub fn shell_label() -> String {
    shell_name(&user_shell())
}

/// `C:\…\pwsh.exe` → `pwsh`, `/bin/zsh` → `zsh`.
pub fn shell_name(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    let file = file.strip_suffix(".exe").unwrap_or(&file);
    if file.is_empty() { "shell".into() } else { file.to_string() }
}

/// A broken rc file must not hang app startup.
#[cfg(unix)]
const LOGIN_SHELL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs `shell` with `args` in its own session and returns its stdout. An interactive shell
/// turns on job control and takes over the controlling terminal; killed on the timeout, it
/// never hands it back and the TUI it ran under can't read keys anymore. Its own session has no
/// terminal to take.
#[cfg(all(unix, not(target_os = "macos")))]
fn login_shell_output(shell: &str, args: [&str; 2]) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    let mut cmd = Command::new(shell);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().ok()?;

    let deadline = Instant::now() + LOGIN_SHELL_TIMEOUT;
    loop {
        match child.try_wait().ok()? {
            Some(_) => break,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                return None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }

    let mut out = Vec::new();
    child.stdout.take()?.read_to_end(&mut out).ok()?;
    Some(out)
}

/// The same with posix_spawn: std's Command can only setsid by forking, and on macOS a forked
/// child of a process that loaded the browser engine can crash in the atfork handlers (spawn.rs).
#[cfg(target_os = "macos")]
fn login_shell_output(shell: &str, args: [&str; 2]) -> Option<Vec<u8>> {
    use crate::spawn::{Spawn, Stdio};
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::time::Instant;

    let program = if shell.contains('/') { PathBuf::from(shell) } else { which::which(shell).ok()? };
    let (mut reader, writer) = std::io::pipe().ok()?;
    let child = Spawn {
        program: &program,
        argv: vec![shell.into(), args[0].into(), args[1].into()],
        env: std::env::vars_os().collect(),
        cwd: None,
        stdio: [Stdio::Open("/dev/null".into(), libc::O_RDONLY), Stdio::Fd(writer.as_raw_fd()), Stdio::Open("/dev/null".into(), libc::O_WRONLY)],
        setsid: true,
    }
    .spawn()
    .ok()?;
    drop(writer);

    let deadline = Instant::now() + LOGIN_SHELL_TIMEOUT;
    loop {
        match child.try_wait().ok()? {
            Some(_) => break,
            None if Instant::now() > deadline => {
                let _ = child.signal(libc::SIGKILL);
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }

    let mut out = Vec::new();
    reader.read_to_end(&mut out).ok()?;
    Some(out)
}

#[cfg(unix)]
fn resolve() -> Option<HashMap<String, String>> {
    const MARKER: &str = "__WINFER_ENV_START__";
    let shell = std::env::var("SHELL").unwrap_or_else(|_| default_shell());
    let flags = if NON_INTERACTIVE.load(std::sync::atomic::Ordering::Relaxed) { "-lc" } else { "-ilc" };
    let out = login_shell_output(&shell, [flags, &format!("printf '{MARKER}'; env -0")])?;
    let out = String::from_utf8_lossy(&out);
    let (_, env) = out.split_once(MARKER)?;

    let vars: HashMap<String, String> = env
        .split('\0')
        .filter_map(|kv| kv.split_once('='))
        .filter(|(k, _)| !matches!(*k, "PWD" | "OLDPWD" | "SHLVL" | "_"))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

    let mut vars = vars;
    if NON_INTERACTIVE.load(std::sync::atomic::Ordering::Relaxed)
        && let (Some(path), Some(home)) = (vars.get("PATH").cloned(), dirs::home_dir())
    {
        vars.insert("PATH".into(), with_user_bins(&path, &home));
    }
    vars.contains_key("PATH").then_some(vars)
}

/// Without the rc file, version managers set up there (nvm, fnm, volta, bun …) leave their CLIs
/// off PATH (Ubuntu's `.bashrc` stops early in a non-interactive shell). Appends the usual user bin
/// folders that exist and aren't on it yet; nvm's newest Node.
#[cfg(unix)]
fn with_user_bins(path: &str, home: &std::path::Path) -> String {
    let mut dirs: Vec<PathBuf> = [".local/bin", ".volta/bin", ".bun/bin", ".npm-global/bin", ".cargo/bin", ".deno/bin", ".local/share/fnm/aliases/default/bin"]
        .iter()
        .map(|d| home.join(d))
        .collect();
    let version = |name: &str| name.trim_start_matches('v').split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        let mut nodes: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        nodes.sort_by_key(|n| version(n));
        if let Some(newest) = nodes.last() {
            dirs.push(home.join(".nvm/versions/node").join(newest).join("bin"));
        }
    }
    let mut out = path.to_string();
    for dir in dirs {
        let s = dir.to_string_lossy();
        if dir.is_dir() && !path.split(':').any(|p| p == s) {
            out.push(':');
            out.push_str(&s);
        }
    }
    out
}

/// Windows apps inherit PATH from whoever started them, which isn't always the user: after an
/// update the installer relaunches the app, possibly elevated under an admin account, and a
/// PATH snapshot taken before a CLI was installed goes stale. Rebuild it from the registry the
/// way Explorer does (system Path, then user Path), keeping entries only the parent added.
#[cfg(windows)]
fn resolve() -> Option<HashMap<String, String>> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    let read = |root, key: &str| -> Option<String> {
        RegKey::predef(root)
            .open_subkey(key)
            .ok()?
            .get_value::<String, _>("Path")
            .ok()
    };
    let system = read(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    );
    let user = read(HKEY_CURRENT_USER, "Environment");
    if system.is_none() && user.is_none() {
        return None;
    }

    let mut vars: HashMap<String, String> = std::env::vars().collect();
    let key = vars
        .keys()
        .find(|k| k.eq_ignore_ascii_case("PATH"))
        .cloned()
        .unwrap_or_else(|| "Path".into());
    let registry = [system, user]
        .into_iter()
        .flatten()
        .map(|p| expand_vars(&p, &vars))
        .collect::<Vec<_>>()
        .join(";");
    let inherited = vars.get(&key).cloned().unwrap_or_default();
    vars.insert(key, merge_paths(&registry, &inherited));
    Some(vars)
}

/// Expands `%NAME%` references (registry Paths are REG_EXPAND_SZ). Unknown names stay as-is.
#[cfg(any(windows, test))]
fn expand_vars(text: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        match vars.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            Some((_, value)) if !name.is_empty() => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            // Not a variable: keep the first `%` and look for one starting at the second.
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `primary`'s entries, then those of `extra` it lacks; empty and duplicate entries dropped
/// (compared case-insensitively, ignoring a trailing backslash).
#[cfg(any(windows, test))]
fn merge_paths(primary: &str, extra: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    primary
        .split(';')
        .chain(extra.split(';'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .filter(|p| seen.insert(p.trim_end_matches('\\').to_lowercase()))
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
mod tests {
    use super::{node_shim_script, shell_name};

    /// The login shell runs in its own session without forking (see spawn.rs).
    #[cfg(target_os = "macos")]
    #[test]
    fn resolves_the_login_env_without_forking() {
        let mut env = None;
        let forked = crate::spawn::tests::forks_in(|| env = super::resolve());
        assert_eq!(forked, 0);
        assert!(env.is_some_and(|env| env.contains_key("PATH")));
    }

    #[cfg(unix)]
    #[test]
    fn server_path_gets_user_bins_and_newest_nvm_node() {
        let home = std::env::temp_dir().join(format!("winfer-env-{}", std::process::id()));
        for d in [".local/bin", ".volta/bin", ".nvm/versions/node/v9.11.2/bin", ".nvm/versions/node/v22.3.0/bin", ".nvm/versions/node/v20.10.0/bin"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        let local = home.join(".local/bin").to_string_lossy().into_owned();
        let path = super::with_user_bins(&format!("/usr/bin:{local}"), &home);
        let _ = std::fs::remove_dir_all(&home);
        let parts: Vec<&str> = path.split(':').collect();
        assert_eq!(parts[..2], ["/usr/bin", local.as_str()]);
        assert_eq!(parts.iter().filter(|p| **p == local).count(), 1);
        assert!(parts[2].ends_with(".volta/bin"));
        assert!(parts[3].ends_with("v22.3.0/bin"), "{path}");
        assert_eq!(parts.len(), 4);
    }

    #[test]
    fn shell_names() {
        assert_eq!(shell_name(r"C:\Program Files\PowerShell\7\pwsh.exe"), "pwsh");
        assert_eq!(shell_name("powershell.exe"), "powershell");
        assert_eq!(shell_name("/bin/zsh"), "zsh");
        assert_eq!(shell_name("PowerShell.EXE"), "powershell");
    }

    #[test]
    fn reads_the_script_from_npm_and_pnpm_shims() {
        // npm's cmd-shim (e.g. %APPDATA%\\npm\\codex.cmd).
        let npm = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        let sep = std::path::MAIN_SEPARATOR_STR;
        assert_eq!(
            node_shim_script(npm).unwrap(),
            ["node_modules", "@openai", "codex", "bin", "codex.js"].join(sep)
        );
        // pnpm-style shim.
        let pnpm = "@SETLOCAL\r\n@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\..\\cli\\bin\\run.js\" %*\r\n) ELSE (\r\n  node  \"%~dp0\\..\\cli\\bin\\run.js\" %*\r\n)\r\n";
        assert_eq!(node_shim_script(pnpm).unwrap(), ["..", "cli", "bin", "run.js"].join(sep));
        // Not a Node shim.
        assert_eq!(node_shim_script("@echo off\r\nsomething.exe %*\r\n"), None);
    }

    #[test]
    fn expands_registry_path_variables() {
        use super::expand_vars;
        let vars = [("USERPROFILE", r"C:\Users\me"), ("SystemRoot", r"C:\Windows")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        assert_eq!(
            expand_vars(r"%SystemRoot%\system32;%userprofile%\AppData\Roaming\npm", &vars),
            r"C:\Windows\system32;C:\Users\me\AppData\Roaming\npm"
        );
        assert_eq!(expand_vars("100%;%NOPE%;50%", &vars), "100%;%NOPE%;50%");
        assert_eq!(expand_vars("a%%b%USERPROFILE%", &vars), r"a%%bC:\Users\me");
    }

    #[test]
    fn merges_paths_without_duplicates() {
        use super::merge_paths;
        assert_eq!(
            merge_paths(r"C:\Windows;C:\npm\;;", r"c:\windows;C:\npm;D:\extra"),
            r"C:\Windows;C:\npm\;D:\extra"
        );
    }

    #[test]
    fn tells_native_node_and_other_shim_targets_apart() {
        use super::{shim_target, ShimTarget};
        let dir = std::env::temp_dir().join(format!("winfer-target-{:x}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, body: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        // opencode-ai's bin is its native binary.
        assert_eq!(shim_target(&write("opencode.exe", b"MZ\x90\x00")), ShimTarget::Executable);
        assert_eq!(shim_target(&write("codex.js", b"import x from 'y'")), ShimTarget::Node);
        assert_eq!(shim_target(&write("claude", b"#!/usr/bin/env node\nrequire('x')")), ShimTarget::Node);
        assert_eq!(shim_target(&write("tool", b"#!/bin/sh\nexec foo")), ShimTarget::Other);
        assert_eq!(shim_target(&write("blob", b"\x7fELF")), ShimTarget::Other);
    }

    /// An npm shim for a native program (like opencode.exe) runs the program itself.
    #[cfg(windows)]
    #[test]
    fn exe_shims_run_the_program_directly() {
        let dir = std::env::temp_dir().join(format!("winfer-exe-shim-{:x}", rand::random::<u32>()));
        let bin = dir.join("node_modules").join("fake").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("fake.exe");
        std::fs::copy(r"C:\Windows\System32\whoami.exe", &exe).unwrap();
        let shim = dir.join("fake.cmd");
        std::fs::write(&shim, "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\fake\\bin\\fake.exe\"   %*\r\n").unwrap();
        let launcher = super::launcher_at(shim);
        assert_eq!(launcher.program, exe);
        assert!(launcher.args.is_empty() && !launcher.batch, "{launcher:?}");
        assert!(std::process::Command::new(&launcher.program).output().unwrap().status.success());
    }

    /// A real npm-style shim: unwrapped to Node, a multi-line argument full of cmd.exe
    /// metacharacters arrives intact (through the .cmd it would be refused or mangled).
    #[cfg(windows)]
    #[test]
    fn unwrapped_shim_passes_arguments_intact() {
        let dir = std::env::temp_dir().join(format!("winfer-shim-{:x}", rand::random::<u32>()));
        let bin = dir.join("node_modules").join("fake").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("fake.js"), "process.stdout.write(JSON.stringify(process.argv.slice(2)))").unwrap();
        let shim = dir.join("fake.cmd");
        std::fs::write(
            &shim,
            "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n)\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\fake\\bin\\fake.js\" %*\r\n",
        )
        .unwrap();

        let launcher = super::launcher_at(shim);
        assert!(!launcher.batch, "{launcher:?}");
        let tricky = "line one\nline \"two\" & echo pwned | more %PATH% <x>";
        let out = std::process::Command::new(&launcher.program)
            .args(&launcher.args)
            .arg(tricky)
            .output()
            .unwrap();
        let args: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(args, vec![tricky.to_string()]);
    }
}
