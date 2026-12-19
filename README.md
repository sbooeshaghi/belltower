# Belltower

<a href="crates/bt-web/src/workspace/sather/Sather.svg"><img src="crates/bt-web/src/workspace/sather/Sather-128.svg" width="128" height="128" alt="Sather Tower, the Belltower mark"></a>

Run a scientific task in a chat, [invite a collaborator](docs/collaboration.md), and inspect the evidence behind the result. Choose your own model and work on your Mac or a remote host. OpenSci connects people to that host. The host runs tools and keeps the journal.

Belltower is an open-source Rust harness built around a **session trace**. It records who asked for what, which model answered, the reasoning it disclosed, and the tools it ran. That history powers live chat, offline review, and evaluations. Each agent chat has a working folder on its host. Direct messages need neither a folder nor a model. Export the recorded activity from a chat and its subagents together as one `.bttrace`.

**[Session trace specification](docs/session-trace.md)** · [Follow a multiplayer assay](docs/session-trace.md#a-multiplayer-assay) · [Download its trace](examples/recording/multiplayer-plate-reader.bttrace)

**[Message a collaborator](docs/collaboration.md#message-someone)** through OpenSci even when both hosts are offline. To bring an agent into the chat, choose **Add agent**, select your host, check the folder and model in the composer, then use the **@agent** button. Everyone in the chat sees the request and the answer.

## Install Belltower

Already running Belltower? [Check the upgrade steps](docs/install.md#upgrading-an-existing-installation) before replacing a host with saved chats.

**Mac app v0.1.33** · macOS 13 or later · [Download for Apple silicon](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.33/Belltower-Apple-silicon-notarized.zip) · [Download for Intel](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.33/Belltower-Intel-notarized.zip) · [GitHub release and checksums](https://github.com/sbooeshaghi/belltower/releases/tag/v0.1.33)

Find your chip in **Apple menu → About This Mac**. Open the matching ZIP, drag **Belltower.app** into **Applications**, and open it. Both downloads are signed with Developer ID and notarized by Apple.

Open the app and **sign in with ORCID**. Choose **Connect to LLM** to use a saved API key, enter a new key or choose a local model. Web search is optional. Belltower starts private. Sharing is a separate choice.

Using a lab gateway such as LiteLLM? Select a host that can reach it and open **Settings → API keys → Add provider**. Enter the HTTPS base URL and key, then choose or enter a model. [Connect a custom provider](docs/install.md#custom-model-providers)

**Terminal chat** uses the same ORCID account. Over SSH, open the link on a trusted device and compare the code before approving. Belltower prepares isolated folders automatically on supported hosts. To work privately in your current directory with the tools installed there, run `belltower --native`.

- [**Mac CLI**](docs/install.md#install-the-mac-cli) — Download the Apple silicon or Intel archive, expand it and run `./belltower`.
- [**Windows CLI**](docs/install.md#install-the-windows-cli) — Extract the x64 ZIP, keep all four executables together and run `.\belltower.exe` in PowerShell.
- [**Linux CLI or host**](docs/install.md#host-on-a-linux-server) — On x86-64 or arm64, run `curl -fsSL https://opensci.chat/install.sh | sh`, then `"$HOME/.local/bin/belltower"`. The [host guide](docs/agent-install.md) covers Docker and remote access.

**Ask your agent to install the Mac app**

> Install the notarized Belltower Mac app linked in the sbooeshaghi/belltower README. Choose the ZIP for my Mac, verify its published SHA-256, and put Belltower.app in Applications. Leave the first-open approval to me.

[Copy a prompt for the Mac app, Mac CLI, or Ubuntu host](https://opensci.chat/download/#agent)

Belltower waits for temporary rate limits and reported credit holds. If a provider requires a top-up or a spending limit change, check the account and continue the chat. [Provider recovery](docs/subsystems/providers-auth-and-models.md#provider-limits-and-recovery)

## How it fits together

```mermaid
flowchart TD
    accTitle: Belltower module map
    accDescr: The browser reaches the server directly or through the team host. The CLI, terminal, and evaluation runner use the Rust client. A turn calls models and tools and writes events to SQLite. Recorded sessions supply the offline viewer, frozen trials for grading, and OpenTelemetry spans.

    web["<b>Browser workspace</b><br/>bt-web"] -->|local| api["<b>API and live events</b><br/>bt-server · bt-protocol"]
    web --> host["<b>Optional team host</b><br/>Sign-in and membership"]
    host --> api
    native["<b>CLI, terminal and trials</b><br/>belltower · bt-tui · bt-eval"] -->|bt-client| api
    api --> runtime["<b>Turns and subagents</b><br/>bt-runtime · bt-agent<br/>bt-context"]
    runtime --> models["<b>Model connections</b><br/>bt-providers · bt-auth<br/>bt-models · bt-readiness"]
    runtime --> tools["<b>Tools and execution</b><br/>bt-tools · bt-workspace<br/>bt-mcp"]
    runtime -->|bt-core events| journal[("<b>Session journal</b><br/>bt-session · SQLite")]
    journal --> review["<b>Review and grading</b><br/>.bttrace · bt-recorder<br/>Frozen trials · bt-eval"]
    journal --> spans["<b>OpenTelemetry export</b><br/>bt-otel"]
```

The arrows follow requests and recorded evidence. Project commands run in a local directory or a Docker worker dedicated to one workspace. The journal saves raw model output and commits events before clients see them. Evaluations run trials through the API and freeze the resulting sessions for grading. The standalone recorder, `bt-record`, can also capture existing Codex and Claude Code sessions. [Module and hosting index](docs/architecture/overview.md#workspace-structure) · [Recorder guide](docs/subsystems/standalone-recorder.md)

## Try it locally

With Rust installed, start a private chat in the sample directory. Native mode lets the agent work with your host permissions.

```sh
git clone https://github.com/sbooeshaghi/belltower.git
cd belltower
cargo build --locked --bin belltower --bin bt-server --bin bt-tui
cd examples/workspace-assay
../../target/debug/belltower --native
```

1. Sign in with ORCID and confirm the code shown in the terminal.
2. Use **/setup** to connect a provider if needed. Use **/model** to choose a model that supports tools.
3. Send `Read plate.csv and calculate the mean blank signal`. Review the proposed tool calls. The two blank wells read 1 and 3, so the expected mean is **2**.

For a direct OpenAI run, choose a model and pin its effort with
`belltower run --connection openai --model gpt-6-astra --reasoning-effort medium --prompt "What is 17 + 28?"`.
The trace records the provider request for every tool round. [Model connections](docs/subsystems/providers-auth-and-models.md)

## Host it for a team

Run `belltower` on Linux and sign in with ORCID. Use `/setup` for providers, `/host` to turn on remote access and `/invite` to invite someone. On your Mac, sign in with the same ORCID and select the host under **New chat**. [Linux setup and invitations](docs/agent-install.md)

For a team site with its own domain and ORCID client, use the reference host installer. [Own-domain installation](deploy/reference-host/README.md)

[Install and terminal usage](docs/install.md) · [Documentation](docs/README.md) · [MIT license](LICENSE) · [Light recording and license](deploy/desktop/macos/Sather/NOTICE.md)
