#!/bin/sh
# Called by the Unix system installers and embedded in the CLI for --system --purge.
# Only root's record can authorize deletion. A UID can be recycled, so also match
# the unique ID assigned to the local account when it was created.
set -eu
umask 077
PATH=/usr/sbin:/usr/bin:/sbin:/bin
record=/etc/mvnxcron-system-account
action=$1
data=$2
created=${3:-}
created_gid=${4:-}

keep() { echo "Keeping service account: $*" >&2; exit 0; }
[ "$(id -u)" = 0 ] || { echo 'System account management requires root.' >&2; exit 1; }
case $action in
  register) data=$(cd -P "$data" && pwd -P) ;;
  check) ;;
  purge) [ ! -e "$data" ] || keep 'data directory still exists.' ;;
  *) exit 2 ;;
esac
os=$(uname -s)
if [ -z "$created" ]; then
  [ -e "$record" ] || exit 0
  [ -f "$record" ] && [ ! -L "$record" ] || keep 'invalid account record.'
  case $os in
    Darwin) mode=$(stat -f '%u:%Lp' "$record") ;;
    Linux) mode=$(stat -c '%u:%a' "$record") ;;
    *) exit 1 ;;
  esac
  [ "$mode" = 0:600 ] || keep 'untrusted account record.'
  # Older records have three lines and prove account ownership only.
  {
    IFS= read -r uid && IFS= read -r tag && IFS= read -r registered || keep 'incomplete account record.'
    IFS= read -r created_gid || created_gid=''
  } < "$record"
  if [ "$action" != register ] && [ "$registered" != "$data" ]; then
    keep 'the registered data directory does not match.'
  fi
else
  [ "$action" = register ] || exit 2
  uid=$(id -u mvnxcron)
  tag=$created
fi
case $uid in ''|0|*[!0-9]*) keep 'invalid service UID.' ;; esac
[ "${#tag}" = 36 ] || keep 'invalid creation ID.'
case $os in
  Darwin)
    account=/Users/mvnxcron
    [ "$(dscl . -read "$account" GeneratedUID)" = "GeneratedUID: $tag" ] &&
      [ "$(dscl . -read "$account" UniqueID)" = "UniqueID: $uid" ] &&
      [ "$(dscl . -read "$account" UserShell)" = 'UserShell: /usr/bin/false' ] || keep 'local account changed.' ;;
  Linux)
    # Check the local passwd file, not a same-named directory service user.
    awk -F: -v uid="$uid" -v tag="mvnxcron-$tag" '
      $1 == "mvnxcron" && $3 == uid && $5 == tag && $6 == "/var/lib/mvnxcron" && $7 ~ /\/nologin$/ { match_found=1 }
      END { exit !match_found }' /etc/passwd || keep 'local account changed.' ;;
  *) exit 1 ;;
esac

if [ "$action" = register ]; then
  tmp=$(mktemp "$record.XXXXXX")
  trap 'rm -f "$tmp"' EXIT
  printf '%s\n' "$uid" "$tag" "$data" > "$tmp"
  if [ -n "$created_gid" ]; then printf '%s\n' "$created_gid" >> "$tmp"; fi
  mv -f "$tmp" "$record"
  exit 0
fi

# Check both primary and supplementary membership. Never infer group ownership
# from a matching name or the account's primary GID alone.
private_group() {
  case $created_gid in ''|0|*[!0-9]*) return 1 ;; esac
  awk -F: -v gid="$created_gid" -v member="$1" '
    $1 == "mvnxcron" && $3 == gid && $4 == member { found=1 }
    END { exit !found }' /etc/group || return 1
  awk -F: -v gid="$created_gid" -v member="$1" '
    $4 == gid && $1 != member { shared=1 }
    $1 == member && $4 != gid { changed=1 }
    END { exit (shared || changed) }' /etc/passwd || return 1
  if [ -f /etc/gshadow ]; then
    awk -F: -v member="$1" '
      $1 == "mvnxcron" && ($3 != "" || ($4 != "" && $4 != member)) { exit 1 }
    ' /etc/gshadow || return 1
  fi
}

if [ "$os" = Darwin ]; then
  [ "$action" = purge ] || exit 0
  dscl . -delete "$account"
else
  # BusyBox deluser and shadow userdel can also delete the same-named group.
  # When it must survive, rename only our account before removing it.
  login=mvnxcron
  remove_group=false
  if private_group mvnxcron; then
    remove_group=true
  elif getent group mvnxcron >/dev/null; then
    if [ "$action" = check ] && [ -f /etc/alpine-release ] && ! command -v usermod >/dev/null; then
      echo 'Installing shadow to preserve the existing or shared group.'
      apk add --no-cache shadow
    fi
    command -v usermod >/dev/null || {
      echo 'Preserving the existing or shared group requires usermod.' >&2
      exit 1
    }
    login=mvnx-purge-${tag%%-*}
    if getent passwd "$login" >/dev/null || getent group "$login" >/dev/null; then
      echo "Cannot safely rename the service account: $login already exists." >&2
      exit 1
    fi
  fi
  [ "$action" = purge ] || exit 0
  if [ "$login" != mvnxcron ]; then usermod -l "$login" mvnxcron; fi
  if command -v userdel >/dev/null; then delete_user=userdel; else delete_user=deluser; fi
  if ! "$delete_user" "$login"; then
    if [ "$login" != mvnxcron ]; then usermod -l mvnxcron "$login"; fi
    exit 1
  fi
  if "$remove_group"; then
    # Some distributions disable automatic private group removal.
    if private_group ''; then
      if [ -f /etc/alpine-release ]; then delgroup mvnxcron; else groupdel mvnxcron; fi
    fi
    if ! getent group mvnxcron >/dev/null; then
      echo 'Removed the installer-created mvnxcron group.'
    fi
  fi
  # Do not recursively remove a home, shared files, or an external database.
  home=/var/lib/mvnxcron
  if [ ! -L "$home" ] && [ ! -L "$home/.local" ]; then
    rmdir "$home/.local/state" "$home/.local" "$home" 2>/dev/null || :
  fi
fi
rm -f "$record"
echo 'Removed the installer-created mvnxcron account.'
