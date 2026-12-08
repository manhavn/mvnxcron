#!/usr/bin/env bash
set -euo pipefail

SERVICE_USER_ARG=""
DATA_DIR_ARG=""

usage() {
  cat <<'EOF'
Usage: xcron-install-system.sh [--service-user USER] [--data-dir DIR]

Install and start mvnxcron as a system-wide systemd unit (/etc/systemd/system/mvnxcron.service)
running under a non-root service account.

Options:
  --service-user USER   Non-root Linux user to run the service (or set MVNXCRON_SERVICE_USER).
                        Defaults to $SUDO_USER when run via sudo by a non-root user.
  --data-dir DIR        State directory owned by the service user (or set MVNXCRON_DATA_DIR).
                        Defaults to <SERVICE_HOME>/.local/state/mvnxcron.
  -h, --help            Show this help message and exit.
EOF
}

ORIG_ARGS=("$@")
while [ "$#" -gt 0 ]; do
  case "$1" in
    --service-user)
      [ "$#" -ge 2 ] || { echo "Missing value for --service-user" >&2; exit 2; }
      SERVICE_USER_ARG="$2"
      shift 2
      ;;
    --data-dir)
      [ "$#" -ge 2 ] || { echo "Missing value for --data-dir" >&2; exit 2; }
      DATA_DIR_ARG="$2"
      shift 2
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

if [ "$(id -u)" -ne 0 ]; then
  exec sudo --preserve-env=MVNXCRON_SERVICE_USER,MVNXCRON_DATA_DIR,MVNXCRON_LOCAL_DB,MVNXCRON_REMOTE_PROVIDER,MVNXCRON_REMOTE_URL,MVNXCRON_BIND,MVNXCRON_PORT,MVNXCRON_REMOTE_CHECK_SECS,MVNXCRON_INITIAL_SYNC_DELAY_SECS,MVNXCRON_MAX_PARALLEL,MVNXCRON_BIN,MVNXCRON_SSH_TARGET "$0" "${ORIG_ARGS[@]}"
fi

SERVICE_USER="${SERVICE_USER_ARG:-${MVNXCRON_SERVICE_USER:-}}"
if [ -z "$SERVICE_USER" ] && [ -n "${SUDO_USER:-}" ] && [ "${SUDO_USER}" != "root" ]; then
  SERVICE_USER="$SUDO_USER"
fi

if [ -z "$SERVICE_USER" ] || [ "$SERVICE_USER" = "root" ] || ! id "$SERVICE_USER" >/dev/null 2>&1; then
  echo "Error: mvnxcron service install --system requires an existing non-root --service-user." >&2
  echo "Pass --service-user <user> (e.g. --service-user ubuntu), or create a dedicated account first:" >&2
  echo "  sudo useradd -r -m -s /usr/sbin/nologin mvnxcron" >&2
  exit 1
fi

SERVICE_HOME="$(getent passwd "$SERVICE_USER" | cut -d: -f6)"
if [ -z "$SERVICE_HOME" ]; then
  echo "Error: could not resolve home directory for user '$SERVICE_USER'." >&2
  exit 1
fi
SERVICE_GROUP="$(id -gn "$SERVICE_USER")"

DATA_DIR="${DATA_DIR_ARG:-${MVNXCRON_DATA_DIR:-$SERVICE_HOME/.local/state/mvnxcron}}"
LOCAL_DB="${MVNXCRON_LOCAL_DB:-$DATA_DIR/cache.sqlite3}"
REMOTE_PROVIDER="${MVNXCRON_REMOTE_PROVIDER:-sqlite}"
REMOTE_URL="${MVNXCRON_REMOTE_URL:-sqlite://$DATA_DIR/mvnxcron-remote.sqlite3}"
BIND="${MVNXCRON_BIND:-127.0.0.1}"
PORT="${MVNXCRON_PORT:-57321}"
REMOTE_CHECK_SECS="${MVNXCRON_REMOTE_CHECK_SECS:-300}"
INITIAL_SYNC_DELAY_SECS="${MVNXCRON_INITIAL_SYNC_DELAY_SECS:-30}"
MAX_PARALLEL="${MVNXCRON_MAX_PARALLEL:-4}"
SSH_TARGET="${MVNXCRON_SSH_TARGET:-$SERVICE_USER@$(hostname -f 2>/dev/null || hostname)}"

resolve_bin() {
  if [ -n "${MVNXCRON_BIN:-}" ] && [ -x "${MVNXCRON_BIN}" ]; then
    printf '%s\n' "$MVNXCRON_BIN"
    return
  fi
  if [ -x "$SERVICE_HOME/.local/share/mise/shims/mvnxcron" ]; then
    printf '%s\n' "$SERVICE_HOME/.local/share/mise/shims/mvnxcron"
    return
  fi
  if command -v mvnxcron >/dev/null 2>&1; then
    command -v mvnxcron
    return
  fi
  for candidate in /usr/local/bin/mvnxcron /usr/bin/mvnxcron; do
    if [ -x "$candidate" ]; then
      printf '%s\n' "$candidate"
      return
    fi
  done
  return 1
}

MVNXCRON_BIN_PATH="$(resolve_bin || true)"
if [ -z "$MVNXCRON_BIN_PATH" ]; then
  echo "Error: could not locate mvnxcron executable. Set MVNXCRON_BIN=/path/to/mvnxcron or install mvnxcron." >&2
  exit 1
fi

run_mvnxcron_root() {
  if [ -d "$SERVICE_HOME/.local/share/mise" ]; then
    MISE_DATA_DIR="$SERVICE_HOME/.local/share/mise" \
    MISE_CONFIG_DIR="$SERVICE_HOME/.config/mise" \
      "$MVNXCRON_BIN_PATH" "$@"
  else
    "$MVNXCRON_BIN_PATH" "$@"
  fi
}

run_mvnxcron_user() {
  sudo -H -u "$SERVICE_USER" "$MVNXCRON_BIN_PATH" "$@"
}

mkdir -p "$DATA_DIR"
chown "$SERVICE_USER:$SERVICE_GROUP" "$DATA_DIR"
chmod 700 "$DATA_DIR"
echo "Done [1]"

run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider "$REMOTE_PROVIDER" --url "$REMOTE_URL"
echo "Done [2]"

run_mvnxcron_root \
  --data-dir "$DATA_DIR" \
  --local-db "$LOCAL_DB" \
  --log-level info --log-format compact \
  service install --system --service-user "$SERVICE_USER" \
  --bind "$BIND" --port "$PORT" \
  --remote-check-secs "$REMOTE_CHECK_SECS" \
  --initial-sync-delay-secs "$INITIAL_SYNC_DELAY_SECS" \
  --max-parallel "$MAX_PARALLEL"
echo "Done [3]"

run_mvnxcron_root service restart --system
echo "Done [4]"

sleep 3
run_mvnxcron_root service status --system
run_mvnxcron_user --data-dir "$DATA_DIR" admin token
echo "Done [5]"

echo "ssh -N -o ExitOnForwardFailure=yes -L ${PORT}:127.0.0.1:${PORT} ${SSH_TARGET}"
echo "ssh ${SSH_TARGET} \"mvnxcron --data-dir \\\"${DATA_DIR}\\\" admin token\"; ssh -N -o ExitOnForwardFailure=yes -L ${PORT}:127.0.0.1:${PORT} ${SSH_TARGET}"
