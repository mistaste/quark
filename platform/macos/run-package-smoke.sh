#!/bin/bash
# Only a synthetic Mach-O fixture; never launches Finder or touches user apps.
set -euo pipefail
umask 077
[[ "$(uname -s)" == Darwin ]] || { echo 'macOS required' >&2; exit 2; }
here="$(cd -P -- "$(dirname -- "$0")" && pwd)"
parent="$(cd -P -- "${1:-${TMPDIR:-/tmp}}" && pwd)"
owned="$(mktemp -d "$parent/quark-dmg-smoke.XXXXXXXX")"
mounted=0
cleanup() {
    if [[ "$mounted" == 1 ]]; then
        hdiutil detach "$owned/mount" >/dev/null || { echo "Detach required: $owned/mount" >&2; return 1; }
    fi
    [[ "$owned" == "$parent"/quark-dmg-smoke.* && -d "$owned" && ! -L "$owned" ]] || return 1
    rm -rf -- "$owned"
}
trap cleanup EXIT
checks=0
pass() { checks=$((checks+1)); printf 'PASS %s\n' "$*"; }
check_rejected() {
    local label="$1" expected="$2"; shift 2
    if "$@" >"$owned/rejected.log" 2>&1; then
        echo "FAIL $label: accepted" >&2
        exit 1
    fi
    if ! grep -Eq "$expected" "$owned/rejected.log"; then
        echo "FAIL $label: rejected for unexpected reason" >&2
        cat "$owned/rejected.log" >&2
        exit 1
    fi
    pass "$label"
}
printf '%s\n' '#include <stdio.h>' 'int main(void) { puts("quark-dmg-fixture"); return 0; }' > "$owned/smoke.c"
xcrun clang -Wall -Wextra -Werror "-mmacosx-version-min=$(sw_vers -productVersion)" "$owned/smoke.c" -o "$owned/smoke executable"
"$here/package.sh" local-fixture "$owned/smoke executable" "$owned/new output"
out="$owned/new output"
app="$out/payload/Quark.app"
dmg="$out/Quark-fixture.dmg"
[[ -f "$app/Contents/Info.plist" && -x "$app/Contents/MacOS/Quark" && -f "$dmg" ]]
pass 'local bundle and DMG exist'
[[ "$(plutil -extract CFBundleIdentifier raw -o - "$app/Contents/Info.plist")" == org.quark.fixture ]]
[[ "$(plutil -extract CFBundleVersion raw -o - "$app/Contents/Info.plist")" == 1 ]]
[[ "$(plutil -extract CFBundleDocumentTypes.0.LSItemContentTypes.0 raw -o - "$app/Contents/Info.plist")" == public.zip-archive ]]
[[ "$(plutil -extract CFBundleDocumentTypes.0.LSHandlerRank raw -o - "$app/Contents/Info.plist")" == Alternate ]]
if plutil -extract NSServices xml1 -o - "$app/Contents/Info.plist" >/dev/null 2>&1; then
    echo 'FAIL unimplemented service registered' >&2
    exit 1
fi
[[ "$(plutil -extract CFBundleDisplayName raw -o - "$app/Contents/Info.plist")" == 'Quark Fixture' ]]
pass 'bundle metadata matches ZIP-only alternate handler; no unimplemented service'
check_rejected 'product mode refuses unnamed executable' 'expected quark-desktop' "$here/package.sh" local "$owned/smoke executable" "$owned/wrong-name"
[[ ! -e "$owned/wrong-name" ]]
cp "$owned/smoke executable" "$owned/quark-desktop"
check_rejected 'product mode requires review metadata' 'verified developer artifact metadata missing' "$here/package.sh" local "$owned/quark-desktop" "$owned/no-review"
[[ ! -e "$owned/no-review" ]]
# A normal CLI renamed as the desktop is still not a GUI artifact.
case "$(uname -m)" in arm64) target=aarch64-apple-darwin ;; x86_64) target=x86_64-apple-darwin ;; *) exit 2 ;; esac
revision="$(git -C "$here" rev-parse HEAD)"
printf 'Verified candidate: %s\nTarget: %s. Synthetic fixture only.\n' "$revision" "$target" > "$owned/BUILD-INFO.txt"
printf '%064d  quark-desktop\n' 0 > "$owned/SHA256SUMS"
check_rejected 'product mode rejects incorrect digest' 'desktop digest mismatch' "$here/package.sh" local "$owned/quark-desktop" "$owned/wrong-digest"
[[ ! -e "$owned/wrong-digest" ]]
(cd "$owned"; shasum -a 256 quark-desktop > SHA256SUMS)
check_rejected 'renamed CLI is not accepted as GUI' 'desktop GUI frameworks missing' "$here/package.sh" local "$owned/quark-desktop" "$owned/renamed-cli"
[[ ! -e "$owned/renamed-cli" ]]
cat "$owned/SHA256SUMS" >> "$owned/duplicate-digests"
cat "$owned/duplicate-digests" >> "$owned/SHA256SUMS"
check_rejected 'product mode rejects ambiguous digest' 'missing or ambiguous desktop digest' "$here/package.sh" local "$owned/quark-desktop" "$owned/duplicate-digest"
[[ ! -e "$owned/duplicate-digest" ]]

[[ "$(readlink "$out/payload/Applications")" == /Applications ]]
pass 'Applications link points to expected shortcut'
before="$(shasum -a 256 "$dmg" | cut -d ' ' -f 1)"
check_rejected 'existing output rejected' 'output already exists' "$here/package.sh" local-fixture "$owned/smoke executable" "$out"
[[ "$(shasum -a 256 "$dmg" | cut -d ' ' -f 1)" == "$before" ]]
pass 'existing artifact not changed'
ln -s "$owned/not-created" "$owned/link-output"
check_rejected 'dangling symlink output rejected' 'output already exists' "$here/package.sh" local-fixture "$owned/smoke executable" "$owned/link-output"
[[ -L "$owned/link-output" && ! -e "$owned/not-created" ]]
pass 'dangling symlink destination untouched'
chmod +x "$owned/smoke.c"
check_rejected 'non-Mach-O input rejected' 'expected Mach-O input' "$here/package.sh" local-fixture "$owned/smoke.c" "$owned/not-an-output"
[[ ! -e "$owned/not-an-output" ]]
pass 'invalid input produced no output'
check_rejected 'unsigned app cannot enter signed staging' 'invalid nested/app signature|missing code signature|Developer ID Application signature required' "$here/package.sh" prepare-signed "$app" "$owned/not-signed" org.quark.fixture
[[ ! -e "$owned/not-signed" ]]
pass 'failed release gate produced no output'
check_rejected 'local DMG cannot pass release verification' 'invalid outer signature|missing code signature|Developer ID Application signature required' "$here/package.sh" verify-release "$dmg" org.quark.fixture
mkdir "$owned/mount"
hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$owned/mount" "$dmg" >/dev/null
mounted=1
[[ "$(readlink "$owned/mount/Applications")" == /Applications ]]
[[ "$(plutil -extract CFBundleIdentifier raw -o - "$owned/mount/Quark.app/Contents/Info.plist")" == org.quark.fixture ]]
pass 'read-only mounted payload metadata correct'
[[ "$("$owned/mount/Quark.app/Contents/MacOS/Quark")" == quark-dmg-fixture ]]
pass 'synthetic executable runs from mounted DMG'
hdiutil detach "$owned/mount" >/dev/null
mounted=0
pass 'mounted fixture detached'
if [[ -n "${2:-}" ]]; then
    "$here/package.sh" local "$2" "$owned/product"
    (cd "$owned/product"; shasum -a 256 -c SHA256SUMS)
    cmp "$2" "$owned/product/payload/Quark.app/Contents/MacOS/Quark"
    [[ -f "$owned/product/BUILD-INFO.txt" ]]
    pass 'verified product artifact staged unchanged with review record and image digest'
    check_rejected 'product mode rejects minimum below linked binary' 'bundle minimum is below binary linked minimum' "$here/package.sh" local "$2" "$owned/too-low" 0.1.0 1 org.example.quark.local 1.0
    [[ ! -e "$owned/too-low" ]]
    hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$owned/mount" "$owned/product/Quark-local.dmg" >/dev/null
    mounted=1
    mounted_app="$owned/mount/Quark.app"
    cmp "$2" "$mounted_app/Contents/MacOS/Quark"
    plutil -lint "$mounted_app/Contents/Info.plist" >/dev/null
    [[ "$(plutil -extract CFBundleExecutable raw -o - "$mounted_app/Contents/Info.plist")" == Quark ]]
    [[ "$(plutil -extract CFBundleIdentifier raw -o - "$mounted_app/Contents/Info.plist")" == org.example.quark.local ]]
    [[ "$(plutil -extract LSMinimumSystemVersion raw -o - "$mounted_app/Contents/Info.plist")" == "$(sw_vers -productVersion)" ]]
    [[ "$(readlink "$owned/mount/Applications")" == /Applications ]]
    pass 'read-only mounted real developer image metadata and executable match'
    hdiutil detach "$owned/mount" >/dev/null
    mounted=0
    pass 'real developer image detached without launching or installing app'
fi
printf 'ALL %d LOCAL PACKAGE CHECKS PASSED\n' "$checks"
