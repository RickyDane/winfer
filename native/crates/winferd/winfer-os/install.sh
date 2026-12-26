#!/bin/sh
# Installs WinferOS, a machine of their own for coding agents: in a VM on this Mac, on a Debian 13
# server over SSH, or right here on Debian 13.
#
#   curl -fsSL https://winfer.danehub.com/os.sh | sh
#
# In a terminal it asks what it needs. Agents and scripts pass options instead:
#
#   curl -fsSL https://winfer.danehub.com/os.sh | sh -s -- --yes --json --pair '<link>'
#
# Where (default: --vm on a Mac, --here on Debian 13):
#   --vm                   a VM on this Mac (made with Lima, which it installs if missing)
#   --host <[user@]host>   a Debian 13 server you reach over SSH, as root or with sudo
#   --here                 this Debian 13 machine (as root or with sudo)
# What:
#   --name <name>          the machine's name, also in winfer (default for a VM: winfer-os)
#   --pair <link>          pair it with winfer (Settings → WinferConnect; valid for 10 minutes)
#   --agents <list>        claude, codex (default: claude,codex), or none
#   --cpus <n> --memory <GB> --disk <GB>
#                          the VM's size (default: all cores, a quarter of the memory but 2 to 8, 40;
#                          it only takes from the Mac what it uses)
#   --no-browser, --lan, --passwordless-sudo, --user <name>, --ssh-key <key|file>, --winferd-version <tag>
#                          passed on to setup.sh, see there or README.md
# How:
#   --yes                  don't ask, take the defaults
#   --json                 the result as one line of JSON on stdout; all else goes to stderr
#   --dry-run              only say what it would do
#   --status               is the VM (--name) or --host set up and ready? With --json for scripts
#   --remove               delete the VM --name and everything in it (needs --yes, or asks)
#
# Running it again on the same machine is safe and applies changed options.
# Exit codes: 0 done, 1 failed, 2 wrong options, 3 needs --yes (nobody to ask).
set -eu

RELEASE="${WINFER_OS_VERSION:-}"
REPO="RickyDane/winfer"
MODE="" HOST="" NAME="" PAIR="" AGENTS="claude,codex" CPUS="" MEMORY="" DISK=""
USER_NAME="" SSH_KEY="" WINFERD_VERSION="" BROWSER=1 LAN=0 NOPASSWD=0
YES=0 JSON=0 DRY=0 ACTION=install

say() { printf '%s\n' "$*" >&2; }
step() { say "${B}==>${R} $*"; }
json_text() { printf '%s' "$1" | tr '\n\t' '  ' | sed 's/\\/\\\\/g; s/"/\\"/g'; }
fail() { # <exit code> <message>
  say "error: $2"
  [ "$JSON" = 0 ] || printf '{"ok":false,"error":"%s"}\n' "$(json_text "$2")"
  exit "$1"
}
die() { fail 1 "$*"; }
C="" B="" D="" R=""
if [ -t 2 ]; then E="$(printf '\033')"; C="${E}[38;5;105m" B="${E}[1m" D="${E}[2m" R="${E}[0m"; fi

for arg in "$@"; do [ "$arg" != --json ] || JSON=1; done
while [ $# -gt 0 ]; do
  case "$1" in
    --host | --name | --pair | --agents | --cpus | --memory | --disk | --user | --ssh-key | --winferd-version)
      [ $# -ge 2 ] || fail 2 "$1 needs a value" ;;
  esac
  case "$1" in
    --vm) MODE=vm; shift ;;
    --here) MODE=here; shift ;;
    --host) MODE=host; HOST="$2"; shift 2 ;;
    --name) NAME="$2"; shift 2 ;;
    --pair) PAIR="$2"; shift 2 ;;
    --agents) AGENTS="$2"; shift 2 ;;
    --cpus) CPUS="$2"; shift 2 ;;
    --memory) MEMORY="$2"; shift 2 ;;
    --disk) DISK="$2"; shift 2 ;;
    --user) USER_NAME="$2"; shift 2 ;;
    --ssh-key) SSH_KEY="$2"; shift 2 ;;
    --winferd-version) WINFERD_VERSION="$2"; shift 2 ;;
    --no-browser) BROWSER=0; shift ;;
    --lan) LAN=1; shift ;;
    --passwordless-sudo) NOPASSWD=1; shift ;;
    --yes | -y) YES=1; shift ;;
    --json) shift ;;
    --dry-run) DRY=1; shift ;;
    --status) ACTION=status; shift ;;
    --remove) ACTION=remove; shift ;;
    --help | -h) say "Options: https://github.com/$REPO/blob/main/native/crates/winferd/winfer-os/README.md"; exit 0 ;;
    *) fail 2 "unknown option: $1" ;;
  esac
done
for n in "$CPUS" "$MEMORY" "$DISK"; do
  case "$n" in *[!0-9]*) fail 2 "--cpus, --memory and --disk take whole numbers" ;; esac
done
if [ -n "$NAME" ]; then
  printf '%s' "$NAME" | grep -Eqx '[A-Za-z0-9][A-Za-z0-9-]{0,39}' || fail 2 "--name takes letters, digits and dashes"
fi
case "$HOST" in -*) fail 2 "not a host: $HOST" ;; esac

if [ -z "$MODE" ]; then
  case "$(uname -s)" in
    Darwin) MODE=vm ;;
    Linux) MODE=here ;;
    *) fail 2 "run this on macOS or Debian 13, or pass --host" ;;
  esac
fi
if [ "$MODE" = vm ]; then
  [ "$(uname -s)" = Darwin ] || fail 2 "--vm is for macOS; on Debian 13 use --here, for a server --host"
  [ "$(sw_vers -productVersion | cut -d. -f1)" -ge 13 ] || die "the VM needs macOS 13 or newer"
  NAMED="$NAME"
  : "${NAME:=winfer-os}" "${USER_NAME:=agent}"
fi
TOOLS="$HOME/.local/share/winfer-os"
PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$TOOLS/lima/bin"

# A person at a terminal gets asked; the script itself may come in through stdin.
ASK=0
if [ "$YES" = 0 ] && [ "$JSON" = 0 ] && [ -t 2 ] && (: < /dev/tty) 2>/dev/null; then ASK=1; fi
ask() { # <question> <default>
  printf '%s %s ' "$1" "${2:+${D}[$2]$R}" >&2
  IFS= read -r answer < /dev/tty || answer=""
  [ -n "$answer" ] || answer="$2"
}
sure() { # <question>: yes, or stop
  [ "$YES" = 0 ] || return 0
  [ "$ASK" = 1 ] || fail 3 "nothing done yet: pass --yes to go ahead"
  ask "$1" "y/N"
  case "$answer" in y | Y | yes) ;; *) say "Nothing changed."; exit 0 ;; esac
}

vm_exists() { command -v limactl >/dev/null 2>&1 && limactl list -q 2>/dev/null | grep -qxF "$NAME"; }
vm_status() { limactl list -f '{{.Status}}' "$NAME" 2>/dev/null; }
# Only a VM this script made: marked in its settings.
vm_ours() { limactl list -f '{{.Dir}}' "$NAME" 2>/dev/null | { read -r dir && grep -q 'WinferOS' "$dir/lima.yaml"; }; }
in_vm() { limactl shell --workdir / "$NAME" "$@" < /dev/null; }
vm_address() { in_vm ip -4 -o addr show lima0 2>/dev/null | awk '{ sub("/.*", "", $4); print $4; exit }'; }
remote() { ssh -o ConnectTimeout=15 "$HOST" "$@"; }

# --- Status and removal ---

if [ "$ACTION" = status ]; then
  flag=""
  [ "$JSON" = 0 ] || flag=--json
  case "$MODE" in
    vm)
      vm_exists || die "there is no VM named $NAME"
      [ "$(vm_status)" = Running ] || die "the VM $NAME is stopped: limactl start $NAME"
      in_vm sudo winfer-os $flag ;;
    host)
      # shellcheck disable=SC2029
      remote "winfer-os $flag" ;;
    here) winfer-os $flag ;;
  esac
  exit
fi
if [ "$ACTION" = remove ]; then
  [ "$MODE" = vm ] || fail 2 "--remove deletes VMs only"
  vm_exists || die "there is no VM named $NAME"
  vm_ours || die "$NAME wasn't made by this installer; delete it with: limactl delete $NAME"
  sure "Delete the VM $NAME and everything in it? This can't be undone."
  limactl delete -f "$NAME" >&2
  [ "$JSON" = 0 ] || printf '{"ok":true,"removed":"%s"}\n' "$NAME"
  exit 0
fi

# --- What to do ---

say ""
say "  ${C}╭────╮╭─────╮$R"
say "  ${C}│    ││▂▅▃▇▄│$R   ${B}WinferOS$R"
say "  ${C}│ ❯_ │╰─────╯$R   A machine of their own for your coding agents"
say "  ${C}│    │╭─────╮$R"
say "  ${C}╰────╯╰─ ━━ ╯$R"
say ""

exists=0
if [ "$MODE" = vm ]; then
  # A person who named none gets offered the next free one.
  if [ "$ASK" = 1 ] && [ -z "$NAMED" ]; then
    n=2
    while vm_exists; do NAME="winfer-os-$n"; n=$((n + 1)); done
  fi
  if vm_exists; then
    vm_ours || die "a VM named $NAME exists and wasn't made by this installer: pass another --name"
    exists=1
  fi
  if [ "$ASK" = 1 ] && [ "$exists" = 0 ]; then
    ask "Name of the machine?" "$NAME"
    printf '%s' "$answer" | grep -Eqx '[A-Za-z0-9][A-Za-z0-9-]{0,39}' || fail 2 "a name takes letters, digits and dashes"
    NAME="$answer"
    ! vm_exists || die "a VM named $NAME exists already: pass --name $NAME to set it up again"
  fi
  : "${CPUS:=$(sysctl -n hw.logicalcpu)}" "${DISK:=40}"
  if [ -z "$MEMORY" ]; then
    MEMORY=$(($(sysctl -n hw.memsize) / 4294967296))
    [ "$MEMORY" -ge 2 ] || MEMORY=2
    [ "$MEMORY" -le 8 ] || MEMORY=8
  fi
  : "${SSH_KEY:=$HOME/.lima/_config/user.pub}"
  if [ "$exists" = 1 ]; then what="set up the VM $NAME again"; else what="make the VM $NAME ($CPUS CPUs, $MEMORY GB memory, up to $DISK GB disk)"; fi
elif [ "$MODE" = host ]; then
  what="set up $HOST"
else
  what="set up this machine"
fi
if [ "$ASK" = 1 ] && [ -z "$PAIR" ]; then
  say "To use it from winfer, make a pair link there: Settings → WinferConnect."
  ask "Pair link? (Enter to do it later)" ""
  PAIR="$answer"
fi

say "This will $what:"
if [ "$MODE" = vm ] && ! command -v limactl >/dev/null 2>&1; then say "  - install Lima, which runs the VM"; fi
say "  - Debian 13 with winferd, agents: $AGENTS$([ "$BROWSER" = 0 ] || echo ", Chromium"), Node 24 and search tools"
say "  - SSH with keys only (password login is turned off), a firewall, automatic security updates"
[ -z "$PAIR" ] || say "  - pair it with winfer"
if [ "$DRY" = 1 ]; then
  [ "$JSON" = 0 ] || printf '{"ok":true,"dryRun":true,"plan":"%s"}\n' "$(json_text "$what")"
  exit 0
fi
sure "Go ahead?"

# --- The files ---

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
sha256() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
here="$(cd "$(dirname "$0")" 2>/dev/null && pwd)" || here=""
if [ -n "$here" ] && [ -f "$here/setup.sh" ] && [ -f "$here/files/winfer-check" ]; then
  cp -R "$here/setup.sh" "$here/lima.yaml" "$here/files" "$tmp/"
else
  if [ -n "$RELEASE" ]; then base="https://github.com/$REPO/releases/download/$RELEASE"; else base="https://github.com/$REPO/releases/latest/download"; fi
  base="${WINFER_OS_BASE_URL:-$base}"
  step "Downloading WinferOS"
  for f in winfer-os.tar.gz winfer-os.tar.gz.sha256; do
    curl -fsSL --retry 3 "$base/$f" -o "$tmp/$f" || die "couldn't download $base/$f"
  done
  [ "$(sha256 "$tmp/winfer-os.tar.gz")" = "$(tr -d ' \n' < "$tmp/winfer-os.tar.gz.sha256")" ] || die "checksum mismatch: not installing"
  tar -xzf "$tmp/winfer-os.tar.gz" -C "$tmp"
fi

# The options for setup.sh, quoted for a shell on the other side.
quote() { printf "'%s' " "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }
if [ -n "$SSH_KEY" ] && [ "$MODE" != vm ] && [ -f "$SSH_KEY" ]; then SSH_KEY="$(cat "$SSH_KEY")"; fi
setup_args() {
  printf -- '--agents '; quote "$AGENTS"
  [ -z "$USER_NAME" ] || { printf -- '--user '; quote "$USER_NAME"; }
  [ -z "$SSH_KEY" ] || { printf -- '--ssh-key '; quote "$SSH_KEY"; }
  [ -z "$NAME" ] || { printf -- '--name '; quote "$NAME"; }
  [ -z "$PAIR" ] || { printf -- '--pair '; quote "$PAIR"; }
  [ -z "$WINFERD_VERSION" ] || { printf -- '--winferd-version '; quote "$WINFERD_VERSION"; }
  [ "$BROWSER" = 1 ] || printf -- '--no-browser '
  [ "$LAN" = 0 ] || printf -- '--lan '
  [ "$NOPASSWD" = 0 ] || printf -- '--passwordless-sudo '
}
# Unpacks the files that come in through stdin and runs setup.sh as root.
receive() {
  # shellcheck disable=SC2016
  printf '%s' 'set -e; d=$(mktemp -d); trap "rm -rf $d" EXIT; tar -xzf - -C "$d"; '
  # shellcheck disable=SC2016
  printf '%s' 'if [ "$(id -u)" = 0 ]; then s=; else s=sudo; fi; $s sh "$d/setup.sh" '
  setup_args
}
# Without macOS's file attributes, which Linux's tar complains about.
pack() {
  if [ "$(uname -s)" = Darwin ]; then COPYFILE_DISABLE=1 tar --no-xattrs -C "$tmp" -czf - setup.sh files; else tar -C "$tmp" -czf - setup.sh files; fi
}

# --- Install ---

started="$(date +%s)"
if [ "$MODE" = vm ]; then
  if ! command -v limactl >/dev/null 2>&1; then
    step "Installing Lima"
    if command -v brew >/dev/null 2>&1; then
      brew install --quiet lima >&2 || die "Homebrew couldn't install Lima"
    else
      case "$(uname -m)" in arm64) arch=arm64 ;; *) arch=x86_64 ;; esac
      lima=https://github.com/lima-vm/lima/releases
      tag="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$lima/latest" | sed 's|.*/v||')"
      file="lima-$tag-Darwin-$arch.tar.gz"
      curl -fsSL --retry 3 "$lima/download/v$tag/$file" -o "$tmp/$file" || die "couldn't download Lima"
      curl -fsSL --retry 3 "$lima/download/v$tag/SHA256SUMS" -o "$tmp/lima.sums" || die "couldn't download Lima's checksums"
      [ "$(sha256 "$tmp/$file")" = "$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1 }' "$tmp/lima.sums")" ] || die "Lima's checksum doesn't match"
      mkdir -p "$TOOLS/lima"
      tar -xzf "$tmp/$file" -C "$TOOLS/lima"
    fi
  fi
  if [ "$exists" = 0 ]; then
    step "Making the VM (downloads Debian the first time)"
    limactl start --tty=false --log-level=warn --name "$NAME" --cpus "$CPUS" --memory "$MEMORY" --disk "$DISK" "$tmp/lima.yaml" >&2 ||
      die "couldn't start the VM; see: limactl list, and remove it with --remove"
  elif [ "$(vm_status)" != Running ]; then
    step "Starting the VM"
    limactl start --tty=false --log-level=warn "$NAME" >&2 || die "couldn't start the VM"
  fi
  SSH_KEY="$(cat "$SSH_KEY")" || die "couldn't read the SSH key"
  # shellcheck disable=SC2086
  pack | limactl shell --workdir / "$NAME" sudo sh -c "$(receive)" >&2 || die "the setup in the VM failed; it's safe to run this again"
  if in_vm test -e /run/winfer-os-reboot; then
    step "Restarting into the faster kernel"
    limactl stop "$NAME" >/dev/null 2>&1 && limactl start --tty=false --log-level=warn "$NAME" >&2 || die "the VM didn't come back: limactl start $NAME"
  fi
  address="$(vm_address)"
  login="ssh -i ~/.lima/_config/user $USER_NAME@$address"
  # winferd starts at boot, a moment after SSH.
  tries=0
  until status="$(in_vm sudo winfer-os --json 2>/dev/null)"; do
    tries=$((tries + 1))
    [ "$tries" -lt 20 ] || die "winferd isn't running in the VM; look with: $login"
    sleep 1
  done
elif [ "$MODE" = host ]; then
  step "Setting up $HOST"
  # A user made on the server needs a key; yours, unless you named one.
  if [ -z "$SSH_KEY" ]; then
    for f in "$HOME/.ssh/id_ed25519.pub" "$HOME/.ssh/id_ecdsa.pub" "$HOME/.ssh/id_rsa.pub"; do
      [ ! -f "$f" ] || { SSH_KEY="$(cat "$f")"; break; }
    done
  fi
  # shellcheck disable=SC2016
  remote 'test "$(id -u)" = 0 || sudo -n true' 2>/dev/null || die "can't log in to $HOST with a key, or it asks for a sudo password: log in as root, or run this on the server"
  # shellcheck disable=SC2029
  pack | remote "sh -c $(quote "$(receive)")" >&2 || die "the setup on $HOST failed; it's safe to run this again"
  # shellcheck disable=SC2016
  status="$(remote 'if [ "$(id -u)" = 0 ]; then winfer-os --json; else sudo -n winfer-os --json; fi')" || die "winferd isn't running on $HOST"
  address="${HOST#*@}"
  login="ssh $(printf '%s' "$status" | sed 's/.*"user":"\([^"]*\)".*/\1/')@$address"
else
  sudo=""
  [ "$(id -u)" = 0 ] || sudo=sudo
  [ -n "$SSH_KEY" ] || SSH_KEY=""
  # shellcheck disable=SC2086
  eval "$sudo sh \"\$tmp/setup.sh\" $(setup_args)" >&2 || die "the setup failed; it's safe to run this again"
  status="$($sudo winfer-os --json)" || die "winferd isn't running"
  address="$(hostname -I | cut -d' ' -f1)"
  login="ssh $(printf '%s' "$status" | sed 's/.*"user":"\([^"]*\)".*/\1/')@$address"
fi

# --- Result ---

if [ "$JSON" = 1 ]; then
  printf '{"ok":true,"kind":"%s","address":"%s","ssh":"%s","seconds":%s,"status":%s}\n' \
    "$MODE" "$address" "$(json_text "$login")" "$(($(date +%s) - started))" "$status"
  exit 0
fi
say ""
say "${B}WinferOS is ready.$R $D($(($(date +%s) - started)) s)$R"
say "  Log in     $login"
[ "$MODE" != vm ] || say "  Stop       limactl stop $NAME   $D(start again: limactl start $NAME)$R"
[ -n "$PAIR" ] || say "  Pair       winfer → Settings → WinferConnect, then there: winferd pair '<link>'"
[ "$AGENTS" = none ] || say "  Sign in    once, after logging in: $(printf '%s' "$AGENTS" | sed 's/,/, /g')"
case "$status" in *'"rebootNeeded":true'*) say "  Restart    once, to start the faster kernel" ;; esac
