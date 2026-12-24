#!/bin/sh
set -eu
umask 077

usage() {
  cat <<'EOF'
Usage: xcron-alpine-install.sh [install] [--data-dir DIR] [--remote-file FILE]
       xcron-alpine-uninstall.sh [--data-dir DIR] [--purge]

Install in the OpenRC user default runlevel (Alpine 3.22+, XDG_RUNTIME_DIR).
Start this runlevel at login with openrc -U default. For boot without login use
xcron-alpine-install-system.sh. Uninstall keeps data unless given --purge.
State: MVNXCRON_DATA_DIR (default: $HOME/.local/state/mvnxcron).
Binary: mvnxcron on PATH or MVNXCRON_BIN pointing to the Alpine executable.
Remote: --remote-file, MVNXCRON_REMOTE_FILE, or MVNXCRON_REMOTE_PROVIDER
with MVNXCRON_REMOTE_URL, MVNXCRON_REMOTE_DATABASE, MVNXCRON_REMOTE_TOKEN
and MVNXCRON_REMOTE_NAMESPACE as needed. Default: keep existing or use SQLite.
Use provider none for offline mode. Runtime options: see mvnxcron run --help.
EOF
}

die() { echo "Error: $*" >&2; exit 1; }

action=install
purge=false
case ${1:-} in
  install|uninstall) action=$1; shift ;;
esac
data=${MVNXCRON_DATA_DIR:-$HOME/.local/state/mvnxcron}
remote=${MVNXCRON_REMOTE_FILE:-}
while [ "$#" -gt 0 ]; do
  case $1 in
    -h|--help) usage; exit 0 ;;
    --purge)
      [ "$action" = uninstall ] || die '--purge is only for uninstall.'
      purge=true
      shift ;;
    --data-dir|--remote-file)
      [ -n "${2:-}" ] || die "Missing value for $1"
      if [ "$1" = --data-dir ]; then
        data=$2
      else
        [ "$action" = install ] || die '--remote-file is only for install.'
        remote=$2
      fi
      shift 2 ;;
    *) die "Unknown argument: $1 (see --help)" ;;
  esac
done

PATH="$PATH:$HOME/.local/bin:$HOME/.local/share/mise/shims"
bin=${MVNXCRON_BIN:-mvnxcron}
command -v "$bin" >/dev/null || die 'Install mvnxcron for Linux musl or set MVNXCRON_BIN.'
if [ "$action" = uninstall ] && [ ! -d "$data" ]; then
  exec "$bin" --data-dir "$data" service remove
fi
mkdir -p -- "$data"
data=$(realpath "$data")
[ "$data" != / ] && [ "$data" != "$(realpath "$HOME")" ] &&
  [ "$(stat -c %u "$data")" = "$(id -u)" ] || die 'Use a dedicated state directory owned by the current user.'

if [ ! -f "$data/remote.secret.json" ] && [ ! -f "$data/cache.sqlite3" ] &&
   [ ! -f "$data/.xcron-shell.lock" ] && [ -n "$(ls -A "$data")" ]; then
  die "Not an empty or existing mvnxcron directory: $data"
fi
chmod 700 "$data"
pidfile=$data/xcron-shell.pid
exec 9>"$data/.xcron-shell.lock"
flock -n 9 || die 'Another mvnxcron operation is in progress.'

# A stale PID can belong to another process after a restart. Match the exact
# arguments we launched, not just the executable name or a successful kill -0.
running() {
  case $pid in ''|0*|1|*[!0-9]*) return 1 ;; esac
  args=$(tr '\000' '\n' 2>/dev/null < "/proc/$pid/cmdline") || return 1
  case $args in
    *"
--data-dir
$data
run") return 0 ;;
    *) return 1 ;;
  esac
}

pid=''
if [ -f "$pidfile" ]; then
  read -r pid < "$pidfile" || pid=''
  if ! running; then
    rm -f "$pidfile"
    pid=''
  fi
fi

if [ "$action" = uninstall ]; then
  if [ -n "$pid" ]; then
    kill -TERM "$pid"
    tries=0
    while running; do
      [ "$tries" -lt 100 ] || die "PID $pid did not stop; keeping $pidfile."
      sleep 0.1
      tries=$((tries + 1))
    done
    rm -f "$pidfile"
  fi
  "$bin" --data-dir "$data" service remove 9>&-
  if [ "$purge" = true ]; then
    [ -f "$data/daemon.lock" ] && [ ! -e "$data/port" ] || die "Refusing to purge unrecognized or active state: $data"
    flock -n "$data/daemon.lock" rm -rf -- "$data"
  else
    printf 'Kept data: %s\n' "$data"
  fi
  exit 0
fi

if [ -n "$pid" ]; then
  die "Legacy background daemon (PID $pid) is running. Uninstall first, without --purge."
fi

# Let the CLI read credentials from stdin or its environment, never argv.
if [ -n "$remote" ]; then
  [ -f "$remote" ] && [ -r "$remote" ] || die "Cannot read $remote."
  unset MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE
  "$bin" --data-dir "$data" remote set --from-stdin < "$remote"
elif [ -n "${MVNXCRON_REMOTE_PROVIDER:-}${MVNXCRON_REMOTE_URL:-}" ] || [ ! -f "$data/remote.secret.json" ]; then
  export MVNXCRON_REMOTE_PROVIDER=${MVNXCRON_REMOTE_PROVIDER:-sqlite}
  if [ "$MVNXCRON_REMOTE_PROVIDER" = none ] || [ "$MVNXCRON_REMOTE_PROVIDER" = skip ]; then
    export MVNXCRON_NO_REMOTE_SYNC=true
  else
    if [ "$MVNXCRON_REMOTE_PROVIDER" = sqlite ]; then
      export MVNXCRON_REMOTE_URL=${MVNXCRON_REMOTE_URL:-sqlite://$data/mvnxcron-remote.sqlite3}
    fi
    "$bin" --data-dir "$data" remote set
  fi
fi
unset MVNXCRON_REMOTE_FILE MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL \
  MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE

log=${MVNXCRON_LOG_FILE:-$data/daemon.log}
"$bin" --data-dir "$data" --log-file "$log" service install 9>&-
tries=0
while [ "$tries" -lt 50 ]; do
  if "$bin" --data-dir "$data" --control-timeout-secs 1 status >/dev/null 2>&1; then
    "$bin" service status
    printf 'Data: %s\nCMS: http://%s:%s\n' "$data" "${MVNXCRON_BIND:-127.0.0.1}" "${MVNXCRON_PORT:-57321}"
    exit 0
  fi
  sleep 0.1
  tries=$((tries + 1))
done
die "The CMS did not respond. See $log or run mvnxcron service status."
