#!/usr/bin/env bash
# The browser panel's Chromium (CEF) for an app bundle. Sourced by bundle-macos.sh and
# dev-app-macos.sh, from native/:
#   . scripts/cef.sh <aarch64-apple-darwin|x86_64-apple-darwin>
#     exports CEF_PATH, where the build of `winfer-cef` finds the archive, checked by SHA-256
#     before anything in it is compiled or linked (cef-dll-sys would check it against a hash
#     from the same server).
#   bundle_browser <app> <folder with winfer-browser-helper>
#   sign_browser <app> <identity> [codesign options]   before the app around it is signed
# CEF_PATH set already says where the archive is kept (CI caches it). Building the part of CEF
# that is source needs cmake and ninja.
# The hashes are of the "minimal" archives on https://cef-builds.spotifycdn.com: update them
# with the crate's version.
cef_version="$(sed -n 's/^cef = { version = "=\([^"]*\)".*/\1/p' crates/winfer-cef/Cargo.toml)"
case "$cef_version-$1" in
  158.1.0-aarch64-apple-darwin) cef_arch=arm64 cef_folder=cef_macos_aarch64 cef_sha=45a375d112040bd5b1aa38df1dedb6152b5bc44fd5cf5ee5fca85a3050aa7647 ;;
  158.1.0-x86_64-apple-darwin) cef_arch=x64 cef_folder=cef_macos_x86_64 cef_sha=6f1e4bd48023e639dbdca3fa16beaffcefe2903fdace7cb45a1e5a0a7295acd8 ;;
  *) echo "no pinned CEF hash for version '$cef_version' on $1 (scripts/cef.sh)" >&2; exit 1 ;;
esac
cef_build=158.0.7
cef_name="cef_binary_$cef_build+g8900448+chromium-158.0.8127.108_macos${cef_arch}_minimal.tar.bz2"
for tool in cmake ninja; do
  command -v "$tool" >/dev/null || { echo "the browser needs $tool to build: brew install cmake ninja" >&2; exit 1; }
done
export CEF_PATH="${CEF_PATH:-$PWD/target/cef}"
cef_dir="$CEF_PATH/$cef_build"
if [ ! -f "$cef_dir/$cef_name" ]; then
  mkdir -p "$cef_dir"
  curl -fsSL -o "$cef_dir/$cef_name.part" "https://cef-builds.spotifycdn.com/${cef_name//+/%2B}"
  mv "$cef_dir/$cef_name.part" "$cef_dir/$cef_name"
  # Extracted again, from this one.
  rm -rf "${cef_dir:?}/$cef_folder"
fi
if ! echo "$cef_sha  $cef_dir/$cef_name" | shasum -a 256 -c - >/dev/null; then
  echo "SHA-256 mismatch: $cef_dir/$cef_name is not the pinned CEF archive" >&2
  exit 1
fi

bundle_browser() { # <app> <folder with winfer-browser-helper>
  mkdir -p "$1/Contents/Frameworks" "$1/Contents/MacOS"
  # With its links: codesign wants a framework's layout as it came.
  ditto "$cef_dir/$cef_folder/Chromium Embedded Framework.framework" "$1/Contents/Frameworks/Chromium Embedded Framework.framework"
  cp "$2/winfer-browser-helper" "$1/Contents/MacOS/winfer-browser-helper"
  mkdir -p "$1/Contents/Resources"
  cp "$cef_dir/$cef_folder/CREDITS.html" "$1/Contents/Resources/ChromiumCredits.html"
}

sign_browser() { # <app> <identity> [codesign options]
  local app="$1" identity="$2" framework="$1/Contents/Frameworks/Chromium Embedded Framework.framework" library entitlements
  shift 2
  for library in "$framework/Libraries/"*.dylib; do
    codesign --force --sign "$identity" "$@" "$library"
  done
  codesign --force --sign "$identity" "$@" "$framework"
  entitlements="$(mktemp -t winfer-browser-entitlements)"
  cat > "$entitlements" <<ENT
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <!-- JavaScript's compiler, under the hardened runtime. Only this process runs pages. -->
  <key>com.apple.security.cs.allow-jit</key><true/>
</dict></plist>
ENT
  codesign --force --sign "$identity" "$@" --identifier dev.winfer.native.browser-helper --entitlements "$entitlements" "$app/Contents/MacOS/winfer-browser-helper"
  rm -f "$entitlements"
}
