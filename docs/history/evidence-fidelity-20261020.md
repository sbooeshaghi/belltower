# Native evidence fidelity

This implementation follows the findings in `native-trace-evaluation-review-20261020.md`.
The native Rust runtime continues to own model calls, tools, recording, and recovery.

## Contract

- Capture effective HTTP request bodies before sending, without authentication headers.
- Capture response transport bytes before parsing, including malformed and incomplete SSE.
  Evidence uses tagged JSON in the existing raw store; normalized deltas remain separate.
  No response evidence is manufactured by serializing parsed JSON as if it were original bytes.
- Decode SSE only after assembling complete byte sequences. Preserve whitespace and CRLF.
- Require provider terminal evidence. Preserve token-limit termination; never execute tools
  from an incomplete response. Distinguish unavailable usage from provider-reported zero.
- Record summarization request/chunks as they happen, including failures and cancellation.
  Deterministic fallback must not erase the failed model attempt.
- Legacy compaction identity must derive from stable event identity, never a random default.
- Kimi is a direct HTTP provider profile, independent of connection names. Support K3 text,
  exposed reasoning, tool continuation, low/high/max effort, and completion-token budgets.
  Vision and provider seed controls are outside this slice.

Existing raw-chunk transactions, event ordering, bundle content addressing, and atomic import
remain the storage boundary. Existing evidence remains readable; new optional evidence metadata
must not rewrite legacy bundle hashes. Usage with no historical availability metadata remains
explicitly legacy/unknown. Process restart recovery does not imply power-loss durability under
SQLite synchronous=NORMAL.

## Acceptance

Tests cover every Unicode byte split, multiline/CRLF framing, malformed JSON, premature EOF,
provider terminal reasons, request/reasoning translation, and missing versus reported usage.
Runtime tests cover partial failures and cancellation, including compaction. Bundle round trips
must preserve evidence and hashes for successful and interrupted sessions. Run fresh native
binaries on known-outcome local prompts (exact answer, file creation, and tested code repair).
No Kimi credential is available: Kimi conformance is fixture-tested, not claimed live-verified.

The external evaluation runner must compile against the current client and identify automated
approval decisions as policy decisions, not human decisions. Trial scheduling, human review,
large-corpus export scaling, and redaction policy remain separate milestones.

## Verified outcome

Implemented and checked on 2026-10-20. Belltower still owns the native HTTP/model/tool loop.
The shared transport adds no external agent dependency. Full logical requests and effective
HTTP bodies are distinct evidence; received bytes are archived once before normalization.

- Full workspace: **724 passed, 0 failed, 2 ignored**, 42 test binaries/doc-test groups; no warnings.
  The two pre-existing ignores require live Phoenix credentials or cover continuous-export scaling.
- Formatting, crate boundaries, file-size lint, and distribution preflight passed.
- Kimi fixtures cover renamed connections, low/high/max, reasoning with multiple tool results,
  request serialization round trips, malformed/truncated streams, HTTP failure, token limits,
  and measured zero usage. No live Kimi claim is made without a credential.
- Compaction tests preserve partial evidence on failure and cancellation through restart and
  bundle round trips. Native process acceptance independently covers disconnect, malformed JSON,
  and SIGKILL during streaming: exact received bytes survive, every call closes, no call reruns,
  and all three bundle hashes survive export/import/re-export.
- Fresh local Qwen 3.5 prompts, each restarted before assertions: **3/4 task checks passed**.
  Exact text, Unicode, and Python repair (three unit tests) passed. File creation produced the
  exact requested bytes, but the model emitted no final answer. Its last raw response contains
  103 reasoning characters, no answer content, and a `stop` marker: this is a retained model
  failure, not missing transcript text. The failed result was not discarded or relabeled.
- Those four live sessions contain **1,501 events, 459 raw records, and 11 completions**.
  Every completion has reported usage; every request snapshot is present; raw references are
  complete and unique. All four session bundle hashes survive import/re-export. Automated
  approvals are policy decisions, not human labels.

Evidence retained outside the source repository:

- Workspace test log (`evidence/fidelity-bt-tests-complete.log`)
- Native failure acceptance (`experiments/fidelity-native-failures-final/report.json`)
- Live prompt report (`experiments/fidelity-live-runs/1792532992-69870000/report.json`)
- Reconstructed response and bundle analysis (`experiments/fidelity-live-runs/1792532992-69870000/fidelity-analysis.json`)

The sibling `belltower-evals` runner now supplies the current session-creation field and labels
its decisions as evaluation policy. Its `tasks/native_evidence.json` makes the live checks
repeatable. The standalone failure test is `scripts/evidence_acceptance.py` in this repository.

Remaining scope is deliberate: live Kimi acceptance, image/video messages, trial/seed scheduling,
human review, redaction/export scaling, and stronger power-loss durability are separate work.
