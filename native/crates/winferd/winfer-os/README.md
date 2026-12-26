# WinferOS

A machine of their own for your coding agents: headless, run by [`winferd`](../src/main.rs), used from
winfer on your desktop. It runs in a VM on your Mac or on a server.

WinferOS is a stock **Debian 13** (x86_64 or arm64) that `setup.sh` turns into it, not a distribution of
its own: packages and security updates come from Debian. On it are winferd running from boot on, Claude
Code and Codex, git, Node 24, search tools, Chromium (for winfer's browser panel and the agents' browser
tools), SSH with keys only, and a firewall. There is no desktop, VNC, snap, compiler or container runtime.

## Install

```sh
curl -fsSL https://winfer.danehub.com/os.sh | sh
```

In a terminal it asks for a name and a pair link (winfer → Settings → WinferConnect), says what it will
do, and starts after your yes. On a Mac it makes a VM (macOS 13 or newer, about 2–3 minutes; it installs
[Lima](https://lima-vm.io) if missing). On Debian 13 it sets up the machine it runs on. For a server you
reach over SSH: `… | sh -s -- --host root@my-server`.

Afterwards log in once with the `ssh` line it prints and sign in to the agents: `claude`, `codex`.

From a checkout, run `install.sh` in this folder; it then takes the files next to it.

## Install, for agents and scripts

```sh
curl -fsSL https://winfer.danehub.com/os.sh | sh -s -- --yes --json --name my-box --pair '<link>'
```

- It never waits for input without a terminal. Without `--yes` it then changes nothing and exits with 3.
- `--json` puts one line on stdout, everything else goes to stderr:
  `{"ok":true,"kind":"vm","address":"…","ssh":"ssh …","seconds":139,"status":{…}}`, or
  `{"ok":false,"error":"…"}`.
- Exit codes: 0 done, 1 failed, 2 wrong options, 3 needs `--yes`.
- `--dry-run` only says what it would do. `--status --json` tells whether a machine is ready, who it's
  paired with and which agents have a sign-in stored; on the machine itself that's `winfer-os --json`.
- Running it again is safe, also after a failure.
- Inside winfer, the `pair_machine` tool (mode `link`) makes the pair link. It works once, for 10 minutes.
- Signing in to Claude Code and Codex is left to a person.

## Options

| Option | |
| --- | --- |
| `--vm`, `--host <[user@]host>`, `--here` | Where. Default: a VM on a Mac, this machine on Debian 13 |
| `--name <name>` | The machine's name in winfer. Default: `winfer-os` for a VM, else the host name |
| `--pair <link>` | Pair at the end |
| `--cpus`, `--memory <GB>`, `--disk <GB>` | The VM's size, when it's made. Default: all cores, a quarter of the Mac's memory (2 to 8 GB), up to 40 GB |
| `--agents <list>` | `claude`, `codex`, `claude,codex` (default) or `none` |
| `--no-browser` | Leave out Chromium |
| `--lan` | Let winfers on the private network find the machine ("Nearby") and connect to it |
| `--passwordless-sudo` | The user, and so every agent, can become root without a password |
| `--user <name>` | Who winferd and the agents run as; created if missing. Default: who called sudo, else `agent` |
| `--ssh-key <key or file>` | A public key that may log in as that user. Default: Lima's for a VM, yours for `--host` |
| `--winferd-version <tag>` | A certain winfer release, for the first install |
| `--status`, `--remove` | Look at a machine; delete a VM made by the installer, with everything in it |

Running it again applies changed options: pass all you want to keep, as `--name`, `--lan` and
`--passwordless-sudo` go back to their defaults when left out. It doesn't resize a VM, uninstall packages
or agents, or update winferd and the agents (winfer does that, or `winferd update`). Changing `--name` or
`--lan` restarts winferd, which ends its terminals.

A user the script creates has no password and no sudo rights. Administer the machine as root or as the
user you installed it with; the script warns if neither can log in over SSH. For `--host`, log in as root
or as a user whose sudo asks for no password.

## What makes agents faster here

Most of an agent's time goes into round trips to the model, so WinferOS saves round trips and the waiting
in between:

- **`winfer-check`** does everything an agent runs after editing a JavaScript or TypeScript package in one
  call: it formats and lints the changed files, type checks, and runs the tests related to the change, at
  the same time and with the project's own tools, and prints only what failed. The type check's cache is
  shared between a repository's worktrees, so the first check in a new one isn't a cold start.
- **A guide for agents** (`/etc/claude-code/CLAUDE.md`, `~/.codex/AGENTS.md`) tells them about it, what's
  installed, and to do more per command. The project's instructions and yours come first, and a guide you
  put there yourself stays.
- **The tools they expect** are there: `rg`, `fd`, `jq`, `patch`, `xxd`, a current Node, and `pnpm` and
  `yarn` in the version each project asks for.
- **16 KB memory pages** in VMs on Apple's chips, as macOS has them: type checks take about 15% less time.
- **Swap** (2 GB) on machines with less than 8 GB of memory, where a type check otherwise gets killed.

Measured in December 2026 on one Mac (M1 Pro, 10 cores, 32 GB): macOS as it is, against a WinferOS VM on it
with the default size.

| Claude Code (Sonnet) in two TypeScript projects, median of 3 | macOS | WinferOS | |
| --- | --- | --- | --- |
| Get a red CI green | 51 s | 19 s | 2.6x |
| Fix a reported bug (Hono) | 33 s | 19 s | 1.7x |
| Fix a reported bug (zustand) | 36 s | 25 s | 1.4x |
| Rename across 10 files | 48 s | 34 s | 1.4x |
| Add an option with tests (Hono) | 26 s | 20 s | 1.3x |
| Add an option with tests (zustand) | 32 s | 30 s | 1.1x |
| **All 18 runs each, all passed** | **720 s** | **453 s** | **1.6x** |
| of it waiting for commands | 377 s | 179 s | 2.1x |

Claude Code itself ran on the Mac both times and only its commands on the machine under test, with the guide
passed along for WinferOS. `winfer-check` and the guide were tuned on these two projects. The rest of the
time is the model's, which no operating system changes; tasks without edits (find something, review a
commit) take the same on both.

| Commands (Hono) | macOS | WinferOS | |
| --- | --- | --- | --- |
| `git status` / `git grep` | 19 / 16 ms | 3 / 3 ms | 5–6x |
| New worktree with dependencies | 0.94 s | 0.24 s | 3.9x |
| Read all files | 29 ms | 8 ms | 3.6x |
| Install dependencies, cached / not | 0.76 / 7.7 s | 0.22 / 5.1 s | 3.4x / 1.5x |
| Build, all tests, lint | 2.6 / 11.1 / 0.5 s | 2.4 / 10.6 / 0.5 s | 1.0–1.1x |
| Type check from scratch | 6.6 s | 7.8 s | 0.8x |

## Network

From the internet only SSH gets in. winferd needs no open port: it connects out to the relay, and
directly to paired winfers on the same network, which it finds over mDNS (UDP 5353, open to private
addresses only). With `--lan` it also accepts connections itself. The kernel picks that port, so the
range 32768–60999 is then open to private addresses, along with anything else that listens there.

The rules are in `/etc/nftables.d/winfer-os.nft`, in a table of their own. Ports that Docker publishes
don't pass through it.

## What it needs

Idle it uses about 0.2 GB of memory (winferd itself: 19 MB) and 3 GB of disk. 1 GB of memory runs it, with
one agent on small projects; for real use plan 4 GB or more, and a few cores, as test suites use them all.

## Files

`install.sh` is served as `os.sh`; releases also carry `winfer-os.tar.gz` with the rest: `setup.sh` (does
the setup on the machine, as root), `lima.yaml` (the VM) and `files/` (what gets installed).
