# Belltower

An agent-generated figure can be hard to review when the question lives in one person's chat and the commands that produced it live in a terminal log.

Belltower is an open-source Rust harness for working with AI agents, alone or with a team. A **workspace** holds the files that people and agents share. A **chat** records who asked for what, which tools ran, and what the model returned, including any reasoning it exposed. Export a chat and its subagent sessions as one `.bttrace` for offline review. Project files stay in the workspace.

## How it fits together

```mermaid
flowchart TD
    accTitle: Belltower module map
    accDescr: The browser and terminal reach the same server. A team host can check browser access. The runtime calls models and project tools and records events in SQLite. The recorder exports the session for offline review.

    web["Browser<br/>bt-web"] -->|local| api["Server API and live events<br/>bt-server · bt-protocol"]
    web --> host["Optional team host<br/>Sign-in and chat access"]
    host --> api
    tui["Terminal<br/>bt-tui · bt-client"] --> api
    api --> runtime["Agent runtime<br/>bt-runtime<br/>bt-agent · bt-context"]
    runtime --> models["Local or hosted models<br/>bt-providers · bt-auth"]
    runtime --> tools["Project tools<br/>bt-tools · bt-workspace<br/>Local directory or Docker"]
    runtime --> journal[("Session journal<br/>bt-session · SQLite")]
    journal --> trace["Export and offline viewer<br/>bt-recorder · bt-record"]
```

The team host gives each workspace its own server, journal, and Docker worker. SQLite stores the original model stream alongside the session events. The server sends each event to clients after saving it. The standalone recorder can also capture existing Codex and Claude Code sessions. [Architecture](docs/architecture/overview.md) · [Recorder guide](docs/subsystems/standalone-recorder.md)

## Try it locally

With Rust installed, run a local model or set `OPENROUTER_API_KEY` in your shell. For this example, choose a model that exposes reasoning and supports tool calls.

```sh
git clone https://github.com/sbooeshaghi/belltower.git
cd belltower
cargo run --locked -p belltower -- workspace --port 7400
```

1. Open the workspace URL printed in the terminal. Enter your name and the token from the indicated file.
2. Choose **New chat** and enter the full path to `examples/workspace-assay` in your checkout. Select your model connection and enter the model name if it differs from the default.
3. Send `@agent read plate.csv and calculate the mean blank signal`. The two blank wells read 1 and 3, so the expected mean is **2**.
4. Use **Export task trace** in the chat header to save the chat. To open it offline, run `cargo run --locked --bin bt-record -- serve` in another terminal and choose the exported file in the viewer.

[Install and terminal usage](docs/install.md) · [Host a team workspace](deploy/reference-host/README.md) · [Documentation](docs/README.md) · [MIT license](LICENSE)
