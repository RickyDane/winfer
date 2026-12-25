#!/usr/bin/env bash
# Runs the debug build as a real app bundle, so macOS privacy prompts (microphone, speech
# recognition for the composer's dictation) are asked for by it instead of the terminal or
# installed winfer that started it, which would get the process killed without their usage texts.
#
# Usage: native/scripts/dev-app-macos.sh [--no-open]   (WINFER_* variables set when calling it are
#   passed on). The app is built in target/debug/winfer-dev.app and installed to
#   ~/Applications/winfer-dev.app, which is what runs: the desktop helper inside it is its own
#   process for macOS's privacy checks, and on an external volume (or in Desktop, Documents,
#   Downloads) macOS would ask it for access to its own folder, a prompt it can't show.
# It keeps its data apart from the installed app: its bundle identifier dev.winfer.native.dev is
# also its data identifier (WINFER_NATIVE_IDENTIFIER still overrides it), so both run at once,
# and opening ~/Applications/winfer-dev.app by hand works too. The desktop helper (Jarvis's
# permissions) is bundled inside it.
#
# Signing: macOS ties privacy permissions to the code signature. Ad-hoc signatures change with
# every build, so Accessibility, Screen Recording and Calendars would be asked for again after
# each one. With a stable identity they stay: run scripts/dev-signing-cert.sh once (it creates
# the self-signed "winfer dev" identity), and this script uses it (or set
# WINFER_DEV_SIGN_IDENTITY to another one).
set -euo pipefail
cd "$(dirname "$0")/.."

# The browser panel's Chromium.
. scripts/cef.sh "$(rustc -vV | sed -n 's/host: //p')"
cargo build -p winfer-app --bin winfer-native --features native-browser
cargo build -p winfer-cef --bin winfer-browser-helper
cargo build -p winfer-desktop-helper --bin winfer-desktop-helper
APP="target/debug/winfer-dev.app"
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/debug/winfer-native "$APP/Contents/MacOS/winfer"
bundle_browser "$APP" target/debug
cp ../src-tauri/icons/icon.icns "$APP/Contents/Resources/icon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>winfer dev</string>
  <key>CFBundleIdentifier</key><string>dev.winfer.native.dev</string>
  <key>CFBundleExecutable</key><string>winfer</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>winfer uses the microphone for voice input and live voice.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>winfer turns what you say into text, on this Mac, when you dictate a message, listen for the wake phrase or transcribe in the background.</string>
  <key>NSBluetoothAlwaysUsageDescription</key><string>Websites you sign in to in winfer's browser use Bluetooth to reach the passkey on your phone.</string>
</dict></plist>
PLIST
HELPER="$APP/Contents/Helpers/WinferDesktopHelper.app"
mkdir -p "$HELPER/Contents/MacOS"
cp target/debug/winfer-desktop-helper "$HELPER/Contents/MacOS/winfer-desktop-helper"
cat > "$HELPER/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>winfer dev Desktop Helper</string>
  <key>CFBundleIdentifier</key><string>dev.winfer.native.dev.desktop-helper</string>
  <key>CFBundleExecutable</key><string>winfer-desktop-helper</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSUIElement</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>Jarvis controls other apps with AppleScript when you ask it to, and never touches the apps on its never-touch list.</string>
  <key>NSCalendarsUsageDescription</key><string>winfer reads your calendar to tell you about upcoming events when you ask or before they start, and to plan your day.</string>
  <key>NSCalendarsFullAccessUsageDescription</key><string>winfer reads your calendar to tell you about upcoming events when you ask or before they start, and to plan your day.</string>
</dict></plist>
PLIST
IDENTITY="${WINFER_DEV_SIGN_IDENTITY:-}"
if [ -z "$IDENTITY" ] && security find-identity -v -p codesigning 2>/dev/null | grep -q '"winfer dev"'; then
  IDENTITY="winfer dev"
fi
if [ -z "$IDENTITY" ]; then
  echo "dev-app-macos.sh: signing ad hoc; macOS asks for Jarvis's permissions again after each build." >&2
  echo "  Run scripts/dev-signing-cert.sh once to create a stable \"winfer dev\" signing identity." >&2
  IDENTITY="-"
fi
# What's inside first, then the app around it.
sign_browser "$APP" "$IDENTITY"
codesign --force --sign "$IDENTITY" "$HELPER"
codesign --force --sign "$IDENTITY" "$APP"

# Installed to the internal disk; a running copy is replaced only after it quit.
INSTALLED="$HOME/Applications/winfer-dev.app"
if pgrep -qf "^$INSTALLED/Contents/MacOS/winfer\$"; then
  echo "dev-app-macos.sh: quit the running winfer dev first ($INSTALLED)." >&2
  exit 1
fi
mkdir -p "$HOME/Applications"
rm -rf "$INSTALLED"
ditto "$APP" "$INSTALLED"
codesign --verify --deep --strict "$INSTALLED"
echo "Installed $INSTALLED (helper: \"$(/usr/libexec/PlistBuddy -c 'Print :CFBundleName' "$INSTALLED/Contents/Helpers/WinferDesktopHelper.app/Contents/Info.plist")\")" >&2
[[ "${1:-}" == "--no-open" ]] && exit 0

args=()
while IFS='=' read -r name value; do
  [[ $name == WINFER_* ]] && args+=(--env "$name=$value")
done < <(env)
open -n "$INSTALLED" ${args[@]+"${args[@]}"}
