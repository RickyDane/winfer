//! Development aid (`WINFER_NATIVE_VOICE_TOOLS_CHECK=1`, only with its own
//! `WINFER_NATIVE_IDENTIFIER`): drives live voice's tools through `voice_sync_call` on the real
//! app — a workspace in a temp folder with a WinferCode chat and a shell — and prints each tool's
//! answer and the state it checked as `[voice check]` lines on stderr, then quits.

use super::super::*;
use super::super::commands::Checked;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static STARTED: AtomicBool = AtomicBool::new(false);

/// What a step expects: the tool's answer is a success (`Ok`) or an error (`Err`), containing this.
enum Expect {
    Ok(&'static str),
    Err(&'static str),
}

impl Root {
    pub(in crate::ui) fn voice_tools_check(&mut self, cx: &mut Context<Self>) {
        if std::env::var_os("WINFER_NATIVE_VOICE_TOOLS_CHECK").is_none() || !self.state.read(cx).hydrated || STARTED.swap(true, Ordering::Relaxed) {
            return;
        }
        let identifier = std::env::var("WINFER_NATIVE_IDENTIFIER").unwrap_or_default();
        if identifier.is_empty() || identifier == "dev.winfer.native" || identifier == "dev.winfer.app" {
            eprintln!("[voice check] refusing to run without an identifier of its own (WINFER_NATIVE_IDENTIFIER)");
            return;
        }
        let dir = std::env::temp_dir().join(format!("winfer-voice-check-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("README.md"), "# voice check\n\nA file for open_file.\n");
        let root = dir.to_string_lossy().into_owned();
        let (code, shell) = self.state.update(cx, |s, cx| {
            let ws = s.create_workspace("voice-check", &root);
            if let Some(w) = s.workspaces.iter_mut().find(|w| w.id == ws) {
                w.use_worktrees = false;
            }
            let code = s.add_pane("winfer", AddPane { worktree: Some(false), ..Default::default() });
            let shell = s.add_pane("shell", AddPane { worktree: Some(false), ..Default::default() });
            s.focus_pane(&code);
            s.set_view(View::Workspace);
            cx.notify();
            (code, shell)
        });
        self.start_detached(&code, cx);
        self.start_detached(&shell, cx);
        let Some(window) = cx.windows().into_iter().next() else {
            eprintln!("[voice check] no window");
            return;
        };
        eprintln!("[voice check] started in {root}: pane 1 = WinferCode ({code}), pane 2 = shell ({shell})");
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let wait = |ms: u64| executor.timer(Duration::from_millis(ms));
            // WinferCode lists its models a few seconds after it starts.
            let since = Instant::now();
            loop {
                let n = this.update(cx, |this, cx| this.code_models.get(&code).map_or(0, |m| m.read(cx).state.models.len())).unwrap_or(0);
                if n > 0 {
                    eprintln!("[voice check] WinferCode listed {n} models after {:.1}s", since.elapsed().as_secs_f32());
                    break;
                }
                if since.elapsed() > Duration::from_secs(90) {
                    eprintln!("[voice check] WinferCode listed no models in 90s");
                    break;
                }
                wait(500).await;
            }
            while since.elapsed() < Duration::from_secs(120) && Root::running_session_of(&shell).is_none() {
                wait(250).await;
            }
            let model_now = |this: &Root, cx: &App| this.code_models.get(&code).map(|m| m.read(cx).state.model.clone()).unwrap_or_default();
            let (mut passed, mut failed) = (0, 0);
            let steps: Vec<(&str, Value, Expect)> = vec![
                ("list_panes", json!({}), Expect::Ok("Workspace “voice-check”")),
                ("change_model", json!({ "target": "1", "model": "haiku" }), Expect::Ok("claude/haiku")),
                ("change_model", json!({ "target": "1", "model": "claude haiku" }), Expect::Ok("already on")),
                ("change_model", json!({ "target": "1", "model": "opus" }), Expect::Ok("claude/opus) in place")),
                ("change_model", json!({ "target": "1", "model": "Claude Haiku" }), Expect::Ok("switched from")),
                ("change_model", json!({ "target": "1", "model": "haiku-99" }), Expect::Err("Unknown model")),
                ("change_model", json!({ "target": "9", "model": "opus" }), Expect::Err("no pane 9")),
                ("change_model", json!({ "target": "2", "model": "opus" }), Expect::Err("can't switch models")),
                ("send_to_pane", json!({ "pane": "1", "text": "draft from voice", "submit": false }), Expect::Ok("without sending")),
                ("send_to_pane", json!({ "pane": "2", "text": "echo voice-check-$((40+2))", "submit": true }), Expect::Ok("Sent to pane 2")),
                ("send_to_pane", json!({ "pane": "7", "text": "hello" }), Expect::Err("No pane 7")),
                ("interrupt_agent", json!({ "target": "1" }), Expect::Ok("wasn't working")),
                ("approve_agent", json!({ "target": "1" }), Expect::Err("isn't asking")),
                ("approve_agent", json!({ "target": "2" }), Expect::Err("isn't asking")),
                ("focus_attention", json!({}), Expect::Err("No pane needs attention")),
                ("zoom_pane", json!({ "target": "1" }), Expect::Ok("Zoomed pane 1")),
                ("zoom_pane", json!({ "target": "1" }), Expect::Ok("Unzoomed pane 1")),
                ("zoom_pane", json!({ "target": "5" }), Expect::Err("no pane 5")),
                ("focus_pane", json!({ "target": "2" }), Expect::Ok("Focused pane 2")),
                ("focus_pane", json!({ "target": "4" }), Expect::Err("no pane 4")),
                ("open_file", json!({ "path": "README.md" }), Expect::Ok("README.md in the file viewer")),
                ("open_file", json!({ "path": "nope/missing.md" }), Expect::Err("No file at")),
                ("usage_status", json!({ "pane": "9" }), Expect::Err("No pane 9")),
                ("read_pane", json!({ "pane": "2" }), Expect::Ok("voice-check-42")),
                ("toggle_sidebar", json!({ "show": true }), Expect::Ok("shown")),
                ("toggle_sidebar", json!({}), Expect::Ok("Sidebar hidden")),
                ("toggle_sidebar", json!({}), Expect::Ok("Sidebar shown")),
                ("set_layout", json!({ "preset": "columns" }), Expect::Ok("Arranged 2 panes as columns")),
                ("equalize_panes", json!({}), Expect::Ok("same size")),
                ("show_progress", json!({}), Expect::Ok("Opened the sessions overview")),
                ("show_progress", json!({}), Expect::Ok("already open")),
                ("open_settings", json!({ "page": "bogus" }), Expect::Err("No settings page")),
                ("show_changes", json!({ "target": "1" }), Expect::Err("isn't in a worktree")),
                ("merge_worktree", json!({ "target": "1", "confirmed": true }), Expect::Err("isn't in a worktree")),
                ("discard_worktree", json!({ "target": "3", "confirmed": true }), Expect::Err("no pane 3")),
                ("browser_close_tab", json!({}), Expect::Err("no open tab")),
                ("pick_element", json!({}), Expect::Err("no page open")),
                ("switch_workspace", json!({ "workspace": "99" }), Expect::Err("no workspace 99")),
                ("spawn_panes", json!({ "counts": { "nope": 1 } }), Expect::Err("Unknown or uninstalled agent")),
                ("spawn_panes", json!({ "counts": { "shell": 1 }, "model": "opus" }), Expect::Err("can't run on a chosen model")),
                ("archive_pane", json!({ "target": "2" }), Expect::Ok("Archived pane 2")),
                ("archive_pane", json!({ "target": "2" }), Expect::Ok("already archived")),
                ("archive_pane", json!({ "target": "2", "restore": true }), Expect::Ok("Restored pane 2")),
                ("broadcast", json!({ "text": "hello agents", "submit": false }), Expect::Ok("Typed into pane 1")),
                ("broadcast", json!({ "text": "hi", "panes": ["8"] }), Expect::Err("no pane 8")),
                ("close_pane", json!({ "target": "2" }), Expect::Ok("Not done: ask the user")),
                ("close_pane", json!({ "target": "2", "confirmed": true }), Expect::Ok("Closed pane 2")),
                ("close_pane", json!({ "target": "2", "confirmed": true }), Expect::Err("no pane 2")),
                ("send_to_pane", json!({ "pane": "1", "text": "Reply with just the word OK.", "submit": true }), Expect::Ok("Sent to pane 1")),
                ("interrupt_agent", json!({ "target": "1" }), Expect::Ok("pane 1")),
                ("close_all_panes", json!({ "confirmed": true }), Expect::Ok("Closed 1 pane")),
                ("close_all_panes", json!({ "confirmed": true }), Expect::Err("no panes to close")),
            ];
            for (name, args, expect) in steps {
                let outcome = cx.update_window(window, |_, window, cx| this.update(cx, |this, cx| call_tool(this, name, &args, window, cx)));
                let result = match outcome {
                    Ok(Ok(Checked::Done(r))) => r,
                    Ok(Ok(Checked::Later(task))) => task.await,
                    _ => Err("the app went away".into()),
                };
                let (ok, needle) = match expect {
                    Expect::Ok(n) => (result.is_ok(), n),
                    Expect::Err(n) => (result.is_err(), n),
                };
                let text = result.clone().unwrap_or_else(|e| format!("Error: {e}"));
                let good = ok && text.to_lowercase().contains(&needle.to_lowercase());
                if good { passed += 1 } else { failed += 1 }
                let state = this.update(cx, |this, cx| {
                    let s = this.state.read(cx);
                    let pane_model = s.pane(&code).and_then(|p| p.model.clone()).unwrap_or_default();
                    let draft = this.code_models.get(&code).map(|m| m.read(cx).draft.clone()).unwrap_or_default();
                    format!("code model={} pane.model={pane_model} draft={draft:?} focused={:?} sidebar={} overlay={:?}", model_now(this, cx), s.focused_pane_id, s.sidebar_open, s.overlay)
                }).unwrap_or_default();
                eprintln!("[voice check] {} {name} {args} → {}\n[voice check]     state: {state}", if good { "PASS" } else { "FAIL" }, text.replace('\n', " | "));
                let others = this.update(cx, |this, cx| {
                    let s = this.state.read(cx);
                    s.all_panes().filter(|p| p.id != code && p.id != shell).map(|p| format!("{} {} title={:?} prompt={:?} ws={}", p.id, p.provider, p.custom_title, p.prompt, p.workspace_id)).collect::<Vec<_>>()
                }).unwrap_or_default();
                if !others.is_empty() {
                    eprintln!("[voice check]     other panes: {others:?} view={:?}", this.update(cx, |this, cx| this.state.read(cx).view()).ok());
                }
                // Shell output and the browser take a moment.
                if name == "send_to_pane" || name == "close_pane" {
                    wait(1500).await;
                }
                // The settings and overlays would cover what later steps look at.
                if name != "show_progress" {
                    let _ = this.update(cx, |this, cx| this.update_state(cx, |s| { s.overlay = crate::model::Overlay::None; s.settings_open = false; }));
                }
            }
            // run_in_background goes through winfer's bg tool, as voice_async_call sends it.
            let bg = super::bg_args(&json!({ "command": "echo bg-check-ok", "name": "voice check" })).map(|mut a| { a["until"] = json!("bg-check-ok"); a["wait"] = json!(5000); a });
            let reply = match bg {
                Ok(a) => tauri::async_runtime::spawn(winfer_backend::realtime::realtime_bg(a, root.clone())).await.map_err(|e| e.to_string()).and_then(|r| r).map(|r| serde_json::to_value(r).unwrap_or_default()),
                Err(e) => Err(e),
            };
            let good = reply.as_ref().is_ok_and(|v| v["ok"] == true && v["text"].as_str().unwrap_or_default().contains("bg-check-ok"));
            if good { passed += 1 } else { failed += 1 }
            eprintln!("[voice check] {} run_in_background → {reply:?}", if good { "PASS" } else { "FAIL" });
            eprintln!("[voice check] done: {passed} passed, {failed} failed");
            let _ = std::fs::remove_dir_all(&dir);
            wait(500).await;
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    fn running_session_of(id: &str) -> Option<std::sync::Arc<terminal::Session>> {
        SESSIONS.get(id).filter(|s| s.spawned.load(Ordering::Relaxed) && !s.exited.load(Ordering::Relaxed))
    }
}

/// Drives one tool through the same paths Home's conductor uses.
fn call_tool(root: &mut Root, name: &str, args: &Value, window: &mut Window, cx: &mut Context<Root>) -> Checked {
    let ws = root.state.read(cx).active().cloned();
    let ws_id = ws.as_ref().map(|w| w.id.clone()).unwrap_or_default();
    if let Some(checked) = root.orchestrator_action(crate::voice::CONDUCTOR, &ws_id, name, args, window, cx) {
        return checked;
    }
    if name == "open_file" {
        return root.open_file_checked(args["path"].as_str().unwrap_or_default(), args["line"].as_u64().map(|l| l as usize), cx);
    }
    let Some(ws) = ws else {
        return Checked::Done(Err("There's no workspace open.".into()));
    };
    let named = match args["pane"].is_null() || args["pane"] == "" || args["pane"] == "focused" {
        true => None,
        false => match super::super::agent_api::resolve_pane_for_check(root.state.read(cx), &ws, &args["pane"]) {
            Ok(p) => Some(p),
            Err(e) => return Checked::Done(Err(e)),
        },
    };
    let focused = named.as_ref().or_else(|| ws.panes.iter().find(|p| root.state.read(cx).focused_pane_id.as_deref() == Some(p.id.as_str()))).or_else(|| ws.panes.iter().find(|p| p.provider != "shell"));
    let me = Pane { id: "voice".into(), provider: focused.map_or_else(String::new, |p| p.provider.clone()), account_id: focused.and_then(|p| p.account_id.clone()), cwd: ws.root_dir.clone(), ..Default::default() };
    Checked::Done(root.run_sync_tool(name, &ws, &me, args, "Voice", cx))
}
