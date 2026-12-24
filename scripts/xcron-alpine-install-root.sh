#!/bin/sh
# shellcheck shell=bash
if [ -z "${BASH_VERSION:-}" ]; then
  if [ ! -x /bin/bash ]; then
    [ -f /etc/alpine-release ] && [ "$(id -u)" = 0 ] || { echo 'Run as root on Alpine Linux to install Bash.' >&2; exit 1; }
    /sbin/apk add --no-cache bash || exit 1
  fi
  exec /bin/bash -- "$0" "$@"
fi
set -euo pipefail
umask 077

usage() {
  cat <<'EOF'
Usage: xcron-alpine-install-root.sh [--data-dir DIR] [--remote-file FILE]

Install an OpenRC system service that runs mvnxcron as root using the calling
root account's private state directory. Use this when jobs must run as root
(for example scripts and backups under /root). Run as root.

MVNXCRON_DATA_DIR, MVNXCRON_REMOTE_FILE, MVNXCRON_BIN and the MVNXCRON_*
remote/runtime variables set defaults. Remote credentials are stored through
'remote set --from-stdin' and never appear in the service arguments.
EOF
}

die() { echo "Error: $*" >&2; exit 1; }
true_value() { [[ ${1,,} =~ ^(true|yes|1)$ ]]; }

data=${MVNXCRON_DATA_DIR:-$HOME/.local/state/mvnxcron}
remote=${MVNXCRON_REMOTE_FILE:-}
while (($#)); do
  case $1 in
    -h|--help) usage; exit 0 ;;
    --data-dir|--remote-file)
      [[ -n ${2:-} ]] || die "Missing value for $1"
      if [[ $1 == --data-dir ]]; then data=$2; else remote=$2; fi
      shift 2 ;;
    *) die "Unknown option: $1" ;;
  esac
done

((EUID == 0)) || die 'Run as root on Alpine Linux.'
[[ -x /sbin/openrc-run && -x /sbin/supervise-daemon ]] || die 'OpenRC is required.'
[[ $data == /* && $data != *$'\n'* ]] || die 'Use an absolute data directory.'
mkdir -p -- "$data"
data=$(realpath "$data")
[[ $data != / && $data != "$(realpath "$HOME")" && $(stat -c %u "$data") == 0 ]] || die 'Use a dedicated state directory owned by root.'
if [[ ! -e $data/cache.sqlite3 && ! -e $data/remote.secret.json &&
      ! -e $data/.xcron-shell.lock && -n $(ls -A "$data") ]]; then
  die "Not an empty or existing mvnxcron directory: $data"
fi
chmod 700 "$data"
exec 9>"$data/.xcron-shell.lock"
flock -n 9 || die 'Another mvnxcron operation is in progress.'

app=/usr/local/libexec/mvnxcron-alpine
init=/etc/init.d/mvnxcron
if [[ -e $init ]]; then
  grep -Eq '^# Managed by (mvnxcron|xcron-alpine-install-system\.sh|xcron-alpine-install-root\.sh)$' "$init" ||
    die "Unmanaged service: $init"
fi

bin=${MVNXCRON_BIN:-}
if [[ -z $bin ]]; then
  for candidate in /usr/local/bin/mvnxcron /usr/bin/mvnxcron \
    /root/.local/share/mise/installs/github-manhavn-mvnxcron/global/mvnxcron "$app/mvnxcron"; do
    if [[ -x $candidate && $candidate != */mise/shims/* ]]; then bin=$candidate; break; fi
  done
fi
[[ -f $bin && -x $bin && $bin != */mise/shims/* ]] || die 'Set MVNXCRON_BIN to the actual mvnxcron executable.'

if [[ -n $remote ]]; then
  [[ -f $remote && -r $remote ]] || die "Cannot read $remote."
  unset MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE
  "$bin" --data-dir "$data" remote set --from-stdin < "$remote"
elif [[ -n ${MVNXCRON_REMOTE_PROVIDER:-}${MVNXCRON_REMOTE_URL:-} ]] || [[ ! -f $data/remote.secret.json ]]; then
  export MVNXCRON_REMOTE_PROVIDER=${MVNXCRON_REMOTE_PROVIDER:-sqlite}
  if [[ $MVNXCRON_REMOTE_PROVIDER == none || $MVNXCRON_REMOTE_PROVIDER == skip ]]; then
    export MVNXCRON_NO_REMOTE_SYNC=true
  else
    if [[ $MVNXCRON_REMOTE_PROVIDER == sqlite ]]; then
      export MVNXCRON_REMOTE_URL=${MVNXCRON_REMOTE_URL:-sqlite://$data/mvnxcron-remote.sqlite3}
    fi
    "$bin" --data-dir "$data" remote set
  fi
fi
unset MVNXCRON_REMOTE_FILE MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL \
  MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE

if [[ -e $init ]]; then
  rc-service mvnxcron stop >/dev/null 2>&1 9>&- || true
fi
if "$bin" --data-dir "$data" --control-timeout-secs 1 status >/dev/null 2>&1; then
  die "Another mvnxcron daemon is already running for $data. Stop it first."
fi

[[ -d /usr/local/libexec ]] || install -d -m 755 /usr/local/libexec
install -d -m 755 "$app"
work=$(mktemp -d "$app/.install.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
if [[ ! $bin -ef $app/mvnxcron ]]; then
  install -m 755 "$bin" "$work/mvnxcron"
  mv -f "$work/mvnxcron" "$app/mvnxcron"
fi
exe=$app/mvnxcron
rm -f "$app/run" "$app/state"

port=${MVNXCRON_PORT:-57321}
log=${MVNXCRON_LOG_FILE:-$data/daemon.log}
run=(--data-dir "$data" --local-db "${MVNXCRON_LOCAL_DB:-$data/cache.sqlite3}")
if true_value "${MVNXCRON_NO_LOG:-false}"; then
  run+=(--no-log)
else
  run+=(--log-level "${MVNXCRON_LOG_LEVEL:-info}" --log-format "${MVNXCRON_LOG_FORMAT:-compact}" --log-file "$log")
  if true_value "${MVNXCRON_NO_COLOR:-false}"; then run+=(--no-color); fi
fi
run+=(run --bind "${MVNXCRON_BIND:-127.0.0.1}" --port "$port"
      --remote-check-secs "${MVNXCRON_REMOTE_CHECK_SECS:-300}"
      --initial-sync-delay-secs "${MVNXCRON_INITIAL_SYNC_DELAY_SECS:-30}"
      --max-parallel "${MVNXCRON_MAX_PARALLEL:-4}")
if true_value "${MVNXCRON_NO_REMOTE_SYNC:-false}"; then run+=(--no-remote-sync); fi

quote() {
  local s=$1
  printf "'%s'" "${s//\'/\'\\\'\'}"
}

{
  echo '#!/sbin/openrc-run'
  echo '# Managed by xcron-alpine-install-root.sh'
  echo 'description="mvnxcron job scheduler (root)"'
  echo 'supervisor=supervise-daemon'
  echo 'depend() { need localmount; use net; }'
  echo 'start() {'
  printf '    supervise-daemon "$RC_SVCNAME" --start --umask 0077 --no-new-privs --respawn-delay 5 --respawn-max 5 --respawn-period 60 %s --' "$(quote "$exe")"
  for arg in "${run[@]}"; do printf ' %s' "$(quote "$arg")"; done
  printf '\n}\n'
} > "$work/init"
install -m 755 "$work/init" "$init"
printf '%s\n' "$data" > "$work/root-state"
install -m 600 "$work/root-state" "$app/root-state"

rc-update add mvnxcron default 9>&-
rc-service mvnxcron restart 9>&- || die 'Could not start the OpenRC service.'
tries=0
while ((tries < 50)); do
  if "$exe" --data-dir "$data" --control-timeout-secs 1 status >/dev/null 2>&1; then
    rc-service mvnxcron status
    printf 'Data: %s\nCMS: http://%s:%s\n' "$data" "${MVNXCRON_BIND:-127.0.0.1}" "$port"
    printf 'Admin: %s --data-dir %q admin token\n' "$exe" "$data"
    printf 'ssh -N -o ExitOnForwardFailure=yes -L %s:127.0.0.1:%s %s\n' "$port" "$port" "${MVNXCRON_SSH_TARGET:-root@$(hostname)}"
    exit 0
  fi
  sleep 0.1
  tries=$((tries + 1))
done
rc-service mvnxcron stop >/dev/null 2>&1 || true
die "The CMS did not respond. See $log or run rc-service mvnxcron status."
