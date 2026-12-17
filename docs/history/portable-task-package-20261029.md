# Portable task package and webapp contract

Date: 2026-10-29.

## Outcome

Add a native `.bttrace` ZIP archive and a versioned JSON contract for webapp
inspection. The package records agent activity; it is not a workspace backup.
Only captured session evidence and derived metadata are included. Never follow
paths/URLs from messages, walk the task workspace, fetch attachments, or copy
referenced datasets, papers, generated files or directory trees. Content already
embedded in a transcript remains exact raw evidence, including large tool output.

## Format and boundary

`bt-record pack ROOT --out task.bttrace` snapshots the currently captured task.
A single-session task is valid. ZIP contains a versioned `manifest.json`,
`task.json` (the web contract), and one canonical bt-session bundle per member.
No HTML, redundant source copy, SQLite WAL or external asset is required. The
web contract provides graph, session coverage/completion evidence, normalized
entries and explicit source byte ranges. Exact source bytes remain in the native
bundles. An ingestion function returns a validated typed task document; the
webapp need not parse HTML or implement Codex/Claude adapters independently.

`verify` and `import` accept archives as well as existing directory formats.
`bt-record ingest FILE` verifies a package and prints its versioned task JSON.
Existing share formats stay compatible. Package identity hashes its complete
file inventory; derived contract data is recomputed and compared to raw evidence
before ingestion/import. ZIP bytes are deterministic for the same capture.
Producer authenticity and model success are not implied by hashes.

## Incomplete evidence

Distinguish `terminal_observed`, `open`, and `unknown` based on explicit source
lifecycle signals. A final assistant message or provider stop reason alone is
not proof that a task or all descendants finished. Preserve partial tails,
malformed records, unknown events, pending tool calls and missing-child warnings.
Fork-inherited history is marked in the normalized contract, not silently dropped.
Every package is an observed snapshot, never a claim of exhaustive capture.

## Limits and import behavior

Use a maintained ZIP library with deflate only. Validate paths, entry types,
duplicate names, sizes/counts and closed inventory before trusting contents.
Extract only into a private temporary directory with bounded reads; reject links,
traversal, encryption and unsupported format/contract versions. Stage exports,
sync, and publish without replacing an existing output. Validate every member and
existing-session conflict before imports. Member imports remain individually
atomic and idempotent; retry completes a process-interrupted partial task import.

## Acceptance

- Contract schema/fixture tests for graph, stable IDs, raw byte references,
  unknown/partial evidence, explicit terminals versus provider stop markers,
  resumed turns and inherited child history.
- Archive roundtrip preserving every source byte and package identity, including
  source-free import into a nonempty store in a different session order.
- Rejection of corrupted/forged contracts, unsafe ZIPs, unsupported versions,
  size/count overflows, incomplete archives and conflicting imports.
- A large external dataset sentinel stays outside the archive, while its logged
  path and any already-embedded output remain inspectable.
- Package and ingest the real Codex and Claude delegated coding traces from the
  previous acceptance run, and incomplete snapshots cut from those real sources.

## Implemented and verified

The slice adds `contract.rs` and `portable.rs` to bt-recorder, `pack`, `ingest`
and `schema` CLI commands, archive-aware `verify`/`import`, and checked-in v1
schemas. The canonical session store remains the only persistence/import path.
The reader checks ZIP headers and overlapping entries as well as closed inventory,
recomputes the task projection, and rejects unreferenced content through canonical
re-export. No runtime, service, workspace backup or upload dependency was added.

The native suite passes 33 tests (including process-kill recovery, portable
roundtrips, contract schemas, unsafe/corrupt ZIPs, conflicting imports, missing
children and a 4 GiB external dataset exclusion check). Formatting and the
bt-recorder check pass with the locked dependency set.

Real acceptance artifacts are under
`../belltower-research-20261020/experiments/portable-task-20261029/verified/`:

- Codex: 3 sessions, 506,545 source bytes, 251,852-byte archive. The interval
  task's three rubric groups pass; starter controls fail and reference controls
  pass. Nine copied parent events are marked in the implementation child.
- Claude: 3 sessions, 378,623 source bytes, 169,396-byte archive. The saved CSV
  analysis code passes all three current v3 rubric groups (the original run was
  recorded as v1); controls behave as expected. All three transcript lifecycle
  states remain unknown because no supported terminal record was observed.
- Both complete tasks preserve every original byte and produce identical ZIP
  bytes after import/repack. Six interrupted snapshots cut from the real sources
  preserve partial bytes through import and remain explicitly incomplete.

The acceptance script reuses previously captured real coding runs and reruns
independent checks on saved candidate artifacts; it does not claim new model
executions. The webapp integration contract and operational limits are documented
in `docs/subsystems/portable-task-contract.md`.
