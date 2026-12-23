#!/bin/sh
set -eu
exec "$(dirname "$(realpath "$0")")/xcron-alpine-install.sh" uninstall "$@"
