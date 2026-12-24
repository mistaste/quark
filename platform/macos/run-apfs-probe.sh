#!/bin/bash
set -euo pipefail
umask 077
[[ "$(uname -s)" == Darwin ]] || { echo 'macOS required' >&2; exit 2; }
here="$(cd -P -- "$(dirname -- "$0")" && pwd)"
# Caller can select a verified existing APFS directory on target volume; tests
# create only one private child. Resolve symlinks in parent, then pass actual path.
parent="$(cd -P -- "${1:-${TMPDIR:-/tmp}}" && pwd)"
owned="$(mktemp -d "$parent/quark-apfs-probe.XXXXXXXX")"
cleanup() {
    # Only an explicitly allocated fixture path, never the parent.
    [[ "$owned" == "$parent"/quark-apfs-probe.* && -d "$owned" && ! -L "$owned" ]] || return 1
    rm -rf -- "$owned"
}
trap cleanup EXIT
mkdir -m 700 "$owned/fixture"
xcrun clang -std=c11 -Wall -Wextra -Werror "$here/apfs_probe.c" -o "$owned/probe"
"$owned/probe" "$owned/fixture"
