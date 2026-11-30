#!/usr/bin/env bash
# The static sherpa-onnx/ONNX Runtime libraries for a release build, checked by SHA-256 before
# they're linked (sherpa-onnx-sys would download them unchecked). Sourced by bundle-macos.sh:
# exports SHERPA_ONNX_LIB_DIR, a fresh extraction of the checked archive.
# Usage: . scripts/sherpa-onnx.sh <aarch64-apple-darwin|x86_64-apple-darwin>   (from native/)
#   SHERPA_ONNX_ARCHIVE_DIR  where the archive already is (checked all the same)
# The hashes are the release's checksum.txt: update them with the crate's version.
sherpa_version="$(sed -n 's/^sherpa-onnx = { version = "=\([^"]*\)".*/\1/p' crates/winfer-app/Cargo.toml)"
case "$sherpa_version-$1" in
  2.0.3-aarch64-apple-darwin) sherpa_arch=arm64 sherpa_sha=c86468ad8f79b679550f0865cc1a67747f58b8cc8780623ed7d8367fd4b541a3 ;;
  2.0.3-x86_64-apple-darwin) sherpa_arch=x64 sherpa_sha=aa2669f175bc3b496788308e211e1bbb792ca7ba654f79db69bf20bef1d597a0 ;;
  *) echo "no pinned sherpa-onnx hash for version '$sherpa_version' on $1 (scripts/sherpa-onnx.sh)" >&2; exit 1 ;;
esac
sherpa_stem="sherpa-onnx-v$sherpa_version-osx-$sherpa_arch-static-lib"
sherpa_dir="${SHERPA_ONNX_ARCHIVE_DIR:-$PWD/target/sherpa-archive}"
sherpa_archive="$sherpa_dir/$sherpa_stem.tar.bz2"
if [ ! -f "$sherpa_archive" ]; then
  mkdir -p "$sherpa_dir"
  curl -fsSL -o "$sherpa_archive.part" "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$sherpa_version/$sherpa_stem.tar.bz2"
  mv "$sherpa_archive.part" "$sherpa_archive"
fi
if ! echo "$sherpa_sha  $sherpa_archive" | shasum -a 256 -c - >/dev/null; then
  echo "SHA-256 mismatch: $sherpa_archive is not the pinned sherpa-onnx archive" >&2
  exit 1
fi
rm -rf "$PWD/target/sherpa-verified/$sherpa_stem"
mkdir -p "$PWD/target/sherpa-verified"
tar -xjf "$sherpa_archive" -C "$PWD/target/sherpa-verified"
export SHERPA_ONNX_LIB_DIR="$PWD/target/sherpa-verified/$sherpa_stem/lib"
[ -d "$SHERPA_ONNX_LIB_DIR" ] || { echo "no lib folder in $sherpa_archive" >&2; exit 1; }
