# Installing Belltower

`belltower` starts the harness. `bt-server` serves the API and browser chat,
`bt-tui` is the terminal client, and `bt-record` opens exported traces offline.

[Mac app](#install-the-mac-app) · [Mac CLI](#install-the-mac-cli) · [Windows CLI](#install-the-windows-cli) · [Linux CLI or host](#host-on-a-linux-server)

## Install the Mac app

Visit [Download Belltower](https://opensci.chat/download/) and choose **Apple silicon** or **Intel**. Apple menu → **About This Mac** identifies your chip. The app requires macOS 13 or later. Open the ZIP, move **Belltower.app** to **Applications**, and open it. Both downloads are signed with Developer ID and notarized by Apple.

For an invitation, open the original link and choose **Open in Belltower**. The app opens a private chat without Docker or an account. On first send, each chat gets its own folder under `~/Belltower` unless you select a folder. Choose **Connect to LLM**, add a provider key or select a local model server, then send your message. Use the folder button to work elsewhere. **Add web search** is optional. [Desktop guide](../deploy/desktop/README.md) · [Copy an installation prompt for your agent](https://opensci.chat/download/#agent)

## Install the Mac CLI

In the [latest GitHub release](https://github.com/sbooeshaghi/belltower/releases/latest), expand **Assets**. Choose the archive ending in `aarch64-apple-darwin.tar.gz` for Apple silicon or `x86_64-apple-darwin.tar.gz` for Intel. Run `shasum -a 256` on the downloaded file and compare it with its entry in the same release’s `SHA256SUMS`.

Expand the archive and keep all four executables together. If macOS prompts on first open, review [Apple’s guidance](https://support.apple.com/en-us/102445). In Terminal, type `cd` followed by a space, drag the extracted folder into the window, and press Return. Run `./belltower --version` to verify the install and `./belltower` to open a terminal chat. A local CLI chat runs without Docker or OpenSci sign-in.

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

Check that the version matches the release and that both **server binary** and **tui binary** show `[ok]`. Run `.\belltower.exe` for a local terminal chat. To work in a project, add the extracted folder to your user **Path**, open a new PowerShell window in the project and run `belltower`. The OpenSci host installer below is for Linux.

## Host on a Linux server

Run these commands locally or over SSH as the account that will own Belltower. The release includes the server, terminal UI and OpenSci connector for x86-64 and arm64 Linux.

```sh
curl -fsSL https://opensci.chat/install.sh | sh
"$HOME/.local/bin/belltower"
```

The installer verifies the release, starts a private server on loopback and offers Docker for shared tools and files. Press Return for private use. The current build downloads the container image only when you enable containers. Choose Docker for collaborators who need to run tools or edit files. An existing rootless engine also works. Installing system packages or granting Docker group access requires administrator authorization. For an unattended private installation use `sh -s -- --no-prompt` in place of `sh`.

Run `belltower` and type a message. Press Return to send. If your model needs setup, Belltower keeps your draft while you connect a provider. Review the draft and press Return again to send it.

- Press `/` at an empty prompt or `Ctrl+O` while writing. Type to filter, use the arrow keys to move, and press Return to choose. Esc closes the menu and restores your draft.
- On the host, choose **/setup → Model provider**, then choose a provider. For supported providers, choose **Sign in with ORCID** to use an OpenSci account key. Web search and remote access are optional.
- Choose **/resume** to find a recent chat or **/new** to start another. Press `?` at an empty prompt to see shortcuts. Esc stops a running reply. Use `/quit` to exit.

Use `/login` on Linux to link your ORCID. Open the printed link on a trusted device, compare the eight-character code and approve. To allow remote connections, choose **Start remote access** in `/host`. From the shell, `belltower host` combines both steps. Sign in with the same account from the Mac app and choose the host under **New chat**, or open the printed host link in your browser. Use `/invite` to invite someone under their own account. Choose the chat audience separately. On a native host guests can exchange messages. Use a shared container for collaborative tools and files.

Use `belltower host status` to check the connection and `belltower host stop` to disconnect. Use `belltower service containers` to enable an accessible Docker engine. `belltower service stop` and `belltower service start` control the whole server. Host identity and workspace access live in `~/.belltower-host`. The personal chat journal and provider settings live in the owner's Belltower config directory.

The installer uses a systemd user service when available and otherwise starts a detached process. To keep a systemd user service running after the last logout or start it at boot, the account may need lingering enabled by its administrator. Rerunning the installer verifies and repairs the release. To switch an already-running service to the newly installed binaries, stop and start it when its users are ready.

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
belltower status
```

Expected result:

- `belltower --version` prints the installed version.
- `belltower doctor` prints structured connection and auth checks.
- `belltower status` prints the configured defaults and readiness
  state.

## Choose providers

### Reuse a personal key

You can approve a key for a standalone CLI without enabling remote access. To save a key in advance, sign in with ORCID at [Personal provider keys](https://opensci.chat/connect/keys) or open **Settings → API keys → Manage OpenSci keys**.

**On a local machine or over SSH**

1. On the machine that should receive the key, open `/setup model` or `/setup search`, select a supported provider and choose **Sign in with ORCID**. From a shell, use `belltower credentials use-account model openrouter` for OpenRouter or `belltower credentials use-account search exa` for Exa.
2. Open the printed link in a browser on any trusted device. Sign in with your ORCID. Check the provider and endpoint, and compare the eight-character code with your terminal. Only approve a request you started.
3. Leave **Replace saved key** blank and choose **Use saved key in CLI**. For a new key, enter it in the browser and choose **Save and use in CLI**.
4. Return to the CLI and wait for confirmation. If the five-minute request expires, start again. In chat, Esc cancels approval and returns to your draft. The shell command saves the key on that installation. Use `/setup` to choose your defaults.

Repeat these steps for a second installation. To check a copy later, run `belltower credentials status model openrouter` or `belltower credentials status search exa`.

**On a shared host**

Open **Settings → API keys** to see model and search keys together. Signing in keeps your existing keys in place. The private Mac app and online hosts you own show matching OpenSci keys next to the installed keys. Choose **Copy to this Mac** or **Copy to this host** and confirm the provider endpoint before saving or replacing a key. Both clients use the host’s copy.

When you return to a private chat, just send a message. If macOS needs permission to use the saved model key, it asks at that point. Denying access keeps the draft. If the search key needs separate permission, choose **Enable** next to web search in a new chat or **Enable web search** in the reply box.

Invited participants sign in with their own ORCID. Shared chats can incur charges on the host’s key. Participants can use the configured provider without receiving the key or supplying their own.

Each installation keeps its copy across chats, restarts and sign-ins. Changing the account copy affects future imports. Repeat approval to replace an installed copy, or remove it in host settings or with `belltower credentials remove model openrouter` for OpenRouter. To invalidate a key everywhere, revoke it with the provider.

### Configure an installation directly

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
Saving a key does not test it. Use `belltower credentials test model openrouter` to check model access. The search check, `belltower credentials test search exa`, runs a one-result search and may incur a charge. If the provider denies access, check the key’s permissions, repeat the corresponding login command above and test again.

To manage keys from the local browser, start `belltower workspace --manage-keys`
on loopback. Open **Settings → API keys** and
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
Omitting `--connection` uses the server's default. Omitting `--project-root`
uses `/workspace` with a container worker. A normal local launch uses the current
directory and resolves relative paths there. When attaching to a native server
with `--server`, pass an absolute `--project-root` on that host. This also
applies to an SSH port forward through localhost. For a container subfolder, use its full path, for example
`--project-root /workspace/Experiments`. On the public team site,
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
