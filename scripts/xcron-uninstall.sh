#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.local/share/mise/shims:$PATH"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

DATA_DIR="${MVNXCRON_DATA_DIR:-$HOME/.local/state/mvnxcron}"
USER_NAME="$(id -un)"

PURGE=false
DISABLE_LINGER=false
for arg in "$@"; do
  case "$arg" in
    --purge) PURGE=true ;;
    --disable-linger) DISABLE_LINGER=true ;;
    -h|--help)
      echo "Usage: $0 [--purge] [--disable-linger]"
      echo "  (default)         Stop and remove mvnxcron.service while keeping jobs/history in $DATA_DIR"
      echo "  --purge           Also delete $DATA_DIR (jobs, history, and credentials)"
      echo "  --disable-linger  Also disable systemd lingering for $USER_NAME"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

ARGS=(--data-dir "$DATA_DIR" uninstall --yes)
if [ "$PURGE" = true ]; then
  ARGS+=(--purge)
fi

mvnxcron "${ARGS[@]}"
echo "Done [1] Removed mvnxcron.service"

if [ "$DISABLE_LINGER" = true ]; then
  loginctl disable-linger "$USER_NAME" || true
  loginctl show-user "$USER_NAME" -p Linger || true
  echo "Done [2] Disabled lingering"
fi

if systemctl --user is-active --quiet mvnxcron.service; then
  echo "Warning: mvnxcron.service is still active" >&2
  exit 1
fi
echo "Done: mvnxcron uninstalled (purge=$PURGE)"
