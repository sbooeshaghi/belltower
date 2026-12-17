# The Belltower session trace

A session trace is the durable history of a conversation and the work it produced. When someone asks an agent to analyze a CSV, the trace can connect their message to the model request, the tool that read the file, its output, and the agent's reply. A task can span several sessions when an agent delegates. Exporting the task freezes those histories together so someone else can inspect the evidence offline.

**[Follow a multiplayer assay](#a-multiplayer-assay)** · **[Inspect one tool call](#one-tool-call-from-chat-to-evidence)** · **[Find a schema](#machine-readable-schemas)**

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

`GET /sessions/{id}/events` returns `session_id`, up to 500 `events`, and the session's `last_seq_id`. Page forward with the `Last-Event-ID` header set to the last event **you consumed**. The session head can be ahead of that page. The same header resumes `GET /sessions/{id}/events/stream`. An SSE message uses the sequence as its ID, the dotted kind as its event name, and an object with `id`, `event`, `protocol_version`, and the envelope in `data`. Retain the durable event ID for cross-store references. [Event schema](../schema/belltower-event-v3.schema.json) · [HTTP contract](api/openapi.yaml)

`GET /sessions/{root}/subagents/stream?{child_id}=17&{other_child_id}=3` sends the same envelopes for descendants of one task. Each query key is a session UUID and each value is its last consumed sequence. Keep the root on its own stream. On reconnect, send the latest cursor for each child in the query. Replay preserves order within each child and can interleave siblings, so a single `Last-Event-ID` cannot resume the group.

### What the events mean

- **Optional reasoning.** A `Reasoning` message part or `AppendReasoning` delta with `summary: true` contains a provider-labeled summary. An absent flag is the original text representation. Opaque replay data has no user-facing text. A valid answer or tool call may have no reasoning part. Raw provider records preserve the response as received.
- **Routed calls.** A settings revision can specify a `provider_endpoint` for its model, such as `morph/fp4`. An absent endpoint uses automatic routing. Each context manifest and raw request records the choice in force for that call. On `completion.finished`, `model` is the requested ID, which can be a floating alias, and `provider` names the connection provider (for example, `openrouter`). The optional event attribute `gen_ai.response.model` and payload field `serving_provider` identify the model and service reported in the response. Either can be absent. The raw response can identify a service without identifying its regional endpoint.
- **Retention shown at selection.** When the OpenRouter picker changes a route, the resulting `SessionSettingsUpdated` event records the displayed value in `attributes["belltower.picker.retention"]`. A catalog-backed value carries `kind`, `source_url`, and `checked_at` from the exact model and route tag. An unknown value without catalog evidence is `{"kind":"unknown"}`. Automatic routing records `{"kind":"depends_on_route"}`. The selection belongs to the session and its settings revision. The event branch identifies where the operator made the change. Join the session and settings revision to a turn’s context manifest, including for queued turns. An absent attribute means no picker disclosure was captured for that revision. Read `CompletionFinished.serving_provider` independently for the service reported on that call. Offline export preserves the recorded observations.
- **Speakers and messages.** `MessageAppended.message` has a `message_id`, optional `participant`, `role`, ordered `parts`, and `created_at`. Roles are `System`, `User`, `Assistant`, and `Tool`. Parts can contain text, image references, disclosed reasoning, a tool call, a tool result, a refusal, or structured JSON. Redacted reasoning and opaque provider replay data have distinct representations. The trace can only show what was captured.
- **People and mentions.** An optional `SessionParticipantsRecorded` payload maps speaker IDs to display names for that session. For example, `{"SessionParticipantsRecorded":{"participants":{"p1":"Ada","p2":"Lin"}}}` lets an offline viewer render a message from `p1` containing `@p2` as Ada addressing Lin. The original speaker and message text survive. The latest directory supplies the exported labels, an empty map clears them, and a missing label falls back to the recorded ID. Authentication and access control belong to the host.
- **Context window.** Native model calls record `context.window_tokens` and `context.window_source` in the context manifest event's attributes. The source is `endpoint_catalog` for the selected route, `model_window_table` for a matching model entry, or `default` for the fallback window. The manifest's `max_tokens` is the output allowance within that window. Older traces can omit these attributes.
- **Models and context.** Read the provider and model on the turn and completion events to answer “which model answered this question?” Within a turn, `llm_call_ordinal` distinguishes calls. `turn.instructions.recorded` and `turn.context_manifest.recorded` describe the instructions and context assembled for the model. `context.compacted` records changes to the working context. Earlier journal evidence stays available. `completion.finished` carries the observed finish reason, latency, usage, and optional cost. `usage.reported` distinguishes reported totals (`true`), unavailable or incomplete counts (`false`), and unknown provenance in older records (absent).
- **Steering.** On the private API, the server records the verified ORCID on the original `session.steered` event in `attributes["user.id"]`. The client cannot choose this value. `session.steers.resolved` links the applied instructions by event ID. The combined follow-up carries a participant only when every instruction has the same known author. This holds after a restart.
- **Cost per model request.** A `completion.requested` event identifies an admitted call by session, turn, and call ordinal. This includes context summaries. For OpenRouter, raw response bytes preserve the decimal `usage.cost`. A later generation receipt can supply `data.total_cost` for the same generation ID. Retries with separate billable IDs contribute separately. A numeric `attributes["llm.cost.total"]` on `completion.finished` also records a provider charge. Zero is a valid charge.
- **Connection rates.** When an installation sets a rate for a connection and model, the context manifest event records it under `belltower.billing.rate`. The completion records the decimal USD charge computed from that rate and measured usage under `belltower.billing.rated_usd`. A provider receipt takes precedence. An estimate from the model catalog can appear separately in `payload.CompletionFinished.cost`. A request without a receipt, an applicable rate, or an estimate counts as pending and contributes no amount to either subtotal.
- **Task totals.** `bt-record usage task.bttrace` verifies the export and reports decimal settled USD, estimates, pending charges, tokens, and tool calls for each session and the whole task. The live workspace uses that same calculation. The session graph attributes each entry to its parent or subagent. An export includes the receipts available when it was made. A later receipt appears in the next export.
- **Limits.** `budget.configured` records optional token, turn, spend and wall-clock limits. Token and turn allowances belong to one session. Before each model call, including summaries, count the checkpoint plus measured usage since it in the current turn. A completed call can cross the limit. Missing usage remains unreported. Spend covers settled charges throughout that session's subtree. Wall-clock time runs from the configuration timestamp. Children inherit ancestor spend and time limits. When a limit stops a turn, `session.cancelled` records `budget_exhausted` and its `belltower.budget.scope` attribute identifies the session that set the limit.
- **Tools and approvals.** Use the `tool.call.requested` event UUID. Operations, approval events, continuation starts and results carry that UUID in `tool.request_event_id`. The provider’s `call_id` can repeat. For older traces without links, only pair unambiguous requests within a branch. Retain the turn and event IDs when tracing retries or resumes. A proposal can appear in a completion delta before execution. `tool.execution.finished` holds the actual `result.output` and `result.is_error`. Approval records carry the requested operation and decision when present. The local approval or question sequence protects against stale answers. If a worker stops between a committed prompt and the pause, the runtime records the waiting state with reason `interrupted_after_prompt`. The original decision sequence remains valid. A skipped proposal has `tool.not_started` and no request. The redacted snapshot can truncate long arguments. For a human clarification, the `ask` result records `output.answered_by` with the response. The controller uses the verified installation owner for a direct client and the authenticated participant for a routed client.
- **Multi-tool responses.** The assistant's proposal messages share a span and appear in model order before the first approval. As each tool becomes eligible, its request references that span through `parent_span_id`. A human approval that also enables automatic approval for the chat carries `approval.automatic_for_chat: true`. After interruption, `tool_not_started` identifies an unissued sibling and `tool_outcome_unknown_after_restart` identifies a dispatched call whose result could not be confirmed.
- **File versions.** Native `read` and `write` results can include `output.content_hash`, the SHA-256 of the full file bytes at that operation. A rejected whole-file write records `is_error: true` and an `output.error.code` of `file_not_read` or `file_changed`. A later read and write each have their own call ID. [Workspace file tools](subsystems/tools-context-and-approvals.md#instructions-and-skills)
- **Images.** A person can attach a PNG, JPEG, GIF, or WebP. A workspace `read` can return one too. Belltower decodes new attachments before accepting them (1 MiB per file). It commits the original bytes and their owning message or tool result together. `MessagePart::Image` and `ToolResultEnvelope.images` carry a MIME type and a `sha256:…` reference to the session's raw stream `image/sha256:…` under provider `belltower`. Reposting the same image reuses the bytes. Each call’s context manifest identifies the source message and the images prepared for that call. The captured HTTP request shows what the adapter actually sent. A known text-only model receives a text placeholder. Later turns can still use the original.
- **Web sources.** `web_search` finds candidate links. `web_fetch` reads a URL or saves a file to the workspace. Both use the same tool events as a file read. The request records the query or URL. The result identifies the service that handled it and records the links, excerpt, download receipt, or error. For a saved file, the receipt gives its path, size, and hash. To check what reached the model, compare the result with the next captured model request in that turn. [Provider configuration and offline paper check](subsystems/tools-context-and-approvals.md#web-retrieval-providers)
- **Children and reports.** `session.spawned` names the child session and branch. The child's session record links back to the parent session, branch, and originating turn when available. For messages between sessions, the sent and received events share a `message_id` and each records the other's `counterpart_event_id`. The message contains the source, destination, kind (such as `progress` or `result`), text, and optional `in_reply_to`. When one final answer settles two instructions, there are two deliveries. Their optional `attributes["belltower.report"].message_id` identifies the same source assistant message. Each `request_event_id` points to its own original sent instruction or question. A reader can show one answer with both links and inspect either delivery. [Subagent session graph](architecture/subagents-and-session-graphs.md)
- **Child approval mode.** A child's `session.started` event records `attributes["belltower.spawn.auto_approval"] = true` when it starts with inheritable automatic approvals. This records the initial policy only. The grant expires on server restart. Inspect each approval resolution for the actual decision.
- **Delegation allowance.** A child's first `session.started` event can contain an integer attribute named `belltower.spawn.max_descendants`. It caps the number of further sessions in the child's whole subtree over its lifetime. For example, `"belltower.spawn.max_descendants": 2` permits one helper and one grandchild. Zero permits the child to work and report with no helpers. Absence means the ancestor and task limits apply on their own. Count each descendant session ID once, including finished sessions. A full-task export contains the parent links and start events needed to do this offline.
- **What the recipient saw.** The received event records when a message arrived. A `session.related_message.resolved` event with status `claimed` identifies the turn that took it. To see which model call included an automatically delivered message, match its `context_message_id` to the call’s context manifest. An explicit wait returns the message in its tool result. A `session.related_message.settled` event links a question or assignment to its final reply.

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

The JSON Schema lists the required and optional fields of every payload. Each variant and its dotted kind are declared together. [Payload schemas](../schema/belltower-event-v3.schema.json) · [Event declarations](../crates/bt-core/src/events/payload.rs)

A human file upload uses `tool.call.requested` with tool name `upload_file`
and arguments `participant`, `path`, `size_bytes` and `sha256`. The human
operation context and linked tool result distinguish submitted bytes from a
successful creation, rejection or unknown outcome. No file content is included
by the upload itself. The digest is lowercase hexadecimal SHA-256.

A human workspace terminal uses `operator.command.recorded` on the chat branch. Group events by the terminal UUID in `raw_input` and read them in sequence order. The `output` of `terminal.open` contains JSON with the participant, columns and rows. Each `terminal.output` contains a Base64 chunk of the exact display bytes, including terminal control sequences. Decode each chunk separately before joining the bytes. The `output` of `terminal.close` gives the reason the stream ended. Input frames are never journaled. A shell can echo commands or print credentials, so treat terminal output and exports as sensitive.

The controller commits `terminal.open` before launching the shell. A launch failure records `terminal.close` with the reason `Shell failed to start`. A client receives the terminal’s final `closed` frame only after the close record commits. A stream ending without that frame indicates a disconnect or an unconfirmed closure. The journal captures what appeared on the terminal, including commands echoed by the shell.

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

The inner session manifest and checksum tree carry the event format version. New snapshots use the earliest format that describes every event. Text events use v1. An image referenced by a message, tool result or model request requires at least v2. Compaction after tools return, or a compaction record with a checkpoint, requires v3. Readers accept all three versions. An unchanged imported snapshot keeps its original bytes, even if an earlier development build labeled an image or checkpoint with an older version. The outer archive and derived task document keep their own versions.

**Portable events.** Each line of `events.jsonl` wraps the portable `event` with a zero-based `bundle_event_ordinal`, a dotted `event_kind`, and an `event_hash`. The hash covers the compact, recursively key-sorted JSON of the nested event. Export replaces typed local chunk IDs with `raw_chunk_content_ref` hashes and removes store-local context sequence references. Arbitrary tool arguments, outputs, and attributes retain their own keys and values. [Portable event schema](../schema/belltower-portable-event-v3.schema.json)

**Session manifest.** The inner manifest records the session's settings, status, parent IDs, branches, branch heads, and event ranges. It also identifies the producer, content references, artifact mode, and redaction policy. A branch head references an event by session, branch, ordinal, UUID, and event hash. The manifest's `bundle_hash` is the SHA-256 of the bytes of `checksums.json`. [Bundle manifest schema](../schema/belltower-bundle-manifest-v3.schema.json)

**Raw model evidence.** A row in `raw_chunk_refs.jsonl` links a `chunk_ordinal` to a content hash, path, and byte length, with the available event, branch, turn, provider, stream, and call context. Several events can reference the same occurrence. Identical blobs are stored once. The assay below has 24 recorded chunks in 17 distinct blobs.

For native HTTP recordings, `http_request`, `http_response`, and `http_response_bytes` records preserve the request body, response metadata, and received body bytes, respectively. Group records by session, turn, call ordinal and one-based HTTP `attempt`. Within each attempt, concatenate the `bytes` once in `offset` order. Offsets restart at zero on the next response. This preserves even invalid UTF-8 and SSE framing. A network chunk can contain several model deltas or part of one. Older recordings can contain only parsed provider records. [Raw evidence and recovery](subsystems/telemetry-and-exports.md#evidence-fidelity-2026-10-20)

**Provider waits.** The host commits an `http_retry` raw record before waiting for a temporarily busy route or reserved credit. It contains the reason, next attempt number and UTC deadline (`retry_at_ms`). A new call joining an existing wait can have attempt 1. A later deadline supersedes an earlier one. The paired `completion.chunk` carries `belltower.provider.retry_at_ms` and `belltower.provider.retry_reason` for display. The next request chunk carries `belltower.provider.attempt`. A request record describes an intended send and does not prove acceptance. These records do not start another model call. A wait that exceeds the retry allowance ends with `provider_busy` or `provider_credit_wait`. A billing refusal ends with `provider_billing` and requires user action. Each generation retains its own billing evidence.

**What travels.** An ordinary task export has `content_scope: "session_logs_only"`. It includes the recorded evidence, including text printed by tools. For a native task, each explicit `bt-record pack --include-file PATH` also captures the selected file’s bytes at export. The resulting document has `content_scope: "session_logs_and_workspace_files"`. The root session manifest pairs each relative path with a byte count, SHA-256 and source event. A file read in an older turn proves what the tool returned at that time. The attached bytes identify the file the sender supplied at the checkpoint.

**Forking.** `bt-record fork task.bttrace --workspace DIR` creates a writable copy with a fresh local journal. Add `--event-hash HASH` to select a point in history and `--restore-files` to restore the files attached at that point. The new branch’s `branch.created` event carries the original event ID and hash under `belltower.session.parent_external_ref`. Its `belltower.workspace.fork` attribute records the new project root and the exact file refs restored, including an empty list for an evidence-only fork.

Create a native package with **Download trace (.bttrace)** in the chat's sidebar menu or `GET /sessions/{id}/task.bttrace`. To package an existing Codex or Claude Code session, run `bt-record attach path/to/root.jsonl --children`, then `bt-record pack ROOT_ID --out task.bttrace` using the root session ID from the receipt.

## A multiplayer assay

Ada asks Lin to check a blank correction. Lin asks for the treatment-minus-control difference, and Ada brings in the agent. Two independently signed-in test clients played the human roles. The parent and its reviewer both ran through OpenRouter using `deepseek/deepseek-v3.2`. Each read the same six-well CSV. The two blanks average **2**. Subtracting 2 from each observation gives corrected control and treatment means of **6** and **11**, a difference of **5**. [Download the recorded task](../examples/recording/multiplayer-plate-reader.bttrace) · [Input CSV](../examples/workspace-assay/plate.csv)

Open the file in the offline viewer. In **Main session**, read Ada and Lin's messages, then click **Child 1** on the **Result** message. The child session shows its instructions, its own file read, the model that answered, and its final calculation. The spawn call supplied an objective and omitted the optional display name, so the viewer uses its numbered label.

| What happened | Where to verify it in the two `events.jsonl` files (one-based lines) |
| --- | --- |
| Ada tagged Lin. Lin tagged Ada. Ada addressed `@agent`. | Main 2 records the directory. Main 3–5 preserve speakers `p1`, `p2`, `p1` and the original `@p2`, `@p1`, `@agent` text. Main 6 starts the first model turn. |
| The parent read the shared data and Lin let it delegate. | Main 134 requests `read("plate.csv")`. Main 136 contains the returned CSV. Main 459 requests `spawn_agent`. Main 464 records an approval by `p2` with scope `Once`. Main 466 identifies the child. |
| The reviewer read and checked the data. | Main 467 and child 3 are the two ends of the instruction. Child 127 and 129 show a second read and its result. Child 735 records the model and usage. Child 736 gives the four values in its answer. |
| One report reached the parent. | Child 738 records the sent result. Main 544 records its receipt. Both carry message ID `74a16a8a-5639-4e37-a89a-cad961195377` and point to the other event by UUID. Main 872–874 record the parent's model, final answer, and completed turn. |

Build the recorder once from the repository root, then verify the snapshot and start the viewer. Select `examples/recording/multiplayer-plate-reader.bttrace`. Verification and viewing work offline.

```sh
cargo build --locked --bin bt-record
./target/debug/bt-record verify examples/recording/multiplayer-plate-reader.bttrace \
  --expected-snapshot sha256:49364c7e1c74966af428b230770f06d750e9bc284c4ba7f7ea31a4e1824f2ff0
./target/debug/bt-record serve
```

The task contains 1,613 journal events across two sessions, eight completed provider calls, and 466 raw records. Importing the export into a fresh store, importing it again, and repacking reproduced the entire archive byte for byte. The CSV was present before the conversation. Both read results show the content seen by the agents. This trace has no evidence identifying a file uploader.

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

The native source of truth is the ordered journal, its captured bytes, and the durable session and branch records. A new, empty session already has an identity and a branch before its first event. Export freezes those records together. The related contracts below describe different ways of carrying or reading that evidence. Their JSON Schemas use Draft 2020-12.

| Representation | Where it gets its facts | Contract |
| --- | --- | --- |
| Live event | `bt-core` declares the envelope and each payload. HTTP history returns these events. Each ordinary SSE frame wraps one under `data`. Stream errors carry a protocol error. | [Event v3](../schema/belltower-event-v3.schema.json) · [OpenAPI](api/openapi.yaml) |
| One portable `events.jsonl` line | `bt-session` uses the same payload declaration. It translates database references, removes local cursors, and adds the ordinal, kind, and hash. | [Portable event v3](../schema/belltower-portable-event-v3.schema.json) |
| Inner session `manifest.json` | The exporter freezes session and branch records plus an inventory of their evidence. | [Bundle manifest v3](../schema/belltower-bundle-manifest-v3.schema.json) |
| Outer `manifest.json` | The packer inventories the package members and hashes their bytes. | [Trace archive v1](../schema/belltower-trace-archive-v1.schema.json) |
| `task.json` | A versioned adapter derives the session tree, chat entries, source ranges and content scope. Ingestion rebuilds this view from the evidence and checks agreement. | [Current task schema](../schema/belltower-task-v3.schema.json) · [v2](../schema/belltower-task-v2.schema.json) · [v1](../schema/belltower-task-v1.schema.json) |

For native traces the only payloads with a storage-specific representation today are `CompletionChunk`, `RawChunkPersisted`, `TurnContextManifestRecorded`, and `ContextCompacted`. The live envelope also has a local sequence cursor. The provider's raw bytes remain independently inspectable. [Shared event declaration](../crates/bt-core/src/events/payload.rs) · [Live envelope](../crates/bt-core/src/events.rs) · [Portable conversion](../crates/bt-session/src/export.rs)

During a long turn, Belltower can record `ContextCompacted` with phase
`post_tool` after a complete batch of tools. Its optional `checkpoint`
identifies the last covered journal event and message, the ordered message IDs
kept for the next request, and any bounded tool-result excerpts. These IDs
survive export and import. The next request manifest identifies its checkpoint
by event ID. Maintenance calls use ordinal 0 at turn admission and set bit 31
on the next primary call's ordinal after tools. Each has its own usage receipt.
Original messages and tool results remain in the journal. A `session_search`
hit identifies its source event. For message text it also identifies the part
and character offset. The search and subsequent `inspect` are independently
recorded tool calls, so an offline reader can compare the returned passage
with the original and with the request the model received.

The browser's chat window is a read-only projection. Each message or tool preview points to its journal event by ID. Opening its evidence retrieves the original event. Export includes the full task regardless of which pages the reader opened.

Session and turn inspections combine recorded facts into counts, status, or summaries. Some inspection schemas still describe a generic object. Clients that need the full typed history can read the event endpoints directly. [Protocol schemas](../crates/bt-protocol/src/openapi.rs)

Each push freezes an independently retrievable snapshot. The filesystem remote shares identical content across turns, sessions and tasks. Use the archive’s existing `snapshot_hash` to pull a whole multiplayer task, including its child sessions, into the offline viewer. [Remote storage behavior](architecture/session-bundles-and-trace-sync.md#remote-sync)

**Other contracts have their own inputs.** Attached Codex and Claude Code sessions start with the original harness log. The recorder adapts its captured bytes into the task view. OpenTelemetry spans select and aggregate journal facts. An evaluation score, submission summary or human review adds a judgment or narrative bound to a frozen trace. Hosting supplies authentication, workspace membership and mutable files. The journal records names, actions and tool output as observed in a session. [External log formats](../schema/spokes/) · [Telemetry exports](subsystems/telemetry-and-exports.md) · [Evaluation](../crates/bt-eval/) · [Submission sidecar](../examples/recording/README.md)

An offline recorder repack of an unchanged native import preserves its explicit
workspace checkpoint files and archive identity from the imported bytes. Live
host downloads export session logs. A relocated fork can restore checkpoint files
into its selected folder and needs an explicit file selection for a new archive.

**Version selection.** Native tasks use `adapter_version: 2`. Explicit workspace files select document v3. For ordinary exports the writer emits v2 if any session recorded a participant directory, including an empty one, and v1 otherwise. The checked-in multiplayer assay is native v2. The single-agent assay is native v1. Attached Codex and Claude Code tasks use adapter 1 and document v1. A v1 document omits `sessions[].participants`. A host can supply speaker labels independently of its identity service.

**Integrity and interruption.** The outer manifest inventories every other file by path, byte length, and SHA-256. Its `snapshot_hash` identifies that inventory. Verify a separately saved receipt to check that you received the intended snapshot. Ingestion verifies file contents, reconstructs the task from evidence, and checks that the supplied viewer document agrees. JSON Schema alone checks shape. Packing publishes the completed archive atomically. Import commits one validated session at a time and can resume importing the same package after interruption. These checks establish what was captured. Authorship and judgments about the result require their own evidence. [Archive verification and limits](subsystems/portable-task-contract.md#validation-and-recovery)

**Changing the kernel.** Add a new durable action once in the event declaration with its stable kind. Handle the variant in both conversion directions and any projection that needs it. Regenerate the journal and bundle schemas with `cargo run -p bt-session --example generate_schemas` and the HTTP contract with `make openapi`. Tests compare the published schemas and HTTP representation with the Rust types. Both example archives exercise historical reads.

Preserve the canonical bytes and hashes of older events. For an optional field, test what happens when it is absent on input and when the old event is re-exported. The portable v1 reader rejects unknown variants and fields. Give an incompatible shape a new version and a reader for the previous one. A change in how the adapter interprets existing evidence needs a versioned adapter. Application-specific observations can use namespaced attributes. [Schema generation](../crates/bt-session/src/schema_gate.rs) · [Task contract](../crates/bt-recorder/src/contract.rs) · [Compatibility tests](../crates/bt-recorder/tests/portable.rs)
