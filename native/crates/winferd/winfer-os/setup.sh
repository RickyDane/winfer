#!/bin/sh
# Turns a stock minimal Debian 13 into a headless box for coding agents, run by winferd.
# See README.md next to this file. Run as root; running it again is safe and applies changed options.
#
#   sudo sh setup.sh --user agent --ssh-key ~/me.pub --pair '<link from winfer: Settings → WinferConnect>'
#
# Options (what you leave out goes back to its default on the next run):
#   --user <name>          who winferd and the agents run as; created if missing
#                          (default: the user who called sudo, else "agent")
#   --ssh-key <key|file>   a public key that may log in as that user (needed if they have none yet)
#   --name <name>          this machine's name in winfer (default: the host name)
#   --pair <link>          pair with the winfer that made the link (one-time, valid for 10 minutes)
#   --agents <list>        claude, codex (default: claude,codex), or none
#   --no-browser           leave out Chromium and Node (winfer's browser panel and agents' browser tools)
#   --lan                  let winfers on the private network find this machine and connect to it
#   --passwordless-sudo    let the user (and so every agent) become root without a password
#   --winferd-version <tag> a winfer release, e.g. v0.1.113 (default: the latest; only for the first install)
set -eu

INSTALL_URL="https://winfer.danehub.com/install.sh"
USER_NAME=""
SSH_KEY=""
NAME=""
PAIR=""
AGENTS="claude,codex"
BROWSER=1
LAN=0
NOPASSWD=0
VERSION=""

say() { printf '%s\n' "$*" >&2; }
step() { say "==> $*"; }
die() { say "error: $*"; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --user | --ssh-key | --name | --pair | --agents | --winferd-version)
      [ $# -ge 2 ] || die "$1 needs a value" ;;
  esac
  case "$1" in
    --user) USER_NAME="$2"; shift 2 ;;
    --ssh-key) SSH_KEY="$2"; shift 2 ;;
    --name) NAME="$2"; shift 2 ;;
    --pair) PAIR="$2"; shift 2 ;;
    --agents) AGENTS="$2"; shift 2 ;;
    --winferd-version) VERSION="$2"; shift 2 ;;
    --no-browser) BROWSER=0; shift ;;
    --lan) LAN=1; shift ;;
    --passwordless-sudo) NOPASSWD=1; shift ;;
    *) die "unknown option: $1" ;;
  esac
done

# --- Checks, before anything changes ---

[ "$(id -u)" = 0 ] || die "run this as root (sudo sh setup.sh …)"
# In a subshell: the file sets NAME and VERSION, which are ours here.
# shellcheck disable=SC1091,SC2153
os="$(. /etc/os-release && printf '%s %s' "${ID:-}" "${VERSION_ID:-}")"
[ "$os" = "debian 13" ] || die "this is for Debian 13, not $os"
[ -d /run/systemd/system ] || die "needs systemd (a VM or a real machine, not a plain container)"
[ -n "$USER_NAME" ] || USER_NAME="${SUDO_USER:-agent}"
[ "$USER_NAME" != root ] || USER_NAME=agent
printf '%s' "$USER_NAME" | grep -Eqx '[a-z_][a-z0-9_-]*' || die "not a user name: $USER_NAME"
[ "$AGENTS" != none ] || AGENTS=""
AGENTS="$(printf '%s' "$AGENTS" | tr ',' ' ')"
for agent in $AGENTS; do
  case "$agent" in claude | codex) ;; *) die "unknown agent: $agent (claude, codex or none)" ;; esac
done
if [ -n "$SSH_KEY" ] && [ -f "$SSH_KEY" ]; then SSH_KEY="$(cat "$SSH_KEY")"; fi
case "$SSH_KEY" in *"PRIVATE KEY"*) die "--ssh-key wants the public key (the .pub file)" ;; esac

home_of() { getent passwd "$1" | cut -d: -f6; }
has_key() { [ -s "$1/.ssh/authorized_keys" ] && grep -Eq '^[^#]*(ssh-|ecdsa-|sk-)[^ ]* +AAAA' "$1/.ssh/authorized_keys"; }

if [ -n "$SSH_KEY" ]; then
  printf '%s\n' "$SSH_KEY" | grep -Eq '^(ssh-|ecdsa-|sk-)[^ ]* +AAAA' || die "--ssh-key is neither a public key nor a file with one"
else
  old_home="$(home_of "$USER_NAME")"
  { [ -n "$old_home" ] && has_key "$old_home"; } ||
    die "$USER_NAME has no SSH key yet, and password login gets turned off: pass --ssh-key"
fi

# --- Packages ---

step "Packages"
export DEBIAN_FRONTEND=noninteractive
# What a netinst system may lack, plus procps: winferd finds leftover browsers with ps.
packages="ca-certificates curl git openssh-server nftables sudo libpam-systemd procps"
# Node: agents' browser tools are an npm package that winferd starts with npx.
# Fonts: without DejaVu, Debian shows sans-serif and system-ui as monospace; Liberation is Arial & co.
[ "$BROWSER" = 0 ] || packages="$packages chromium nodejs npm fonts-dejavu-core fonts-liberation fonts-noto-color-emoji"
apt-get -o DPkg::Lock::Timeout=300 update -qq
# shellcheck disable=SC2086
apt-get -o DPkg::Lock::Timeout=300 install -y -qq --no-install-recommends $packages >/dev/null
apt-get clean

# --- User ---

step "User $USER_NAME"
if ! getent passwd "$USER_NAME" >/dev/null; then
  useradd --create-home --shell /bin/bash "$USER_NAME"
fi
HOME_DIR="$(home_of "$USER_NAME")"
USER_ID="$(id -u "$USER_NAME")"
GROUP_ID="$(id -g "$USER_NAME")"

# Runs a command as the user, in their home, with a login's environment.
as_user() {
  (cd "$HOME_DIR" && exec runuser -u "$USER_NAME" -- env -i \
    HOME="$HOME_DIR" USER="$USER_NAME" LOGNAME="$USER_NAME" SHELL=/bin/bash LANG=C.UTF-8 \
    PATH="$HOME_DIR/.local/bin:/usr/local/bin:/usr/bin:/bin" XDG_RUNTIME_DIR="/run/user/$USER_ID" "$@")
}

if [ -n "$SSH_KEY" ]; then
  # As the user: root following links in a folder they own could be led elsewhere.
  # shellcheck disable=SC2016
  as_user sh -c '
    umask 077
    mkdir -p .ssh
    touch .ssh/authorized_keys
    printf "%s\n" "$1" | while IFS= read -r key; do
      [ -z "$key" ] || grep -qxF -- "$key" .ssh/authorized_keys || printf "%s\n" "$key" >> .ssh/authorized_keys
    done' sh "$SSH_KEY"
fi

sudoers=/etc/sudoers.d/winfer-os
if [ "$NOPASSWD" = 1 ]; then
  printf '%s ALL=(ALL:ALL) NOPASSWD: ALL\n' "$USER_NAME" > "$sudoers.new"
  chmod 0440 "$sudoers.new"
  visudo -cqf "$sudoers.new" || { rm -f "$sudoers.new"; die "sudo refused the rule for $USER_NAME"; }
  mv -f "$sudoers.new" "$sudoers"
else
  rm -f "$sudoers"
fi

# --- SSH: keys only ---

step "SSH"
# sshd takes the first value it reads, so this has to sort before what cloud images put there.
cat > /etc/ssh/sshd_config.d/00-winfer-os.conf <<'EOF'
# Written by winfer OS's setup.sh.
PasswordAuthentication no
KbdInteractiveAuthentication no
EOF
mkdir -p /run/sshd
sshd -t
sshd_now="$(sshd -T)"
printf '%s\n' "$sshd_now" | grep -qx 'passwordauthentication no' ||
  die "sshd still allows passwords: does /etc/ssh/sshd_config include sshd_config.d first?"
systemctl enable -q ssh
systemctl reload-or-restart ssh
ssh_ports="$(printf '%s\n' "$sshd_now" | awk '$1 == "port" { printf "%s%s", sep, $2; sep = ", " }')"

# --- Firewall ---

step "Firewall"
lan_rules=""
if [ "$LAN" = 1 ]; then
  # winferd listens on a port the kernel picks, so the whole range it picks from.
  range="$(awk '{ print $1 "-" $2 }' /proc/sys/net/ipv4/ip_local_port_range)"
  lan_rules="ip saddr @private4 tcp dport $range accept comment \"winferd --lan\""
fi
mkdir -p /etc/nftables.d
cat > /etc/nftables.d/winfer-os.nft <<EOF
# Written by winfer OS's setup.sh; changes are lost when it runs again.
# Its own table, so rules of others (Docker) stay. Declared first, so deleting it always works.
table inet winfer_os
delete table inet winfer_os
table inet winfer_os {
  set private4 {
    type ipv4_addr; flags interval
    elements = { 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16 }
  }
  set private6 {
    type ipv6_addr; flags interval
    elements = { fc00::/7, fe80::/10 }
  }
  chain input {
    type filter hook input priority filter; policy drop;
    ct state established,related accept
    ct state invalid drop
    iif "lo" accept
    tcp dport { $ssh_ports } accept comment "SSH"
    # IPv6 doesn't work without these.
    icmpv6 type { nd-router-solicit, nd-router-advert, nd-neighbor-solicit, nd-neighbor-advert, mld-listener-query } accept
    ip6 saddr fe80::/10 udp dport 546 accept comment "DHCPv6"
    ip saddr @private4 icmp type echo-request accept
    ip6 saddr @private6 icmpv6 type echo-request accept
    # winferd finds paired winfers on the private network over mDNS and connects to them itself.
    ip saddr @private4 udp dport 5353 accept comment "mDNS"
    ip6 saddr @private6 udp dport 5353 accept comment "mDNS"
    $lan_rules
  }
}
EOF
include='include "/etc/nftables.d/winfer-os.nft"'
grep -qxF "$include" /etc/nftables.conf || printf '\n%s\n' "$include" >> /etc/nftables.conf
nft -c -f /etc/nftables.conf
# Loads only our table: (re)starting the service would flush everyone's rules.
nft -f /etc/nftables.d/winfer-os.nft
systemctl enable -q nftables

# --- winferd and the agents, as the user ---

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
chmod 0755 "$tmp"
fetch() { curl -fsSL --retry 3 "$1" -o "$tmp/$2" && chmod 0644 "$tmp/$2" || die "couldn't download $1"; }

# Keeps the user's services running with nobody logged in, from boot on.
loginctl enable-linger "$USER_NAME"
systemctl start "user@$USER_ID.service"

step "winferd"
WINFERD="$HOME_DIR/.local/bin/winferd"
if [ ! -x "$WINFERD" ]; then
  fetch "$INSTALL_URL" winferd.sh
  as_user sh "$tmp/winferd.sh" --no-service ${VERSION:+--version "$VERSION"}
fi

# Settings it reads at startup; restart only if they changed, as that ends its terminals.
before="$(as_user sh -c 'cat .config/winferd/name .config/systemd/user/winferd.service.d/winfer-os.conf 2>/dev/null' || true)"
# shellcheck disable=SC2016
as_user sh -c '
  mkdir -p .config/winferd .config/systemd/user/winferd.service.d
  if [ -n "$1" ]; then printf "%s\n" "$1" > .config/winferd/name; else rm -f .config/winferd/name; fi
  conf=.config/systemd/user/winferd.service.d/winfer-os.conf
  if [ "$2" = 1 ]; then printf "[Service]\nExecStart=\nExecStart=%s run --lan\n" "$3" > "$conf"; else rm -f "$conf"; fi
' sh "$NAME" "$LAN" "$WINFERD"
after="$(as_user sh -c 'cat .config/winferd/name .config/systemd/user/winferd.service.d/winfer-os.conf 2>/dev/null' || true)"
was_running=0
as_user systemctl --user -q is-active winferd && was_running=1
as_user "$WINFERD" service install >/dev/null
if [ "$was_running" = 1 ] && [ "$before" != "$after" ]; then as_user systemctl --user restart winferd; fi

for agent in $AGENTS; do
  if [ -x "$HOME_DIR/.local/bin/$agent" ]; then continue; fi # they update themselves, or from winfer
  step "$agent"
  case "$agent" in
    claude) fetch https://claude.ai/install.sh claude.sh; as_user bash "$tmp/claude.sh" ;;
    codex) fetch https://chatgpt.com/codex/install.sh codex.sh; as_user CODEX_NON_INTERACTIVE=1 sh "$tmp/codex.sh" ;;
  esac
done

sleep 2
as_user systemctl --user -q is-active winferd || die "winferd isn't running: sudo journalctl _UID=$USER_ID"

if [ -n "$PAIR" ]; then
  step "Pairing"
  as_user "$WINFERD" pair "$PAIR"
fi

say ""
say "Done: $(as_user "$WINFERD" --version) runs as $USER_NAME, from boot on."
say "Log in with: ssh $USER_NAME@<address> (this machine's: $(hostname -I | sed 's/ *$//'))"
[ -z "$AGENTS" ] || say "Sign in to the agents once, as $USER_NAME: $AGENTS"
[ -n "$PAIR" ] || say "Pair it with winfer (Settings → WinferConnect), as $USER_NAME: winferd pair '<link>'"
if [ -z "${SUDO_USER:-}" ] && [ "$NOPASSWD" = 0 ] && ! has_key /root; then
  say "Warning: root has no SSH key and passwords are off now, so nobody can administer this machine over SSH."
  say "         Before you log out, add a key to /root/.ssh/authorized_keys."
fi
