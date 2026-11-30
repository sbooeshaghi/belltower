# Coding evaluation acceptance and review

## Outcome

Exercise realistic code changes against evaluator-owned executable tests, compare
multiple native models and seeds, and make disagreements easy to inspect without
conflating model judgments with observed test results.

## Ownership and invariants

- `bt-eval` owns task test fixtures, captured-output reconstruction, check results,
  and derived review reports. Execution still goes through `bt-client` and the
  server's canonical operator shell path; no second agent or subprocess runtime.
- The live pilot exposed event pagination: `/events` returns at most 500 records,
  while `last_seq_id` describes the session head, not the page cursor. Add a
  bounded `bt-client` all-events read using each page's final event sequence and
  the first response's head as the boundary. Evaluation evidence lookup must use
  that helper. Retain the pilot's unknown check records and canonical test results
  unchanged; run the corrected experiment separately.
- Add an optional `verification_files` task field and a `command` criterion check
  with an explicit timeout. These are trusted task-author inputs. Test fixtures
  are omitted from the runner workspace and written after the task into a fresh
  reconstruction of its captured files. This is isolation of evidence, not an OS
  security sandbox. Arbitrary submitted tasks are not safe to execute blindly.
- Capture outputs before self-check. Run checks against those captured outputs,
  never mutable live files. Each command gets its own fresh reconstruction.
- The check-interruption acceptance test exposed operator shell lifetime coupling
  to the HTTP request. Once a tool request is committed, a server-owned bounded
  task must finish execution and persist its terminal even if the client
  disconnects. This belongs in the existing operator route, not a new executor.
- Retain command, terminal tool event reference, stdout/stderr, exit code, timeout
  and execution errors in frozen evidence. Missing/interrupted checks are unknown,
  never passing or silently replayed. Existing version-1 snapshots must still
  validate byte-for-byte through omitted defaults for new fields.
- Graders see the check evidence as well as the code. Self-checks remain independent
  of evaluator test outcomes. Grade conflicts remain visible; no scores rewritten.
- `recover --freeze-only` closes existing attempts without dispatching unstarted
  trials. This permits retaining a stopped pilot when a harness defect is found.
- Final task-answer extraction uses only the final assistant message. Historical
  snapshots with earlier progress text retain their bytes; derived comparison and
  grader packets carry an explicit answer audit. Reports expose the discrepancy.
- Solver/self-check prompts expose criterion descriptions and score bounds;
  evaluator commands and fixture implementation stay in frozen task evidence.
  Grade templates have unfilled values. Copied old template instructions are
  rejected for new assessments and flagged in historical assessments.
- Accept a single fenced JSON grade with surrounding explanation and explicitly
  language-tagged code examples, rejecting competing grade blocks and invalid
  schemas. The first live independent grader
  emitted valid scores in this form. Keep the full response in its trace and
  preserve the previously recorded parsing failure without rewriting it.
- Provide a native static HTML review report with a disagreement-first queue,
  rubric/check/grade details, captured code, readable runner/grader transcripts,
  bundle links and snapshot-bound human-review instructions. Escape all evidence;
  no server, network assets, or automatic human approvals.

## Experiments and exit checks

- Two Python coding tasks: interval normalization and a CSV aggregation CLI.
  Rubrics cover normal behavior, edge cases, and input validation. Validate trusted
  tests against both a known-correct solution and the deliberately broken starter.
- Run two installed models with seeds 11 and 12 (eight runner trials), then native
  graders using both models. Preserve every failure and malformed assessment.
- Investigate criterion-level false positives/negatives and missing evidence.
  Change grader/review behavior only for demonstrated or tested defects.
- Test pass/fail/timeout/unavailable command semantics, fixture protection,
  recovery, backward snapshot compatibility, report escaping, and canonical event
  references. Run affected Rust suites and native process acceptance; verify live
  bundle roundtrips and inspect the generated review report.

## Findings during implementation

The initial CSV pilot contained 2,532 events; its successful check terminals were
beyond the first API page. The corrected native fixture exercises a terminal at
ordinal 1,262 and verifies it through import/re-export. Killing a check controller
also exposed HTTP-lifetime coupling; server-owned execution now retains the
terminal without replay.

The original CSV suite missed quoted multiline fields and whitespace around
amounts/headers. Version 2 adds those cases. Its all-negative validation group
then gave credit to an implementation that rejected every input because of a
closed-file bug. Version 3 adds a valid-input control and is tested against a
blanket-rejection mutant as well as the reference and starter. Earlier runs keep
their original task versions and test outcomes.

The live matrix also exposed progress text being used as a final answer after a
reasoning-only ending, and self-assessments that echoed template instructions as
evidence. Both have focused regressions and explicit historical review warnings.

The first independent grader returned a valid fenced grade after prose. Its
original parse error stays recorded; subsequent parsing accepts one explicit
JSON grade block and rejects competing grades. A later response also included a
Python code example; language tags now distinguish that example from its grade.
Native acceptance exercises
this response form. Another grader matched all CSV criterion scores but falsely
claimed trailing-space amounts were accepted. A probe of the captured code
confirmed exit 2 with no stdout. Score agreement alone does not establish that a
grader's explanation is correct.

The GPT-OSS 20B follow-up uses the same interval rubric and seeds with the revised
runner prompts. Seed 11 completed and passed all test groups. Seed 12 made an
incomplete literal replacement that left invalid Python; its next provider stream
ended without a finish reason or `[DONE]`. Reconstructing the recorded HTTP bytes
confirmed the missing terminal markers. Belltower retained the partial trace and
failed output as a provider failure instead of inferring successful completion.
These exploratory experiments are not a controlled performance benchmark or a
model leaderboard.

## Completed acceptance

- Ten coding trials across Qwen 3.5, Llama 3.2 and GPT-OSS 20B, with requested and
  effective seeds 11 and 12 verified in the recorded requests. The initial matrix
  covers both tasks; the GPT-OSS follow-up covers intervals.
- Twenty-two independent grader attempts: ten valid grades and twelve recorded
  failures. Llama's one valid grade over-scored two failed interval criteria;
  Qwen and GPT-OSS valid criterion scores matched the recorded tests. A correct
  Qwen score still contained the false trailing-space explanation noted above.
- All ten runner and twenty-two grader bundles retained their hashes through
  import/re-export. Human review remains pending; no live human labels were
  fabricated. The stopped pilot remains separate and unchanged.
- The workspace suite passed 743 tests with two existing ignored tests. Native
  process acceptance covers long traces, disconnects, controller interruption,
  inconclusive checks, protected fixtures, grade formatting and portable bundles.
  Final report-link changes also passed the affected `bt-eval` tests.
- Reports expose committed messages and link directly to canonical events for
  partial streams, along with captured code, test output, grader input/output,
  and snapshot-bound human review commands. Experiment evidence is retained in
  the workspace sibling `belltower-research-20261020`.
