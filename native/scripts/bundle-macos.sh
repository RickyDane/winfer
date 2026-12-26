#!/usr/bin/env bash
# Builds winfer.app (the native GPUI build), the updater bundle (.app.tar.gz) and a .dmg, all in
# target/bundle.
# Usage: native/scripts/bundle-macos.sh [aarch64-apple-darwin|x86_64-apple-darwin]
#   WINFER_SIGN_IDENTITY  a "Developer ID Application: …" identity in the keychain: signs with the
#                         hardened runtime (default: ad-hoc, "-")
#   WINFER_NOTARIZE=1     notarizes and staples the app, with either an App Store Connect API key
#                         (APPLE_API_KEY, APPLE_API_ISSUER, APPLE_API_KEY_PATH) or an Apple ID
#                         (APPLE_ID, APPLE_PASSWORD, APPLE_TEAM_ID)
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET="${1:-$(rustc -vV | sed -n 's/host: //p')}"
VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)"
IDENTITY="${WINFER_SIGN_IDENTITY:--}"
ARCH="${TARGET%%-*}"
OUT="target/bundle"
APP="$OUT/winfer.app"
NAME="winfer-native_${VERSION}_macos-$ARCH"
# sherpa-onnx's libraries, checked by SHA-256 (the local voice).
. scripts/sherpa-onnx.sh "$TARGET"
# The browser panel's Chromium, likewise.
. scripts/cef.sh "$TARGET"
# One invocation: separate ones resolve features differently, so shared crates were built again
# for each helper, one after the other.
cargo build --release --target "$TARGET" \
  -p winfer-app -p winfer-cef -p winfer-desktop-helper \
  --bin winfer-native --bin winfer-browser-helper --bin winfer-desktop-helper \
  --features winfer-app/native-browser
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "target/$TARGET/release/winfer-native" "$APP/Contents/MacOS/winfer"
bundle_browser "$APP" "target/$TARGET/release"
cp ../src-tauri/icons/icon.icns "$APP/Contents/Resources/icon.icns"
cp ThirdPartyNotices.txt "$APP/Contents/Resources/ThirdPartyNotices.txt"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>winfer</string>
  <key>CFBundleDisplayName</key><string>winfer</string>
  <key>CFBundleIdentifier</key><string>dev.winfer.native</string>
  <key>CFBundleExecutable</key><string>winfer</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>winfer uses the microphone for voice input and live voice.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>winfer turns what you say into text, on this Mac, when you dictate a message, listen for the wake phrase or transcribe in the background.</string>
  <key>NSBluetoothAlwaysUsageDescription</key><string>Websites you sign in to in winfer's browser use Bluetooth to reach the passkey on your phone.</string>
</dict></plist>
PLIST

# The desktop helper (docs/plans/jarvis-desktop.md 4.2): its own bundle id and signature, so the
# permissions it holds (Accessibility, Screen Recording, Calendars, Automation) are its own and
# shells and agents started by winfer don't inherit them. The app starts it as its own
# responsible process; it takes requests only from this app's signature.
HELPER="$APP/Contents/Helpers/WinferDesktopHelper.app"
mkdir -p "$HELPER/Contents/MacOS"
cp "target/$TARGET/release/winfer-desktop-helper" "$HELPER/Contents/MacOS/winfer-desktop-helper"
write_helper_plist() { # <bundle id> <version>
  cat > "$HELPER/Contents/Info.plist" <<HPLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>winfer Desktop Helper</string>
  <key>CFBundleDisplayName</key><string>winfer Desktop Helper</string>
  <key>CFBundleIdentifier</key><string>$1</string>
  <key>CFBundleExecutable</key><string>winfer-desktop-helper</string>
  <key>CFBundleShortVersionString</key><string>$2</string>
  <key>CFBundleVersion</key><string>$2</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSUIElement</key><true/>
  <!-- Accessibility and Screen Recording have no usage text of their own: winfer's
       Settings → Jarvis explains them and opens the right System Settings pane. -->
  <key>NSAppleEventsUsageDescription</key><string>Jarvis controls other apps with AppleScript when you ask it to, and never touches the apps on its never-touch list.</string>
  <key>NSCalendarsUsageDescription</key><string>winfer reads your calendar to tell you about upcoming events when you ask or before they start, and to plan your day.</string>
  <key>NSCalendarsFullAccessUsageDescription</key><string>winfer reads your calendar to tell you about upcoming events when you ask or before they start, and to plan your day.</string>
</dict></plist>
HPLIST
}
write_helper_plist dev.winfer.native.desktop-helper "$VERSION"
HELPER_ENTITLEMENTS="$OUT/helper-entitlements.plist"
cat > "$HELPER_ENTITLEMENTS" <<ENT
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <!-- Apple Events under the hardened runtime. -->
  <key>com.apple.security.automation.apple-events</key><true/>
  <!-- EventKit under the hardened runtime. -->
  <key>com.apple.security.personal-information.calendars</key><true/>
</dict></plist>
ENT

# What's inside first, then the app around it (its seal covers the signed helpers).
if [ "$IDENTITY" = "-" ]; then
  # Ad-hoc (an unsigned arm64 binary won't run). Permissions given to ad-hoc builds are tied to
  # this exact build.
  sign_browser "$APP" -
  codesign --force --sign - "$HELPER"
  codesign --force --sign - "$APP"
else
  # Developer ID: the hardened runtime and a secure timestamp, which notarization requires; the
  # entitlements keep the microphone (the app) and the calendar (the helper, which alone reads it)
  # working under the hardened runtime.
  sign_browser "$APP" "$IDENTITY" --options runtime --timestamp
  codesign --force --options runtime --timestamp --entitlements "$HELPER_ENTITLEMENTS" --sign "$IDENTITY" "$HELPER"
  codesign --force --options runtime --timestamp --entitlements scripts/Entitlements.plist --sign "$IDENTITY" "$APP"
fi
rm -f "$HELPER_ENTITLEMENTS"

if [ "${WINFER_NOTARIZE:-}" = 1 ]; then
  if [ -n "${APPLE_API_KEY:-}" ]; then
    auth=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER")
  else
    auth=(--apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID")
  fi
  zip="$OUT/$NAME-notarize.zip"
  ditto -c -k --keepParent "$APP" "$zip"
  result=$(xcrun notarytool submit "$zip" "${auth[@]}" --wait --output-format json) || true
  rm -f "$zip"
  echo "$result"
  if ! grep -Eq '"status" *: *"Accepted"' <<<"$result"; then
    id=$(sed -n 's/.*"id" *: *"\([^"]*\)".*/\1/p' <<<"$result")
    [ -n "$id" ] && xcrun notarytool log "$id" "${auth[@]}" || true
    echo "Notarization failed" >&2
    exit 1
  fi
  # The stapler talks to Apple's ticket servers: retry a dropped connection.
  for attempt in 1 2 3 4 5; do
    xcrun stapler staple "$APP" && break
    [ "$attempt" = 5 ] && exit 1
    sleep $((attempt * 15))
  done
fi

# The updater bundle: winfer.app in a .tar.gz (no AppleDouble files), which installed apps unpack in
# place of themselves (updates.rs).
COPYFILE_DISABLE=1 tar -czf "$OUT/$NAME.app.tar.gz" -C "$OUT" winfer.app

# The .dmg: the app beside a link to /Applications to drag it onto.
DMG="$OUT/$NAME.dmg"
STAGE="$OUT/dmg-$ARCH"
rm -rf "$STAGE" "$DMG" && mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
# On CI it sometimes fails with "Resource busy", which passes on its own.
for try in 1 2 3 4 5; do
  hdiutil create -volname winfer -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null && break
  [ "$try" -lt 5 ] || exit 1
  sleep 10
done
rm -rf "$STAGE"
echo "$APP"
echo "$OUT/$NAME.app.tar.gz"
echo "$DMG"
