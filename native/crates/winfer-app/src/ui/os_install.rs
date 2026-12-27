//! Installing WinferOS from here (winfer-core's winfer_os.rs does it): `/os install` in a chat, the
//! palette, and the `install_winfer_os` tool. One at a time; a toast says how far it is, and
//! whoever asked hears how it went.

use super::commands::{Toast, ToastKind};
use super::*;
use crate::code::session::CodeModel;
use serde_json::{Value, json};
use std::time::Instant;
use winfer_core::winfer_os::{self, Installed, Machine};

pub(super) const TOOL: &str = "install_winfer_os";
const TOAST: &str = "winfer-os";

/// Who asked for it, and hears how it went (besides the toast).
pub(super) enum Asked {
    User,
    /// Typed in this chat.
    Chat(WeakEntity<CodeModel>),
    /// The agent in this pane.
    Agent(String),
}

#[derive(Default)]
pub(super) struct OsInstall {
    /// The machine being installed, what's being done, since when.
    now: Option<(String, String, Instant)>,
    last: Option<Result<String, String>>,
}

impl OsInstall {
    fn status(&self) -> String {
        match (&self.now, &self.last) {
            (Some((machine, step, since)), _) => format!("Installing WinferOS on {machine}: {step} ({} s so far).", since.elapsed().as_secs()),
            (None, Some(Ok(done))) => done.clone(),
            (None, Some(Err(e))) => format!("It failed: {e} It's safe to install again."),
            (None, None) => "Nothing was installed since winfer started; list_machines shows the machines there are.".into(),
        }
    }
}

pub(super) fn tool() -> Value {
    json!({"name": TOOL, "description": "Make another machine for agents: WinferOS, a small Debian 13 with winferd, Claude Code, Codex and Node 24, where compilers, databases and other tools install themselves on first use. In a VM on this Mac (default), or on a Debian 13 server over SSH (host), whose logins then take keys only: ask the user before that. install: starts it, pairs it with this winfer and returns at once; it takes about half a minute plus the download the first time, and you're told here when it's done. The same name again updates that machine. status: how far it is, or how the last one went.", "inputSchema": {"type": "object", "properties": {
        "action": {"type": "string", "enum": ["install", "status"]},
        "name": {"type": "string", "description": "The machine's name: letters, digits, dashes (default for a VM: winfer-os)"},
        "host": {"type": "string", "description": "[user@]address of a Debian 13 server that takes this machine's SSH key, as root or a user with passwordless sudo"},
        "agents": {"type": "string", "description": "claude,codex (default), one of them, or none"},
        "cpus": {"type": "integer", "description": "For a new VM (default: all cores)"},
        "memory_gb": {"type": "integer", "description": "For a new VM (default: a quarter of the Mac's, 2 to 8)"},
    }, "required": ["action"]}})
}

/// What the agent that asked is told at the end.
pub(super) fn agent_note(done: &Installed) -> String {
    let mut out = format!("[winfer] {}", done.summary());
    if done.paired.is_ok() {
        if !done.signed_out.is_empty() {
            out.push_str(" push_sign_in sends sign-ins there (the user approves it).");
        }
        out.push_str(" push_git_login gives it this machine's git logins (the user approves it), new_remote_workspace opens a project there, spawn_remote_agent starts an agent in it.");
    }
    out
}

impl Root {
    pub(super) fn install_os_tool(&mut self, a: &Value, pane: &str, cx: &mut Context<Self>) -> Result<String, String> {
        match a["action"].as_str().unwrap_or_default() {
            "install" => {
                let machine = Machine::from_args(a)?;
                // Pairing would turn it on, which is up to the user.
                if !winfer_core::connect::get().is_some_and(|c| c.status().enabled) {
                    return Err("Winfer Connect is off, and winfer reaches such machines through it. Ask the user to turn it on (Settings → WinferConnect) or to type /os install themselves.".into());
                }
                let label = machine.label().to_string();
                self.install_os(machine, Asked::Agent(pane.to_string()), cx)?;
                Ok(format!("Installing WinferOS on {label}. You'll be told here when it's done; until then, go on with other work."))
            }
            "status" => Ok(self.connect.os.status()),
            other => Err(format!("Unknown action “{other}”: install or status.")),
        }
    }

    /// The palette's entry: asks first, as nothing was typed that says what will happen.
    pub(super) fn ask_install_os(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let machine = match Machine::parse("") {
            Ok(m) => m,
            Err(e) => return self.toast_err("Can't install WinferOS here", e, cx),
        };
        let detail = "It makes a VM named winfer-os for your agents and pairs it with winfer, which turns on Winfer Connect if it's off. It takes memory and disk space only as it uses them. If there's one already, it gets updated.";
        self.confirm("Install WinferOS on this Mac?", detail.into(), "Install", window, cx, move |this, cx| {
            if let Err(e) = this.install_os(machine, Asked::User, cx) {
                this.toast_err("Couldn't install WinferOS", e, cx);
            }
        });
    }

    /// `/os install …`, typed in a chat.
    pub(super) fn install_os_from_chat(&mut self, machine: Machine, chat: &Entity<CodeModel>, cx: &mut Context<Self>) {
        let text = format!("Installing WinferOS on {}. That goes on in the background.", machine.label());
        let text = self.install_os(machine, Asked::Chat(chat.downgrade()), cx).map_or_else(|e| e, |()| text);
        chat.update(cx, |m, cx| m.notice(text, cx));
    }

    fn install_os(&mut self, machine: Machine, asked: Asked, cx: &mut Context<Self>) -> Result<(), String> {
        if winfer_os::running() || self.connect.os.now.is_some() {
            return Err("WinferOS is being installed already.".into());
        }
        enum News {
            Step(String),
            Over(Result<Installed, String>),
        }
        self.os_step(machine.label().to_string(), "Starting".into(), cx);
        let (tx, news) = async_channel::unbounded();
        let label = machine.label().to_string();
        crate::backend::background(move || {
            let result = winfer_os::install(&machine, &mut |s| {
                let _ = tx.try_send(News::Step(s.to_string()));
            });
            let _ = tx.try_send(News::Over(result));
        });
        cx.spawn(async move |this, cx| {
            let mut result = Err("The installer stopped without a word.".to_string());
            while let Ok(n) = news.recv().await {
                match n {
                    News::Step(step) => {
                        let _ = this.update(cx, |this, cx| this.os_step(label.clone(), step, cx));
                    }
                    News::Over(r) => result = r,
                }
            }
            let _ = this.update(cx, |this, cx| this.os_installed(&label, result, asked, cx));
        })
        .detach();
        Ok(())
    }

    fn os_step(&mut self, machine: String, step: String, cx: &mut Context<Self>) {
        self.toast_progress(TOAST, format!("WinferOS on {machine}: {step}"), cx);
        let since = self.connect.os.now.as_ref().map_or_else(Instant::now, |n| n.2);
        self.connect.os.now = Some((machine, step, since));
    }

    fn os_installed(&mut self, machine: &str, result: Result<Installed, String>, asked: Asked, cx: &mut Context<Self>) {
        self.connect.os.now = None;
        let text = match &result {
            Ok(done) => {
                let toast = Toast::new(ToastKind::Success, format!("WinferOS is ready on {}", done.name)).keyed(TOAST);
                let toast = match &done.paired {
                    Ok(()) => toast,
                    Err(e) => toast.detail(format!("Not paired yet: {e}")),
                };
                self.push_toast(toast.action("Show machines", Command::Settings(Some("connect".into()))), cx);
                done.summary()
            }
            Err(e) => {
                self.toast_update(TOAST, ToastKind::Error, format!("Couldn't install WinferOS on {machine}"), Some(e.clone()), cx);
                format!("Couldn't install WinferOS on {machine}: {e}")
            }
        };
        match asked {
            Asked::User => {}
            Asked::Chat(chat) => {
                let _ = chat.update(cx, |m, cx| m.notice(text.clone(), cx));
            }
            Asked::Agent(pane) => {
                let note = result.as_ref().map_or_else(|_| format!("[winfer] {text}"), agent_note);
                self.agent_told(pane, note, cx);
            }
        }
        self.connect.os.last = Some(result.map(|_| text));
    }
}

#[cfg(test)]
mod tests {
    use super::{Installed, OsInstall, agent_note};
    use std::time::Instant;

    fn done(paired: Result<(), String>) -> Installed {
        Installed { name: "box".into(), ssh: "ssh agent@10.0.0.5".into(), seconds: 21, paired, signed_out: vec!["codex".into()] }
    }

    #[test]
    fn the_agent_hears_what_comes_next() {
        let note = agent_note(&done(Ok(())));
        assert!(note.starts_with("[winfer] WinferOS is ready on box") && note.contains("push_sign_in") && note.contains("new_remote_workspace"), "{note}");
        let note = agent_note(&done(Err("Winfer Connect is off.".into())));
        assert!(note.contains("isn't paired yet: Winfer Connect is off.") && !note.contains("new_remote_workspace"), "{note}");
    }

    #[test]
    fn status_follows_the_installation() {
        let mut os = OsInstall::default();
        assert!(os.status().contains("Nothing was installed"));
        os.now = Some(("box".into(), "Making the VM".into(), Instant::now()));
        assert!(os.status().contains("box: Making the VM"));
        os.now = None;
        os.last = Some(Err("No network.".into()));
        assert!(os.status().contains("No network."));
    }
}
