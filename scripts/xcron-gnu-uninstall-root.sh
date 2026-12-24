#!/usr/bin/env bash
set -euo pipefail
umask 077

usage() {
  cat <<'EOF'
Usage: xcron-gnu-uninstall-root.sh [--data-dir DIR] [--purge]

Stop and remove the root-run mvnxcron systemd service. --purge also removes
its state directory. Run as root.
EOF
}

die() { echo "Error: $*" >&2; exit 1; }
data_arg=''
purge=false
while (($#)); do
  case $1 in
    -h|--help) usage; exit 0 ;;
    --data-dir)
      [[ -n ${2:-} ]] || die 'Missing value for --data-dir'
      data_arg=$2
      shift 2 ;;
    --purge) purge=true; shift ;;
    *) die "Unknown option: $1 (see --help)" ;;
  esac
done

((EUID == 0)) || die 'Run as root on Linux with systemd.'
command -v systemctl >/dev/null 2>&1 || die 'systemd is required.'
root_home=$(getent passwd 0 | cut -d: -f6 || true)
[[ $root_home == /* ]] || root_home=/root

app=/usr/local/libexec/mvnxcron
unit=/etc/systemd/system/mvnxcron.service
if [[ ! -e $unit ]]; then
  echo 'systemd service not installed.'
  exit 0
fi
grep -q '^# Managed by xcron-gnu-install-root\.sh$' "$unit" ||
  die "Not a root-run mvnxcron service: $unit"

recorded=''
[[ ! -f $app/root-state ]] || IFS= read -r recorded < "$app/root-state"
if [[ -n $recorded ]]; then
  [[ -z $data_arg || $(realpath -m -- "$data_arg") == "$recorded" ]] ||
    die 'Data directory does not match the installed service.'
  data=$recorded
else
  data=${data_arg:-${MVNXCRON_DATA_DIR:-$root_home/.local/state/mvnxcron}}
fi

systemctl stop mvnxcron.service >/dev/null 2>&1 || true
if systemctl is-active --quiet mvnxcron.service 2>/dev/null; then
  die 'mvnxcron.service is still active.'
fi
if systemctl is-enabled --quiet mvnxcron.service 2>/dev/null; then
  systemctl disable mvnxcron.service >/dev/null 2>&1 || true
fi
rm -f "$unit"
systemctl daemon-reload || true
rm -f "$app/root-state" "$app/run" "$app/state"

if [[ $purge == true ]]; then
  [[ -d $data && $data == /* && $data != / && $(realpath "$data") == "$data" &&
     $(stat -c %u "$data") == 0 && $(stat -c %a "$data") == 700 &&
     -f $data/daemon.lock && $data != "$(realpath "$root_home")" ]] ||
    die "Refusing to purge $data"
  flock -n "$data/daemon.lock" rm -rf -- "$data" ||
    die "Could not purge $data; the daemon may still be running."
else
  printf 'Kept data: %s\n' "$data"
fi

rm -f "$app/mvnxcron"
rmdir "$app" 2>/dev/null || true
echo 'Removed root-run mvnxcron systemd service.'
