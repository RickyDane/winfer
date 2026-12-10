# winfer mobile PWA — inventory (current) → redesign map

Source: `mobile/src` (React + Vite, `pnpm dev` on :5180, `?mock=1` = in-memory desktop) and `docs/mobile/protocol.md`.
Before screenshots (390×844, mock mode, dark): `before/01…30-*.png`.

## 1. Shell, routing, chrome

| Current | Where | Notes |
|---|---|---|
| Hash router: `#/` inbox, `#/home`, `#/pane/:id`, `#/task/:id[/pane]`, `#/new[/ws]`, `#/settings`, `#/usage`, `#/pair`, `#/panel`, `#/panel/{browser,files,android,terminal}/…` | `hooks.ts:5-42` | View-transition slide by depth (`DEPTH`) |
| Bottom tab bar: frosted pill **Home · Agents · Panel · Settings** + detached Nebula `+` FAB (only on Agents) | `TabBar.tsx` | Badges: needs-you count, working dot |
| Island toast: top banner when another pane turns needs-input / done / error; swipe up to dismiss, tap opens | `Island.tsx` | Haptics per status |
| Sky backdrop on empty threads | `Sky.tsx` | |
| Theme follows desktop (`panes.theme`), restored at boot | `theme.ts`, `main.tsx` | |
| Service worker: shell cache, push → notification, click opens `#/pane/<id>` | `public/sw.js` | |

## 2. Screens, flows, states

| # | Current screen / flow | States in code | Before shot | → New screen (mockup `#id`) |
|---|---|---|---|---|
| 1 | **Pair** (first run / `#/pair`): 2 steps text, paste link textarea, Pair / Cancel, iPhone "Add to Home Screen" tip, E2E footer | empty, invalid link error, pairing busy | 19 | `pair` (welcome) → `pair-scan` (QR viewfinder) / `pair-paste` → `pair-error` (expired/invalid) → `pair-done` (paired + enable push) |
| 2 | **Re-pairing / multi-desktop**: `#p=` link consumed at boot, pairings store, `markServer`, unpair confirm | revoked (close 4001/1008) "This pairing was revoked on the desktop." | — | `revoked` (full-screen notice, Pair again) · `machines` (Pair another machine) |
| 3 | **Agents (Inbox)**: header link state, title + counts, search, filter chips All/Needs you/Working/Done, sections; rows with inline approval (Approve/Open/Deny) or question options | swipe Approve/Deny, swipe Interrupt; close session confirm; empty: No agents yet / No agents running / Nothing here / No matches | 01, 30 | `threads` (sections Needs you / Working / Ready / Done) · `threads-swipe` · `threads-search` · `empty-threads` |
| 4 | **Home** tab: Home pane row + **tasks** list (stages planning/running/checking/needs-you/ready/merged/failed/cancelled, modes light/fork/remote) | empty "Ask Home for something to build…", "Update winfer…" | 02 | merged into `threads` (task = thread; stage → section + status line; merged/failed/cancelled → Done) and `start` (ask Home = start a thread) |
| 5 | **Task view**: orchestrator + per-task pane tabs, steer composer, Stop orchestrator | not found / no longer in Home / loading | 09, 10 | `thread` with inline **sub-threads** block (each opens full screen) |
| 6 | **Thread (pane)**: header (back, avatar, title, ws, model, status, bg chip, side panel, More), transcript (markdown, code, compact tool groups, thinking, notices: compact/microcompact/account switch/event), Viz reports, jump-to-latest | working, needs-input, done, idle, error, closed pane ("This agent's pane was closed"), loading | 03–08, 20, 21 | `thread` (working) · `thread-done` · `thread-error` · `thread-new` (setup rows) |
| 7 | **Welcome** (empty thread / new): "What should we build?", 4 suggestion tiles | | 07, 11 | `start` |
| 8 | **Composer**: textarea, attach (files, upload progress), Nebula send/stop, provider/model/effort/mode chips | busy, upload n/m, send failed → draft restored, offline disabled | all thread shots | composer in `thread`/`start`; `sheet-attach`; failed send row in `thread-error` |
| 9 | **Approvals**: card "X wants to run" + code, Allow / Deny, extra options ("Yes, and don't ask again") | busy spinner | 03, 05, 21 | `thread-approval` (takes over composer) · inline in `threads` row + swipe |
| 10 | **Agent questions**: card with question text, numbered options + detail, "or type an answer below", quick replies (Yes/No/You decide/Explain) | multi-question "Style (1/2)" | 04, 10 | `thread-question` (composer takeover, step name, 2 of 3, Back/Skip/Next) · `thread-answered` |
| 11 | **Quick replies** after done: Continue / Run the tests / Commit this / Summarize | | 06 | chips above composer in `thread-done` |
| 12 | **Pickers** (bottom sheet): Model (provider, search), Reasoning effort (Default…Max with descriptions), Mode | "No model matches", "No models to pick from" | 23 | `sheet-model` (provider rail, models, Effort signal bars, Ultracode) · `sheet-mode` · `sheet-filter` |
| 13 | **New session**: workspace combo, provider, model, effort, welcome | No workspaces / Desktop not connected | 11 | `start` + `sheet-project` |
| 14 | **Background sheet**: running shells/subagents, stop one | | 28 | `sheet-bg` |
| 15 | **Panel** tab: workspace combo, Browser / Devices / Terminal / Files tiles, terminals list, all-workspaces view | No desktop online / No workspaces / No tabs / No terminals | 12 | `project` (tools rows) + per-thread `sheet-thread` (Browser, Terminal, Files, Devices) |
| 16 | **Browser** mirror: tabs, URL bar, tap/scroll/type via CDP, download | offline, starting, didn't start, can't show tab, no tabs | 13 | `browser` |
| 17 | **Devices** (Android/iOS mirror): device pick, buttons, start emulator | looking, no adb/Xcode, no device, mirror stopped | 14 | `devices` |
| 18 | **Terminal** (xterm): key bar Esc/Tab/Ctrl/^C/arrows, font size | offline, terminal gone | 15 | `terminal` |
| 19 | **Files**: Open / Browse tabs, filter, sort, hidden, file view rendered/source, tap line → comment for agent, download | empty folder, no matches, too big, not text | 16, 27 | `files` · `file` (line comment sheet) |
| 20 | **Usage & limits**: Cost / Tokens / Limits tabs, range 24h/7d/30d/90d, charts, per-model bars, limit line chart | reading, refreshing, empty | 18, 25, 26 | `sheet-usage` (accounts 1-2-3, bars = left, auto-switch) · `usage` (full: limits + cost/tokens) |
| 21 | **Settings**: Notifications (push states unsupported / ios-browser / denied / off / on / busy), Plan → Usage, Display (Compact tool calls, Background task results), Desktops/Machines (per-machine link state, Pair another, Unpair confirm), mock note, E2E footer | | 17 | `settings` · `notifications` · `machines` · `machine` |
| 22 | **Push notifications** (VAPID): done / needs-input / error; iOS only from Home Screen | denied, unsupported | — | `notifications` (+ `lockscreen` preview) · in-app `banner` on `threads` |
| 23 | **Connection**: link states online / away / connecting / offline; ConnNotice "Desktop offline" / "server isn't answering" / "Offline. Reconnecting…"; "Can't reach the relay. Retrying…" after 3 tries; keepalive 30 s / 75 s; refresh on foreground | multi: "N of M connected" | — | `offline` (banner + stale list) · `relay` (relay unreachable + machine asleep) · `thread-offline` (queued message) |
| 24 | **Errors**: ack errors, ErrorMark on error panes, task failed, remote pane closed | | 08 | `thread-error` · `revoked` |
| 25 | **Empty states**: see each row above | | — | `empty-threads` · `pair` (no machine yet) · `threads-search` |
| 26 | **Viz reports** (charts, tables, stats in transcript) | | 06 | inline block in `thread-done` |
| 27 | **Machines** (desktop + servers via `MultiClient`, remote tasks `mac-mini/bench`) | per-machine online/away/offline | 17 | `overview` (Machines section) · `machines` |

## 3. New information architecture

Bottom nav: **Start · Threads · Overview · Settings** (Threads carries the needs-you badge).

- **Start** — welcome, project chip, composer at the thumb; recents underneath. Replaces Home tab, `+` FAB and New session.
- **Threads** — one list for agents + Home tasks, desktop-sidebar rows (project, PR `#N` with status colour, provider mark), sections Needs you / Working / Ready / Done, swipe actions. Replaces Agents + Home.
- **Thread** (full screen, no nav bar) — transcript + composer; approvals/questions take over the composer; tools via `···` sheet.
- **Overview** — counts, projects (→ project screen with Browser/Terminal/Files/Devices), machines, usage, background work. Replaces Panel.
- **Settings** — phone, notifications, threads display, machines, usage, about.

## 4. Mockup

`v1.html` (built from `_src/` with `python3 _src/build.py`; contact sheets via `_src/contact.py`). 44 screens, `#id` = screen, `?theme=light`, `?bare=1` = phone only.
