//! Debug aid: `WINFER_NATIVE_CODE_DEMO=1` plays a scripted session into the chat pane
//! (through the same path as the real process), so the styling can be checked without a login.

use serde_json::{Value, json};
use winfer_core::setup::{SetupPhase, SetupStepId, ThreadSetup};

/// (delay in ms before it, a typed message or a protocol event).
pub enum Step {
    /// Waits until this file exists (and removes it): lets a test decide when the next step plays.
    Gate(&'static str),
    Type(&'static str),
    OpenTaskLog(&'static str),
    /// Opens the swarm view: `timeline`, `messages`, `post:<seq>` or `member:<name>`.
    OpenSwarm(&'static str),
    Ev(Value),
}

/// The worktree setup the `setup` (finished) and `setup-failed` demos show on their new chat.
pub fn setup(mode: &str) -> Option<ThreadSetup> {
    let failed = match mode {
        "setup" => false,
        "setup-failed" => true,
        _ => return None,
    };
    let mut setup = ThreadSetup::new_worktree("/tmp/web-os-demo", 0);
    let ids: Vec<_> = setup.steps.iter().map(|s| s.id).collect();
    for (i, id) in ids.into_iter().enumerate() {
        if failed && id == SetupStepId::RunSetupScript {
            setup.fail_step(id, "setup.sh: line 3: pnpm: command not found", 1000, Some("$ ./setup.sh\nsetup.sh: line 3: pnpm: command not found"));
            return Some(setup);
        }
        setup.start_step(id, i as u64 * 200);
        setup.complete_step(id, i as u64 * 200 + 200, None);
    }
    setup.phase = SetupPhase::Done;
    setup.finished_ms = Some(1000);
    setup.collapsed = true;
    Some(setup)
}

/// `mode` is the value of the variable: `welcome` stops after the ready event, `model` opens the model picker.
pub fn script(mode: &str) -> Vec<(u64, Step)> {
    use Step::*;
    let _ = std::fs::create_dir_all("/tmp/web-os-demo");
    for f in ["index.html", "os.css", "os.js"] {
        let _ = std::fs::write(format!("/tmp/web-os-demo/{f}"), "<!doctype html>\n<title>Web OS</title>\n<div id=\"desktop\"></div>\n");
    }
    let _diff = "--- a/index.html\n+++ b/index.html\n@@ -1,4 +1,6 @@\n <!doctype html>\n-<title>Untitled</title>\n+<title>Web OS</title>\n+<link rel=\"stylesheet\" href=\"os.css\">\n <body>\n+  <div id=\"desktop\"></div>\n </body>";
    let mut steps = vec![
        (300, Ev(json!({ "type": "ready", "session": "demo", "model": "claude/sonnet", "mode": "ask", "cwd": "/tmp/web-os-demo", "branch": "main", "effort": "high" }))),
        (100, Ev(json!({ "type": "models", "models": [
            { "spec": "claude/opus", "label": "Opus 5.5", "detail": "Most capable, for complex work", "efforts": ["low", "medium", "high", "xhigh", "max"] },
            { "spec": "claude/sonnet", "label": "Sonnet 5.5", "detail": "Best everyday balance of speed and skill", "efforts": ["low", "medium", "high", "xhigh", "max"] },
            { "spec": "claude/haiku", "label": "Haiku 5", "detail": "Fastest, for quick answers" },
            { "spec": "codex/gpt-5.5", "label": "GPT-5.5", "detail": "OpenAI's frontier coding model" },
            { "spec": "codex/gpt-5.5-fast", "label": "GPT-5.5 Fast", "detail": "" },
            { "spec": "codex/gpt-5.5-mini", "label": "GPT-5.5 mini", "detail": "Cheap and quick" },
            { "spec": "opencode/anthropic/claude-sonnet", "label": "Claude Sonnet via opencode", "detail": "" }
        ] }))),
        (1500, Type("Create a simple web OS with a desktop, a dock and draggable windows\r")),
        (300, Ev(json!({ "type": "turn_start" }))),
        (700, Ev(json!({ "type": "reasoning_delta", "id": "r1", "text": "The folder is empty, so I'll start from scratch: one HTML file, a stylesheet and a small script." }))),
        (1800, Ev(json!({ "type": "tool_start", "id": "t1", "name": "Bash", "title": "ls -la", "input": { "command": "ls -la", "description": "List the folder" } }))),
        (1400, Ev(json!({ "type": "tool_end", "id": "t1", "ok": true, "output": "total 0\ndrwxr-xr-x  2 dane  staff  64 Nov 19 16:40 .\ndrwxr-xr-x  5 dane  staff 160 Nov 19 16:39 .." }))),
        (500, Ev(json!({ "type": "text_delta", "id": "a1", "text": "The folder is empty. I'll build it in three files:\n\n- `index.html` — the desktop and dock\n- `os.css` — layout and window chrome\n- `os.js` — draggable windows" }))),
        (1200, Ev(json!({ "type": "todos", "todos": [{ "content": "Write the page structure", "status": "in_progress" }, { "content": "Style the desktop, dock and windows", "status": "pending" }, { "content": "Make windows draggable", "status": "pending" }] }))),
        (500, Ev(json!({ "type": "tool_start", "id": "t2", "name": "Write", "title": "index.html", "input": { "file_path": "index.html", "content": "<!doctype html>\n<title>Web OS</title>\n<div id=\"desktop\"></div>" } }))),
        (2200, Ev(json!({ "type": "tool_end", "id": "t2", "ok": true, "output": "File created successfully at: index.html" }))),
        (600, Ev(json!({ "type": "tool_start", "id": "t3", "name": "Edit", "title": "os.css", "input": { "file_path": "os.css", "old_string": "body { margin: 8px; }", "new_string": "body { margin: 0; background: #111; }" } }))),
        (900, Ev(json!({ "type": "tool_end", "id": "t3", "ok": true, "output": "" }))),
        (300, Ev(json!({ "type": "tool_start", "id": "t4", "name": "winfer · bg", "title": "start web-os static server", "input": { "action": "start", "cmd": "python3 -m http.server 8080", "name": "web-os static server" } }))),
        (400, Ev(json!({ "type": "tool_end", "id": "t4", "ok": true, "output": "started bg1 (pid 4242)" }))),
        (900, Ev(json!({ "type": "approval", "id": "ap1", "tool": "Bash", "title": "python3 -m http.server 8000", "detail": "", "questions": [] }))),
        (4500, Ev(json!({ "type": "approval", "id": "ap2", "tool": "", "title": "", "detail": "", "questions": [{ "header": "Style", "question": "Which look should the desktop have?", "multi": false, "options": [{ "label": "Classic", "description": "Platinum-grey, beveled windows" }, { "label": "Modern", "description": "Glass blur, rounded corners" }] }] }))),
        (3500, Ev(json!({ "type": "notice", "text": "Context is 68% full. Run /compact to free space." }))),
        (1200, Ev(json!({ "type": "text", "id": "a2", "text": "Done. The page now has a **desktop**, a **dock** and draggable windows.\n\n```bash\npython3 -m http.server 8000\n```\n\nOpen `http://localhost:8000` to try it." }))),
        (400, Ev(json!({ "type": "turn_done" }))),
    ];
    match mode {
        "phone" => {
            steps.truncate(2);
            steps.push((300, Type("Set up the web OS project\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((500, Ev(json!({ "type": "tool_start", "id": "p1", "name": "Bash", "title": "ls -la", "input": { "command": "ls -la" } }))));
            steps.push((800, Ev(json!({ "type": "tool_end", "id": "p1", "ok": true, "output": "total 0" }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "pa1", "text": "The folder is empty. Before I start the server I need your go-ahead." }))));
            steps.push((0, Gate("/tmp/winfer-demo-approval")));
            steps.push((200, Ev(json!({ "type": "approval", "id": "pap1", "tool": "Bash", "title": "python3 -m http.server 8000", "detail": "python3 -m http.server 8000", "questions": [] }))));
            steps.push((0, Gate("/tmp/winfer-demo-form")));
            steps.push((200, Ev(json!({ "type": "approval", "id": "pap2", "tool": "", "title": "", "detail": "", "questions": [
                { "header": "Style", "question": "Which look should the desktop have?", "multi": false, "options": [{ "label": "Classic", "description": "Platinum-grey, beveled windows" }, { "label": "Modern", "description": "Glass blur, rounded corners" }] },
                { "header": "Dock", "question": "Where should the dock go?", "multi": false, "options": [{ "label": "Bottom", "description": "" }, { "label": "Left", "description": "" }] }
            ] }))));
        }
        "agents" => {
            // The live subagent tree: three subagents, one finishing, one failing, one still going.
            steps.truncate(2);
            steps.push((300, Type("Find why the login test is flaky\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((300, Ev(json!({ "type": "tool_start", "id": "ag1", "name": "Agent", "title": "Map the auth flow", "input": { "subagent_type": "Explore" } }))));
            steps.push((100, Ev(json!({ "type": "task", "id": "s1", "tool_id": "ag1", "agent": "Explore", "description": "Map the auth flow", "prompt": "Find where the session token is refreshed and whether the login test can race it.", "model": "claude/haiku", "status": "running", "tools": 3, "last": "Grep \"session_token\" src/" }))));
            let sub = |event: serde_json::Value| Ev(json!({ "type": "sub", "task": "s1", "event": event }));
            steps.push((100, sub(json!({ "type": "text", "id": "s1-a", "text": "I'll search for the token handling first." }))));
            steps.push((100, sub(json!({ "type": "tool_start", "id": "s1-g", "name": "Grep", "title": "session_token src/" }))));
            steps.push((100, sub(json!({ "type": "tool_end", "id": "s1-g", "ok": true, "output": "src/auth/session.ts:14\nsrc/auth/refresh.ts:9" }))));
            steps.push((100, sub(json!({ "type": "tool_start", "id": "s1-r", "name": "Read", "title": "src/auth/refresh.ts" }))));
            steps.push((100, sub(json!({ "type": "tool_end", "id": "s1-r", "ok": true, "output": "setInterval(refresh, 30_000)" }))));
            steps.push((100, sub(json!({ "type": "text", "id": "s1-b", "text": "The token is refreshed on a **30 s timer**; a refresh between sign-in and the check makes the test flaky." }))));
            steps.push((100, Ev(json!({ "type": "task", "id": "s4", "parent": "s1", "agent": "Explore", "description": "Read the auth docs", "status": "done", "tools": 2 }))));
            steps.push((300, Ev(json!({ "type": "task", "id": "s2", "agent": "general", "description": "Rerun the login test 20 times", "model": "claude/sonnet", "status": "running", "tools": 1, "last": "Bash npm test -- login --repeat 20" }))));
            steps.push((300, Ev(json!({ "type": "task", "id": "s3", "agent": "Explore", "description": "Check CI logs for timeouts", "model": "claude/haiku", "status": "running", "tools": 2, "last": "Read .github/workflows/ci.yml" }))));
            steps.push((900, Ev(json!({ "type": "task", "id": "s1", "tools": 5, "last": "Read src/auth/session.ts" }))));
            steps.push((900, Ev(json!({ "type": "task", "id": "s1", "tools": 7, "last": "Read src/auth/refresh.ts", "status": "done" }))));
            steps.push((0, Ev(json!({ "type": "tool_end", "id": "ag1", "ok": true, "output": "The session token is refreshed in src/auth/refresh.ts on a 30 s timer, and the login test checks it right after sign-in, so a refresh in between makes it flaky." }))));
            steps.push((700, Ev(json!({ "type": "task", "id": "s3", "tools": 4, "last": "No CI run in the last 30 days", "status": "failed" }))));
            steps.push((700, Ev(json!({ "type": "task", "id": "s2", "tools": 2, "last": "7 of 20 runs passed so far" }))));
        }
        "welcome" | "setup" | "setup-failed" => steps.truncate(2),
        // Out of usage, as the harness reports it: the reply, its notice, then the wait.
        "compact" => {
            // Three compactions: one whose summary is written in the open, one that only tells when
            // it starts and ends, one that fails.
            steps.truncate(2);
            let usage = |context: u64| Ev(json!({ "type": "usage", "context": context, "window": 200_000, "input": 900_000, "cached": 800_000, "output": 21_000 }));
            let start = |before: u64, streams: bool| Ev(json!({ "type": "notice", "text": "Compacting the conversation…", "compaction": { "state": "running", "before": before, "streams": streams } }));
            let mut turn = |id: &str, ask: &'static str, answer: &str, context: u64| {
                steps.push((600, Type(ask)));
                steps.push((200, Ev(json!({ "type": "turn_start" }))));
                steps.push((300, Ev(json!({ "type": "tool_start", "id": format!("{id}-t"), "name": "Read", "title": "src/sync.rs", "input": { "file_path": "src/sync.rs" } }))));
                steps.push((300, Ev(json!({ "type": "tool_end", "id": format!("{id}-t"), "ok": true, "output": "fn sync() {}" }))));
                steps.push((300, Ev(json!({ "type": "text", "id": format!("{id}-a"), "text": answer }))));
                steps.push((100, usage(context)));
                steps.push((100, Ev(json!({ "type": "turn_done", "ms": 64_000 }))));
            };
            turn("c1", "Why does the sync drop changes when two devices edit at once?\r", "Both devices write the whole record, so the later one wins. I'd merge field by field with a timestamp each, and keep the loser in the history.", 116_000);
            steps.push((200, Ev(json!({ "type": "turn_start" }))));
            steps.push((50, start(116_000, true)));
            let summary = "## Goal\nStop the sync from dropping changes when two devices edit the same record at once.\n\n## What we know\n- `src/sync.rs` writes the **whole record**, so the later device wins.\n- The server keeps no history, so a lost change can't be brought back.\n\n## Decided\n1. Merge field by field, with a timestamp per field.\n2. Keep the losing value in the history.\n\n## Next\nWrite `merge_fields` and its tests, then migrate the stored records.";
            let chars: Vec<char> = summary.chars().collect();
            for (i, piece) in chars.chunks(14).enumerate() {
                steps.push((if i == 0 { 3500 } else { 140 }, Ev(json!({ "type": "compaction_update", "text": piece.iter().collect::<String>() }))));
            }
            steps.push((300, Ev(json!({ "type": "notice", "text": "Context compacted.", "compaction": { "state": "done", "before": 116_000, "after": 14_200, "ms": 8_700, "summary": summary } }))));
            steps.push((50, Ev(json!({ "type": "turn_done" }))));
            let mut turn = |id: &str, ask: &'static str, answer: &str, context: u64| {
                steps.push((4000, Type(ask)));
                steps.push((200, Ev(json!({ "type": "turn_start" }))));
                steps.push((900, Ev(json!({ "type": "text", "id": format!("{id}-a"), "text": answer }))));
                steps.push((100, usage(context)));
                steps.push((100, Ev(json!({ "type": "turn_done", "ms": 41_000 }))));
            };
            turn("c2", "Write merge_fields and its tests\r", "`merge_fields` is in `src/sync.rs`, with four tests for edits to the same field, to different fields, deletions and equal timestamps.", 121_400);
            steps.push((200, Ev(json!({ "type": "turn_start" }))));
            steps.push((50, start(121_400, false)));
            steps.push((6000, Ev(json!({ "type": "notice", "text": "Context compacted.", "compaction": { "state": "done", "before": 121_400, "after": null, "ms": 6_000, "summary": null } }))));
            steps.push((200, Ev(json!({ "type": "compaction_update", "after": 18_900 }))));
            steps.push((50, Ev(json!({ "type": "turn_done" }))));
            steps.push((4000, Ev(json!({ "type": "turn_start" }))));
            steps.push((50, start(18_900, false)));
            steps.push((3000, Ev(json!({ "type": "notice", "text": "Couldn't compact the context: Overloaded", "compaction": { "state": "failed", "error": "The service is overloaded, try again in a moment" } }))));
            steps.push((50, Ev(json!({ "type": "turn_done" }))));
        }
        "limit" => {
            steps.truncate(2);
            let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) + 100 * 60_000;
            steps.push((300, Type("Move the settings page to the new layout\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "l1", "text": "I'll start with the sidebar." }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "l2", "text": "You've hit your 5-hour limit · resets 11:30pm" }))));
            steps.push((100, Ev(json!({ "type": "notice", "text": "Out of usage. Paused: the limit resets in 1h 40m, then this session continues. Messages sent meanwhile are queued; Esc stops waiting." }))));
            steps.push((100, Ev(json!({ "type": "limit_wait", "until": until, "queued": 1 }))));
            steps.push((100, Ev(json!({ "type": "notice", "text": "Queued until the usage limit resets (1 waiting)." }))));
            steps.push((100, Ev(json!({ "type": "turn_done" }))));
        }
        "draft" => {
            steps.truncate(2);
            steps.push((600, Type("Add a settings window")));
        }
        // A `/btw` side question and its markdown answer, in the By the way sheet.
        "btw" => {
            steps.truncate(2);
            steps.push((600, Type("/btw How far done is it?\r")));
            steps.push((900, Ev(json!({ "type": "btw", "id": "btw-1", "answer": "The **Branches & worktrees page is nearly done**. It's in the final test run before committing.\n\n**Done:**\n- **Page module:** `branches_page.rs` has three views: local branches and worktrees, remote branches, and open PRs.\n- **Wiring:**\n  - Opens from the command palette (⌘⇧G).\n  - Has a sidebar \"Manage branches\" entry.\n- **Tests:** 993 passed.\n\n**Remaining:**\n- The last test run is still going.\n- Then commit, which hasn't happened yet.\n\nNothing is pushed. The earlier commits (`af50d7f5`, `3b5c5091`) are still local only." }))));
        }
        "fast" => {
            steps.truncate(2);
            steps.push((300, Ev(json!({ "type": "ready", "session": "demo", "model": "codex/gpt-6-luna", "mode": "ask", "cwd": "/tmp/web-os-demo", "branch": "main", "effort": "high" }))));
        }
        // Pictures and pages: `show_image` (kept through the real backend path), a markdown
        // image, and a `show_html` page drawn with the theme's variables.
        "media" => {
            steps.truncate(2);
            let shot = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/screenshots/overview.png");
            let (_, reply) = winfer_backend::media::show_image(&json!({ "path": shot.display().to_string() }), std::path::Path::new("/"), &winfer_core::backend::data_dir());
            let logo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../mobile/public/icons/icon-192.png");
            // Markdown link targets can't hold spaces: agents write them as %20.
            let logo = logo.canonicalize().unwrap_or(logo).display().to_string().replace(' ', "%20");
            steps.push((300, Type("Show me the overview screen and how the release pipeline fits together\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((300, Ev(json!({ "type": "tool_start", "id": "m1", "name": "winfer · show_image", "title": "overview.png", "input": { "path": shot.display().to_string(), "caption": "The overview screen after the change: workspaces on the left, live agents in the grid.", "alt": "winfer overview with four agent panes" } }))));
            steps.push((300, Ev(json!({ "type": "tool_end", "id": "m1", "ok": true, "output": reply }))));
            // `WINFER_NATIVE_DEMO_GATE=1`: wait for /tmp/winfer-media-gate here, to look at the picture first.
            if std::env::var_os("WINFER_NATIVE_DEMO_GATE").is_some() {
                steps.push((100, Gate("/tmp/winfer-media-gate")));
            }
            steps.push((300, Ev(json!({ "type": "text", "id": "ma1", "text": format!("And the app icon, as a markdown image:\n\n![winfer logo]({logo})\n\nAnd the pipeline:") }))));
            steps.push((300, Ev(json!({ "type": "tool_start", "id": "m2", "name": "winfer · show_html", "title": "Release pipeline", "input": { "title": "Release pipeline", "html": DEMO_PAGE } }))));
            steps.push((300, Ev(json!({ "type": "tool_end", "id": "m2", "ok": true, "output": "Shown to the user in the chat as a rendered preview." }))));
            steps.push((300, Ev(json!({ "type": "tool_start", "id": "m3", "name": "winfer · show_html", "title": "Canvas animation", "input": { "title": "Canvas animation", "html": CANVAS_PAGE } }))));
            steps.push((300, Ev(json!({ "type": "tool_end", "id": "m3", "ok": true, "output": "Shown to the user in the chat as a rendered preview." }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "ma2", "text": "Signing is the slow step; everything before it runs in parallel." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
        }
        // A server's setup as its card, in every state: `servers` (asked, under way), `servers-over`
        // (ready, not everything arrived, failed) and `servers-many`.
        "servers" | "servers-instabox" | "servers-over" | "servers-many" => {
            steps.truncate(2);
            steps.push((100, Type("setup a medium sized, cost-efficient vultr machine\r")));
            steps.push((100, Ev(json!({ "type": "turn_start" }))));
            for (i, (name, mark)) in crate::ui::root::server_card::demo(mode).into_iter().enumerate() {
                let id = format!("srv{i}");
                if i > 0 && mode != "servers-many" {
                    steps.push((50, Ev(json!({ "type": "text", "id": format!("st{i}"), "text": "I picked 4 cores and 8 GB in Frankfurt. The 2-core, 4 GB size would be $20." }))));
                }
                steps.push((50, Ev(json!({ "type": "tool_start", "id": id, "name": "winfer · cloud_servers", "title": "", "input": { "action": "create", "provider": "vultr", "name": name } }))));
                steps.push((50, Ev(json!({ "type": "tool_end", "id": id, "ok": true, "output": mark }))));
            }
            steps.push((100, Ev(json!({ "type": "text", "id": "st", "text": "I'll tell you when it's ready." }))));
            steps.push((100, Ev(json!({ "type": "turn_done" }))));
        }
        "viz" => {
            steps.truncate(2);
            steps.push((300, Type("Show me how the build time splits up\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((400, Ev(json!({ "type": "tool_start", "id": "v0", "name": "Bash", "title": "cargo build --timings", "input": { "command": "cargo build --timings" } }))));
            steps.push((500, Ev(json!({ "type": "tool_end", "id": "v0", "ok": true, "output": "Finished" }))));
            steps.push((300, Ev(json!({ "type": "tool_start", "id": "v1", "name": "winfer · visualize", "title": "Build time report", "input": { "title": "Build time report", "subtitle": "cargo build --timings, release", "blocks": [
                { "type": "stats", "items": [{ "label": "Total", "value": "41.2 s", "delta": "-8% vs last week" }, { "label": "Crates", "value": "318" }, { "label": "Cache hits", "value": "92%", "note": "sccache" }] },
                { "type": "pie", "ring": true, "title": "Where the time goes", "center": { "value": "41 s", "label": "total" }, "unit": "s", "slices": [{ "label": "gpui", "value": 14.2 }, { "label": "winfer-app", "value": 11.1 }, { "label": "winfer-backend", "value": 8.4 }, { "label": "tokio", "value": 3.2 }, { "label": "serde", "value": 2.1 }, { "label": "other", "value": 2.2 }] },
                { "type": "bar", "title": "Seconds per crate", "unit": "s", "labels": ["gpui", "winfer-app", "winfer-backend", "tokio"], "series": [{ "name": "Debug", "values": [9.1, 7.4, 5.2, 2.0] }, { "name": "Release", "values": [14.2, 11.1, 8.4, 3.2] }] },
                { "type": "line", "area": true, "title": "Build time, last 8 runs", "unit": "s", "labels": ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun", "Mon"], "series": [{ "name": "Release", "values": [52, 49, 47, 51, 44, 43, 42, 41.2] }] },
                { "type": "bar", "orientation": "vertical", "stacked": true, "title": "Stacked by phase", "labels": ["Mon", "Tue", "Wed", "Thu"], "series": [{ "name": "Compile", "values": [30, 28, 27, 25] }, { "name": "Link", "values": [12, 11, 12, 10] }, { "name": "Other", "values": [4, 3, 4, 3] }] },
                { "type": "progress", "title": "Budget", "items": [{ "label": "CI minutes", "value": 72 }, { "label": "Disk", "value": 18, "max": 50 }] },
                { "type": "table", "title": "Slowest crates", "columns": ["Crate", { "key": "t", "label": "Time" }, "Note"], "rows": [["gpui", 14.2, "proc macros"], ["winfer-app", 11.1, "large file"], { "Crate": "winfer-backend", "t": 8.4, "Note": "" }] },
                { "type": "text", "markdown": "**gpui** dominates; a shared target dir would cut about 10 s." }
            ] } }))));
            steps.push((300, Ev(json!({ "type": "tool_end", "id": "v1", "ok": true, "output": "Shown to the user in the chat: 1 stat row." }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "va1", "text": "Two crates make up 60% of the build." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
        }
        "table" => {
            steps.truncate(2);
            steps.push((300, Type("Compare the build profiles\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((400, Ev(json!({ "type": "text", "id": "ta1", "text": "Here is how the profiles compare:\n\n| Profile | Time | Size | Notes |\n|:--------|-----:|-----:|:-----:|\n| debug | 9.1 s | 212 MB | fast incremental |\n| release | 41.2 s | 38 MB | `lto = thin` |\n| bench | 44.8 s | 41 MB | **slowest** |\n\nUse `release` for shipping and `debug` while iterating." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
        }
        "bgnotes" => {
            steps.truncate(2);
            steps.push((300, Type("Test the signed saves\r")));
            steps.push((200, Ev(json!({ "type": "turn_start" }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "bn1", "text": "I'll run the signed save test, then start the listener." }))));
            steps.push((200, Ev(json!({ "type": "tool_start", "id": "bn-t1", "name": "Read", "title": "src/auth.rs", "input": { "file_path": "src/auth.rs" } }))));
            steps.push((200, Ev(json!({ "type": "tool_end", "id": "bn-t1", "ok": true, "output": "ok" }))));
            steps.push((200, Ev(json!({ "type": "notice", "text": "Background task bg1 \"Test signed development mapping saves\" (`cargo test`) exited with code 0 after 24s. No new output." }))));
            steps.push((200, Ev(json!({ "type": "notice", "text": "Background task bg2 \"Start paired LAN listener\" (`./listen.sh`) exited with code 1 after 3s. Its output since your last read:\nerror: address in use" }))));
            steps.push((200, Ev(json!({ "type": "notice", "text": "Background task bg3 \"Build signed-save test APK\" (`./gradlew assemble`) exited with code 0 after 184s. No new output." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
        }
        "handoff" => {
            steps.truncate(2);
            steps.push((200, Ev(json!({ "type": "ready", "session": "demo", "model": "claude/fable", "mode": "ask", "cwd": "/tmp/web-os-demo", "branch": "main", "effort": "high" }))));
            steps.push((300, Type("Sketch the auth middleware\r")));
            steps.push((200, Ev(json!({ "type": "turn_start" }))));
            steps.push((300, Ev(json!({ "type": "model", "model": "claude-fable-5-2" }))));
            steps.push((400, Ev(json!({ "type": "text", "id": "ha1", "text": "I've mapped out the JWT verification middleware and added session cookie parsing in `src/auth.rs`." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
            steps.push((500, Ev(json!({ "type": "handoff", "from_model": "claude/fable", "from_actual": "claude-fable-5-2", "to_model": "agy/gemini-4-neon", "replace": false }))));
            steps.push((50, Ev(json!({ "type": "model", "model": "agy/gemini-4-neon" }))));
            steps.push((400, Type("Now add unit tests for expired tokens\r")));
            steps.push((200, Ev(json!({ "type": "turn_start" }))));
            steps.push((400, Ev(json!({ "type": "text", "id": "ha2", "text": "Continuing from the middleware in `src/auth.rs`, I'll add unit tests covering expired JWTs and missing cookies." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
        }
        "tasklog" => {
            steps.truncate(2);
            steps.push((300, Type("Run the background build & test watcher\r")));
            steps.push((200, Ev(json!({ "type": "turn_start" }))));
            steps.push((200, Ev(json!({ "type": "task", "id": "bg-demo", "title": "Live build & test watcher", "description": "cargo watch -x test", "status": "running", "output_file": "/tmp/web-os-demo/watch.log", "last": "Watching native/crates/winfer-app…" }))));
            steps.push((400, OpenTaskLog("bg-demo")));
            let mut lines: Vec<String> = (1..=60).map(|i| format!("[16:10:{:02}] step {i:03}: compiling & testing module_{i:02} ... ok", i % 60)).collect();
            steps.push((150, Ev(json!({ "type": "task_log", "id": "bg-demo", "file": "/tmp/web-os-demo/watch.log", "text": lines.join("\n") }))));
            for i in 61..=180 {
                lines.push(format!("[16:{:02}:{:02}] live log {i:03}: streaming background shell output ... ok", 10 + (i / 60), i % 60));
                steps.push((900, Ev(json!({ "type": "task_log", "id": "bg-demo", "file": "/tmp/web-os-demo/watch.log", "text": lines.join("\n") }))));
            }
        }
        // `WINFER_NATIVE_CODE_DEMO=home` (see `session::demo_mode`): Home's conductor, a fork's
        // orchestrator, an agent asking to run something, an agent at work.
        "home-conductor" => {
            steps.truncate(2);
            steps.push((300, Type("Add CSV export to the reports page in web, fix the flaky login test in api, and bump tokio on mac-studio\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            for (i, t) in ["Task 2 · fork · web", "Task 1 · light · api", "Task 3 · remote · mac-studio"].into_iter().enumerate() {
                steps.push((200, Ev(json!({ "type": "tool_start", "id": format!("h{i}"), "name": "winfer · update_task", "title": t, "input": {} }))));
                steps.push((200, Ev(json!({ "type": "tool_end", "id": format!("h{i}"), "ok": true, "output": "ok" }))));
            }
            steps.push((400, Ev(json!({ "type": "text", "id": "ha1", "text": "Three tasks are under way:\n\n- **Task 2**: CSV export is the bigger one, so it has its own orchestrator and three agents.\n- Task 1: the login flake is a one-agent fix.\n- Task 3 runs on mac-studio and is ready to merge.\n\nTask 2 needs you: its orchestrator asks what the export should include." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
            // App events, two at a time, so they show as rows rather than one folded summary.
            for (i, (event, reply)) in [
                ("[winfer] Task 1 (web): **Root cause found**: the login test races the session cookie. A fix is on its branch and CI is running it 20 times.\r", "[silent]"),
                ("[winfer] Task 3 (mac-studio/core): tokio is at 1.48 and all `deprecations` are fixed. 412 tests pass; ready to merge.\r", "Task 3 is ready to merge."),
                ("[winfer] Task 2 (web): ## Export decision\n\nShould Export include only the filtered rows, the whole report, or ask every time?\r", "Task 2 needs your decision."),
                ("[winfer] Task 4 · web/3 (Codex) hit an error: hdiutil says Resource busy; a rerun started.\r", "That's a flaky bundle step; I'm watching the rerun."),
            ].into_iter().enumerate() {
                steps.push((300, Type(event)));
                steps.push((200, Ev(json!({ "type": "turn_start" }))));
                steps.push((100, Ev(json!({ "type": "text", "id": format!("he{i}"), "text": reply }))));
                steps.push((100, Ev(json!({ "type": "turn_done" }))));
            }
        }
        "home-orch" => {
            steps.truncate(2);
            steps.push((300, Type("Add CSV export to the reports page. Respect the current filters, stream big exports, cover it with an e2e test.\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "o1", "text": "Plan: three agents in their own worktrees off `main`.\n\n- **backend**: `GET /reports/:id/export.csv`, streamed\n- **frontend**: Export button and a progress toast\n- **tests**: Playwright e2e for a 10k-row report" }))));
            for (i, t) in ["backend · Sonnet · winfer/t2-backend", "frontend · Sonnet · winfer/t2-frontend", "tests · Haiku · winfer/t2-tests"].into_iter().enumerate() {
                steps.push((200, Ev(json!({ "type": "tool_start", "id": format!("s{i}"), "name": "winfer · spawn_agent", "title": t, "input": {} }))));
                steps.push((200, Ev(json!({ "type": "tool_end", "id": format!("s{i}"), "ok": true, "output": "started" }))));
            }
            steps.push((300, Ev(json!({ "type": "text", "id": "o2", "text": "**tests** is done and green on its branch; **backend** waits for an install approval.\n\nBefore **frontend** wires the button I need one decision: should Export include only the rows the current filters show (my pick), the whole report, or ask every time?" }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
        }
        "home-ask" => {
            steps[2] = (1500, Type("Add GET /reports/:id/export.csv. Stream the rows and reuse the ReportQuery filters.\r"));
            steps.truncate(16);
        }
        "home-work" => {
            steps[2] = (1500, Type("Find why login.spec.ts fails about 1 in 8 runs on CI and fix it, no retries.\r"));
            steps.truncate(15);
        }
        // Questions taking over the composer: three steps, the last one multi-select.
        "ask" => {
            steps.truncate(2);
            steps.push((300, Type("Sweep the icons across the app\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((300, Ev(json!({ "type": "text", "id": "q0", "text": "Before I touch the icons, three quick decisions." }))));
            steps.push((300, Ev(json!({ "type": "approval", "id": "aq1", "tool": "", "title": "", "detail": "", "questions": [
                { "header": "Logos", "question": "Should provider logos keep their brand colour, or be monochrome like the other icons?", "multi": false, "options": [{ "label": "Brand colour (Recommended)", "description": "Easier to tell providers apart" }, { "label": "Monochrome", "description": "Quieter, harder to tell apart at 14 px" }] },
                { "header": "Icon size", "question": "Which size should icons use in rows and buttons?", "multi": false, "options": [{ "label": "14 px", "description": "Denser, matches 12 px text" }, { "label": "16 px", "description": "Current sidebar and toolbar size" }, { "label": "Follow the text size", "description": "Scales with the terminal text setting" }] },
                { "header": "Scope", "question": "Which views should the icon sweep cover in this pass?", "multi": true, "options": [{ "label": "Sidebar", "description": "Thread cards, footer, search row" }, { "label": "Pane headers", "description": "Tile and actions" }, { "label": "Command palette", "description": "" }, { "label": "Settings", "description": "" }] }
            ] }))));
        }
        // Transcript rows: thinking, reads and edits in one group, then an answered question. Open
        // by default (see `CodeView::new`) so the grid, hover and connector line can be checked.
        "rows" => {
            steps.truncate(2);
            steps.push((300, Type("Tidy the server and rename the route\r")));
            steps.push((300, Ev(json!({ "type": "turn_start" }))));
            steps.push((200, Ev(json!({ "type": "reasoning_delta", "id": "r1", "text": "I'll read the server first, then rename the route and update its callers." }))));
            steps.push((200, Ev(json!({ "type": "tool_start", "id": "t1", "name": "Read", "title": "server.js", "input": { "file_path": "server.js" } }))));
            steps.push((200, Ev(json!({ "type": "tool_end", "id": "t1", "ok": true, "output": "const app = express();" }))));
            steps.push((200, Ev(json!({ "type": "reasoning_delta", "id": "r2", "text": "The route lives in one place, so a single edit is enough." }))));
            steps.push((200, Ev(json!({ "type": "tool_start", "id": "t2", "name": "Edit", "title": "server.js", "input": { "file_path": "server.js", "old_string": "app.get('/old', h)", "new_string": "app.get('/new', h)" } }))));
            steps.push((200, Ev(json!({ "type": "tool_end", "id": "t2", "ok": true, "output": "", "diff": "--- a/server.js\n+++ b/server.js\n@@ -1,2 +1,2 @@\n-app.get('/old', h)\n+app.get('/new', h)\n app.listen(3000)" }))));
            steps.push((200, Ev(json!({ "type": "tool_start", "id": "t3", "name": "Bash", "title": "npm test", "input": { "command": "npm test" } }))));
            steps.push((200, Ev(json!({ "type": "tool_end", "id": "t3", "ok": true, "output": "3 passing" }))));
            steps.push((200, Ev(json!({ "type": "notice", "text": "\u{2063}answered:Answered 2 questions\nLogos: Brand colour \u{b7} Icon size: 16 px" }))));
            steps.push((200, Ev(json!({ "type": "text", "id": "a1", "text": "Done: the route is now `/new` and the tests pass." }))));
            steps.push((200, Ev(json!({ "type": "turn_done" }))));
        }
        // Several finished turns with long answers, so the step rail has ticks to jump between.
        "steps" => {
            steps.truncate(2);
            let asks = [
                "Explain how the retry helper works\r",
                "Add exponential backoff with jitter\r",
                "Write tests for the new backoff\r",
                "Make the max delay configurable\r",
                "Summarize everything we changed\r",
            ];
            for (n, ask) in asks.iter().enumerate() {
                steps.push((300, Type(ask)));
                steps.push((200, Ev(json!({ "type": "turn_start" }))));
                let body: String = (1..=8).map(|p| format!("Paragraph {p} of answer {}: the retry loop calls the function, waits, and tries again until it runs out of attempts. Each wait doubles, with a little jitter so many clients don't retry in lockstep.\n\n", n + 1)).collect();
                steps.push((200, Ev(json!({ "type": "text", "id": format!("a{n}"), "text": body }))));
                steps.push((200, Ev(json!({ "type": "turn_done" }))));
            }
        }
        // The pickers open right after the model list arrives, so they can be checked on their own.
        m if m.starts_with("swarm") => return swarm_steps(mode),
        "model" | "mode" | "effort" => {
            steps.truncate(2);
            steps.push((1200, Type(match mode { "model" => "/model\r", "mode" => "/mode\r", _ => "/effort\r" })));
        }
        _ => {}
    }
    steps
}

/// The `swarm` demos' board (seq, author, minutes from the start, kind, text), shaped like agy's
/// `board.jsonl`.
const SWARM_POSTS: &[(u64, &str, f64, &str, &str)] = &[
    (1, "coordinator", 0.1, "brief", "@parser You own `ItemParser.swift` and `ItemParserTests.swift`. Fix PoE 2 weapon and advanced-tooltip parsing: inline Item Level, standalone damage lines, `{ … }` mod headers, inline roll ranges. Leave `PriceEstimator.swift` to @trade. Post `[parser-ready]` once `ParsedItem` carries the new fields, `[done]` with the tests you added."),
    (2, "coordinator", 0.2, "brief", "@trade You own `PriceEstimator.swift` and `TradeTests.swift`. Move ilvl/quality into typeFilters, cap confidence on broad searches, keep exact +X skill-level filters. Wait for `[parser-ready]` from @parser first."),
    (3, "coordinator", 0.2, "brief", "@overlay You own `Sources/ExileLens/Overlay*`. Polish the price card: loading skeleton, error banner, confidence badge. Don't touch ExileLensCore. Post `[ready-for-verify]` to @verifier when done."),
    (4, "coordinator", 0.3, "brief", "@verifier You are QA and never edit sources. When a worker posts `[ready-for-verify]`, run `swift test` and `build_app.sh`, relaunch `dist/ExileLens.app`, and report back to the owner."),
    (5, "coordinator", 0.4, "brief", "@monitor You are this swarm's stall monitor. Post only to break a stall."),
    (6, "parser", 1.5, "", "@trade [parser-ready] `ParsedItem` now carries `itemLevel`, `quality`, `requirements` and exact mod kinds (`.enchant`, `.implicit`, `.explicit`, `.rune`)."),
    (7, "trade", 2.0, "", "@parser Does inline `Requires:` parsing land in the same struct?"),
    (8, "parser", 2.3, "", "@trade Yes, `requirements` on `ParsedItem`, inline and block form."),
    (9, "overlay", 2.8, "", "Reading `OverlayView.swift` and `PriceCard.swift`; starting with the loading skeleton."),
    (10, "verifier", 3.0, "", "Baseline: `swift test` 31/33 passing, 2 failures in `ItemParserTests`, expected while @parser is on them."),
    (11, "parser", 3.6, "", "@verifier Both failures are the advanced-tooltip cases."),
    (12, "trade", 4.2, "", "Moving `ilvl` and `quality` from `miscFilters` into `typeFilters` to match `/api/trade2/data/filters`."),
    (13, "overlay", 4.9, "", "@coordinator Is `PriceEstimate.note` safe to show verbatim, or should the overlay rephrase it?"),
    (14, "coordinator", 5.2, "", "@overlay Verbatim, single line, truncated with a tooltip."),
    (15, "parser", 5.9, "", "Inline `Item Level 70` and standalone damage lines parse; on to `{ … }` mod headers."),
    (16, "trade", 6.4, "", "Capping `confidence` at `.low` from 5000 matches and `.medium` from 1000."),
    (17, "verifier", 6.8, "", "@trade The `TradeTests` fixtures have 1200 matches, so the `.medium` cap changes one assertion."),
    (18, "trade", 7.1, "", "@verifier Good catch, updating `testTrimmedMeanAndBucketsResistExtremeOutliers`."),
    (19, "overlay", 7.7, "", "Loading skeleton done; error banner next."),
    (20, "parser", 8.3, "", "Exact `+X` skill-level filters kept: `+3 to Level of all Melee Skills` stays `minValue == 3`."),
    (21, "monitor", 8.9, "", "Everyone posted in the last 3 minutes. No stall."),
    (22, "trade", 9.4, "", "Broad-search note added in `buildEstimate` when there is no other note and 5000+ matches."),
    (23, "parser", 9.9, "", "Added `testParsesTempestHungerAdvancedTooltipAndExactSkillLevelFilter`."),
    (24, "verifier", 10.3, "", "@parser Ran your new test locally; it passes."),
    (25, "overlay", 10.8, "", "Error banner wired to `PriceEstimator.Error`; on to the confidence badge."),
    (26, "trade", 11.2, "", "Running `swift test` before handing off."),
    (27, "parser", 11.6, "", "@coordinator [done] Weapon and advanced-tooltip parsing fixed: Tempest Hunger, inline Item Level, standalone damage lines, `{ … }` mod headers, inline roll ranges.\n- Added `testParsesTempestHungerAdvancedTooltipAndExactSkillLevelFilter`.\n- `swift test` 35/35."),
    (28, "coordinator", 11.8, "", "@parser Thanks. Stand by for notes from @verifier."),
    (29, "trade", 12.3, "", "@verifier [ready-for-verify] `ilvl` and `quality` now live in `typeFilters`. Confidence is capped at `.low` from 5000 matches and `.medium` from 1000, and `buildEstimate` adds a broad-search note.\n- `testTrimmedMeanAndBucketsResistExtremeOutliers` covers 1500 and 10 000 matches.\n- `+3 to Level of all Melee Skills` is auto-selected with `minValue == 3`."),
    (30, "verifier", 13.4, "", "@trade @parser [done] `swift test` 35/35, no warnings. `build_app.sh` succeeded with no warnings, and `codesign` is valid on `dist/ExileLens.app`."),
    (31, "trade", 13.7, "", "@coordinator [done] Filters match `/api/trade2/data/filters`; confidence is capped; outlier buckets resist extremes."),
    (32, "overlay", 14.0, "", "@coordinator Should the confidence badge show on `.low` too, or hide it?"),
    (33, "coordinator", 14.3, "", "@overlay Show it on every level, `.low` muted, with the broad-search note as its tooltip."),
    (34, "monitor", 16.2, "", "@overlay Nothing from you since #32. Still on the badge?"),
    (35, "overlay", 16.5, "", "@monitor Still on it. Badge done, wiring the tooltip, about three minutes."),
    (36, "verifier", 16.8, "", "@overlay Standing by for `[ready-for-verify]`; I'll relaunch the app when it lands."),
];

/// An Antigravity `/swarm` mid-run (`swarm`), stalled (`swarm-stalled`) or finished (`swarm-done`);
/// `swarm-timeline`, `swarm-messages`, `swarm-post` and `swarm-worker` also open its view.
fn swarm_steps(mode: &str) -> Vec<(u64, Step)> {
    use Step::*;
    let view = match mode {
        "swarm-timeline" => Some("timeline"),
        "swarm-messages" => Some("messages"),
        "swarm-post" => Some("post:29"),
        "swarm-worker" => Some("member:overlay"),
        _ => None,
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let span = if mode == "swarm-stalled" { 19.0 } else { 17.0 };
    let t0 = now - (span * 60_000.0) as i64 + 4000;
    let mut posts: Vec<&(u64, &str, f64, &str, &str)> = SWARM_POSTS.iter().collect();
    if mode == "swarm-stalled" {
        posts.retain(|p| p.0 < 35);
    }
    let done = mode == "swarm-done";
    let extra = [
        (37, "overlay", 17.6, "", "@verifier [ready-for-verify] Loading skeleton, error banner and a confidence badge on every level, `.low` muted with the broad-search note as its tooltip."),
        (38, "verifier", 19.9, "", "@overlay @coordinator [done] `swift test` 35/35, `build_app.sh` clean, relaunched `dist/ExileLens.app`; the overlay shows all three states."),
        (39, "coordinator", 20.6, "", "[done] ExileLens verified: parsing, trade filters and the overlay landed; 35/35 tests and a clean build."),
    ];
    let t0 = if done { t0 - 4 * 60_000 } else { t0 };
    if done {
        posts.extend(extra.iter());
    }
    let json_posts: Vec<Value> = posts.iter().map(|(seq, agent, min, kind, text)| {
        let at = t0 + (min * 60_000.0) as i64;
        let secs = (at / 1000) as i64;
        let local = secs + winfer_core::reminders::local_offset(secs);
        json!({ "seq": seq, "agent": agent, "kind": kind, "text": text, "time": format!("{:02}:{:02}:{:02}", local.rem_euclid(86_400) / 3600, local.rem_euclid(3600) / 60, local.rem_euclid(60)), "at": at })
    }).collect();
    let n = json_posts.len();
    let status = |s: &str| if done { "completed".to_string() } else { s.to_string() };
    vec![
        (300, Ev(json!({ "type": "ready", "session": "demo", "model": "agy/gemini-4-neon", "mode": "ask", "cwd": "/tmp/web-os-demo", "branch": "main", "effort": "high" }))),
        (600, Type("/swarm Verify and polish ExileLens: fix the PoE 2 tooltip parsing, tighten the trade filters, polish the overlay, then re-run tests and the app build.\r")),
        (200, Ev(json!({ "type": "turn_start" }))),
        (300, Ev(json!({ "type": "text", "id": "sw-a1", "text": "Four workstreams: parsing and trade filters first, with trade waiting on the parser's new fields; the overlay alongside; a verifier re-runs `swift test` and `build_app.sh` as each piece lands." }))),
        (100, Ev(json!({ "type": "task", "id": "sw-parser", "agent": "parser", "title": "parser", "description": "Fix PoE 2 weapon & advanced-tooltip parsing", "model": "gemini-4-neon", "status": "completed", "tools": 48 }))),
        (0, Ev(json!({ "type": "task", "id": "sw-trade", "agent": "trade", "title": "trade", "description": "Trade filters, confidence caps, outlier buckets", "model": "gemini-4-neon", "status": "completed", "tools": 31 }))),
        (0, Ev(json!({ "type": "task", "id": "sw-overlay", "agent": "overlay", "title": "overlay", "description": "Polish the overlay: price card, loading & error states", "model": "gemini-4-neon", "status": status("running"), "tools": 22, "last": "Read PriceCard.swift" }))),
        (0, Ev(json!({ "type": "task", "id": "sw-overlay", "last": "Edit PriceCard.swift  +31 −8" }))),
        (0, Ev(json!({ "type": "task", "id": "sw-overlay", "last": "swift build" }))),
        (0, Ev(json!({ "type": "task", "id": "sw-overlay", "last": "Edit OverlayView.swift" }))),
        (0, Ev(json!({ "type": "task", "id": "sw-verifier", "agent": "verifier", "title": "verifier", "description": "swift test, build_app.sh, relaunch the app", "model": "gemini-4-flash", "status": status("waiting"), "tools": 19 }))),
        (0, Ev(json!({ "type": "task", "id": "sw-monitor", "agent": "monitor", "title": "monitor", "description": "Watch the board for stalls", "model": "gemini-4-flash", "status": status("waiting"), "tools": 3 }))),
        (0, Ev(json!({ "type": "task", "id": "swarm-board:demo", "agent": "swarm-board", "title": "ExileLens verification & polish", "description": "Fix PoE 2 tooltip parsing and trade filters, polish the overlay, then re-verify tests and the app bundle.", "status": status("running"), "tools": n }))),
        (0, Ev(json!({ "type": "task_log", "id": "swarm-board:demo", "posts": json_posts }))),
        (300, Ev(json!({ "type": "text", "id": "sw-a2", "text": if done { "All four workstreams landed and verification passed." } else { "Everyone is briefed. I'll answer their questions on the board and report back when verification passes." } }))),
        (100, Ev(json!({ "type": "turn_done" }))),
    ]
    .into_iter()
    .chain(view.map(|v| (400, OpenSwarm(v))))
    .collect()
}

/// The `media` demo's page: a small pipeline diagram in the theme's colors.
const DEMO_PAGE: &str = r#"<style>
.flow{display:flex;align-items:stretch;gap:10px}
.step{flex:1;border:1px solid var(--border);background:var(--card);border-radius:10px;padding:10px 12px;position:relative}
.step b{display:block;font-size:13px;margin-bottom:2px}
.step span{color:var(--muted);font-size:12px}
.step.slow{border-color:var(--warn)}
.bar{height:6px;border-radius:3px;background:var(--border);margin-top:8px;overflow:hidden}
.bar i{display:block;height:100%;background:var(--accent)}
.slow .bar i{background:var(--warn)}
.arrow{align-self:center;color:var(--muted);font-family:var(--mono)}
.legend{margin-top:10px;color:var(--muted);font-size:12px}
</style>
<div class="flow" id="flow"></div>
<div class="legend">Bar: share of the 14 min release · <span style="color:var(--warn)">■</span> slowest · <span id="probe">sandbox: checking…</span></div>
<script>
const steps = [["Test", "cargo test, 3 OS", 22], ["Build", "universal binary", 31], ["Sign", "notarize + staple", 38], ["Publish", "update feed", 9]];
const flow = document.getElementById("flow");
steps.forEach(([name, what, pct], i) => {
  if (i) flow.insertAdjacentHTML("beforeend", '<div class="arrow">→</div>');
  flow.insertAdjacentHTML("beforeend", `<div class="step${pct > 35 ? " slow" : ""}"><b>${name}</b><span>${what}</span><div class="bar"><i style="width:${pct * 2.5}%"></i></div></div>`);
});
// The sandbox: no network, no files.
const probe = document.getElementById("probe"), seen = [];
const img = new Image(); img.onerror = () => seen.push("file blocked"); img.src = "file:///etc/hosts";
fetch("https://example.com").then(() => seen.push("NETWORK OPEN"), () => seen.push("network blocked"));
setTimeout(() => { probe.textContent = "sandbox: " + seen.sort().join(", "); }, 120);
</script>"#;

/// A canvas filling the viewport, animated with requestAnimationFrame (the live inline preview).
const CANVAS_PAGE: &str = "<style>html,body{margin:0;padding:0;height:100%;overflow:hidden;background:#05060a}canvas{display:block;width:100vw;height:100vh}</style><canvas id=c></canvas><script>const c=document.getElementById('c'),x=c.getContext('2d');function fit(){c.width=innerWidth;c.height=innerHeight}fit();addEventListener('resize',fit);let t=0;(function f(){t+=.02;x.fillStyle='#05060a';x.fillRect(0,0,c.width,c.height);for(let i=0;i<60;i++){const a=t+i*.3,r=20+i*3;x.fillStyle='hsl('+(i*6+t*40)+',80%,60%)';x.beginPath();x.arc(c.width/2+Math.cos(a)*r*1.5,c.height/2+Math.sin(a*1.3)*r*.6,4,0,7);x.fill()}requestAnimationFrame(f)})()</script>";
