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
data_arg=''
purge=false
while (($#)); do
  case $1 in
    -h|--help)
      echo 'Usage: xcron-alpine-uninstall-root.sh [--data-dir DIR] [--purge]'
      echo 'Stop and remove the root-run OpenRC service. --purge also removes its state directory.'
      exit 0 ;;
    --data-dir)
      [[ -n ${2:-} ]] || die 'Missing value for --data-dir'
      data_arg=$2
      shift 2 ;;
    --purge) purge=true; shift ;;
    *) die "Unknown option: $1" ;;
  esac
done

((EUID == 0)) || die 'Run as root on Alpine Linux.'
[[ -x /sbin/openrc-run && -x /sbin/supervise-daemon ]] || die 'OpenRC is required.'
app=/usr/local/libexec/mvnxcron-alpine
init=/etc/init.d/mvnxcron
if [[ ! -e $init ]]; then
  echo 'OpenRC service not installed.'
  exit 0
fi
grep -Eq '^# Managed by xcron-alpine-install-root\.sh$' "$init" || die "Not a root-run mvnxcron service: $init"

recorded=''
[[ ! -f $app/root-state ]] || IFS= read -r recorded < "$app/root-state"
if [[ -n $recorded ]]; then
  [[ -z $data_arg || $(realpath -m -- "$data_arg") == "$recorded" ]] || die 'Data directory does not match the installed service.'
  data=$recorded
else
  data=${data_arg:-${MVNXCRON_DATA_DIR:-$HOME/.local/state/mvnxcron}}
fi

rc-service mvnxcron stop || true
if [[ -L /etc/runlevels/default/mvnxcron ]]; then rc-update del mvnxcron default; fi
rm -f "$init"
rm -f "$app/root-state" "$app/run" "$app/state"

if [[ $purge == true ]]; then
  [[ -d $data && $data == /* && $data != / && $(realpath "$data") == "$data" &&
     $(stat -c %u "$data") == 0 && $(stat -c %a "$data") == 700 &&
     -f $data/daemon.lock && $data != "$(realpath "$HOME")" ]] || die "Refusing to purge $data"
  flock -n "$data/daemon.lock" rm -rf -- "$data" || die "Could not purge $data; the daemon may still be running."
else
  printf 'Kept data: %s\n' "$data"
fi

rm -f "$app/mvnxcron"
rmdir "$app" 2>/dev/null || true
echo 'Removed root-run mvnxcron OpenRC service.'
