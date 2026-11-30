#!/usr/bin/env bash
# Checks Jarvis's computer control on this Mac with the winfer Desktop Helper's own permissions:
# permission status, a screenshot of the main screen (size, not blank, never-touch apps left
# out), the front app's accessibility tree (no password values), opening Calculator and going
# back to the app in front, OCR, calendar access. No clicks, no typing.
#
# Usage: native/scripts/jarvis-selftest.sh [--only a,b] [--skip c,d]
#   steps: permissions, screenshot, ui-tree, open-app, ocr, calendar
#   WINFER_DESKTOP_HELPER=/path/to/winfer-desktop-helper picks the helper explicitly.
# Grant the helper Accessibility and Screen Recording first (Settings → Jarvis in winfer).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
INNER="Contents/Helpers/WinferDesktopHelper.app/Contents/MacOS/winfer-desktop-helper"

find_helper() {
  if [[ -n "${WINFER_DESKTOP_HELPER:-}" ]]; then echo "$WINFER_DESKTOP_HELPER"; return; fi
  # Installed apps first (their helper holds the permissions you granted), then the dev app
  # bundle (scripts/dev-app-macos.sh), then a bare debug build.
  local c
  for c in /Applications/winfer.app "$HOME/Applications/winfer.app" /Applications/*.app "$ROOT/target/debug/winfer-dev.app"; do
    if [[ -x "$c/$INNER" ]]; then echo "$c/$INNER"; return; fi
  done
  if [[ -x "$ROOT/target/debug/winfer-desktop-helper" ]]; then echo "$ROOT/target/debug/winfer-desktop-helper"; return; fi
  return 1
}

HELPER="$(find_helper)" || { echo "No winfer Desktop Helper found. Install winfer, run native/scripts/dev-app-macos.sh, or set WINFER_DESKTOP_HELPER." >&2; exit 2; }
echo "Helper: $HELPER" >&2
exec "$HELPER" --self-test "$@"
