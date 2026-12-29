#!/bin/sh
set -eu

fail() {
    printf 'gpm installer: %s\n' "$*" >&2
    exit 1
}

require_cmd() {
    command -v "$1" >/dev/null 2>&1 || fail "Missing required tool: $1."
}

[ "$#" -le 1 ] || fail "Usage: sh install.sh [version]"
: "${HOME:?Set HOME to your home directory}"

os=$(uname -s)
is_wsl=false
case "$os" in
    Darwin)
        target='universal-apple-darwin'
        archive_ext='zip'
        platform_label='this Mac'
        ;;
    Linux)
        arch=$(uname -m)
        case "$arch" in
            x86_64|amd64) target='x86_64-unknown-linux-gnu' ;;
            aarch64|arm64) target='aarch64-unknown-linux-gnu' ;;
            *) fail "Unsupported Linux architecture: $arch. Supported architectures: x86_64, aarch64." ;;
        esac
        archive_ext='tar.gz'
        if [ -n "${WSL_DISTRO_NAME:-}" ] || { [ -r /proc/version ] && grep -qiE 'microsoft|wsl' /proc/version; }; then
            is_wsl=true
            platform_label='this WSL environment'
        else
            platform_label='this Linux system'
        fi
        has_glibc=unknown
        if command -v ldd >/dev/null 2>&1; then
            ldd_out=$(ldd --version 2>&1 || true)
            case "$ldd_out" in
                *musl*|*MUSL*) has_glibc=false ;;
                *GLIBC*|*'GNU libc'*|*'GNU C Library'*) has_glibc=true ;;
            esac
        fi
        if [ "$has_glibc" = unknown ]; then
            case "$target" in
                x86_64-unknown-linux-gnu)
                    if [ -e /lib64/ld-linux-x86-64.so.2 ] ||
                        [ -e /lib/x86_64-linux-gnu/ld-linux-x86-64.so.2 ] ||
                        [ -e /lib/ld-linux-x86-64.so.2 ]; then
                        has_glibc=true
                    else
                        has_glibc=false
                    fi
                    ;;
                aarch64-unknown-linux-gnu)
                    if [ -e /lib/ld-linux-aarch64.so.1 ] ||
                        [ -e /lib/aarch64-linux-gnu/ld-linux-aarch64.so.1 ] ||
                        [ -e /lib64/ld-linux-aarch64.so.1 ]; then
                        has_glibc=true
                    else
                        has_glibc=false
                    fi
                    ;;
            esac
        fi
        if [ "$has_glibc" = false ]; then
            fail "Prebuilt Linux gpm binaries ($target) require glibc (such as Ubuntu, Debian, Fedora, or Arch). musl-based distributions such as Alpine are not currently supported; use a glibc-based distribution or build from source with 'cargo install --path . --locked'."
        fi
        ;;
    *) fail "This installer supports macOS and Linux (including WSL)." ;;
esac

require_cmd curl
require_cmd mktemp
require_cmd install

if [ "$os" = Linux ]; then
    require_cmd tar
    if command -v sha256sum >/dev/null 2>&1; then
        sha256_file() { sha256sum "$1"; }
    elif command -v shasum >/dev/null 2>&1; then
        sha256_file() { shasum -a 256 "$1"; }
    else
        fail "Missing required tool: sha256sum or shasum."
    fi
else
    require_cmd unzip
    if command -v shasum >/dev/null 2>&1; then
        sha256_file() { shasum -a 256 "$1"; }
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256_file() { sha256sum "$1"; }
    else
        fail "Missing required tool: shasum or sha256sum."
    fi
fi

if "$is_wsl"; then
    printf 'Detected WSL; installing Linux gpm (%s) into %s/.local/bin/gpm.\n' "$target" "$HOME"
fi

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

archive="gpm-${tag}-${target}.${archive_ext}"
download="$releases/download/$tag"

caller=$(pwd -P)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/gpm-install.XXXXXXXX")
trap 'rm -f -- "$scratch/$archive" "$scratch/$archive.sha256" "$scratch/gpm"; rmdir -- "$scratch"' EXIT
trap 'exit 1' HUP INT TERM
cd "$scratch"

fetch --fail-early -O "$download/$archive" -O "$download/$archive.sha256" ||
    fail "Couldn't download the archive and checksum for $tag ($target). See $releases."
expected=$(cat "$archive.sha256")
actual=$(sha256_file "$archive")
[ "$actual" = "$expected" ] || fail "SHA-256 verification failed for $archive."

if [ "$os" = Darwin ]; then
    unzip -q "$archive" gpm
else
    tar -xzf "$archive" gpm
fi

reported=$(./gpm --version) || fail "The downloaded binary could not run on $platform_label."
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
        existing_state=no
        if [ -e "$HOME/Library/Application Support/GitProfileManager/manifest.json" ]; then
            existing_state=yes
        elif [ "$os" = Linux ]; then
            case "${XDG_STATE_HOME:-}" in
                /*) xdg_state=$XDG_STATE_HOME ;;
                *) xdg_state="$HOME/.local/state" ;;
            esac
            if [ -e "$xdg_state/gitprofilemanager/manifest.json" ]; then
                existing_state=yes
            fi
        fi
        if command -v gpm >/dev/null 2>&1 ||
            [ -e "$bin_dir/gpm" ] || [ -e /usr/local/bin/gpm ] ||
            [ -n "${GITPROFILEMANAGER_STATE_DIR:-}" ] ||
            [ -e "$HOME/.gitprofilemanager-state-dir" ] ||
            [ -e "$bin_dir/.gitprofilemanager/manifest.json" ] ||
            [ "$existing_state" = yes ] ||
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
