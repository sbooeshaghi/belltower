# Native trials and rubric review

Task → independent trial session → frozen portable bundle → assessments.

`bt-eval` owns versioned task/rubric definitions, bounded local trial matrices,
workspace fixtures, immutable snapshot references, and append-only assessments.
It executes through `bt-client` and the normal server/runtime. `bt-session`
remains the sole trace/export owner. The launcher exposes `belltower eval`.
This first slice runs against a local server and its explicitly supplied database.
It does not introduce a scheduler, hosted service, or external agent executable.

Each task contains its prompt, inline workspace fixtures, selected output files,
and rubric criteria with integer maxima and optional exact outcome checks.
Trials never share workspaces. The runner receives the rubric, completes the task,
then checks its own outcome against that rubric in a separately identified turn.
The task and selected outputs are included in the portable trace bundle.
Failed and interrupted executions remain visible and can be frozen after settling.
An interrupted controller leaves durable trial intent/session identity for recovery.

Execution options are immutable session-start metadata: an optional sampling seed
and whether tools are available. A typed `belltower.execution` attribute on the
canonical SessionStarted event survives restart and portable export/import. A
missing attribute means legacy defaults. Tools-disabled sessions use an empty
registry, including when a model fabricates a tool call. Seed capabilities are
centralized in bt-core, validated again at runtime, and recorded in logical and
wire requests. Requested and effective seeds are distinct; unsupported values
are explicitly omitted. Seeds never promise deterministic results.

Grader agents are independent native sessions owned by the evaluation workflow,
linked to the exact trial snapshot in their initial prompt and assessment record.
They receive a bounded frozen evidence packet and the same rubric, with tools
disabled. Runner self-checks, deterministic checks, grader judgments, and human
reviews are separate actors; none silently replaces another. Grade JSON must
cover every rubric criterion exactly once, stay within score bounds, and provide
reasons. Invalid model output is retained as an unsuccessful assessment attempt.

Human review is local: inspect the trace/evidence, write a review JSON, and append
it against the snapshot hash. Comparison includes all trials and all assessments,
including failures and unreviewed trials; it never mixes different actor types
into an unexplained average. Bundle verification precedes grading/review/compare.
Changing task/rubric/evidence invalidates the reference rather than moving scores.

Exit checks: isolated repeats/model selections; seed translation and unsupported
omission; tools-disabled enforcement; failure/recovery and immutable snapshots;
export/import hash stability; rubric/score validation and actor separation;
live known-outcome trials plus native self-checks and grader sessions.

Implementation finding: portable import currently drops attached artifacts. This
slice also preserves imported bundle attachment bytes and metadata transactionally
with the imported trace, and reuses them on default re-export. Explicit new export
attachments replace that imported attachment selection. Trial bundles must pass
import/re-export hash checks with their task and outcome evidence attached.

## Implemented and verified

The native CLI exposes run, recover, inspect, grade, review and compare. Graders
are actual native child sessions. Runtime creation commits execution policy with
the initial session event; clients verify that policy before dispatch. Grade
acceptance also checks that the full evidence prompt reached a recorded model
request. Self-check turns and scores are excluded from the grader's task packet.
Task outputs are captured before self-check, and mutation during self-check
invalidates that self-score. Exact checks and judgments remain separate, with
score disagreements surfaced explicitly for review.

The full workspace regression run passed 733 tests (2 pre-existing ignored tests).
Native process acceptance covers model/seed matrices, fresh workspaces, explicit
unsupported-seed omission, raw request seed capture, self-checks, child graders,
a forbidden grader tool call, stale review rejection, a disconnected provider,
killed runner and grader controllers, recovery without replay, and portable
import/re-export with attached evidence. Synthetic human reviews occur only in
fixture tests; real model runs remain pending human review.

Execution evidence is retained outside the source checkout under
`../belltower-research-20261020/experiments/native-eval-final/` and
`../belltower-research-20261020/experiments/native-eval-live-1/`. The live experiment
uses installed Qwen 3.5 and Llama 3.2 through the native Ollama adapter, seeds 11
and 12, exact arithmetic and file-output checks, and native Qwen grader children.
These are acceptance tasks, not a statistically meaningful model ranking.

The fixture matrix passed 12 trials (three targets, two seeds, two repetitions).
Six live trials produced two complete exact-check passes: Qwen answered the
arithmetic task exactly for both seeds. Llama computed the right number but added
text; the file tasks missed the required final answer, and one also omitted the
file's trailing newline. Model graders over-scored both Llama answers, and one
file grader returned malformed score JSON. Those judgments and failures remain
visible alongside the exact checks rather than being rewritten as successes.
All six runner bundles retained identical hashes through import and re-export.
A single follow-up grader using explicit exact-match guidance correctly scored
one failed Llama trial as zero. Its separate assessment and trace are retained
alongside the original incorrect grade; no runner trial or judgment was replaced.
