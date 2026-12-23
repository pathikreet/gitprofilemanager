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

caller=$(pwd -P)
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

[ ! -d "$bin_dir/gpm" ] && [ ! -L "$bin_dir/gpm" ] ||
    fail "Can't install over a directory or symbolic link at $bin_dir/gpm."

configure_path=false
case ":${PATH-}:" in
    *":$bin_dir:"*) ;;
    *)
        if ./gpm add-to-path --help 2>/dev/null | grep -q -- '--yes'; then
            configure_path=true
            printf 'This install includes adding %s to your shell PATH if needed.\n' "$bin_dir"
        else
            fail "$tag does not support required PATH setup. Add $bin_dir to your shell PATH first or use a newer release."
        fi
        ;;
esac

migrate_install=false
if ./gpm migrate-install --help >/dev/null 2>&1; then
    migrate_install=true
    (cd "$caller" && "$scratch/gpm" state) || fail "No binary was installed."
    printf 'If managed profiles use a different gpm, this install will move their helper references to %s.\n' "$bin_dir/gpm"
else
    (
        cd "$caller"
        global=${GIT_CONFIG_GLOBAL:-"$HOME/.gitconfig"}
        managed=no
        if [ -f "$global" ]; then
            if grep -Fq 'Managed by GitProfileManager.' "$global"; then
                managed=yes
            elif [ "$?" -ne 1 ]; then
                fail "Couldn't inspect the existing Git configuration."
            fi
        fi
        if command -v gpm >/dev/null 2>&1 ||
            [ -e "$bin_dir/gpm" ] || [ -e /usr/local/bin/gpm ] ||
            [ -n "${GITPROFILEMANAGER_STATE_DIR:-}" ] ||
            [ -e "$HOME/.gitprofilemanager-state-dir" ] ||
            [ -e "$bin_dir/.gitprofilemanager/manifest.json" ] ||
            [ -e "$HOME/Library/Application Support/GitProfileManager/manifest.json" ] ||
            [ "$managed" = yes ]; then
            fail "$tag does not support migrating an existing installation. Use a newer release."
        fi
    )
fi
mkdir -p "$bin_dir"
install -m 755 gpm "$bin_dir/gpm"

if "$configure_path"; then
    (cd "$caller" && "$bin_dir/gpm" add-to-path --yes) ||
        fail "The binary was copied, but required PATH setup failed. Resolve the error and rerun the installer."
fi

if "$migrate_install"; then
    (cd "$caller" && "$bin_dir/gpm" migrate-install) ||
        fail "The binary was copied, but profile migration failed. Resolve the error and rerun the installer."
fi
printf 'Installed %s at %s\n' "$reported" "$bin_dir/gpm"
