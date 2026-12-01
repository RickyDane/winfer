#!/usr/bin/env bash
# Checks Jarvis's computer control on this Mac with the winfer Desktop Helper's own permissions:
# permission status, a screenshot of the main screen (size, not blank, never-touch apps left
# out), the front app's accessibility tree (no password values), opening Calculator and going
# back to the app in front, OCR, calendar access. No clicks, no typing.
#
# Usage: native/scripts/jarvis-selftest.sh [--request] [--only a,b] [--skip c,d]
#   steps: permissions, screenshot, ui-tree, open-app, ocr, calendar
#   --request  first shows macOS's prompts for the permissions that are missing (Accessibility,
#              Screen Recording, Calendars), so the helper appears in System Settings' lists.
#   WINFER_DESKTOP_HELPER=/path/to/winfer-desktop-helper picks the helper explicitly.
# The helper runs from the same private copy outside the app that winfer starts (macOS would
# count a helper inside winfer.app as winfer itself), so the permissions checked are the ones
# winfer's Jarvis uses. Grant them in winfer's Settings → Jarvis, or with --request.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
INNER="Contents/Helpers/WinferDesktopHelper.app/Contents/MacOS/winfer-desktop-helper"

find_helper() {
  if [[ -n "${WINFER_DESKTOP_HELPER:-}" ]]; then echo "$WINFER_DESKTOP_HELPER"; return; fi
  # Installed apps first (their helper holds the permissions you granted), then the dev app
  # (scripts/dev-app-macos.sh installs it to ~/Applications), then a bare debug build.
  local c
  for c in /Applications/winfer.app "$HOME/Applications/winfer.app" /Applications/*.app "$HOME/Applications/winfer-dev.app" "$ROOT/target/debug/winfer-dev.app"; do
    if [[ -x "$c/$INNER" ]]; then echo "$c/$INNER"; return; fi
  done
  if [[ -x "$ROOT/target/debug/winfer-desktop-helper" ]]; then echo "$ROOT/target/debug/winfer-desktop-helper"; return; fi
  return 1
}

HELPER="$(find_helper)" || { echo "No winfer Desktop Helper found. Install winfer, run native/scripts/dev-app-macos.sh, or set WINFER_DESKTOP_HELPER." >&2; exit 2; }
echo "Helper: $HELPER" >&2
case "$HELPER" in
  */WinferDesktopHelper.app/Contents/MacOS/*)
    PLIST="${HELPER%/Contents/MacOS/*}/Contents/Info.plist"
    NAME="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleName' "$PLIST" 2>/dev/null || echo "winfer Desktop Helper")"
    echo "In System Settings → Privacy & Security it is listed as \"$NAME\"." >&2
    ;;
  *)
    cat >&2 <<WARN

!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!
!! WARNING: this is a BARE helper binary, not the one bundled in winfer:
!!   $HELPER
!! Its permissions are not the ones winfer's Jarvis uses, and it asks macOS for none (--request
!! does nothing here): each bare build would leave its own "winfer-desktop-helper" entry in
!! System Settings. Build and install the dev app with native/scripts/dev-app-macos.sh, or set
!! WINFER_DESKTOP_HELPER to a bundled helper.
!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!

WARN
    ;;
esac
exec "$HELPER" --self-test "$@"
