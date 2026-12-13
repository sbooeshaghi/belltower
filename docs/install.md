# Installing Belltower

`belltower` starts the harness. `bt-server` serves the authenticated local API,
`bt-tui` is the terminal client, and `bt-record` opens exported traces offline.

[Mac app](#install-the-mac-app) · [Mac CLI](#install-the-mac-cli) · [Windows CLI](#install-the-windows-cli) · [Linux CLI or host](#host-on-a-linux-server)

## Install the Mac app

Visit [Download Belltower](https://opensci.chat/download/) and choose **Apple silicon** or **Intel**. Apple menu → **About This Mac** identifies your chip. The app requires macOS 13 or later. Open the ZIP, move **Belltower.app** to **Applications**, and open it. Both downloads are signed with Developer ID and notarized by Apple.

Open Belltower, sign in with ORCID in the system browser and confirm the matching code. Choose **Connect to LLM** to connect a model. Web search is optional. To join a host, reopen the invitation and choose **Open in Belltower**. Remote access is separate from sign-in.

## Install the Mac CLI

In the [latest GitHub release](https://github.com/sbooeshaghi/belltower/releases/latest), expand **Assets**. Choose the archive ending in `aarch64-apple-darwin.tar.gz` for Apple silicon or `x86_64-apple-darwin.tar.gz` for Intel. Run `shasum -a 256` on the downloaded file and compare it with its entry in the same release’s `SHA256SUMS`.

Expand the archive and keep the four executables and the `belltower-host/` directory together. The latter contains the controller and the matching Docker runtime manifest. Run `./belltower` and sign in with ORCID. For a headless terminal use `./belltower login --device-auth`. [Apple’s guidance on opening apps](https://support.apple.com/en-us/102445)

To make `belltower` available in any terminal, move the extracted folder to a permanent location. For example, create an **Applications** folder inside your home folder if needed, move the extracted folder there and name it **BelltowerCLI**. Add this line to `~/.zshrc` and open a new terminal.

```sh
export PATH="$HOME/Applications/BelltowerCLI:$PATH"
```

Then run `belltower doctor` to check the launcher, helpers and model configuration.

## Install the Windows CLI

In the [latest GitHub release](https://github.com/sbooeshaghi/belltower/releases/latest), expand **Assets** and download the ZIP ending in `x86_64-pc-windows-msvc.zip` for Windows x64. In PowerShell, run `Get-FileHash -Algorithm SHA256` followed by the ZIP path. Compare the hash with that filename’s entry in the same release’s `SHA256SUMS`.

Choose **Extract All** and keep all four `.exe` files together. Open PowerShell in the extracted folder and run

```powershell
.\belltower.exe --version
.\belltower.exe doctor
```

Verify the version and check that both **server binary** and **tui binary** show `[ok]`. Run `.\belltower.exe` and sign in with ORCID. The standalone CLI can chat without a worker. For isolated tools, use a host with the Belltower worker installed.

## Host on a Linux server

Run these commands locally or over SSH as the account that will own Belltower. The release includes the server, terminal UI and OpenSci connector for x86-64 and arm64 Linux.

```sh
curl -fsSL https://opensci.chat/install.sh | sh
"$HOME/.local/bin/belltower"
```

The installer verifies the release. A fresh installation leaves the service stopped. Start Belltower and sign in with ORCID. On SSH, open the link on another device, check the code and approve. Running `belltower login --device-auth` also starts this flow.

The first chat starts a private server. Type a message and press Return. If a model is missing, setup preserves the draft for review. Sign-in, provider setup and model-only replies work without Docker. Tools, project context and files require the worker. Belltower does not automatically grant access to the host’s home directory.

- Press `/` at an empty prompt or `Ctrl+O` while writing. Type to filter, use the arrow keys to move, and press Return to choose. Esc closes the menu and restores your draft.
- Choose **/setup → Model provider**, then pick a provider. [Approve a saved key](#reuse-a-personal-key), add one or connect a local model. Web search is optional.
- Choose **/resume** to find a recent chat or **/new** to start another. Press `?` at an empty prompt to see shortcuts. Esc stops a running reply. Use `/quit` to exit.

Use `/host` to enable remote access. Open the link and approve the matching host with the same ORCID. Select its name under **New chat** on your Mac. Use `/invite` to add someone. Sign out with `/logout` or `belltower logout`. Sign in again after restarting a Linux machine. Its native session lives in volatile storage.

Use `belltower host status` to check the connection and `belltower host stop` to disconnect. Use `belltower service containers` to enable an accessible Docker engine. `belltower service stop` and `belltower service start` control the whole server. Host identity and workspace access live in `~/.belltower-host`. The personal chat journal and provider settings live in the owner's Belltower config directory.

The Linux launcher uses a systemd user service when available and otherwise starts a detached process. A private service needs a valid account. Rerunning the installer verifies and repairs the release. Restart a running service when its users are ready.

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
belltower login
belltower status
```

Expected result:

- `belltower --version` prints the installed version.
- `belltower doctor` prints structured connection and auth checks.
- `belltower status` prints the configured defaults and readiness
  state.

## Choose providers

### Reuse a personal key

Sign in on each machine with the same ORCID. Opening a chat and publishing a host are separate choices.

1. In **Settings → API keys**, add a key for the intended provider and check its endpoint. You can also use [OpenSci API keys](https://opensci.chat/connect/keys).
2. On your second installation, choose the matching provider in `/setup model` or `/setup search` and allow access to the saved key. From the command line, use `belltower credentials allow model openrouter` or `belltower credentials allow search exa`.
3. Check the grant with `belltower credentials status search exa`. Use `belltower credentials disconnect search exa` to withdraw this installation’s access. Removing a saved account key affects every installation using it. To invalidate an exposed key, revoke it with its provider.

OpenSci encrypts eligible API keys at rest. Each grant is tied to an installation and a provider endpoint. The router and the authorized controller can see a key during use. Replacement applies to subsequent lookups. Local backends, environment references, provider OAuth and endpoints that cannot use the vault have separate credential requirements. A collaborator can use the host’s configured capabilities and incur charges without seeing its keys.

### Connect providers

A local model needs no API key. For OpenRouter chat and Exa search, run the following after ORCID sign-in.

```bash
belltower provider connect openrouter
belltower web connect exa
belltower web configure exa
belltower
```

Choose **openrouter** when creating a chat. For OpenAI search, use `openai` in the two web commands.
Saving a key does not test it. Use `belltower credentials test model openrouter` to check model access. The search check, `belltower credentials test search exa`, runs a one-result search and may incur a charge. If the provider denies access, check the key’s permissions, repeat the corresponding connect command above and test again.

Use **Settings → API keys** in the signed-in app or `belltower credentials` in a terminal. For browser access, use a host link and sign in with ORCID.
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

Sign in once with `belltower login --device-auth` before running non-interactive tasks. A signed-out task exits with `login_required`. For example, try

```bash
belltower run --prompt "Explain the law of large numbers"
printf 'Give a short worked example\n' | belltower run
```

This path still auto-starts `bt-server`, creates a normal Belltower
session, sends the prompt through `bt-client`, and records the same
runtime/session telemetry as the TUI. Use `--json` when a caller needs
the session id, branch id, selected connection/model, and assistant
text as structured output.

For a direct OpenAI or OpenRouter connection, add `--reasoning-effort medium`
to request that effort for the full session. Each subsequent call after a tool
uses the same setting. Supported values depend on the model.

To run against an existing native server, pass its URL and the private client token file. Keep the gateway’s credential separate.
That server supplies the model and search credentials and interprets the project path.
Omitting `--connection` uses the server's default. Omitting `--project-root`
uses `/workspace` with a container worker. Use `--project-root /workspace/Experiments` for a folder in that volume. Model-only chats have no project access. A trusted, explicitly configured native server uses its own filesystem paths. Browser collaborators sign in through OpenSci.

```sh
belltower run --server http://127.0.0.1:7400 --token-file ./private-client.token \
  --project-root /workspace --prompt "Summarize the shared CSV"
```

## Troubleshooting

- If the launcher cannot find a helper, install it with the source commands
  above or put the extracted binaries in the same directory.
- When signed out, run `belltower login`. Configure a model with `belltower provider connect <connection>`.
- The local server port is busy: stop the existing Belltower server, or
  update the port in your signed-in profile’s `config.toml`.
- Local model readiness fails: start your local OpenAI-compatible
  backend, or switch providers with `belltower setup` and the TUI
  `/use` command.
