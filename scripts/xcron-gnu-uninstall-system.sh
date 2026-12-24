#!/usr/bin/env bash
set -euo pipefail

SERVICE_USER_ARG=""
DATA_DIR_ARG=""
PURGE=false

usage() {
  cat <<'EOF'
Usage: xcron-gnu-uninstall-system.sh [--service-user USER] [--data-dir DIR] [--purge]

Stop and remove the system-wide mvnxcron systemd service (/etc/systemd/system/mvnxcron.service).

Options:
  --service-user USER   Defaults to the installed account or mvnxcron.
  --data-dir DIR        State directory to purge when --purge is specified.
  --purge               Delete data, the installer-created account and its private installer-created group.
  -h, --help            Show this help message and exit.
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
    --purge)
      PURGE=true
      shift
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
  exec sudo --preserve-env=MVNXCRON_SERVICE_USER,MVNXCRON_DATA_DIR,MVNXCRON_BIN "$0" "${ORIG_ARGS[@]}"
fi

UNIT=/etc/systemd/system/mvnxcron.service
SERVICE_USER="${SERVICE_USER_ARG:-${MVNXCRON_SERVICE_USER:-}}"
if [[ -f $UNIT ]]; then
  installed_user=$(awk -F= '/^User=/{print $2; exit}' "$UNIT")
  SERVICE_USER=${SERVICE_USER:-$installed_user}
  if [[ -z $installed_user || $SERVICE_USER != "$installed_user" ]]; then
    echo 'Error: Service account does not match the installed unit.' >&2
    exit 1
  fi
fi
SERVICE_USER=${SERVICE_USER:-mvnxcron}
if [[ ! $SERVICE_USER =~ ^[a-zA-Z_][a-zA-Z0-9_.-]*$ || $SERVICE_USER == root ]]; then
  echo 'Error: Invalid service account.' >&2
  exit 1
fi

SERVICE_HOME=""
if [ -n "$SERVICE_USER" ] && id "$SERVICE_USER" >/dev/null 2>&1; then
  SERVICE_HOME="$(getent passwd "$SERVICE_USER" | cut -d: -f6 || true)"
fi

DATA_DIR="${DATA_DIR_ARG:-${MVNXCRON_DATA_DIR:-}}"
record=/etc/mvnxcron-system-account
if [[ $PURGE == true && $SERVICE_USER == mvnxcron && -f $record && ! -L $record &&
      $(stat -c '%u:%a' "$record") == 0:600 ]]; then
  mapfile -t managed < "$record"
  if [[ ( ${#managed[@]} == 3 || ${#managed[@]} == 4 ) && ${managed[0]} == "$(id -u mvnxcron)" && ${managed[2]} == /* ]]; then
    DATA_DIR=${DATA_DIR:-${managed[2]}}
    if [[ $DATA_DIR != "${managed[2]}" && ! $DATA_DIR -ef ${managed[2]} ]]; then
      echo 'Error: Data directory does not match the installer record.' >&2
      exit 1
    fi
  fi
fi
if [ -z "$DATA_DIR" ] && [ -n "$SERVICE_HOME" ]; then
  DATA_DIR="$SERVICE_HOME/.local/state/mvnxcron"
fi

if [ "$PURGE" = true ] && [ -z "$DATA_DIR" ]; then
  echo "Error: --purge requires --data-dir <DIR> or a valid --service-user <USER>." >&2
  exit 1
fi

resolve_bin() {
  if [ -n "${MVNXCRON_BIN:-}" ] && [ -x "${MVNXCRON_BIN}" ]; then
    printf '%s\n' "$MVNXCRON_BIN"
    return
  fi
  if [[ $SERVICE_USER != mvnxcron && -n $SERVICE_HOME && -x $SERVICE_HOME/.local/share/mise/shims/mvnxcron ]]; then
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

ARGS=()
if [ -n "$DATA_DIR" ]; then
  ARGS+=(--data-dir "$DATA_DIR")
fi
ARGS+=(uninstall --system --yes)
if [ "$PURGE" = true ]; then
  ARGS+=(--purge)
fi

if [[ $SERVICE_USER != mvnxcron && -n $SERVICE_HOME && -d $SERVICE_HOME/.local/share/mise ]]; then
  MISE_DATA_DIR="$SERVICE_HOME/.local/share/mise" \
  MISE_CONFIG_DIR="$SERVICE_HOME/.config/mise" \
    "$MVNXCRON_BIN_PATH" "${ARGS[@]}"
else
  "$MVNXCRON_BIN_PATH" "${ARGS[@]}"
fi
echo "Done [1] Removed system mvnxcron.service"

if systemctl is-active --quiet mvnxcron.service; then
  echo "Warning: mvnxcron.service is still active" >&2
  exit 1
fi
echo "Done: mvnxcron system service uninstalled (purge=$PURGE)"
