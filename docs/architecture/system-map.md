# System map

A chat identifies one session on one host. Its branch, folder and model settings travel with it. The gateway checks who can join or act. The host runs the work and keeps the evidence. Live work requires an ORCID-backed OpenSci session. Offline trace review remains independent.

```mermaid
flowchart TD
  CLI[CLI, TUI and evaluation] --> C[bt-client]
  C -->|HTTP and SSE| S[bt-server]
  W[Shared web client] -->|desktop bridge| S
  W -->|browser identity| G
  CLI --> A[OpenSci ORCID session]
  MAC --> A
  S -->|verify session| A
  MAC[Mac WebKit shell] --> W
  MAC -->|device connection| G[Host gateway]
  W -->|remote workspace| WASM[bt-routed-client]
  WASM -->|pinned TLS via relay| G
  O[OpenSci account and directory] -->|identity grants and routes| WASM
  A -->|owner session| O
  K[Controller credentials] -->|exact provider and endpoint| O
  O -->|current key for this request| K
  G <-->|membership and chat audience| ACL[(Host access store)]
  G -->|verified operation| S
  L[Linux service or Mac host helper] --> G
  L -->|private service or workspace controller| S
  S --> R[bt-runtime]
  R --> X[Context, skills and checkpoints]
  R --> B[bt-agent]
  B -->|model request| P[Provider adapters]
  K --> P
  K -->|web provider keys| U
  B -->|offered tool call| T[Tool registry]
  T --> D[Project directory or worker]
  T --> U[Search and fetch]
  T --> M[Configured MCP servers]
  T -->|delegation| R
  R -->|observed events and bytes| J[(bt-session journal)]
  J -->|committed cursor| S
  J --> E[OpenInference and evaluation]
  J --> F[bt-record and portable task archive]
  EX[Codex and Claude session files] --> F
```

Arrows show data and control at run time. The [Cargo workspace](../../Cargo.toml) describes compile-time dependencies. The server supplies concrete adapters to the runtime. The agent depends on core and tools. The host gateway, Python supervisors, packaged JavaScript, native shell, WASM transport and release jobs also consume these contracts.

## Owners, consumers and checks

Paths named in the tables are relative to [crates](../../crates), [deploy](../../deploy) or [scripts](../../scripts). The checks describe their assertions. The [journey inventory](../development/journeys.md) records which checks ran and where evidence is incomplete.

### Entry points and authority

| Owner | State, boundary and consumer | Check and disposition |
| --- | --- | --- |
| `belltower` | Launcher finds a private service or attaches to an explicit server. Onboarding configures access, model and web separately. Headless tasks use the same server. Offline session commands, credential management and eval are separate operations. | `routed-host/test_first_chat.py` launches the packaged binary in a PTY. Keep the chat-first default and defer setup. |
| `bt-tui` | Owns editing, per-chat drafts, slash menu, transcript and consumed cursor. It shares the browser’s bounded chat window and loads older pages on demand. `command_actions` translates choices to client operations. Setup round-trips through the launcher. Local defaults apply to the next chat. An explicit host owns its defaults. | `tui_acceptance.sh` and TUI tests cover real key sequences, drafts and transcript reconciliation. Keep a draft and its outstanding send together. A replacement prompt needs a new choice. |
| `bt-protocol`, `bt-client`, `bt-server` | DTOs, protocol versions, errors and SSE connect Rust callers to HTTP. The server composes adapters, binds the authenticated actor and serves projections. The runtime detaches admitted work and monitors its exact turn claim. OpenAPI and JS clients consume the same wire shapes. | Client route tests, server lag/restart cases and schema checks guard independent consumers. Keep native token discovery in the client. A live cursor advances only after consumption. |
| `bt-web` | The native router embeds `src/workspace`. Hosted packaging also consumes the files. `app.mjs`, directory, chat window, settings and files use native or routed transport. Drafts, read positions and the merged chat/DM list are UI state. A tab scopes unsent replies to the host, workspace, account and chat. Key writes invalidate cached discovery and reasoning choices. Recorder reuses prose, math and graph assets. | Node tests check read positions across hosts, draft restoration and bounded history. Keep one workspace UI and treat displayed capabilities as hints. |
| Mac WebKit | `desktop/macos/main.m` selects views, routes, login, lifecycle and downloads. `WorkspaceDirectory.m` separates installation entries from joined accounts and remembers destinations. | `navigation_test.m` drives WebKit. Device entries remain usable while the app verifies which account owns the joined entries. |
| OpenSci account and directory | `routed-host/router.py` and `reference-host/identity.py` authenticate ORCID. `enrollment.py` and `desktop_host.py` bind approved installations and owner identities. Owned host presence and remembered joined workspaces come from different sources. | `test_router.py` exercises grant expiry, ownership and route status. Logout, expiry and account changes end the sign-in’s pending grants and streams. Host authorization remains independent. |
| Account keys and host secrets | `account_keys.py` owns the encrypted vault. `native_account.py` checks the signed-in owner and any explicit disconnection on that installation. `bt-auth` resolves the current revision for an approved endpoint. Workers receive neither keys nor native sessions. | Device revocation, account isolation, key rotation and two-installation CLI tests. |
| `bt-routed-client`, relay and connector | `transport.mjs` uses browser WASM to pin the host certificate and carry inner HTTP, cookies and SSE over TLS through `relay.py`. `host.py` terminates the inner connection. On reconnect and tab return, the browser checks the public connection ID. A confirmed login change reopens the current route and rechecks access. An outage alone cannot establish that identity changed. The router sees account and route metadata and serves client code. | `test_browser_transport.py` exercises Chromium and WebKit, streaming and stale GET recovery. Preserve the distinction between reconnecting a reader and resending a command. |
| Gateway and host access store | `reference-host/store.py` owns membership, invite digests, private audiences, DM pairs and creation receipts. `gateway.py` checks the verified actor, root audience, operation and branch before forwarding. The gateway rechecks access after asynchronous operations. A reserved session ID lets a retried creation recover the same root. The dormant directory also reads native journal tables. | `test_host.py`, `test_personal_workspace.py` and `invitation.test.mjs` cover visibility, DM isolation and redemption retry. Keep authority on the host. Treat the directory query as a schema consumer. |
| Host lifecycle | Linux `gateway-launch` dispatches to `linux_service.py`. Personal reuses the private service. Remote access is optional. `linux_workers.py`, `reference-host/workers.py` and `bt-hostctl` handle container availability, controllers and volumes. The Mac host uses the packaged helper. | Installation, desktop helper and `test_service_connection.py` checks cover supervision and handoff. Linux has a single service owner. The `headless-containers` helper still prepares worker images. |

### From a task to evidence

| Owner | State, boundary and consumer | Check and disposition |
| --- | --- | --- |
| `bt-core` | IDs, event payloads, messages, provider and tool traits, billing and lineage types cross loop, storage and wire boundaries. Configuration reads embedded catalogs. | Schema gates, portable fixtures and protocol tests protect different representations. Keep local sequence numbers distinct from event UUIDs and portable ordinals. |
| `bt-runtime`, `bt-agent` | Runtime owns admission, selected revisions, pending actions, continuations, cancellation and recovery. `TurnLoop` consumes provider streams and offered tools. Its observer records proposals, results and outcomes through runtime. | `bt-agent/tests/purity.rs` guards dependency direction. `bt-server/src/tests/approval_batch.rs` checks one winning decision and both web results after restart. Preserve a single committed execution path. |
| `bt-context`, runtime instructions | Shipped prompts, global instructions and workspace project instructions feed bounded assembly. Runtime uses the same prompt builder for manual compaction and model turns. Only an admitted turn adds model history and delegation limits. Skills load on demand. Context accounts for tools, images, file evidence and output reserve. Runtime records manifests, summaries and checkpoint boundaries. | Context tests preserve tool/result units and limits. Orchestrator evidence tests recover partial summaries. Keep reconstruction anchored to the call’s actual manifest. |
| `bt-models`, `bt-readiness` | `bt-models` discovers endpoints, inventories and observed model provenance. Readiness owns local model selection and combines credential checks, connectivity and inventory. Launcher, diagnostics, native routes and UI pickers consume those results. | Endpoint normalization and HTTP fixtures exercise inventory. The launcher uses one observation per decision. When local discovery returns models, the picker and explicit model option require a listed ID. Capture fresh provenance at call time. |
| `bt-providers` | Host adapters turn the admitted model, reasoning and endpoint into wire requests and decode deltas, errors, raw evidence and usage. Catalog metadata informs context sizing and estimates. | `bt-providers/tests/evidence.rs` checks exact bytes, reasoning, images and incomplete responses. Keep model selection independent of retrieval. |
| `bt-tools` and server registration | Built-ins supply schemas, risk and cancellation metadata. `bt-server/src/tool_execution.rs` adds workspace routing, inspection, ask, optional planning, delegation, MCP and deferred discovery. The registry owns invocation for model turns, resumed calls and explicit operator commands. The latter have separate human receipts. | Registry tests and approval batches check offered tools and resumption. Share mechanical dispatch only where execution and cancellation semantics match. |
| Web retrieval | `bt-tools/src/web.rs` selects search and excerpt-fetch adapters independently. A download to the project uses bounded HTTPS and writes original bytes through the workspace, reporting a hash. | Web readiness checks the selected search adapter. Restart/export exercises separate configured backends. Keep both choices and the distinct download path. |
| `bt-mcp` | Configured stdio and HTTP sessions supply cached external tools and degraded status to the registry, inspection and TUI. Qualified calls enter normal approvals and return tool results. | `bt-mcp/tests/stdio.rs` exercises both transports. Each configured server has its own five-second discovery deadline. Healthy tools remain available when another server stalls. |
| `bt-workspace` | Local project binding or a pinned container and checked directory under `/workspace` serve instructions, tools, Files and terminals. A project can retain its original worker image. The host reserves `arguments.call_id` on the worker wire and the worker separates it from tool input before dispatch. File transfer and PTY require distinct adapters. | `workspace_assay_acceptance.py` checks actual figure bytes in both placements. Nested-folder tests check child and terminal paths. Keep folder selection independent of chat visibility. |
| `bt-session` and replay | SQLite commits ordered events, raw bytes, attachments and projections under one writer. The same transaction binds message IDs to admission receipts and links each tool result, operation, approval and continuation to its request UUID. A skipped sibling has no invocation. Readers page history and pending actions. Runtime mirrors committed sequences. Native exports, sync and the dormant host index read stored state. | `runtime_broadcast_ordering.rs` holds a competing writer lock. Server replay tests exercise lag. Sync tests kill a lock holder. Retain atomic commit, catch-up and current-format rebuild. |
| Branches and delegation | A branch carries ancestry up to its fork. A child has a distinct session and control state. Runtime, `store/delegation.rs`, reports and `agent_tools.rs` coordinate linked creation, mailbox, claims and settlement. The graph and task export consume the links. | Store tests exercise reverse edges, rollback, FIFO recovery and concurrent limits. Keep branch history distinct from parent/child ownership. |
| Usage and limits | Session billing reconciles provider receipts, rates and estimates. Server billing obtains delayed receipts. Budget admission checks ancestor spend, deadlines, ownership and cancellation. Runtime computes checkpoint deltas. | Repricing, restart and subtree tests cover pending and settled costs. UI clients use the host’s task and session totals. Count committed tool requests, including repeated provider IDs. Session inspection exposes `approval_count` as decisions plus pending requests. `pending_approval_count` identifies the pending subset. |
| `bt-otel` and export | Runtime mirrors committed events. Server snapshots feed OpenInference/OTLP spans and charges. The protocol names the legacy JSON bundle, JSONL, HTML, ShareGPT and OTLP views for both the HTTP route and terminal. The portable task archive has a separate endpoint. | Tests match each call’s input manifest to the correct output, including late assistant text and reused IDs. The source is a committed journal snapshot. |
| `bt-recorder` and `bt-record` | Native exports freeze a root and descendants. External capture preserves Codex and Claude JSONL and derives observations. `bt-record inspect` accepts a verified archive or stored session. The viewer, checkout and remote sync support inspection and continuation. | Portable, interruption and tamper tests plus [published examples](../../examples/recording) protect old evidence still in use. Retain public readers and the shipped command. |
| `bt-eval` | Launcher evaluation uses the native client for trials. Checks and separate human or model reviews bind to frozen journal evidence. | Evaluation and coding acceptance scripts check outcomes. Review tests check snapshot binding and unavailable grades. Standalone client trials exercise the wire approval sequence and legacy JSON export. Keep assessments separate from task history. |

[Source-of-truth matrix](../development/source-of-truth-matrix.md) assigns the durable rules to architecture and the [trace contract](../session-trace.md). [Schema files](../../schema), [image fixtures](../../fixtures), [shipped data](../../data), [containers](../../containers), [acceptance scripts](../../scripts) and [workflows](../../.github/workflows) are inputs or consumers outside the crate graph. Examples and portable checks exercise evidence independently of the originating installation. Plans and dated reviews explain intent and past checks. Verify current behavior with callers and tests.

## Two messages through the system

**A scientist asks for a figure.**

1. The launcher selects an invocation folder or an explicit project on a native server. The TUI asks the host for readiness. Sending a user message passes session, branch, message UUID and content through [bt-client](../../crates/bt-client/src/lib.rs) and [send_message](../../crates/bt-server/src/main.rs).
2. [Admission](../../crates/bt-runtime/src/runtime/control_plane.rs) resolves the settings revision. [The writer](../../crates/bt-session/src/store.rs) checks the current revision and budget under a transaction. It starts work or queues a follow-up with its original model, settings and attachment evidence. Dispatch survives the submitting client leaving.
3. [The orchestrator](../../crates/bt-runtime/src/turn_orchestrator.rs) obtains the host connection, project instructions, registry and bounded input. It records a manifest, calls the model, then records raw bytes and deltas through its observer. Proposal and pending approval evidence precede execution.
4. Approvals and clarification answers carry the displayed `request_seq`. The host checks the exact pending request even if a provider reuses a call ID. [Resumed execution](../../crates/bt-runtime/src/turn_orchestrator.rs) runs in the session folder or records denial. The result and model-visible tool message commit together. The next call can use them. Interrupted work with an uncertain effect stays visible for inspection.
5. [Publication](../../crates/bt-runtime/src/runtime/records.rs) mirrors and broadcasts a stored sequence under the writer guard. The server subscribes before replay, skips delivered sequences and catches up after gaps. An offline commit does not wake an idle listener. A later event or reconnect fills that gap. If the sender loses its response, it can retry the same message ID and request. The host returns the recorded receipt, rejects conflicting reuse and identifies dropped submissions. Replaying a stream never dispatches a tool.

**A second scientist approves remotely.**

1. An owner enables access. Their colleague follows an invitation through [browser bootstrap](../../deploy/routed-host/bootstrap.mjs). A verified login and host-bound grant establish a host identity. The host redeems the invitation for workspace membership. A chat can independently include only its creator, selected members or all workspace members. Descendants inherit the root audience.
2. In an authorized container chat, the first participant sends a figure request. The [gateway](../../deploy/reference-host/gateway.py) checks the audience and branch and forwards the verified speaker to the [native controller](../../crates/bt-server/src/identity.rs). The controller binds the speaker to the submitted message. The same admission and model loop runs with host credentials. The worker has the project volume. The controller owns the journal and credentials.
3. The second participant receives the committed prompt. The browser returns the displayed sequence with its decision. The gateway supplies the verified decision maker. The native claim chooses a single winner. Both clients see the committed result, inspect the figure and can compare the exported evidence. [Two-person packaged case](../../deploy/routed-host/test_service_connection.py) · [Restart and export](../../crates/bt-server/src/tests/approval_batch.rs)
4. A personal Linux guest has human messaging access to permitted chats. File access and agent dispatch remain owner operations there. In a shared container, conversation audience does not isolate project files. A DM resolves to a private member pair and uses [human chat](../../crates/bt-runtime/src/runtime/chat.rs) without model admission. There is no general read-only member role.

## What changes when a capability is added?

An additional connection using an existing search adapter needs a backend configuration entry. A new wire API needs a backend kind and credential description, a search adapter and registration in the search factory, and a response fixture. The configuration classifier identifies search-only kinds. CLI setup, readiness and the search tool use the same backend selection. Installation key settings enumerate configured backends. The model-facing search tool omits the backend override. The operator can select search independently of the fetch backend. Saving original bytes into a project uses the workspace-aware download path. [Configuration](../../crates/bt-core/src/config.rs) · [Search and fetch adapters](../../crates/bt-tools/src/web.rs) · [Installation keys](../../crates/bt-readiness/src/installation_keys.rs)

For a **model**, use a connection and catalog entry for a known protocol. A new wire format also needs adapter construction, validation, request sizing, streaming, replay and evidence fixtures. Check connection support, authentication challenge and pricing or context metadata. Keep the generic tool and chat paths unchanged. [Providers](../../crates/bt-providers) · [Readiness](../../crates/bt-readiness)

For a **client**, implement session creation or resume, settings, explicit actions and consumed-cursor replay against [the protocol](../../crates/bt-protocol). Pick the correct native or hosted trust boundary. A new view needs no provider or journal writer. For a **compute environment**, implement project admission, instructions and tool execution, then connect Files, terminal, provisioning and packaging. Compare project and artifact identity end to end. [Workspace](../../crates/bt-workspace) · [Host workers](../../deploy/reference-host/workers.py)

## Platforms and distribution

The release job builds `belltower`, `bt-server`, `bt-tui` and `bt-record`. The workspace image supplies `bt-workspace`. `desktop/package.py` assembles platform resources. `install.sh` selects a Linux bundle and manages the user's installation. The OpenSci [download page](../../deploy/routed-host/download) and [router deployment](../../deploy/routed-host/README.md) are staged separately from a GitHub release. An advertised download needs its own verification.

CI runs on pull requests and integrated main. It exercises the Rust workspace, boundary and schema gates, source distribution and Windows behavior. Team installation exercises clean provisioning, the workspace assay, browser assets and encrypted transport. Release reuses successful checks for the exact source revision. Desktop consumes verified matching Linux runtimes. The published installer check uses a tagged GitHub installer on release and the public site on manual dispatch. The independent team image workflow checks container entry points.

| Target | Shipped surface | Capabilities and verification boundary |
| --- | --- | --- |
| Linux x86-64 | musl CLI, server, TUI, recorder and host runtime | Start a private service, enroll a host and optionally run Docker workspaces. The candidate runs SQLite and TLS on QEMU’s baseline x86-64 CPU and exercises the packaged CLI-to-gateway handoff through fixture HTTP clients and two-person figure. |
| Linux Arm64 | Same commands and matching native host runtime | Release checks the built bundle on native Arm64 and in Oracle Linux 9. A Mac reopened a CLI task on an Arm64 Linux VM over the pinned route. The public installer workflow runs on x86-64. |
| macOS Apple silicon | Native CLI archive and WebKit preview app with matching Arm64 Linux runtime | CLI, offline capture, routed host access and local Docker workspaces. Release extracts the archive before the first-chat PTY test. The desktop job exercises WebKit navigation. It extracts the ZIP, verifies the signature and runs the bundled helper, then confirms the exact app launches and quits. |
| macOS Intel | Native CLI archive and WebKit preview app with matching x86-64 Linux runtime | The Intel runner checks WebKit navigation, ZIP extraction, signature, helper status, application launch and exit. The native CLI and recorder ship in a separate archive. Both Mac architectures exercise a first chat. Navigation fixtures and ad-hoc signing leave Gatekeeper and live login to separate verification. |
| Windows x86-64 MSVC | CLI, server, TUI and recorder ZIP | Release extracts the ZIP under a directory with spaces and runs the packaged CLI and helpers there. The headless task runs in a Unicode project directory against a loopback model. Windows shell tools use process-tree containment. CI exercises process-tree cancellation and timeout, release of a killed writer’s lock, and creating and selecting chats with Windows paths. Local browser PTY requires POSIX/Python. The Linux service installer and Mac app are platform-specific. |
| Browser | Shared JS assets and a separate wasm32 routed transport | Chromium and WKWebView exercise the same transport for pinned requests, streaming and cancellation. Browser execution and file access remain on the selected Belltower host. |

Linux user services can also run with the installer's detached-process fallback. Native credential storage uses Keychain on macOS or Credential Manager on Windows when available. The package job writes, reads, lists and deletes a synthetic key under a unique test service. Linux can use environment or file credentials. Local model inventory uses HTTP on all three systems. Host memory detection for recommendations covers Linux and macOS. Mac previews currently use ad-hoc signing. Each workflow run identifies the revision it tested. [CLI release](../../.github/workflows/release.yml) · [Mac package](../../.github/workflows/desktop.yml) · [Windows tests](../../.github/workflows/ci.yml) · [Team integration](../../.github/workflows/team-installation.yml) · [Published Linux install](../../.github/workflows/public-linux-install.yml) · [Team host images](../../.github/workflows/team-images.yml)

## Remote start and resume

Starting a chat on another machine means choosing the host and a permitted folder there. Returning to a chat means opening its existing session on that host, including pending approvals. Belltower's Linux personal gateway imports native roots as owner-only. Its folder picker is rooted at the host's configured files directory, while a reopened CLI chat retains its original working location. The hosted chat window carries pending actions even when the matching request predates its visible page. On hosts with isolation support, the launcher prepares an isolated folder by default. Use `belltower --native` to work in the invocation folder. When attaching to a native server, supply an absolute folder on that host. Container hosts advertise `/workspace` and accept an existing directory beneath it. Resuming a session restores the folder recorded in its journal. A remote collaborator needs their own identity and an appropriate grant.

The [Codex CLI](https://learn.chatgpt.com/docs/codex/cli) starts in a project and offers sign-in on first use. Belltower asks for ORCID sign-in before the first live task, including when a local model answers. Remote hosting is optional. Codex remote projects illustrate the host-then-folder choice. Its app-server exposes thread start and resume to multiple interfaces. Claude Code Remote Control illustrates attaching another device to an existing local session. Belltower uses a durable host journal for both entry points and exposes model and web setup separately so a user can defer either. [Codex remote connections](https://learn.chatgpt.com/docs/remote-connections) · [Codex app-server](https://learn.chatgpt.com/docs/app-server) · [Claude Code Remote Control](https://code.claude.com/docs/en/remote-control)

## Checks for the user journeys

| Journey | Observable result |
| --- | --- |
| First launch and TUI use | Start the private service, skip setup and recover the draft after configuring a provider. Switch chats with an unsent draft, steer or stop a turn, and inspect the result from the keyboard. [First launch in a PTY](../../deploy/routed-host/test_first_chat.py) · [TUI acceptance](../../scripts/tui_acceptance.sh) |
| Start remotely or resume | Creating a chat from the folder picker gives it a new ID. Reopening a CLI task on another client restores its existing ID, branch, prompt, folder and pending approval. [Packaged host test](../../deploy/routed-host/test_service_connection.py) |
| Work with a collaborator | A member submits a measurement-based figure request and a second member approves it. Both read the same SVG. The archived request, decision and result match the live events. The nested-folder case also checks a child’s lineage and file view. [Two-person case](../../deploy/routed-host/test_service_connection.py) · [Hosted folder and terminal](../../deploy/reference-host/test_host.py) · [Assay](../../scripts/workspace_assay_acceptance.py) |
| Recover evidence | Restart with independent search and fetch pending, resolve the batch and inspect both results offline. Disconnect, malformed stream, process death and reasoning-only responses retain their raw evidence. [Approval batch](../../crates/bt-server/src/tests/approval_batch.rs) · [Failure recovery](../../scripts/evidence_acceptance.py) |
| External tools and handoff | Exercise MCP with real stdio and HTTP transports. Capture an external session with `bt-record`, verify its portable snapshot and ingest it on a second OS without the original project. [MCP integration](../../crates/bt-mcp/tests/stdio.rs) · [Recorder](../../crates/bt-recorder) |
