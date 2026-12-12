# Belltower

An agent-generated figure can be hard to review when the question lives in one person's chat and the commands that produced it live in a terminal log.

Belltower is an open-source Rust harness built around a **session trace**. It records who asked for what, which model answered, the reasoning it disclosed, and the tools it ran. That history powers live chat, offline review, and evaluations. Each chat has a working folder on its host. Export the recorded activity from a chat and its subagents together as one `.bttrace`.

**[Session trace specification](docs/session-trace.md)** · [Follow a multiplayer assay](docs/session-trace.md#a-multiplayer-assay) · [Download its trace](examples/recording/multiplayer-plate-reader.bttrace)

## Install Belltower

**Mac app v0.1.13** · macOS 13 or later · [Download for Apple silicon](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.13/Belltower-Apple-silicon-notarized.zip) · [Download for Intel](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.13/Belltower-Intel-notarized.zip) · [GitHub release and checksums](https://github.com/sbooeshaghi/belltower/releases/tag/v0.1.13)

Find your chip in **Apple menu → About This Mac**. Open the matching ZIP, drag **Belltower.app** into **Applications**, and open it. Both downloads are signed with Developer ID and notarized by Apple.

The v0.1.13 download uses Docker for **Open local chat**. In [the current source build](deploy/desktop/README.md#build-from-source), the app opens a private chat directly. Choose **Connect to LLM**, add a key or choose a local server, and send a message. Change the folder under the composer if needed. Web search and remote access are optional.

**Terminal chat** runs locally without Docker or an OpenSci account.

- [**Mac CLI**](docs/install.md#install-the-mac-cli) — Download the Apple silicon or Intel archive, expand it and run `./belltower`.
- [**Windows CLI**](docs/install.md#install-the-windows-cli) — Extract the x64 ZIP, keep all four executables together and run `.\belltower.exe` in PowerShell.
- [**Linux CLI or host**](docs/install.md#host-on-a-linux-server) — On x86-64 or arm64, run `curl -fsSL https://opensci.chat/install.sh | sh`, then `"$HOME/.local/bin/belltower"`. The [host guide](docs/agent-install.md) covers Docker and remote access.

**Ask your agent to install the Mac app**

> Install the notarized Belltower Mac app linked in the sbooeshaghi/belltower README. Choose the ZIP for my Mac, verify its published SHA-256, and put Belltower.app in Applications. Leave the first-open approval to me.

[Copy a prompt for the Mac app, Mac CLI, or Ubuntu host](https://opensci.chat/download/#agent)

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

With Rust installed, run a local model or set `OPENROUTER_API_KEY` in your shell. For this example, choose a chat model that supports tool calls.

```sh
git clone https://github.com/sbooeshaghi/belltower.git
cd belltower
cargo run --locked -p belltower -- workspace --port 7400
```

1. Open the workspace URL printed in the terminal. Enter your name and the token from the indicated file.
2. Choose **New chat** and enter the full path to `examples/workspace-assay` in your checkout. Select your model connection and enter the model name if it differs from the default. In an OpenRouter chat, the model picker lets you keep automatic routing or choose a serving provider.
3. Send `@agent read plate.csv and calculate the mean blank signal`. The two blank wells read 1 and 3, so the expected mean is **2**.
4. Open the **…** menu beside the chat in the sidebar and choose **Download trace (.bttrace)**. To open it offline, run `cargo run --locked --bin bt-record -- serve` in another terminal and choose the exported file in the viewer.

For a direct OpenAI run, choose a model and pin its effort with
`belltower run --connection openai --model gpt-6-astra --reasoning-effort medium --prompt "What is 17 + 28?"`.
The trace records the provider request for every tool round. [Model connections](docs/subsystems/providers-auth-and-models.md)

## Host it for a team

Install Belltower on Linux and run `belltower`. The installer starts a private server. Use `/setup` for providers, `/login` to link your ORCID, and `/host` to start remote access. In the Mac app, sign in with the same account and choose the host by name under **New chat**. Use `/invite` to invite another person. Docker is optional for private chat. [Linux setup and invitations](docs/agent-install.md)

For a team site with its own domain and ORCID client, use the reference host installer. [Own-domain installation](deploy/reference-host/README.md)

[Install and terminal usage](docs/install.md) · [Documentation](docs/README.md) · [MIT license](LICENSE)
