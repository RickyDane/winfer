<p align="center">
  <img src="design/logo.svg" width="96" alt="winfer logo">
</p>

<h1 align="center">winfer</h1>

<p align="center">
  <b>Your command center for coding agents.</b><br>
  Run Claude Code, Codex, OpenCode and winfer's own agent side by side — each in its own worktree,<br>
  with a browser, review inbox, usage limits and voice control built in.
</p>

<p align="center">
  <a href="https://github.com/RickyDane/winfer/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/RickyDane/winfer?style=flat-square&label=release&color=7c5cff"></a>
  <a href="https://github.com/RickyDane/winfer/releases"><img alt="Nebula build" src="https://img.shields.io/github/v/release/RickyDane/winfer?include_prereleases&style=flat-square&label=nebula&color=ff6a3d"></a>
  <img alt="macOS, Windows, Linux" src="https://img.shields.io/badge/macOS%20·%20Windows%20·%20Linux-1f1f28?style=flat-square">
  <img alt="Native, built with Rust and GPUI" src="https://img.shields.io/badge/native-Rust%20%2B%20GPUI-1f1f28?style=flat-square&logo=rust">
</p>

<p align="center">
  <a href="https://github.com/RickyDane/winfer/releases/latest"><b>Download</b></a> ·
  <a href="#-features">Features</a> ·
  <a href="#-install">Install</a> ·
  <a href="#-build-from-source">Build from source</a> ·
  <a href="docs/plugins/README.md">Plugins</a>
</p>

<br>

<p align="center">
  <img src="docs/screenshots/hero.png" alt="winfer: an agent building a web app in a chat pane, with the running app in the browser panel">
</p>

## Why winfer

Coding agents are fast, but one at a time they leave you waiting. winfer runs many at once
without the chaos: every agent gets its own worktree and branch, you see at a glance which ones
are working, which need you and how far along they are, and finished work lands in a review inbox
where you merge it with one click.

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>🧵 Threads, not tabs</h3>
      Every agent is a thread with its own worktree. Tile them, group them, or see all of them at once in the Overview.
    </td>
    <td width="33%" valign="top">
      <h3>✅ Review, then merge</h3>
      Finished work shows up with a summary, diff, tests and a screenshot. Merge, send back or discard.
    </td>
    <td width="33%" valign="top">
      <h3>⚡ Native and fast</h3>
      Written in Rust on GPUI: GPU-rendered terminals and chats, a real Chromium in the side panel, no Electron.
    </td>
  </tr>
</table>

## ✨ Features

🌌 marks what's in the [Nebula channel](#-stable-or-nebula) now and comes to everyone with the next stable release.

### 🏠 Home: one place for everything that's going on

Tell **Home** what you want in plain words — *"add CSV export in web, fix the flaky login test in api,
and bump tokio on mac-studio"* — and it splits the work into tasks, starts the right agents (one
for a small fix, an orchestrator with sub-agents for a bigger one, or on another machine) and keeps
you posted. Tasks that need you jump to the top of the sidebar.

<p align="center">
  <img src="docs/screenshots/home.png" alt="Home: three tasks started from one message, one needs a decision, one ready to merge">
</p>

### 💬 WinferCode, and every agent CLI you already use

winfer's own chat pane runs Claude, Codex, Grok Build, Cursor, local and other models with markdown, tool rows and
diffs, plans, approvals and questions you answer inline, a live sub-agent tree, `@` files,
attachments and dictation. Prefer a terminal? Claude Code, Codex, OpenCode, Antigravity, Grok Build,
Cursor, Pi and Muse Code run in GPU-rendered terminal panes right next to it. 🌌 A Claude Code, Codex or
Antigravity session can move into WinferCode from its menu and go on there.

<p align="center">
  <img src="docs/screenshots/light.png" alt="A chat pane asking to run a command, next to the browser panel, in the light theme">
</p>

### 🌐 A browser your agents can drive

The side panel has a real Chromium. Agents open your app, click through it and take screenshots
through Playwright MCP; pick an element with the crosshair to hand it to an agent, or send console
errors with one click. Next to it: a **device mirror** (Android phones and emulators over adb, iOS
Simulators on a Mac), a **terminal** and a **file viewer** for markdown, code, images and PDFs.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/devices.png" alt="The Devices panel mirroring an Android phone"></td>
    <td width="50%"><img src="docs/screenshots/history.png" alt="History of merged work with lines added and removed"></td>
  </tr>
  <tr>
    <td align="center"><sub>Mirror and control Android devices</sub></td>
    <td align="center"><sub>Every merge, searchable in History</sub></td>
  </tr>
</table>

### ✅ Review and merge without the bookkeeping

When an agent is done, a card shows what changed, the files, a test run and a screenshot of the
running app. Cards warn when branches conflict with the base or touch the same files as another
agent. **Merge all** puts them in a queue that merges one at a time, brings in what landed before
and runs the tests first; a branch that conflicts goes back to its agent to resolve.

### 📊 Stay within your plan

Rings in the title bar show how much of each account's limit is left — 5-hour and weekly windows,
with reset times and a projection at your current pace. Add several accounts per provider and
winfer switches to one with room when an agent hits its limit, or hands the task to another agent
with **Continue in …** (same worktree, with the task and its progress).

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/usage.png" alt="The usage popover with limits of three Claude accounts and Codex"></td>
    <td width="50%"><img src="docs/screenshots/limits.png" alt="Settings → Usage & limits with history charts per account"></td>
  </tr>
  <tr>
    <td align="center"><sub>Limits at a glance from the title bar</sub></td>
    <td align="center"><sub>History, spend and projections per account</sub></td>
  </tr>
</table>

### 🧰 Also in the box

- 🎙️ **Live voice.** Press <kbd>⌘</kbd> <kbd>⌥</kbd> <kbd>V</kbd> and talk: *"open two Claude panes and ask them
  to fix the login bug"*, *"what is Codex doing?"*, *"open the dev server and click Settings"*.
- 🔗 **WinferConnect.** Pair your machines and servers (end-to-end encrypted, direct on the LAN):
  see their sessions in your sidebar, start agents there and get their notifications. 🌌 Update winfer,
  WinferOS and the agents on all of them from here, and share your git logins with them.
- ☁️ **Cloud servers.** 🌌 Order a server for agents at Hetzner, Vultr or instabox, see [WinferOS](#-winferos-a-machine-for-your-agents).
- 💼 **Microsoft Teams.** 🌌 Hear about messages that need you, with a reply drafted by an agent. You send it.
- 📝 **Transcripts.** 🌌 Have a meeting or a monologue written down on your computer, then get a summary or
  start threads from it. Only the text is kept, never the sound.
- 📱 **Mobile.** Follow your threads, start new ones, answer questions and approve from your phone's browser.
- 🏁 **Orchestration.** Race agents on the same task, A/B test models, broadcast a prompt to many panes, save recipes.
- 🌳 **Worktrees and branches** in the sidebar with their age and merge state; start an agent on any branch.
- 🧩 **Plugins** from the store in Settings → Plugins: Knowledge Base, winfer bench, Databases, Cosmos DB, Task Board,
  Prompt Library, Secrets, Telegram, Screen Recorder and more — or [write your own](docs/plugins/README.md).
- ⌨️ **Every shortcut can be changed**; command palette, themes, resizable everything.

## 📦 Install

| Platform | Download |
| --- | --- |
| 🍎 **macOS** 11+ (Apple Silicon, Intel) | `winfer-native_<version>_macos-<arch>.dmg` |
| 🪟 **Windows** 10+ | `winfer-native_<version>_windows-x86_64-setup.exe`, or the portable `.exe` |
| 🐧 **Linux** x86_64 | `winfer-native_<version>_linux-x86_64.tar.gz` (needs WebKitGTK 4.1, GTK 3, ALSA) |

Get them from [**Releases**](https://github.com/RickyDane/winfer/releases/latest). winfer starts the
agent CLIs you already have (`claude`, `codex`, `opencode`, …) — install and log in to them first.

**On a server**, `winferd` runs agents headless and pairs with your desktop. Make a pair link in
Settings → WinferConnect, then:

```sh
curl -fsSL https://winfer.danehub.com/install.sh | sh -s -- --pair '<pair link>'
```

### 💻 WinferOS: a machine for your agents

**[WinferOS](https://github.com/RickyDane/WinferOS)** gives agents a whole machine of their own: a VM on
your Mac, or a Debian 13 server. Its own installer works with every winfer; this is what the app does for you:

- 🌌 **Install it from a chat.** Type `/os install` in a WinferCode chat (`/os install user@server` for a server),
  or ask an agent to do it. The machine then shows up under Settings → WinferConnect. Not from Windows yet.
- 🌌 **Order a server.** Connect **Hetzner**, **Vultr** or **instabox** under Settings → Integrations, then order one
  there or ask an agent for it. You see the price first and have to agree. It comes with WinferOS (Stable or Nebula, as you
  choose), paired and signed in with your Claude, Codex and git logins. You set how many servers each provider may have.

| | Starts from | Costs |
| --- | --- | --- |
| Hetzner | Debian 13, made into WinferOS | until you delete the server, also while it's off |
| Vultr | WinferOS's own image | until you delete the server, also while it's off |
| instabox | WinferOS's own image | while it runs, or nothing on the free plan; it can pause when idle |

### 🌌 Stable or Nebula

> [!TIP]
> **Nebula channel** — every change on `main` ships right away as a pre-release (`vX.Y.Z-N`). Pick your
> channel under Settings → Updates: **Stable** only offers stable releases, **Nebula** every build.
> Updates install in place. Maintainers promote a Nebula build with the **stable** workflow in Actions.

<details>
<summary><b>Internal sites: self-signed certificates and SSO</b></summary>
<br>

Plain `http://` URLs work. For an HTTPS site with an untrusted, expired or self-signed certificate,
click **TLS** in the browser toolbar, confirm **Allow invalid certificates**, then reload. This turns
certificate checks off for **all tabs in that workspace's browser session**, not for winfer's own
requests. The warning stays visible; **Enable certificate checks** restores verification. Checks are
on by default and the opt-in is not saved across browser restarts.

Windows/domain SSO (Negotiate/NTLM) is separate. To let the browser use your OS login for trusted
internal servers, quit winfer and launch it with `WINFER_BROWSER_SSO_HOSTS` set to comma-separated
**exact hostnames**, e.g. in PowerShell:

```powershell
$env:WINFER_BROWSER_SSO_HOSTS = 'local.myhome.example'
# then launch winfer from this shell
```

Only add hosts you trust with your domain identity. URLs and wildcards are rejected; credential
delegation is not enabled. SSO needs usable OS/domain credentials and server support; it does not
sign in with a different account or show a username/password dialog.
</details>

## 🛠️ Build from source

winfer is the native app in [`native/`](native/README.md) (Rust, GPUI). You need Rust (stable).

```sh
cd native
cargo run -p winfer-app --bin winfer-native   # run the app
cargo test -p winfer-app                      # tests
```

The browser panel shows pages as native views: WebView2 on Windows, and on macOS an embedded Chromium (CEF),
which only an app bundle can have:

```sh
brew install cmake ninja                # CEF's wrapper needs them
cd native && scripts/dev-app-macos.sh   # a debug bundle; downloads CEF once, checked by hash
```

Without it, on Linux and in other machines' workspaces, pages come as a live picture of a headless
Chromium. Packaging, the update feed and all development aids are described in
[native/README.md](native/README.md); the manual test checklist is in [TESTING.md](TESTING.md).

The screenshots above come from the debug build's demo modes, with throwaway data and scripted
chats: build it, then run `native/scripts/readme-screenshots.sh` (or name scenes, e.g.
`native/scripts/readme-screenshots.sh hero home`).

<br>

<p align="center">
  <img src="design/logo.svg" width="28" alt=""><br>
  <sub>Made for people who'd rather review than wait.</sub>
</p>
