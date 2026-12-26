#!/usr/bin/env bash
set -euo pipefail

# Cargo has already built the test. Run it without a route to the internet.
exec sudo unshare --net bash -euc '
    ip link set lo up
    user=$1
    shift
    exec runuser -u "$user" -- env LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a "$@"
' _ "$(id -un)" "$@"
