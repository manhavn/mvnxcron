#!/bin/sh
# Portable release asset builder. Build all supported target triples or just one.
# An appropriate C toolchain and SDK must exist for each target.
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)
BIN=mvnxcron
DIST="$(pwd)/dist"
HOST=$(rustc -vV | sed -n 's/^host: //p')
TARGETS='x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-msvc aarch64-pc-windows-msvc x86_64-apple-darwin aarch64-apple-darwin'
SKIP=0
TEST=1
while [ "$#" -gt 0 ]; do
  case "$1" in
    --target) [ "$#" -ge 2 ] || { echo 'Missing --target value' >&2; exit 2; }; TARGETS="$2"; shift 2 ;;
    --all) shift ;;
    --skip-unavailable) SKIP=1; shift ;;
    --no-tests) TEST=0; shift ;;
    --help|-h) echo 'Usage: sh scripts/build.sh [--all | --target TARGET] [--skip-unavailable] [--no-tests]'; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done
command -v cargo >/dev/null 2>&1 || { echo 'cargo is required; install rustup first.' >&2; exit 1; }
mkdir -p "$DIST"
if [ "$TEST" -eq 1 ]; then
  cargo test --all-targets
fi
find_zigbuild() {
  if command -v mise >/dev/null 2>&1; then
    _mise_dir=$(mise where cargo:cargo-zigbuild 2>/dev/null || true)
    if [ -n "$_mise_dir" ] && [ -x "$_mise_dir/bin/cargo-zigbuild" ]; then
      printf '%s\n' "$_mise_dir/bin/cargo-zigbuild"
      return
    fi
  fi
  command -v cargo-zigbuild 2>/dev/null || true
}
ZIGBUILD_BIN=$(find_zigbuild)

prepare_xwin_clang() {
  _xwin_cache="${XWIN_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/cargo-xwin}"
  _mise_shims="${MISE_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/mise}/shims"
  if [ -x "$_mise_shims/clang-cl" ]; then
    mkdir -p "$_xwin_cache"
    ln -sfn "$_mise_shims/clang-cl" "$_xwin_cache/clang-cl"
  elif [ -L "$_xwin_cache/clang-cl" ] && [ ! -e "$_xwin_cache/clang-cl" ]; then
    rm -f "$_xwin_cache/clang-cl"
  fi
}

build_target() {
  _target="$1"
  if [ "$_target" = "$HOST" ]; then
    cargo build --release --target "$_target"
    return
  fi
  case "$_target" in
    aarch64-pc-windows-msvc)
      if command -v cargo-xwin >/dev/null 2>&1; then
        prepare_xwin_clang
        _xwin_dir="${XWIN_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/cargo-xwin}/xwin"
        if [ -d "$_xwin_dir/sdk/include/um" ]; then
          CPPFLAGS_aarch64_pc_windows_msvc="${CPPFLAGS_aarch64_pc_windows_msvc:+$CPPFLAGS_aarch64_pc_windows_msvc }-idirafter $_xwin_dir/sdk/include/um -idirafter $_xwin_dir/sdk/include/shared -idirafter $_xwin_dir/sdk/include/ucrt -idirafter $_xwin_dir/crt/include" \
            cargo xwin build --cross-compiler clang --release --target "$_target"
        else
          cargo xwin build --cross-compiler clang --release --target "$_target"
        fi
        return
      fi
      ;;
    *-windows-msvc*)
      if command -v cargo-xwin >/dev/null 2>&1; then
        prepare_xwin_clang
        cargo xwin build --release --target "$_target"
        return
      fi
      ;;
  esac
  if [ -n "$ZIGBUILD_BIN" ]; then
    case "$_target" in
      *-apple-darwin*)
        # For Apple targets, the host must still provide a valid licensed Apple SDK.
        if [ -z "${SDKROOT:-}" ]; then
          _sdkroot=''
          for _candidate in "$HOME/.sdk"/MacOSX*.sdk; do
            [ -d "$_candidate" ] && _sdkroot="$_candidate"
          done
          if [ -n "$_sdkroot" ]; then
            SDKROOT="$_sdkroot" "$ZIGBUILD_BIN" zigbuild --release --target "$_target"
            return
          fi
        fi
        ;;
    esac
    "$ZIGBUILD_BIN" zigbuild --release --target "$_target"
  elif command -v cross >/dev/null 2>&1; then
    cross build --release --target "$_target"
  else
    cargo build --release --target "$_target"
  fi
}

SUCCESS=0
FAIL=0
for TARGET in $TARGETS; do
  echo "=== Building $TARGET ==="
  rustup target add "$TARGET" || { echo "Rust target unavailable: $TARGET" >&2; FAIL=$((FAIL+1)); [ "$SKIP" -eq 1 ] && continue || exit 1; }
  if ! build_target "$TARGET"; then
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
    zip)
      if command -v zip >/dev/null 2>&1; then
        (cd "$STAGING" && zip -q -r "$FILE" .)
      else
        (cd "$STAGING" && 7z a -tzip "$FILE" "$BIN.exe" README.md LICENSE)
      fi
      ;;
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
