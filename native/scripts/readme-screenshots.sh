#!/usr/bin/env bash
# Captures the README screenshots (docs/screenshots) from the native debug build's demo modes (macOS).
#
# Usage: native/scripts/readme-screenshots.sh [scene ...]   (default: every scene)
# Scenes: hero home light usage limits history devices
#
# Each scene starts target/debug/winfer-native with its own throwaway data (WINFER_NATIVE_IDENTIFIER,
# WINFER_VAULT_FILE), so no real threads, accounts or keys show; chat panes play scripted sessions
# (WINFER_NATIVE_CODE_DEMO) instead of starting agents. The browser panel shows readme-demo/index.html.
# Needs a debug build (`cargo build -p winfer-app --bin winfer-native`), Xcode's swiftc, and
# Screen Recording permission for the terminal that runs it.
set -euo pipefail
cd "$(dirname "$0")/.."
NATIVE="$PWD"
OUT="$NATIVE/../docs/screenshots"
BIN="$NATIVE/target/debug/winfer-native"
[ -x "$BIN" ] || { echo "build first: cargo build -p winfer-app --bin winfer-native" >&2; exit 1; }
WORK="$(mktemp -d)"
trap 'kill ${SERVER:-} 2>/dev/null; rm -rf "$WORK"' EXIT

# The headless Chromium the browser panel uses, if the installed app has downloaded one.
CHROME_DIR="$HOME/Library/Application Support/dev.winfer.native/browser/chrome-headless-shell-mac-$(uname -m | sed 's/x86_64/x64/')"
[ -z "${WINFER_CHROME:-}" ] && [ -x "$CHROME_DIR/chrome-headless-shell" ] && export WINFER_CHROME="$CHROME_DIR/chrome-headless-shell"

# A demo project for the workspace, and its page on a local server.
mkdir -p "$WORK/web-os" && cp scripts/readme-demo/index.html "$WORK/web-os/"
git -C "$WORK/web-os" init -q -b main && git -C "$WORK/web-os" add -A
git -C "$WORK/web-os" -c user.name=demo -c user.email=demo@example.com commit -qm "Initial commit"
PORT=8765
(cd "$WORK/web-os" && exec python3 -m http.server "$PORT" >/dev/null 2>&1) & SERVER=$!; disown "$SERVER"

# The id of a process's largest window, for `screencapture -l`.
cat > "$WORK/winid.swift" <<'SWIFT'
import CoreGraphics
let pid = Int32(CommandLine.arguments[1])!
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
let wins = list.filter { ($0[kCGWindowOwnerPID as String] as? Int32) == pid && ($0[kCGWindowLayer as String] as? Int) == 0 }
let best = wins.max { a, b in
  let wa = (a[kCGWindowBounds as String] as! [String: Any])["Width"] as! Double
  let wb = (b[kCGWindowBounds as String] as! [String: Any])["Width"] as! Double
  return wa < wb
}
if let w = best { print(w[kCGWindowNumber as String]!) }
SWIFT
swiftc -O "$WORK/winid.swift" -o "$WORK/winid"

# shot <name> <seconds> [VAR=value ...]
shot() {
  local name=$1 wait=$2; shift 2
  local id="dev.winfer.native.readme-$name"
  rm -rf "$HOME/Library/Application Support/$id"
  env WINFER_NATIVE_IDENTIFIER="$id" WINFER_VAULT_FILE="$WORK/vault-$name.json" WINFER_NATIVE_WORKSPACE="$WORK/web-os" "$@" \
    "$BIN" >"$WORK/$name.log" 2>&1 &
  local pid=$!; disown "$pid"
  sleep "$wait"
  local win; win=$("$WORK/winid" "$pid")
  screencapture -x -o -l "$win" "$WORK/$name.png"
  kill "$pid" 2>/dev/null; sleep 1; kill -9 "$pid" 2>/dev/null || true
  rm -rf "$HOME/Library/Application Support/$id"
  sips -Z 1920 "$WORK/$name.png" --out "$OUT/$name.png" >/dev/null
  echo "$OUT/$name.png"
}

CHAT=(WINFER_NATIVE_SPAWN=winfer WINFER_NATIVE_CODE_DEMO=1 WINFER_NATIVE_VIEW=workspace)
BROWSER=(WINFER_NATIVE_LAYER=browser "WINFER_NATIVE_URL=http://localhost:$PORT/")
for scene in "${@:-hero home light usage limits history devices}"; do
  for s in $scene; do
    case $s in
      hero) shot hero 12 "${CHAT[@]}" "${BROWSER[@]}" ;;
      home) shot home 25 WINFER_NATIVE_HOME_DEMO=1 WINFER_NATIVE_CODE_DEMO=home "WINFER_NATIVE_DEMO_MODELS=backend=codex/gpt-5.5,frontend=claude/opus" ;;
      light) shot light 16 WINFER_NATIVE_THEME=light "${CHAT[@]}" "${BROWSER[@]}" ;;
      usage) shot usage 14 "${CHAT[@]}" WINFER_NATIVE_LAYER=usage ;;
      limits) shot limits 14 WINFER_NATIVE_LAYER=usage-limits ;;
      history) shot history 12 "${CHAT[@]}" WINFER_NATIVE_LAYER=history ;;
      devices) shot devices 14 "${CHAT[@]}" WINFER_NATIVE_DEVICE_DEMO=1 WINFER_NATIVE_LAYER=devices ;;
      *) echo "unknown scene: $s" >&2; exit 1 ;;
    esac
  done
done
