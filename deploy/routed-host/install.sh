#!/bin/sh
# Install the Belltower Linux release under the current user's account.
set -eu

# The release workflow sets this to the archive's Git tag. A checkout uses latest.
release_tag=''

fail() { printf '%s\n' "Belltower: $*" >&2; exit 1; }

download() {
    curl --proto '=https' --proto-redir '=https' --tlsv1.2 --fail --silent \
        --show-error --location --retry 3 --output "$2" "$1"
}

payload_sums() (
    cd "$1" || exit 1
    for exe in belltower bt-server bt-tui bt-record belltower-host/hostctl; do
        [ -f "$exe" ] && [ -x "$exe" ] || exit 1
    done
    [ -s belltower-host/runtime.json ] && [ -s belltower-host/runtime.tar.gz ] || exit 1
    sha256sum belltower bt-server bt-tui bt-record belltower-host/hostctl \
        belltower-host/runtime.json belltower-host/runtime.tar.gz
)

intact() {
    [ -f "$1/.payload.sha256" ] &&
        payload_sums "$1" >"$stage/check" 2>/dev/null &&
        cmp -s "$stage/check" "$1/.payload.sha256"
}

install() {
    [ "$(uname -s)" = Linux ] || fail "This installer is for Linux. On macOS, use the Belltower app."
    case "$(uname -m)" in
        x86_64|amd64) cpu=x86_64 ;;
        aarch64|arm64) cpu=aarch64 ;;
        *) fail "Supported Linux architectures are x86_64 and arm64." ;;
    esac
    for tool in curl tar sha256sum awk mktemp flock cmp; do
        command -v "$tool" >/dev/null || fail "Install $tool and try again."
    done
    prefix=${BELLTOWER_INSTALL_PREFIX:-"$HOME/.local"}
    case "$prefix" in /*) ;; *) fail "BELLTOWER_INSTALL_PREFIX must be an absolute path." ;; esac
    caller_umask=$(umask)
    umask 077
    store="$prefix/share/belltower/cli"
    bin="$prefix/bin"
    mkdir -p "$store" "$bin"
    stage=$(mktemp -d "$store/.install.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    trap 'exit 1' HUP INT TERM

    releases=https://github.com/sbooeshaghi/belltower/releases
    target="$cpu-unknown-linux-gnu"
    printf 'Looking up the Belltower release for %s…\n' "$target"
    release_url="$releases/latest/download"
    if [ -n "$release_tag" ]; then release_url="$releases/download/$release_tag"; fi
    download "$release_url/SHA256SUMS" "$stage/sums"
    # Select exactly one versioned artifact from the published manifest.
    entry=$(LC_ALL=C awk -v target="$target" '
        NF == 2 && length($1) == 64 && $1 ~ /^[a-f0-9]+$/ {
            sub(/^\.\//, "", $2)
            if ($2 ~ ("^belltower-v[0-9]+\\.[0-9]+\\.[0-9]+-" target "\\.tar\\.gz$")) {
                entry = $1 " " $2; count++
            }
        }
        END { if (count != 1) exit 1; print entry }
    ' "$stage/sums") || fail "No unique Linux archive for $target in the release checksums."
    sum=${entry%% *}
    name=${entry#* }
    folder=${name%.tar.gz}
    tag=${folder#belltower-}
    tag=${tag%-$target}
    [ -z "$release_tag" ] || [ "$tag" = "$release_tag" ] || fail "The release manifest does not match $release_tag."
    base="$store/$folder-$sum"

    # Prepare the entire release before switching the single shared link. Upgrades
    # leave a running gateway, its identity and its Docker volumes alone.
    (
        flock -x 9
        for exe in belltower bt-server bt-tui bt-record; do
            link="$bin/$exe"
            if [ -e "$link" ] || [ -L "$link" ]; then
                [ "$(readlink "$link")" = "$store/current/$exe" ] || fail "$link already exists. Choose another BELLTOWER_INSTALL_PREFIX to keep it."
            fi
        done
        dest="$base"
        current=$(readlink "$store/current" || :)
        case "$current" in "$base"|"$base".*) dest="$current" ;; esac
        if ! intact "$dest"; then
            printf 'Downloading Belltower %s and its workspace runtime…\n' "$tag"
            download "$releases/download/$tag/$name" "$stage/$name"
            (cd "$stage" && printf '%s  %s\n' "$sum" "$name" | sha256sum -c --status -) || fail "The downloaded archive failed its checksum."
            tar --no-same-owner -xzf "$stage/$name" -C "$stage"
            payload_sums "$stage/$folder" >"$stage/$folder/.payload.sha256" || fail "The release payload is incomplete."
            version=$("$stage/$folder/belltower" --version) || fail "This release could not run on this system. Use Ubuntu 24.04 or a compatible GNU/Linux system."
            [ "$version" = "belltower ${tag#v}" ] || fail "The installed binary version does not match $tag."
            # A running client can still need its siblings. Switch to a fresh
            # directory on repair, keeping the previous installation available.
            dest="$base"
            if [ -e "$dest" ] || [ -L "$dest" ]; then dest="$base.${stage##*.}"; fi
            mv -T -- "$stage/$folder" "$dest"
        fi
        for exe in belltower bt-server bt-tui bt-record; do
            [ -L "$bin/$exe" ] || ln -s "$store/current/$exe" "$bin/$exe"
        done
        ln -s "$dest" "$stage/current"
        mv -Tf -- "$stage/current" "$store/current"
    ) 9>"$store/.install.lock"

    rm -rf -- "$stage"
    trap - EXIT HUP INT TERM
    umask "$caller_umask"
    "$bin/belltower" --version
    cmd=belltower
    if [ "$(command -v belltower || :)" != "$bin/belltower" ]; then
        cmd="$bin/belltower"
        printf 'To use the short command in this shell: export PATH="%s:$PATH"\n' "$bin"
    fi
    printf '\n  Local chat (no OpenSci sign-in): %s\n  Host for other devices (ORCID):  %s host\n' "$cmd" "$cmd"
    if [ "$prompt" = yes ] && [ -t 2 ] && ( : </dev/tty ) 2>/dev/null; then
        printf '\nStart now? [l] Local chat, [h] Host, [Enter] Finish: ' >/dev/tty
        IFS= read -r choice </dev/tty || return 0
        case "$choice" in
            l|L) "$bin/belltower" </dev/tty ;;
            h|H) "$bin/belltower" host </dev/tty ;;
            '') ;;
            *) printf 'Run either command above when ready.\n' ;;
        esac
    fi
}

prompt=yes
case "$#:${1-}" in 0:) ;; 1:--no-prompt) prompt=no ;; *) fail "Usage: sh install.sh [--no-prompt]" ;; esac
install
