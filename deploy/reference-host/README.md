# Team host reference

This gateway serves the workspace UI, verifies an author.link ORCID handoff, and checks membership before forwarding a browser request to a private native Belltower server. Each workspace gets a controller, a SQLite journal, and a Docker worker with a persistent files volume. Workers start offline by default. A chat can have a narrower audience than the files it produces.

The [workspace image](../../containers/workspace/Dockerfile) supplies Bash, standard Unix text and archive tools, Git, curl, wget, fd, ripgrep, jq, file, less and ps. It includes Python with pip and venv, Rust with Cargo, and C/C++ with Make and CMake. The worker runs as an unprivileged user with a read-only system and a persistent home under `/workspace`. Install libraries and domain-specific tools per project, for example with `python -m venv .venv`. Add system-wide apt packages when building the image.

## Test from a checkout

Run these commands at the repository root on Linux with Docker running, Rust from `rust-toolchain.toml`, and Python 3.12 or newer.

```sh
python3 -m venv .venv
.venv/bin/pip install -r deploy/reference-host/requirements.txt
cargo build --locked --bin belltower --bin bt-server --bin bt-record
docker build -f containers/workspace/Dockerfile -t belltower-workspace .
BT_TEST_DOCKER=1 .venv/bin/python -m unittest discover -v -s deploy/reference-host
.venv/bin/python scripts/workspace_assay_acceptance.py --bin-dir target/debug --out "$(mktemp -d)/assay"
```

The tests use a temporary identity service, fresh workspace IDs, and a scripted model stream. They open a private chat, deny another member access to its child and export, share a CSV across chats, and open an exported trace. The assay executes real Python in both workspaces, compares the figures, imports each trace twice into a fresh journal, and checks the raw chunks against the originals byte for byte. On a machine without Docker, omit `BT_TEST_DOCKER` to run the sign-in, membership, and asset tests independently.

## Run with the author.link adapter

Set `BT_PUBLIC_ORIGIN` to the installation's HTTPS origin and `BT_AUTHORLINK_ISSUER` to the HTTPS origin of the author.link service. The issuer must register the exact callback at `BT_PUBLIC_ORIGIN/auth/callback`. Set `BT_INITIAL_OWNER` to the first owner's ORCID iD and `BT_HOST_STATE` to a private directory for this installation. Then run `.venv/bin/python deploy/reference-host/gateway.py` behind an HTTPS reverse proxy. The gateway binds to loopback on port 7401 by default. Override it with `BT_PORT`.

The owner's first verified sign-in creates the initial workspace exactly once. Other people join by invitation. A fresh install starts with an empty chat list. The original pilot's one-time history import stays in its deployment.

`BT_CONNECTION` selects the chat connection offered by the gateway and defaults to `local`. `BT_SERVER_BIN` and `BT_WORKER_IMAGE` select the native binary and worker image. The defaults match the build commands above.

This directory is the executable reference for the planned Rust team host. Its sign-in adapter implements author.link's ORCID handoff. Generic institutional OIDC and worker replacement are later stages of the [team installation plan](../../docs/planning/team-installation.md).

## Provider keys

The installation administrator supplies the model and tool keys. To use OpenRouter for chat and Exa for search, set `BT_CONNECTION=openrouter` in the gateway's environment. Run the following as the service account with `BT_HOST_STATE` set to the gateway's state directory and the `belltower` launcher on your path.

```sh
install -d -m 700 "$BT_HOST_STATE/provider"
BELLTOWER_CONFIG_DIR="$BT_HOST_STATE/provider" belltower login openrouter --storage file
BELLTOWER_CONFIG_DIR="$BT_HOST_STATE/provider" belltower web login exa --storage file
```

Controllers read the installation's `provider/auth.json` when resolving credentials. A workspace can also have its own operator-managed `config/auth.json`. The worker container mounts the project's files. Keys entered through these prompts stay on the controller. Workspace members use the configured providers across chats. The web host has no per-person key entry or billing.

Set the search provider and model endpoint in `provider/config.toml`. Restart the controllers after changing settings. An OpenAI search key uses the separate `web login openai` slot. A local model and direct HTTP fetch can both run without a key. [Connection examples](../../docs/install.md#choose-providers) · [Web tool settings](../../docs/subsystems/tools-context-and-approvals.md#web-retrieval-providers)

## Give workspace commands public web access

On a Linux Docker host with systemd and nftables, install the firewall, provision the bridge once, and run the gateway with the network mode set in its environment.

```sh
sudo python3 -I deploy/reference-host/network/install.py
python3 deploy/reference-host/workspace_network.py provision
export BT_WORKSPACE_NETWORK=public-web
```

The policy allows outbound IPv4 HTTP and HTTPS on ports 80 and 443, plus DNS to the host's public upstream resolvers. It blocks connections to the host, private addresses, and other workers. The installer detects the public interface and resolver addresses. Use `--interface` and repeatable `--dns` options to specify them. The systemd unit loads the policy at boot before Docker.

The gateway applies the mode when it opens a workspace. To switch an already running fleet immediately, set the gateway environment and apply the same mode to the existing worker names. This keeps their container IDs, volumes, and journal bindings. To return to offline operation, use `offline` in both places.

```sh
python3 deploy/reference-host/workspace_network.py start public-web "bt-space-$WORKSPACE_ID"
BT_TEST_WEB_NETWORK=1 .venv/bin/python -m unittest discover -s deploy/reference-host -p test_workspace_network.py
```

The live test uses two disposable workers to check public retrieval, peer isolation, restart, and switching back to offline. The controller manages the separate credentials for ranked `web_search`. Direct `web_fetch` accepts a public URL and needs no search key. [Web tool configuration](../../docs/subsystems/tools-context-and-approvals.md#web-retrieval-providers)
