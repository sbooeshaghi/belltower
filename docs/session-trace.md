# The Belltower session trace

A session trace is the durable history of a conversation and the work it produced. When someone asks an agent to analyze a CSV, the trace can connect their message to the model request, the tool that read the file, its output, and the agent's reply. A task can span several sessions when an agent delegates. Exporting the task freezes those histories together so someone else can inspect the evidence offline.

**[Read a worked example](#one-tool-call-from-chat-to-evidence)** · **[Open the schemas](#machine-readable-schemas)** · **[Get the example trace](../examples/recording/plate-reader.bttrace)**

## What belongs to what

| Unit | What it identifies |
| --- | --- |
| **Workspace** | The files and execution environment that chats can share. A trace can contain file paths, commands, and recorded output. The workspace itself has a separate lifetime. |
| **Task** | One root session and its captured descendants. A `.bttrace` freezes that graph at export time. |
| **Session** | One conversation, identified by `session_id`. It can contain human-only messages, many agent turns, and branches. A subagent gets its own session. |
| **Branch** | One path through a session's history. A fork records its parent branch and event. The branch head identifies the latest event on that path. |
| **Turn** | An execution of the agent loop on a branch. A turn can make several model calls and tool calls. A queued message, a reply from a child, or resuming after approval or user input can start a turn. |
| **Event** | One recorded fact, identified by `event_id`. A tool request and its result are two events. A span groups related work for instrumentation. |

Follow a branch's ancestry to reconstruct its conversation. Follow parent and child session IDs to reconstruct a delegated task. Sending two agents the same prompt creates two histories with distinct identities.

## Three ways to read the same history

| If you are building… | Read | What you get |
| --- | --- | --- |
| A live client | The event API or server-sent event stream | Committed native events and a local cursor for reconnecting. |
| An importer, audit tool, or replay engine | The session bundle in `evidence/<session_id>/` | Ordered portable events, branch history, and references to the captured bytes. |
| A chat viewer | Verified `task.json` from `bt-record ingest` | Sessions, speakers when recorded, messages, tool activity, capture health, and locations in the source evidence. |

The runtime appends events to SQLite. The browser and terminal replay the committed history. The exporter reads all native sessions in a task from one SQLite snapshot. Session sync moves portable bundles between stores. The recorder also accepts original Codex and Claude Code logs. Evaluations freeze session bundles and bind judgments to their snapshot hashes. OpenTelemetry derives spans from recorded activity. [Journal, sync, and export implementation](../crates/bt-session/src/) · [Native evaluations](subsystems/native-evaluations.md) · [Telemetry](subsystems/telemetry-and-exports.md)

## The native event

| Field | Contract |
| --- | --- |
| `event_id`, `session_id`, `branch_id` | UUIDs for the fact and its owners. They survive export and import. |
| `turn_id` | Optional UUID. A human can post a message without starting a model turn. |
| `span_id`, `parent_span_id`, `span_kind` | Span UUID, optional parent span UUID, and one of `Session`, `Agent`, `Llm`, `Tool`, or `Chain`. |
| `occurred_at` | Nine integers giving year, **day of year**, hour, minute, second, nanosecond, UTC offset hours, offset minutes, and offset seconds, in that order. |
| `payload` | An object with exactly one variant key, such as `ToolCallRequested`. Its body contains the fields for that kind of event. |
| `attributes` | A map from string keys to JSON values. Namespaced keys carry additional observations such as workspace execution details. |
| `seq_id` | Store-assigned integer on committed live events. It orders appends across the whole journal, so a single session can have gaps. The portable event omits it. |

`GET /sessions/{id}/events` returns `session_id`, up to 500 `events`, and the session's `last_seq_id`. Page forward with the `Last-Event-ID` header set to the last event **you consumed**. The session head can be ahead of that page. The same header resumes `GET /sessions/{id}/events/stream`. An SSE message uses the sequence as its ID, the dotted kind as its event name, and an object with `id`, `event`, `protocol_version`, and the envelope in `data`. Retain the durable event ID for cross-store references. [Event schema](../schema/belltower-event-v1.schema.json) · [HTTP contract](api/openapi.yaml)

### What the events mean

- **Speakers and messages.** `MessageAppended.message` has a `message_id`, optional `participant`, `role`, ordered `parts`, and `created_at`. Roles are `System`, `User`, `Assistant`, and `Tool`. Parts can contain text, disclosed reasoning, a tool call, a tool result, a refusal, or structured JSON. Redacted reasoning and opaque provider replay data have distinct representations. The trace can only show what was captured.
- **People and mentions.** An optional `SessionParticipantsRecorded` payload maps speaker IDs to display names for that session. For example, `{"SessionParticipantsRecorded":{"participants":{"p1":"Ada","p2":"Lin"}}}` lets an offline viewer render a message from `p1` containing `@p2` as Ada addressing Lin. The original speaker and message text survive. The latest directory supplies the exported labels, an empty map clears them, and a missing label falls back to the recorded ID. Authentication and access control belong to the host.
- **Models and context.** Read the provider and model on the turn and completion events to answer “which model answered this question?” Within a turn, `llm_call_ordinal` distinguishes calls. `turn.instructions.recorded` and `turn.context_manifest.recorded` describe the instructions and context assembled for the model. `context.compacted` records changes to the working context. Earlier journal evidence stays available. `completion.finished` carries the observed finish reason, latency, usage, and optional cost. `usage.reported` distinguishes reported totals (`true`), unavailable or incomplete counts (`false`), and unknown provenance in older records (absent).
- **Tools and approvals.** Join request, operation, approval, and result using the tool's `call_id` in the context of its session and branch. Retain the turn and event IDs when tracing retries or resumes. A proposal can appear in a completion delta before execution. `tool.execution.finished` holds the actual `result.output` and `result.is_error`. Approval records carry the requested operation and decision when present.
- **Children and reports.** `session.spawned` names the child session and branch. The child's session record links back to the parent session, branch, and originating turn when available. For messages between sessions, the sent and received events share a `message_id` and each records the other's `counterpart_event_id`. The message contains the source, destination, kind (such as `progress` or `result`), text, and optional `in_reply_to`. A viewer can show one delivery and link both records while preserving every tool attempt. [Subagent session graph](architecture/subagents-and-session-graphs.md)

<details>
<summary>Native event kinds by purpose</summary>

| Purpose | Dotted event kinds |
| --- | --- |
| Session | `session.started`, `session.settings.updated`, `session.participants.recorded`, `session.ended` |
| Branch | `branch.created`, `branch.activated`, `branch.summarized` |
| Conversation and turn | `message.appended`, `turn.started`, `turn.instructions.recorded`, `turn.context_manifest.recorded`, `turn.finished` |
| Model and raw evidence | `completion.requested`, `completion.chunk`, `completion.finished`, `raw_chunk.persisted` |
| Tool and approval | `tool.call.requested`, `tool.operation.recorded`, `tool.approval.requested`, `tool.approval.resolved`, `tool.execution.finished` |
| Delegation | `session.spawn.requested`, `session.spawned`, `session.handoff.recorded`, `session.result.imported`, `session.result.rejected` |
| Between sessions | `session.related_message.recorded`, `session.related_message.resolved`, `session.related_message.settled` |
| Queue and control | `session.queued_message.enqueued`, `session.queued_message.resolved`, `session.steered`, `session.steers.resolved`, `session.cancelled`, `session.cancel.cleared` |
| Other recorded work | `plan.updated`, `budget.configured`, `budget.checkpoint`, `context.compacted`, `operator.command.recorded`, `session.error` |

The JSON Schema lists the required and optional fields of every payload. The Rust type defines the mapping from each variant to its dotted kind. [Payload schemas](../schema/belltower-event-v1.schema.json) · [Event kinds](../crates/bt-core/src/events.rs)

</details>

## Inside a portable task

```text
task.bttrace                              ZIP
  manifest.json                           File inventory and snapshot hash
  task.json                               Viewer document and task graph
  evidence/<session_id>/                  One portable bundle per member
    manifest.json                         Session, lineage, branches, contents
    events.jsonl                          One portable event record per line
    raw_chunk_refs.jsonl                  Recorded occurrences → content references
    raw_chunks/<sha256-hex>.bin            Captured bytes, addressed by hash
    checksums.json                        Session file checksums
```

**Portable events.** Each line of `events.jsonl` wraps the portable `event` with a zero-based `bundle_event_ordinal`, a dotted `event_kind`, and an `event_hash`. The hash covers the compact, recursively key-sorted JSON of the nested event. Export replaces typed local chunk IDs with `raw_chunk_content_ref` hashes and removes store-local context sequence references. Arbitrary tool arguments, outputs, and attributes retain their own keys and values. [Portable event schema](../schema/belltower-portable-event-v1.schema.json)

**Session manifest.** The inner manifest records the session's settings, status, parent IDs, branches, branch heads, and event ranges. It also identifies the producer, content references, artifact mode, and redaction policy. A branch head references an event by session, branch, ordinal, UUID, and event hash. The manifest's `bundle_hash` is the SHA-256 of the bytes of `checksums.json`. [Bundle manifest schema](../schema/belltower-bundle-manifest-v1.schema.json)

**Raw model evidence.** A row in `raw_chunk_refs.jsonl` links a `chunk_ordinal` to a content hash, path, and byte length, with the available event, branch, turn, provider, stream, and call context. Several events can reference the same occurrence. Identical blobs are stored once. The assay below has 24 recorded chunks in 17 distinct blobs.

For native HTTP recordings, `http_request`, `http_response`, and `http_response_bytes` records preserve the request body, response metadata, and received body bytes, respectively. Within a single call, take each response-byte occurrence once and concatenate its `bytes` in `offset` order. This preserves even invalid UTF-8 and SSE framing. A network chunk can contain several model deltas or part of one. Older recordings can contain only parsed provider records. [Raw evidence and recovery](subsystems/telemetry-and-exports.md#evidence-fidelity-2026-10-20)

**What travels.** A task package uses `content_scope: "session_logs_only"`. It includes what the session recorded, even if a tool printed an entire file or a secret. The exporter does not open mentioned paths, visit URLs, or bundle the workspace. A general-purpose session bundle can separately include explicit patches or artifacts. An evaluation can use that facility to freeze selected outputs with a trial.

Create a native package with **Export task trace** in the chat or `GET /sessions/{id}/task.bttrace`. To package an existing Codex or Claude Code session, run `bt-record attach path/to/root.jsonl --children`, then `bt-record pack ROOT_ID --out task.bttrace` using the root session ID from the receipt.

## One tool call from chat to evidence

Ada asks for a plot of the blank-corrected control and treatment means in `plate.csv`. The example uses the repository's scripted provider to make the exchange repeatable. Belltower actually reads the CSV, writes and edits the script, and runs Python. The shell output reports a blank mean of **2**, corrected means of **6** and **11**, and a difference of **5**. All seven tool results, including the generated figure as read by the agent, are in the trace. [Example trace](../examples/recording/plate-reader.bttrace) · [Input CSV](../examples/workspace-assay/plate.csv) · [Assay and capture checks](../scripts/workspace_assay_acceptance.py)

Here is the viewer entry for the CSV read, formatted for readability. `start` and `end` identify the exact source bytes behind the entry.

```json
{
  "origin": "source_record",
  "entry": {
    "id": "5253ee86-300d-477a-b6da-2e18920f70d7",
    "kind": "tool_call",
    "title": "read",
    "text": "{\"path\":\"plate.csv\"}",
    "line": 42,
    "start": 52057,
    "end": 52727,
    "timestamp": "2026-11-30T16:32:02.679778Z",
    "call_id": "step-1",
    "status": null,
    "source_id": "5253ee86-300d-477a-b6da-2e18920f70d7",
    "parent_id": "aa14fd00-a6e7-4935-96d7-583ea68f8ccd"
  }
}
```

Bytes `[52057, 52727)` in this member's `events.jsonl` contain the following record. The live event had the same UUID and payload and carried the local `seq_id` of 42. Line 44 holds the successful `tool.execution.finished` with `call_id: "step-1"` and the returned CSV.

```json
{
  "bundle_event_ordinal": 41,
  "event_kind": "tool.call.requested",
  "event_hash": "sha256:eb3ee75f65da99ee946ca6e92186c488dd2bfe8f6a103fffe02a77829a01c0de",
  "event": {
    "event_id": "5253ee86-300d-477a-b6da-2e18920f70d7",
    "session_id": "a6f6596c-8a3f-4cc3-b536-48c4298a4493",
    "branch_id": "d12c5c8f-b438-4c5b-8bb2-d3834190f7a4",
    "turn_id": "aa14fd00-a6e7-4935-96d7-583ea68f8ccd",
    "span_id": "0cd8707b-aa6a-4e59-8c15-1128241bbbd4",
    "parent_span_id": null,
    "span_kind": "Tool",
    "occurred_at": [2026, 334, 16, 32, 2, 679778000, 0, 0, 0],
    "payload": {
      "ToolCallRequested": {
        "call_id": "step-1",
        "tool_name": "read",
        "arguments": {"path": "plate.csv"}
      }
    },
    "attributes": {"turn.id": "aa14fd00-a6e7-4935-96d7-583ea68f8ccd"}
  }
}
```

From the repository root, verify the example against its published receipt. Use `ingest` when building a reader or `serve` to open the file in the local viewer. Neither operation needs a model or an account.

```sh
cargo build --locked --bin bt-record
trace=examples/recording/plate-reader.bttrace
./target/debug/bt-record verify "$trace" --expected-snapshot sha256:98936667b7f670cc38061452d8938431ad9b3afd5a90d953d45aa3cacb9d0186
./target/debug/bt-record serve
```

Here is a complete reader for the same CSV request. It asks Belltower to verify the archive, then uses Python's standard library to follow the viewer entry back to its source.

```python
import json
import subprocess
from zipfile import ZipFile

path = "examples/recording/plate-reader.bttrace"
task = json.loads(subprocess.check_output(["./target/debug/bt-record", "ingest", path]))
root = next(s for s in task["sessions"] if s["session_id"] == task["task"]["root"])
entries = (row["entry"] for row in root["events"])
read = next(e for e in entries if e["kind"] == "tool_call" and e["title"] == "read")
with ZipFile(path) as archive:
    source = archive.read(root["evidence_path"] + "/events.jsonl")
event = json.loads(source[read["start"]:read["end"]])["event"]
assert event["event_id"] == read["source_id"]
print(event["payload"]["ToolCallRequested"]["arguments"]["path"])  # plate.csv
```

## Reading a task document

1. Start at `task.root`. Each entry in `task.members` has a `session_id`, optional `parent`, relationship evidence, harness identity, `source_hash`, and `captured_bytes`. Join it to `sessions[]` by `session_id`. Use the recorded edges for child links. Timestamps alone cannot establish who delegated to whom.
2. Read the session's `events` in source order. Each is an `{origin, entry}` pair. Use `(session_id, entry.id)` for a viewer row. Several rows can point to one source record, for example when a message contains more than one part. A session's `models` lists observed models. The native turn and completion records provide per-answer attribution.
3. To inspect a row, use its one-based `line` and half-open byte range `[start, end)`. For a native session, slice `<evidence_path>/events.jsonl`. For an attached Codex or Claude Code session, slice the recovered **original JSONL bytes**, obtainable with `bt-record import` followed by `bt-record extract`. In each case `source_hash` and `captured_bytes` describe that entire source. Slice before decoding text. `origin: inherited_context` identifies recognized copied Codex fork history. Keep it available while counting the child's own activity separately. [Recorder guide](subsystems/standalone-recorder.md)
4. Read `lifecycle`, `health`, `coverage`, and `task.warnings` together. Lifecycle describes the latest recognized signal (`unknown`, `open`, or `terminal_observed`). Health records an incomplete tail, malformed-record count, and pending-tool count. An interrupted capture can be valid and reviewable. A completed turn can have pending follow-up work, and success on the scientific task requires separate evidence.

For example, if capture stops after a tool request and partway through the next source line, an attached session can have `{"incomplete_tail":true,"malformed_records":0,"pending_tools":1}` as its health. A reader can show the request with its result pending and still offer the captured tail bytes for inspection.

In a native session, provider bytes committed before a parse error, cancellation, or process interruption remain available even when no final assistant message exists. On restart the runtime closes an outstanding completion and turn without repeating the model call. [Recovery behavior](subsystems/telemetry-and-exports.md#evidence-fidelity-2026-10-20)

## Machine-readable schemas

These JSON Schemas use Draft 2020-12. Choose by the file or API object you hold. The archive, session bundle, viewer document, and projection adapter have independent versions.

| Contract | Published schema |
| --- | --- |
| Live event envelope | [belltower-event-v1](../schema/belltower-event-v1.schema.json) |
| A line of portable `events.jsonl` | [belltower-portable-event-v1](../schema/belltower-portable-event-v1.schema.json) |
| Inner session `manifest.json`, `schema_version: 1` | [belltower-bundle-manifest-v1](../schema/belltower-bundle-manifest-v1.schema.json) |
| Outer `manifest.json`, `format: "belltower.trace"`, `version: 1` | [belltower-trace-archive-v1](../schema/belltower-trace-archive-v1.schema.json) |
| `task.json`, `format: "belltower.task"` | [Current schema, reads v1 and v2](../schema/belltower-task-v2.schema.json) · [Original v1 schema](../schema/belltower-task-v1.schema.json) |

**Version selection.** Native tasks use `adapter_version: 2`. The writer emits document v2 if any session recorded a participant directory, including an empty one, and v1 otherwise. Attached Codex and Claude Code tasks use adapter 1 and document v1. The example is a native v1 document with adapter 2. A v1 document omits `sessions[].participants`. A host can supply speaker labels without coupling the event format to its identity service.

**Integrity and interruption.** The outer manifest inventories every other file by path, byte length, and SHA-256. Its `snapshot_hash` identifies that inventory. Verify a separately saved receipt to check that you received the intended snapshot. Ingestion verifies file contents, reconstructs the task from evidence, and checks that the supplied viewer document agrees. JSON Schema alone checks shape. Packing publishes the completed archive atomically. Import commits one validated session at a time and can resume importing the same package after interruption. These checks establish what was captured. Authorship and judgments about the result require their own evidence. [Archive verification and limits](subsystems/portable-task-contract.md#validation-and-recovery)

**Extending the format.** Application-specific observations can use namespaced event attributes. A new kind of durable action belongs in the typed event payload and its portable representation. Update the generated schemas and exercise replay and export/import when either changes. An incompatible document shape needs a new document version. A change to what a reader derives from the same evidence needs a versioned adapter. Keep an older trace in the compatibility tests and preserve its original bytes. [Schema generation](../crates/bt-session/src/schema_gate.rs) · [Task contract](../crates/bt-recorder/src/contract.rs) · [Portable compatibility tests](../crates/bt-recorder/tests/portable.rs)
