# Team host reference

This gateway serves the workspace UI, verifies an author.link ORCID handoff, and checks membership before forwarding a browser request to a private native Belltower server. Each workspace gets a controller, a SQLite journal, and an offline Docker worker with a persistent files volume. A chat can have a narrower audience than the files it produces.

## Test from a checkout

Run these commands at the repository root on Linux with Docker running, Rust from `rust-toolchain.toml`, and Python 3.12 or newer.

```sh
python3 -m venv .venv
.venv/bin/pip install -r deploy/reference-host/requirements.txt
cargo build --locked --bin bt-server --bin bt-record
docker build -f containers/workspace/Dockerfile -t belltower-workspace .
BT_TEST_DOCKER=1 .venv/bin/python -m unittest discover -v -s deploy/reference-host
.venv/bin/python scripts/workspace_assay_acceptance.py --bin-dir target/debug --out "$(mktemp -d)/assay"
```

The tests use a temporary identity service, fresh workspace IDs, and a scripted model stream. They open a private chat, deny another member access to its child and export, share a CSV across chats, and open an exported trace. The assay executes real Python in both workspaces, compares the figures, imports each trace twice into a fresh journal, and checks the raw chunks against the originals byte for byte. On a machine without Docker, omit `BT_TEST_DOCKER` to run the sign-in, membership, and asset tests independently.

## Run with the author.link adapter

Set `BT_PUBLIC_ORIGIN` to the installation's HTTPS origin and `BT_AUTHORLINK_ISSUER` to the HTTPS origin of the author.link service. The issuer must register the exact callback at `BT_PUBLIC_ORIGIN/auth/callback`. Set `BT_INITIAL_OWNER` to the first owner's ORCID iD and `BT_HOST_STATE` to a private directory for this installation. Then run `.venv/bin/python deploy/reference-host/gateway.py` behind an HTTPS reverse proxy. The gateway binds to loopback on port 7401 by default. Override it with `BT_PORT`.

The owner's first verified sign-in creates the initial workspace exactly once. Other people join by invitation. A fresh install starts with an empty chat list. The original pilot's one-time history import stays in its deployment.

`BT_CONNECTION` selects a native connection for the picker, controller, and chat, defaulting to `local`. An operator can supply native `config.toml` and `auth.json` in the state directory's `provider/` folder. They are available to the controller only. `BT_SERVER_BIN` and `BT_WORKER_IMAGE` select the native binary and worker image. The defaults match the build commands above.

This directory is the executable reference for the planned Rust team host. Its sign-in adapter implements author.link's ORCID handoff. Generic institutional OIDC and worker replacement are later stages of the [team installation plan](../../docs/planning/team-installation.md).
