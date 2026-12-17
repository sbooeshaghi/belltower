# Session, Runtime, and Agent

This document covers the execution core of Belltower:

- `bt-session`
- `bt-runtime`
- `bt-agent`

The closest case-study analogue is `@mariozechner/pi-agent-core`, plus `pi`'s session/tree docs and Hermes's session storage architecture.

Read it with:

- [`../architecture/event-taxonomy-and-write-path.md`](../architecture/event-taxonomy-and-write-path.md)

## Purpose

This layer makes Belltower an agent harness rather than just a model client.

It is responsible for:

- durable session history
- runtime composition and control
- the pure turn loop

## Crate Responsibilities

### `bt-session`

Owns:

- SQLite schema and migrations
- append-only event writes
- raw chunk durability
- branch tracking
- projection-backed reads
- replay helpers

Opening a current database preserves the recorded event bytes. Databases from the prototype that stored a top-level `trace_id` in those events are outside the supported upgrade path.

### `bt-runtime`

Owns:

- session services
- branch services
- approval state
- connection registry
- instruction resolution
- control queues for cancel and steer
- persisted session budget state and restart-safe budget accounting
- provider/tool/session composition
- context preparation orchestration
- canonical compaction decisions and persistence

### `bt-agent`

Owns:

- turn execution
- streaming accumulation
- tool-call re-entry
- retries
- finish-state handling
- per-turn budget/completion semantics inside the typed turn loop

It must remain storage-agnostic and server-agnostic.
It should not depend on `bt-session`, `bt-runtime`, `bt-server`, or `bt-auth`.
That dependency closure is worth enforcing mechanically, not just by convention.

The agent loop may emit runtime-facing turn results, but it must not write directly to SQLite or any other canonical store.

A repeated read is a new action when the model issues a new request. Reopening
a journal does not execute prior calls. The session store checks the current
turn's recorded token usage against the configured session allowance at
provider admission, including summary requests. An in-flight response can
exceed the remaining tokens. Subsequent calls wait for a renewed allowance.
Only the terminal checkpoint increments the turn count. Deadline and cost
limits retain their existing subtree scope.

## Storage Model

Tool and approval projections use the tool request event UUID. A provider
can reuse a call ID. Opening a journal with the previous composite projection
rebuilds derived rows from events and preserves the original evidence. A spend limit counts all settled charges in the
session and its descendants, including charges before configuration. Reopening
the journal preserves its recorded accounting. Budget updates recheck stopped
sessions in the subtree. They clear only budget stops with no exhausted scope
or outstanding operator stop. Each clearance is journaled with the update.
Pending approvals still need a decision and queued work keeps its usual claim.

The canonical record is the Belltower-owned SQLite store.

At minimum it includes:

- `sessions`
- `branches`
- `events`
- `raw_chunks`
- projections for messages, approvals, tool runs, context manifests, branch
  heads, costs, and session budgets

`active_turn_projection` is a rebuildable store-owned coordination read model.
It enforces at most one active turn per session while keeping
`turn.started`/`turn.finished` as the canonical historical record. A matching
`turn.finished` releases ownership; a stale finish for an older turn cannot
clear a newer active turn.

The budget projection is the canonical read model for session autonomy limits and
used-so-far counters:

- `budget.configured` is the sole owner of the durable limit shape
- `budget.checkpoint` advances only restart-safe tokens/turns/time/cost counters;
  it never copies limits from a stale runtime read
- budget policy may change only while the session is idle. The store rejects a
  configuration update while a turn owns the active slot; an idle update that
  is already exhausted by persisted counters records its configuration and
  resulting cancellation atomically. A prior cancellation for another reason
  does not suppress the distinct `budget_exhausted` event. Increasing a limit
  clears a budget stop in the same transaction. An explicit operator stop
  still takes precedence
- active-time checkpoints retain their original meaning. A wall-clock limit expires
  at the configuration event's timestamp plus the specified duration. This
  deadline includes idle time and server downtime. Each active turn observes
  the earliest deadline in its ancestry, including updates made to idle ancestors
- turn and token limits apply to the configured session. A spend limit includes
  every request in that session and its descendants. Enforcement sums provider
  receipts and charges computed from explicit connection rates using decimal USD.
  Unpriced calls remain visible and eligible for further work
- provider calls sharing a spend limit run one at a time. The request append
  acquires its slot atomically and the terminal completion releases it, including
  on failure or cancellation. An interrupted turn releases its slot during
  recovery. The final admitted request can take settled spend over the limit,
  and its terminal event wakes waiting siblings to check the threshold again.
  Context summarization and follow-ups use the same admission path
- direct user admission and queued/steered continuation claims evaluate the
  projected budget inside the same write transaction that would acquire
  active-turn ownership; exhausted work remains durable but cannot be claimed
- terminal execution and interrupted-turn recovery keep active ownership until
  the store atomically commits the checkpoint, any resulting cancellation,
  terminal evidence, and `turn.finished`; normal completion, preflight failure,
  resumed failure, sibling approval suspension, and interrupted-turn recovery
  all follow this ordering. The transaction first proves that the exact
  session/branch/turn still owns the active slot, so duplicate or stale live
  finish attempts append nothing
- non-terminal live tool request/result transitions and in-turn approval
  evidence append through an exact session/branch/turn ownership transaction.
  After another runtime recovers a turn, the stale worker cannot append those
  lifecycle events. Deferred operator approval instead starts a newly admitted
  resume turn before execution
- standalone budget checkpoints also require the exact active owner; an old or
  already-finished turn cannot mutate durable budget accounting
- `session.cancelled { reason: "budget_exhausted" }` is the canonical stop
  marker when a configured ceiling is reached at a turn boundary

The durable session and branch rows are store-owned records.
`session.started` is emitted on first canonical activity, not as a synthetic
session-row creation event.

Important design rules:

- writes stay serialized
- reads come from projections where possible
- replay comes from the canonical stream
- branching stays explicit and replayable
- each settings revision identifies one immutable, self-contained connection,
  model, and tool-mode snapshot; the store allocates the next revision inside
  the same write transaction that appends `session.settings.updated`, and replay
  may only reassert identical contents. The settings projection is session-
  scoped, while the update event records the explicitly addressed invocation
  branch as provenance
- budget policy is also a session-scoped projection, but every
  `budget.configured` event records the operator's explicit invocation branch;
  neither settings nor budget updates infer the default branch
- tracing and live delivery follow the canonical commit. Live subscribers
  receive events in journal order. The HTTP stream
  replays from the last delivered sequence number when a notification skips ahead.
- if the canonical store is unavailable, canonical turn progression stops rather than silently degrading into a non-durable mode

Model-visible turn input is also store-owned. Runtime context preparation loads
branch-aware message records from `bt-session`, preserving the source branch and
`seq_id` for each included message. `turn.context_manifest.recorded` is then
projected into `context_manifest_projection` so inspection, export, and future
memory/context features can compare the exact provider-call boundary without
rescanning raw events or inferring prompt contents from the TUI.

## Event Sequence

The most useful thing copied from `pi-agent-core` is not the code, but the explicit event sequence.

User ingress is one atomic store transition. Under one SQLite write
transaction, runtime checks the current settings revision, session control
state, and budget eligibility, then does exactly one of the following:

- appends the user message and `turn.started`, acquiring active-turn ownership
- appends `session.queued_message.enqueued` and its audit event, preserving the
  settings revision active at enqueue time

The server transports this typed outcome; it does not inspect process-local
state and independently decide whether work is busy. Two concurrent clients
therefore cannot both start turns for the same session. Queue and steer
continuations likewise claim their exact durable event identifiers and append
their resumed `turn.started` transition atomically, and cannot acquire work
after the session budget is exhausted. Approval and pending-input continuations
use the same rule: the store identifies the exact original request by its
session, branch, turn, call id, tool name, and request sequence, validates it is
still pending, and commits the resolution plus resumed `turn.started` in one
transaction. Cancellation remains pending and wins over resume; transport never
approximates either decision with a precheck.

For a normal prompt:

```text
user message
-> session event append
-> turn.started
-> turn.instructions.recorded
-> assistant turn starts
-> streamed assistant chunks
-> assistant message finalized
-> turn.finished
```

For a tool-using turn:

```text
user message
-> turn.started
-> turn.instructions.recorded
-> assistant streamed response
-> assistant tool call finalized
-> operation metadata, tool request, and assistant tool-call message persisted atomically
-> approval or policy decision
-> tool execution
-> terminal tool result and tool message persisted atomically
-> assistant continuation turn
-> completion
-> turn.finished
```

Before the first tool runs, the runtime commits every assistant tool-call
message from the model response together with the first tool's operation
metadata and request event. Multiple proposals share one span, in model order.
Each later tool records its own operation and request against that span when
it reaches the front of the batch. A reviewer can distinguish what the model
proposed from what actually ran.

The terminal event and model-visible result for each tool commit together.
Both request and result transactions require the exact active turn owner.
The next model step sees the same message identities that appear in the
context manifest. Final turn persistence skips those already-recorded messages.

An approval or input resumes the remaining proposals in order under the
chat's current permissions and the original model request's file observations.
Only the collaborator who claims the pending request can resolve it.

Runtime refreshes source branch and sequence references immediately before each
provider call, including same-turn continuations after safe tools that require
no approval. It does not reuse the pre-tool manifest boundary for later calls.

Human-invoked operator tools use the same canonical operation, request, and
terminal lifecycle without pretending to be assistant transcript output. Their
admission pair is `tool.operation.recorded` plus `tool.call.requested`; their
terminal pair is `tool.execution.finished` plus
`operator.command.recorded`. Both pairs are atomic. This keeps inspection and
telemetry uniform while preserving the distinction between model context and
operator audit history. If the initial terminal batch fails after execution,
runtime writes a terminal/command/session-error recovery batch before returning
the original persistence failure, preventing a recoverable append fault from
leaving the operation indefinitely requested.

Request identity is more specific than a provider-supplied call identifier.
One-shot approvals are consumable authorizations bound to session, call
identifier, and request fingerprint. They unlock only the suspended request
that received the decision; a later request cannot reuse that decision even if
the provider repeats the same call identifier and arguments. If a call
identifier is reused, projections and inspection resolve it to the latest
request instance and clear stale result or approval state until that instance
receives its own terminal and decision events.
Session and Always approval scopes survive restart because runtime replays the
canonical `tool.approval.resolved` stream in sequence order. It does not treat
the mutable approval projection as durable policy state.

For a paused approval:

```text
assistant requests tool
-> approval request persisted
-> turn.finished records awaiting_approval and releases active ownership
-> human approves or denies
-> runtime commits the resumed turn and decision together
-> the admitted turn carries the resolved call ahead of unissued siblings
-> runtime records the result and its message before the next model request
```

The runtime runs a resolved approval under the same cancellation guard as
the rest of that turn. A denial needs no tool registry or live model to record
its result. For approval the runtime checks the pinned binding and dispatch
authority after discovery. Immediate and approved calls pass the original
arguments, cancellation signal and expected file hash to the same registry
invocation. The HTTP server supplies the adapters and acknowledges admission.
The runtime owns the worker, tracks its latest claim and wakes related sessions.

Pending user input follows the same boundary with `awaiting_input`. A paused
turn is historical, not secretly active: continuation creates a new
`turn.started` carrying the original settings revision and resume provenance.

These sequences now need exact turn identifiers and event names, not just implied phases. The runtime should be able to answer:

- which events belong to which turn
- which turn was waiting on approval
- which turn resumed after approval
- which turn performed a given tool call or compaction step

The event taxonomy is therefore the real coordination surface.
At the prose level, the sequences above should map one-to-one onto canonical event kinds such as:

- `message.appended`
- `turn.started`
- `completion.requested`
- `completion.chunk`
- `tool.call.requested`
- `tool.approval.requested`
- `tool.approval.resolved`
- `tool.execution.finished`
- `completion.finished`
- `turn.finished`
- `context.compacted`
- `session.cancelled`
- `session.steered`

One running controller owns each on-disk journal. It holds an operating-system
lock on the adjacent `.controller.lock` file before starting recovery. The lock
is released when the process exits, including after a crash. The file may stay
on disk. Readers and exporters can open the journal while the controller runs.

Runtime startup treats any `turn.started` without a matching `turn.finished`
as an interrupted turn and appends canonical failure events before exposing the
session as idle again. Resumed approval/input turns retain the
`interrupted_after_resume` finish reason; ordinary active turns use
`interrupted_after_restart`. This keeps recovery visible in session execution,
telemetry, and export rather than leaving stale live state in memory.
If execution may have begun but no terminal transition exists, recovery appends
a non-retryable `tool_outcome_unknown_after_restart` result for that specific
request instance. It never retries a potentially side-effecting tool
automatically. A durably denied request receives a deterministic denied result;
calls still waiting for an approval decision or user input remain explicitly
pending rather than being misclassified as interrupted execution.
If a detached worker fails while the controller is still running, its watchdog
recovers the exact claim most recently assigned to that worker, including a
queued, steered or related-session continuation. The turn records
`interrupted_worker`. An unconfirmed tool records the non-retryable
`tool_outcome_unknown_after_worker_failure` result.
The same unknown, non-retryable terminalization applies to interrupted unbound
human operator requests. Recovery preserves their operator origin and never
silently promotes them into agent transcript context or retries them.

After resolving the configured connection identity and model label required by
`turn.started`, direct user admission records that boundary before auth,
provider construction, model execution, or tool preflight. Direct, queued, and
steered admission return an opaque `AdmittedTurn` capability for that exact
durable boundary; the turn orchestrator cannot be entered with a caller-supplied
turn id or a boolean that claims the turn was already started, and the
capability cannot be rebound to a different session or branch. Approval and
pending-input resume produce the same capability only after their exact pending
request and resumed-turn ownership commit atomically. If later preflight fails,
runtime appends a turn-bound `session.error` followed by `turn.finished {
status: "failed" }`. This ordering keeps ingress atomic without leaving stale
active ownership.
Persisting enough settings metadata to admit work after a connection has been
removed from local configuration remains follow-on hardening rather than
current behavior.

## Turn Contract

Approval pause/resume is a coroutine problem, not a UI trick.

The runtime-facing turn boundary should behave like an explicit typed outcome, for example:

- complete
- approval required
- cancelled
- budget exhausted

Today Belltower may represent that with structured turn results rather than a single enum in every path.
That is acceptable only if the semantics remain explicit:

- the runtime persists the approval request
- the turn suspends cleanly
- the runtime validates the exact pending request and persists the human
  decision with the resumed `turn.started` boundary in one transaction
- budget, cancellation, and active-owner predicates are evaluated in that same
  claim; a rejected claim does not consume the pending request

The agent loop should never block on server IO it does not own.

Settings mutation is also part of the turn contract now:

- the store allocates settings revisions transactionally and never mutates an
  existing revision to contain different connection, model, or tool settings;
  each settings event is a complete snapshot so replay never consults mutable
  session-row state
- every turn starts under an explicit `settings_revision_id`
- paused turns resume under the revision captured by their original `turn.started`
- queued follow-up input runs under the revision captured when it was enqueued, not whatever the session row says later

## Compaction Ownership

Compaction ownership needs to stay split cleanly between `bt-runtime` and `bt-context`, not drift into `bt-agent`.

The clean model is:

- `bt-context` owns prompt shaping, token budgeting, and the compaction
  policy (trigger math, retention selection, summary composition); it is
  pure — the runtime supplies provider-observed usage and previous-summary
  chain state as inputs
- the runtime checks at turn admission and after every completed tool batch,
  once new user and agent messages have been admitted. A resumed batch uses
  the same path. It compares the last measured primary call's usage plus
  intervening input with `context.compaction_trigger_fraction` (default 0.9)
  of the selected route's advertised window, falling back to the model window
  when routing is automatic or the limit is unavailable. The measured total
  already includes the previous call's tools. The runtime adjusts it by the
  difference in estimated schema cost when the offered definitions change.
  Its independent prompt estimate includes the current system prompt, messages,
  and tool definitions, with the output reserve held back. A checkpoint starts
  a fresh window for those observations. An interrupted request with unknown
  usage leaves the last measurement in effect
- automatic compaction targets seven eighths of the smaller of the trigger
  and the prompt budget. If the provider counted more tokens than the local
  estimate, retention shrinks proportionally. This leaves room for subsequent
  tool results even when the current prompt still fits the hard limit
- retention is a sliding window on the canonical substrate: pinned system
  prefix, then older real user messages verbatim (newest-first within
  `context.compaction_user_message_budget_tokens`, default 20k), then the
  summary as a system message, then the recent tail verbatim (all roles).
  Cuts land only at message-unit boundaries: a tool_use and its
  tool_result — including approval-paused calls with interposed messages —
  are one indivisible unit. When a batch is too large, the working request
  keeps each call and result, the current user instruction, and a short
  excerpt with a journal pointer for each oversized output. The full output
  stays in the trace
- the runtime asks the current model (or `context.summarizer_model`) for a
  concise plaintext handoff from the older messages and previous summary.
  It requests low reasoning effort on routes that support it. Each summary
  has its own request, stream, finish and usage receipt. The pre-turn call
  uses ordinal 0. A post-tool call uses the next primary ordinal with bit 31
  set. If the model cannot finish its handoff, the runtime uses a deterministic
  digest. Journal source pointers are available with either summary method
- composition is a chain, not a stack: the previous summary (from the last
  `context.compacted` event, plus any marker-prefixed summary message
  found in history) is folded into the new summarization input and never
  retained alongside the new summary. Manual `/compact` uses the synchronous
  deterministic-digest path. Both automatic and manual compaction record
  `context.compacted` only when the replacement reduces the estimated size of
  the normalized prompt. Otherwise the original normalized context stays intact
- provider/auth/model preflight happens before runtime records model-visible
  context mutations such as `context.compacted`; a provider path that cannot
  execute records a durable failure instead of leaving a successful compaction
  fact behind
- the agent receives a ready-to-send request rather than discovering context-window failure mid-turn

Compaction must remain a canonical event and record:

- a stable compaction id
- the window chain: window number plus previous/first compaction ids on the branch
- whether compaction was forced or token-budget driven
- the phase (`manual`, `pre_turn`, or `post_tool`)
- completed or failed status
- provider and model for the prepared request
- the context boundary sequence id used for the prepared request
- the synthetic summary message id
- the first kept message id, branch id, and sequence id — message-id refs
  are mandatory (seq ids are stripped from portable bundles)
- time spent assembling the checkpoint locally (`latency_ms`). The maintenance
  call's `completion.finished` records the time spent on the provider request
- what was dropped or summarized
- the replacement summary (and, in `reason`, whether it was model-written
  or the digest fallback)
- token/message accounting before and after
- preserved file-read and file-modified metadata

When compaction succeeds, `bt-context` constructs the synthetic system summary
message (its text begins with the stable `[compaction summary]` marker) and
returns its message id. `bt-runtime` assigns the durable `compaction_id`,
derives the window chain from the branch's previous `context.compacted`
event, records `context.compacted`, and records a model-visible compaction
attachment in the following context manifest. `bt-agent` only sees the
prepared provider request; it does not decide or persist compaction.

Each model request resolves source references from its selected message IDs.
The store reads ordinary message positions without loading transcript bodies.
It applies branch fork cutoffs to the selected mailbox receipts and resolutions.
A wake becomes visible at its claim and points back to the original receipt.
Preflight still reads original tool results to reconstruct file versions before
restoring previews.

The checkpoint records the last covered event, ordered retained message IDs
and any shortened tool excerpts. Reopening a session restores that working
view and appends later messages. Forks inherit only checkpoints visible at
the fork. A successor is recorded against its expected predecessor, so a
concurrent manual compaction cannot replace newer work with an older summary.
`session_search` finds a journal event and `inspect(query="event")` opens it.
Compaction pointers also support `inspect(query="message")` with the original
message ID. Both return bounded pages.

## Branching Model

Branching is first-class.

That means:

- branch heads are explicit
- a fork commits its inherited plan, creation, optional summary and optional
  activation with the default branch change in one transaction
- replay is branch-aware
- switching branches is not a UI trick
- rewind is modeled as an append-only branch fork from a selected parent event,
  not as mutation of prior events
- summaries may be attached to branches when leaving active work

This is one of the strongest `pi` patterns worth preserving in spirit.

## History benchmark

To measure private history reads, run
`cargo test -p bt-session --lib history_profile -- --ignored --nocapture`.
Set `BT_HISTORY_RSS=1` to run the cold reader under `/usr/bin/time` on macOS
or GNU/Linux when available. Maximum resident set size uses bytes on macOS
and KiB with GNU time. Use the same build profile and compare repeated runs
on the same machine.

Each disposable database holds 96 or 2,048 tool messages of 1 KiB each.
A third case grows just the last 48 results to 256 KiB each. A fresh process
opens the store, lists sessions and branches, reads the latest window and
serializes it. Filesystem caches may be warm. Other timings cover paging
all rows, decoding the full event log, replaying eight events after a saved
cursor, four child sessions committing 48 messages apiece concurrently and
20 window switches across the parent and children. These storage timings
exclude model inference, transport and screen rendering.

## Session History Search

Session history search is a store-backed inspection surface, not model memory.

The owning seam is:

- `bt-session` searches canonical stored events and returns stable references
- `bt-runtime` exposes the query as a read-only runtime facade
- `bt-server` and clients transport the typed response
- agents use the read-only `session_search` and `inspect` tools

The default search scope is the active branch lineage so the model searches the
same durable history that would be considered relevant to the current branch.
Cross-branch search is explicit. Search results must identify the session,
branch, turn, event sequence, event id, and tool call when applicable, so later
inspection, export, replay, and operator review all refer to the same canonical
objects.

This surface should remain exact-text search over historical session events.
If Belltower later adds semantic memory or cross-session retrieval, that belongs
behind a distinct memory subsystem and should not be smuggled into this runtime
inspection path.

## Control Model

The runtime must own:

- cancel
- steer
- session-level budget state
- restart-safe budget accounting
- budget-driven control-plane outcomes such as cancellation and inspection state

These are runtime/session concerns, not TUI-local features.

Cancel and steer are explicitly branch-addressed. Runtime validates an active
turn's branch ownership and appends the control event while holding the same
serialized store boundary, so turn completion or a new claim cannot race
between validation and commit. A cross-branch request is rejected without
changing projections or appending misleading evidence. When the session is
idle, an explicitly addressed control remains valid and preserves that branch
as its provenance.

The clean budget split is:

- `bt-agent` stays pure and emits the typed turn outputs that budget
  checkpointing consumes
- `bt-runtime` owns persisted budget configuration, restart-safe
  accounting, checkpoint emission, and session/control-plane consequences
- `bt-server` only surfaces that runtime-owned behavior through the
  transport boundary

Runtime startup recovery should stay store-query driven. Reopening the runtime
closes unfinished resumed turns from durable turn boundary events
(`turn.started` / `turn.finished`) rather than reconstructing full session
inspection for every historical session.

## Related Sessions And Subagents

The current subagent foundation preserves the same ownership split as ordinary
turns:

- `bt-session` owns parent-child metadata, atomic paired mailbox events, message
  status projection, FIFO wake claims, and restart reconstruction
- `bt-runtime` owns lineage validation, spawn admission, message delivery and
  claim APIs, model-visible context assembly, destination settings resolution,
  and post-turn continuation ordering
- `bt-server` owns only the model-facing adapters and asynchronous execution
  host for `spawn_agent`, `send_agent_message`, `list_agents`, and `wait_agent`
- `bt-agent` remains unaware of session graphs and continues to operate on an
  ordinary typed turn request

Related-session messages do not become transcript messages. Received messages
are projected into model context with explicit source provenance only after
delivery or claim. A `wake` message starts work through the same admitted-turn
path as other continuations, and queued wakes are considered after cancel and
steer but before ordinary queued user follow-ups. A busy recipient can also
claim mail between tool batches and the next provider call. Progress arrives
at that same boundary without waking an idle recipient. Context rebuilds
order each report by the sequence at which it became visible. Subsequent
tool results stay after that report, including during the turn that claimed it.
Each distinct report or update has one share of the report allowance. Repeated
mailbox pages point to the same receipt. If compaction drops the inline message,
a surviving mailbox row can carry its excerpt. The journal retains the full text.

Every new related-session message names its destination branch explicitly.
The model-facing tool obtains that identity from `list_agents`; runtime never
silently substitutes the destination session's default branch. For a reply,
the received `in_reply_to` message is the authoritative route: the reply must
reverse the original source/destination session and branch edge exactly.
Runtime rejects conflicting input before append, and `bt-session` enforces the
same rule in the atomic delivery transaction so a concurrent default-branch
change cannot redirect durable evidence.

A model sending a `result` or `error` may omit the assignment ID when exactly
one claimed instruction or question matches the return route. An `answer`
can likewise settle a claimed question. The runtime records its ID in the reply.
A retry on the same turn returns the existing receipt. Multiple matches require
an explicit `in_reply_to`.

The runtime and `wait_agent` use the same active-turn claim. `bt-session`
atomically records which messages the active turn took. Context reconstruction
and live delivery use the same message identity and receipt. The server rechecks
pending work when a session becomes available.

Child sessions have independent settings revisions, approvals, queues, cancel,
steer, and optional local limits. Each ancestor's time and spend limits apply
throughout its subtree. A child may use a different configured connection and model
from its parent. The runtime constrains model-facing spawn to depth four and
eight descendants per lineage; higher-order scheduling policy remains outside
this crate.

Recovery is deliberately conservative. Server startup claims one pending wake
per idle destination through the ordinary related-message admission path. If
the process restarts after a related message was claimed, runtime terminalizes
the interrupted turn and settles the exact claimed obligation with one typed
error instead of retrying possible tool side effects. The runtime settles a
claimed assignment on an explicit result or error, a direct answer to a
question, or completion of a turn with an open assignment. The reply's paired session events and the
recipient-local `session.related_message.settled` event commit atomically.
Runtime reopening repairs a missing settlement after either a completed or
failed terminal turn, and repeated recovery is idempotent. This applies to any
valid same-lineage sender/recipient topology, not only direct parent-child
messages. Nonterminal progress remains advisory and does not settle the
obligation.

## Runtime Non-Goals

`bt-runtime` should stay focused on composition.

These concerns should be owned elsewhere when they land:

- higher-order workflow scheduling, role policy, or recursive delegation policy
- worktree lifecycle management
- export formatting
- provider-specific protocol behavior

If provider-specific `match` arms start accumulating in `bt-runtime`, the abstraction is leaking.

## Failure And Error Model

A provider wait keeps the turn and its logical completion open. The host checks the turn owner, cancellation and ancestor budgets before dispatch. The journal supplies the current deadline on reconnect. Clients render the countdown locally. If a child exhausts recovery, its terminal error settles the assignment once. A rate limit defers automatic replies on the same model route. Credit holds and billing stops defer them across models on the same connection. The recipient sees a notification and can explicitly continue. Other connections keep normal wake delivery. On a branch paused for billing or settlement, later wake messages stay pending until an explicit turn or a connection change. This rule also applies during interrupted settlement recovery. User messages keep their existing queue order.

Canonical errors should be durable session events, but they do not all mean the same thing.
The architecture should continue to distinguish at least:

- provider errors
- tool errors
- protocol/reconnect errors
- storage/runtime errors

That distinction will matter for retry behavior, TUI rendering, and later workflow inspection.

Canonical `session.error` events are part of session history and export/telemetry. They should be
available through runtime and model-facing inspection surfaces such as `inspect({ query: "errors"
})`. TUI-local diagnostics may still exist for purely local failures, but those should not be
confused with canonical session errors.

## Design Commitments

- the runtime/store remain the source of truth for session state
- the agent loop must stay reusable and pure
- branches and replay must work without scanning serialized enum blobs
- autonomous behavior must remain interruptible

## Human Checkpoints

1. create a session and submit a prompt
2. reconnect to the same session and replay events
3. branch from an earlier point and continue on both branches
4. trigger a tool call and verify pause/resume behavior
5. inspect raw chunks plus finalized messages for the same turn

## Current Priorities

The next important improvements for this layer are:

- typed failure taxonomy that distinguishes provider, tool, protocol, auth, and storage/runtime failures
- workflow-oriented inspection and canonical delegation events that stay outside the per-session runtime crate
- making the runtime-facing turn outcome contract more explicit and more directly testable
- replay- and dataset-ready query ergonomics over turns, branches, and related sessions
- continued compaction correctness and branch-aware context integrity under long-running sessions
