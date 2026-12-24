#!/usr/bin/env bash
set -euo pipefail
umask 077

usage() {
  cat <<'EOF'
Usage: xcron-gnu-install-root.sh [--data-dir DIR] [--remote-file FILE]

Install a systemd system service that runs mvnxcron as root using the calling
root account's private state directory. Use this when jobs must run as root
(for example scripts and backups under /root). Run as root.

MVNXCRON_DATA_DIR, MVNXCRON_REMOTE_FILE, MVNXCRON_BIN and the MVNXCRON_*
remote/runtime variables set defaults. Remote credentials are stored through
'remote set --from-stdin' and never appear in the service arguments.
EOF
}

die() { echo "Error: $*" >&2; exit 1; }
true_value() { case "${1:-}" in true|TRUE|1|yes|YES) return 0 ;; *) return 1 ;; esac; }

((EUID == 0)) || die 'Run as root on Linux with systemd.'
command -v systemctl >/dev/null 2>&1 || die 'systemd is required.'
root_home=$(getent passwd 0 | cut -d: -f6 || true)
[[ $root_home == /* ]] || die 'Cannot resolve the root home directory.'

data=${MVNXCRON_DATA_DIR:-$root_home/.local/state/mvnxcron}
remote=${MVNXCRON_REMOTE_FILE:-}
while (($#)); do
  case $1 in
    -h|--help) usage; exit 0 ;;
    --data-dir|--remote-file)
      [[ -n ${2:-} ]] || die "Missing value for $1"
      if [[ $1 == --data-dir ]]; then data=$2; else remote=$2; fi
      shift 2 ;;
    *) die "Unknown option: $1 (see --help)" ;;
  esac
done

[[ $data == /* && $data != *$'\n'* ]] || die 'Use an absolute data directory.'
mkdir -p -- "$data"
data=$(realpath "$data")
[[ $data != / && $data != "$(realpath "$root_home")" && $(stat -c %u "$data") == 0 ]] ||
  die 'Use a dedicated state directory owned by root.'
if [[ ! -e $data/cache.sqlite3 && ! -e $data/remote.secret.json &&
      ! -e $data/.xcron-shell.lock && ! -e $data/daemon.lock && -n $(ls -A "$data") ]]; then
  die "Not an empty or existing mvnxcron directory: $data"
fi
chmod 700 "$data"
exec 9>"$data/.xcron-shell.lock"
flock -n 9 || die 'Another mvnxcron operation is in progress.'

app=/usr/local/libexec/mvnxcron
unit=/etc/systemd/system/mvnxcron.service
if [[ -e $unit ]]; then
  managed=false
  if grep -q '^# Managed by xcron-gnu-install-root\.sh$' "$unit"; then managed=true; fi
  if grep -q '^Description=mvnxcron local-first job scheduler$' "$unit" && grep -q '^ExecStart=' "$unit"; then
    managed=true
  fi
  $managed || die "Unmanaged service: $unit"
fi

bin=${MVNXCRON_BIN:-}
if [[ -z $bin ]]; then
  for candidate in /usr/local/bin/mvnxcron /usr/bin/mvnxcron \
    "$root_home/.local/share/mise/installs/github-manhavn-mvnxcron/global/mvnxcron" "$app/mvnxcron"; do
    if [[ -x $candidate && $candidate != */mise/shims/* ]]; then bin=$candidate; break; fi
  done
fi
[[ -f $bin && -x $bin && $bin != */mise/shims/* ]] ||
  die 'Set MVNXCRON_BIN to the actual mvnxcron executable.'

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

if [[ -e $unit ]]; then
  systemctl stop mvnxcron.service >/dev/null 2>&1 9>&- || true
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
for arg in "${run[@]}"; do
  [[ $arg != *[[:cntrl:]]* ]] || die 'Service arguments cannot contain control characters.'
done

quote() {
  local s=$1
  s=${s//\\/\\\\}
  s=${s//\"/\\\"}
  s=${s//%/%%}
  s=${s//\$/\$\$}
  printf '"%s"' "$s"
}

{
  echo '# Managed by xcron-gnu-install-root.sh'
  echo '[Unit]'
  echo 'Description=mvnxcron local-first job scheduler (root)'
  echo 'After=network-online.target'
  echo 'Wants=network-online.target'
  echo
  echo '[Service]'
  echo 'Type=simple'
  printf 'ExecStart='
  printf '%s' "$(quote "$exe")"
  for arg in "${run[@]}"; do printf ' %s' "$(quote "$arg")"; done
  printf '\n'
  echo 'Restart=on-failure'
  echo 'RestartSec=5'
  echo 'NoNewPrivileges=true'
  echo 'UMask=0077'
  echo
  echo '[Install]'
  echo 'WantedBy=multi-user.target'
} > "$work/unit"
install -m 600 "$work/unit" "$unit"
printf '%s\n' "$data" > "$work/root-state"
install -m 600 "$work/root-state" "$app/root-state"

systemctl daemon-reload 9>&-
systemctl enable mvnxcron.service 9>&-
systemctl restart mvnxcron.service 9>&- || die 'Could not start the systemd service.'
tries=0
while ((tries < 50)); do
  if "$exe" --data-dir "$data" --control-timeout-secs 1 status >/dev/null 2>&1; then
    systemctl status --no-pager mvnxcron.service || true
    printf 'Data: %s\nCMS: http://%s:%s\n' "$data" "${MVNXCRON_BIND:-127.0.0.1}" "$port"
    printf 'Admin: %s --data-dir %q admin token\n' "$exe" "$data"
    printf 'ssh -N -o ExitOnForwardFailure=yes -L %s:127.0.0.1:%s %s\n' "$port" "$port" "${MVNXCRON_SSH_TARGET:-root@$(hostname)}"
    exit 0
  fi
  sleep 0.1
  tries=$((tries + 1))
done
systemctl stop mvnxcron.service >/dev/null 2>&1 || true
die "The CMS did not respond. See $log or run systemctl status mvnxcron.service."
