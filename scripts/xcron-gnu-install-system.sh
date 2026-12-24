#!/usr/bin/env bash
set -euo pipefail

SERVICE_USER_ARG=""
DATA_DIR_ARG=""
REMOTE_FILE_ARG=""

usage() {
  cat <<'EOF'
Usage: xcron-gnu-install-system.sh [--service-user USER] [--data-dir DIR] [--remote-file FILE]

Install and start mvnxcron as a system-wide systemd unit (/etc/systemd/system/mvnxcron.service)
running under a non-root service account.

Options:
  --service-user USER   Non-root Linux user to run the service (or set MVNXCRON_SERVICE_USER).
                        Defaults to the installed account, or mvnxcron on first install.
                        Only mvnxcron is created automatically. Other users must exist.
  --data-dir DIR        State directory owned by the service user (or set MVNXCRON_DATA_DIR).
                        Defaults to <SERVICE_HOME>/.local/state/mvnxcron.
  --remote-file FILE    Load complete remote JSON config via --from-stdin
                        (or set MVNXCRON_REMOTE_FILE). Overrides MVNXCRON_REMOTE_*.
  -h, --help            Show this help message and exit.

Environment variables (all optional):
  MVNXCRON_SERVICE_USER             Non-root Linux user to run the service
  MVNXCRON_DATA_DIR                 State directory (default: <SERVICE_HOME>/.local/state/mvnxcron)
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
  MVNXCRON_BIN                      Explicit path to mvnxcron binary
  MVNXCRON_SSH_TARGET               SSH target printed in tunnel hint (default: <SUDO_USER or root>@<hostname>)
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

if [ "$(id -u)" -ne 0 ]; then
  exec sudo --preserve-env=MVNXCRON_SERVICE_USER,MVNXCRON_DATA_DIR,MVNXCRON_LOCAL_DB,MVNXCRON_REMOTE_FILE,MVNXCRON_REMOTE_PROVIDER,MVNXCRON_REMOTE_URL,MVNXCRON_REMOTE_TOKEN,MVNXCRON_REMOTE_DATABASE,MVNXCRON_REMOTE_NAMESPACE,MVNXCRON_NO_REMOTE_SYNC,MVNXCRON_BIND,MVNXCRON_PORT,MVNXCRON_REMOTE_CHECK_SECS,MVNXCRON_INITIAL_SYNC_DELAY_SECS,MVNXCRON_MAX_PARALLEL,MVNXCRON_LOG_LEVEL,MVNXCRON_LOG_FORMAT,MVNXCRON_LOG_FILE,MVNXCRON_NO_LOG,MVNXCRON_NO_COLOR,MVNXCRON_BIN,MVNXCRON_SSH_TARGET "$0" "${ORIG_ARGS[@]}"
fi

is_true() {
  case "${1:-}" in
    true|TRUE|1|yes|YES) return 0 ;;
    *) return 1 ;;
  esac
}

die() { echo "Error: $*" >&2; exit 1; }

UNIT=/etc/systemd/system/mvnxcron.service
SERVICE_USER="${SERVICE_USER_ARG:-${MVNXCRON_SERVICE_USER:-}}"
if [[ -f $UNIT ]]; then
  installed_user=$(awk -F= '/^User=/{print $2; exit}' "$UNIT")
  [[ -n $installed_user ]] || die "No service account in $UNIT."
  SERVICE_USER=${SERVICE_USER:-$installed_user}
  [[ $SERVICE_USER == "$installed_user" ]] || die 'Service account does not match the installed unit.'
fi
SERVICE_USER=${SERVICE_USER:-mvnxcron}
[[ $SERVICE_USER =~ ^[a-zA-Z_][a-zA-Z0-9_.-]*$ ]] || die 'Invalid service account.'
REMOTE_FILE="${REMOTE_FILE_ARG:-${MVNXCRON_REMOTE_FILE:-}}"
[[ -z $REMOTE_FILE || ( -f $REMOTE_FILE && -r $REMOTE_FILE ) ]] || die "Cannot read $REMOTE_FILE"

created_id=''
created_gid=''
if ! id -u "$SERVICE_USER" >/dev/null 2>&1; then
  [[ $SERVICE_USER == mvnxcron && ! -e $UNIT ]] ||
    die "Unknown service account: $SERVICE_USER. Only mvnxcron is created on first install."
  nologin=$(command -v nologin) || die 'Install nologin before creating the service account.'
  if ! getent group mvnxcron >/dev/null; then
    groupadd --system mvnxcron
    created_gid=$(getent group mvnxcron | cut -d: -f3)
  fi
  created_id=$(cat /proc/sys/kernel/random/uuid)
  useradd --system --gid mvnxcron --no-create-home --home-dir /var/lib/mvnxcron \
    --comment "mvnxcron-$created_id" --shell "$nologin" mvnxcron
  # Explicit membership distinguishes a recycled, empty group with the same GID.
  if [[ -n $created_gid ]]; then gpasswd -a mvnxcron mvnxcron; fi
  if [[ ! -d /var/lib/mvnxcron ]]; then
    install -d -m 700 -o mvnxcron -g mvnxcron /var/lib/mvnxcron
  fi
  echo 'Created system account mvnxcron.'
fi
[[ $(id -u "$SERVICE_USER") != 0 ]] || die 'The service must not run as root.'

SERVICE_HOME="$(getent passwd "$SERVICE_USER" | cut -d: -f6)"
if [ -z "$SERVICE_HOME" ]; then
  echo "Error: could not resolve home directory for user '$SERVICE_USER'." >&2
  exit 1
fi
SERVICE_GROUP="$(id -gn "$SERVICE_USER")"

DATA_DIR="${DATA_DIR_ARG:-${MVNXCRON_DATA_DIR:-$SERVICE_HOME/.local/state/mvnxcron}}"
LOCAL_DB="${MVNXCRON_LOCAL_DB:-$DATA_DIR/cache.sqlite3}"
REMOTE_PROVIDER="${MVNXCRON_REMOTE_PROVIDER:-sqlite}"
REMOTE_URL="${MVNXCRON_REMOTE_URL:-}"
REMOTE_DATABASE="${MVNXCRON_REMOTE_DATABASE:-}"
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

SSH_TARGET="${MVNXCRON_SSH_TARGET:-${SUDO_USER:-root}@$(hostname -f 2>/dev/null || hostname)}"

resolve_bin() {
  if [ -n "${MVNXCRON_BIN:-}" ] && [ -x "${MVNXCRON_BIN}" ]; then
    printf '%s\n' "$MVNXCRON_BIN"
    return
  fi
  if [[ $SERVICE_USER != mvnxcron && -x $SERVICE_HOME/.local/share/mise/shims/mvnxcron ]]; then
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
  if [[ $SERVICE_USER != mvnxcron && -d $SERVICE_HOME/.local/share/mise ]]; then
    MISE_DATA_DIR="$SERVICE_HOME/.local/share/mise" \
    MISE_CONFIG_DIR="$SERVICE_HOME/.config/mise" \
      "$MVNXCRON_BIN_PATH" "$@"
  else
    "$MVNXCRON_BIN_PATH" "$@"
  fi
}

as_user() {
  runuser -u "$SERVICE_USER" -- "$@"
}

run_mvnxcron_user() {
  as_user "$MVNXCRON_BIN_PATH" "$@"
}

as_user test -x "$MVNXCRON_BIN_PATH" ||
  die "Install mvnxcron in a location accessible to $SERVICE_USER, such as /usr/local/bin."
[[ $DATA_DIR == /* && ! -L $DATA_DIR ]] || die 'Use an absolute data directory, not a symlink.'
if [[ ! -d $DATA_DIR ]]; then
  if [[ $DATA_DIR == "$SERVICE_HOME"/* ]]; then
    as_user mkdir -p -- "$DATA_DIR"
  else
    install -d -m 700 -o "$SERVICE_USER" -g "$SERVICE_GROUP" -- "$DATA_DIR"
  fi
fi
[[ ! $DATA_DIR -ef / && ! $DATA_DIR -ef $SERVICE_HOME &&
   $(stat -c %u "$DATA_DIR") == "$(id -u "$SERVICE_USER")" ]] ||
  die "Use a dedicated data directory owned by $SERVICE_USER."
as_user chmod 700 -- "$DATA_DIR"
if [[ $SERVICE_USER == mvnxcron ]]; then
  /bin/sh "$(dirname "$0")/xcron-system-account.sh" register "$DATA_DIR" "$created_id" "$created_gid"
fi
echo "Done [1]"

# ---------------------------------------------------------------------------
# Remote database configuration examples (choose ONE via env vars or uncomment)
# ---------------------------------------------------------------------------
# 1) SQLite (default):
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider sqlite --url "sqlite://$DATA_DIR/mvnxcron-remote.sqlite3"
#
# 2) PostgreSQL:
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider postgres --url "postgres://DB_USER:DB_PASS@db.example.com:5432/mvnxcron?sslmode=require"
#
# 3) MySQL / MariaDB:
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider mysql --url "mysql://DB_USER:DB_PASS@db.example.com:3306/mvnxcron"
#
# 4) libSQL / Turso:
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider libsql --url "libsql://YOUR_DB.turso.io" --token "LIBSQL_AUTH_TOKEN"
#
# 5) MongoDB / MongoDB Atlas (--database is required):
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider mongo --url "mongodb+srv://DB_USER:DB_PASS@cluster.example.mongodb.net/?retryWrites=true&w=majority" --database mvnxcron
#
# 6) Google Cloud Firestore with MongoDB compatibility (--database is required):
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider mongo --url "mongodb://USER:PASS@UID.REGION.firestore.goog:443/mvnxcron?loadBalanced=true&tls=true&authMechanism=SCRAM-SHA-256&retryWrites=false" --database mvnxcron
#
# 7) Firebase Realtime Database (--token and --namespace):
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --provider firebase --url "https://YOUR_PROJECT-default-rtdb.asia-southeast1.firebasedatabase.app" --token "FIREBASE_TOKEN" --namespace mvnxcron
#
# 8) JSON config file (recommended for keeping secrets out of process arguments):
#    run_mvnxcron_user --data-dir "$DATA_DIR" remote set --from-stdin < examples/remote-mongo.json
#    # or pass: sudo ./scripts/xcron-gnu-install-system.sh --service-user "$SERVICE_USER" --remote-file examples/remote-mongo.json
#
# 9) Offline / local-cache only (skip remote setup and disable background sync):
#    MVNXCRON_REMOTE_PROVIDER=none MVNXCRON_NO_REMOTE_SYNC=true sudo --preserve-env=MVNXCRON_REMOTE_PROVIDER,MVNXCRON_NO_REMOTE_SYNC ./scripts/xcron-gnu-install-system.sh --service-user "$SERVICE_USER"
# ---------------------------------------------------------------------------

if [ -n "$REMOTE_FILE" ]; then
  unset MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE
  run_mvnxcron_user --data-dir "$DATA_DIR" --no-log remote set --from-stdin < "$REMOTE_FILE"
elif [[ -f $DATA_DIR/remote.secret.json && -z ${MVNXCRON_REMOTE_PROVIDER:-} && -z $REMOTE_URL ]]; then
  echo 'Keeping existing remote configuration.'
else
  case "$REMOTE_PROVIDER" in
    none|skip)
      NO_REMOTE_SYNC=true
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
      export MVNXCRON_REMOTE_PROVIDER="$REMOTE_PROVIDER" MVNXCRON_REMOTE_URL="$REMOTE_URL"
      run_mvnxcron_user --data-dir "$DATA_DIR" --no-log remote set
      ;;
    *)
      echo "Error: unsupported MVNXCRON_REMOTE_PROVIDER='$REMOTE_PROVIDER' (expected: sqlite, postgres, mysql, libsql, mongo, firebase, none)." >&2
      exit 1
      ;;
  esac
fi

# Critical: service install --system refuses to run if MVNXCRON_REMOTE_* env vars remain set.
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
  --system
  --service-user "$SERVICE_USER"
  --bind "$BIND"
  --port "$PORT"
  --remote-check-secs "$REMOTE_CHECK_SECS"
  --initial-sync-delay-secs "$INITIAL_SYNC_DELAY_SECS"
  --max-parallel "$MAX_PARALLEL"
)
if is_true "$NO_REMOTE_SYNC"; then
  INSTALL_ARGS+=(--no-remote-sync)
fi

run_mvnxcron_root \
  --data-dir "$DATA_DIR" \
  --local-db "$LOCAL_DB" \
  ${LOG_ARGS[@]+"${LOG_ARGS[@]}"} \
  service install "${INSTALL_ARGS[@]}"
echo "Done [3]"

run_mvnxcron_root service restart --system
echo "Done [4]"

sleep 3
run_mvnxcron_root service status --system
run_mvnxcron_user --data-dir "$DATA_DIR" admin token
echo "Done [5]"

# Operational helpers:
#run_mvnxcron_user --data-dir "$DATA_DIR" remote show
#run_mvnxcron_root service logs --system -n 100 --follow
#run_mvnxcron_user --data-dir "$DATA_DIR" sync
#run_mvnxcron_user --data-dir "$DATA_DIR" sync --if-changed
#run_mvnxcron_user --data-dir "$DATA_DIR" backup --out "/tmp/mvnxcron-jobs.json"
#run_mvnxcron_user --data-dir "$DATA_DIR" restore --file "/tmp/mvnxcron-jobs.json"

printf 'Admin: sudo -H -u %q %q --data-dir %q admin token\n' "$SERVICE_USER" "$MVNXCRON_BIN_PATH" "$DATA_DIR"
echo "ssh -N -o ExitOnForwardFailure=yes -L ${PORT}:127.0.0.1:${PORT} ${SSH_TARGET}"
echo "Then open your browser to http://localhost:${PORT}"
