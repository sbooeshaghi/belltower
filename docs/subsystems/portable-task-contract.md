# Portable task contract

For the event schema and a worked example that follows a tool call from the journal to the viewer, see the [session trace specification](../session-trace.md).

`bt-record pack ROOT --out task.bttrace` produces one ZIP file containing the
currently captured task. It needs only the recorder database. The package is a
record of agent activity, not a backup of the task's workspace or environment.

```sh
bt-record attach /path/to/root.jsonl --children
bt-record pack ROOT_SESSION --out task.bttrace
bt-record verify task.bttrace --expected-snapshot sha256:RECEIPT_HASH
bt-record ingest task.bttrace > task.json
```

Nothing is uploaded automatically. A webapp can accept the archive and call
`bt_recorder::ingest(path)` from Rust or run `bt-record ingest` as a subprocess.
It receives the same typed, verified JSON document. No original source paths,
credentials, agent runtime or network access are needed. Ingestion uses a
temporary native store for validation and removes it afterward.

## Contents

```text
task.bttrace
  manifest.json
  task.json
  evidence/<recorder-session-uuid>/
    manifest.json
    checksums.json
    events.jsonl
    raw_chunk_refs.jsonl
    raw_chunks/<content-hash>.bin
    ... canonical bt-session bundle files
```

`manifest.json` has `format: "belltower.trace"`, `version: 1`, a closed file
inventory (`path → {bytes, hash}`), and `snapshot_hash`. The inventory includes
every file except the outer manifest itself. The snapshot is SHA-256 of the
compact JSON tuple `[format, version, files]`, with the paths sorted as in Rust's
`BTreeMap` and each digest object serialized as `bytes` then `hash`. Hashes have a
`sha256:` prefix. `verify --expected-snapshot` compares against a separately saved
receipt. Hashes identify evidence; they do not authenticate its producer or prove
that the model performed the task correctly.

An ordinary archive carries the session logs. Paths and URLs in messages are
text. Native task exports can also include files selected with `--include-file`.
These use the existing root session’s `manifest.artifacts` and checksummed
content. A `workspace_file` artifact ID is a relative destination path. Its
`source_node` identifies the checkpoint, and its `content` identifies the exact
archived bytes. Viewing, importing and verifying an archive operate on this
evidence. Only an explicit workspace fork with `--restore-files` materializes
the selected files. Packages preserve unredacted source evidence, including
recorded paths and any credentials present in tool output.

## Web document

The [task schema](../../schema/belltower-task-v3.schema.json) and
[archive schema](../../schema/belltower-trace-archive-v1.schema.json) are generated
from the Rust types. `bt-record schema` and `bt-record schema --manifest` print
them without opening a recorder database. Tests bind the published schemas to
the implementation.

| Field | Meaning |
| --- | --- |
| `format`, `version`, `adapter_version` | Native exports use v3 with workspace files, v2 with a participant list, and v1 otherwise. Adapter 1 projects attached Codex and Claude logs. Adapter 2 projects native Belltower events. |
| `content_scope` | `session_logs_only` by default. `session_logs_and_workspace_files` for explicit file captures. |
| `task.root`, `task.members` | Stable recorder UUIDs, parent relationships and their evidence, harness identities, captured source hashes and byte lengths |
| `task.warnings` | Known missing children or unresolved identities; absence of a warning is not proof all sessions were discovered |
| `sessions[].evidence_path` | Canonical bundle path within the archive |
| `sessions[].harness`, `models` | Observed harness and reported model names |
| `sessions[].participants` | Optional in v2. Maps stable speaker IDs to display names from the latest list recorded in this session. An empty object clears all labels. |
| `sessions[].events` | Ordered normalized entries with an origin marker |
| `sessions[].lifecycle` | Latest observed lifecycle signal, with its source line when available |
| `sessions[].health` | Incomplete tail, malformed record count and unmatched tool calls |
| `sessions[].coverage` | Limits of the observed source, including usage-count interpretation |

An event is `{origin, entry}`. `entry` retains the existing recorder timeline
fields: `id`, `kind`, `title`, `text`, `timestamp`, `call_id`, `status`,
`source_id`, `parent_id`, `line`, `start`, and `end`. Source ranges are half-open
**byte** offsets into the original session JSONL, not character offsets into
`text` or offsets inside a compressed file. Lines are one-based. Several entries
may refer to one source record. `(session_id, entry.id)` identifies an event;
array order follows the source. Timestamps are optional reported strings, not
an authoritative global ordering across concurrently running agents.

Use `origin: inherited_context` to distinguish recognized copied Codex fork
history. It is retained in full and excluded from that session's pending-tool
and lifecycle calculations. V1 recognizes a foreign `session_meta` followed by
the parent's task-start marker and a child task-start whose `root_turn_id`
matches the copied turn. Unrecognized layouts remain source records; the
marker is not a general deduplication guarantee. Usage is reported evidence,
not a computed total, because streamed and inherited records can overlap.

`terminal_observed` means an explicit Codex task-complete/aborted marker or Claude
result record was seen. It does **not** mean success. `open` means a later start
or new user input was observed. `unknown` means no supported lifecycle signal
was present. A Claude assistant `end_turn` stop reason alone is not treated as
task completion. Health fields and task warnings remain separate: a session can
have an earlier terminal marker and a partial tail. There is deliberately no
aggregate task-success field.

Unknown records, errors and partial records stay visible. Normalized text may
replace invalid UTF-8; the raw evidence never does. To recover original bytes:

```sh
bt-record --db received.sqlite import task.bttrace
bt-record --db received.sqlite extract SESSION --out original.jsonl
bt-record --db received.sqlite share ROOT_SESSION --children --out review
```

The last command creates the existing offline review folder. The webapp can
build its own viewer directly from `ingest` output; it does not parse HTML or
duplicate the harness adapters. Treat all event text as untrusted content when
rendering, and never execute recorded tool calls.

## Validation and recovery

V1 checks the format and the adapter appropriate to the harness. It validates archive
paths, file types, inventory and checksums; imports each canonical bundle into a
private temporary store; reconstructs the graph and normalized document from raw
evidence; and compares them with the supplied document. The canonical exporter
emits each regenerated file directly to the verifier. The verifier checks its
name, length and SHA-256 against the extracted inventory and rejects extra files. Recomputing outer hashes cannot
make an altered projection agree with unchanged source evidence.

Canonical v1 JSON/bundle bytes are required. Reformatting `task.json` and updating
its hashes is not a supported way to modify a package. Future incompatible
document shapes need a new format version; changes to projection semantics need
an adapter version and a corresponding reader. Older reader implementations
reject versions they do not understand.

The compressed archive and the sum of its expanded entries each have a 256 MiB
limit. Each JSON document can use up to 64 MiB. JSONL journals and other files
can use up to 128 MiB each. A task can contain up to 65,535 entries and 256
sessions. ASCII archive paths allow up to 512 bytes and 12 components.
ZIP entries must be regular files using
Stored or Deflate compression. Links, traversal, aliases, duplicate names,
encryption and special files are rejected. Oversized evidence fails explicitly;
the packer does not silently truncate it. These are ingestion bounds, not a
promise of constant memory use; a hosted service should bound concurrent uploads.

Packing stages and verifies the complete archive, syncs it and publishes it
without replacing an existing output. Interrupted packing cannot publish a
partial final archive. Import validates the whole task and all destination
conflicts before writing. Each session import is atomic; if the process stops
between members, retrying the same package finishes the import without
duplication. An existing session with different evidence is a conflict; import
that snapshot into a new database. Repacking an unchanged imported task produces
the same snapshot hash and, with the same writer version, identical ZIP bytes.

## Acceptance

`cargo test -p bt-recorder --locked` covers raw byte roundtrips, partial and
malformed logs, resumed turns, missing children, inherited history, process-kill
recovery, interrupted-import retry, conflicts, forged projections, tampered or
truncated ZIPs, unsafe entries and size/count bounds. A 4 GiB external dataset
fixture remains excluded while its logged path and embedded output survive.

```sh
python3 scripts/recorder_portable_acceptance.py \
  --recordings /path/to/recorder_task_acceptance/output \
  --out /path/to/new/results
```

This checks saved real Codex/Claude delegated runs, reruns the current checked-in
coding rubrics against starter/reference/candidate artifacts, and checks complete
and interrupted snapshots. It records both the original task definition ID and
the current rubric definition ID. No model calls or uploads are made.

## Native Belltower tasks

Use **Download task trace** in the live workspace, authenticated
`GET /sessions/{root}/task.bttrace`, or `bt-record --db DATABASE pack ROOT --out task.bttrace`.
The same ingest, verify, import and upload viewer accept the result. Native tasks
use adapter 2 and harness `belltower`. The writer emits document v2 if any
member recorded a participant directory, including an empty directory. Otherwise
it emits v1. Attached Codex and Claude logs use document v1 and adapter 1.

All native members come from one SQLite read transaction. On export, the writer
validates each frozen session bundle, then reads the finished ZIP and checks
every decompressed entry against its expected byte length and SHA-256 before
publishing the file. Opening, verifying or importing a received archive still
reconstructs it in a private store and compares the canonical re-export.

Each member's source hash, byte length and half-open entry ranges address its
portable `evidence/{session_id}/events.jsonl`. Event IDs and turn IDs survive import.
Provider request bodies and response chunks are in that bundle's
content-addressed raw evidence. The session projection selects messages,
disclosed reasoning, tool requests and results, queue activity, handoffs and
completion outcomes. To audit any other event, read the canonical bundle.
The reader checks recorded spawns against child parent IDs, rejects extra or
missing members and regenerates the projection before accepting it. An open
turn can be shared while inference continues. A terminal signal describes
the observed turn outcome. Queued work can still be pending in that snapshot.
