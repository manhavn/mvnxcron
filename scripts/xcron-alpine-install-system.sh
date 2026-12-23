#!/bin/bash
set -euo pipefail
umask 077

usage() {
  cat <<'EOF'
Usage: xcron-alpine-install-system.sh [--service-user USER] [--data-dir DIR] [--remote-file FILE]

Install mvnxcron on Alpine Linux (OpenRC, default runlevel). Run as root.
  --service-user USER  Existing non-root account (default: create/use mvnxcron)
  --data-dir DIR       Private state directory (default: USER_HOME/.local/state/mvnxcron)
  --remote-file FILE   Import remote JSON via stdin instead of provider options
  -h, --help           Show help

MVNXCRON_BIN can point to a native executable, not a mise shim.
MVNXCRON_SERVICE_USER, MVNXCRON_DATA_DIR, MVNXCRON_REMOTE_FILE set option defaults.
Keep an existing remote unless explicitly changed. New installations default to SQLite.
MVNXCRON_REMOTE_PROVIDER: sqlite, postgres, mysql, libsql, mongo, firebase,
  none (skip setup). Other remote settings: MVNXCRON_REMOTE_URL,
  MVNXCRON_REMOTE_TOKEN, MVNXCRON_REMOTE_DATABASE, MVNXCRON_REMOTE_NAMESPACE.
Runtime options (prefix each with MVNXCRON_): LOCAL_DB, BIND, PORT, MAX_PARALLEL,
  REMOTE_CHECK_SECS, INITIAL_SYNC_DELAY_SECS, NO_REMOTE_SYNC, LOG_LEVEL,
  LOG_FORMAT, LOG_FILE, NO_LOG, NO_COLOR, SSH_TARGET.
EOF
}

die() { echo "Error: $*" >&2; exit 1; }
true_value() { [[ ${1,,} =~ ^(true|yes|1)$ ]]; }
user=${MVNXCRON_SERVICE_USER:-mvnxcron}
data=${MVNXCRON_DATA_DIR:-}
remote=${MVNXCRON_REMOTE_FILE:-}
while (($#)); do
  case $1 in
    -h|--help) usage; exit 0 ;;
    --service-user|--data-dir|--remote-file)
      [[ -n ${2:-} ]] || die "Missing value for $1"
      case $1 in
        --service-user) user=$2 ;;
        --data-dir) data=$2 ;;
        --remote-file) remote=$2 ;;
      esac
      shift 2 ;;
    *) die "Unknown option: $1" ;;
  esac
done

((EUID == 0)) || die 'Run as root on Alpine Linux.'
[[ -x /sbin/openrc-run && -x /sbin/supervise-daemon ]] || die 'OpenRC is required.'
[[ $user =~ ^[a-zA-Z_][a-zA-Z0-9_.-]*$ ]] || die 'Invalid service user.'
app=/usr/local/libexec/mvnxcron-alpine
init=/etc/init.d/mvnxcron
if [[ -e $init ]]; then
  grep -Fxq '# Managed by xcron-alpine-install-system.sh' "$init" || die "Unmanaged service: $init"
fi
exec 9>/run/mvnxcron-install.lock
flock -n 9 || die 'Another mvnxcron operation is in progress.'
provider=${MVNXCRON_REMOTE_PROVIDER:-sqlite}
url=${MVNXCRON_REMOTE_URL:-}
if [[ -n $remote ]]; then
  [[ -f $remote && -r $remote ]] || die "Cannot read $remote"
else
  case $provider in
    sqlite) ;;
    none|skip) MVNXCRON_NO_REMOTE_SYNC=true ;;
    postgres|mysql|libsql|mongo|firebase)
      [[ -n $url ]] || die "Set MVNXCRON_REMOTE_URL for $provider."
      [[ $provider != mongo || -n ${MVNXCRON_REMOTE_DATABASE:-} ]] || die 'Set MVNXCRON_REMOTE_DATABASE for mongo.' ;;
    *) die "Unsupported remote provider: $provider" ;;
  esac
fi

bin=${MVNXCRON_BIN:-}
if [[ -z $bin ]]; then
  for candidate in /usr/local/bin/mvnxcron /usr/bin/mvnxcron \
    /root/.local/share/mise/installs/github-manhavn-mvnxcron/global/mvnxcron "$app/mvnxcron"; do
    if [[ -x $candidate ]]; then bin=$candidate; break; fi
  done
fi
[[ -f $bin && -x $bin && $bin != */mise/shims/* ]] || die 'Set MVNXCRON_BIN to the actual mvnxcron executable.'

if ! id "$user" >/dev/null 2>&1; then
  [[ $user == mvnxcron ]] || die "Unknown service user: $user"
  getent group mvnxcron >/dev/null || addgroup -S mvnxcron
  adduser -S -D -G mvnxcron -h /var/lib/mvnxcron -s /sbin/nologin mvnxcron
fi
[[ $(id -u "$user") != 0 ]] || die 'The service must not run as root.'
home=$(getent passwd "$user" | cut -d: -f6)
[[ $home == /* && -d $home ]] || die "Missing home for $user"
data=${data:-$home/.local/state/mvnxcron}
[[ $data == /* && $data != *$'\n'* ]] || die 'Use an absolute data directory.'

as_user() {
  env -i PATH=/usr/local/bin:/usr/bin:/bin HOME="$home" /bin/su -s /bin/sh \
    -c 'cd "$HOME" && exec "$@"' -- "$user" sh "$@"
}
if [[ ! -d $data ]]; then
  if [[ $data == "$home"/* ]]; then
    as_user mkdir -p "$data"
  else
    mkdir -p "$data"
    chown -h "$user:$(id -gn "$user")" "$data"
  fi
fi
data=$(realpath "$data")
[[ $data != / && $data != "$(realpath "$home")" && $(stat -c %u "$data") == "$(id -u "$user")" ]] || die "Expected a dedicated directory owned by $user: $data"
if [[ ! -e $data/cache.sqlite3 && ! -e $data/remote.secret.json && -n $(ls -A "$data") ]]; then
  die "Not an empty or existing mvnxcron directory: $data"
fi
as_user chmod 700 "$data"

# A non-root daemon cannot traverse /root or depend on root's mise environment.
install -d -m 755 "$app"
work=$(mktemp -d "$app/.install.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
if [[ ! $bin -ef $app/mvnxcron ]]; then
  install -m 755 "$bin" "$work/mvnxcron"
  mv -f "$work/mvnxcron" "$app/mvnxcron"
fi
cli=("$app/mvnxcron" --data-dir "$data")
if [[ -n $remote ]]; then
  as_user "${cli[@]}" remote set --from-stdin < "$remote"
elif [[ -f $data/remote.secret.json && -z ${MVNXCRON_REMOTE_PROVIDER:-} && -z $url ]]; then
  echo 'Keeping existing remote configuration.'
elif [[ $provider != none && $provider != skip ]]; then
  export MVNXCRON_REMOTE_PROVIDER=$provider
  export MVNXCRON_REMOTE_URL=${url:-sqlite://$data/mvnxcron-remote.sqlite3}
  # Pass credentials through the environment, never through process arguments.
  /bin/su -s /bin/sh -c 'cd "$HOME" && exec "$@"' -- "$user" sh "${cli[@]}" remote set
fi
unset MVNXCRON_REMOTE_FILE MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE

port=${MVNXCRON_PORT:-57321}
run=("${cli[@]}" --local-db "${MVNXCRON_LOCAL_DB:-$data/cache.sqlite3}")
if true_value "${MVNXCRON_NO_LOG:-false}"; then
  run+=(--no-log)
else
  run+=(--log-level "${MVNXCRON_LOG_LEVEL:-info}" --log-format "${MVNXCRON_LOG_FORMAT:-compact}"
        --log-file "${MVNXCRON_LOG_FILE:-$data/daemon.log}")
  if true_value "${MVNXCRON_NO_COLOR:-false}"; then run+=(--no-color); fi
fi
run+=(run --bind "${MVNXCRON_BIND:-127.0.0.1}" --port "$port"
      --remote-check-secs "${MVNXCRON_REMOTE_CHECK_SECS:-300}"
      --initial-sync-delay-secs "${MVNXCRON_INITIAL_SYNC_DELAY_SECS:-30}"
      --max-parallel "${MVNXCRON_MAX_PARALLEL:-4}")
if true_value "${MVNXCRON_NO_REMOTE_SYNC:-false}"; then run+=(--no-remote-sync); fi

# Keep arbitrary paths out of OpenRC's eval of command_args. No remote secrets here.
{
  echo '#!/bin/bash'
  printf 'cd %q || exit 1\n' "$home"
  printf 'exec /usr/bin/env '
  printf '%q ' -i "HOME=$home" "USER=$user" "LOGNAME=$user" PATH=/usr/local/bin:/usr/bin:/bin "${run[@]}"
  echo
} > "$work/run"
printf '%s\n' "$user" "$data" > "$work/state"
cat > "$work/init" <<EOF
#!/sbin/openrc-run
# Managed by xcron-alpine-install-system.sh
description="mvnxcron job scheduler"
supervisor=supervise-daemon
command=$app/run
command_user=$user
umask=0077
no_new_privs=yes
respawn_delay=5
respawn_max=5
respawn_period=60

depend() {
  need localmount
  use net
}
EOF
install -m 755 "$work/run" "$app/run"
install -m 600 "$work/state" "$app/state"
install -m 755 "$work/init" "$init"
rc-service mvnxcron restart 9>&-
for ((i=0; i<50; i++)); do
  if as_user "${cli[@]}" --control-timeout-secs 1 status >/dev/null 2>&1; then
    rc-service mvnxcron status
    rc-update add mvnxcron default
    printf 'Data: %s\n' "$data"
    printf 'Admin: su -s /bin/sh -c %q %q\n' "$(printf '%q ' "${cli[@]}" admin token)" "$user"
    printf 'ssh -N -o ExitOnForwardFailure=yes -L %s:127.0.0.1:%s %s\n' "$port" "$port" "${MVNXCRON_SSH_TARGET:-root@$(hostname)}"
    exit 0
  fi
  sleep 0.1
done
rc-service mvnxcron stop
die "Startup failed. See ${MVNXCRON_LOG_FILE:-$data/daemon.log}"
