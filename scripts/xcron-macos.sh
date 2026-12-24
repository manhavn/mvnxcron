#!/bin/bash
# Common implementation for the launchd entry points. Compatible with Bash 3.2.
set -euo pipefail
umask 077

action=$1
scope=$2
shift 2
system=false
root=false
daemon=false
suffix=''
if [[ $scope == system ]]; then
  system=true
  daemon=true
  suffix=-system
elif [[ $scope == root ]]; then
  root=true
  daemon=true
  suffix=-root
fi

die() { echo "Error: $*" >&2; exit 1; }
true_value() { case "${1:-}" in true|TRUE|True|yes|YES|Yes|1) return 0 ;; *) return 1 ;; esac; }
usage() {
  echo "Usage: xcron-macos-$action$suffix.sh [--data-dir DIR]"
  if $system; then
    echo '  --service-user USER  Non-root service account. Run with sudo.'
    if [[ $action == install ]]; then echo '  Creates mvnxcron if missing. Other account names must already exist.'; fi
  elif $root; then
    echo '  Run with sudo. Install a LaunchDaemon at boot that runs mvnxcron as root.'
  fi
  if [[ $action == install ]]; then
    echo '  --remote-file FILE   Import remote JSON. Otherwise keep existing config or default to SQLite.'
    echo '  MVNXCRON_REMOTE_PROVIDER=none disables background sync. Other MVNXCRON_* options follow the CLI.'
  else
    echo '  --purge              Delete the registered mvnxcron data directory. Default: preserve it.'
    if $system; then echo '                       Also remove the account if this installer created it.'; fi
  fi
  echo 'Set MVNXCRON_BIN to a stable executable if mvnxcron is not on PATH.'
}

user=${MVNXCRON_SERVICE_USER:-}
data=${MVNXCRON_DATA_DIR:-}
remote=${MVNXCRON_REMOTE_FILE:-}
purge=false
while (($#)); do
  case $1 in
    -h|--help) usage; exit 0 ;;
    --service-user|--data-dir|--remote-file)
      [[ -n ${2:-} ]] || die "Missing value for $1"
      case $1 in
        --service-user) $system || die '--service-user is only for system services.'; user=$2 ;;
        --data-dir) data=$2 ;;
        --remote-file) [[ $action == install ]] || die '--remote-file is only for installation.'; remote=$2 ;;
      esac
      shift 2 ;;
    --purge) [[ $action == uninstall ]] || die '--purge is only for uninstall.'; purge=true; shift ;;
    *) die "Unknown option: $1 (see --help)" ;;
  esac
done

[[ $(uname -s) == Darwin ]] || die 'These scripts require macOS.'
label=com.github.manhavn.mvnxcron
root_home=''
if $daemon; then
  ((EUID == 0)) || die "Run the $scope script with sudo."
  root_home=$(/usr/bin/dscl . -read /Users/root NFSHomeDirectory 2>/dev/null | awk '{print $2}') || true
  [[ $root_home == /* ]] || die 'Cannot resolve the root home directory.'
  plist=/Library/LaunchDaemons/$label.plist
  if $root; then
    default=$root_home/.local/state/mvnxcron
    PATH="$PATH:$root_home/.local/bin:$root_home/.local/share/mise/shims"
  else
    default='/Library/Application Support/mvnxcron'
  fi
else
  ((EUID != 0)) || die 'Run as the logged-in GUI user, without sudo.'
  plist=$HOME/Library/LaunchAgents/$label.plist
  default=${XDG_STATE_HOME:-$HOME/.local/state}/mvnxcron
  PATH="$PATH:$HOME/.local/bin:$HOME/.local/share/mise/shims"
fi
PATH="$PATH:/usr/local/bin:/opt/homebrew/bin"
bin=$(type -P "${MVNXCRON_BIN:-mvnxcron}") || die 'Install mvnxcron or set MVNXCRON_BIN.'
[[ -f $bin && -x $bin ]] || die "Cannot execute $bin"

# Use launchd's registered path on reinstall and removal, not sudo's HOME.
read_key() { /usr/libexec/PlistBuddy -c "Print :$1" "$plist"; }
if [[ -f $plist ]]; then
  if [[ $(read_key Label 2>/dev/null) != "$label" || $(read_key ProgramArguments:1 2>/dev/null) != --data-dir ]]; then
    die "Unexpected service definition: $plist"
  fi
  installed=$(read_key ProgramArguments:2 2>/dev/null) || die "Unexpected service definition: $plist"
  data=${data:-$installed}
  [[ $data == "$installed" || $data -ef $installed ]] || die 'Data directory does not match the installed service.'
  if $system; then
    read_key UserName >/dev/null 2>&1 || die "Unexpected service definition: $plist"
    account=$(read_key UserName)
    user=${user:-$account}
    [[ $user == "$account" ]] || die 'Service account does not match the installed service.'
  elif $root; then
    if read_key UserName >/dev/null 2>&1; then
      die "A system service runs as a non-root account at $plist. Remove it first with xcron-macos-uninstall-system.sh."
    fi
  fi
elif $purge; then
  die 'Cannot identify the installed service; refusing to purge.'
fi

data=${data:-$default}
[[ $data == /* && $data != / && $data != *$'\n'* && ! -L $data ]] || die 'Use a dedicated absolute data directory, not a symlink.'
if $system; then
  user=${user:-mvnxcron}
  [[ $user =~ ^[a-zA-Z_][a-zA-Z0-9_.-]*$ ]] || die 'Invalid service account.'
elif $root; then
  user=root
else
  user=$(id -un)
fi
as_user() {
  if $system; then
    /usr/bin/sudo -H -u "$user" -- "$@"
  else
    "$@"
  fi
}
clear_remote() {
  unset MVNXCRON_REMOTE_FILE MVNXCRON_REMOTE_PROVIDER MVNXCRON_REMOTE_URL \
    MVNXCRON_REMOTE_TOKEN MVNXCRON_REMOTE_DATABASE MVNXCRON_REMOTE_NAMESPACE
}
purge_root_state() {
  local dir=$1
  if command -v flock >/dev/null 2>&1; then
    flock -n "$dir/daemon.lock" rm -rf -- "$dir"
    return
  fi
  /usr/bin/perl -MFcntl=:flock -e '
    my $lockfile = shift;
    my $dir = shift;
    sysopen(my $fh, $lockfile, 0) or exit 1;
    flock($fh, LOCK_EX | LOCK_NB) or exit 1;
    exec("rm", "-rf", "--", $dir) or exit 1;
  ' "$dir/daemon.lock" "$dir"
}
xml_escape() {
  printf '%s' "$1" | /usr/bin/sed \
    -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' \
    -e 's/"/\&quot;/g' -e "s/'/\&apos;/g"
}

if [[ $action == uninstall ]]; then
  clear_remote
  if $root; then
    target=system/$label
    if /bin/launchctl print "$target" >/dev/null 2>&1; then
      /bin/launchctl bootout "$target" || die "Could not unload $target."
    fi
    rm -f "$plist" || die "Could not remove $plist."
    if $purge; then
      [[ -d $data && ! -L $data && $data == /* && $data != / &&
         $(cd -P "$data" && pwd -P) == "$data" &&
         $(stat -f %u "$data") == 0 && $(stat -f %Lp "$data") == 700 &&
         -f $data/daemon.lock && $data != "$root_home" && $data != "$HOME" ]] ||
        die "Refusing to purge $data"
      purge_root_state "$data" || die "Could not purge $data; the daemon may still be running."
    else
      printf 'Kept data: %s\n' "$data"
    fi
    echo 'Removed root-run mvnxcron LaunchDaemon.'
    exit 0
  fi
  args=(--data-dir "$data" uninstall --yes)
  if $system; then args+=(--system); fi
  if $purge; then
    [[ -f $data/daemon.lock && $(stat -f %u "$data") == "$(id -u "$user")" ]] || die "Refusing to purge unrecognized state: $data"
    args+=(--purge)
  fi
  exec "$bin" "${args[@]}"
fi

# Allocate a system UID, not a login UID (501+). Do not overwrite a partial
# directory record that id(1) could not resolve.
service_uid() {
  awk '
    tolower($1) == "mvnxcron" { conflict = 1 }
    { used[$NF] = 1 }
    END {
      if (conflict) exit 1
      for (i = 499; i >= 400; i--) if (!(i in used)) { print i; exit }
      exit 1
    }'
}

create_service_user() {
  local record=/Users/mvnxcron new_uid
  new_uid=$(/usr/bin/dscl . -list /Users UniqueID | service_uid) ||
    die 'Cannot allocate a free macOS service UID or mvnxcron already has a directory record.'
  # Publish the UID last, after locking password and shell logins. GID 20 is staff.
  /usr/bin/dscl . -create "$record"
  if ! ( /usr/bin/dscl . -create "$record" Password '*' &&
         /usr/bin/dscl . -create "$record" UserShell /usr/bin/false &&
         /usr/bin/dscl . -create "$record" NFSHomeDirectory /var/empty &&
         /usr/bin/dscl . -create "$record" PrimaryGroupID 20 &&
         /usr/bin/dscl . -create "$record" UniqueID "$new_uid" ); then
    /usr/bin/dscl . -delete "$record"
    die 'Could not create the mvnxcron service account.'
  fi
  created_id=$(/usr/bin/dscl . -read "$record" GeneratedUID)
  created_id=${created_id#GeneratedUID: }
  echo "Created local service account mvnxcron (UID $new_uid)."
}

[[ -z $remote || ( -f $remote && -r $remote ) ]] || die "Cannot read $remote"
created_id=''
if $root; then
  uid=0
else
  if ! uid=$(id -u "$user" 2>/dev/null); then
    $system && [[ $user == mvnxcron && ! -f $plist ]] ||
      die "Unknown service account: $user. Only the default mvnxcron account is created on first install."
    create_service_user
    uid=$(id -u "$user") || die 'Cannot resolve the new mvnxcron account.'
  fi
  [[ $uid != 0 ]] || die 'The daemon must not run as root.'
fi
if [[ ! -d $data ]]; then
  if $system; then
    /usr/bin/install -d -m 700 -o "$user" -g "$(id -gn "$user")" "$data"
  else
    mkdir -p "$data"
  fi
fi
home_ref=$HOME
if $daemon; then home_ref=$root_home; fi
[[ $(stat -f %u "$data") == "$uid" && ! $data -ef "$home_ref" ]] || die "Use a dedicated directory owned by $user."
if [[ ! -f $data/remote.secret.json && ! -f $data/cache.sqlite3 && ! -f $data/daemon.lock && -n $(ls -A "$data") ]]; then
  die "Not an empty or existing mvnxcron directory: $data"
fi
as_user chmod 700 "$data"
if $system && [[ $user == mvnxcron ]]; then
  /bin/sh "$(dirname "$0")/xcron-system-account.sh" register "$data" "$created_id"
fi
as_user test -x "$bin" || die "The executable must be accessible to $user."
cli=("$bin" --data-dir "$data")
if [[ -n $remote ]]; then
  clear_remote
  as_user "${cli[@]}" --no-log remote set --from-stdin < "$remote"
elif [[ -n ${MVNXCRON_REMOTE_PROVIDER:-}${MVNXCRON_REMOTE_URL:-} || ! -f $data/remote.secret.json ]]; then
  export MVNXCRON_REMOTE_PROVIDER=${MVNXCRON_REMOTE_PROVIDER:-sqlite}
  case $MVNXCRON_REMOTE_PROVIDER in
    none|skip) export MVNXCRON_NO_REMOTE_SYNC=true ;;
    *)
      if [[ $MVNXCRON_REMOTE_PROVIDER == sqlite ]]; then
        export MVNXCRON_REMOTE_URL=${MVNXCRON_REMOTE_URL:-sqlite://$data/mvnxcron-remote.sqlite3}
      fi
      # Preserve just the remote settings across sudo. Never serialize secrets into argv.
      if $system; then
        /usr/bin/sudo -H -u "$user" --preserve-env=MVNXCRON_REMOTE_PROVIDER,MVNXCRON_REMOTE_URL,MVNXCRON_REMOTE_TOKEN,MVNXCRON_REMOTE_DATABASE,MVNXCRON_REMOTE_NAMESPACE -- "${cli[@]}" --no-log remote set
      else
        "${cli[@]}" --no-log remote set
      fi ;;
  esac
fi
clear_remote

if $root; then
  # The CLI refuses root service accounts; write an equivalent LaunchDaemon
  # without UserName so launchd runs the jobs as root.
  port=${MVNXCRON_PORT:-57321}
  log=${MVNXCRON_LOG_FILE:-$data/daemon.log}
  service_args=(--data-dir "$data" --local-db "${MVNXCRON_LOCAL_DB:-$data/cache.sqlite3}")
  if true_value "${MVNXCRON_NO_LOG:-false}"; then
    service_args+=(--no-log)
  else
    service_args+=(--log-level "${MVNXCRON_LOG_LEVEL:-info}" --log-format "${MVNXCRON_LOG_FORMAT:-compact}" --log-file "$log")
    if true_value "${MVNXCRON_NO_COLOR:-false}"; then service_args+=(--no-color); fi
  fi
  service_args+=(run --bind "${MVNXCRON_BIND:-127.0.0.1}" --port "$port"
    --remote-check-secs "${MVNXCRON_REMOTE_CHECK_SECS:-300}"
    --initial-sync-delay-secs "${MVNXCRON_INITIAL_SYNC_DELAY_SECS:-30}"
    --max-parallel "${MVNXCRON_MAX_PARALLEL:-4}")
  if true_value "${MVNXCRON_NO_REMOTE_SYNC:-false}"; then service_args+=(--no-remote-sync); fi
  for arg in "$bin" "$data" "${service_args[@]}"; do
    case $arg in
      *$'\n'*|*$'\r'*) die 'Service paths and arguments cannot contain newlines.' ;;
    esac
  done
  work=$(mktemp -d "${TMPDIR:-/tmp}/mvnxcron.XXXXXX")
  trap 'rm -rf -- "$work"' EXIT
  {
    printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>'
    printf '%s\n' '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
    printf '%s\n' '<plist version="1.0">' '<dict>'
    printf '<key>Label</key><string>%s</string>\n' "$label"
    printf '%s\n' '<key>RunAtLoad</key><true/>' '<key>KeepAlive</key><true/>' '<key>Umask</key><integer>63</integer>'
    printf '%s\n' '<key>ProgramArguments</key>' '<array>'
    for arg in "$bin" "${service_args[@]}"; do
      printf '<string>%s</string>\n' "$(xml_escape "$arg")"
    done
    printf '%s\n' '</array>' '</dict>' '</plist>'
  } > "$work/plist"
  target=system/$label
  was_loaded=false
  if /bin/launchctl print "$target" >/dev/null 2>&1; then was_loaded=true; fi
  /usr/bin/install -m 600 "$work/plist" "$plist" || die "Could not install $plist."
  if $was_loaded; then
    /bin/launchctl bootout "$target" || die "Could not unload $target."
  fi
  /bin/launchctl enable "$target" || die "Could not enable $target."
  /bin/launchctl bootstrap system "$plist" || die "Could not load $plist."
  unset MVNXCRON_CONTROL_PORT
  for ((i=0; i<50; i++)); do
    if "$bin" --data-dir "$data" --no-log --control-timeout-secs 1 status >/dev/null 2>&1; then
      printf 'Data: %s\nCMS: http://%s:%s\n' "$data" "${MVNXCRON_BIND:-127.0.0.1}" "$port"
      printf 'Admin: %s --data-dir %q admin token\n' "$bin" "$data"
      exit 0
    fi
    sleep 0.2
  done
  /bin/launchctl bootout "$target" >/dev/null 2>&1 || true
  die "The CMS did not respond. Check ${MVNXCRON_LOG_FILE:-$data/daemon.log} and launchctl."
fi

args=(service install)
if $system; then args+=(--system --service-user "$user"); fi
"${cli[@]}" "${args[@]}"
unset MVNXCRON_CONTROL_PORT
for ((i=0; i<50; i++)); do
  if as_user "${cli[@]}" --no-log --control-timeout-secs 1 status >/dev/null 2>&1; then
    printf 'Data: %s\nCMS: http://%s:%s\n' "$data" "${MVNXCRON_BIND:-127.0.0.1}" "${MVNXCRON_PORT:-57321}"
    exit 0
  fi
  sleep 0.2
done
die "The CMS did not respond. Check ${MVNXCRON_LOG_FILE:-$data/daemon.log} and launchctl."
