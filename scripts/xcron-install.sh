#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.local/share/mise/shims:$PATH"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

DATA_DIR="${MVNXCRON_DATA_DIR:-$HOME/.local/state/mvnxcron}"
LOCAL_DB="${MVNXCRON_LOCAL_DB:-$DATA_DIR/cache.sqlite3}"
REMOTE_PROVIDER="${MVNXCRON_REMOTE_PROVIDER:-sqlite}"
REMOTE_URL="${MVNXCRON_REMOTE_URL:-sqlite://$DATA_DIR/mvnxcron-remote.sqlite3}"
BIND="${MVNXCRON_BIND:-127.0.0.1}"
PORT="${MVNXCRON_PORT:-57321}"
REMOTE_CHECK_SECS="${MVNXCRON_REMOTE_CHECK_SECS:-300}"
INITIAL_SYNC_DELAY_SECS="${MVNXCRON_INITIAL_SYNC_DELAY_SECS:-30}"
MAX_PARALLEL="${MVNXCRON_MAX_PARALLEL:-4}"
USER_NAME="$(id -un)"
SSH_TARGET="${MVNXCRON_SSH_TARGET:-$USER_NAME@$(hostname -f 2>/dev/null || hostname)}"

mkdir -p "$DATA_DIR"
echo "Done [1]"

mvnxcron --data-dir "$DATA_DIR" remote set --provider "$REMOTE_PROVIDER" --url "$REMOTE_URL"
echo "Done [2]"

# Foreground run (only for manual debugging; blocks until Ctrl+C):
#mvnxcron \
#  --data-dir "$DATA_DIR" \
#  --local-db "$LOCAL_DB" \
#  --log-level info --log-format compact \
#  --log-file "$DATA_DIR/daemon.log" \
#  run \
#  --bind "$BIND" --port "$PORT" \
#  --remote-check-secs "$REMOTE_CHECK_SECS" \
#  --initial-sync-delay-secs "$INITIAL_SYNC_DELAY_SECS" \
#  --max-parallel "$MAX_PARALLEL"

mvnxcron \
  --data-dir "$DATA_DIR" \
  --local-db "$LOCAL_DB" \
  --log-level info --log-format compact \
  service install \
  --bind "$BIND" --port "$PORT" \
  --remote-check-secs "$REMOTE_CHECK_SECS" \
  --initial-sync-delay-secs "$INITIAL_SYNC_DELAY_SECS" \
  --max-parallel "$MAX_PARALLEL"
echo "Done [3]"

# Keep systemd user service running after SSH logout and start on boot
if ! loginctl enable-linger "$USER_NAME" 2>/dev/null; then
  echo "Warning: could not enable lingering automatically; run: sudo loginctl enable-linger $USER_NAME" >&2
fi
loginctl show-user "$USER_NAME" -p Linger || true
echo "Done [4]"

mvnxcron service restart
echo "Done [5]"

sleep 3
mvnxcron service status
mvnxcron --data-dir "$DATA_DIR" admin token
echo "Done [6]"

echo "ssh -N -o ExitOnForwardFailure=yes -L ${PORT}:127.0.0.1:${PORT} ${SSH_TARGET}"
echo "ssh ${SSH_TARGET} \"mvnxcron --data-dir \\\"${DATA_DIR}\\\" admin token\"; ssh -N -o ExitOnForwardFailure=yes -L ${PORT}:127.0.0.1:${PORT} ${SSH_TARGET}"
