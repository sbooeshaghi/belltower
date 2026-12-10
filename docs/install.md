# Installing Belltower

`belltower` starts the harness. `bt-server` serves the API and browser chat,
`bt-tui` is the terminal client, and `bt-record` opens exported traces offline.

## Install the Mac app

Visit [Download Belltower](https://opensci.chat/download/) and choose **Apple silicon** or **Intel**. Apple menu → **About This Mac** identifies your chip. Open the ZIP, move **Belltower.app** to **Applications**, and open it. This preview is ad-hoc signed. Apple notarization is pending. [Apple’s first-open guidance](https://support.apple.com/en-us/102445)

For an invitation, open the original link and choose **Open in Belltower**. To host a workspace on your Mac, start Docker and choose **New workspace**. Local use needs no OpenSci account. [Desktop guide](../deploy/desktop/README.md) · [Copy an installation prompt for your agent](https://opensci.chat/download/#agent)

## Install the Mac CLI

Download the v0.1.3 CLI archive for [Apple silicon](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.3/belltower-v0.1.3-aarch64-apple-darwin.tar.gz) or [Intel](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.3/belltower-v0.1.3-x86_64-apple-darwin.tar.gz). Run `shasum -a 256` on the downloaded file and compare it with its entry in the release’s [SHA256SUMS](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.3/SHA256SUMS).

Expand the archive and keep all four executables together. In Terminal, type `cd` followed by a space, drag the extracted folder into the window, and press Return. Run `./belltower --version` to verify the install and `./belltower` to open a terminal chat. A local CLI chat runs without Docker or OpenSci sign-in.

To make `belltower` available in any terminal, move the extracted folder to a permanent location. For example, create an **Applications** folder inside your home folder if needed, move the extracted folder there and name it **BelltowerCLI**. Add this line to `~/.zshrc` and open a new terminal.

```sh
export PATH="$HOME/Applications/BelltowerCLI:$PATH"
```

Then run `belltower doctor` to check the launcher, helpers and model configuration.

## Host on a Linux server

For a fresh host that you or an agent will set up over SSH, follow the [agent installation guide](agent-install.md). It covers the server commands, owner approval on a Mac, and a collaborator's invitation.

On x86-64 or arm64 Linux, run this in your SSH session as the user who will run Belltower. The CLI and its helpers include their C runtime. Release checks cover Ubuntu 24.04 and Oracle Linux 9 with glibc 2.34.

```sh
curl -fsSL https://opensci.chat/install.sh | sh
```

The installer verifies the GitHub release checksum, places the binaries in `~/.local/bin`, and offers **Local chat** or **Host**. Local chat runs on this machine without Docker or OpenSci sign-in. Model providers have their own configuration. **Host** uses the local Docker Engine accessible to your account, including a rootless engine. On Ubuntu and Oracle Linux 9, the installer can set up Docker and start it at boot. It asks separately before granting the account root-level access through the Docker group. After your approval, it starts the host as your user or tells you to reconnect over SSH and run `"$HOME/.local/bin/belltower" host`. [Docker access and unattended setup](agent-install.md#unattended-installs-and-docker-access)

Press Enter to finish installation without starting either mode. For scripts, pipe to `sh -s -- --no-prompt`. Run the printed executable path if your shell cannot find `belltower`. Rerun the OpenSci installer to upgrade or repair missing and damaged files. A v0.1.3 or newer tagged installer downloads its own release. The installer verifies a replacement before switching the CLI and keeps the host state and Docker volumes. If an older gateway is running, stop it when ready and start it again to use the new runtime.

From a source checkout, `./deploy/routed-host/install` builds the Linux host launcher and controller with Rust, Git and Python 3.11+. The source installation builds the Docker images on first start. The binary release includes prebuilt images.

You can start hosting later from the terminal.

```sh
belltower host
```

Open the approval link on your own computer, match the code, and sign in with ORCID. Once connected, the terminal gives you an **Open in Belltower** link and a **Continue in browser** link. You can also use the HTTPS link in the Mac app under **Join**. Sign in as the owner to manage provider keys in Settings or use **Invite to workspace** to invite someone else.

The gateway runs in the background after setup and restarts with Docker. Use `belltower host status` to see the current connection or approval, `belltower host stop` to stop serving, and `belltower host` to start again. The default data directory is `~/.belltower-host`. If you use `--state /path/to/data`, supply it for each command. Keep that directory and its Docker volumes together when moving a server.

For a previously enrolled Ubuntu host, stop its old `host.py serve` process when you are ready to switch, then run `belltower host` under the same account, with the original state directory and Docker engine. Existing verified registration, workspace links, memberships and files carry over.

For a team site on your own domain with its own ORCID client, use the reference host installer. [Team installation guide](../deploy/reference-host/README.md)

## Option 1: Cargo From A Source Checkout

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

## Option 2: Release Archive

For a version with a published release archive, use the following steps.

1. Download the archive for your platform from GitHub Releases.
2. Unpack it into a directory such as `~/bin/belltower`.
3. Add that directory to `PATH`.
4. Keep the binaries together and retain the accompanying `belltower-host` directory on Linux.

The server includes the default agent prompts. To supply your own, set
`BELLTOWER_DATA_DIR` to a directory containing `prompts/00-core.md`.
[Prompt files and selection](subsystems/tools-context-and-approvals.md#instructions-and-skills)

If macOS prompts on first open, verify the archive’s checksum and review [Apple’s instructions for opening downloaded software](https://support.apple.com/en-us/102445).

## Development From A Source Checkout

Use this when developing Belltower:

```bash
git clone https://github.com/sbooeshaghi/belltower.git
cd belltower
cargo run -p belltower --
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
belltower status
```

Expected result:

- `belltower --version` prints the installed version.
- `belltower doctor` prints structured connection and auth checks.
- `belltower status` prints the configured defaults and readiness
  state.

## Choose providers

A local model can run without a provider key. For OpenRouter, store your model
key with the launcher. Web search has a separate login. For example, these
commands use OpenRouter for chat and Exa for search.

```bash
belltower login openrouter
belltower web login exa
belltower web configure exa
belltower workspace --port 7400
```

Choose **openrouter** when creating a chat. For OpenAI search, use `openai` in the two web commands.
To manage keys from the local browser, start `belltower workspace --manage-keys`
on loopback. In Settings, choose **Model providers** or **Web search** and
enter the administrator token from the separate file named at startup.
Keep that file private when sharing the workspace join token. A local shell
runs with the permissions of the OS user who launched it. Use the team install
with container workspaces for collaborators who need isolated shell access.
If your key has OpenAI alpha access, enable `openai_alpha` in `config.toml` to search for snippets and read numbered passages.
Direct HTTP fetch is the default and needs no key. On a team installation the administrator
configures the providers on the controller. [Team credential setup](../deploy/reference-host/README.md#provider-keys) · [Web adapters](subsystems/tools-context-and-approvals.md#web-retrieval-providers)

To use a compatible internal gateway such as LiteLLM, add a named connection
to your Belltower `config.toml` and set the named environment variable for
the controller. Supply your own endpoint and model ID.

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
hosted workspaces.

## Headless Use

Use `belltower run` for scripts, benchmarks, and non-interactive checks:

```bash
belltower run --prompt "Summarize this repository"
printf 'Write a short test plan for this repo\n' | belltower run
```

This path still auto-starts `bt-server`, creates a normal Belltower
session, sends the prompt through `bt-client`, and records the same
runtime/session telemetry as the TUI. Use `--json` when a caller needs
the session id, branch id, selected connection/model, and assistant
text as structured output.

For a direct OpenAI or OpenRouter connection, add `--reasoning-effort medium`
to request that effort for the full session. Each subsequent call after a tool
uses the same setting. Supported values depend on the model.

To run against an existing native server, pass its URL and join-token file.
That server supplies the model and search credentials and interprets the project path.
Omitting `--connection` uses the server's default. On the public team site,
collaborators sign in through the browser.

```sh
belltower run --server https://harness.example.org --token-file ./join.token \
  --project-root /workspace --prompt "Summarize the shared CSV"
```

## Troubleshooting

- If the launcher cannot find a helper, install it with the source commands
  above or put the extracted binaries in the same directory.
- `belltower doctor` reports missing auth: run `belltower login
  <connection>` for the connection you want to use.
- The local server port is busy: stop the existing Belltower server, or
  update the server port in `~/.config/belltower/config.toml`.
- Local model readiness fails: start your local OpenAI-compatible
  backend, or switch providers with `belltower setup` and the TUI
  `/use` command.
