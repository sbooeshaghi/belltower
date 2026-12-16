#!/bin/sh
# Run against the specified Belltower worker image, never an existing project.
set -eu
: "${1:?provide a Belltower worker image}"
cargo test --locked -p bt-workspace --test controlled --no-run
state=$(mktemp -d)
export BELLTOWER_CONFIG_DIR="$state" BT_CONTAINER_STATE="$state" BT_WORKSPACE_NETWORK=controlled
trap 'if [ -n "${worker:-}" ]; then docker rm -fv "$worker" >/dev/null; fi; rm -rf "$state"' EXIT
worker=$(docker run -d --init --network none --read-only --cap-drop ALL \
    --security-opt no-new-privileges:true --memory 512m --memory-swap 512m --cpus 1 \
    --pids-limit 128 --tmpfs /tmp:rw,nosuid,nodev,size=128m \
    --mount type=volume,dst=/workspace "$1")
BT_DISPOSABLE_WORKER="$worker" cargo test --locked -p bt-workspace --test controlled -- --ignored --nocapture
