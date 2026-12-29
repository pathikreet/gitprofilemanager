#!/bin/sh
set -eu

fail() {
    printf 'package-release: %s\n' "$*" >&2
    exit 1
}

usage() {
    fail "Usage: sh scripts/package-release.sh [--signed] [expected-tag] | --target <linux-triple> [expected-tag]"
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1"
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1"
    else
        fail "Missing required tool: sha256sum or shasum."
    fi
}

read_version() {
    reported=$("$1" --version) || fail "The built gpm binary failed to run."
    case "$reported" in
        'gpm '*) version=${reported#gpm } ;;
        *) fail "Could not read the built gpm version." ;;
    esac
    case "$version" in
        ''|*[!0-9A-Za-z.+-]*) fail "Invalid version in the built executable." ;;
    esac
}

sign=false
target=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --signed)
            sign=true
            shift
            ;;
        --target)
            [ "$#" -ge 2 ] || usage
            target=$2
            shift 2
            ;;
        --target=*)
            target=${1#--target=}
            [ -n "$target" ] || usage
            shift
            ;;
        --)
            shift
            break
            ;;
        -*)
            usage
            ;;
        *)
            break
            ;;
    esac
done
[ "$#" -le 1 ] || usage
expected_tag=${1:-}

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"

if [ -n "$target" ]; then
    if "$sign"; then
        fail "The --signed flag is only supported for macOS universal releases."
    fi
    case "$target" in
        x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu) ;;
        *) fail "Unsupported target $target. Supported Linux targets: x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu." ;;
    esac

    libdir=$(rustc --print target-libdir --target "$target")
    [ -d "$libdir" ] || fail "Missing Rust target $target. With rustup, run: rustup target add $target"
    cargo build --locked --release --bin gpm --target "$target" --target-dir "$root/target"

    mkdir -p "$root/dist"
    work=$(mktemp -d "$root/dist/.gpm-package.XXXXXXXX")
    trap 'rm -rf -- "$work"' EXIT
    trap 'exit 1' HUP INT TERM

    umask 022
    payload="$work/payload"
    mkdir "$payload"
    binary="$payload/gpm"
    install -m 755 "$root/target/$target/release/gpm" "$binary"

    host_os=$(uname -s)
    host_arch=$(uname -m)
    case "$host_arch" in
        amd64) host_arch=x86_64 ;;
        arm64) host_arch=aarch64 ;;
    esac
    target_arch=${target%%-*}
    if [ "$host_os" = Linux ] && [ "$host_arch" = "$target_arch" ]; then
        read_version "$binary"
    elif [ -n "$expected_tag" ]; then
        case "$expected_tag" in
            v[0-9]*) version=${expected_tag#v} ;;
            *) fail "Expected release tag starting with v, got: $expected_tag" ;;
        esac
        case "$version" in
            ''|*[!0-9A-Za-z.+-]*) fail "Invalid version in expected tag: $expected_tag" ;;
        esac
        printf 'Note: skipped executing cross-compiled %s binary; using expected tag %s.\n' "$target" "$expected_tag" >&2
    else
        fail "Pass expected-tag explicitly when cross-compiling for $target."
    fi

    tag="v$version"
    if [ -n "$expected_tag" ] && [ "$expected_tag" != "$tag" ]; then
        fail "Release tag $expected_tag does not match the binary version ($tag)."
    fi

    release="gpm-$tag-$target"
    archive="$release.tar.gz"
    tar -C "$payload" -czf "$work/$archive" gpm

    (
        cd "$work"
        sha256_file "$archive" > "$archive.sha256"
        mv -f "$archive" "$archive.sha256" "$root/dist/"
        printf 'Created dist/%s and its SHA-256 checksum.\n' "$archive"
    )
    exit 0
fi

[ "$(uname -s)" = Darwin ] || fail "Run macOS packaging on macOS, or pass --target <linux-triple>."

if "$sign"; then
    : "${APPLE_APPLICATION_IDENTITY:?Set the Developer ID Application identity}"
    : "${APPLE_INSTALLER_IDENTITY:?Set the Developer ID Installer identity}"
    : "${APPLE_ID:?Set the Apple ID for notarization}"
    : "${APPLE_APP_PASSWORD:?Set the app-specific password for notarization}"
    : "${APPLE_TEAM_ID:?Set the Apple Developer team ID}"
fi

arm=aarch64-apple-darwin
intel=x86_64-apple-darwin
for arch_target in "$arm" "$intel"; do
    libdir=$(rustc --print target-libdir --target "$arch_target")
    [ -d "$libdir" ] || fail "Missing Rust target $arch_target. With rustup, run: rustup target add $arm $intel"
done
cargo build --locked --release --bin gpm --target "$arm" --target "$intel" --target-dir "$root/target"

mkdir -p "$root/dist"
work=$(mktemp -d "$root/dist/.gpm-package.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
trap 'exit 1' HUP INT TERM

umask 022
payload="$work/payload"
mkdir "$payload"
binary="$payload/gpm"
lipo -create "$root/target/$arm/release/gpm" "$root/target/$intel/release/gpm" -output "$binary"

lipo "$binary" -verify_arch arm64 x86_64 || fail "Expected both arm64 and x86_64 slices."
chmod 755 "$binary"

read_version "$binary"
tag="v$version"
if [ -n "$expected_tag" ] && [ "$expected_tag" != "$tag" ]; then
    fail "Release tag $expected_tag does not match the binary version ($tag)."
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
    pkgbuild --root "$payload" --identifier org.gitprofilemanager.gpm.user --version "$version" \
        --install-location /.local/bin --ownership recommended \
        --scripts "$root/scripts/pkg-scripts" "$work/component.pkg"
    productbuild --distribution "$root/scripts/user-package.xml" --package-path "$work" \
        --resources "$root/scripts/pkg-resources" \
        --sign "$APPLE_INSTALLER_IDENTITY" "$work/$package"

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
        sha256_file "$asset" > "$asset.sha256"
        mv -f "$asset" "$asset.sha256" "$root/dist/"
        printf 'Created dist/%s and its SHA-256 checksum.\n' "$asset"
    done
)
