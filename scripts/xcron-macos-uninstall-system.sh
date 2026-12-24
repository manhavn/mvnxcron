#!/bin/bash
set -eu
exec /bin/bash "$(dirname "$0")/xcron-macos.sh" uninstall system "$@"
