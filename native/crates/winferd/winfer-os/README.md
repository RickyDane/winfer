# winfer OS

A headless machine for coding agents, run by [`winferd`](../src/main.rs) and used from winfer on your
desktop. It isn't a distribution: `setup.sh` turns a stock minimal **Debian 13** (x86_64 or arm64) into it.

You get winferd running from boot on, Claude Code and Codex, git, Chromium (for winfer's browser panel
and the agents' browser tools, which also need Node), SSH with keys only, and a firewall. There is no
desktop, VNC, snap, compiler or container runtime.

## Set up a machine

Copy `setup.sh` to the machine and run it as root:

```sh
sudo sh setup.sh --user agent --ssh-key ~/me.pub --name my-box
```

Then make a pair link in winfer (Settings → WinferConnect) and, within 10 minutes, run on the machine as
that user `winferd pair '<link>'` (or pass `--pair '<link>'` to the script). Sign in to the agents once
over SSH: `claude`, `codex`.

| Option | |
| --- | --- |
| `--user <name>` | Who winferd and the agents run as; created if missing. Default: who called sudo, else `agent` |
| `--ssh-key <key or file>` | A public key that may log in as that user. Required if they have none yet |
| `--name <name>` | The machine's name in winfer. Default: the host name |
| `--pair <link>` | Pair at the end |
| `--agents <list>` | `claude`, `codex`, `claude,codex` (default) or `none` |
| `--no-browser` | Leave out Chromium and Node |
| `--lan` | Let winfers on the private network find the machine ("Nearby") and connect to it |
| `--passwordless-sudo` | The user, and so every agent, can become root without a password |
| `--winferd-version <tag>` | A certain winfer release, for the first install |

Running it again is safe, and applies changed options: pass all you want to keep, as `--name`, `--lan`
and `--passwordless-sudo` go back to their defaults when left out. It doesn't uninstall packages or
agents, or update winferd and the agents (winfer does that, or `winferd update`). Changing `--name` or
`--lan` restarts winferd, which ends its terminals.

A user the script creates has no password and no sudo rights. Administer the machine as root or as the
user you installed it with; the script warns if neither can log in over SSH.

## Network

From the internet only SSH gets in. winferd needs no open port: it connects out to the relay, and
directly to paired winfers on the same network, which it finds over mDNS (UDP 5353, open to private
addresses only). With `--lan` it also accepts connections itself. The kernel picks that port, so the
range 32768–60999 is then open to private addresses, along with anything else that listens there.

The rules are in `/etc/nftables.d/winfer-os.nft`, in a table of their own. Ports that Docker publishes
don't pass through it.

## Try it in a VM (macOS)

With [Lima](https://lima-vm.io) (`brew install lima`), from this folder:

```sh
limactl start --name winfer-os lima.yaml
limactl copy setup.sh ~/.lima/_config/user.pub winfer-os:/tmp/
limactl shell --workdir / winfer-os sudo sh /tmp/setup.sh --user agent --ssh-key /tmp/user.pub --name winfer-os

limactl shell --workdir / winfer-os sudo -iu agent   # a shell as the agents' user
limactl stop winfer-os
limactl start winfer-os
limactl delete -f winfer-os                          # the VM and everything in it
```

Over SSH: `ssh -i ~/.lima/_config/user agent@<address>`, with the `192.168.64.x` address the script prints.

## What it needs

Measured on arm64 in that VM (2 CPUs, 1 GiB RAM, 8 GiB disk), December 2026:

| | RAM in use | Disk in use |
| --- | --- | --- |
| Debian 13 cloud image | 0.2 GB | 0.9 GB |
| Everything, idle after a reboot | 0.2 GB (winferd itself: 19 MB) | 2.8 GB |
| Everything, with one page in Chromium and Claude Code started | 0.5 GB | |
| `--no-browser --agents none` | | 1.0 GB |

So 1 GiB of RAM is enough to run it and try one agent. Agents at work, their builds and tests, and more
browser tabs come on top, and Debian's cloud image has no swap: plan more for real use.
