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

die() { echo "Error: $*" >&2; exit 1; }
user=${MVNXCRON_SERVICE_USER:-}
data=${MVNXCRON_DATA_DIR:-}
purge=false
while (($#)); do
  case $1 in
    --service-user|--data-dir)
      [[ -n ${2:-} ]] || die "Missing value for $1"
      if [[ $1 == --service-user ]]; then user=$2; else data=$2; fi
      shift 2 ;;
    --purge) purge=true; shift ;;
    -h|--help)
      echo 'Usage: xcron-alpine-uninstall-system.sh [--service-user USER] [--data-dir DIR] [--purge]'
      echo 'Remove the managed OpenRC service. --purge also removes state and the installer-created user and private group.'
      exit 0 ;;
    *) die "Unknown option: $1" ;;
  esac
done

((EUID == 0)) || die 'Run as root on Alpine Linux.'
exec 9>/run/mvnxcron-install.lock
flock -n 9 || die 'Another mvnxcron operation is in progress.'
app=/usr/local/libexec/mvnxcron-alpine
init=/etc/init.d/mvnxcron
if [[ ! -e $init ]]; then
  [[ $purge == false ]] || die 'No managed service to purge.'
  echo 'OpenRC service not installed.'
  exit 0
fi
grep -Eq '^# Managed by (mvnxcron|xcron-alpine-install-system\.sh)$' "$init" || die "Unmanaged service: $init"
mapfile -t state < "$app/state"
[[ ${#state[@]} == 2 ]] || die 'Invalid service state.'
[[ -z $user || $user == "${state[0]}" ]] || die 'Service user does not match the installed service.'
[[ -z $data || $(realpath "$data") == "${state[1]}" ]] || die 'Data directory does not match the installed service.'
user=${state[0]}
data=${state[1]}
if [[ $purge == true ]]; then
  [[ $data == /* && $data != / && $(realpath "$data") == "$data" && -f $data/daemon.lock &&
     $(id -u "$user") != 0 && $(stat -c %u "$data") == "$(id -u "$user")" &&
     $data != "$(getent passwd "$user" | cut -d: -f6)" ]] || die "Refusing to purge $data"
  if [[ $user == mvnxcron ]]; then
    /bin/sh "$(dirname "$0")/xcron-system-account.sh" check "$data"
  fi
fi
rc-service mvnxcron stop
if [[ -L /etc/runlevels/default/mvnxcron ]]; then rc-update del mvnxcron default; fi
if [[ $purge == true ]]; then
  [[ ! -e $data/port ]] || die 'Data directory may still be active.'
  # Never follow service-owned paths with root privileges during deletion.
  /bin/su -s /bin/sh -c 'exec flock -n "$1/daemon.lock" rm -rf -- "$1"' -- "$user" sh "$data"
  if [[ $user == mvnxcron ]]; then
    /bin/sh "$(dirname "$0")/xcron-system-account.sh" purge "$data"
  fi
else
  printf 'Kept data: %s\n' "$data"
fi
rm -f "$init" "$app/run" "$app/state" "$app/mvnxcron"
rmdir "$app"
echo 'Removed mvnxcron OpenRC service.'
