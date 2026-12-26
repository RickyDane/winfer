#!/usr/bin/env bash
# The static sherpa-onnx/ONNX Runtime libraries for a release build, checked by SHA-256 before
# they're linked (sherpa-onnx-sys would download them unchecked). Sourced by the bundle scripts:
# exports SHERPA_ONNX_LIB_DIR, a fresh extraction of the checked archive.
# Usage: . scripts/sherpa-onnx.sh <aarch64|x86_64>-<apple-darwin|unknown-linux-gnu|pc-windows-msvc>   (from native/)
#   SHERPA_ONNX_ARCHIVE_DIR  where the archive already is (checked all the same)
# The hashes are the release's checksum.txt: update them with the crate's version.
sherpa_version="$(sed -n 's/^sherpa-onnx = { version = "=\([^"]*\)".*/\1/p' crates/winfer-app/Cargo.toml)"
case "$sherpa_version-$1" in
  2.0.3-aarch64-apple-darwin) sherpa_kind=osx-arm64-static sherpa_sha=c86468ad8f79b679550f0865cc1a67747f58b8cc8780623ed7d8367fd4b541a3 ;;
  2.0.3-x86_64-apple-darwin) sherpa_kind=osx-x64-static sherpa_sha=aa2669f175bc3b496788308e211e1bbb792ca7ba654f79db69bf20bef1d597a0 ;;
  2.0.3-aarch64-unknown-linux-gnu) sherpa_kind=linux-aarch64-static sherpa_sha=11f9860fd4dc18af397a493ee9bcb88d18c6ba1b235fb3041ec1a3ef6522364b ;;
  2.0.3-x86_64-unknown-linux-gnu) sherpa_kind=linux-x64-static sherpa_sha=f927e695d29b8c7ea3fda97eed215204b210fd57f9faf990a93377bac098ad57 ;;
  2.0.3-aarch64-pc-windows-msvc) sherpa_kind=win-arm64-static-MT-Release sherpa_sha=5496543fcb89da9cfadb7115669d55677adc35e5e823e0858de2af826e74768c ;;
  2.0.3-x86_64-pc-windows-msvc) sherpa_kind=win-x64-static-MT-Release sherpa_sha=2dfaeacf899e8d21584caab54a55933b481b5dccbb3615e92daecc6f0618e781 ;;
  *) echo "no pinned sherpa-onnx hash for version '$sherpa_version' on $1 (scripts/sherpa-onnx.sh)" >&2; exit 1 ;;
esac
sherpa_stem="sherpa-onnx-v$sherpa_version-$sherpa_kind-lib"
sherpa_dir="${SHERPA_ONNX_ARCHIVE_DIR:-$PWD/target/sherpa-archive}"
sherpa_archive="$sherpa_dir/$sherpa_stem.tar.bz2"
if [ ! -f "$sherpa_archive" ]; then
  mkdir -p "$sherpa_dir"
  curl -fsSL -o "$sherpa_archive.part" "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$sherpa_version/$sherpa_stem.tar.bz2"
  mv "$sherpa_archive.part" "$sherpa_archive"
fi
# Read from stdin: Git Bash's tools print and check Windows paths differently.
if command -v sha256sum >/dev/null; then sherpa_got="$(sha256sum < "$sherpa_archive")"; else sherpa_got="$(shasum -a 256 < "$sherpa_archive")"; fi
if [ "${sherpa_got%% *}" != "$sherpa_sha" ]; then
  echo "SHA-256 mismatch: $sherpa_archive is not the pinned sherpa-onnx archive" >&2
  exit 1
fi
rm -rf "$PWD/target/sherpa-verified/$sherpa_stem"
mkdir -p "$PWD/target/sherpa-verified"
# On Windows its own tar: Git Bash's took 3 minutes for these 1.1 GB, this one 20 seconds.
if command -v cygpath >/dev/null; then
  "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -xf - -C "$(cygpath -m "$PWD/target/sherpa-verified")" < "$sherpa_archive"
else
  tar -xjf - -C "$PWD/target/sherpa-verified" < "$sherpa_archive"
fi
export SHERPA_ONNX_LIB_DIR="$PWD/target/sherpa-verified/$sherpa_stem/lib"
[ -d "$SHERPA_ONNX_LIB_DIR" ] || { echo "no lib folder in $sherpa_archive" >&2; exit 1; }
# Git Bash: the build script needs a Windows path.
if command -v cygpath >/dev/null; then SHERPA_ONNX_LIB_DIR="$(cygpath -m "$SHERPA_ONNX_LIB_DIR")"; fi
