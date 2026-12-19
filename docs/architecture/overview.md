# Belltower Architecture Overview

[System diagram, responsibilities and platform support](system-map.md)

Belltower is a standalone Rust agent harness. Its browser and terminal share a versioned HTTP API and server-sent event stream. Native Rust clients use `bt-client`. The runtime coordinates each turn, and the SQLite journal holds the history clients can replay. [Session trace specification](../session-trace.md) · [Module diagram](../../README.md#how-it-fits-together)

## OpenSci accounts

A live controller starts only after OpenSci verifies an installation session for an ORCID iD. A browser approval binds one short-lived challenge to the originating client. The controller checks its identity before loading configuration, selects a private profile by issuer and subject, and stops when its installation loses access. A new sign-in never adopts another account's journal. Loopback transport tokens, host enrollment, project permissions and permissions to use provider keys each serve a separate purpose. None substitutes for user sign-in. Signed-out users can get help, sign out of a stale session, stop a service, record independently, validate traces and review frozen evaluation files. Live trials, recovery and paid grading require a verified session.

On a temporary verification failure, the private HTTP controller closes active streams and refuses new requests with HTTP 503. A model call or tool already dispatched can record its outcome. Further dispatch requires a verified installation. Only the account check retries, within the existing access lifetime. A confirmed 401 removes the local sign-in. A different account or installation cannot take over the running controller.

Local chat shortcuts are scoped to the verified profile. Opening an active Mac host also requires that the signed-in account match its recorded owner. See [account storage](../development/auth-storage.md).

## OpenSci account chats

An account conversation can outlive any execution host. The [account message journal](account-messages.md) accepts encrypted text, contact requests and groups without starting an agent. A person can add an agent to the same chat. Using the **@** button and sending a request authorizes a private task on their own host and automatic delivery of its final text to the chat. Membership in the conversation grants no rights on a host.

## Collaborative execution

The durable destination is a chat on a host. A single-chat link grants
history and messaging in one root. Everyone can open the right-hand browser.
In both people-only and AI chats, a chat guest can list, preview and download
files in that chat’s isolated folder. The gateway checks the invited root on
each read. The server resolves paths relative to the session’s project directory.
Chats using the same folder share its contents. A chat link grants no project
picker, upload, terminal, approvals, settings, chat creation, direct messages or
other chats. Native host folders stay private. In an isolated AI chat, a guest
can also address the agent. The host provides the model and tools, enforces
its approval policy, and attributes the request to the signed-in guest.
Human-only chats and private host execution never grant guest agent access.
The host verifies the issuer, target and recipient, including on retries.
A project invitation still grants broader access. Chat membership is live
access metadata. A join wakes clients watching the root without adding a
synthetic turn or changing chat order.

Host direct messages belong to one host and an unordered pair of account IDs.
Messaging yourself opens Saved messages. A common full membership authorizes
contact, checked on each request. A chat invitation alone never suffices.
Opening a DM through a different eligible folder resolves the same root.
The host keeps that journal in a separate controller without a filesystem,
agent turns or tools. Direct messages grant no file or project access.
Older folder-bound histories stay readable under their original permissions.
Starting work together creates a separate chat in an explicitly selected
folder and never copies the private conversation.

For an automatically named AI chat, the graphical client requests a short
title with the first message to the agent. After admission the server may
make one bounded, tool-free model call with only the opening text. It uses
the chat's selected connection, model and endpoint. This optional call may
incur a provider charge outside the task. The resulting label belongs only
to the chat directory. It never enters agent context, history, task usage or
trace exports. A manual name takes precedence. DMs and people-only chats
never send their text to a model for naming.

Private server checks use a direct loopback connection with the terminal's
account token. The gateway has a separate service identity. A successful
gateway check alone cannot establish that the terminal can sign in.

Multiple participants share one ordered queue per active session. A
temporary provider refusal before streaming can be retried inside the same
completion. Rate limits coordinate turns and agents on the same connection,
model and endpoint. A temporary credit hold with an explicit retry time
coordinates all models on that connection. Both use one bounded wait budget.
Exhausted credit, a spending cap or a rejected provider credential needs user
action. Background agent reports cannot restart work on a connection stopped
for billing or authentication. Each attempt retains its own request
and response evidence. Losing a stream, reconnecting a client or restarting
the controller never authorizes replay. Exhausted same-route child reports
remain in the parent mailbox without starting another paid turn.
An exhausted retry leaves queued messages available for explicit dispatch.
The chat shows the original message while it waits in the queue. Its delivery
event ends the pending state. Only the first pending item can be retried.

When viewing a task, the client loads each accessible agent’s recent messages
and keeps them live in the background. A shared subagent stream takes one
journal cursor per child. The host checks access to the root and the server
verifies every requested child belongs to it. Each cursor advances independently
so a busy child cannot skip a sibling’s events on reconnect. Chat-only access
does not grant a subscription to child sessions.

The signed-in Mac app opens a private draft with the bundled `bt-server`. Private journals are scoped to an OpenSci issuer and subject. A sandbox uses a persistent volume, with a separate project folder per new Mac chat by default. A new installation without a worker uses a separate model-only journal. This mode has no project discovery, tools, terminals or file access.

When isolation becomes available, the account’s default private controller keeps its original model-only journal open beside the isolated one. Listings cover both. Requests for an existing session follow its ID to the original journal and execution policy. New chats use the isolated journal. The Linux owner service keeps native folders on their own route and preserves the original invitation scope of each fileless chat. Shared workers, direct messages and explicitly selected databases never discover other account journals.

Only one Mac app runs per user, across installed copies and previews. Launching a second copy brings the running app forward. The journal lock independently protects recovery and writes. If another controller holds it, the desktop server reports exit status 75 so the shell can offer a retry without changing accounts, replacing the journal or stopping the active controller.

An explicit **Host folder** runs tools with the host owner's operating-system permissions. It is private to that owner. The folder sets the working directory. Host processes retain their normal access outside it. A separate account-bound journal and runtime serve native sessions through the same authenticated controller. The Linux gateway authorizes that scope only for its verified owner and rejects invitations, direct messages and expanded audiences. The desktop chooses native execution only after folder selection. A missing isolated worker must never switch a chat to native execution.

The host chooses the mechanism behind **Isolated folder**. One execution boundary owns tools, files, storage checks, terminal operations and subagents. The controller binds the journal to the isolated data before recovery. The execution backend and storage identity belong to the host. They never come from a client path or a model request.

On supported Linux allocations the host uses a verified, restricted job launcher. It starts a fresh offline process for each operation in one durable, private folder. The only writable project mount belongs to that scope. The launcher and worker are outside it. The host translates the logical `/workspace` root at the execution boundary. A lost allocation, missing data, substituted directory or unavailable launcher must never redirect that history to another worker or native execution. The project survives the job. Temporary files and processes end with the operation. The current adapter recognizes a Janelia LSF allocation, verifies the site launcher against a pinned SHA-256 digest and mounts only the release worker directory as additional read-only code. The controller keeps a private link or copy of the release worker beside the project. It checks the worker and launcher digests against the project binding before reopening the journal. New projects use the latest installed worker. The session and turn events record the allocation ID and both digests for scheduled jobs. The scheduler supplies resource limits for the whole job. There are no individual job-worker CPU or process quotas.

On conventional machines the installed host manages its local container engine. It prefers a working local endpoint, otherwise it can prepare a private Colima machine on macOS or rootless Docker on Linux. Setup must not switch global contexts, modify system groups or elevate privileges. Engine and volume identity remain pinned across restarts. Client navigation can reuse verified connections while rechecking membership and chat visibility.

On Linux, the remote connector waits for the private controller’s authenticated readiness check before binding to its file service. This includes automatic reconnection while Docker restores a worker.

The user picks a host, then chooses a native or isolated folder on that host and, when sharing, a chat audience. The folder picker lists only locations the selected host makes available. Each isolated folder keeps its files across restarts. Opening the browser never grants access to other files. Workspaces remain internal scopes for membership, execution and storage. The Mac combines local and verified host catalogs in its own navigation layer. Only chat labels and routing metadata need to cross views, never credentials, messages or filesystem access. Each host resolves providers for its signed-in owner. A guest uses the host’s permitted capabilities and has no access to its keys.

Chat attribution, account settings and avatar initials use the full name supplied by ORCID when available. The verified subject remains the identifier for permissions, the trace and the account's ORCID iD field.

The desktop may prepare a bounded number of known hosts for a verified
account. Preparation opens a blank draft. It cannot join a space, send a
message, change history, or publish a catalog. Switching still verifies the
account, membership and destination before showing any cached page. For a
known chat the host can confirm its ID against the signed-in member’s visible
roots in the directory response. An unconfirmed ID still requires a fresh
authorized listing. This check never grants access to subsequent operations.

The router can reuse a content-addressed copy of its public chat client
across hosts. This covers only shipped code, styles and fonts. The entry
document, host lookup, identity, grants and workspace responses stay outside
that cache. The Mac bridge and the chat must share one transport instance
per page. Returning to a host must not require a new page solely to change
the selected chat.

When focus returns to the same verified account, the client can recheck the
session in the background. A public login generation can signal a change
between windows, but cannot authenticate a request. A missing or mismatched
generation, logout or page-cache restore hides the previous account until
verification. Sandbox creation can reuse a live connection to the same host.
It must never retry a creation request automatically.

Agent trace inspection uses the same lineage boundary as agent messaging.
It reads committed, branch-visible evidence in bounded pages, including
provider-disclosed reasoning and summaries. Opaque replay data, redacted
text and raw provider streams are outside the cross-session interface.

A verified installation can use its owner’s encrypted OpenSci keys. Signing in authorizes that computer and its hosting controller. Every lookup verifies the live installation, issuer, subject, provider, connection ID and exact HTTPS endpoint. Rotation takes effect on the next request. Sign-out or device revocation ends that installation’s access. The chat UI receives metadata only. Custom keys stay bound to the destination the owner entered. Saving a key alone does not install a provider or make it ready.

Hosting and collaboration are opt-in. The controller keeps provider credentials and journals outside the worker. Private and shared scopes use different storage and separate authorization. Local SQLite journals use WAL. On NFS, both stores use a verified SQLite rollback journal and full synchronization. A claim restricts access to one node, boot and mount even when filesystem locks are local. All processes must honor that claim and share a working local lock domain. See [journal ownership and recovery](event-taxonomy-and-write-path.md#nfs-journal-ownership). Keep durable state away from job scratch. Losing a previously bound engine, image or volume blocks that scope.

The `bt-workspace` crate owns native execution, the common isolated worker protocol and the worker binary. The host launches that worker through a container engine or the scheduled job adapter. Both report execution identity to the trace. It uses the tool registry and project discovery code. The agent loop depends on the tool registry independently of workspace placement.

The [workspace image](../../containers/workspace/Dockerfile) supplies common shell, data and build tools. Engine-backed workers keep Docker networking disabled. For a managed engine, a loopback HTTP and SOCKS5 proxy carries outbound TCP over the pipes of one Docker exec. The controller resolves names, rejects local and special addresses, and connects to a checked public IPv4 address. The worker has no host socket, inbound port or raw DNS route. Set `BT_WORKSPACE_NETWORK=offline` to withhold the proxy. Explicit site-managed public web access still requires the installed firewall. The controller's web tools retain their own limits. Native projects use the programs and network available on the host.

The host owner manages storage for each isolated volume and a free-space reserve across the host. Chats in a volume share its allowance. The controller stores settings outside the worker. It checks writes, and active commands are subject to a file-size ceiling and a running volume monitor. This is a measured limit, with possible overshoot between checks. Use filesystem quotas for a strict allocation guarantee. Hitting a limit preserves existing files and keeps history, trace export and file reads available.

Collaborators attach to one server and branch. The server commits each turn to
its SQLite journal. Local execution uses the session's project directory. A
container-backed server mounts the workspace at `/workspace`. Each chat records
its chosen project directory there. Its tools, Files pane, and terminal start in
that directory, and its subagents inherit it. The server checks the worker's
project-scoped operations at startup and pins its storage identity before recovery.
The authenticated server info response advertises the container root so clients
can default to it when the user omits a folder. Explicit paths must identify a
directory in the selected workspace. A remote native server requires the user
to supply that host’s project folder. Model credentials, approvals and trace
export stay in the native server. Container
provisioning, data volumes and hosting are operator concerns. The controller binds submissions to the verified installation owner or the participant authenticated by the host gateway. This attribution survives queueing, replay and export.
Child agents retain their distinct session and parent-turn identities.

A desktop host runs the gateway, worker and journal on the owner's machine. The Mac opens its own workspaces on a private, authenticated loopback connection and loads the workspace UI from that gateway. Sharing a workspace enables OpenSci to verify ORCID identities and relay encrypted connections to it. Guests load the same workspace client from OpenSci and pin the certificate from the invitation. The host manages membership, effective provider credentials, files and execution history. An owner can save an encrypted key once for all of their signed-in hosts. [Desktop setup](../../deploy/desktop/README.md) · [Routing and reconnects](routing.md)

The Mac app uses `bt-hostctl` for the desktop gateway. On Linux, `linux_service.py` supervises the private host and optional OpenSci connection. It calls `bt-hostctl` to prepare container images when the owner enables isolated workspaces. The routed web client uses `bt-routed-client` (Rust compiled to WebAssembly) to carry the same workspace HTTP requests and event stream over a host-pinned TLS connection. The browser keeps the host session cookie inside that connection.

Reasoning is optional evidence. A completed answer or tool request can carry
provider-disclosed text, a summary, opaque replay data, or no reasoning.
Record what arrived and keep summaries identifiable. Model and endpoint
catalogs describe advertised capabilities. The session records what happened.
A normal provider stop with only reasoning keeps the provider finish reason and
its evidence. The turn fails because the researcher received no final output.

### Human decisions

A tool call ID comes from a provider and can be reused. An approval or answer
addresses the request the person saw by session and journal sequence. Clients
must carry that sequence from the pending event or queue inspection through
submission. The host checks the displayed request and claims it atomically.
A stale submission leaves the current prompt untouched. The controller records
the gateway's verified subject for hosted requests and its signed-in subject
for direct connections. The journal records who decided or answered.

### Images in a conversation

A user attachment and an image returned by a workspace tool identify the exact raster bytes by SHA-256 and media type. The journal commits the original bytes and the first accepted event that references them in one transaction. A rejected message or turn contributes no attachment to the session. Matching bytes share storage, while each occurrence retains its own message and branch identity. The workspace path describes where a tool found them and may change later. The context manifest identifies the images selected for each model call. Provider adapters translate those images into their API’s input format, and the raw HTTP request records what was sent. Export and offline review use the journal. PDF rendering remains a workspace operation, so any vision-capable model can inspect the same rendered page.

## Core Principles

### 1. Session-As-Telemetry

A session is its telemetry log. The canonical record is the Belltower-owned SQLite store, not exported OTLP spans, not UI state, and not a derived message list.

Each event carries the fields needed to align with OpenInference semantics from day one:

- trace and span identifiers
- optional turn identifiers for grouping runtime work
- span kind (`AGENT`, `LLM`, `TOOL`, `CHAIN`, `SESSION`)
- provider and model identifiers
- token and cost fields
- tool metadata
- structured input/output attributes

OpenTelemetry export is additive. `bt-otel` reads stored session data and transforms it into OTLP/OpenInference spans; it does not replace the session store.

The internal rule is:

- typed `EventEnvelope`s are the canonical domain-event bus
- SQLite is the canonical durable store
- SSE is a projection of committed events
- `tracing` and OTel are mirrors or export layers over committed events, not the primary source of truth
- the runtime tracing bridge mirrors committed events after `seq_id` assignment and truncates large payload fields instead of replacing the canonical store
- the live execution and export views are derived from the canonical event log: OTLP/OpenInference export emits one trace per turn with `llm_call` and `tool_execution` spans underneath it, plus a session-scoped trace for related-session messages and tool operations outside turns

The write path is sacred:

1. construct a typed `EventEnvelope`
2. commit it to SQLite and assign `seq_id`
3. fan out the committed envelope to post-commit projections such as SSE and the tracing mirror

Neither SSE nor `tracing` is allowed to invent canonical events.
The SSE/UI path must be driven by committed envelopes, not by the tracing mirror.

This keeps replay, branching, and high-fidelity content durability under Belltower's control while still allowing first-class observability interop.

This also needs to scale beyond a single interactive thread.

Belltower should be able to understand work performed by related sessions, not only the currently active one.
That means the canonical model must be able to represent and inspect:

- parent and child session relationships
- delegation or spawned-agent lineage
- cross-session provenance such as "this branch/session was created from that session/turn"
- the operator-visible history of what each related session did

The bounded subagent foundation now uses this session graph directly: child
sessions may select independent configured models, and bounded same-lineage
related-session messages are durable canonical events rather than hidden
runtime state.

The implemented foundation and the remaining worktree/workflow constraints are documented in:

- [`./subagents-and-session-graphs.md`](./subagents-and-session-graphs.md)
- [`./participants-and-collaboration.md`](./participants-and-collaboration.md)
- [`./memory.md`](./memory.md)
- [`./reactions-and-playbooks.md`](./reactions-and-playbooks.md)
- [`./provider-output-and-transcript-model.md`](./provider-output-and-transcript-model.md)
- [`./tool-system-and-normalization.md`](./tool-system-and-normalization.md)
- [`./hooks-and-lifecycle.md`](./hooks-and-lifecycle.md)
- [`./signals-and-ingress.md`](./signals-and-ingress.md)
- [`./claude-code-lessons-and-adoption.md`](./claude-code-lessons-and-adoption.md)
- [`./session-bundles-and-trace-sync.md`](./session-bundles-and-trace-sync.md)
- [`./datasets-and-training-artifacts.md`](./datasets-and-training-artifacts.md)
- [`./event-taxonomy-and-write-path.md`](./event-taxonomy-and-write-path.md)

That document fixes one important boundary:

- branch lineage is for speculative continuation inside one session
- child-session lineage is for delegated or spawned work across sessions

Turn lifecycle is explicit in the canonical event taxonomy:

- `turn.started`
- `completion.requested`
- `completion.chunk`
- `tool.call.requested`
- `tool.approval.*`
- `tool.execution.finished`
- `completion.finished`
- `turn.finished`

That taxonomy is the real cross-crate contract.
Changes to canonical event kinds should be treated like protocol changes because they affect storage, SSE, tracing, export, and TUI rendering together.

#### Model spend and delegation limits

Each billable model request is identified by its session, turn, and call ordinal, including context summarization. Its charge settles from a provider receipt or the installation's recorded connection rate applied to measured usage. An explicit zero settles a call. Catalog estimates and pending charges each have their own count. The session store sums decimal USD for each member and the task. A delayed receipt appends evidence to the original call.

The runtime owns optional time and spend limits. A root limit covers its descendants, and a child can receive a tighter limit when spawned. Both default to unlimited. Before a model request starts, the runtime checks its ancestor deadlines and settled spend. The last admitted call can cross the dollar limit. Requests under a shared cost limit take turns at admission. Unknown prices alone allow work to continue. The workspace updates as the journal changes. Exports replay the same settled charges offline.

### 2. Server-First Transport

The canonical interface is `bt-protocol` over HTTP/SSE.

- `bt-server` owns the public API.
- `bt-client` is the only Rust client surface.
- `bt-tui` always talks through `bt-client`.
- interactive TUI mode may auto-start a colocated `bt-server`, but never bypasses the protocol.

Embedded runtime mode is intentionally excluded from v1 to avoid split execution paths.

For a new chat, the client may supply a request UUID to recover a lost
response. The host reserves a root ID before creating the chat folder.
The private controller records this reservation in its journal. For shared
workspaces the gateway owns reservations and authorizes access on every
retry. A request is bound to its creator, workspace and creation inputs.
Only the host assigns session IDs. A retry never changes settings, grants
approval or posts a message.

### 3. Raw Stream Durability

Provider responses are persisted twice:

- canonical structured events in the event log
- raw provider stream chunks in a dedicated durability table

This preserves replay/debugging fidelity and allows reparsing when providers change stream behavior or the harness improves its parser.

### 4. Projection-Backed Reads

The event log is append-only, but read paths do not scan serialized enums. Belltower maintains projection tables for:

- messages
- approvals
- tool runs
- branch heads
- cost summaries

Replay and export can still reconstruct from the canonical stream, but operational reads are projection-backed.

## Workspace structure

The [system map](system-map.md) identifies each subsystem, its callers, and the state it owns. It traces a local message and a remote collaborator’s approval, and lists the capabilities of each distributed package.

## Crate Responsibilities

### `bt-core`

Defines:

- IDs, messages, branches, sessions
- Belltower-owned event envelopes and payloads with OI-compatible attribute coverage
- config types
- provider/tool/auth/model traits
- approval evaluator abstractions
- shared errors and result types

`bt-core` must stay independent of app-specific assumptions and cannot depend on Belltower consumers.

### `bt-protocol`

Defines the public wire contract:

- versioned DTOs
- typed error envelopes
- monotonic SSE envelopes
- protocol version negotiation
- `Last-Event-ID` replay semantics

Generated TypeScript SDK work is deferred until the protocol surface stabilizes through dogfooding.

### `bt-client`

Owns:

- token discovery
- authorization header construction
- typed API helpers
- reconnect headers including `Last-Event-ID`

### `bt-session`

Owns the canonical SQLite store:

- WAL mode
- append-only events
- raw chunk durability
- branch tracking
- projection refresh
- replay helpers
- export helpers

The storage layer must support concurrent sessions while ensuring writes stay serialized.
That means one canonical writer path per database, with global `seq_id` ordering across sessions even when multiple sessions are active concurrently.

### `bt-runtime`

Owns composition:

- session services
- branch services
- approval state
- cancel and steer queues
- persisted session budget state and restart-safe budget accounting
- connection registry
- instruction resolution
- session store integration
- context preparation orchestration
- canonical compaction persistence

### `bt-agent`

Remains pure:

- turn loop
- tool-result re-entry
- retries
- per-turn budget and completion semantics inside the typed turn loop
- steer consumption

It must not absorb server, auth, or storage lifecycle logic.
It should not depend on `bt-session`, `bt-runtime`, `bt-server`, or `bt-auth`, and that boundary is now enforced mechanically with a dependency-closure guard that keeps `bt-agent` limited to `bt-core` and `bt-tools` among workspace crates.

The runtime-facing contract from `bt-agent` stays typed and storage-free. The
agent emits turn outcomes and transcript data, while synchronous lifecycle
observers let the runtime commit tool requests before execution and terminal
tool results together with their model-visible messages before they enter model
context. The same message value and identifier are used for both persistence and
provider context, and context manifests retain that identity for later
inspection. The observer is implemented by `bt-runtime`; `bt-agent` never
writes to or depends on the canonical store.

A model may request the same observation again. Execution identity comes from
the committed request. Reconnecting must never replay completed work. Before
each provider request the host checks cancellation and configured limits,
including usage already recorded during the active turn.

Each agent has its own history. Delegated assignments are task inputs. Replies
and progress are evidence, even on provider APIs that carry them in user
messages. The working context can shorten reports while keeping references to
the original journal entries.

The runtime binds approval reuse and inspection to the current request instance,
not merely a provider-supplied call identifier. A repeated identifier with
different arguments has a different request fingerprint and cannot inherit a
one-shot approval or stale terminal projection.
Reusable approval scopes are rehydrated from canonical approval-resolution
events rather than mutable projections. Runtime also refreshes context-manifest
source references before every provider call, so same-turn continuations point
to the exact committed tool messages they consume.

### `bt-context`

Owns request shaping:

- managed harness prompt assembly
- runtime-context prompt sections
- tool-guidance prompt sections
- provider prompt overlays
- token-budgeting heuristics
- compaction algorithms and summaries

Automatic compaction budgets the retained history below the trigger so that
the next tool result has room. Rebuilding the context preserves the delivery
order of messages, including reports claimed during a turn. Their original
receipt events remain the sources of record.

v1 prompt assembly is intentionally small and explicit:

- managed markdown prompt assets from `data/prompts/`
- generated runtime context including the session working directory (`cwd`)
- generated tool guidance from the actual visible tool specs
- global and project markdown instruction overlays
- the branch’s active checklist when the turn offers the opt-in `plan` tool

At the foundation layer, instruction provenance and reconstructability
touch both `bt-context` and `bt-runtime`:

- `bt-context` owns the effective prompt/input assembly pieces
- `bt-runtime` owns the orchestration path that requests and records them
- `bt-session` owns the durable record needed for historical reconstruction

### Runtime Boundary Warnings

`bt-runtime` is a composition crate, not a catch-all.

These concerns should not grow inside it:

- higher-order subagent scheduling or workflow policy beyond reusable
  lineage, mailbox, context, and admission primitives
- worktree lifecycle management
- export formatting
- provider-specific protocol behavior

If `bt-runtime` starts accumulating provider-specific branches beyond trait dispatch, the abstraction is leaking upward.

## Auth And Local Security

The native server loads the configured join token or generates one at startup and writes the preferred endpoint-scoped record under `~/.config/belltower/server-auth/`. The native client supplies a bearer token on protected requests, including SSE. A static token stays fixed. A token file is read per request. Loopback discovery consults the endpoint-specific record before the shared path. Other hosts require explicit credentials.

The native API listens on loopback. The private bearer identifies a signed-in controller. An enrolled gateway uses a separate credential to proxy authorized human participants. Browser users authenticate through the gateway. The native API has no bearer-to-browser login exchange.

## Catalog And Config

An owner can register an HTTPS model gateway from API keys. OpenSci keeps
the default model alongside the exact key target as account metadata. The
host projects these registrations into the same connection catalog used by
discovery, chat creation and execution. A key by itself cannot introduce an
execution route. Installation configuration takes precedence and a controller
pinned to one connection stays pinned. Only the owner can choose another
connection on a hosted chat. The controller resolves gateway keys exclusively
through the account vault and sends model traffic directly to the chosen base
URL using an existing provider adapter. No provider secret belongs in the
catalog, journal, browser storage or worker.

Belltower ships embedded data files for:

- provider defaults
- pricing
- context windows
- model recommendations

These ship with the binary and are overlaid by:

1. built-in defaults
2. global config at `~/.config/belltower/config.toml`
3. project config at `.belltower/config.toml`

This keeps the default provider catalog data-driven instead of hardcoding it in Rust logic.
Override files are strict: unknown keys fail with their full configuration path rather than silently falling back to embedded defaults.

## Instructions, Prompt Assets, And Skills

v1 includes a minimal markdown-based instruction system:

- managed built-in harness prompt assets
- global skill directory
- project skill directory
- no hook system yet
- deterministic composition order
- on-demand loading to preserve prompt/cache efficiency

The built-in harness layer is separate from user/project instruction overlays:

- [00-core.md](../../data/prompts/00-core.md) is the required workspace prompt.
- [00-conversation.md](../../data/prompts/00-conversation.md) supplies the shorter prompt when a turn has no tools. A custom installation can omit this file to use its core prompt for both modes.
- `data/prompts/provider/*.md` provides optional provider-family overlays
- global and project markdown instructions remain composable overlays loaded at runtime

Standalone binaries embed the shipped Markdown prompts. A source checkout
loads the same files from disk. Setting `BELLTOWER_DATA_DIR` explicitly selects
an installation's `prompts/` directory and requires its core prompt to exist.

Hooks are a separate later concept.

They should eventually exist as runtime or plugin lifecycle callbacks around session, LLM, tool, and error boundaries.
They are not the same thing as tools or skills, and they should not be implemented by pushing callback logic into `bt-agent`.

See:

- [`./hooks-and-lifecycle.md`](./hooks-and-lifecycle.md)

Cross-session semantic memory is also a separate later subsystem.

It should integrate through provider bindings, tools, signals, and reactions rather than by mutating the session model itself.

See:

- [`./memory.md`](./memory.md)

This v1 prompt and skill stack is enough to support structured prompt loading without introducing a larger plugin or hook system yet.

The next architectural layer on top of this is a real skill system and a reviewable self-improvement workflow:

- [`./skills-and-self-improvement.md`](./skills-and-self-improvement.md)

## Storage Model

The canonical store uses:

- `sessions`
- `branches`
- `events`
- `raw_chunks`
- message, approval, tool, branch-head, and cost projections

Each event receives a monotonic `seq_id`. SSE reconnection uses `Last-Event-ID` mapped to that sequence number. Branching is explicit and replayable; branch heads are tracked separately from the append-only stream. Rewind is represented as an append-only child branch from a selected parent event boundary, not as mutation of prior events.

Raw chunk durability needs first-class query ergonomics, not just bytes on disk.
The schema and indexes should support:

- all raw chunks for a given turn on a given branch
- all raw chunks for a particular LLM call within a session
- comparison between the finalized structured projection and raw provider stream data for the same turn

Session lineage should also be explicit and replayable.
The store should be able to answer questions such as:

- which session spawned or resumed which other session
- which turn or branch a child session came from
- what happened in descendant sessions after delegation
- how a higher-level autonomous workflow relates to the underlying session graph

If SQLite is unavailable, canonical turn progression should stop instead of silently degrading into a non-durable mode.
Belltower's main value disappears if the canonical store becomes optional.

## OpenInference And OpenTelemetry

OpenInference alignment is part of the core design, not a later addon.

- event payloads and attributes carry the information needed for OI-compatible LLM, tool, chain, and agent spans
- the runtime/store remain the source of truth
- `bt-otel` is responsible for mapping stored Belltower-owned fields into OTLP/OpenInference backends

The alignment is structural, not nominal.
Internal payload fields should stay Belltower-owned and stable even if OI semantic-convention names evolve.
Mapping to specific OI attribute names belongs in `bt-otel`.

This means Belltower stays useful even with no telemetry collector configured, while still supporting export to Phoenix or any OTLP consumer later.
It also means later dataset, replay, and training-artifact workflows can be built from the same canonical store instead of inventing a separate trajectory runtime.

## Scope Locks

In v1:

- steer is first-class
- branching is first-class
- raw chunk persistence is first-class
- OpenInference alignment is first-class
- standalone provider catalog/config layering is first-class
- bounded child-session spawn and same-lineage related-session messaging are
  first-class

Deferred to v2:

- session interop import/export with other runtimes
- native inference backends
- isolated-worktree lifecycle and higher-order workflow scheduling
- plugin hosting beyond MCP/custom tools

Bounded subagent execution is implemented as child sessions with explicit
lineage, independent control state, mixed-model settings, and a durable typed
mailbox. This does not imply that general workflow scheduling, role systems, or
shared mutable workspace execution are stable product contracts.

## Initial Delivery Bar

The first coding pass established the foundation for the harness.

- docs rewrite
- workspace/bootstrap
- `bt-core`
- `bt-protocol`
- `bt-client`
- `bt-session`
- `bt-runtime`

The current provider, tool, context, MCP, UI, and telemetry modules build on that foundation. Isolated self-improvement is a future design topic.

## Native evaluation layer

`bt-eval` owns bounded task/trial orchestration and snapshot-bound assessments. It
uses `bt-client` to execute native sessions and `bt-session` to freeze canonical
traces. Graders are native child sessions; human and model judgments remain
separate derived records. See [Native evaluations](../subsystems/native-evaluations.md).

## Standalone observational recording

`bt-recorder` ships `bt-record`, an offline capture/review/share client of
`bt-session`. It performs no agent execution and needs no runtime/server/provider.
Its source-byte events use the canonical store, atomic raw-chunk commits and
portable bundles. Its foreign-harness timeline is a derived observation, not
synthetic executable turns. The harness server-first execution contract remains
unchanged. See [standalone recorder](../subsystems/standalone-recorder.md).
