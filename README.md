# Belltower

Belltower is an open-source Rust agent harness for doing science with AI agents.

Researchers share a session through a Rust terminal client. The server runs the
model and tools, records each event in SQLite, and streams committed events to
connected clients. Messages, tool results, disclosed reasoning and raw provider
responses can be inspected during a task or exported afterward.

## Quick Start

From a source checkout:

```bash
cargo run -p belltower --
```

The launcher starts a local Belltower server when needed, creates or resumes a
session, and opens the TUI.

Authenticate a provider:

```bash
cargo run -p belltower -- login
```

Kimi K3 uses the native HTTP loop with `MOONSHOT_API_KEY` (or `KIMI_API_KEY`)
and `/use kimi kimi-k3`. This supports text, exposed reasoning, and tools;
image/video input is not supported yet. See the [provider contract](docs/subsystems/providers-auth-and-models.md#native-kimi-k3).

Then use the TUI:

```text
/connection          # list or switch connections
/models              # list models for the current connection
/use <conn> <model>  # switch this session
/defaults ...        # set future-session defaults
/help                # list commands
```

Headless one-shot mode uses the same runtime, protocol client, and session store
as the TUI:

```bash
cargo run -p belltower -- run --prompt "Summarize this project"
```

## Shared scientific sessions

### Browser workspace

Run the app on the machine holding the project files. From a source checkout:

```sh
cargo run -p belltower -- workspace --host 127.0.0.1 --port 7400
```

With installed binaries, run `belltower workspace --host 127.0.0.1 --port 7400`.
Open the printed workspace URL, enter your display name and paste the token
from the file printed by the server. In a hosted workspace, **New chat** opens a conversation immediately. Rename it with the pencil beside its title. Local setups can also choose a project directory and connection. Messages go directly to the shared chat. Mention `@agent` to ask the selected
agent to work with that history. Search the model picker by provider or model
name to change the model for subsequent turns in this session. **Add agent**
opens a child session for delegated work.

A second browser can join the same server under another name, select the
chat in the sidebar, or open **Copy task link**. For a remote teammate, use the
SSH tunnel below and open the same task path on their forwarded address.
Supply the token separately. Everyone holding it has full workspace access.
Display names are self-declared and the People list reflects contributors.
**Export** downloads the root and child sessions together. The header shows
when the archive is being prepared and names the file when the download starts.
The button then reads **Export again** for that chat until the page reloads.

The Rust server serves the browser assets, persists events to SQLite and
streams committed events to clients. The browser resumes on refresh with a 12-hour HTTP-only session cookie. The sidebar previews files in the current project. Every hosted chat shares the same workspace directory. This app can also be hosted in a desktop webview.

### Container workspace

To give one collaborating team its own filesystem and shell, start a workspace
container and attach the same native server. From the repository root:

```sh
docker build -f containers/workspace/Dockerfile -t belltower-workspace .
docker run -d --name assay --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges --tmpfs /tmp \
  --mount type=volume,source=assay-files,target=/workspace belltower-workspace
cargo run -p belltower -- workspace --container assay --port 7401
```

Use **New chat** in the printed workspace URL. All chats and child agents on
that server share `/workspace`. File tools, shell commands, project skills and
validation discovery run in the container. To contribute a dataset, copy it
into the workspace (for example, `docker cp plate.csv assay:/workspace/`).
The example image includes Python and runs tools as the unprivileged
`scientist` user. Put additional analysis packages in a derived image.

The host retains model credentials, approvals and a separate SQLite journal
per container ID. **Download task trace** exports recorded evidence. Retrieve
a figure separately with `docker cp assay:/workspace/figure.svg ./figure.svg`.
Stop and restart the same container to resume its journal. A replacement
container starts a fresh journal, even when it uses the same data volume.
Use a separate server and container for each independent team. This version
requires host MCP tools to be disabled for container-backed servers.

To reproduce the local/container comparison, build the image above, then run:

```sh
cargo build --locked -p bt-server -p bt-recorder
python3 scripts/workspace_assay_acceptance.py --bin-dir target/debug --out /tmp/belltower-assay
```

The acceptance test uses a scripted provider, checks known plate-reader means,
compares both SVGs, and verifies the exported tool records and raw stream bytes.
It retains a figure and a `.bttrace` per backend in the output directory.

### Terminal clients

Start a persistent server on the machine with the project, model credentials
and space for the trace. SQLite is written there throughout execution.

```sh
bt-server --host 127.0.0.1 --port 7400 --database /srv/belltower/team.sqlite
```

Connect over an SSH tunnel (`ssh -L 7401:localhost:7400 research-host`).
Each teammate uses a private local copy of the server's current bearer-token
file. The server creates it under its Belltower config directory at
`server-auth/http_127_0_0_1_7400.token` on startup. The project path is on the
server. For example, the first participant starts a session and the second
joins the session ID shown by the client:

```sh
belltower chat --server http://localhost:7401/ --token-file ./team.token \
  --participant Ada --connection openrouter --project-root /srv/projects/study

belltower chat --server http://localhost:7401/ --token-file ./team.token \
  --participant Lin --session-id "$SESSION_ID"
```

Names label submitted messages, including queued messages. Collaborators
sharing a server token have the same authority over its sessions and workspace.
Delegated agents retain their own child session and branch lineage.

Set `OPENROUTER_API_KEY` on the server for OpenRouter or select a local
reasoning model with `/use ollama qwen3.5:latest`. A successful completion must
contain readable provider reasoning. A missing trace produces a recorded
failure before tool execution. Web search uses the existing Exa provider and
`EXA_API_KEY` on the server.

## Install

- Cargo from a source checkout: `cargo install --path crates/bt-server && cargo install --path crates/bt-tui && cargo install --path crates/belltower`
- Release archive: download the matching `belltower-<version>-<target>` archive
  from GitHub Releases and keep `belltower`, `bt-server`, and `bt-tui` in the
  same directory on your `PATH`.
- Source checkout: `cargo run -p belltower --`

Version 0.1 deliberately does not publish workspace crates to crates.io.
The supported distribution paths are GitHub release archives and a source
checkout; the workspace crates are implementation details, not a public Rust
crate API.

See [`docs/install.md`](./docs/install.md) for platform notes and verification
steps.

## Development

Useful checks:

```bash
cargo fmt --all
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Workspace conventions:

- Rust edition `2024`
- Cargo `resolver = "2"`
- shared workspace dependencies
- SQLite-backed local storage via `rusqlite`
- `#![forbid(unsafe_code)]` in every crate

## Documentation

- docs index: [`docs/README.md`](./docs/README.md)
- install guide: [`docs/install.md`](./docs/install.md)
- architecture overview: [`docs/architecture/overview.md`](./docs/architecture/overview.md)
- session bundles and trace sync: [`docs/architecture/session-bundles-and-trace-sync.md`](./docs/architecture/session-bundles-and-trace-sync.md)
- subsystem map: [`docs/planning/subsystem-parity-matrix.md`](./docs/planning/subsystem-parity-matrix.md)
- development rules: [`AGENTS.md`](./AGENTS.md)

## License

[MIT](./LICENSE)

### Native trials and evaluation

Use `belltower eval run` to repeat a rubric-defined task across models and seeds,
`eval grade` for native grader subagents, and `eval inspect/review/compare` for human
review of frozen traces. Coding tasks support evaluator-owned executable tests;
`eval report RUN... --out review.html` puts disagreements, code, test output and
runner/grader transcripts together in an offline review page.
See [Native evaluations](docs/subsystems/native-evaluations.md)
and the tasks in [`examples/evals`](examples/evals).

### Standalone session recording

Capture, review and share existing Codex or Claude sessions with the native
`bt-record` binary; no Belltower agent server or provider setup is needed.

```sh
cargo install --locked --path crates/bt-recorder --bin bt-record
bt-record attach /path/to/session.jsonl --follow --view live.html
```

Use the returned session ID with `bt-record share SESSION --out session-review`.
The local review folder includes offline HTML, exact raw evidence and checksums.
Packages are unredacted by default and never uploaded automatically. Use
`share --redact-secrets` for a separate common-secret-scrubbed derivative. See the
[recorder guide](docs/subsystems/standalone-recorder.md).

Add `--children` to attachment to discover Codex child sessions or Claude subagent
sidecars. `share ROOT_SESSION --children --out task-review` freezes the whole
captured task with a searchable combined timeline and independently verifiable
session bundles. The task package can be imported without the original files.

For a single uploadable file, use `bt-record pack ROOT_SESSION --out task.bttrace`.
`bt-record ingest task.bttrace` validates it and prints the versioned webapp JSON
contract. The archive contains session logs and their task graph; referenced
papers, datasets and workspace files are not bundled. See the
[portable task contract](docs/subsystems/portable-task-contract.md).

Run `bt-record serve` to open the [local web viewer](docs/subsystems/task-web-viewer.md)
at `http://127.0.0.1:8787`. Upload a `.bttrace` to follow the whole task and child
sessions over time, inspect events, and read or download their original evidence.
