# Host Belltower on your domain

Install once on a Linux machine. People sign in directly with ORCID and join workspaces by invitation. Each workspace has a private native controller, SQLite journal, and Docker volume for files shared across its chats.

The host keeps a separate message journal for direct conversations. Two people who share full membership can message each other from any folder they share. A chat invitation alone gives access only to the invited chat. A chat invitation in an isolated workspace also allows reading and downloading files in that chat’s folder. If the chat has an agent, the invitee can explicitly request it with `@agent`. Joining a personal workspace keeps any capabilities already granted by a chat invitation. The host starts a message controller on demand without Docker, model credentials, tools or project files. Earlier folder histories remain read-only through the original folder controller, subject to its access rules.

To run the workspace on a collaborator’s computer and let people join through a shared HTTPS address, see [Routed workspaces](../routed-host/README.md).

## Install

Use an account that can build and run Docker containers. Install Git, Python 3.12+ with venv and pip, the Rust toolchain in `rust-toolchain.toml`, and a C compiler/linker. Point your site's DNS at the host and have an HTTPS reverse proxy available.

```sh
git clone https://github.com/sbooeshaghi/belltower.git
cd belltower
./deploy/reference-host/bt-host setup
```

1. Give setup your public origin, such as `https://lab.example.org`. It prints the exact callback, in this example `https://lab.example.org/auth/callback`.
2. Register that callback once in ORCID Developer Tools. Enter the issued client ID and secret at the setup prompts. Choose the initial owner's ORCID iD, a model connection and a loopback port. The default connection is OpenRouter. Choose `local` for a model served on this host. [Register an ORCID client](https://info.orcid.org/documentation/integration-guide/registering-a-public-api-client/)
3. Run `./deploy/reference-host/bt-host cli login --device-auth` and sign in to OpenSci as the installation owner. Configure the model and optional search using the commands below, then run `./deploy/reference-host/bt-host serve`. Forward your public hostname to the loopback port. For example, this Caddy site block serves the default port:

```caddyfile
lab.example.org {
    reverse_proxy 127.0.0.1:7401
}
```

Open the public URL and sign in as the designated owner. The first sign-in creates the initial workspace. Send a **workspace invitation** to a colleague. They sign in with their own ORCID and accept it.

For unattended setup, set `BT_PUBLIC_ORIGIN`, `BT_INITIAL_OWNER`, `BT_ORCID_CLIENT_ID`, and `BT_ORCID_CLIENT_SECRET_FILE` (a file containing the secret). Optional inputs are `BT_ORCID_ENVIRONMENT` (`production` or `sandbox`), `BT_CONNECTION`, and `BT_PORT`. Setup reads these when it creates the site settings. Sandbox uses its own ORCID registration and a separate state directory.

## Provider keys

Sign in as the installation owner designated by `BT_INITIAL_OWNER`. Open **Settings → API keys** for both OpenRouter and Exa. Use **Add host key**, then **Test** to make an authenticated request. From the same row you can replace or remove a stored key. Environment-managed keys stay under the operator's control. The installation owner manages keys across all workspaces. Workspace invitations grant access to the configured services.

The site CLI uses the same store. For example, to provision OpenRouter and Exa from the terminal and select Exa as the search backend, run

```sh
./deploy/reference-host/bt-host cli provider connect openrouter
./deploy/reference-host/bt-host cli web connect exa
./deploy/reference-host/bt-host cli web configure exa
./deploy/reference-host/bt-host cli web status
```

Use `openai` in the two web commands for OpenAI search. Direct HTTP fetch works without a key. For an environment-backed credential, use e.g. `./deploy/reference-host/bt-host cli provider connect openrouter --api-key-env LAB_MODEL_TOKEN` and supply that variable to the running service. These are installation-wide keys used by native controllers. The Docker worker sees the workspace volume.

The `local` connection defaults to `http://127.0.0.1:11434/v1` on the controller host. For another compatible model service, set its endpoint and default model in the site's `provider/config.toml`. Use that connection name in the site settings and restart the gateway. [Model connection examples](../../docs/install.md#choose-providers) · [Web adapters and fetch settings](../../docs/subsystems/tools-context-and-approvals.md#web-retrieval-providers)

Each chat shows its task usage above the message box. Select a subagent to see the calls it made. Settled charges, catalog estimates and charges still pending have separate labels. Use **Limits** to set optional time and spend limits for the selected chat or subagent. A subagent inherits its ancestors' limits and can also have its own limits, including at creation. A model call already admitted can take the task over its spend limit.

## Site data and operation

`BT_HOST_STATE` selects a private directory outside the checkout. The default is `$XDG_STATE_HOME/belltower-host` or `~/.local/state/belltower-host`. Set it for every `bt-host` command and for the service. Give a second site its own directory, ORCID client, hostname and loopback port.

| Location | Contents |
| --- | --- |
| `host.json` | Site origin, owner, connection, port and ORCID credentials. Owner-readable only. |
| `provider/` | Native model and tool configuration and credential store. |
| `access.sqlite` | Verified accounts, browser sessions, invitations, chat audiences and creation receipts. Pending and deleted requests confer no access. |
| `container-limits.json` | Per-volume allowances and the host free-space reserve. Only the host owner can manage these settings. |
| `<workspace-id>/` | The native journal and private controller configuration. |
| Docker volume `bt-space-<workspace-id>-files` | Project files shared by the people and agents in the workspace. |

Supervise the foreground `bt-host serve` command with your service manager under the setup account. `GET /health` checks that the gateway can read its access database and that its state filesystem has available blocks and inodes. To update the checkout, stop the gateway, update Git, run setup again, and restart it. Setup reuses saved settings and credentials. New workers use the image tagged with the checkout revision. Keep existing containers and their volumes together because the journal verifies the worker's container ID. The controller checks project-folder support when it attaches. If the worker fails this check, inspect the controller log before changing the installation. Recreating a container on the same volume gives it a different ID.

## Test from a checkout

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r deploy/routed-host/requirements.txt
BT_TEST_INSTALL=1 .venv/bin/python -m unittest discover -v -s deploy/reference-host -p test_installation.py
BT_TEST_DOCKER=1 BT_SERVER_BIN="$PWD/target/release/bt-server" \
  BT_WORKER_IMAGE="belltower-workspace:$(git rev-parse --short=12 HEAD)" \
  .venv/bin/python deploy/routed-host/with_account.py .venv/bin/python -m unittest discover -v -s deploy/reference-host
```

The first test installs twice into disposable state, configures separate model and search credentials, starts the installed gateway, and checks its ORCID redirect. The account fixture signs the controller into a temporary local router for the collaboration, chat privacy, shared file and trace tests. The Linux installation workflow also compares a known assay in a local directory and a container, then checks the exported evidence byte for byte.

## Existing author.link integrations

See [Container installation](#container-installation) for a second site on a shared server.

A deployment using the handoff adapter can still start `gateway.py` with `BT_AUTHORLINK_ISSUER`, `BT_PUBLIC_ORIGIN`, `BT_INITIAL_OWNER`, and its own `BT_HOST_STATE`. Register the exact `/auth/callback` URL with the issuer. Its existing `BT_SERVER_BIN`, `BT_CONNECTION`, `BT_WORKER_IMAGE`, and `BT_PORT` settings select the controller. The adapter also refreshes verified public display names. Direct ORCID uses the name returned at sign-in.

## Give workspace commands public web access

Managed workers use `BT_WORKSPACE_NETWORK=controlled` by default. They stay on Docker's `none` network. The host supplies `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and lowercase equivalents to shell tools and terminals. The HTTP proxy supports CONNECT. SOCKS5h supports other public TCP ports with remote name resolution. TLS ends at the client and destination. The controller checks the address set for each new connection, excludes local interfaces, special destinations and private ranges, and connects only to an approved IPv4 address. There is no inbound listener on the host, UDP forwarding or direct DNS inside the worker.

Public access allows commands to upload data as well as download it. Only invite people you trust to run the tools available in the folder. For offline commands, set `BT_WORKSPACE_NETWORK=offline` in the controller and gateway environment and restart them. Separate controller web tools follow the provider settings. An operator-supplied `--workspace-container` with networking disabled stays offline unless explicitly configured for controlled access.

For a disposable check, run `sh scripts/controlled_worker.sh IMAGE` with a Belltower worker image. This tests public access, blocked private destinations, storage and a Lean install on a fresh volume. Set `BT_TEST_LEAN_STABLE=1` to test the current stable Lean release. A custom worker image must include `/usr/local/bin/python3` (3.11 or later) and GNU `du` in `/usr/bin`.

The host owner can change the 8192 MiB per-volume limit and the 1024 MiB free-space reserve under **Settings → Hosts**. The controller checks free space on both the host state directory and worker volume. Each shell or terminal starts with the current limits. File-size limits and periodic usage checks reduce the impact of runaway commands. Concurrent writers, background processes and rapid bursts can exceed the thresholds. Use filesystem quotas when you need a hard bound. Reads, downloads and journal access remain available when writes pause.

### Optional site-managed bridge

For programs that require direct DNS and HTTP on a Linux Docker host with systemd and nftables, install the firewall, provision the bridge once, and run the gateway with the network mode set in its environment.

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

The live test uses two disposable workers to check public retrieval, peer isolation, restart, and switching back to offline. The controller uses the site's selected providers for `web_search` and `web_fetch` excerpts. Fetching with `save_to` downloads the original file directly over HTTPS into the workspace. [Web tool configuration](../../docs/subsystems/tools-context-and-approvals.md#web-retrieval-providers)

## Container installation

Give the site a dedicated Linux account with its own rootless Docker engine. The team container runs the gateway and private native controllers. Each workspace gets a worker on that same engine. Point Docker commands at the site's Unix socket. The container's startup check requires a rootless engine. [Docker rootless setup](https://docs.docker.com/engine/security/rootless/)

From the checkout, as the site account:

```sh
export DOCKER_HOST="unix://$XDG_RUNTIME_DIR/docker.sock"
revision=$(git rev-parse --short=12 HEAD)
export BT_GATEWAY_IMAGE="belltower-team:$revision" BT_WORKER_IMAGE="belltower-workspace:$revision"
export BT_HOST_STATE="$HOME/site" BT_PORT=7412
install -d -m 700 "$BT_HOST_STATE" "$BT_HOST_STATE/provider"
docker build -f deploy/reference-host/Dockerfile -t "$BT_GATEWAY_IMAGE" .
docker build -f containers/workspace/Dockerfile -t "$BT_WORKER_IMAGE" .
docker run --rm -it -v "$BT_HOST_STATE:/state" -e BT_PORT "$BT_GATEWAY_IMAGE" \
  python -c 'import sys; sys.path.insert(0,"deploy/reference-host"); from pathlib import Path; from site_config import configure_site; configure_site(Path("/state"))'
docker compose -f deploy/reference-host/compose.yaml up -d
docker compose -f deploy/reference-host/compose.yaml exec gateway belltower provider connect openrouter
```

The optional **Team host images** GitHub Actions workflow builds the two Linux amd64 images off-host. Download its artifact, verify it with `sha256sum -c team-images.sha256`, and run `docker load -i team-images.tar.gz` on the site's engine in place of the two build commands. Use the workflow's checkout revision for both image tags.

Point the site's HTTPS reverse proxy to `127.0.0.1:$BT_PORT`. Use the same port in `host.json`. The gateway runs with a read-only root filesystem. Workspace commands use the built-in proxy by default. The controller makes model requests and runs the web tools.

### Public web access with rootless Docker

Use a dedicated Linux site account, a systemd user Docker service, and the `slirp4netns` network driver. Two short rulesets enforce the same workspace policy described above. The bridge firewall runs inside the engine's network namespace before Docker starts. A host rule blocks connections from the site account to web ports on all of the machine's own addresses, including addresses added later.

1. As an administrator, run `sudo python3 -I deploy/reference-host/network/install.py --rootless-user SITE_ACCOUNT`. This orders the site account's user manager after the host firewall at boot.
2. As the site account, set the following in a `systemctl --user edit docker.service` drop-in. Give `DOCKERD` the absolute path to the executable in a persistent checkout.

   ```ini
   [Service]
   Environment=DOCKERD_ROOTLESS_ROOTLESSKIT_NET=slirp4netns
   Environment=DOCKERD_ROOTLESS_ROOTLESSKIT_DISABLE_HOST_LOOPBACK=true
   Environment=DOCKERD=/absolute/path/to/belltower/deploy/reference-host/network/rootless-dockerd
   ```

3. Once the site is idle, restart its engine. With the same site environment as the container installation, provision the bridge, then start the gateway with the network overlay.

   ```sh
   systemctl --user restart docker.service
   docker compose -f deploy/reference-host/compose.yaml -f deploy/reference-host/compose.public-web.yaml \
     run --rm --no-deps gateway python /opt/belltower/deploy/reference-host/workspace_network.py provision
   docker compose -f deploy/reference-host/compose.yaml -f deploy/reference-host/compose.public-web.yaml up -d
   ```

Use both Compose files on subsequent releases. The gateway checks firewall readiness when opening each workspace. To test host isolation, set `BT_TEST_WEB_HOST` to a public IPv4 address on which this machine serves HTTPS when running the two-worker test. The independent host rule can also be tested as an unprivileged Linux user with `unshare --map-root-user --net python3 deploy/reference-host/network/test-rootless-host.py`.
Native controllers stage trace exports in the private workspace state directory on the host disk. Allow space for the uncompressed evidence and its ZIP during export. The analysis container cannot access this directory.

Workspace owners can delete a workspace from the switcher. Deletion revokes its invitations and access immediately, stops its controller, and removes its analysis container, file volume and journal. Interrupted cleanup resumes on gateway startup. A chat creator or an owner with access can delete a chat from its name controls once its running turns have finished or stopped. This removes the chat and its child sessions from the site for all readers. The workspace keeps its shared files and underlying journal until workspace deletion.
