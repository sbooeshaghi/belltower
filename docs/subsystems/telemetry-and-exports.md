# Telemetry and Exports

The [session trace specification](../session-trace.md) defines the shared record and follows one tool call from the live journal into an offline viewer.

This document covers:

- the Belltower-owned event model in `bt-core` with OI-compatible projection
- the canonical session store in `bt-session`
- runtime emission behavior in `bt-runtime`
- export surfaces in `bt-otel`

This is the main differentiator of Belltower.

Read it with:

- [`../architecture/event-taxonomy-and-write-path.md`](../architecture/event-taxonomy-and-write-path.md)

## Purpose

Belltower is being built so the harness itself owns the telemetry.

That means:

- the session is the canonical telemetry record
- raw provider behavior is durable
- OpenInference alignment exists at the event model level
- OpenTelemetry export is derived from stored session data
- the typed event log is primary; `tracing`/OTel is a mirror, not the source of truth

This is not "observability added later."
It is part of the product boundary.

## Canonical Telemetry Record

The canonical record lives in Belltower's session/event store.

That record must be rich enough to reconstruct:

- assistant and tool behavior
- token and cost accounting
- branch history
- approval decisions
- model-visible context manifests for each provider call
- tool-operation metadata and artifact references
- provider raw stream behavior
- parent-child session lineage and typed related-session mailbox delivery,
  claim, and resolution state

The intended runtime wiring is:

1. construct a typed `EventEnvelope`
2. commit it to SQLite
3. fan out the committed event to post-commit projections:
   - SSE/UI consumers
   - the `tracing` mirror
   - export/index refresh work
4. export OTLP/OpenInference views from the canonical session data and mirrored runtime traces

This gives one canonical event with multiple projections, instead of making `tracing` the primary persistence layer.

The runtime tracing bridge should be post-commit and loss-tolerant:

- the mirror happens only after SQLite commit succeeds and `seq_id` is assigned
- the mirror does not mutate or enrich the canonical event in place
- large fields are truncated in the tracing projection; the full payload remains in SQLite

The live UI stream must follow the same durability boundary:

- SSE broadcast is driven by the committed envelope, not by the tracing mirror
- a dropped tracing event is an observability problem
- a dropped canonical SSE event is a product-correctness problem

The two post-commit projections should be independent even when they are triggered from the same write path.

The runtime should also maintain derived execution structure around live work.

The important external projection rule is:

- a Belltower session is the long-lived correlation container
- a turn is the exported OpenInference trace boundary
- `llm_call` and `tool_execution` are spans inside that turn trace

These traces and spans are derived views over the canonical session log. They help OTEL consumers render timing, nesting, span kinds, and high-signal inputs and outputs, but they do not replace the canonical `EventEnvelope` stream.

The important modeling rule is:

- `turn` is the human/harness work unit
- `llm_call` is one actual provider request/response round-trip inside that turn
- `tool_execution` spans are siblings of `llm_call` spans under the same `turn`
- provider chunks remain events on the active `llm_call`, not their own spans
- `turn.context_manifest.recorded` is the durable pre-call record of which
  branch, messages, tools, settings revision, attachments, and prompt surface
  were visible to that `llm_call`
- successful compaction is not just a transcript rewrite: `context.compacted`
  carries the stable compaction id, trigger, phase, status, provider/model,
  boundary sequence, summary-message reference, first-kept message/source
  reference when available, latency, and before/after accounting
- context manifests attach the same compaction id as a model-visible/exportable
  `compaction` attachment, giving telemetry and exports a direct join between
  the event that changed context and the provider call that consumed it
- `tool.operation.recorded` is the durable policy/operation envelope for tool-like work; arguments and results remain in `tool.call.requested` and `tool.execution.finished`
- session inspection and task usage count each committed `tool.call.requested`,
  including repeated call IDs and requests that never complete
- session inspection counts committed `tool.approval.resolved` decisions,
  including automatic decisions without a prompt, and shows current pending
  approvals separately. A workspace copy retains historical prompts in the trace
  and clears them from the current controller's pending count.

The only pre- or non-commit work allowed in `tracing` is this instrumentation layer.
If a user message, assistant result, approval, tool call, or canonical error shows up in `tracing` without a prior canonical commit, that should be treated as an architectural bug.

## OpenInference Alignment

The event model should support OI-compatible attributes for:

- sessions, turn-derived traces, and spans
- turns
- agent spans
- LLM spans
- tool spans
- chain-level spans
- provider/model metadata
- token usage
- cost metadata
- structured inputs and outputs
- OpenInference span kinds and flattened message/tool attributes that consumers such as Phoenix use for rich rendering

This belongs in core types and stored events, not in a separate export-only adapter.

The alignment is structural, not nominal.
Belltower should keep stable internal field names such as:

- `provider`
- `model`
- `input_tokens`
- `output_tokens`
- `tool_name`

and let `bt-otel` map those to the current OI semantic conventions.
The core event model may carry attribute-hint keys where useful, but the canonical schema should not be forced to rename itself every time the OI spec evolves.

Turn lifecycle should be explicit and queryable:

- `turn.started`
- `turn.finished`

Every event that is part of a runtime turn should carry a turn identifier so the stored session log can be projected back into reproducible turn boundaries.

The intended relationship between spans and canonical events is:

- the server owns `session` and `turn` spans
- the agent loop owns `llm_call` and in-loop `tool_execution` spans
- approval-resume tool execution uses the same `tool_execution` span shape from the server path
- committed canonical events are mirrored into whatever span context is currently active

That means tool-using turns may contain multiple `llm_call` spans:

- initial model round-trip
- zero or more tool executions
- follow-up model round-trips after tool results or resumed input

The current `bt-otel` export now maps the canonical store into richer OpenInference-style spans:

- each session export may contain many OTLP traces, one per turn in the session,
  plus a deterministic session-scoped trace for mailbox events and tool
  operations outside a model turn
- each turn-scoped exported trace uses the turn as the root `AGENT` span
- every exported span carries `session.id = <belltower session_id>` for cross-trace correlation
- `llm_call` exports as an `LLM` span with:
  - `input.value` / `output.value`
  - flattened `llm.input_messages.*`
  - flattened `llm.output_messages.*`
  - token and cost attributes
  - canonical context-manifest metadata for visible branch/message refs, tools,
    settings revision, attachment refs, boundary sequence, and compaction status
- `tool_execution` exports as a `TOOL` span with:
  - tool identity
  - JSON input/output payloads
  - approval and error metadata
  - operation metadata and artifact refs when present in canonical events
- session-scoped tool spans correlate operation, request and terminal events by
  branch and call ID, with the recorded initiator and canonical event IDs available
  on the span events
- OTLP span events include payload previews and mirrored event attributes so the event stream is useful inside Phoenix instead of only showing bare event names
- related-session mailbox events mirror message direction, peer session,
  source/destination branch, delivery mode, kind, status, terminal settlement,
  and message/turn correlation; the canonical
  paired session events remain the source of truth. Turnless destination
  `session.related_message.recorded` and `session.related_message.resolved`
  events export as session-trace `CHAIN` spans keyed by their canonical event
  span ids, retain mailbox attributes, and do not carry `turn.id`. A resolution
  with `resulting_turn_id` links to that turn's trace/root span rather than
  claiming the mailbox event belongs to the resulting turn. The turn-bound
  `session.related_message.settled` event records the exact obligation, terminal
  reply, outcome kind, and settling turn.

Each `llm_call` represents one admitted request. The exporter matches its
context manifest by branch, turn and call ordinal. It reads the input messages
from the recorded request, including mailbox deliveries and compacted excerpts
in the order the agent used them. When the snapshot is unavailable, the span
omits its input bundle. Conversation history alone cannot establish what the
provider received.

The runtime closes the provider stream before it appends the assistant's
answer and proposed tool calls. Those messages belong to the corresponding
primary call in that turn. They do not extend its measured duration. User
follow-ups, tool results and maintenance calls stay separate. Each new tool
request begins a distinct span even when the provider reuses a call ID.

Portable session bundles preserve each session's own mailbox event copy. When
related parent and child bundles are imported into the same store, projections
reconstruct sent/received state from those canonical events; exporters do not
flatten child history into the parent bundle or invent a workflow transcript.

## Cost Accounting

The write path records the provider's total USD charge on the existing
`completion.finished` event in `attributes["llm.cost.total"]`. For OpenRouter
the source is the account's `usage.cost` in the response. A streaming provider
may repeat its cumulative total. Only its last valid value prices the call.
A charge can arrive without usable token counts. If the provider omits its charge,
the runtime uses the catalog available when the event is committed. It estimates
a cost only when the reported token classes can all be priced.

The session store reconciles charges by session, turn and model call. The usage display, budget checks and turn inspection read that evidence. A frozen OpenTelemetry export uses the price known at its snapshot, including a late provider receipt, a configured rate and an explicit zero. A separate paid attempt can coexist with an estimate for a later attempt. A receipt keeps its own timestamp. The recorded turn finish sets the duration of the work. Live event mirroring preserves what was known when each event was written.

Cost reprojection can recalculate estimates with caller-supplied pricing.
It preserves observed charges and the append-only journal. Older exports may
contain bills only in their raw responses. Opening them preserves their recorded
events and never substitutes today's prices for a missing historical bill.

## Session History Search

Session history search is an inspection/read surface over the canonical session
event log. It is useful for operator review and for agent self-inspection during
long sessions, but it does not introduce a second telemetry model.

The important constraints are:

- results come from stored session events, not from TUI-local scrollback or
  runtime-only state
- matches include canonical references such as sequence id, event id, turn id,
  branch id, and tool call id where available
- current-branch search follows branch lineage; all-branch search is explicit
- search does not mutate context, inject hidden memory, or alter replay
  semantics

## Raw Stream Durability

One of the most important design commitments is persisting both:

- structured event projections
- raw provider chunks

This allows:

- replay
- parser improvements without rerunning sessions
- debugging provider edge cases
- high-fidelity export and analysis

Raw chunk durability also needs query ergonomics.
The primary access patterns should include:

- all raw chunks for one turn on one branch
- all raw chunks for the Nth LLM call in a session
- comparing the finalized structured projection against raw provider chunks for the same turn

Current implemented state:

- raw chunks persist `session_id`, `branch_id`, `turn_id`, and `llm_call_ordinal`
- turn-scoped raw paging exists through the server/client/TUI path
- raw chunks now persist the canonical `event_id` of their paired `raw_chunk.persisted` event
- context manifests persist the same `turn_id` and `llm_call_ordinal`, plus the
  context boundary sequence and message source refs, so consumers can compare
  model-visible context, raw chunks, and finalized completion events without
  reconstructing the provider call from mutable current state
- compaction manifests include model-visible compaction attachments that point
  back to the durable compaction id and synthetic summary message, so long
  sessions can be inspected without guessing where summarized context entered
  the model call
- `SessionExecutionInspection` exposes those context manifests directly, and the
  TUI `/execution` view renders a compact context summary from that canonical
  inspection shape
- `/raw` renders raw chunks for a selected turn and can scope to one LLM call
- `/raw diff` now filters to the exact correlatable structured events for the selected raw chunk set rather than all events in the turn

That depends on durable identifiers and indexes that connect raw chunks back to:

- `session_id`
- `branch_id`
- `turn_id`
- provider/model or LLM-call ordinal
- chunk order

Without that, raw chunk durability becomes archival rather than operational.

## Concurrency And Failure Semantics

SQLite WAL mode gives Belltower one canonical writer per database and many readers.
When multiple sessions are active concurrently:

- writes still serialize through the same canonical writer path
- `seq_id` ordering remains global
- events from different sessions may interleave in the WAL and global sequence space

That is acceptable as long as session, branch, trace, and turn identifiers remain explicit.

If the canonical store is unavailable because of disk, lock, or migration failure, Belltower should fail closed for canonical session progression.
It should not silently fall back to a hidden non-durable mode for ordinary interactive work.

## Export Surface

Standalone completeness should include:

- JSONL export
- HTML export
- ShareGPT-style export
- OTLP/OpenInference export via `bt-otel`

Current implemented state:

- `GET /sessions/{session_id}/export/{format}` accepts `legacy-bundle`, `jsonl`, `html`, `sharegpt` and `otlp`. A missing session returns HTTP 404. For an existing session, an unknown format returns HTTP 400 with code `unsupported_export_format` and `retryable: false`.
- legacy JSON bundle export now exists as `/export legacy-bundle <path>`, carrying the session record, branch records, canonical events, default-branch message projection, and raw chunks in one typed JSON artifact
- JSONL, HTML, and ShareGPT exports exist through `/export <format> <path>`; running `/export` or `/export <format>` pre-fills the command through the format and leaves the cursor at the path position so the operator explicitly chooses the destination
- OTLP export now exists in two forms through `bt-otel`:
  - `/export otlp <path>` writes a canonical-store-derived OTLP/OpenInference JSON projection for human inspection
  - `/export otlp push [collector-endpoint] [project-name]` uploads real OTLP protobuf to a collector-compatible endpoint such as Phoenix
- OTLP export emits one trace per turn in the session:
  - `turn`
  - `llm_call`
  - `tool_execution`
- turn OTLP spans now carry canonical turn provenance including `settings_revision_id`, start source, and resumed call linkage when the turn was bootstrapped from approval or input resume
- related-session mailbox events carry explicit `belltower.related_message.*`
  attributes for message id, direction, peer session, delivery mode, message
  kind, resolution status, and resulting turn id instead of requiring consumers
  to parse a display summary
- canonical instruction provenance is stored as `turn.instructions.recorded`; exports consume that event as part of the session record instead of reconstructing prompts from current files
- approval-resume and input-resume tool spans are reconstructed from canonical events and reuse the original tool-call input when the execution lands in a later resumed turn
- every exported span carries the Belltower `session.id` correlation attribute
- the collector upload path uses the same canonical stored events; it does not build a separate telemetry model
- if `PHOENIX_COLLECTOR_ENDPOINT` is set, the push path can omit the endpoint argument
- the push path uses `PHOENIX_API_KEY` and `PHOENIX_CLIENT_HEADERS` only for
  the configured collector origin, including its scheme and port
- an explicit different collector uses credentials from the request. The push
  path does not follow collector redirects
- collector response details are bounded to 64 KiB and the request has a
  30-second deadline
- the TUI push command should prefer environment-backed auth rather than raw inline secrets, so API keys do not end up in the canonical session log
- when the collector returns OTLP `partial_success`, Belltower surfaces:
  - rejected span counts when the collector reports them
  - collector warnings even when the request is fully accepted
- if the collector returns a non-empty but unreadable `200 OK` success body, Belltower keeps the upload as successful but surfaces a warning so live validation remains diagnosable

Portable-session direction:

- treat the current `/export legacy-bundle` JSON response as a stale
  transitional export/inspection surface; the portable sharing format is the
  `session.bt` shape documented in
  [`../architecture/session-bundles-and-trace-sync.md`](../architecture/session-bundles-and-trace-sync.md),
  not the old JSON shape
- keep the core bundle tight: manifest, canonical events, raw chunks, payloads,
  artifacts, and checksums
- keep transcript, TUI history, OTLP/OpenInference, ShareGPT, HTML, and search
  indexes as derived projections rather than canonical bundle content
- preserve `event_id`, treat SQLite `seq_id` and raw chunk row ids as local
  debug/display metadata, and validate portable `event_hash` values over
  documented canonical event bytes using `sha256:<lowercase-hex>` hashes
- keep live and portable event contracts distinct. The live/store
  `EventEnvelope` schema is published as `schema/belltower-event-v3.schema.json`. Each
  `events.jsonl` row is a strict `SessionBundleEventRecord` described by
  `schema/belltower-portable-event-v3.schema.json`
- canonicalize through typed portable payloads: omit only explicitly typed
  store-local sequence refs, rewrite only `CompletionChunk.raw_chunk_index` and
  `RawChunkPersisted.chunk_index`, and never traverse arbitrary tool arguments,
  results, or attributes looking for locality-like key names
- keep `SessionExportResponse { content: String }` for textual/projection
  exports; `session.bt` export/import/validate/diff need distinct
  file/archive-aware protocol and CLI surfaces
- the first cutover slice exposes this locally as
  `belltower session export <session-id> --out <dir>` and
  `belltower session validate <bundle>`, followed by
  `belltower session import <bundle>` for local rehydration and
  `belltower session diff <a> <b>` for structural comparison. Local
  continuation uses `belltower session continue <bundle> [--event-hash
  sha256:...]` to create a branch from the default head or selected portable
  node. Private filesystem sync uses `belltower session push <bundle> --remote
  <dir>` and `belltower session pull --remote <dir> --session <id> --out <dir>`
  to exercise content-addressed bundles and compare-and-swap branch-head
  movement before HTTP archive transport lands.
- validation is closed: unknown bundle files, unreferenced checksum entries,
  missing checksum paths, malformed branch/event ranges, dangling raw refs, and
  mismatched branch-head tuples reject before import or sync. Live raw chunk
  row-id fields and malformed portable locality refs reject during typed
  `events.jsonl` parsing rather than being treated as live envelopes.
- import is atomic: a validation-passing bundle that fails during event
  denormalization or append leaves no partial session, branches, events, or raw
  chunks in the destination store
- continuation from an already-imported bundle recomputes the selected parent
  event hash from local canonical evidence; a matching `event_id` with different
  content is rejected rather than silently treated as the same node
- the manifest owns the full `SessionRecord`, not only the session id, so import
  can recreate the session boundary without inferring project root,
  connection/model defaults, settings revision, tool mode, or parent refs
- `bundle_hash` hashes the checksum tree over non-manifest bundle contents;
  the manifest records that hash and is validated for consistency without
  needing a circular checksum entry for itself
- include deterministic `ContentRef` mappings for raw chunks in the first
  bundle schema/export slice, not as a later migration
- report `raw_chunk_reference_count` separately from
  `raw_chunk_content_count` in validation, import, and each diff side. Repeated
  event refs retain their `(event_id, content_hash)` mappings while identical
  content hashes count once in the unique-content total. The former ambiguous
  `raw_chunk_count` alias is removed.
- add `belltower session validate <bundle>` before remote push/pull so external
  readers can verify a bundle offline
- add `belltower session diff <a> <b>` as the structural review surface for
  same-lineage updates, forks, replication attempts, and redaction previews.
  The local diff compares portable event hashes and branch/content inventories,
  not SQLite sequence ids or raw chunk row ids.
- add `belltower session continue <bundle> [--event-hash sha256:...]` as the
  local continuation surface. The resulting branch stores the selected external
  `SessionNodeRef` in the canonical `branch.created` event attributes and uses
  existing branch lineage bounds for context reconstruction.
- local rewind uses the same lineage model. A branch can be created from a
  selected in-session event boundary, and portable bundles preserve
  `parent_branch_id`, `parent_event_id`, branch heads, and branch-scoped event
  ranges so continuation/replay does not depend on local SQLite ids.
- add private `belltower session push` and `belltower session pull` surfaces for
  filesystem-backed remote sync. Push validates the bundle and advances the
  remote branch head only when the expected head matches; pull copies and
  validates a remote bundle but does not import or continue it implicitly.
- artifact modes are explicit bundle export modes: `trace-only`,
  `trace-plus-artifacts`, and `trace-plus-patches`. Explicit artifact paths must
  resolve inside the session project root; patch mode can add a Git diff patch
  artifact from the project root. These artifacts are canonical bundle content,
  while rendered papers, HTML views, and OTLP traces remain derived projections
  unless exported as explicit artifacts.
- use `SessionNodeRef`, `ContentRef`, `EventRange`, and `BundleArtifactRef` as
  the shared primitives for continuation, artifact materialization, subagent
  handoff, and future remote sync

Important rule:

- exporters read from the canonical session store
- exporters do not become alternate sources of truth
- runtime `tracing` instrumentation mirrors committed events, not bypasses them
- export, validate, import, diff, push, pull, share, and publish record compact
  operation summaries when they affect operator-visible truth; they do not write
  exported content previews back into the evidence boundary being exported

## Human Checkpoints

1. create a session with streamed output and at least one tool call
2. inspect structured events
3. inspect raw chunks
4. export the session as JSONL and HTML
5. export, validate, import, continue, and diff a `session.bt` bundle
6. preview OTLP/OpenInference spans with `/export otlp`
7. push OTLP/OpenInference spans with `/export otlp push [collector-endpoint] [project-name]`
8. inspect the uploaded trace in a consumer such as Phoenix

## Current Priorities

- stronger OI/OTel validation against a real external consumer such as Phoenix
- export and inspection views that make raw chunks, structured events, derived spans, and workflow lineage inspectable together
- explicit error taxonomy, so `/usage`, export, and failure rendering stay trustworthy as the harness grows
- replay- and dataset-ready export selectors over canonical stored history rather than one-session-only projections

## Evidence fidelity (2026-10-20)

Every native HTTP call records the full logical request in its context manifest, including
messages, system prompt, tool schemas, sampling hints, and structured-output settings. The
portable manifest retains that snapshot. This intentionally adds request bodies alongside
source references so mutable tools and provider translation cannot make historical calls ambiguous.

The raw store now accepts versioned `http_request`, `http_response`, and
`http_response_bytes` JSON records. Response-byte records carry a zero-based byte offset and
an exact byte array, preserving invalid UTF-8, whitespace, SSE comments and terminal markers.
Concatenate them in offset order within one turn/call ordinal to reconstruct the received body.
Network chunk boundaries are incidental, not model-token boundaries. Normalized deltas follow
the raw records that supplied their bytes, correlated by call ordinal and committed event order;
they do not each contain another copy of the parsed JSON. Legacy parsed-JSON raw rows remain readable.
Request bodies and raw evidence can contain user content; this does not add a redaction policy.

`CompletionDelta::Finished` retains normalized and provider terminal reasons. Token exhaustion
is `MaxTokens`; unfinished tools are not executed. Provider/parse/transport errors and cancellation
close the completion, while startup recovery closes any outstanding completion along with the
failed turn without replaying the call. Compaction uses the same streaming write boundary,
including its manifest, partial chunks, terminal result, and fallback error. Already committed
partial evidence remains even when no assistant transcript message can be finalized.

`TokenUsage.reported` is true only for reported totals, false for unavailable/incomplete counts,
and absent for legacy records whose provenance is unknown. Numeric zero alone does not imply
measured zero. OTLP/mirrored token metrics and derived costs omit unavailable totals.
Legacy compaction IDs derive from their event ID on envelope decoding rather than random UUIDs.

Run `cargo test --workspace --locked` and, after building fresh native binaries,
`python3 scripts/evidence_acceptance.py --out /absolute/new/output-directory`.
The latter preserves fixture databases and validates byte equality, process restart, no automatic
call replay, and bundle export/import/re-export hashes. SQLite still uses synchronous=NORMAL:
these tests establish process-crash recovery, not a new guarantee against sudden power loss.

Native evaluations freeze portable bundles with task/rubric and selected outcome
attachments. Imported attachment bytes and metadata now commit in the same SQLite
transaction as the trace, and default re-export retains them. Execution options
are typed `belltower.execution` metadata on SessionStarted, preserved through
restart and import/export. An optional `reasoning_effort` in that metadata
records the pin. Each context manifest records its thinking configuration,
and the captured HTTP request shows the settings actually sent.
Assessments reference immutable snapshot hashes; see
[Native evaluations](native-evaluations.md).

## External session capture

The standalone [recorder](standalone-recorder.md) records exact Codex/Claude
source-file bytes through bt-session. Versioned recorder provenance lives in
namespaced event attributes; the base event/bundle taxonomy is unchanged.
Observed sessions carry no fabricated live turn/tool ownership. Recorder stores
opt into FULL synchronization; the harness default remains NORMAL. Its share
wrapper additionally hashes the full manifest and HTML without changing bundle v1.

## Collaborative assay evidence

For a wake message, the receipt event identifies its source and the claim event
determines its place in model context. The active trigger is last during turn
preflight. Subsequent tool calls retain their normal order. The recorded context
manifest and raw request give the actual message order for each completion.

`CompletionChunk.Finished.provider_reason` is the provider's termination signal.
`CompletionFinished.finish_reason` records the harness outcome. A rejected
completion can have both a provider tool proposal and a failed model span.
Older traces can contain `missing_readable_reasoning`. Current completions accept optional reasoning, including provider summaries marked with `summary: true`. A tool request and
execution result provide separate evidence of dispatch and execution.
`provider_timeout` is retryable and identifies whether the wait was for response
headers or the next body bytes. Previously captured bytes remain available.
Unresolved queued messages survive a failed turn. The workspace offers explicit
dispatch of the queue head, keyed by the original enqueue event ID.

New operator and agent-tool spawns record `belltower.spawn.actor` on their
request and completion events. The controller attributes operator spawns to
the verified subject. Participant display names are separate metadata.
For a matching configured Ollama endpoint, turn instruction provenance carries
`belltower.model.observed` when the tag digest can be read. The backend version
and quantization are recorded when reported. This is a preflight observation.
The wire request records the inference options actually sent.

A turn with an empty tool registry uses the conversation prompt and omits shell
and workspace-discovery guidance. Its recorded instruction provenance includes
the effective prompt. Both recording modes preserve the assistant text as sent.
