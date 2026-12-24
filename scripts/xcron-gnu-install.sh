#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.local/share/mise/shims:$PATH"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

DATA_DIR_ARG=""
REMOTE_FILE_ARG=""

usage() {
  cat <<'EOF'
Usage: xcron-gnu-install.sh [--data-dir DIR] [--remote-file FILE]

Configure remote state, install, and start mvnxcron as a per-user systemd service
(~/.config/systemd/user/mvnxcron.service).

Options:
  --data-dir DIR        Private state directory (or set MVNXCRON_DATA_DIR).
                        Defaults to $HOME/.local/state/mvnxcron.
  --remote-file FILE    Load complete remote JSON config via --from-stdin
                        (or set MVNXCRON_REMOTE_FILE). Overrides MVNXCRON_REMOTE_*.
  -h, --help            Show this help message and exit.

Environment variables (all optional):
  MVNXCRON_DATA_DIR                 State directory (default: $HOME/.local/state/mvnxcron)
  MVNXCRON_LOCAL_DB                 Local SQLite cache/history path (default: <DATA_DIR>/cache.sqlite3)
  MVNXCRON_REMOTE_FILE              Path to remote JSON config file (e.g. examples/remote-mongo.json)
  MVNXCRON_REMOTE_PROVIDER          sqlite | postgres | mysql | libsql | mongo | firebase | none (default: sqlite)
  MVNXCRON_REMOTE_URL               Remote DB URL (defaults to sqlite://<DATA_DIR>/mvnxcron-remote.sqlite3 for sqlite)
  MVNXCRON_REMOTE_TOKEN             Auth token for libsql or firebase
  MVNXCRON_REMOTE_DATABASE          Logical database name (required when provider=mongo)
  MVNXCRON_REMOTE_NAMESPACE         Namespace / Firebase RTDB root path (default: mvnxcron)
  MVNXCRON_NO_REMOTE_SYNC           true|false - disable periodic remote polling (default: false)
  MVNXCRON_BIND                     CMS bind IP (default: 127.0.0.1)
  MVNXCRON_PORT                     CMS TCP port 10000..65535 (default: 57321)
  MVNXCRON_REMOTE_CHECK_SECS        Seconds between remote revision checks (default: 300)
  MVNXCRON_INITIAL_SYNC_DELAY_SECS  Delay before first remote sync (default: 30)
  MVNXCRON_MAX_PARALLEL             Max parallel jobs 1..64 (default: 4)
  MVNXCRON_LOG_LEVEL                off | error | warn | info | debug | trace (default: info)
  MVNXCRON_LOG_FORMAT               compact | full | pretty (default: compact)
  MVNXCRON_LOG_FILE                 Optional log file path (default: empty -> journald/stderr)
  MVNXCRON_NO_LOG                   true|false - disable all tracing logs (default: false)
  MVNXCRON_NO_COLOR                 true|false - disable ANSI colors in logs (default: false)
  MVNXCRON_SSH_TARGET               SSH target printed in tunnel hint (default: <user>@<hostname>)
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --data-dir)
      [ "$#" -ge 2 ] || { echo "Missing value for --data-dir" >&2; exit 2; }
      DATA_DIR_ARG="$2"
      shift 2
      ;;
    --remote-file)
      [ "$#" -ge 2 ] || { echo "Missing value for --remote-file" >&2; exit 2; }
      REMOTE_FILE_ARG="$2"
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

is_true() {
  case "${1:-}" in
    true|TRUE|1|yes|YES) return 0 ;;
    *) return 1 ;;
  esac
}

DATA_DIR="${DATA_DIR_ARG:-${MVNXCRON_DATA_DIR:-$HOME/.local/state/mvnxcron}}"
LOCAL_DB="${MVNXCRON_LOCAL_DB:-$DATA_DIR/cache.sqlite3}"
REMOTE_FILE="${REMOTE_FILE_ARG:-${MVNXCRON_REMOTE_FILE:-}}"
REMOTE_PROVIDER="${MVNXCRON_REMOTE_PROVIDER:-sqlite}"
REMOTE_URL="${MVNXCRON_REMOTE_URL:-}"
REMOTE_TOKEN="${MVNXCRON_REMOTE_TOKEN:-}"
REMOTE_DATABASE="${MVNXCRON_REMOTE_DATABASE:-}"
REMOTE_NAMESPACE="${MVNXCRON_REMOTE_NAMESPACE:-mvnxcron}"
NO_REMOTE_SYNC="${MVNXCRON_NO_REMOTE_SYNC:-false}"

BIND="${MVNXCRON_BIND:-127.0.0.1}"
PORT="${MVNXCRON_PORT:-57321}"
REMOTE_CHECK_SECS="${MVNXCRON_REMOTE_CHECK_SECS:-300}"
INITIAL_SYNC_DELAY_SECS="${MVNXCRON_INITIAL_SYNC_DELAY_SECS:-30}"
MAX_PARALLEL="${MVNXCRON_MAX_PARALLEL:-4}"

LOG_LEVEL="${MVNXCRON_LOG_LEVEL:-info}"
LOG_FORMAT="${MVNXCRON_LOG_FORMAT:-compact}"
LOG_FILE="${MVNXCRON_LOG_FILE:-}"
NO_LOG="${MVNXCRON_NO_LOG:-false}"
NO_COLOR="${MVNXCRON_NO_COLOR:-false}"

USER_NAME="$(id -un)"
SSH_TARGET="${MVNXCRON_SSH_TARGET:-$USER_NAME@$(hostname -f 2>/dev/null || hostname)}"

mkdir -p "$DATA_DIR"
echo "Done [1]"

# ---------------------------------------------------------------------------
# Remote database configuration examples (choose ONE via env vars or uncomment)
# ---------------------------------------------------------------------------
# 1) SQLite (default):
#    mvnxcron --data-dir "$DATA_DIR" remote set --provider sqlite --url "sqlite://$DATA_DIR/mvnxcron-remote.sqlite3"
#
# 2) PostgreSQL:
#    mvnxcron --data-dir "$DATA_DIR" remote set --provider postgres --url "postgres://DB_USER:DB_PASS@db.example.com:5432/mvnxcron?sslmode=require"
#
# 3) MySQL / MariaDB:
#    mvnxcron --data-dir "$DATA_DIR" remote set --provider mysql --url "mysql://DB_USER:DB_PASS@db.example.com:3306/mvnxcron"
#
# 4) libSQL / Turso:
#    mvnxcron --data-dir "$DATA_DIR" remote set --provider libsql --url "libsql://YOUR_DB.turso.io" --token "LIBSQL_AUTH_TOKEN"
#
# 5) MongoDB / MongoDB Atlas (--database is required):
#    mvnxcron --data-dir "$DATA_DIR" remote set --provider mongo --url "mongodb+srv://DB_USER:DB_PASS@cluster.example.mongodb.net/?retryWrites=true&w=majority" --database mvnxcron
#
# 6) Google Cloud Firestore with MongoDB compatibility (--database is required):
#    mvnxcron --data-dir "$DATA_DIR" remote set --provider mongo --url "mongodb://USER:PASS@UID.REGION.firestore.goog:443/mvnxcron?loadBalanced=true&tls=true&authMechanism=SCRAM-SHA-256&retryWrites=false" --database mvnxcron
#
# 7) Firebase Realtime Database (--token and --namespace):
#    mvnxcron --data-dir "$DATA_DIR" remote set --provider firebase --url "https://YOUR_PROJECT-default-rtdb.asia-southeast1.firebasedatabase.app" --token "FIREBASE_TOKEN" --namespace mvnxcron
#
# 8) JSON config file (recommended for keeping secrets out of process arguments):
#    mvnxcron --data-dir "$DATA_DIR" remote set --from-stdin < examples/remote-mongo.json
#    # or pass: ./scripts/xcron-gnu-install.sh --remote-file examples/remote-mongo.json
#
# 9) Offline / local-cache only (skip remote setup and disable background sync):
#    MVNXCRON_REMOTE_PROVIDER=none MVNXCRON_NO_REMOTE_SYNC=true ./scripts/xcron-gnu-install.sh
# ---------------------------------------------------------------------------

if [ -n "$REMOTE_FILE" ]; then
  if [ ! -f "$REMOTE_FILE" ] || [ ! -r "$REMOTE_FILE" ]; then
    echo "Error: remote config file not readable: $REMOTE_FILE" >&2
    exit 1
  fi
  mvnxcron --data-dir "$DATA_DIR" remote set --from-stdin < "$REMOTE_FILE"
else
  case "$REMOTE_PROVIDER" in
    none|skip)
      echo "Skipping remote configuration (provider=$REMOTE_PROVIDER)"
      ;;
    sqlite|postgres|mysql|libsql|mongo|firebase)
      if [ "$REMOTE_PROVIDER" = "sqlite" ] && [ -z "$REMOTE_URL" ]; then
        REMOTE_URL="sqlite://$DATA_DIR/mvnxcron-remote.sqlite3"
      fi
      if [ -z "$REMOTE_URL" ]; then
        echo "Error: MVNXCRON_REMOTE_URL is required for provider '$REMOTE_PROVIDER'." >&2
        exit 1
      fi
      if [ "$REMOTE_PROVIDER" = "mongo" ] && [ -z "$REMOTE_DATABASE" ]; then
        echo "Error: MVNXCRON_REMOTE_DATABASE is required for provider 'mongo' (e.g. MVNXCRON_REMOTE_DATABASE=mvnxcron)." >&2
        exit 1
      fi
      REMOTE_ARGS=(--provider "$REMOTE_PROVIDER" --url "$REMOTE_URL")
      if [ -n "$REMOTE_TOKEN" ]; then
        REMOTE_ARGS+=(--token "$REMOTE_TOKEN")
      fi
      if [ -n "$REMOTE_DATABASE" ]; then
        REMOTE_ARGS+=(--database "$REMOTE_DATABASE")
      fi
      if [ -n "$REMOTE_NAMESPACE" ]; then
        REMOTE_ARGS+=(--namespace "$REMOTE_NAMESPACE")
      fi
      mvnxcron --data-dir "$DATA_DIR" remote set "${REMOTE_ARGS[@]}"
      ;;
    *)
      echo "Error: unsupported MVNXCRON_REMOTE_PROVIDER='$REMOTE_PROVIDER' (expected: sqlite, postgres, mysql, libsql, mongo, firebase, none)." >&2
      exit 1
      ;;
  esac
fi

# Prevent service install from re-parsing MVNXCRON_REMOTE_* override env vars.
unset MVNXCRON_REMOTE_FILE MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE
echo "Done [2]"

LOG_ARGS=()
if is_true "$NO_LOG"; then
  LOG_ARGS+=(--no-log)
else
  LOG_ARGS+=(--log-level "$LOG_LEVEL" --log-format "$LOG_FORMAT")
  if [ -n "$LOG_FILE" ]; then
    LOG_ARGS+=(--log-file "$LOG_FILE")
  fi
  if is_true "$NO_COLOR"; then
    LOG_ARGS+=(--no-color)
  fi
fi

INSTALL_ARGS=(
  --bind "$BIND"
  --port "$PORT"
  --remote-check-secs "$REMOTE_CHECK_SECS"
  --initial-sync-delay-secs "$INITIAL_SYNC_DELAY_SECS"
  --max-parallel "$MAX_PARALLEL"
)
if is_true "$NO_REMOTE_SYNC"; then
  INSTALL_ARGS+=(--no-remote-sync)
fi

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
  ${LOG_ARGS[@]+"${LOG_ARGS[@]}"} \
  service install \
  "${INSTALL_ARGS[@]}"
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

# Operational helpers:
#mvnxcron --data-dir "$DATA_DIR" remote show
#mvnxcron service logs -n 100 --follow
#mvnxcron --data-dir "$DATA_DIR" sync
#mvnxcron --data-dir "$DATA_DIR" sync --if-changed
#mvnxcron --data-dir "$DATA_DIR" backup --out "$HOME/mvnxcron-jobs.json"
#mvnxcron --data-dir "$DATA_DIR" restore --file "$HOME/mvnxcron-jobs.json"

echo "ssh -N -o ExitOnForwardFailure=yes -L ${PORT}:127.0.0.1:${PORT} ${SSH_TARGET}"
echo "ssh ${SSH_TARGET} \"mvnxcron --data-dir \\\"${DATA_DIR}\\\" admin token\"; ssh -N -o ExitOnForwardFailure=yes -L ${PORT}:127.0.0.1:${PORT} ${SSH_TARGET}"

echo "Example: If you are running mvnxcron on a remote server (e.g., 192.168.110.4):"
echo 'ssh root@192.168.110.4 "mvnxcron --data-dir \"/root/.local/state/mvnxcron\" admin token"; ssh -N -o ExitOnForwardFailure=yes -L 57321:127.0.0.1:57321 root@192.168.110.4'
echo "Then open your browser to http://localhost:${PORT}"
