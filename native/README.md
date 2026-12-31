# winfer native

winfer itself: the app, built with Rust and GPUI, and `winferd`, which runs agents on servers. The Tauri app it
replaced is no longer built; its backend in `../src-tauri/src` is still part of this one.

```sh
cargo run -p winfer-app --bin winfer-native
cargo test -p winfer-app
cargo test -p winfer-core -p winfer-connect -p winferd
cargo test -p winfer-backend   # the shared backend's own tests, run through the shim
```

## The crates

- `crates/winfer-backend` compiles `../src-tauri/src/*` by `#[path]`, unchanged. Only `lib.rs`, `menu.rs` and
  `undock.rs` are left out.
- `crates/tauri*` are small stand-ins for the Tauri APIs those modules use. Events and channels end at closures the
  GPUI app registers (`AppHandle::listen_any`, `Channel::new`).
- `crates/winfer-core` is the state and logic without a UI, for the app and `winferd`; also WinferOS (`winfer_os.rs`),
  servers at Hetzner, Vultr and instabox (`cloud/`), git logins and Teams.
- `crates/winfer-app` is the UI.
- `crates/winferd` runs agents on servers and pairs with desktops. `crates/winfer-connect` is the encrypted link between
  machines ([protocol](../docs/connect/protocol.md)).
- `crates/winfer-cef` shows the browser panel's pages as native views: CEF on macOS, WebView2 on Windows. Linux shows a
  headless Chromium's picture.
- `crates/winfer-desktop-helper` is the Mac app that holds Jarvis's permissions.
- Data lives in `dev.winfer.native`. Accounts (`accounts.rs`), harness settings (`harness/config.rs`) and `browser.log`
  are in the Tauri app's folder, `dev.winfer.app`: hard-coded in the shared backend.

Plugins run in an embedded wry webview, as they are DOM and JS.

## What there is

- [x] Backend through the shim; agent subcommands (`mcp-stdio`, `mcp-filter`, `hook`, `statusline`, `code`)
- [x] Workspace state and snapshot persistence, layout tree, presets, overview sync
- [x] Terminal: alacritty core, renderer, keyboard, mouse, selection, paste, OSC 9/777, dev-URL detection
- [x] Shell: title bar, sidebar, tiles, gutters, pane drag and drop, zoom, archive, overview
- [x] Agent status from hooks and output; worktree per pane
- [x] Browser panel: tabs with favicons, address bar, screencast, input; phone view and page resize handles, console, element picker, agent cursor, downloads, undock into its own window
- [x] Background transcripts (`ui/transcripts_ui.rs`, `winfer_core::transcripts`): ⇧⌘L (Ctrl+Shift+Alt+K) starts and stops, on-device recognition through the wake listener on macOS and with a downloaded speech model (Parakeet v3, 672 MB, `wake/local.rs`, `wake/speech_model.rs`) on Windows and Linux, summaries, chats and threads from them, Jarvis's `transcripts` and `transcribe` tools, and the phone (`transcripts.call` in docs/mobile/protocol.md), which can record too. `WINFER_NATIVE_VIEW=transcripts:demo` shows made-up ones, `WINFER_NATIVE_SPEECH_MODEL=1` the model's download on macOS
- [x] Command bus and full keymap (user overrides honored), command palette, shortcut sheet
- [x] winfer MCP tools for agents: `list_panes`, `read_pane`, `send_to_pane`, `spawn_agent`, `open_url`, `notify_user`,
  `ask_user` (dialog), `bg` notes. Threads an agent starts and waits for (`wait` on `spawn_agent`/`start_thread`) are
  watched for it and report back into its chat (`ui/thread_waits.rs`). Exercised end to end through `mcp-stdio` except `open_url` and `ask_user`
- [x] New pane dialog (branches, worktrees), model picker, worktree changes view, merge, discard
- [x] Thread-first: every new chat session is a thread (⌘T new session, ⌘D/⌘⇧D a new one beside/below the focused
  pane or tile, ⌘N/⌘⇧N the New thread dialog, ⌘W closes a thread and asks about its worktrees); shells and terminal
  agent CLIs stay plain panes beside them. Title bar: Start (the start page, where the app opens) | the project's
  panes (⌘⇧P; each thread's agent is a pane, with splits, drag and drop, resize and zoom) | Overview (⌘⇧O, every
  thread as one tile). Older saves' bare chat panes load as threads, in place. Tiles arrange freely in rows and columns (drop on any edge, gutters
  both ways), in the Overview and in groups of up to four alike
- [x] Side panel tabs, side terminal, file viewer (markdown, highlighted code, images, live reload, edit, comments)
- [x] Terminal links (URLs and file paths), `open_file` MCP tool
- [x] Review inbox (diff stats, LLM summary, tests, screenshot, conflict warnings), merge queue, history
- [x] Usage: live numbers per account, title-bar meters and popover, warnings, `usage_status`, `wait_for_usage_reset`,
  start account per pane
- [x] Orchestration: race, A/B test, results with winner verdict, broadcast, recipes, agent bar
- [x] Progress estimates, session titles, Sessions overlay, pane header progress bar
- [x] Plugin host in a wry webview: plugins' code, pages (title bar tabs, Apps menu, pins), palette tools, recipes,
  agent tools over MCP, panel buttons, `api.confirm` dialog, vault, file access, pane events, the app's page styles
  (`wf-*`, Tailwind's preflight), and browser/Android frames for plugins that record a panel
- [x] Sidebar (Sessions/Review/History, workspaces and sessions with drag reorder, context menus, rename, tooltips,
  Latest feed, footer); pane header (menu, rename, context meter and card, cost, glass design); scrollback search;
  notifications with the agent's question and Approve/Decline/Reply
- [x] Branch dialog (local/remote, new branch, pull latest, as agent or workspace); sidebar worktree list with
  open/resume, menus, remove, bulk clean-up and selection
- [x] Settings → Accounts (Claude Code, Codex, Antigravity: add, sign in, order, enable, remove, Claude Code's and Codex's own memory on or off) and account failover for terminal panes;
  Settings → Usage (cost/token charts, models, by task, limits with projections, tool stats)
- [x] Title bar: provider menu on New (usage left, default star, per-model start), live-voice button, TLS toggle in the browser, pane notes, review "send back", full Diagnostics page (memory timeline, log folder, crash log)
- [x] Mobile bridge: same wire protocol (mirror, threads, send, choose, approve, new pane). Chat panes (winfer code) stream their live thread to the phone and hand it their exact approvals and question forms, answered from the phone; plugin approvals show on the phone too. Its Settings list the machines on WinferConnect and manage the cloud servers of Settings → Integrations (`ui/phone_cloud.rs`)
- [x] Winfer Connect (`crates/winfer-connect`, docs/connect/protocol.md): pair winfer instances by pair link (relay)
  or on the LAN (mDNS + 6-digit code), end-to-end encrypted over the relay with a direct LAN path when possible;
  Settings → WinferConnect; the sidebar's Connected section with each machine's sessions, approve/decline/interrupt/close and
  new sessions there; remote panes as live tiles (terminals and winfer code chats) where opening one takes over its
  size; native notifications for remote sessions; agent tools for all of it (`list_machines`, `list_remote_panes`,
  `spawn_remote_agent`, `remote_pane_action`, `machine:N` panes in `read_pane`/`send_to_pane`, `add_workspace`/`remove_workspace`,
  `new_remote_workspace`/`remove_remote_workspace` (servers and desktops alike),
  `list_reviews`/`review_action`, `machine_usage`, `update_server`, `pair_machine`, `link_machine`, `install_winfer_os`,
  `list_sign_ins`/`push_sign_in`, `push_git_login`;
  a server's own agents reach paired machines the same way)
- [x] WinferOS from a chat (`/os`), the command palette and `install_winfer_os`; servers for agents at Hetzner, Vultr and instabox
  (Settings → Integrations, `cloud_servers`), set up, paired and signed in, each on its WinferOS channel;
  paired machines that are servers in a connected account show on its page by themselves and are
  updated, woken and deleted there, whichever winfer made them
- [x] Microsoft Teams (Settings → Integrations): messages that need the user, with drafts they send themselves
- [x] iOS Simulators in the device mirror, on a Mac
- [x] Android mirror: live H.264 (openh264) with screenshot fallback, tap, swipe, scroll, keys, emulator start
- [x] Limit handoff ("Continue in …"); banked resets (Codex: listed and redeemed from the usage popover and Limits page; Claude: opens Claude Code's `/limit-reset`)
- [x] Settings → Voice (with native microphone test), AI, winfer code, Mobile, Plugins, Skills
- [x] Viewer: PDFs (hayro, page and zoom), markdown comments per block
- [x] Settings → winfer code → Local models (host, key, thinking levels and budgets, Test) and the local subagent model
- [x] winfer code chat pane (the default; Settings → winfer code → "Use TUI style" brings the terminal UI back): transcript with markdown, tool rows and diffs, approvals and questions, plan, slash commands, `@` files, attachments, model/effort/mode pickers, sessions, usage, tasks, context meter. chat panes animate in (rows fade up, spinners, a working indicator, sheets); images open full size, links open in the browser or viewer, and file names in a reply's inline code open in the file viewer; the transcript is virtualized, so long sessions need no paging; a live subagent tree above the composer (status, type, model, tools, time, latest step; opens the output, stops one); hold-to-talk dictation from the mic button on the OS speech recognizer (macOS Speech framework built from `src/dictation/macos.swift`, Windows.Media.SpeechRecognition; none on Linux)
- [x] Live voice with an OpenAI API key: Realtime API over WebSocket (cpal audio), winfer's tools (registry, agent, browser, bg), HUD, mute; ⌘⌥V. Untested against the live API
- [x] Updates: Stable/Nebula channel, check, What's new, and install in place ("Install and restart"): the signed bundle
  from `latest-native.json` replaces the running app (see Packaging)
- [x] Settings: General, Theme, Agents, Data, Diagnostics, pane cost; shortcut editor in the shortcut sheet

Partial:

- [ ] Live voice on a ChatGPT plan (needs WebRTC; the API-key path works)

Not started:

- [ ] A native browser view on Linux
- [ ] Installing WinferOS and ordering servers from Windows
- [ ] A Linux installer (it ships as a `.tar.gz` of the binary); Windows code signing

## Packaging

`native/scripts/bundle-{macos,windows,linux}.sh [target]` build into `target/bundle`:

| Platform | Download | Update bundle |
| --- | --- | --- |
| macOS | `winfer-native_<version>_macos-<arch>.dmg` | `winfer-native_<version>_macos-<arch>.app.tar.gz` (winfer.app) |
| Windows | `winfer-native_<version>_windows-x86_64-setup.exe` (Inno Setup, per user) or `winfer-native_<version>_windows-x86_64.exe` (portable) | the portable `.exe` |
| Linux | `winfer-native_<version>_linux-x86_64.tar.gz` (the binary; needs WebKitGTK 4.1, GTK 3, ALSA) | the same `.tar.gz` |

On macOS, `WINFER_SIGN_IDENTITY` signs with a Developer ID and the hardened runtime and `WINFER_NOTARIZE=1` notarizes
and staples (see the script); otherwise the app is ad-hoc signed.

`.github/workflows/native.yml` runs the tests on macOS, Linux and Windows. Releases come from `release.yml`: every Nebula
(`vX.Y.Z-N`) and stable (`vX.Y.Z`) release has the app's bundles (`native-bundle`), with the version stamped into
`Cargo.toml`, and `winferd` for Linux and macOS. `native-updater-json` signs the update bundles and writes the update feed
`latest-native.json`: on the release itself (stable apps read the latest release's) and on the `nebula-channel` release
(Nebula apps). `src/updates.rs` checks the channel's feed, verifies the bundle against `plugins.updater.pubkey` in
`src-tauri/tauri.conf.json`, moves it in place of the running app (the `.app` on macOS, the executable elsewhere; it
needs write access to that folder) and relaunches; the new copy waits for the old one to quit. On Windows, installed
and portable copies alike only replace the `.exe` after a UAC prompt: the app starts itself as administrator
(`winfer apply-update`), which checks the signature again and does the swap, while the relaunched app stays unelevated.

## Development aids (debug builds)

- `scripts/readme-screenshots.sh [scene …]`: captures the README screenshots (docs/screenshots) from these demo modes, each with throwaway data
- `scripts/dev-app-macos.sh`: builds the debug binary into `target/debug/winfer-dev.app` and opens it, passing on `WINFER_*` variables, with its own data (`dev.winfer.native.dev`). Needed to try dictation: macOS takes the microphone and speech permission texts from the app responsible for the process, so a bare `cargo run` started from Terminal or the installed winfer can't ask for them
- `WINFER_NATIVE_SPAWN=shell,claude`: opens these panes at launch
- `WINFER_NATIVE_CODE_WEB=1`: winfer code panes show the chat, whatever the setting
- `WINFER_NATIVE_PROMPT=…`: the start prompt of those panes
- `WINFER_NATIVE_MODEL=claude/haiku`: the model of those panes
- `WINFER_NATIVE_CODE_DEMO=1` (`welcome`, `draft`, `btw`, `fast`, `model`, `effort`, `mode`, `diff`, `phone`, `agents`, `setup`, `setup-failed`, `limit`, `rows`, `steps`, `compact`, `servers`, `servers-over`, `servers-many`): chat panes play a scripted session instead of starting a process, to check the styling without a login
- `WINFER_NATIVE_CODE_DEMO=swarm` (`swarm-stalled`, `swarm-done`; `swarm-timeline`, `swarm-messages`, `swarm-post`, `swarm-worker` also open the swarm view on that tab or pick): an Antigravity `/swarm` run with its board, for the dock line and the timeline
- `WINFER_NATIVE_DEMO_MODELS="backend=codex/gpt-6.1-sol,…"` (with a code or Home demo): the chat of the pane with that title switches to that model after its script, so thread logos differ
- `WINFER_NATIVE_HOME_DEMO=1` with `WINFER_NATIVE_CODE_DEMO=home`: Home with a light, a forked, a remote and a merged task whose chats play scripts (use a throwaway `WINFER_NATIVE_IDENTIFIER`); `WINFER_NATIVE_HOME_TASK=2` (or `2/backend`) opens that task's chat; `WINFER_NATIVE_HOME_DEMO=archived` starts with the forked and merged tasks and a shell archived
- `WINFER_NATIVE_CLOUD_API=http://127.0.0.1:8099`: asks this instead of the cloud providers, each under its id (`/hetzner/servers`)
- `WINFER_VAULT_FILE=path`: keep the keychain values (paired phones, keys) in a file instead, so a test copy can't touch the real ones
- `WINFER_NATIVE_LAYER=browser|palette|…`, `WINFER_NATIVE_MOBILE=1`, `WINFER_NATIVE_INSTALL_BROWSER=1`: open a layer, the phone view, or download Chromium at launch
- `WINFER_NATIVE_URL=https://…`: loads this page in the browser panel (several, space-separated: one tab each, the first active)
- `WINFER_NATIVE_VIEWER_DIFF=inline|split`: the file viewer starts in its diff mode
- `WINFER_NATIVE_FILE_TREE=1|0`: the Files panel starts with its file tree shown or hidden (else it hides in a narrow panel)
- `WINFER_NATIVE_THEME=light`: starts in this theme (any theme id)
- `WINFER_NATIVE_ACCENT=teal` (a preset or `#rrggbb`): starts with this accent; `WINFER_NATIVE_THEME_ACCENT=0`: every theme takes it
- `WINFER_NATIVE_ON_TOP=1` (`park`: also off the screen's right edge but a sliver): the window stays above the others, so it keeps drawing while another app covers the screen
- `WINFER_NATIVE_SNAPSHOT=<file.png>` (build with `--features snapshot`): draws the window off screen every 2s (`WINFER_NATIVE_SNAPSHOT_EVERY=<ms>`) and saves it there, for screenshots while the screen is locked
- `WINFER_NATIVE_BG_DEMO=1` (`shell`: a single shell) with `WINFER_NATIVE_VIEW=home`: Home's background chip shows made-up agents, shells and a watcher, and its popover starts open with a shell's output expanded
- `WINFER_NATIVE_KIT=1`: draws every control of the kit (buttons, fields, tabs, toggles, badges, rows) in each state, hover and pressed held, over the app
- `WINFER_NATIVE_SIDEBAR_DENSITY=compact|comfortable`: starts with these sidebar thread rows
- `WINFER_NATIVE_DEVICE_DEMO=1` (`menu`: with the start menu open): the Devices panel shows two made-up Android devices, one mirrored with a drawn screen; `WINFER_NATIVE_LAYER=devices` opens it
- `WINFER_NATIVE_CONNECT_SELECT=first|<machine name>|@me|@pair` (with `WINFER_NATIVE_LAYER=settings:connect`): Settings → WinferConnect opens on that machine; `WINFER_NATIVE_CONNECT_CARD=1` also draws its hover card there; `WINFER_NATIVE_MACHINE_FILTER=<machine name>`: the sidebar shows that machine's threads (and its strip)
- `WINFER_NATIVE_LINK_ANSWER=<file>`: answers the dialog of an agent's `link_machine` as a click would, once the file says `yes`, `no` or `esc`
- `WINFER_NATIVE_WORKSPACE=<dir>`: opens a workspace for this folder at launch
- `WINFER_NATIVE_VIEW=start|workspace|overview|home|branches`: starts in this view instead of the start page;
  `branches:remote`, `branches:prs`, `branches:pipelines` open that tab of the Branches page, `branches:select` picks two local branches
- `WINFER_NATIVE_PR_DEMO=1`: made-up pull requests for the branches shown (sidebar, Branches page), and pipeline runs of the provider the project's remote is on (Branches page)
- `WINFER_NATIVE_VOICE=<state>`: shows voice mode's strip (Home's composer) or title bar pill (any other view) in that state with made-up content, without a microphone or a voice: `listening`, `partial`, `transcribing`, `thinking`, `speaking`, `followup`, `interrupted`, `muted`, `offer`, `nospeech`, `error`, `denied`, `modemenu` (listening with the mode menu open)
- `WINFER_NATIVE_VOICE_LEVEL=sine|<dBFS>`: the voice strip's and pill's wave follow a made-up level instead of the microphone (listening) or the spoken voice (speaking): `sine` swells and falls like speech, a number (e.g. `-20`) holds that level. Combine with `WINFER_NATIVE_VOICE=listening` or `speaking`.
- `WINFER_NATIVE_LAYER=keys:<shortcut id>,…`: runs those shortcuts in order once the agents are detected; extra
  steps: `enter` (confirm the New pane dialog), `start-thread` (send the start page's composer),
  `move:2-1-bottom` (drop tile 2 on tile 1's edge: left, right, top or bottom; tiles numbered in reading order) and
  `group:3` (group the first three tiles and show the group), `spawn:winfer:CSV export` (the focused pane's agent
  calls `spawn_agent`, as through winfer's MCP tools; the answer goes to stderr). E.g.
  `keys:new-pane-default-agent,enter,new-pane-default-agent,enter,move:2-1-bottom`
- `WINFER_NATIVE_GROUP=2..4` (with `WINFER_NATIVE_SPAWN`): groups the active workspace's first panes side by side and shows the group; `WINFER_NATIVE_GROUP_DRAG=<n>` also shows pane n (0-based) dragged over the group's sidebar card, with its drop hint
- `WINFER_NATIVE_LAYER=palette|add-workspace[:<git url>[!]]|new-pane|shortcuts|race|abtest|branch|model|usage-info|page:<plugin>/<page>|broadcast|recipes|sessions|side-terminal|settings:<page>|file:<path>`: opens that layer at launch; `new-thread[+others][+shared][+branch][+branch=<name>][:query]` opens the New thread dialog (other harnesses open, no worktree, keyboard in Branch with its suggestions, name typed there, searching for query)
- `WINFER_NATIVE_CONVERT=<text>` (with `WINFER_NATIVE_SPAWN=claude|codex|agy` and `WINFER_NATIVE_PROMPT`): once that pane is done, opens its menu, converts it to WinferCode 5 seconds later and sends the chat this text
- `WINFER_NATIVE_HOOK_FILE=<path>`: writes the hook server's address and token there, for test clients
- `WINFER_CHROME=<path>`: uses this browser (a backend setting)
