# Installing Belltower

`belltower` starts the harness. `bt-server` serves the authenticated local API,
`bt-tui` is the terminal client, and `bt-record` opens exported traces offline.

[Mac app](#install-the-mac-app) · [Mac CLI](#install-the-mac-cli) · [Windows CLI](#install-the-windows-cli) · [Linux CLI or host](#host-on-a-linux-server) · [Upgrade an existing installation](#upgrading-an-existing-installation)

## Install the Mac app

Visit [Belltower for Mac](https://opensci.chat/download/#mac) and choose **Apple silicon** or **Intel**. Apple menu → **About This Mac** identifies your chip. The app requires macOS 13 or later. Open the ZIP, move **Belltower.app** to **Applications**, and open it. Both downloads are signed with Developer ID and notarized by Apple.

Open Belltower, sign in with ORCID in the system browser and confirm the matching code. Choose **Connect to LLM** to connect a model. Web search is optional. To join a host, reopen the invitation and choose **Open in Belltower**. Remote access is separate from sign-in.

## Choose where tools run

In **New chat**, choose the host, then open the folder menu.

- **New chat folder** creates a new directory inside your private worker. **New isolated folder** creates a separate volume for work with other people.
- **Choose a folder on this Mac** or **Host folders · Only you** uses a real directory and the programs installed on the selected host. Shell commands run with your operating system permissions and can reach other directories you can access. Only your account can open these chats. Start a chat in an isolated folder to collaborate.
- In a terminal, run `belltower --native` in the project directory. Resume these chats with `belltower resume --native`. The ordinary launch keeps isolated and native histories separate.

An update keeps each existing isolated folder on its original worker image, container and volume. New isolated folders use the updated image. Keep the original worker and volume so you can reopen existing chats.

Belltower first checks for a working local engine. On a supported Mac it can prepare a dedicated Colima VM. On Linux it can install a rootless engine under `~/.local/share/belltower/engine` if user namespaces, subordinate IDs and the UID/GID mapping helpers are available. The first download can take several minutes. Installation never needs sudo or a change to group membership. If the host lacks these prerequisites you can use a private host folder, use a different host or chat without files. An existing isolated history stays bound to its original engine and volume.

## Install the Mac CLI

**From Belltower.app** open **Settings → General → Command-line tools → Install…** and confirm. This links `belltower` and `bt-record` in `~/.local/bin` to the copy inside the app. The tools update with the app. Keep the app in the same location. Existing commands are left alone.

Try `~/.local/bin/belltower --version`. If `belltower` alone gives “command not found”, add `export PATH="$PATH:$HOME/.local/bin"` to `~/.zshrc` and open a new terminal.

**Standalone installation** works independently of the app. Use it if you prefer to manage the CLI separately or your version of the app lacks the Install option.

Open [Mac CLI](https://opensci.chat/download/#mac-cli) and choose the archive ending in `aarch64-apple-darwin.tar.gz` for Apple silicon or `x86_64-apple-darwin.tar.gz` for Intel. Run `shasum -a 256` on the downloaded file and compare it with its entry in the same release’s `SHA256SUMS`.

Expand the archive and keep the four executables and the `belltower-host/` directory together. The latter contains the controller and the matching Docker runtime manifest. Run `./belltower` and sign in with ORCID. For a headless terminal use `./belltower login --device-auth`. [Apple’s guidance on opening apps](https://support.apple.com/en-us/102445)

To make `belltower` available in any terminal, move the extracted folder to a permanent location. For example, create an **Applications** folder inside your home folder if needed, move the extracted folder there and name it **BelltowerCLI**. Add this line to `~/.zshrc` and open a new terminal.

```sh
export PATH="$HOME/Applications/BelltowerCLI:$PATH"
```

Then run `belltower doctor` to check the launcher, helpers and model configuration.

## Install the Windows CLI

Open [Windows](https://opensci.chat/download/#windows) and download the ZIP ending in `x86_64-pc-windows-msvc.zip` for Windows x64. In PowerShell, run `Get-FileHash -Algorithm SHA256` followed by the ZIP path. Compare the hash with that filename’s entry in the same release’s `SHA256SUMS`.

Choose **Extract All** and keep all four `.exe` files together. Open PowerShell in the extracted folder and run

```powershell
.\belltower.exe --version
.\belltower.exe doctor
```

Verify the version and check that both **server binary** and **tui binary** show `[ok]`. Run `.\belltower.exe` and sign in with ORCID. The standalone CLI can chat without a worker. For isolated tools, use a host with the Belltower worker installed.

## Host on a Linux server

Use [Copy commands](https://opensci.chat/download/#linux) or run the following lines locally or over SSH as the account that will own Belltower. The release includes the server, terminal UI and OpenSci connector for x86-64 and arm64 Linux.

```sh
curl -fsSL https://opensci.chat/install.sh | sh
"$HOME/.local/bin/belltower"
```

The installer verifies the release. A fresh installation leaves the service stopped. Start Belltower and sign in with ORCID. On SSH, open the link on another device, check the code and approve. Running `belltower login --device-auth` also starts this flow. Check the device name and code before approving. While waiting, press `c` to copy the public link in terminals that support OSC 52, or select the displayed URL. The code stays separate. Press Escape to cancel.

The first chat starts a private server. Type a message and press Return. If a model is missing, setup preserves the draft for review. Sign-in, provider setup, chat without files and private native folders work without Docker. Belltower prepares the worker automatically for isolated work.

- Press `/` at an empty prompt or `Ctrl+O` while writing. Type to filter, use the arrow keys to move, and press Return to choose. Esc closes the menu and restores your draft.
- Choose **/setup → Model provider**, then pick a provider. [Use a saved account key](#reuse-a-personal-key), add one or connect a local model. Web search is optional.
- Choose **/resume** to find a recent chat or **/new** to start another. Press `?` at an empty prompt to see shortcuts. Esc stops a running reply. Use `/quit` to exit.

Use `/host` to enable remote access. Open the link and approve the matching host with the same ORCID. Select its name under **New chat** on your Mac. Use `/invite` in a conversation to let someone read and send messages there. Only use `belltower host invite` when you want to grant broader access, including creating chats. Sign out with `/logout` or `belltower logout`. Sign in again after restarting a Linux machine. Its native session lives in volatile storage.

Use `belltower host status` to check the connection and `belltower host stop` to disconnect. To retry shared folder setup explicitly, run `belltower service containers`. `belltower service stop` and `belltower service start` control the whole server. Host identity and chat access live in `~/.belltower-host`. The personal chat journal and provider settings live in the owner's Belltower config directory.

In a hosted chat, click the participant avatars at the top right and choose **Invite to chat**. You can also create a link while composing a new chat. Choose a name if you like and turn off **Include AI agent** for a people-only conversation. Creating a link leaves the draft unsent. The first person who accepts the link within 24 hours can read and send messages in that chat. In an isolated folder, they can also browse and download its files from the right-hand panel, even in a people-only chat. If several chats use that folder, they share the same files. In an isolated AI chat, a guest can type `@agent` to use the chat’s files and tools under the host’s approval policy. The host supplies the key and pays for model use. A chat invitation alone does not grant uploads, terminal access, approvals, access to private host folders or permission to create chats on the host. Previous host access stays in effect.

The app suggests a short name for each new AI chat using one extra model request with the opening text. This may incur a separate charge. The title stays outside the session history and trace. You can rename a chat at any time. Direct messages and people-only chats never request a title.

In **New chat**, choose the host first. Open the folder menu to use a folder there or choose **New isolated folder** for a separate project. Leave **New chat folder** selected for a fresh directory. The Mac needs no local Docker installation to open files on a Linux host. The file browser can show the host’s available folders before you send a message. After you start a chat, it shows files in that chat’s folder.

On Janelia, start Belltower inside an active LSF compute allocation. Select
that host and **New isolated folder** as usual. The first setup needs access
to download the verified site launcher. Files and chat history stay on
persistent storage. Commands in isolated folders run offline and share the
job's resource limits. Stop the service with `belltower service stop` before
ending the allocation. Start it inside the next allocation to reconnect.
Keep one host instance per installation. For a job interrupted during a
write, see [journal recovery](architecture/event-taxonomy-and-write-path.md#nfs-journal-ownership).

A [rootless Docker engine](https://docs.docker.com/engine/security/rootless/) can run as the Linux user who runs Belltower. Belltower remembers its managed engine. A manually configured service needs access to the same engine on every restart. Check resource controls before sharing a host. If `docker info` reports `Cgroup Driver: none`, rootless Docker ignores the per-container CPU, memory and process limits. See [Docker’s resource requirements](https://docs.docker.com/engine/security/rootless/tips/#limiting-resources).

Isolated folders can download packages and use public APIs through a built-in proxy. Tools that ignore proxy settings cannot connect directly. Commands can send data to public destinations, so review what you share before approving tools or inviting collaborators. [Network options](../deploy/reference-host/README.md#give-workspace-commands-public-web-access)

On the host you own, open **Settings → Hosts → Isolated folder storage** to check usage or adjust the limits. Chats using the same isolated folder share 8 GiB by default. Belltower also aims to keep 1 GiB free on the host. Limits apply to new commands and uploads. Fast or simultaneous writes can exceed them between checks. Reaching a limit preserves files and chat history. Raise the limit or free space before trying again.

The Linux launcher uses a systemd user service when available and otherwise starts a detached process. A private service needs a valid account. Both start modes carry the account origin, account and provider CA paths, and credential-store selection from the launcher. To change these settings, export them and run `belltower service stop` followed by `belltower service start` in the same shell.

Rerunning the installer verifies and repairs the release. Older bundle directories remain available to processes still using their companion binaries. Restart a running service when its users are ready.

For a manual Linux install, choose the archive ending in `x86_64-unknown-linux-musl.tar.gz` or `aarch64-unknown-linux-musl.tar.gz` from [GitHub Releases](https://github.com/sbooeshaghi/belltower/releases/latest). Check the file against that release’s `SHA256SUMS`, extract it and add the extracted directory to `PATH`. Keep the four binaries and the accompanying `belltower-host` directory together.

[Agent installation guide](agent-install.md) · [Team site on your own domain](../deploy/reference-host/README.md)

## Install from a source checkout

Use this when you have a Rust toolchain:

```bash
cargo install --locked --path crates/bt-server
cargo install --locked --path crates/bt-tui
cargo install --locked --path crates/bt-recorder --bin bt-record
cargo install --locked --path crates/belltower
belltower --version
belltower doctor
```

Run those commands from the Belltower repository root. They install the helper
binaries and launcher into Cargo's bin directory. Ensure that directory is on
`PATH`; Cargo usually prints it after installation.

Build from a checkout for the current development version. The repository's
release workflow packages the four binaries together when a release is published.
For an OpenSci-connected server, use the Linux host installer above to install the gateway controller and runtime alongside the launcher.

The server includes the default agent prompts. To supply your own, set
`BELLTOWER_DATA_DIR` to a directory containing `prompts/00-core.md`.
[Prompt files and selection](subsystems/tools-context-and-approvals.md#instructions-and-skills)

## Development From A Source Checkout

Use this when developing Belltower:

```bash
git clone https://github.com/sbooeshaghi/belltower.git
cd belltower
cargo build --locked --bin belltower --bin bt-server --bin bt-tui
target/debug/belltower --native
```

For a release-style local build:

```bash
cargo build --release --locked --bin belltower --bin bt-server --bin bt-tui --bin bt-record
target/release/belltower --version
```

## Verify Your Install

Run:

```bash
belltower --version
belltower doctor
belltower login
belltower login status
belltower status
```

Expected result:

- `belltower --version` prints the installed version.
- `belltower doctor` prints structured connection and auth checks.
- `belltower login status` checks the current installation without opening a browser or starting a login. Exit 0 prints the verified ORCID iD. Exit 1 means signed out. Exit 2 means verification failed. Check the error and retry when OpenSci is reachable.
- `belltower status` prints the configured defaults and readiness
  state.

## Choose providers

### Reuse a personal key

Sign in on each machine with the same ORCID. Opening a chat and publishing a host are separate choices.

1. In **Settings → API keys**, add a key for the intended provider and check its endpoint. Use [OpenSci API keys](https://opensci.chat/connect/keys) to replace or remove existing keys.
2. Your other signed-in hosts automatically use saved keys for the same provider ID, type and HTTPS endpoint. **Add another provider** saves a key for a service outside the list. Using it requires a matching provider on the host.
3. Check the connection with `belltower credentials status search exa`. Use `belltower credentials disconnect search exa` to withdraw this installation’s access and `belltower credentials allow search exa` to reconnect it. Removing a saved account key affects every installation using it. To invalidate an exposed key, revoke it with its provider.

OpenSci encrypts eligible API keys at rest. Only sign in on machines you trust to use those keys. The router and the authorized controller can see a key during use. Replacement applies to subsequent lookups. Local backends, environment references, provider OAuth and endpoints that cannot use the vault have separate credential requirements. A collaborator can use the host’s configured capabilities and incur charges without seeing its keys.

### Connect providers

A local model needs no API key. For OpenRouter chat and Exa search, run the following after ORCID sign-in.

```bash
belltower provider connect openrouter
belltower web connect exa
belltower web configure exa
belltower
```

Choose **openrouter** when creating a chat. For OpenAI search, use `openai` in the two web commands.
Model setup and `belltower provider connect` check available no-charge endpoints before replacing a key. Use `belltower credentials test model openrouter` to check a key saved through the account or settings pages. The search check, `belltower credentials test search exa`, runs a one-result search and may incur a charge. If the provider denies access, check the key’s permissions, repeat the corresponding connect command above and test again.

Use **Settings → API keys** in the signed-in app or `belltower credentials` in a terminal. For browser access, use a host link and sign in with ORCID.
If your key has OpenAI alpha access, enable `openai_alpha` in `config.toml` to search for snippets and read numbered passages.
Direct HTTP fetch is the default and needs no key. On a team installation the administrator
configures the providers on the controller. [Team credential setup](../deploy/reference-host/README.md#provider-keys) · [Web adapters](subsystems/tools-context-and-approvals.md#web-retrieval-providers)

### Custom model providers

1. Choose a host that can reach the gateway. Open **Settings → API keys → Add provider** as the host owner.
2. Choose **OpenAI compatible** for a LiteLLM gateway that accepts streaming Chat Completions, or **Anthropic Messages**. Give the provider a unique name such as `lab`.
3. Enter the HTTPS base URL and API key. For OpenAI-compatible APIs use the address before `/chat/completions`, often ending in `/v1`. For Anthropic use the address before `/v1/messages`.
4. Choose **Find models** or type the exact model ID your gateway accepts. **Save provider** adds the connection and its encrypted key to your OpenSci account. Your signed-in hosts can use it where the network allows.
5. Open the model picker in a chat, choose the provider and model, then send a short message. **Test** checks access to the model list. Some gateways permit chat but restrict listing. Belltower reports when the catalog is unavailable and lets you try the configured model in a chat.

For a gateway with a private certificate authority, the host operator can set `BELLTOWER_PROVIDER_CA_FILE` to a trusted PEM bundle before starting the controller and CLI. Use a trusted bundle only. Model requests verify TLS and do not follow redirects.

For a host-specific connection managed outside OpenSci, add a connection to
`config.toml` and set the named environment variable for the controller.
Supply your own endpoint and model ID.

A detached Linux service inherits an exported key variable. For a systemd user
service, use the saved key store or configure the variable in a private
environment file with permissions `0600`. Use
`systemctl --user list-unit-files 'belltower-*.service'` to find the generated
unit, then add `EnvironmentFile=/absolute/path/to/private.env` under
`[Service]` using `systemctl --user edit UNIT`. Keep the key value in the
private file. Restart the service to pick up changes.

```toml
[connections.lab]
provider = "openai-compatible"
base_url = "https://models.example.org/v1"
default_model = "lab-reasoner"
auth_sources = ["env:LAB_MODEL_KEY"]
```

Select **lab** in the browser, or pass `--connection lab` to `belltower run`. The endpoint must support streaming chat completions and the tools your task uses. Belltower records any reasoning the endpoint discloses. [Model contract](subsystems/providers-auth-and-models.md#provider-model)

### Agreed connection rates

To account for a route that returns token measurements without a charge, add a
rate for the exact connection and request model in the installation's
`config.toml`. The fields are decimal USD per million tokens. Use quoted
decimals to preserve the configured precision. Substitute your agreed rates.

```toml
[[billing_rates]]
connection = "lab"
model = "lab-reasoner"
input = "0.80"
output = "2.40"
cache_read = "0.08"
cache_write = "1.00"
reasoning = "2.40"
```

Omitted cache rates use `input`, and an omitted reasoning rate uses `output`.
Setting a different rate for a token class requires a measured count for that class.
A provider-reported charge takes precedence, including an explicit zero.
Belltower records the configured rates with each matching request and applies
them to the token usage reported for that call. Changes to the configuration
apply to future requests. The installation administrator sets these rates for
hosted chats.

## Headless Use

Sign in once with `belltower login --device-auth` before running non-interactive tasks. A signed-out task exits with `login_required`. For example, try

```bash
belltower run --prompt "Explain the law of large numbers"
printf 'Give a short worked example\n' | belltower run
```

This path still auto-starts `bt-server`, creates a normal Belltower
session, sends the prompt through `bt-client`, and records the same
runtime/session telemetry as the TUI. Use `--json` when a caller needs
the session id, branch id, selected connection/model, and assistant
text as structured output. After argument parsing, `run --json` skips interactive setup and prints one JSON error on stderr for failures, including startup errors. Check `error.code` for `login_required` or `account_unavailable`. An interrupted turn exits with failure and reports `turn_cancelled` for cancellation or `budget_exhausted` when the session budget stops the turn. Check the session before resubmitting an interrupted task.

For a direct OpenAI or OpenRouter connection, add `--reasoning-effort medium`
to request that effort for the full session. Each subsequent call after a tool
uses the same setting. Supported values depend on the model.

To run against an existing native server, pass its URL and the private client token file. Keep the gateway’s credential separate.
That server supplies the model and search credentials and interprets the project path.
Omitting `--connection` uses the server's default. Omitting `--project-root`
uses `/workspace` with a container worker. Use `--project-root /workspace/Experiments` for a folder in that volume. Model-only chats have no project access. For private work, `belltower run --native` uses the host filesystem. Browser collaborators sign in through OpenSci.

```sh
belltower run --server http://127.0.0.1:7400 --token-file ./private-client.token \
  --project-root /workspace --prompt "Summarize the shared CSV"
```

## Upgrading an existing installation

Finish active turns and let collaborators know the host will disconnect. On a hosting Mac, choose **Stop hosting** before quitting the app. On Linux, run `belltower service stop`. Close the remaining clients.

Keep the old application and a matching copy of its data, including account profiles, journals, ownership files and project volumes. If a journal uses SQLite write-ahead logging, keep its sidecar files with it or use SQLite’s backup API.

Journals opened by v0.1.28 or v0.1.29 can upgrade directly to v0.1.32. For older installations, check each journal separately. A journal last opened before v0.1.23 may lack the chat title table. If you need the intermediate version on Linux, use the [v0.1.28 installer](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.28/install.sh). The regular installer selects the latest release.

1. Under the original account, start the [v0.1.28 host](https://github.com/sbooeshaghi/belltower/releases/tag/v0.1.28) and open a known conversation in each affected folder or profile. Check direct messages separately. Opening the journal adds the missing table. Installing the binary or viewing the sidebar alone leaves dormant journals unchanged.
2. Verify that the history loads and stop the host again. If ownership is unknown or the journal still reports an unsupported layout, keep the original intact. Never create an ownership file by hand.

Install the new version, restart the service and reopen a chat. Check its history, folder and host. The first open updates how the journal tracks tool requests and approvals. An older server cannot safely write to the upgraded journal. Keep any new work before considering a [rollback](development/releasing.md#deploy-the-router-and-clients).

## Troubleshooting

- If the launcher cannot find a helper, install it with the source commands
  above or put the extracted binaries in the same directory.
- When signed out, run `belltower login`. Configure a model with `belltower provider connect <connection>`.
- If a host is online but cannot create an isolated folder, check that its
  installation is complete. On Janelia, check the allocation and restart the
  service from the compute node. On a conventional Linux host, check
  `~/.local/share/belltower/engine/engine.log`. A missing subordinate ID range
  requires administrator help. Keep the [engine data directory](https://docs.docker.com/engine/security/rootless/tips/)
  on local storage. For private work, **Host folders · Only you** runs tools
  with your own access to the host.
- If the Linux service reports running but chat cannot connect, check the
  terminal's own account on the default port with
  `"$HOME/.local/bin/bt-tui" --server http://127.0.0.1:7400/ connections >/dev/null`.
  The service checks its own connection separately. If the terminal check
  succeeds, `belltower chat --server http://127.0.0.1:7400/` opens the running
  server directly. If you configured another port, use it in both commands.
- The local server port is busy: stop the existing Belltower server, or
  update the port in your signed-in profile’s `config.toml`.
- Local model readiness fails: start your local OpenAI-compatible
  backend, or switch providers with `belltower setup` and the TUI
  `/use` command.
