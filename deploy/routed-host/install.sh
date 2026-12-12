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
    for exe in belltower bt-server bt-tui bt-record belltower-host/hostctl belltower-host/gateway; do
        [ -f "$exe" ] && [ -x "$exe" ] || exit 1
    done
    [ -s belltower-host/runtime.json ] || exit 1
    [ -x belltower-host/gateway-lib/bin/python ] &&
        [ -s belltower-host/gateway-lib/app/deploy/routed-host/linux_service.py ] || exit 1
    find belltower-host/gateway-lib -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum || exit 1
    sha256sum belltower bt-server bt-tui bt-record belltower-host/hostctl belltower-host/gateway \
        belltower-host/runtime.json
)

intact() {
    [ -f "$1/.payload.sha256" ] &&
        payload_sums "$1" >"$stage/check" 2>/dev/null &&
        cmp -s "$stage/check" "$1/.payload.sha256"
}

confirm() {
    printf '%s [y/N] ' "$1" >/dev/tty
    IFS= read -r answer </dev/tty || return 1
    case "$answer" in y|Y|[Yy][Ee][Ss]) return 0 ;; *) return 1 ;; esac
}

as_admin() {
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo -- "$@"; fi
}

install_docker_packages() {
    if [ "$1" = apt-get ]; then
        as_admin apt-get update && as_admin apt-get install -y --no-remove docker.io
        return
    fi
    # Preserve an existing repository, including a site-managed mirror.
    if [ ! -e /etc/yum.repos.d/docker-ce.repo ] &&
        ! dnf -q repolist --all | awk '$1 == "docker-ce-stable" {found=1} END {exit !found}'; then
        as_admin dnf -y install dnf-plugins-core &&
            as_admin dnf config-manager --add-repo https://download.docker.com/linux/oracle/docker-ce.repo || return 1
    fi
    # DNF shows the transaction and asks before trusting a new signing key.
    printf 'Docker signing key fingerprint: 060A 61C5 1B55 8A7F 742B 77AA C52F EB6B 621E 9F35\n' >/dev/tty
    as_admin dnf install docker-ce docker-ce-cli containerd.io docker-buildx-plugin
}

enable_containers() (
    # The host controller checks the selected engine, its socket and its identity.
    # An existing CLI may use rootless Docker or a previously saved context.
    if command -v docker >/dev/null; then
        if docker info --format '{{.ServerVersion}}' >/dev/null; then
            "$bin/belltower" service containers
            return
        fi
        fail "Check access to the selected Docker engine, then run belltower service containers."
    fi
    if [ -n "${DOCKER_HOST:-}${DOCKER_CONTEXT:-}" ] || command -v dockerd >/dev/null ||
        systemctl cat docker.service >/dev/null 2>&1 || [ -S "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/docker.sock" ]; then
        fail "A Docker engine or context is already configured. Install its matching Docker CLI, check docker info, then run belltower service containers."
    fi
    distro=$(if [ -r /etc/os-release ]; then . /etc/os-release; printf '%s:%s' "${ID:-}" "${VERSION_ID:-}"; fi)
    case "$distro" in
        ubuntu:*) manager=apt-get; source_name="Ubuntu's Docker Engine" ;;
        ol:9|ol:9.*) manager=dnf; source_name="Docker Engine from Docker's Oracle Linux repository" ;;
        *) fail "Install a local Docker Engine to share tools on this distribution, then run belltower service containers. Local chat is ready." ;;
    esac
    if ! command -v "$manager" >/dev/null || ! systemctl show --property=Version --value >/dev/null 2>&1; then
        fail "Automatic Docker setup needs $manager and a running systemd. Ask an administrator to set up Docker for this account. Local chat is ready."
    fi

    printf 'Setting up %s…\n' "$source_name"
    if [ "$(id -u)" != 0 ] && ! command -v sudo >/dev/null; then
        fail "Ask an administrator to install Docker Engine. Belltower is installed for this account."
    fi
    install_docker_packages "$manager" &&
        as_admin systemctl enable --now docker.service &&
        systemctl is-active --quiet docker.service ||
        fail "Docker setup did not finish. Check the error above. Belltower is installed for this account."

    if docker_result=$(LC_ALL=C docker info --format '{{.ServerVersion}}' 2>&1); then
        "$bin/belltower" service containers
        return
    fi
    # Only offer system group membership for a denial on the system Docker socket.
    case "$docker_result" in *'permission denied'*) ;; *) fail "Docker is installed but not ready: $docker_result" ;; esac
    case "$docker_result" in
        *unix:///var/run/docker.sock*|*unix:///run/docker.sock*) ;;
        *) fail "Check access to your configured Docker engine: $docker_result" ;;
    esac
    account=$(id -un)
    case " $(id -Gn "$account") " in
        *' docker '*) ;;
        *)
            if ! confirm "Grant $account Docker access? The docker group gives this account root-level control of this server."; then
                printf 'Docker is installed. Ask an administrator for Docker access to enable shared tools and files. The private server is ready.\n'
                return 0
            fi
            as_admin usermod -aG docker "$account" || fail "Could not grant Docker access to $account. Check the administrator's error above."
            ;;
    esac
    # A new group takes effect on the next login. sg can start just the host
    # with that group now, under the same user and home directory.
    if command -v sg >/dev/null && sg docker -c 'docker info' </dev/null >/dev/null 2>&1; then
        BELLTOWER_HOST_LAUNCHER="$bin/belltower" sg docker -c 'exec "$BELLTOWER_HOST_LAUNCHER" service containers'
    else
        printf 'Reconnect over SSH as %s, then run belltower service containers to enable shared tools and files.\n' "$account"
    fi
)

install() {
    [ "$(uname -s)" = Linux ] || fail "This installer is for Linux. On macOS, use the Belltower app."
    case "$(uname -m)" in
        x86_64|amd64) cpu=x86_64 ;;
        aarch64|arm64) cpu=aarch64 ;;
        *) fail "Supported Linux architectures are x86_64 and arm64." ;;
    esac
    for tool in curl tar sha256sum awk mktemp flock cmp find sort xargs dirname; do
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
    target="$cpu-unknown-linux-musl"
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
            printf 'Downloading Belltower %s…\n' "$tag"
            download "$releases/download/$tag/$name" "$stage/$name"
            printf 'Verifying and installing the CLI and private server…\n'
            (cd "$stage" && printf '%s  %s\n' "$sum" "$name" | sha256sum -c --status -) || fail "The downloaded archive failed its checksum."
            tar --no-same-owner -xzf "$stage/$name" -C "$stage"
            payload_sums "$stage/$folder" >"$stage/$folder/.payload.sha256" || fail "The release payload is incomplete."
            version=$("$stage/$folder/belltower" --version) || fail "The downloaded $target launcher could not start. Check the error above and that $prefix allows executables."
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
    BELLTOWER_SERVICE_LAUNCHER="$bin/belltower" "$bin/belltower" service start
    if [ "$prompt" = yes ] && [ -t 2 ] && ( : </dev/tty ) 2>/dev/null; then
        printf 'Docker isolates shared tools and files. Private chats and remote access work without it.\n' >/dev/tty
        if confirm "Enable shared tools and files with Docker?"; then
            enable_containers </dev/tty || printf 'Private chat is ready. Retry Docker setup with the installer.\n' >&2
        fi
    fi
    if [ "$(command -v belltower || :)" != "$bin/belltower" ]; then
        quoted_bin=$(printf '%s' "$bin" | sed "s/'/'\\\\''/g")
        printf "To use belltower in this shell, run\n  export PATH='%s':\"\$PATH\"\n" "$quoted_bin"
    fi
    printf 'Run belltower to open a chat.\n'
}

prompt=yes
case "$#:${1-}" in 0:) ;; 1:--no-prompt) prompt=no ;; *) fail "Usage: sh install.sh [--no-prompt]" ;; esac
install
