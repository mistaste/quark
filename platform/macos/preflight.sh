#!/bin/bash
# Read-only; does not install, sign, notarize, or disclose certificate names.
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo 'macOS required' >&2; exit 2; }
echo "macOS $(sw_vers -productVersion) / $(uname -m)"
xcode-select -p
for tool in clang notarytool stapler; do
    if xcrun --find "$tool" >/dev/null 2>&1; then
        printf '%s available\n' "$tool"
    else
        printf '%s unavailable\n' "$tool"
    fi
done
for tool in codesign hdiutil plutil ditto spctl; do
    if command -v "$tool" >/dev/null; then
        printf '%s available\n' "$tool"
    else
        printf '%s unavailable\n' "$tool"
    fi
done
if identities="$(security find-identity -v -p codesigning 2>/dev/null)"; then
    printf '%s\n' "$identities" | awk '/Developer ID Application:/{n++} END{printf "Developer ID Application valid identities: %d\n",n+0}'
else
    echo 'Developer ID Application availability unknown (identity query failed)'
fi
unset identities
df -h /System/Volumes/Data
memory_pressure -Q | tail -1
