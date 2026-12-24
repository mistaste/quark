#!/bin/bash
# Local staging / read-only release gate. Never signs, notarizes, or publishes.
set -euo pipefail
umask 077
die() { printf 'Quark packaging: %s\n' "$*" >&2; exit 2; }
[[ "$(uname -s)" == Darwin ]] || die 'macOS required'
script_dir="$(cd -P -- "$(dirname -- "$0")" && pwd)"
mode="${1:-}"; shift || true
usage() {
    cat >&2 <<'USAGE'
Usage:
  package.sh local <verified-quark-desktop executable> <new-output-directory> [version] [build] [bundle-id] [min-macos]
  package.sh local-fixture <synthetic Mach-O executable> <new-output-directory>
  package.sh prepare-signed <Developer-ID-app> <new-output-directory> <expected-bundle-id>
  package.sh verify-release <signed-and-stapled-dmg> <expected-bundle-id>
Stages a local DMG, or stages an already-signed app for a separate authorized
DMG signing/notary operation. verify-release mounts the supplied DMG read-only
and checks the contained app and outer image; nothing is signed or uploaded.
USAGE
    exit 2
}
valid_bundle_id() {
    [[ "$1" =~ ^[A-Za-z0-9][A-Za-z0-9-]*(\.[A-Za-z0-9][A-Za-z0-9-]*)+$ ]]
}
# Resolve the existing parent; reject existing final name (including dangling
# symlink). Atomic mkdir is the no-overwrite reservation for this output.
new_output() {
    local requested="$1" dir name
    [[ "$requested" != */ ]] || die 'output must name a new directory'
    [[ "$requested" != *$'\n'* ]] || die 'newline in output directory'
    dir="$(cd -P -- "$(dirname -- "$requested")" && pwd)" || die 'output parent missing'
    name="$(basename -- "$requested")"
    [[ -n "$name" && "$name" != . && "$name" != .. ]] || die 'invalid output directory'
    OUT="$dir/$name"
    [[ ! -e "$OUT" && ! -L "$OUT" ]] || die 'output already exists'
    mkdir -m 700 "$OUT" || die 'cannot reserve output directory'
    mkdir -m 700 "$OUT/payload"
}
real_existing() {
    local path="$1" dir
    [[ "$path" != */ ]] || die 'input must not have trailing slash'
    [[ ! -L "$path" ]] || die 'input must not be a final symlink'
    dir="$(cd -P -- "$(dirname -- "$path")" && pwd)" || die 'input parent missing'
    printf '%s/%s\n' "$dir" "$(basename -- "$path")"
}
# Local developer provenance is an integrity check against a review artifact,
# not a cryptographic identity or a signed release attestation.
sha256_file() {
    shasum -a 256 "$1" | cut -d ' ' -f 1
}
verify_dev_artifact() {
    local binary="$1" dir manifest info claimed target actual_archs expected_arch links repo candidate merged
    [[ "$(basename -- "$binary")" == quark-desktop ]] || die 'expected quark-desktop, not the CLI quark or probe'
    dir="$(dirname -- "$binary")"
    manifest="$dir/SHA256SUMS"
    info="$dir/BUILD-INFO.txt"
    [[ -f "$manifest" && ! -L "$manifest" && -f "$info" && ! -L "$info" ]] || die 'verified developer artifact metadata missing'
    claimed="$(awk '$2 == "quark-desktop" { print $1 }' "$manifest")"
    [[ "$claimed" =~ ^[a-f0-9]{64}$ ]] || die 'missing or ambiguous desktop digest'
    [[ "$(sha256_file "$binary")" == "$claimed" ]] || die 'desktop digest mismatch'
    candidate="$(sed -n 's/^Verified candidate: //p' "$info")"
    merged="$(sed -n 's/^Merged main (equal tree): //p' "$info")"
    [[ "$candidate" =~ ^[a-f0-9]{40}$ ]] || die 'missing or ambiguous verified candidate'
    repo="$(git -C "$script_dir" rev-parse --show-toplevel)" || die 'Quark repository required'
    git -C "$repo" cat-file -e "$candidate^{commit}" || die 'verified candidate not in local Quark history'
    if [[ -n "$merged" ]]; then
        [[ "$merged" =~ ^[a-f0-9]{40}$ ]] || die 'invalid merged revision'
        [[ "$(git -C "$repo" rev-parse "$candidate^{tree}")" == "$(git -C "$repo" rev-parse "$merged^{tree}")" ]] || die 'recorded merged revision has a different tree'
        git -C "$repo" merge-base --is-ancestor "$candidate" "$merged" || die 'recorded merge does not contain candidate'
    fi
    target="$(sed -n 's/^Target: \([a-z0-9_]*-apple-darwin\)\..*$/\1/p' "$info")"
    case "$target" in
        aarch64-apple-darwin) expected_arch=arm64 ;;
        x86_64-apple-darwin) expected_arch=x86_64 ;;
        *) die 'unrecognized or ambiguous developer artifact target' ;;
    esac
    actual_archs="$(lipo -archs "$binary")" || die 'could not verify binary architecture'
    [[ "$actual_archs" == "$expected_arch" ]] || die 'binary architecture differs from review metadata'
    # A normal CLI does not link these GUI frameworks. This is a sanity gate,
    # not proof that an arbitrary Mach-O is authentic Quark.
    links="$(otool -L "$binary")" || die 'could not inspect Mach-O dependencies'
    grep -Eq '^[[:space:]]+/System/Library/Frameworks/AppKit\.framework/' <<<"$links" &&
      grep -Eq '^[[:space:]]+/System/Library/Frameworks/Metal\.framework/' <<<"$links" || die 'desktop GUI frameworks missing'
    DEV_DIGEST="$claimed"
    DEV_CANDIDATE="$candidate"
    DEV_MERGED="$merged"
    DEV_TARGET="$target"
}
minimum_not_below_binary() {
    local binary="$1" requested="$2" linked
    linked="$(vtool -show-build "$binary" | awk '$1 == "minos" { print $2 }')"
    [[ "$linked" =~ ^[0-9]+(\.[0-9]+){1,2}$ ]] || die 'could not determine single macOS linked minimum'
    awk -v current="$requested" -v required="$linked" 'BEGIN { split(current,a,"."); split(required,b,"."); for(i=1;i<=3;i++){if(a[i]+0>b[i]+0)exit 0; if(a[i]+0<b[i]+0)exit 1} exit 0 }' || die 'bundle minimum is below binary linked minimum'
}
check_bundle_id() {
    local app="$1" expected="$2" actual
    [[ -d "$app" && ! -L "$app" && -f "$app/Contents/Info.plist" && ! -L "$app/Contents/Info.plist" ]] || die 'invalid app bundle'
    plutil -lint "$app/Contents/Info.plist" >/dev/null
    actual="$(plutil -extract CFBundleIdentifier raw -o - "$app/Contents/Info.plist")"
    [[ "$actual" == "$expected" ]] || die 'bundle identifier does not match expected'
}
check_developer_id() {
    local item="$1" metadata
    # Keep identifying metadata in process memory, not logs. The chain and
    # secure timestamp must be present, and actual verification must succeed.
    metadata="$(codesign -d --verbose=4 "$item" 2>&1)" || die 'missing code signature'
    grep -q '^Authority=Developer ID Application:' <<<"$metadata" || die 'Developer ID Application signature required'
    codesign --verify --strict -R='anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' "$item" >/dev/null 2>&1 || die 'Apple Developer ID requirement not satisfied'
    grep -q '^Timestamp=' <<<"$metadata" || die 'secure timestamp missing'
    unset metadata
}
check_signed_app() {
    local app="$1" expected="$2" metadata
    check_bundle_id "$app" "$expected"
    codesign --verify --deep --strict "$app" >/dev/null 2>&1 || die 'invalid nested/app signature'
    check_developer_id "$app"
    metadata="$(codesign -d --verbose=4 "$app" 2>&1)" || die 'cannot read app signature'
    grep -Eq '^CodeDirectory .*flags=.*\(.*runtime.*\)' <<<"$metadata" || die 'hardened runtime missing'
    unset metadata
}
make_dmg() {
    local file="$1"
    ln -s /Applications "$OUT/payload/Applications"
    hdiutil create -quiet -volname Quark -srcfolder "$OUT/payload" -format UDZO "$OUT/$file"
    hdiutil verify "$OUT/$file" >/dev/null
    printf 'Created local artifact: %s\n' "$OUT/$file"
}
case "$mode" in
local|local-fixture)
    if [[ "$mode" == local-fixture ]]; then
        [[ "$#" -eq 2 ]] || usage
    else
        [[ "$#" -ge 2 && "$#" -le 6 ]] || usage
    fi
    binary="$(real_existing "$1")"
    [[ -f "$binary" && -x "$binary" && ! -L "$binary" ]] || die 'expected executable regular input'
    file -b "$binary" | grep -q 'Mach-O' || die 'expected Mach-O input'
    version="${3:-0.1.0}"; build="${4:-1}"; bundle_id="${5:-org.example.quark.local}"; min="${6:-$(sw_vers -productVersion)}"
    if [[ "$mode" == local ]]; then
        verify_dev_artifact "$binary"
    else
        bundle_id=org.quark.fixture
    fi
    [[ "$version" =~ ^[0-9]+(\.[0-9]+){0,2}$ && "$build" =~ ^[0-9]+(\.[0-9]+){0,2}$ && "$min" =~ ^[0-9]+(\.[0-9]+){1,2}$ ]] || die 'invalid version'
    valid_bundle_id "$bundle_id" || die 'invalid bundle-id'
    minimum_not_below_binary "$binary" "$min"
    new_output "$2"
    app="$OUT/payload/Quark.app"
    mkdir -p "$app/Contents/MacOS"
    install -m 755 "$binary" "$app/Contents/MacOS/Quark"
    cp "$script_dir/Info.plist" "$app/Contents/Info.plist"
    plutil -replace CFBundleIdentifier -string "$bundle_id" "$app/Contents/Info.plist"
    plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
    plutil -replace CFBundleVersion -string "$build" "$app/Contents/Info.plist"
    plutil -replace LSMinimumSystemVersion -string "$min" "$app/Contents/Info.plist"
    if [[ "$mode" == local-fixture ]]; then
        plutil -replace CFBundleDisplayName -string 'Quark Fixture' "$app/Contents/Info.plist"
        plutil -replace CFBundleName -string 'Quark Fixture' "$app/Contents/Info.plist"
    else
        [[ "$(sha256_file "$app/Contents/MacOS/Quark")" == "$DEV_DIGEST" ]] || die 'staged desktop digest mismatch'
        printf '%s\n' 'Local developer verification record; not release attestation.' \
            "Verified candidate: $DEV_CANDIDATE" "Merged main (equal tree): $DEV_MERGED" \
            "Target: $DEV_TARGET." "Desktop SHA-256: $DEV_DIGEST" > "$OUT/BUILD-INFO.txt"
    fi
    check_bundle_id "$app" "$bundle_id"
    plist="$app/Contents/Info.plist"
    [[ "$(plutil -extract CFBundleExecutable raw -o - "$plist")" == Quark &&
       "$(plutil -extract CFBundlePackageType raw -o - "$plist")" == APPL &&
       "$(plutil -extract CFBundleShortVersionString raw -o - "$plist")" == "$version" &&
       "$(plutil -extract CFBundleVersion raw -o - "$plist")" == "$build" &&
       "$(plutil -extract LSMinimumSystemVersion raw -o - "$plist")" == "$min" &&
       "$(plutil -extract CFBundleDocumentTypes.0.LSItemContentTypes.0 raw -o - "$plist")" == public.zip-archive &&
       "$(plutil -extract CFBundleDocumentTypes.0.CFBundleTypeRole raw -o - "$plist")" == Viewer &&
       "$(plutil -extract CFBundleDocumentTypes.0.LSHandlerRank raw -o - "$plist")" == Alternate ]] || die 'staged app metadata mismatch'
    if plutil -extract NSServices xml1 -o - "$plist" >/dev/null 2>&1; then
        die 'unimplemented Finder service registered'
    fi
    if [[ "$mode" == local ]]; then
        make_dmg Quark-local.dmg
        (cd "$OUT"; shasum -a 256 Quark-local.dmg > SHA256SUMS)
    else
        make_dmg Quark-fixture.dmg
    fi
    echo 'LOCAL ONLY — not verified for distribution or minimum-OS compatibility (compiler ad-hoc signature may exist).'
    ;;
prepare-signed)
    [[ "$#" -eq 3 ]] || usage
    app="$(real_existing "$1")"
    [[ "$app" == *.app ]] || die 'expected .app input'
    [[ "$3" != org.example.* ]] && valid_bundle_id "$3" || die 'expected production bundle-id, not placeholder'
    check_signed_app "$app" "$3"
    new_output "$2"
    ditto "$app" "$OUT/payload/Quark.app"
    check_signed_app "$OUT/payload/Quark.app" "$3"
    make_dmg Quark-pre-notarization.dmg
    echo 'NOT A RELEASE: outer image still needs explicitly authorized signing, notarization and stapling.'
    ;;
verify-release)
    [[ "$#" -eq 2 ]] || usage
    dmg="$(real_existing "$1")"
    [[ -f "$dmg" && ! -L "$dmg" && "$dmg" == *.dmg ]] || die 'expected regular .dmg input'
    [[ "$2" != org.example.* ]] && valid_bundle_id "$2" || die 'expected production bundle-id'
    hdiutil verify "$dmg" >/dev/null
    codesign --verify --strict "$dmg" >/dev/null 2>&1 || die 'invalid outer signature'
    check_developer_id "$dmg"
    xcrun stapler validate "$dmg" >/dev/null || die 'outer notarization ticket invalid/missing'
    spctl --assess --type open --context context:primary-signature "$dmg" >/dev/null 2>&1 || die 'Gatekeeper rejects DMG'
    mounted="$(mktemp -d "${TMPDIR:-/tmp}/quark-verify.XXXXXXXX")"
    did_mount=0
    clean_mount() {
        if [[ "$did_mount" == 1 ]]; then
            hdiutil detach "$mounted" >/dev/null || { echo 'Detachment failed; verify mount manually' >&2; return 1; }
        fi
        rmdir -- "$mounted"
    }
    trap clean_mount EXIT
    hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mounted" "$dmg" >/dev/null
    did_mount=1
    app="$mounted/Quark.app"
    check_signed_app "$app" "$2"
    spctl --assess --type execute "$app" >/dev/null 2>&1 || die 'Gatekeeper rejects app'
    echo 'Signature, outer ticket, mounted bundle and Gatekeeper checks passed; clean-machine launch still required.'
    ;;
*) usage ;;
esac
