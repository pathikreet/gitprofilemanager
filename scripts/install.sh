#!/bin/sh
set -eu

fail() {
    printf 'gpm installer: %s\n' "$*" >&2
    exit 1
}

[ "$#" -le 1 ] || fail "Usage: sh install.sh [version]"
[ "$(uname -s)" = Darwin ] || fail "This installer requires macOS."
: "${HOME:?Set HOME to your home directory}"

fetch() {
    curl -fsSL --proto '=https' --proto-redir '=https' "$@"
}

releases='https://github.com/pathikreet/gitprofilemanager/releases'
case "${1:-}" in
    '')
        latest=$(fetch -o /dev/null -w '%{url_effective}' "$releases/latest") ||
            fail "Couldn't find the latest release. See $releases."
        case "$latest" in
            "$releases/tag/"*) tag=${latest#"$releases/tag/"} ;;
            *) fail "No published release found. See $releases." ;;
        esac
        ;;
    v*) tag=$1 ;;
    *) tag="v$1" ;;
esac
case "$tag" in
    *[!0-9A-Za-z.+-]*) fail "Invalid release version: $tag" ;;
    v[0-9]*) ;;
    *) fail "Invalid release version: $tag" ;;
esac

archive="gpm-${tag}-universal-apple-darwin.zip"
download="$releases/download/$tag"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/gpm-install.XXXXXXXX")
trap 'rm -f -- "$scratch/$archive" "$scratch/$archive.sha256" "$scratch/gpm"; rmdir -- "$scratch"' EXIT
trap 'exit 1' HUP INT TERM
cd "$scratch"

fetch --fail-early -O "$download/$archive" -O "$download/$archive.sha256" ||
    fail "Couldn't download the ZIP and checksum for $tag. See $releases."
expected=$(cat "$archive.sha256")
actual=$(shasum -a 256 "$archive")
[ "$actual" = "$expected" ] || fail "SHA-256 verification failed for $archive."
unzip -q "$archive" gpm

reported=$(./gpm --version) || fail "The downloaded binary could not run on this Mac."
[ "$reported" = "gpm ${tag#v}" ] || fail "The binary version does not match $tag."
bin_dir="$HOME/.local/bin"

[ ! -d "$bin_dir/gpm" ] || fail "Can't install over the directory $bin_dir/gpm."
mkdir -p "$bin_dir"
install -m 755 gpm "$bin_dir/gpm"
printf 'Installed %s at %s\n' "$reported" "$bin_dir/gpm"
case ":${PATH:-}:" in
    *":$bin_dir:"*) ;;
    *) printf 'Add %s to your PATH to run gpm by name.\n' "$bin_dir" ;;
esac
