set -eu

fail() {
    printf 'prepare-release: %s\n' "$*" >&2
    exit 1
}

valid_version() {
    case "$1" in
        ''|*[!0-9.]*) return 1 ;;
    esac
    number='(0|[1-9][0-9]*)'
    printf '%s\n' "$1" | grep -Eq "^$number\\.$number\\.$number\$"
}

remote_git() {
    git -c credential.helper= -c 'credential.helper=!gh auth git-credential' "$@"
}

reserve_tag() {
    series=$1
    marker="gpm release run $2"
    commit=$(git rev-parse HEAD)

    set --
    if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
        set -- --unshallow
    fi
    remote_git fetch "$@" --no-tags --refmap= origin '+refs/heads/main:refs/remotes/origin/main' >&2
    git merge-base --is-ancestor "$commit" refs/remotes/origin/main ||
        fail "Release must build a commit from main history."

    attempt=0
    while [ "$attempt" -lt 5 ]; do
        attempt=$((attempt + 1))

        remote_git fetch --no-tags --refmap= origin "refs/tags/v$series.*:refs/tags/v$series.*" >&2
        patch=0
        latest_tag=
        reserved_tag=
        refs=$(git for-each-ref --format='%(refname:strip=2) %(objecttype) %(contents:subject)' "refs/tags/v$series.*")
        while IFS=' ' read -r tag kind subject; do
            case "$tag" in
                "v$series."*) candidate=${tag##*.} ;;
                *) continue ;;
            esac
            valid_version "${tag#v}" || continue
            if [ "$kind" = tag ] && [ "$subject" = "$marker" ]; then
                [ "$(git rev-parse "refs/tags/$tag^{commit}")" = "$commit" ] ||
                    fail "Reservation $tag points to a different commit."
                reserved_tag=$tag
            fi
            [ "${#candidate}" -le 18 ] || fail "Patch number in $tag is too large."
            if [ -z "$latest_tag" ] || [ "$candidate" -gt "$patch" ]; then
                patch=$candidate
                latest_tag=$tag
            fi
        done <<EOF
$refs
EOF

        if [ -n "$latest_tag" ]; then
            latest_commit=$(git rev-parse "refs/tags/$latest_tag^{commit}")
            if git merge-base --is-ancestor "$latest_commit" "$commit"; then
                :
            else
                [ "$?" -eq 1 ] || fail "Could not check the ancestry of $latest_tag."
                if git merge-base --is-ancestor "$commit" "$latest_commit"; then
                    printf 'prepare-release: Skipping %s; %s already reserves a newer commit.\n' \
                        "$commit" "$latest_tag" >&2
                    return 0
                fi
                fail "Commit $commit does not descend from release tag $latest_tag."
            fi
        fi

        if [ -n "$reserved_tag" ]; then
            stage_version "$reserved_tag"
            printf '%s\n' "$reserved_tag"
            return
        fi

        tag="v$series.$((patch + 1))"
        stage_version "$tag"
        ref="refs/tags/$tag"
        git -c 'user.name=github-actions[bot]' \
            -c 'user.email=41898282+github-actions[bot]@users.noreply.github.com' \
            tag -a "$tag" "$commit" -m "$marker"
        if remote_git push origin "$ref" >&2; then
            printf '%s\n' "$tag"
            return
        fi

        git tag -d "$tag" >&2
        # A concurrent release may have claimed this tag after the fetch.
        claimed=$(remote_git ls-remote --refs origin "$ref")
        [ -n "$claimed" ] || fail "Could not push release tag $tag."
    done
    fail "Could not reserve a unique release tag after five attempts."
}

update_version() {
    awk -v section="$2" -v name="name = \"$package\"" \
        -v before="version = \"$current\"" -v after="version = \"$release\"" '
        NR == FNR {
            if (/^\[/) start = ($0 == section) ? FNR : 0
            if (start && $0 == name) sections[start] = 1
            next
        }
        /^\[/ { target = sections[FNR] }
        target && $0 == before { $0 = after; changes++ }
        { print }
        END { if (changes != 1) exit 1 }
    ' "$1" "$1" || fail "Expected one version entry for $package at $current in $1."
}

stage_version() {
    release=${1#v}
    valid_version "$release" || fail "Expected a stable vMAJOR.MINOR.PATCH release tag."
    update_version Cargo.toml '[package]' > "$work/Cargo.toml"
    update_version Cargo.lock '[[package]]' > "$work/Cargo.lock"
}

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"

package_info=$(awk -F '"' '
    /^\[/ { inside = ($0 == "[package]") }
    inside && /^name = "[A-Za-z0-9_-]+"$/ { name = $2 }
    inside && /^version = "[0-9.]+"$/ { version = $2 }
    END {
        if (!name || !version) exit 1
        print name, version
    }
' Cargo.toml) || fail "Expected a package name and stable version in Cargo.toml."
package=${package_info%% *}
current=${package_info#* }
valid_version "$current" || fail "Expected a stable major.minor.patch in Cargo.toml."

work=$(mktemp -d "${TMPDIR:-/tmp}/gpm-release-version.XXXXXXXX")
trap 'rm -f -- "$work/Cargo.toml" "$work/Cargo.lock"; rmdir -- "$work"' EXIT
trap 'exit 1' HUP INT TERM

case "$#:${1:-}" in
    2:--reserve)
        case "$2" in
            ''|*[!0-9]*) fail "Expected a numeric Actions run ID." ;;
        esac
        tag=$(reserve_tag "${current%.*}" "$2")
        [ -n "$tag" ] || exit 0
        ;;
    1:v*)
        tag=$1
        stage_version "$tag"
        ;;
    *) fail "Usage: sh scripts/prepare-release.sh <vMAJOR.MINOR.PATCH> | --reserve <run-id>" ;;
esac
cat "$work/Cargo.toml" > Cargo.toml
cat "$work/Cargo.lock" > Cargo.lock
printf '%s\n' "$tag"
