set -eu

fail() {
    printf 'package-release: %s\n' "$*" >&2
    exit 1
}

sign=false
if [ "${1:-}" = --signed ]; then
    sign=true
    shift
fi
[ "$#" -le 1 ] || fail "Usage: sh scripts/package-release.sh [--signed] [expected-tag]"
[ "$(uname -s)" = Darwin ] || fail "Run this script on macOS."

if "$sign"; then
    : "${APPLE_APPLICATION_IDENTITY:?Set the Developer ID Application identity}"
    : "${APPLE_INSTALLER_IDENTITY:?Set the Developer ID Installer identity}"
    : "${APPLE_ID:?Set the Apple ID for notarization}"
    : "${APPLE_APP_PASSWORD:?Set the app-specific password for notarization}"
    : "${APPLE_TEAM_ID:?Set the Apple Developer team ID}"
fi

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"

arm=aarch64-apple-darwin
intel=x86_64-apple-darwin
for target in "$arm" "$intel"; do
    libdir=$(rustc --print target-libdir --target "$target")
    [ -d "$libdir" ] || fail "Missing Rust target $target. With rustup, run: rustup target add $arm $intel"
done
cargo build --locked --release --bin gpm --target "$arm" --target "$intel" --target-dir "$root/target"

mkdir -p "$root/dist"
work=$(mktemp -d "$root/dist/.gpm-package.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
trap 'exit 1' HUP INT TERM

umask 022
payload="$work/payload"
mkdir -p "$payload/usr/local/bin"
binary="$payload/usr/local/bin/gpm"
lipo -create "$root/target/$arm/release/gpm" "$root/target/$intel/release/gpm" -output "$binary"

lipo "$binary" -verify_arch arm64 x86_64 || fail "Expected both arm64 and x86_64 slices."
chmod 755 "$binary"

reported=$("$binary" --version)
case "$reported" in
    'gpm '*) version=${reported#gpm } ;;
    *) fail "Could not read the built gpm version." ;;
esac
case "$version" in
    ''|*[!0-9A-Za-z.+-]*) fail "Invalid version in the built executable." ;;
esac
tag="v$version"
if [ "$#" -eq 1 ] && [ "$1" != "$tag" ]; then
    fail "Release tag $1 does not match the binary version ($tag)."
fi

release="gpm-$tag-universal-apple-darwin"
archive="$release.zip"
if "$sign"; then
    codesign --force --options runtime --timestamp --sign "$APPLE_APPLICATION_IDENTITY" "$binary"
    codesign --verify --strict --all-architectures "$binary"
fi

/usr/bin/ditto -c -k "$binary" "$work/$archive"

set -- "$archive"
if "$sign"; then
    package="$release.pkg"
    mkdir -p "$payload/private/etc/paths.d"
    printf '%s\n' /usr/local/bin > "$payload/private/etc/paths.d/gpm"
    chmod 644 "$payload/private/etc/paths.d/gpm"
    pkgbuild --root "$payload" --identifier org.gitprofilemanager.gpm --version "$version" \
        --install-location / --ownership recommended "$work/component.pkg"
    productbuild --sign "$APPLE_INSTALLER_IDENTITY" --package "$work/component.pkg" "$work/$package"

    for asset in "$package" "$archive"; do
        result="$work/notarization.json"
        xcrun notarytool submit "$work/$asset" --wait --output-format json \
            --apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" --team-id "$APPLE_TEAM_ID" > "$result"
        status=$(plutil -extract status raw -o - "$result")
        if [ "$status" != Accepted ]; then
            submission=$(plutil -extract id raw -o - "$result")
            fail "Notarization for $asset returned $status. Submission ID: $submission"
        fi
    done
    xcrun stapler staple "$work/$package"
    xcrun stapler validate "$work/$package"
    set -- "$@" "$package"
else
    printf '%s\n' 'Portable ZIP only: the binary is not Apple Developer ID-signed or notarized.'
fi

(
    cd "$work"
    for asset in "$@"; do
        shasum -a 256 "$asset" > "$asset.sha256"
        mv -f "$asset" "$asset.sha256" "$root/dist/"
        printf 'Created dist/%s and its SHA-256 checksum.\n' "$asset"
    done
)
