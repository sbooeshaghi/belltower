# Core, Protocol, and Server

This document covers the control-plane foundation of Belltower:

- `bt-core`
- `bt-protocol`
- `bt-client`
- `bt-server`

The closest case-study analogues are:

- `@mariozechner/pi-ai` for the external model/tool-facing contract shape
- `@mariozechner/pi-agent-core` for event-oriented execution semantics
- Hermes's API server and architecture docs for operator-facing protocol expectations

## Purpose

These crates define the public and internal contract that every other subsystem depends on.

If this layer is wrong, later work on the TUI, providers, tools, MCP, and telemetry becomes expensive to unwind.

## Crate Responsibilities

### `bt-core`

Owns:

- shared IDs
- event and message types
- OpenInference-aligned event envelopes
- provider/tool/auth/model traits
- shared config and error types

Design rule:

- `bt-core` must stay independent of app-specific behavior and UI concerns

### `bt-protocol`

Owns the canonical wire contract:

- request/response DTOs
- typed error envelopes
- SSE envelope shape
- protocol version negotiation
- replay semantics via `Last-Event-ID`. Catch-up reads stop at 500 rows or
  4 MiB of journal JSON. A single larger event travels intact. Continue from
  the last received sequence through the reported head or an empty page.

Design rule:

- if a Rust client or future GUI needs a surface, it should appear here first

For `GET /chats?activity_for=…`, `incoming` identifies the latest visible
incoming message sequence on each root conversation’s default branch.
The subset `agent_replies` repeats that sequence only for a final assistant
reply from a successfully completed turn. The gateway filters both maps to
the signed-in reader's audience. Direct messages use their own activity
map and never count as agent replies. Clients establish a baseline on
first load and announce only new unread messages.

### `bt-client`

Owns:

- authenticated request construction
- typed Rust access to the server
- SSE reconnect behavior
- explicit auth-mode constructors for:
  - remote clients with a bearer token
  - launcher-owned local flows that discover endpoint-scoped auth by base URL

Design rule:

- Rust consumers should not manually reconstruct protocol requests when
  `bt-client` already owns that behavior
- the discovered-auth path is a launcher/local-host convenience, not the
  baseline remote-client contract

### `bt-server`

Owns:

- the canonical HTTP/SSE API
- route-level auth enforcement
- health and bootstrap behavior
- server metadata and capability reporting
- session/event/control-plane endpoints

Design rule:

- the TUI and launcher may start the server, but must not bypass it

## Core Concepts

## 1. Server-First Transport

Belltower is not a local-only embedded runtime with a server bolted on later.

The control plane is:

1. `bt-server` publishes the API
2. `bt-client` consumes the API
3. `bt-tui` uses `bt-client`
4. future GUIs or apps consume the same protocol

This is the main place where Belltower intentionally diverges from the "CLI first, server later" pattern common in agent tools.

## 2. Typed Protocol Contract

The protocol must make the following things explicit:

- session creation and lookup
- canonical session budget DTO shapes for creation and later control updates
- branch-addressed message submission and operator/control mutations
- approval actions, including durable request snapshots and separate
  resolution evidence in inspection/event DTOs
- branch creation and switching, including optional event-boundary forks via
  `CreateBranchRequest.from_event_id`
- event replay
- model backends, recommendations, and connection-scoped model inventories
- provider and readiness status
- MCP status
- MCP reload control
- export and inspection surfaces
- workflow and lineage inspection

Each node in `GET /sessions/{session_id}/workflow` includes its parent session
and current runtime state. Optional `latest_turn_status` comes from the existing
turn projection. A client can distinguish a finished assignment from a child
that has yet to run without reading either transcript.

This should be versioned and golden-testable.

The shape rule matters here: session autonomy limits should appear as one
canonical `BudgetConfig`-backed DTO surface in `bt-protocol`, not as multiple
ad hoc scalar groups repeated across clients. Runtime enforcement can evolve on
top of that shared shape without changing the consumer contract.

The current server/runtime contract now uses that shape directly on session
creation. Both `POST /sessions` and `POST /sessions/{session_id}/spawn` accept
an optional `budget`. The model-facing `spawn_agent` tool accepts
`budget.max_wall_clock_seconds` and `budget.max_cost_usd`. Creation records
the local budget in the same transaction as the session and its initial work.
Omitting the budget leaves local limits unset. Session inspection reports local
configuration under `budget` and applicable time or spend limits under
`budget_scopes`, with the session ID that owns each limit. Later
turn completion atomically records runtime-owned `budget.checkpoint`, optional
`session.cancelled { reason: "budget_exhausted" }`, terminal evidence, and
`turn.finished` events without introducing a server-local budget model. The
server transports the resulting state and never owns a second budget predicate.

`GET /sessions/{session_id}/task-usage` accepts any session in a task and
returns the whole task’s total and each session’s own usage. The browser and
`bt-record usage` read the same journal projection, including settled charges,
catalog estimates and pending requests. On a file-backed journal the runtime
reads a consistent snapshot for each usage report. Chat reads and writes can
continue during receipt replay. When the report finishes, the runtime caches
the derived amounts with the event and raw-chunk sequences they cover.
The live response may also include `title_usage` for the single background
title request. Its model, reported token count and separate USD charge are
directory metadata. A provider charge or configured rate takes precedence over
an estimate. Without either kind of evidence the charge is unknown. Renaming
a chat does not erase the receipt. Task totals and exported traces exclude it.

## 3. Local API Security

The canonical local API is not anonymous.

The current design requires:

- a generated bearer token
- storage in the Belltower config directory
- protection of all non-health routes
- automatic use by `bt-client`

This keeps the local workflow simple without normalizing an unauthenticated control plane.

The local auth contract is now server-instance-scoped:

- `bt-server` writes a token record for its own endpoint under `~/.config/belltower/server-auth/`
- the record name is derived from the server URL so multiple local servers do not overwrite each other
- `bt-client` discovers auth by server URL first and only falls back to the legacy shared token path for compatibility
- long-lived local clients reread endpoint token files so server restarts and token rotation do not strand them with stale bearer tokens
- the launcher uses the same endpoint-first lookup order when probing an already-running server

This removes the main `401 Unauthorized` failure mode that came from rotating one globally shared token file while another local server was already in use.

## Key Flows

## Health and Startup

1. `belltower` loads config and determines whether to auto-start `bt-server`
2. `bt-server` exposes `GET /health` without auth
3. `bt-server` exposes `GET /server/info` with bearer auth for richer metadata
   and capability reporting
4. before launching the TUI, the launcher waits for health plus a successful
   endpoint-scoped bearer-token probe against an authenticated protocol route
5. all other routes require bearer auth
6. `bt-client` loads the token and talks to the server

## Session Control

1. create or resume session through `bt-client`
2. open SSE stream
3. send a message or control action; message ingress returns a typed
   `dispatched` or `queued { position }` outcome from the runtime-owned atomic
   admission transition rather than a client-side inference
4. receive ordered events with monotonic IDs
5. reconnect using `Last-Event-ID` if interrupted

Dispatch is asynchronous: send/approve/answer acknowledge durable admission
(202) and the runtime runs the turn on a detached task, so a client disconnect can
never abort an admitted turn. Turn outcomes are observed through the event
stream or the turns/queue inspection routes, not the dispatching POST's
status; a watchdog force-fails a turn whose task panics, and startup recovery
terminalizes turns interrupted by a crash. Clients that need the outcome
synchronously (headless runs, tests) use
`BelltowerClient::wait_for_session_settle`.

Approvals and clarifications must include `request_seq` in the JSON body.
Take it from the displayed queue item or the `seq_id` of the corresponding
`ToolApprovalRequested` or ask `ToolCallRequested` event. The session and
sequence identify the exact request even when a provider reuses a call ID.
For agent approvals, read the full tool arguments from the event identified
by `attributes["tool.request_event_id"]`. The snapshot is a preview.
A superseded prompt returns 404. Refresh pending actions before deciding
again. Approval scope lives in the decision. The optional boolean
`automatic_for_chat` takes effect only with an accepted human approval.
For an answer, supply `participant` alongside `call_id`, `request_seq`
and `response`. The hosted gateway supplies the verified identity.

On the authenticated gateway channel, `X-Belltower-Actor` carries the
verified subject for actor-bearing operations. The controller requires it
and assigns one-time scope to hosted approval decisions. A private bearer
cannot override its signed-in subject with this header. For `chat` and
`message`, the gateway wraps the native request in
`{"request": …, "participants": {"subject": "display name", …}}`. The
controller accepts this envelope only on the gateway channel.

A host can read a dormant journal in SQLite read-only mode through two
`bt-session` views. `host_chat_directory` exposes root IDs, display titles,
activity times, project paths and empty flags. `host_message_activity`
exposes human message sequences and subjects for direct-message read
heads. The gateway filters by authorized roots and rechecks access before
returning results. Neither operation requires a running worker. Before the first controller upgrade, the gateway installs the same [view definitions](../../crates/bt-session/src/store/host_views.sql) temporarily on its read-only connection. Listing a stopped chat neither starts the worker nor migrates the journal.

The internal gateway operation `PUT /sessions/{session_id}` creates or
recovers the root reserved by the host access database. Only the gateway
may choose an ID, with prompted approval. A retry uses the same reservation
and never allocates another automatic folder. After hosted deletion, the
same request ID returns HTTP 410.

Private and hosted clients retry `POST /sessions` with the same `request_id`
(UUID) and creation inputs after a lost response. Changing the request
under that ID returns HTTP 409. Without an ID, separate submissions are
distinct. The desktop and browser save the ID with the draft before sending.

For private requests the journal binds the UUID to the controller owner,
workspace, managed folder base and typed request before allocating a folder.
Recovery returns the committed root and original branch, including after a
restart. It never restores process-local auto-approval or overwrites later
settings. Hosted reservations stay in the access database, where the gateway
can check the current audience before replaying an acknowledgement.

Session inspection's `approval_count` sums committed decisions and current
pending requests. `pending_approval_count` identifies the pending subset.
Automatic decisions count after the journal commits them.

A client that loses the response to `POST /sessions/{id}/message` retries the
same message, including its ID and creation time. The journal uses that ID as
the event ID for either the direct user message or its enqueue event. An exact
retry acknowledges the existing admission without publishing events, queueing
another message or running another turn, including after restart. A pending
message returns its current queue position. After dispatch, the response is
`dispatched`. Clearing the queue and consuming cancellation both select and
drop only still-pending entries in the same transaction as their audit records.
A retry of a dropped message returns HTTP 410 with code `message_dropped`.
The client keeps the draft and waits for an explicit new send with a fresh ID.
Queue entries from before a workspace copy are historical. Retrying those IDs
in the copy returns a protocol conflict.

The ID is shared with human-only `/chat` posts. Reuse across endpoints,
sessions, branches, participants or message contents fails. The server assigns
the timestamp for `/chat` only. It verifies supplied image bytes before
comparing their durable references on either route.

The paginated event endpoint returns at most 500 records. Its `last_seq_id` is
the session head, not the page cursor. `BelltowerClient::all_session_events` follows
each delivered page's final sequence through the initially observed head; it
rejects incomplete or non-advancing pages. This is the bounded read used for
evaluation evidence lookup on long coding traces.

Desktop and browser open `GET /sessions/{id}/chat/window`. The response contains a
bounded page of display events and the context needed to read it mid-turn.
The browser merges both by event ID, orders them by journal sequence and resumes
the event stream after `cursor`. To read earlier activity it passes `older`
as the next window's inclusive `through` value. It can request the original
chat event at `/sessions/{id}/chat/events/{event_id}` when a reader opens a
tool result or inspects evidence. Each read is scoped to the same session.

The private terminal reads the same window contract at
`GET /sessions/{id}/branches/{branch_id}/chat/window`. This route projects up to
48 messages and operator commands in branch lineage order, including tool-only
messages. SQLite returns a preview for each journal envelope over 64 KiB.
These rows set `deferred` and retain the original event ID. The private JSONL
export contains the full records. The last page includes up to 16 KiB of the
branch handoff with a visible marker if shortened. The page follows fork
boundaries. Keep this route off the hosted chat allowlist. Both reads capture the partial
reply and the session-wide stream cursor in the same SQLite snapshot. Backfill
uses the inclusive `older` boundary and never changes the stream cursor.

`GET /sessions/{id}/chat/search?q=…` returns literal matches in messages,
handoffs and tool activity. Each match carries its source event ID, sequence
and an excerpt. The optional `before` cursor is exclusive. A page can return a
cursor with zero matches when the scanned range contains no matching text.
These reads use the existing journal and do not append events.

Operator shell requests also detach their bounded execution after durable tool
admission. The HTTP route awaits the result, but disconnecting the client does
not discard execution or its canonical terminal write. Evaluation recovery can
therefore settle the original command without replaying it.

An interactive terminal belongs to one human, session and branch. Opening it
starts a persistent PTY through the session's workspace adapter. The controller
streams the terminal's display and accepts input, resize and close operations
from its opener. A hosted terminal runs as the existing analysis container
user in `/workspace`. The reference host authenticates every request and fills
in the participant from the signed-in account. The journal records the open,
display bytes and close as operator events. Password input with terminal echo
disabled stays outside the trace. Closing the stream releases the PTY.
An offline recording supports inspection only.

Branch identity is part of the write contract, not server-side ambient state.
`UpdateSessionRequest`, `UpdateSessionBudgetRequest`,
`CancelSessionRequest`, `SteerSessionRequest`,
`RecordOperatorCommandRequest`, and `RunShellCommandRequest` require a
`branch_id`, just as message and compaction requests do. Handlers validate that
the branch belongs to the path session and pass the same identity into runtime
events. Settings and budget remain session-scoped projections; their branch is
canonical provenance for the operator invocation. While a turn is active,
cancel and steer additionally require the requested branch to own that turn; a
mismatch returns a protocol error before any event is appended. The browser also sends the observed turn ID with Stop so a delayed click cannot cancel the next turn. This keeps the
canonical event branch equal to the work that was actually controlled.

Extended-tool sessions also register four server-hosted model tools over the
same runtime/store boundary:

- `spawn_agent` creates and dispatches one bounded child session on the parent’s model, connection and serving route
- Both spawn entry points accept optional `max_descendants`, a lifetime
  cap shared by all further sessions below that child. A delegating child sees
  the available count in its recorded turn prompt. `list_agents` returns
  the caller's `remaining_descendants` at the time of inspection. The store
  checks all applicable caps again when it creates a child.
- the operator route `POST /sessions/{id}/spawn` has the same dispatch
  contract: the objective is delivered as a wake instruction and the child
  starts immediately; `dispatch: false` opts into a prepared-but-idle child
- `send_agent_message` records a typed message to any session in the same
  lineage tree (parent, child, sibling, or deeper relative) and may wake an
  idle destination; `target_branch_id` is required, and replies must name the
  exact branch from the immutable reverse message edge; parents are not copied
  on peer traffic
- `list_agents` returns canonical workflow lineage plus recent mailbox
  records, optionally for another same-tree session via `target_session_id`
- `wait_agent` performs a bounded mailbox wait without joining or cancelling
  another session

These are tool adapters, not an alternate control plane. The server does not
own lineage, mailbox status, message claim, settings selection, or turn
continuation semantics. `spawn_agent` is always approval-gated and requires
explicit shared-workspace consent until isolated-worktree lifecycle exists.
Mailbox events are ordinary committed events, so SSE replay and portable
session bundles carry them without a tool-specific transport format.

Server handlers stay thin in this flow. They may provide runtime adapters for
tool-registry construction and provider construction, but turn semantics remain
runtime-owned. Budget eligibility is part of the runtime/store admission or
continuation claim, not a separate HTTP precheck, and successful admission
returns an opaque runtime-issued turn capability bound to the admitted session
and branch. Approval and pending-input endpoints also delegate one exact
request-sequence claim to runtime/store; the server does not resolve the
decision and then race a separate turn start. Budget configuration is also
runtime/store-owned and is accepted only while the session is idle. The runtime validates the executable
provider/auth/model path before recording model-visible context mutations for
that turn. Failed provider construction or credential preflight is surfaced as
durable runtime failure state, not as a server-local partial continuation.

## Design Commitments

- `bt-protocol` is the only supported Rust consumer boundary
- typed errors are part of the public contract
- missing sessions, branches, and tool calls should surface as `404 not_found`
  envelopes rather than leaking through `runtime/invalid_state`
- SSE replay behavior is not best-effort; it is a required feature
- protocol compatibility needs a real promise once v1 stabilizes
- richer server metadata belongs in a typed protocol route rather than ad hoc
  launcher probing

## Stabilization Discipline

For the current release push, this layer is under protocol stabilization.

That means:

- route names, DTO shape, typed errors, and SSE envelopes are now guarded intentionally
- pre-release cleanup is still allowed, but only intentionally and together with fixture/test updates
- the point is not to stop development
- the point is to let TUI, auth/models, MCP, and export work continue without accidental wire drift

The operational rule lives in [`../development/protocol-stabilization.md`](../development/protocol-stabilization.md).

## Human Checkpoints

Use these tests while developing this layer:

1. `GET /health` succeeds without auth
2. protected routes reject missing or bad bearer tokens
3. a session stream can reconnect with `Last-Event-ID`
4. `bt-client` can consume the same session/control surfaces the TUI uses
5. protocol changes can be guarded with golden tests

## Current Priorities

The next improvements for this layer are:

- maintain the new protocol fixture and compatibility harness as the route/DTO surface evolves
- sharper bootstrap and session-list surfaces for the TUI
- continued clarification of remote-consumer versus launcher/local-bootstrap
  seams, following [`../development/consumer-modes.md`](../development/consumer-modes.md)
- clearer documentation coverage for the current route surface, especially readiness, workflow, and MCP
- live-client validation against real export/collector consumers

The web workspace exchanges the initial bearer invitation at `POST /api/workspace/session` for a 12-hour HTTP-only, SameSite=Strict cookie. HTTPS joins set Secure. Cookie-authenticated API requests also require the workspace request header. The native bearer interface continues to work independently. Rotating the invitation invalidates its browser sessions.

`GET /sessions/{session_id}/files` previews project-relative filenames from the workspace list tool, bounded to its scan depth and first 200 entries. `POST /sessions/{session_id}/name` commits the display name and an operator command for that branch in one transaction. The session ID and existing chat links survive renaming.

### Shared workspace files

The authenticated workspace browser resolves a session to its project root.
`GET /sessions/{id}/directory` lists a directory with optional relative `path`
and exclusive `after` cursor. Names ending in a slash are directories.
`POST /sessions/{id}/file?path=…` creates a file from raw request bytes.
The controller records an attributed `upload_file` operation on the active
branch before publishing the file. The receipt includes the project-relative
path, size and hash. Publication is atomic and an existing name returns 409.
A worker may lose its acknowledgment after publishing. A 500 with
`outcome: unknown` means to check the folder before retrying. If the write
finished but recording its receipt encountered an error, the 500 preserves
the worker’s known outcome (`created` or `rejected`). A created file must
not be uploaded again. The upload limit is
8 MiB. `GET` on the same URL returns up to 8 MiB of the original bytes and
the full size in `X-Workspace-File-Size`. Open previews use the response ETag with
`If-None-Match`. An unchanged file returns 304 without reading or sending its contents.
A shared file opens in the workspace tray beside the chat. The preview stays open across chats in the same project. On narrow screens the tray overlays the chat.
Subsequent agent tool reads appear normally in the session journal.
