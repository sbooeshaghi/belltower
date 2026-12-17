# Standalone native session recorder

Date: 2026-10-29. Scope: initial Codex and Claude file attachment.

## Outcome and boundaries

Ship `bt-record`, a separate native binary in `bt-recorder`, using `bt-core`
and `bt-session` directly. This is an offline evidence recorder, not another
agent execution host; the harness HTTP/SSE execution boundary is unchanged.
All durable session/raw evidence and portable import/export continue through
bt-session. No second database schema, model execution, or provider credentials.

Attachment is observational. Original JSONL bytes are primary. Codex/Claude
adapters derive a timeline from the observed source; they never invent missing
requests, reasoning, token totals, tool success, or completion boundaries.
Unknown, malformed, and unterminated records remain visible and exportable.
No guessed branch/turn lifecycle is admitted into the executable runtime.
Foreign branch/parent ids are displayed as provenance, not native runnable
ownership. Native resumable foreign-session handoff remains separate work.

## Task capture extension

`attach --children [--search-root DIR]` captures the root and recursively discovers
Codex descendants from recorded parent thread IDs, or Claude sidecars from their
session/agent IDs and the harness sidecar layout. Follow repeats discovery so late
children are captured. Unrelated sessions and symlinks are excluded. Discovery is
bounded and reports missing referenced children rather than claiming completeness.

`inspect/view/share/export --children` uses only already captured evidence. A task
is a derived graph, never an executable Belltower lineage. Every member retains
its own native session bundle. A task package freezes the graph, member shares,
and a linked offline review index under a closed-inventory snapshot digest.
Import validates all members and graph first, then imports idempotently per
session; interruption can leave a valid subset and retry completes the import.
No new schema, runtime, external service or model SDK is added. Per-session
redaction stays supported; task redaction is explicitly rejected until cross-
session derivation can preserve relationship provenance coherently.

Exit tests cover both harnesses, nested and late children, unrelated/duplicate
identities, missing children, partial writes and recorder restart, task integrity,
source-free export/import, and real delegated coding tasks with immutable rubric
checks run independently of the model's own success claims.

## Durable contract

A session.started event stores versioned `belltower.recorder.source` attributes.
Raw chunks and their raw_chunk.persisted events commit together in bt-session.
Each capture carries a contiguous source byte range and SHA-256. The cursor is
reconstructed from this evidence, not a separately written cursor file.
Captures use a compare-and-append boundary against the previous session head.
A recorder database uses SQLite FULL synchronization; no acknowledged capture
relies on an in-memory queue. Collector receipts report committed bytes.

Repeat attachment to the same canonical path is idempotent. Read and verify the
already-captured prefix before accepting additional bytes. Truncation or changed
prefix rejects without losing history. Bound reads to a source size observed at
open; a later invocation catches new writes. A process killed during ingestion
can resume; complete transactions survive, unfinished ones roll back. Empty
files require an explicit format. Partial JSONL records are preserved immediately
and only parsed as complete when valid; the viewer marks incomplete tails.

## Scope clarification

The user confirmed the target is trace logging relevant to capturing, reviewing
and sharing an agent session. ML metrics/sweeps and command wrappers are excluded.

## Interface and sharing

`bt-record --db <sqlite> attach <file> [--format auto|codex|claude] [--follow]`
`bt-record --db <sqlite> list`
`bt-record --db <sqlite> view <session> --out <html>`
`bt-record --db <sqlite> export <session> --out <bundle.bt>`
`bt-record --db <sqlite> share <session> --out <directory> [--redact-secrets]`
`bt-record --db <sqlite> import <bundle-or-share-directory>`
`bt-record verify <bundle-or-share-directory>`

Views are offline HTML with escaped content and no external assets. Show source
coverage, messages/reasoning/tools, original linkage and usage records, incomplete
calls, and unknown/raw records. Sharing creates a local directory containing a
standard trace.bt, index.html, and a versioned checksum manifest. Its snapshot
hash covers the whole file inventory including the bundle manifest and HTML,
closing the existing bundle-hash metadata gap without changing bundle v1.
Checksums establish integrity, not producer authenticity. Import validates before
an atomic bt-session import. Publication is never implicit. Full-evidence packages
are explicitly unredacted by default. Optional common-secret scrubbing creates a
separately identified derivative with original session/hash and policy provenance,
without changing originals. It does not promise removal of all sensitive data.

Stage complete exports/shares beside their destination and rename only when
validated. Reject existing destinations. Do not bundle SQLite WAL files or source
paths as links: the actual evidence travels in the portable bundle.

## Acceptance

- Codex and Claude fixtures with known messages, tool calls/results, reasoning,
  usage, unknown records, invalid bytes, partial writes and multiline content.
- Exact captured byte equality, repeat attach, restart and growing-file resume.
- Concurrent/stale capture rejected; source mutation/truncation rejected.
- SIGKILL during follow, resume, and export/import with no source file present.
- Native bundle roundtrip and complete share identity, including altered manifest,
  altered HTML, missing/extra files and path traversal rejection.
- Escaping and offline review links/downloads, no accidental active trace markup.
- Fresh binary smoke tests against local sessions, retaining evidence locally.
- Redacted derivative roundtrip, original immutability, and transformation lineage.

## Task acceptance results (2026-10-29)

Two real delegated coding runs completed: Codex fixed interval merging and Claude
fixed the CSV summary CLI. Each produced a root, implementation child and review
child. All three rubric groups passed for each candidate under the independent
checked-in verifier; starter implementations failed and reference implementations
passed. The harnesses did not modify the verifier or rubric. Every session's bytes
and each complete task snapshot survived import and re-export unchanged.

The real runs exposed a portability bug: database-local event sequence numbers
cannot participate in task identity because member import order can change them.
Task manifests now bind stable session IDs, source hashes and relationships;
regression tests import children before parents into a nonempty database.
Codex's named-task spawn results also required missing-child detection alongside
UUID results. Claude's initial expired-login failure was retained, then the live
run succeeded after the user refreshed authentication.

Recorder tests: 24 passed, including process-killed task following, late/nested and
partial children, ambiguity/cycle rejection, conflicting/fabricated graph imports,
and source-free task roundtrips. Scoped clippy, build, crate-boundary and file-size
checks passed. HTML links/anchors and CSP hashes were checked; browser visual
inspection was unavailable because the browser tool blocked local file URLs.
These runs validate the workflow and specified tasks, not general model quality.
