# Native evaluations

`belltower eval` runs versioned tasks through the normal Belltower server and
freezes each session as a portable bundle. `bt-eval` owns task definitions,
trial matrices, workspaces and assessments; runtime and persistence remain in
their existing crates. No external agent CLI or hosted evaluation service is used.

## Run a task

Start a local server with an explicit database, then run:

```sh
bt-server --host 127.0.0.1 --port 8080 --database /absolute/path/evals.sqlite
belltower eval run examples/evals/exact-answer.json \
  --server http://127.0.0.1:8080 --database /absolute/path/evals.sqlite \
  --out /absolute/path/arithmetic-run \
  --target ollama:qwen3.5:latest --target ollama:llama3.2:latest \
  --seeds 11,12 --repeats 2
```

Use connection IDs configured on that server. Targets are `connection:model`;
model names may contain colons. This creates eight independent trials, each with
a fresh session and workspace. The example has a known answer of 372. The second
example, `examples/evals/file-task.json`, checks an actual output file and answer.

The first release requires the local server's database path and filesystem. It
verifies the created session exists there before dispatch. It runs trials
sequentially, with a per-turn timeout (default 240 seconds), and limits a run to
1024 trials. Each task has 1–100 criteria. This is a local research workflow, not a
distributed scheduler or an OS sandbox. Tool-enabled tasks use recorded automatic
approval policy. The task's inline fixtures are the workspace inputs; global and
project instruction files are disabled so they do not introduce hidden task inputs.

A task's version-1 JSON contains:

- `id`, `prompt`, and `rubric` (unique criterion `id`, `description`, `max_score`).
- Optional `files`: relative path → initial UTF-8 content.
- Optional `artifacts`: output paths to freeze; missing/unsafe/unreadable files
  are recorded explicitly. Symlinks and path traversal are rejected.
- Optional `tools`: false by default. True enables native standard tools and any MCP tools configured on that server.
  Use a dedicated server/configuration for controlled comparisons.
- Optional criterion `check`: `answer_equals` or `file_equals`, with `expected`.
  File checks must name a selected artifact. Checks use exact bytes/text; they
  do not silently trim whitespace. Other criteria are assessed by agents/humans.
- A `command` check has `command` and `timeout_seconds` (1–300, also limited by
  the server's shell timeout). Exit zero passes; a nonzero test exit fails.
  Missing executables, timeout, cancellation or missing terminal evidence are
  inconclusive and have no check score.
- Optional `verification_files`: evaluator-owned UTF-8 test fixtures. They must
  have paths distinct from task inputs and selected artifacts. They are omitted
  from the runner workspace. Each check gets a fresh reconstruction of task
  inputs plus captured outputs and these fixtures. Missing selected outputs stay
  missing rather than falling back to starter code. No mutable runner files or
  runner-modified tests are used for verification.

Command checks run through the native server's operator shell API after the
self-assessment, without inference. The native shell opens the reconstructed check
directory before running the rubric command. Use syntax for the host shell,
POSIX sh on Unix or cmd.exe on Windows. The frozen evidence includes
stdout/stderr, exit status, truncation/timeout flags and the canonical terminal
event ID. A controller interruption recovers the committed result with its
original disposition and marks checks without terminal evidence inconclusive.
Recovery never reruns an interrupted check. Commands and submitted code execute locally;
task definitions must be trusted. This reconstruction is not an OS sandbox.

The coding examples in `examples/evals/coding/` repair interval normalization and
a CSV aggregation CLI. Each has three executable rubric criteria. Reference
solutions live outside runner inputs. `scripts/coding_eval_acceptance.py` validates
the test groups against the reference and broken starter before running the model
matrix. The CSV validation group also has a valid-input control and is tested
against an implementation that rejects every input, avoiding vacuous credit for
blanket failure. It preserves failed attempts, supports `--resume`, and generates a review
report. Use `--oracles-only --out /absolute/path/validation` to validate the task
tests without inference. Select a subset with `--tasks intervals`, choose runners
with `--models`, and choose independent assessors with `--grader-models`.

The runner sees criterion descriptions and score bounds before acting and is
asked to check its work. Evaluator commands and fixture implementation are excluded
from runner and self-assessment prompts; the frozen evidence retains them. A second
turn gives that same runner its captured answer and asks for a structured
self-assessment. The task answer and selected output files are
captured before this second turn, so the self-assessment JSON cannot replace it.
Invalid or absent self-assessment is preserved as an error, never a passing score.
If the self-check changes selected outputs, its score is invalidated and the
original task outputs remain frozen.
The task answer comes only from the last task message when it is an assistant
answer without a tool call. A reasoning-only ending or an unfinished tool exchange
has no final answer; earlier progress commentary is never promoted. Historical
snapshots with the older extraction behavior stay unchanged: comparison/report
show an answer warning and derive `task_answer` from the frozen transcript.
Answer checks and graders use that derived answer alongside the original evidence.

## Seeds and evidence

An explicit `provider = "ollama"` connection supports the documented OpenAI chat
`seed` field. The built-in `ollama` connection points to localhost:11434. Existing
`openai-compatible` connections remain conservative: compatibility alone does not
prove seed support. Other profiles, including Kimi K3, omit requested seeds and
record why. Every trial records requested/effective seeds separately; unsupported
seed slots still produce independent repetitions. Equal seeds do not guarantee
identical results. See [Ollama's API contract](https://docs.ollama.com/api/openai-compatibility).

Execution policy is serialized as the typed `belltower.execution` attribute on
`SessionStarted`. Creation commits the session, initial settings, branch and
configured start event atomically. Missing attributes retain legacy defaults.
The client verifies recorded policy before dispatch and rejects older servers
that silently ignore it. The runtime reloads policy on restart; seeds enter logical request manifests and
raw wire evidence, while tools-disabled sessions use an empty registry. A later
model/provider change that cannot honor an existing seed fails explicitly.

Each trial directory contains `intent.json`, a workspace, and a `frozen/` directory:

- `snapshot.json`: snapshot identity, portable bundle hash and evidence hash.
- `evidence.json`: task/rubric, model/seed selection, outcome, messages, output
  artifacts and runner self-assessment.
- `trace.bt/`: canonical events, exact raw provider evidence and the evidence
  attachment. This is compatible with `belltower session validate/import/export`.

Freeze stages the complete artifact then promotes it once. Assessment commands
verify the bundle and evidence hashes before use. Default portable re-export now
preserves imported attachment bytes and metadata; supplying new export attachments
selects a replacement attachment set. The live session may later gain grader
lineage events, but its already frozen snapshot does not change.

## Grade and review

```sh
belltower eval compare /absolute/path/arithmetic-run
belltower eval inspect /absolute/path/arithmetic-run TRIAL_ID
belltower eval grade /absolute/path/arithmetic-run TRIAL_ID \
  --target ollama:qwen3.5:latest \
  --server http://127.0.0.1:8080 --database /absolute/path/evals.sqlite
```

A grader is a native child session of the runner. It gets the task rubric and
frozen evidence, has no tools, and loads no instruction files. Prior self-check scores and the self-check turn are excluded from the grader
packet, so the grader assesses the task attempt independently. A successful grade requires a
model request containing the complete admitted input with the same message ID,
verified participant label and evidence. A partial packet or a copy under another
message ID cannot satisfy this check. Its complete trace
is frozen separately and referenced by the assessment. Multiple graders may score
the same snapshot with different models, within the existing limit of eight
child sessions per workflow. Scores must cover every criterion exactly
once, use integers within bounds, and give reasons plus an overall summary.
Malformed responses and failed grader executions remain unsuccessful assessments.
Plain JSON and a single fenced JSON grade with surrounding explanation or
language-tagged code examples are accepted. Competing grade blocks and unclosed
fences are rejected. The complete original reply
remains in the grader trace. Parsing changes never rewrite existing assessments.
Grade templates use unfilled scores and reasons. New grades that copy the old
template instruction as their evidence are rejected; historical copies remain
unchanged and carry an assessment-quality warning in comparison and reports.
A score is also rejected if the recorded provider request did not contain the
complete evidence prompt (for example, after context truncation).
Grader instructions distinguish reasoning from final answers and define exact
checks literally, including whitespace and punctuation. Grader judgments are
model output, not ground truth.
For executable criteria, graders also receive recorded check results. These tests
are evidence of the specified cases, not proof of correctness for every input.

`inspect` shows the answer, selected files, rubric and trace location, then prints
a review template with unfilled scores. Use `--json` for the complete frozen
messages and metadata. Fill the template after inspecting the evidence, then:

```sh
belltower eval review /absolute/path/arithmetic-run TRIAL_ID \
  --snapshot sha256:HASH_FROM_INSPECT --reviewer 'Reviewer name' \
  --scores /absolute/path/review.json
```

Human review is an explicit local operator action; the reviewer name is an
operator assertion. Self-checks and grader output never create human records.
Reviews append new files without overwriting prior judgments. The supplied hash
prevents accidentally reviewing a different snapshot. `compare --json` exposes
all criterion scores, grader errors, and pending human review. The table keeps
checks, self-scores, grader scores and human reviews separate. It does not collapse
them into a misleading single ranking. Disagreements with exact checks are flagged
for review without overwriting either judgment.

Generate an offline review page for one or more runs:

```sh
belltower eval report /absolute/path/interval-run /absolute/path/csv-run \
  --out /absolute/path/review.html
```

The page puts disagreements and incomplete assessments first, with criterion
scores, terminal test output, starter/captured code, runner and grader transcripts,
canonical event/manifest links, and snapshot-bound human review templates and
commands. Canonical events retain partial provider streams even when no final
assistant message was committed.
Reasoning is explicitly labeled. Evidence is HTML-escaped; the report requires no
server, scripts or network assets and never submits a review. It is a static view:
regenerate after new grades or human reviews. Keep the source bundles in place for
local manifest links; transcripts and displayed evidence are embedded in the page.

## Interrupted work

```sh
belltower eval recover /absolute/path/arithmetic-run \
  --server http://127.0.0.1:8080 --database /absolute/path/evals.sqlite
```

Recovery cancels and settles identified interrupted trials before freezing them;
it never silently replays a partially executed task. Unstarted trials continue.
Pass `--freeze-only` to preserve existing attempts while leaving unstarted trials
untouched, for example when stopping an experiment after discovering a harness bug.
If a create-session response was lost, recovery finds the unique session by its
trial identity. A crash before any session was created remains visibly unexecuted;
start a new run to retry it. Unfrozen failures remain in comparison output, with
`failure.json` explaining the problem. A run lock prevents competing CLI writers.
Recovery also cancels and freezes interrupted grader attempts, recording an
unsuccessful assessment without repeating inference or accepting a partial score.
Retry grading creates a distinct assessment attempt rather than overwriting one.

Evaluation event reads use the client's bounded `all_session_events` helper.
The underlying endpoint returns 500 events per page; its `last_seq_id` is the
session head, whereas pagination advances from the last event actually received.
Missing or non-advancing pages fail explicitly instead of dropping late evidence.

Task definitions and individual output files are limited to 1 MB. Grader evidence
packets larger than 1 MB are rejected explicitly and remain available for manual
review. There is no silent truncation. Large repositories, binary artifact capture,
distributed execution, review authentication, and statistical model leaderboards
are outside this first slice.
