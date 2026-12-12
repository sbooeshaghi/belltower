# Standalone session recorder

`bt-record` captures, reviews and shares Codex and Claude session files. It is a
native binary with no Python, Node, agent server, provider, or account requirement.
It reuses `bt-core` and `bt-session`; it does not run an agent or change its files.

## Install and attach

From a source checkout:

```sh
cargo install --locked --path crates/bt-recorder --bin bt-record
bt-record attach /absolute/path/to/session.jsonl
```

Release archives also include `bt-record`; that binary can be used by itself.
The default local database is `.belltower/recordings.sqlite` in the working
directory. Use `--db /path/to/recordings.sqlite` to choose another location.
Commands emit JSON receipts and errors go to stderr.

Find the exact active transcript using the harness's session metadata. Codex
normally writes `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`; Claude writes
`~/.claude/projects/<project>/<session>.jsonl`. Do not guess the newest file is
necessarily the correct session. Auto-detection inspects record shapes; explicit
`--format codex` or `--format claude` also supports empty or partial new files.

```sh
bt-record attach /path/to/session.jsonl --follow --view live.html
```

The first receipt returns `session_id`, committed bytes, source hash and store
head. Following polls every second (configurable with `--interval-ms`), emits
receipts on change, and releases the database lock between polls. Overlapping
commands wait for that lock rather than terminating a follower. Ctrl-C or a
killed process stops following. Running the same command resumes from committed
evidence without duplication. The live HTML refreshes every three seconds.

Reattachment verifies the entire existing byte prefix. Truncation or mutation
rejects with a diagnostic and preserves prior evidence. If the harness replaces
a transcript, preserve that replacement under a new path and attach it as a new
source. This version favors verified capture over optimized tailing: verification
reads the captured prefix on each poll. Capture is limited to 512 MiB per source;
offline HTML to 64 MiB. Limits fail explicitly without silently dropping bytes.

## Review

### Native Belltower evidence

Inspect a downloaded task directly. The recorder verifies the archive in a
temporary store before reporting evidence. It leaves the configured database
untouched. The archived task document and its snapshot hash stay unchanged.

```sh
bt-record inspect examples/recording/multiplayer-plate-reader.bttrace --kind approval
bt-record usage examples/recording/multiplayer-plate-reader.bttrace
```

Native inspection shows the recorded conversation for each session, including
tool requests, approvals and results. Use `--kind approval` for both requests
and decisions, or a dotted event kind such as `tool.approval.resolved`.
`--search` matches recorded event content. Look up `decided_by` in the session's
latest recorded `participants` directory. In the multiplayer example Lin
(`p2`) approved `spawn_agent` once. The `source` in the decision distinguishes
a human from a policy. Use event IDs to find the same evidence in the
portable journal. Sequence numbers are local to the reading store.

In the CLI usage report, `cost_usd` is null while any charges are pending.
Read `cost.usd` and `cost.estimated_usd` as separate decimal subtotals alongside
their call counts. The example has eight pending calls and no settled charges.
A settled zero counts as a priced call.

After `import`, `list` includes native sessions with a null attachment source.
Use `inspect SESSION` for one native session or `inspect ROOT --children` for
the conversation across the task. Use `ingest` for the versioned task document.

### Attached Codex or Claude sessions

Substitute the returned session UUID for SESSION:

```sh
bt-record list
bt-record inspect SESSION --kind tool_result --search error
bt-record view SESSION --out review.html
bt-record extract SESSION --out original.jsonl
```

Open `review.html` in a browser. Search and filter the timeline, expand original
records, and download exact source bytes. All assets are inline; no hosting or
network access is required. Trace markup is escaped and the page's content
security policy permits only the bundled filter script. Preview fields are
bounded; the original source download retains all bytes, including invalid UTF-8.

The view shows messages, exposed reasoning, tool calls/results, usage records,
context, status, original parent IDs, unknown records and malformed/partial tails.
A call without a matching result is marked pending; no success is invented.
Codex UI echoes are separate from authoritative response-item messages. Claude
usage may repeat across streamed records and Codex totals may be cumulative:
this release displays reported records instead of summing them into misleading
session totals. It does not infer prices or hidden reasoning.

## Export, share and import

```sh
bt-record export SESSION --out session.bt
bt-record share SESSION --out session-review
bt-record verify session-review --expected-snapshot sha256:RECEIPT_HASH
bt-record --db recipient.sqlite import session-review
```

`export` produces the existing portable Belltower directory format, with exact
raw evidence. `share` adds a standalone `index.html` and `share.json`; send that
folder (or zip it with your usual file tools). Sharing only `index.html` also
provides the timeline and original source download, but recipients need the full
folder to verify the snapshot and import the native bundle.

The share snapshot hashes the closed file inventory including HTML and the full
bundle manifest. Belltower's v1 bundle hash alone excludes manifest metadata;
use the **share snapshot** for an externally agreed review identity. Verification
checks bytes and inventory; it does not authenticate who produced the trace.

By default packages are **unredacted**. Nothing is uploaded automatically. They may
contain prompts, tool output, paths, embedded media and secrets from the source.
Review before distributing. To mask common credential patterns:

```sh
bt-record share SESSION --out redacted-review --redact-secrets
```

This creates a separately identified derivative with the original session ID,
source hash, transformation policy and replacement count as provenance. The
original capture remains unchanged. The transformed source, timeline and bundle
all agree; recipients can verify and import the derivative normally. Scrubbing
covers common token prefixes, bearer tokens and credential assignments, not all
secrets or personal information. Review the result before distributing. Changing
any frozen package afterward invalidates its identity.

Imports validate both bundle integrity and recorder provenance before atomically
writing through bt-session. Identical imports are idempotent; conflicting evidence
under the same session ID is rejected. Imports do not need the source file.
Exports use a staging directory and publish only the completed result. Existing
output destinations are rejected, except a matching live view explicitly updated
by `attach --view`.

## Keep successive task snapshots

Push a verified `.bttrace` to a directory on disk and save the returned
`snapshot_hash`. Push again after a turn to get a second receipt.

```sh
bt-record push examples/recording/multiplayer-plate-reader.bttrace --remote ./trace-store
bt-record pull sha256:49364c7e1c74966af428b230770f06d750e9bc284c4ba7f7ea31a4e1824f2ff0 \
  --remote ./trace-store --out assay.bttrace
bt-record verify assay.bttrace
```

The receipt reports `new_objects` and `new_bytes` for unique content added,
including manifest records. SQLite also uses space for indexes and file
references. Repeating the same push adds zero content. Pull reconstructs
the original archive entries in Belltower’s deterministic ZIP layout and
validates the whole task before publishing the file. Archives produced with
the same native packing settings also match byte for byte as ZIP files.
Open the restored file with `bt-record serve` to inspect it offline.

## Evidence model and boundaries

`session.started.attributes["belltower.recorder.source"]` identifies version,
harness, canonical source path and adapter version. Each `raw_chunk.persisted`
event points to original bytes in bt-session and has a contiguous range and hash
in `belltower.recorder.range`. These commit in the same transaction. Store-head
comparison rejects stale capture writes; recorder opens opt into SQLite FULL
synchronization. Process interruption rolls back an unfinished transaction while
acknowledged captures remain. Power-loss behavior still depends on the storage
system honoring SQLite's synchronization requests.

The timeline is a derived view over preserved source bytes. It is not fabricated
native agent execution: no synthetic provider requests, executable turns, tool
success or completion claims are added. General Belltower transcript renderers
will not show these as native `message.appended` conversations; use `bt-record`
to review observed sessions. This deliberate initial scope leaves native
continuation/handoff and broader normalized interop to a separate adapter layer.

Only the selected file is captured. A referenced image/file is not automatically
copied unless its bytes are embedded in the transcript. Use `--children` to capture
the task's descendant sessions as described below. Human annotations/grades and
cloud hosting are not part of the recorder. Existing Belltower native evals remain
a separate consumer of frozen evidence.

## Capture and review a whole task

```sh
bt-record attach /path/to/root.jsonl --children --follow
bt-record inspect ROOT_SESSION --children
bt-record share ROOT_SESSION --children --out task-review
bt-record verify task-review --expected-snapshot sha256:RECEIPT_HASH
bt-record --db recipient.sqlite import task-review
```

Use the recorder root UUID from the attachment receipt. `view` and `export` also
accept `--children`; their output is a **task directory**, with `index.html`,
`task.json`, and a separate complete share under `sessions/UUID/` for every member.
The index shows the session graph and a combined timeline with search, session
filtering, and links to the original record in each member's view. Reported
timestamps order the timeline; they do not establish causal ordering across clocks.

Follow repeats discovery, including late children and grandchildren. Each source
uses the same append, prefix verification and interruption recovery as standalone
capture. Discovery and capture are sequential observations, not an atomic snapshot
of running harness processes. Sharing freezes the committed evidence under one
snapshot hash, including the graph, all member manifests, HTML and source bytes.
Missing referenced children and unreadable source identities are visible warnings.
No warning-free capture can prove that the harness wrote every child to disk.

Codex descendants are linked by their `session_meta` parent thread IDs. Both UUID
and named-task spawn results are checked for missing children. By default the
recorder searches the enclosing `sessions` tree, or the root file's directory for
custom layouts. Use `--search-root DIR` with `attach --children` to narrow or widen
that scan. Claude searches the root's `<session>/subagents` layout and checks
session/agent IDs. Explicit delegation results identify immediate parents; when
only the sidecar layout is available, the view labels the owning session and says
the immediate delegator is unknown. Message `parentUuid` is never treated as a
session parent. Partial Claude sidecars are captured before their header completes.

Discovery skips symlinks, limits traversal to 16 levels and 50,000 entries, and
limits a task to 256 sessions. It reads up to 256 KiB of each candidate's header;
unrecognized headers cannot establish Codex ancestry. Unrelated sessions are not
attached. Duplicate source identities, ambiguous parents and cycles are errors.
Task review is limited to 64 MiB of combined source bytes. Individual captures
remain available when discovery or task review fails.

Task graph inspection, sharing and export use captured evidence only; reattach to
collect new children or bytes. Task import checks the entire package and source
relationships before writing, and preflights existing-session conflicts. Member
imports are individually atomic: a killed importer can leave a valid subset;
retrying the same package completes it without duplication. All sources can be
absent when importing or reviewing. Re-exporting an unchanged logs-only task
retains its snapshot identity. Each new export includes only the workspace
files the sender explicitly selects.

`attach --children --view` is not supported yet; follow captures while separate
`view/share --children` commands create frozen task review folders. Task packages
are unredacted; `--children --redact-secrets` is rejected explicitly. Single-session
redacted derivatives remain supported.

## Single-file task packages for a webapp

Run `bt-record serve` and open `http://127.0.0.1:8787` to upload and inspect a
package in the [local task web viewer](task-web-viewer.md). It provides a shared
timeline for parent and child sessions, search, event inspection and exact raw
evidence downloads. The viewer runs entirely on your machine.

```sh
bt-record pack ROOT_SESSION --out task.bttrace
bt-record verify task.bttrace
bt-record ingest task.bttrace > task.json
bt-record --db recipient.sqlite import task.bttrace
```

The native `.bttrace` archive preserves exact session evidence and supplies a
versioned JSON document with the task graph, normalized events, source ranges,
coverage and incomplete-session indicators. Content already printed in a
log remains evidence. Ingestion verifies the archive and rebuilds the document
from the preserved logs before returning it. Existing directory exports remain
supported. See the [portable task contract](portable-task-contract.md) for the
schemas, validation limits, webapp integration and recovery behavior.

### Fork into a different workspace

Run the packing command from the directory that holds the files you want to
share. Repeat `--include-file` for each relative path. This captures the bytes
present at packing time and attaches them to the root session's current head.

```sh
bt-record --db /path/to/source.sqlite pack ROOT_SESSION --include-file plate.csv --out assay.bttrace
bt-record fork assay.bttrace --workspace ./assay-copy --restore-files
bt-server --web --database ./assay-copy.belltower/session.sqlite
```

The working directory is `assay-copy`. The JSON fork receipt gives the new
branch, original event ID and hash, restored filenames, and journal location.
Use `--event-hash sha256:…` to select an earlier event. Files can be restored
at their recorded checkpoint. Omit `--restore-files` for an empty workspace,
even when the sender included files. The source archive and original workspace
can be moved away before starting the new server.

## Trackio workflow comparison

| Agent-session workflow | bt-record |
| --- | --- |
| Attach existing Codex/Claude transcript | Auto-detected or explicit format |
| Refresh an active transcript | Resumable follow and live HTML |
| Readable timeline, search and raw records | Offline HTML and JSON inspection |
| Usage evidence | Raw reported records; no speculative totals |
| Portable review | Self-contained HTML plus verified native bundle |
| Partial/unknown source records | Exact bytes retained and visible |
| Abrupt process exit | Transactional capture; resume from committed evidence |
| Frozen evidence identity | Share digest covers evidence, metadata and view |
| Secret scrubbing | Optional common-pattern derivative; original remains intact |
| Child sessions and sidecar discovery | Recursive task capture with explicit coverage |
| Hosted publishing | Not yet; packages work offline |

The scope is agent-session capture/review/sharing, not ML metric tracking,
hyperparameter sweeps, or command execution wrappers.

For Hub rendering, use extracted native JSONL rather than the `.bttrace` archive.
See the [Hugging Face compatibility review](hugging-face-traces.md) for the tested
path and its whole-task, partial-capture and publication limits.

## Verification

```sh
cargo test -p bt-session -p bt-recorder --locked
cargo build -p bt-recorder --locked
python3 scripts/recorder_acceptance.py --out /absolute/new/output
```

The acceptance driver can additionally inspect local sessions using `--codex`
and `--claude`. It checks byte extraction, idempotent attachment, share verification,
import and re-export hashes; no source contents are printed or uploaded.

`scripts/recorder_task_acceptance.py --out NEW_DIR --case codex intervals WORKDIR
SOURCE --case claude csv-summary WORKDIR SOURCE` validates real delegated coding
runs. It runs the checked-in rubric against starter, reference and actual candidate
code in clean temporary directories, checks the model did not edit its verifier,
then verifies all captured sessions and task export/import/re-export equality.
