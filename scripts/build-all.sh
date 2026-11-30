#!/bin/sh
# Portable release asset builder. Build all supported target triples or just one.
# An appropriate C toolchain and SDK must exist for each target.
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)
BIN=mvnxcron
DIST="$(pwd)/dist"
HOST=$(rustc -vV | sed -n 's/^host: //p')
TARGETS='x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm x86_64-apple-darwin aarch64-apple-darwin'
SKIP=0
TEST=1
while [ "$#" -gt 0 ]; do
  case "$1" in
    --target) [ "$#" -ge 2 ] || { echo 'Missing --target value' >&2; exit 2; }; TARGETS="$2"; shift 2 ;;
    --all) shift ;;
    --skip-unavailable) SKIP=1; shift ;;
    --no-tests) TEST=0; shift ;;
    --help|-h) echo 'Usage: sh scripts/build-all.sh [--all | --target TARGET] [--skip-unavailable] [--no-tests]'; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done
command -v cargo >/dev/null 2>&1 || { echo 'cargo is required; install rustup first.' >&2; exit 1; }
mkdir -p "$DIST"
if [ "$TEST" -eq 1 ]; then
  cargo test --all-targets
fi
SUCCESS=0
FAIL=0
for TARGET in $TARGETS; do
  echo "=== Building $TARGET ==="
  rustup target add "$TARGET" || { echo "Rust target unavailable: $TARGET" >&2; FAIL=$((FAIL+1)); [ "$SKIP" -eq 1 ] && continue || exit 1; }
  if [ "$TARGET" = "$HOST" ]; then
    BUILD_COMMAND=cargo
    BUILD_ARG=build
  elif command -v cargo-zigbuild >/dev/null 2>&1; then
    # For Apple targets, the host must still provide a valid licensed Apple SDK.
    BUILD_COMMAND=cargo
    BUILD_ARG=zigbuild
  elif command -v cross >/dev/null 2>&1; then
    BUILD_COMMAND=cross
    BUILD_ARG=build
  else
    BUILD_COMMAND=cargo
    BUILD_ARG=build
  fi
  if ! "$BUILD_COMMAND" "$BUILD_ARG" --release --target "$TARGET"; then
    echo "FAILED: $TARGET (check linker, SDK, Rust target, and native dependencies)" >&2
    FAIL=$((FAIL+1))
    [ "$SKIP" -eq 1 ] && continue || exit 1
  fi
  STAGING=$(mktemp -d)
  case "$TARGET" in
    *windows*) cp "target/$TARGET/release/$BIN.exe" "$STAGING/$BIN.exe"; EXT=zip ;;
    *) cp "target/$TARGET/release/$BIN" "$STAGING/$BIN"; chmod 755 "$STAGING/$BIN"; EXT=tar.gz ;;
  esac
  cp README.md LICENSE "$STAGING/"
  FILE="$DIST/$BIN-v$VERSION-$TARGET.$EXT"
  case "$EXT" in
    zip) (cd "$STAGING" && zip -q -r "$FILE" .) ;;
    tar.gz) tar -czf "$FILE" -C "$STAGING" . ;;
  esac
  rm -rf "$STAGING"
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$DIST" && sha256sum "$(basename "$FILE")" > "$(basename "$FILE").sha256")
  elif command -v shasum >/dev/null 2>&1; then
    (cd "$DIST" && shasum -a 256 "$(basename "$FILE")" > "$(basename "$FILE").sha256")
  fi
  echo "PACKAGED: $FILE"
  SUCCESS=$((SUCCESS+1))
done
echo "Complete: $SUCCESS archive(s), $FAIL failure(s). Upload archives from dist/ to a GitHub Release tagged v$VERSION."
[ "$FAIL" -eq 0 ] || [ "$SKIP" -eq 1 ]
