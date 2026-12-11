# System map

A chat has a stable session ID on one host. Its branch and settings identify the work to resume. The host resolves the working folder, model connection and credentials. The gateway resolves who can read or act on that chat. A local client can use the harness without enrolling the host in OpenSci.

```mermaid
flowchart LR
  T[Terminal and headless CLI] --> C[bt-client]
  C --> S[Native server]
  UI[Mac or web workspace] --> G[Host gateway]
  UI --> R[OpenSci discovery and relay]
  R -->|host-pinned TLS| G
  G -->|authorized session operation| S
  S --> RT[Runtime and turn loop]
  RT --> CT[Context and model adapter]
  RT --> TL[Tool registry]
  TL --> F[Session folder or container worker]
  TL --> W[Search, fetch and MCP adapters]
  RT --> J[(Host journal and raw bytes)]
  J -->|committed events| S
  J --> E[Archive, OpenInference and evaluation]
  EX[Codex and Claude session files] --> REC[bt-record]
  REC --> E
```

The native browser workspace can also connect directly to the server. The Mac's local gateway connection and a routed browser connection reach the same host operations. The router authenticates accounts and connects devices. The inner TLS connection ends on the host. [Routed host](../../deploy/routed-host) · [Native HTTP routes](../../crates/bt-server/src/main.rs)

## Owners and callers

| Owner | State or decision and its callers | Maintenance disposition |
| --- | --- | --- |
| `belltower`, `bt-tui`, `bt-client` | The launcher finds or starts the service, offers Access, Model and Web setup, and opens the TUI. Headless runs, TUI controls and evaluations use the Rust HTTP client. The client carries session IDs and replay cursors. | Keep one command path for changing session state. Inspect draft recovery at setup and session switching. |
| `bt-web`, desktop WebKit shell | The shared web assets render a bounded chat window, pending actions, files and a per-chat draft. The Mac shell owns account/host discovery, local lifecycle controls and navigation between destinations. The gateway, routed page and desktop package consume browser assets. | Keep a single workspace UI. Align offered actions and failure messages with host capabilities. |
| OpenSci router and `bt-routed-client` | The router holds sign-in/enrollment and reachable host connections. Browser WASM transports workspace HTTP and SSE over pinned TLS through the relay. Desktop, invite links and signed-in browsers discover the same hosts. | Retain both transport endpoints and distinct failure states for account, route and host. |
| Team gateway and membership store | Host-owned account sessions, workspace membership, invite grants, chat audiences and DM pairs. The gateway checks audience and active branch, supplies verified attribution, and forwards allowed operations. Linux personal-workspace guests have text access to authorized chats. | Preserve authority here. Browser hints use the host's existing capability response. |
| `bt-hostctl`, Linux service, worker provisioning | Enroll/reconnect the host, supervise the private native server, and start isolated workers and volumes. The personal Linux workspace reuses the owner's native service. Docker and OS service management belong to installation and placement. | Keep platform lifecycle outside the portable turn loop. A named worker volume can outlive its container. |
| `bt-core`, `bt-protocol`, `bt-server` | Core defines IDs, events, config and provider/tool traits. Protocol defines HTTP DTOs, errors and SSE. Server admits commands, composes concrete adapters and delivers committed results to Rust and JS clients. OpenAPI is another consumer. | Retain domain, wire and adapter boundaries. |
| `bt-runtime`, `bt-agent` | Runtime owns branch/turn admission, queue, settings revisions, approvals, budgets, cancellation and parent/child coordination. Agent runs the model/tool loop using supplied interfaces. | Keep the agent dependency guard. Reconnect and approval continuation have distinct effects. |
| `bt-context`, project assets | Assembles instructions, selected evidence, retention, images and compaction to fit a request. The runtime records a manifest and bounded evidence for each model call. Prompt and skill assets are shipped inputs. | Preserve reconstructable inputs. Keep request sizing separate from model availability. |
| `bt-auth`, `bt-models`, `bt-readiness` | Auth resolves installation credentials for host calls. Models discovers local endpoints and installed models. Readiness checks whether a connection can perform the requested work. Launcher, doctor, hosted settings and inventory consume these results. | Consolidate duplicate selected-backend matching. Keep endpoint health, installed models, credential proof and observed inference identity distinct. |
| `bt-providers` and model catalog | Model adapters translate requests and stream output, retaining exact wire evidence. Server composes the chosen connection, runtime freezes it for the turn. Catalog metadata supplies capabilities and estimates. | Keep model selection independent of web and filesystem placement. |
| `bt-tools`, `bt-mcp` | The registry exposes tool schemas, permission/defer metadata and results. Search and fetch select independent adapters. MCP discovers and calls qualified external tools over stdio or streamable HTTP. | Retain a shared registry for model, manual and approved actions. Preserve distinction between retrieving an excerpt and saving original bytes. |
| `bt-workspace`, worker image | Bind a session to a local directory or pinned container/project. Project tools, Files, terminal and project instructions use that selection. Children may share it explicitly. Worker speaks JSON over stdin and lives in the workspace image. | Keep file placement independent of the model. Verify the nested-project figure before changing worker contracts. |
| `bt-session` | The writer commits sequenced events, raw data and indexed projections. Readers supply current state, replay, snapshots and offline sync. Native server, CLI, recorder, eval and telemetry all consume these records. | Preserve current-format recovery. Old projection conversion and directory-backed remote storage are candidates for removal. |
| `bt-recorder` / `bt-record` | The shipped recorder captures recognized external sessions, freezes native task evidence, verifies source-derived archives, and supports offline inspect/view/export/push/pull. Portable schemas and published example traces have external readers. | Retain the public capture and interchange formats, including active CLI export formats. |
| `bt-otel`, `bt-eval` | Recorded calls, tool spans and settled charges produce OpenInference/OTLP. Evaluation submits real runs through the client and binds grades and reviews to immutable evidence. | Preserve agreement between the journal, frozen evidence and exported usage. |
| Distribution and verification | Cargo builds native commands. The shell installer, Python packager, Dockerfiles and desktop app select matching host assets. CI, Team installation, Release, Desktop, Team host images and Verify published Linux installer exercise different products. | Verify the versioned artifact and its usual entry point on the target OS. Check dynamic tool registrations, embedded JS and `bt-record` alongside Cargo dependencies. |

The crate names correspond to the [workspace manifest](../../Cargo.toml). Hosting code lives in [reference-host](../../deploy/reference-host), [routed-host](../../deploy/routed-host) and [desktop](../../deploy/desktop). Other runtime inputs include the [workspace image](../../containers/workspace), [prompt and skill data](../../data), [schemas](../../schema) and [example assays](../../examples). Verification combines [workflows](../../.github/workflows), [acceptance scripts](../../scripts) and crate-local tests.

## Two messages through the system

1. **Single scientist.** The client submits a message on the chosen branch. `admit_user_message` commits admission or a queued message tied to a settings revision. The orchestrator resolves that revision's model connection on the host, assembles bounded context and records the request manifest. The provider adapter captures raw evidence. The tool observer records a requested action and, if required, an approval. Approving the pending request claims its stored identity and settings before executing in the session folder. The terminal result is committed before the loop continues. Commit assigns a sequence number before the runtime mirrors an event or wakes subscribers. A reconnect subscribes, replays from the journal, and deduplicates live delivery. An interrupted action with an uncertain outcome is recorded for inspection. [Admission](../../crates/bt-runtime/src/runtime/control_plane.rs) · [Publication](../../crates/bt-runtime/src/runtime/records.rs) · [Replay](../../crates/bt-server/src/main.rs) · [Trace specification](../session-trace.md)
2. **Two people on a remote host.** Each signs in under their own identity. An invite grants workspace membership. The host separately checks the root chat's audience. On a containerized team workspace, one member can request a figure and another can approve its pending action. The gateway attaches the first member's identity to the message and the second member's identity to the one-time decision. Native execution claims the pending request once. Both authorized clients read the committed result and can inspect the artifact in the same project. Personal Linux chat guests have a different grant. They can exchange human messages without permission to approve tools or browse the owner's files. DMs map the verified pair to their own root and journal human messages directly. [Gateway](../../deploy/reference-host/gateway.py) · [Membership and audiences](../../deploy/reference-host/store.py) · [Pending action context](../../crates/bt-session/src/store/chat_window.rs) · [Restart and export case](../../crates/bt-server/src/tests/approval_batch.rs)

A native task archive freezes a root and its descendants in one read snapshot. Offline import or continuation can also write to a journal. An already-connected subscriber can catch those commits on reconnect or when a later live notification exposes a sequence gap. [Native exports](../../crates/bt-server/src/exports.rs) · [Recorder](../../crates/bt-recorder)

## Adding a web search provider

An additional connection using an existing search adapter needs a backend configuration entry. A new wire API needs a backend kind and credential description, a search adapter and registration in the search factory, and a response fixture. The fetch selector also classifies search-only kinds. CLI setup and installation key settings enumerate configured backends. The model-facing search tool omits the backend override. The operator can select search independently of the fetch backend. Saving original bytes into a project uses the workspace-aware download path. [Configuration](../../crates/bt-core/src/config.rs) · [Search and fetch adapters](../../crates/bt-tools/src/web.rs) · [Installation keys](../../crates/bt-readiness/src/installation_keys.rs)

## Platforms and distribution

| Target | Shipped surface | Capabilities and verification boundary |
| --- | --- | --- |
| Linux x86-64 and Arm64 | musl CLI, server, TUI, recorder and matching host runtime | Private personal service, optional OpenSci enrollment and Docker workspaces. Release tests start native binaries. x86-64 additionally runs SQLite and TLS under QEMU's baseline CPU. The published-installer workflow exercises Ubuntu and Oracle Linux 9. |
| macOS Intel and Apple silicon | Native CLI archive and architecture-specific WebKit preview app with matching Linux runtime | CLI and offline recorder run natively. Mac can use a routed host and can host isolated workspaces with Docker. Desktop workflow verifies the bundle signature and navigation on each architecture. The current preview is ad-hoc signed. |
| Windows x86-64 MSVC | CLI, server, TUI and recorder ZIP | Windows shell tools use process-tree containment. CI tests cancellation and timeout on Windows. Local browser PTY requires POSIX/Python. The Linux service installer and Mac app are platform-specific. |
| Browser | Shared JS assets and a separate wasm32 routed transport | Chromium and WKWebView exercise the same transport for pinned requests, streaming and cancellation. Browser execution and file access remain on the selected Belltower host. |

Linux user services can also run with the installer's detached-process fallback. Native model-credential storage uses Keychain on macOS or Credential Manager on Windows when available. Local model inventory uses HTTP on all three systems. Host memory detection for recommendations covers Linux and macOS. These are capability and test-target descriptions. The relevant workflow run identifies the exact revision that actually passed. [CLI release](../../.github/workflows/release.yml) · [Mac package](../../.github/workflows/desktop.yml) · [Windows tests](../../.github/workflows/ci.yml) · [Team integration](../../.github/workflows/team-installation.yml) · [Published Linux install](../../.github/workflows/public-linux-install.yml)

## Remote start and resume

Starting a chat on another machine means choosing the host and a permitted folder there. Returning to a chat means opening its existing session on that host, including pending approvals. Belltower's Linux personal gateway imports native roots as owner-only. Its folder picker is rooted at the host's configured files directory, while a reopened CLI chat retains its original working location. The hosted chat window carries pending actions even when the matching request predates its visible page. A local session does not need OpenSci sign-in. A remote collaborator needs their own identity and an appropriate grant.

Codex remote projects illustrate the host-then-folder choice. Its app-server exposes thread start and resume to multiple interfaces. Claude Code Remote Control illustrates attaching another device to an existing local session. Belltower uses a durable host journal for both entry points and exposes model and web setup separately so a user can defer either. [Codex remote connections](https://learn.chatgpt.com/docs/remote-connections) · [Codex app-server](https://learn.chatgpt.com/docs/app-server) · [Claude Code Remote Control](https://code.claude.com/docs/en/remote-control)
