#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.local/share/mise/shims:$PATH"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

DATA_DIR_ARG=""
USER_NAME="$(id -un)"

PURGE=false
DISABLE_LINGER=false

usage() {
  cat <<EOF
Usage: $0 [--data-dir DIR] [--purge] [--disable-linger]
  (default)         Stop and remove mvnxcron.service while keeping jobs/history in \$DATA_DIR
  --data-dir DIR    State directory (or set MVNXCRON_DATA_DIR; default: \$HOME/.local/state/mvnxcron)
  --purge           Also delete \$DATA_DIR (jobs, history, and credentials)
  --disable-linger  Also disable systemd lingering for $USER_NAME
  -h, --help        Show this help message and exit
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --data-dir)
      [ "$#" -ge 2 ] || { echo "Missing value for --data-dir" >&2; exit 2; }
      DATA_DIR_ARG="$2"
      shift 2
      ;;
    --purge)
      PURGE=true
      shift
      ;;
    --disable-linger)
      DISABLE_LINGER=true
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

DATA_DIR="${DATA_DIR_ARG:-${MVNXCRON_DATA_DIR:-$HOME/.local/state/mvnxcron}}"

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
