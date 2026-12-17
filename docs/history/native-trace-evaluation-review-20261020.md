# Belltower native harness and evaluation architecture review

Review date: 20 October 2026. Belltower revision: `364f50996fa16f3ecafaf9af802046364c451821`.

## Recommendation

Continue Belltower for one bounded milestone: make a native session a trustworthy, portable unit of experimentation, then demonstrate repeated trials, offline scoring, and human review against that unit. Preserve its own model and tool execution loop. Make external evaluation systems optional consumers of its artifacts.

Do not fund an open-ended attempt to match every coding agent feature. If the intended product is simply “run existing agents on tasks, inspect their transcripts, and score them,” adopt Harbor or Inspect with an existing harness. That workflow already exists. Belltower earns continued development only if owning the execution-to-evidence boundary, native deployment, and a stable research artifact is itself important.

The current code is a credible foundation, but it does not yet deliver the complete research workflow. Its main risk is evidence fidelity, followed by experiment identity and environment isolation. A polished interface would not resolve those risks.

“Native and standalone” here means Belltower directly calls model APIs, owns tools and orchestration, stores its sessions locally, and can run, export, inspect, and score without launching Codex or Claude Code or requiring an observability service. The existing Rust distribution is useful. Independence does not require rewriting benchmark environments, training algorithms, or every review interface in Rust.

## Scope and reproducibility

Twenty upstream repositories were shallow-cloned into `belltower-research-20261020/repos`. Exact commits, origin URLs, commit dates, file counts, and root license declarations are in sources.json (`sources.json`). These are snapshots of current development branches, not a claim about every released version. Inspect Scout was checked out with LFS filters disabled; large LFS assets remain pointers, and its source is available.

The comparison follows the relevant source paths: persistence and publication ordering, model and tool lifecycles, compaction, session lineage, evaluation records, annotations, and training boundaries. It is an architecture review, not a security audit of every file. Runtime experiments exercise Belltower; the upstream projects were not all installed or benchmarked. Source references below resolve to the pinned checkouts. A generated source evidence index (`source-evidence.json`) supplies exact upstream permalinks for the inspected files.

## What changed since the original architectural discussion

Several claims in `docs/human_notes/belltower_general_architecture_discussion_20260330.md` should no longer guide decisions:

- **Session history is not unique to Belltower.** Pi has a session tree; Hermes has persistent message and reasoning records; Kimi Code has branch journals; OpenHands has a lineage-aware event log.
- **Commit before publication is not unique either.** Pi Durable commits before publishing state. Current OpenCode atomically commits durable events and their projections before notifying subscribers.
- **Codex compaction does not imply destruction of all historical evidence.** Its rollout policy preserves response items, compaction records, turn context, and other executive markers. Model-visible history and persisted history are different things.
- **Codex is not inherently unavailable for Kimi.** Moonshot documents a direct Kimi Responses API connection. Its current open-source CLI is Apache-2.0 licensed; coupling and maintenance cost are architectural questions, not an absolute prohibition on reuse.
- **Training and evaluation traces are already first-class elsewhere.** Harbor has ATIF trajectories, Inspect has sample runs and event logs, and Verifiers explicitly models trace graphs and model calls.

These corrections weaken the exclusivity claim. They do not make Belltower's existing work worthless.

## Comparison of the execution systems

| System | Relevant architecture | What to learn | Fit as a replacement |
|---|---|---|---|
| Belltower | Pure agent loop; Rust runtime; SQLite events and projections; transactional raw/structured chunk writes; HTTP/SSE clients; hashed session bundles | Keep execution and evidence in one owned system | Closest to the desired existing product, with significant fidelity and evaluation work remaining |
| Codex | Rust runtime; typed response and operational events; queued rollout recorder with flush acknowledgement; persisted history policy; app-server and exec consumers | Mature tool execution, approvals, explicit history policies, recovery tests, separate model context and history | Strong operational harness and comparison baseline; adopting its research storage contract requires adaptation |
| Pi and Pi Durable | Pi session-tree JSONL; Durable immutable entries plus transactional documents and checkpointed tasks; memory/SQLite/JSONL backends | Small interfaces, storage conformance suite, explicit recovery policies, pinned request choices | Strongest smaller foundation to adopt if maintaining Belltower's Rust core is not worthwhile; Durable API is explicitly experimental |
| OpenCode | Effect/TypeScript core; SQLite durable event bus, transactional projections, typed schema, execution claims and recovery | Versioned events, replay ownership, durable versus ephemeral event classification | Serious full-product alternative; large scope and a different implementation stack |
| Kimi Code | TypeScript agent core; provider layer; per-agent transcripts; branch journals, append logs, blobs, exports | Provider-specific reasoning replay, tool-ID normalization, multimodal handling, context versus display separation | Strong Kimi baseline; not necessary as a subprocess dependency for Belltower |
| Hermes | Python agent with SQLite sessions/messages, explicit reasoning fields, compression lineage and import/export | Store provider-native replay material and durable identities; distinguish archival rows from display views | Good personal-agent alternative; broad application scope is not a smaller research kernel |
| OpenHands SDK | Python SDK with local/remote conversations, workspace abstraction, event log and state; separate streaming callbacks | Separate execution environment from control plane; persist before external callbacks; validate lineage | Strong option for sandboxed coding evaluations; richer runtime stack than Belltower's native core |
| LangGraph | Graph state checkpoints, channel versions, parent checkpoints, pending writes, explicit durability modes | Durable workflows, interrupts, replay boundaries, checkpoint namespaces | Useful if the product is graph orchestration; checkpoints alone do not constitute complete provider evidence |
| Deep Agents | Agent middleware on LangGraph; filesystem backends, skills, summarization, subagents and interrupts | Compose capabilities around a small loop; inject execution backends | Faster route to a configurable Python harness; research artifact remains additional work |
| OpenAI Agents SDK | Sessions for model history, serialized RunState for interruption/resume, separate tracing | Separate conversational memory, resumable run state, and observability | Good application SDK; no drop-in replacement for Belltower's canonical research archive |
| Claude Code and Agent SDK | Proprietary executable; SDK subprocess transport; stream events and secondary session-store mirror | Practical transcript APIs, explicit mirroring failure semantics | Useful comparison/import target; unsuitable as the engine of an independently implemented open-source Belltower |

### Codex

The key files are `codex-rs/rollout/src/{recorder,policy}.rs` and `codex-rs/core/src/compact.rs`. `record_canonical_items` sends to a writer queue; `persist` and `flush` provide acknowledgements. Do not equate successful enqueue with disk completion. The policy deliberately selects durable events and truncates persisted command and MCP outputs at defined limits. Many streaming events remain transient.

This is a mature, policy-controlled operational record, not evidence that every transport byte is archived. Conversely, dismissing it as a disposable transcript is incorrect. Preserve Belltower's richer archival goal, but borrow Codex's explicit persistence policy and failure tests. Benchmark against Codex under a pinned configuration rather than assuming that a smaller harness is more effective.

### Pi and Pi Durable

`packages/durable/src/session/session.ts` awaits `storage.commit` before adopting and publishing the change. Generation and tool work are checkpointed tasks. `harness/tool.ts` reruns an interrupted tool only when both the stored and current policy allow safe recovery; otherwise it records interruption. This is a concrete model for avoiding duplicate external side effects.

There is still an evidence distinction. `harness/generation.ts` persists throttled partial message snapshots, by default at a 100 ms interval, rather than an immutable copy of every provider frame. `harness/compaction.ts` pins a summary request and records task outcomes, but uses an aggregate completion operation. Durable execution and exhaustive streaming evidence remain different contracts.

Pi is the most important build-versus-adopt challenger. Belltower should borrow its conformance tests and task recovery vocabulary. Belltower's current startup recovery marks an unfinished model turn failed; Pi Durable has a broader checkpointed continuation contract. If a short prototype can add Belltower's required evidence and evaluation features to Pi with substantially less ongoing maintenance, migration is rational. Rust by itself is not evidence of superior trace quality.

### OpenCode

`packages/core/src/bus.ts` commits durable events, sequence state, and projectors in one immediate transaction, then routes notifications. `packages/schema/src/session-event.ts` explicitly makes text, reasoning, tool-input, and compaction deltas ephemeral while preserving durable boundaries. Terminal steps include both normalized and raw finish reasons. `session/store.ts` records an execution claim for recovery.

Belltower cannot claim exclusive ownership of event sourcing, replay, or post-commit notification. Its defensible difference would be a stricter evidence contract, a smaller native deployment, and integrated research artifacts. OpenCode's terminal-reason fields are an immediate lesson for Belltower's provider normalization.

### Kimi Code

The current repository is `MoonshotAI/kimi-code`, not the archived Python `kimi-cli`. Its `packages/kosong/src/providers/kimi.ts` preserves reasoning content in outgoing messages and normalizes completion budgets. Its transcript UI store is not its disk journal: review the `agent-core-v2` persistence and event-store layers separately.

The append-log API queues records and exposes flush/settlement separately. It even warns when appending while storage failure is latched. Belltower should keep explicit durability barriers and inspect the provider implementation as a compatibility reference, not assume every “append” promises durable storage.

### Hermes and OpenHands

Hermes stores reasoning, reasoning details, provider-specific replay items, finish reasons, and stable tool identities. Its portability code distinguishes archived/inactive messages from the deduplicated display projection. This supports keeping Belltower's model-facing view distinct from its immutable evidence.

OpenHands' event store checks duplicate IDs and parent existence, locks writes, and writes the event before updating its in-memory index. The conversation callback chain persists before caller-supplied callbacks, while its terminal visualizer can render first. This is a more precise comparison than saying either system simply “logs callbacks.” Its execution-environment abstraction is particularly useful for Belltower's future isolated trials.

### Claude Code and the SDK

The public Claude Code repository is not the complete implementation of its executable. Its root license is commercial terms; the Python SDK's root license is MIT. The SDK still starts the executable. Its `SessionStore` is explicitly a secondary mirror after the executable's local write, with batched or eager flushing. Append failures are retried and can ultimately be dropped and reported as mirror errors without stopping the subprocess.

This is useful functionality, but it is a different guarantee from making an owned store the execution gate. Human review must also be distinguished from tool approvals: an agent waiting for approval is not a completed trace receiving a quality label.

## Evaluation and review systems

| System | Source-level evidence | Adopt or borrow |
|---|---|---|
| Inspect AI | `EvalSample` includes task sample ID, epoch, run UUID, messages, events, scores, errors, usage, sandbox and attachments | Best general evaluation integration; borrow separate task/replicate/run identity and error handling |
| Inspect Scout | Transcript abstraction plus scanners, validation sets keyed to transcripts/messages, task-repeat metadata and a review viewer | Import Belltower traces for offline analysis and human-labeled scanner validation |
| Harbor | Job attempts and retries; isolated task environments; verifier results; ATIF with session, trajectory and subagent identities | Best terminal-task integration; implement a Belltower agent adapter and ATIF export |
| Phoenix | Dataset versions and example revisions; experiment runs with repetition number and trace link; HUMAN/CODE/LLM annotations | Useful optional local review/evaluation consumer; current root license is ELv2, not a permissive OSS license |
| Langfuse | Trace-session grouping; score configuration; annotation queues with assignments, locking and completion; datasets and runs | Learn review workflow and queue ownership; optional service integration, with MIT core and separately licensed enterprise paths |
| Weave | Versioned evaluation/model/scorer objects, repeated trials, trace feedback and annotation payloads | Learn score provenance and reproducible evaluation objects; not a native runtime replacement |
| Verifiers | Trace contains task, harness/model/runtime identity, message graph, model calls, rewrites, rewards and errors; inference interception | Strong reference for training-ready trajectories and preserving physical versus semantic lineage |
| Atropos | Environment generation/scoring loop; token groups, masks, scores and optional log probabilities | Future training export target; do not use its filtered training batches as the scientific archive |
| Agent Lightning | Current v1 proxy captures model requests/responses; rollout controller; trainer integration; explicit rollout/attempt identities | Future trainer adapter; current inspected store is in-memory and proxy rejects streaming, so it is not an archival substitute |

Inspect and Harbor solve related but different problems. Inspect provides general task execution, scoring, event logs and analysis. Harbor packages concrete environments, runs agent trials, and verifies outcomes. Begin with the integration matching the first real task corpus rather than building two orchestration systems at once. For terminal coding tasks, Harbor is the first external adapter; for heterogeneous scientific/reasoning tasks, Inspect is the first.

ATIF is a useful interchange format, not a replacement for Belltower's canonical event store. Its current schema separates run-scoped `session_id` from document-scoped `trajectory_id` and supports embedded subagent trajectories. Keep Belltower event IDs, approvals, request attempts, raw references and compaction provenance in the native artifact; include native references in ATIF metadata where useful.

Phoenix explicitly models `(experiment, dataset example, repetition)` and an annotation's kind, label, score and explanation. Langfuse models review assignments and locks. Scout models human-labeled validation data for scanners. Together they show that “human review” needs identity, workflow and provenance, not just a score column on a session.

Training is downstream. Atropos' token/mask/score grouping and Agent Lightning's model-version and request records are useful, but an ordinary text trace is not automatically sufficient for on-policy RL. When available, preserve token IDs, log probabilities, tokenizer/chat-template identity and model version. Never synthesize those from text and describe them as original inference evidence.

## Where Belltower has a useful starting advantage

1. **The native harness already exists.** Its model loop, tools, approvals, store, protocol, branches and client boundaries do not need to be recreated to run a research experiment.
2. **The live chunk write path is unusually explicit.** `bt-session/src/store.rs::append_live_completion_chunk` commits raw content and correlated events transactionally. The runtime publishes after that commit. Strengthen this path rather than replacing it with asynchronous OTel delivery.
3. **Portable bundles are substantive infrastructure.** Canonicalization, content hashes, validation, import, branches and continuation provide a good foundation for exchanging evidence and attaching later evaluations.
4. **Useful provenance is already represented.** Context manifests, instruction snapshots, settings revisions, approvals, tool-operation metadata and related-session lineage give a dataset builder more structure than plain chat text.
5. **The layering is appropriate.** Keep the pure agent loop separate from persistence, protocol and derived exports. The existing dataset architecture already says that sessions are evidence and datasets are curated views.

These are advantages in the existing code and its fit to this project. They are not evidence that no other system can provide them. The missing product is the reliable connection from that substrate to an experiment that another person can reproduce and assess.

## Blocking issues for research-grade traces

| Priority | Finding | Consequence and required change |
|---|---|---|
| P1 | SSE decodes each network chunk with lossy UTF-8 conversion | Multibyte text can be corrupted at arbitrary transport boundaries. Decode across chunk boundaries and test all byte splits, CRLF splits and incomplete EOF |
| P1 | Compatible-provider EOF and terminal reasons are not faithfully represented | A truncated stream can end without a provider error; normal stop versus token limit is lost. Preserve raw and normalized terminal status, incomplete/error/cancelled states and per-attempt identity |
| P1 | Compaction summarization buffers its stream before recording a successful result | Failed or interrupted maintenance calls can lose their partial evidence. Use the same durable request/attempt/chunk lifecycle as ordinary completions |
| P1 | Requested and effective model inputs are not fully snapshotted | Context references do not replace the exact wire request, full tool schemas and resolved parameters. Store a versioned effective request with sensitive auth excluded and an explicit capture policy |
| P1 | Legacy compaction payloads missing an ID receive a fresh random ID during deserialization | Identical historical data can acquire different identity on each read. Migrate once or derive a deterministic legacy identity |
| P1 | No explicit sampling seed in `CompletionRequest`; provider-specific options depend partly on connection identifiers | “Different seeds” is not currently a supported experiment contract. Introduce validated capability profiles and record requested/effective/unsupported controls |
| P1 | Local live completions recorded zero token usage despite producing output | Efficiency scores can be false. Preserve unknown versus measured usage, request supported stream usage, and label estimates separately |
| P1 | External eval runner does not compile against current `CreateSessionRequest` | Add a compatibility check to product CI or version the public client contract used by the runner |
| P1 | Eval runner labels automatically issued tool approvals as `Human` | Human intervention metrics and training labels would be contaminated. Use an explicit evaluation-policy actor; keep human quality annotations separate |
| P2 | Raw capture is parsed JSON and may repeat one provider frame across semantic deltas | It is not byte-for-byte transport evidence; malformed input is lost before archival. Capture bounded frames/bytes before parsing, with offsets and one-to-many normalization links |
| P2 | Shell output is bounded; full artifact/environment preservation is optional | A trace cannot promise full environment replay. Store full outputs as blobs where policy allows, model-visible truncations separately, and identify the environment snapshot |
| P2 | WAL uses `synchronous=NORMAL` | Distinguish process-crash recovery from stronger power-loss durability. Offer and test an explicit research durability mode |
| P2 | Export redaction metadata is unimplemented, exports materialize full histories, continuous sync copies grown bundles | Add derived redaction policy, streamed exports, content-addressed incremental transfer and storage quotas before large shared corpora |

The focused probes reproduced Unicode corruption in 7 of 29 network splits, successful stream exhaustion without a terminal frame, omission of prior reasoning/requested effort on the Kimi-shaped compatible-provider request, and nondeterministic legacy compaction IDs. Sources and the prior test log are retained in evidence (`evidence`).

The prior workspace test run passed 714 tests with 2 ignored. That is useful evidence of coverage, not proof of fidelity: these defects survived the suite. One ignored test explicitly documents continuous-export retransmission of already shared content. The other requires live observability credentials.

## Kimi K3 compatibility

Belltower should call Kimi directly through a tested provider profile. It should not launch Kimi Code or Codex to call the model. The current compatible-provider implementation is not sufficient evidence of K3 support.

Moonshot's current [K3 API guide](https://platform.kimi.ai/docs/guide/kimi-k3-quickstart) requires preserving the assistant's reasoning material across multi-turn/tool interactions, specifies supported reasoning efforts and completion-budget behavior, and documents multimodal content. The cloned Kimi provider offers useful concrete normalization examples. Verify the published K3 contract rather than copying assumptions from older K2 models.

Implement capabilities keyed by protocol/provider/model profile, not the arbitrary connection name: reasoning replay representation, supported effort values, token-budget field, usage reporting, tools, structured output and modalities. Store provider-native opaque or signed replay data as such. Represent exposed reasoning, summaries, redacted content and unavailable content distinctly.

The minimum K3 acceptance matrix is text, exposed reasoning, one and several tool calls, tool-result continuation, low/high/max effort, token-limit termination, streaming disconnect, retry, compaction, and export/import followed by continuation. Add image/video cases only when Belltower's message/artifact model supports them end to end. No live K3 call was made in this review; no Kimi API credential was available in the inspected environment variables.

Moonshot also documents [direct Kimi use in Codex](https://platform.kimi.ai/docs/guide/codex-kimi) through its Responses API. This makes Codex a relevant K3 comparison baseline. “Supports another model” is not a durable differentiator by itself.

## Proposed native architecture

```mermaid
flowchart TD
  Task[Versioned task and environment] --> Experiment[Experiment plan and trial scheduler]
  Experiment --> Trial[Trial with fresh workspace and root session]
  Trial --> Runtime[Native Belltower runtime]
  Runtime --> Store[Canonical events and evidence blobs]
  Store --> Live[HTTP SSE and native clients]
  Store --> Bundle[Sealed session graph snapshot]
  Bundle --> Eval[Versioned automated evaluators]
  Bundle --> Review[Human review and pairwise comparison]
  Eval --> Labels[Append-only evaluations and annotations]
  Review --> Labels
  Bundle --> Dataset[Dataset builder]
  Labels --> Dataset
  Dataset --> Export[ATIF Inspect OTel and training adapters]
```

Use the session as the fundamental evidence unit, with one important refinement: an evaluation targets an **immutable snapshot of a session graph**, not a mutable session ID alone. A trial normally has one root session plus its child sessions. A branch continuation produces a new snapshot. Belltower currently exports OTel traces per turn; those trace IDs are observability projections, not the experiment's session identity.

### Data objects

| Object | Required identity and provenance |
|---|---|
| TaskVersion | Task ID, prompt/fixtures/verifier hashes, dataset version, expected environment and allowed tools |
| ExperimentPlan | Task versions, harness revision/build, model profile, prompt/tool policy, budgets, repetitions, scheduling policy |
| Trial | Unique ID, task version, configuration hash, replicate index, seed policy, fresh environment reference, root session |
| Attempt | Retry identity, cause and predecessor; model/provider request identity and effective parameters; terminal status |
| TraceSnapshot | Root session, branch heads, related-session closure, event/content hashes, environment/artifact manifest, capture capability report |
| Evaluation | Snapshot hash, evaluator code/model/prompt version, rubric version, outcome, costs and errors; immutable revision |
| HumanAnnotation | Snapshot/range or pair of snapshots, reviewer identity, rubric, label/rating/preference, rationale, evidence anchors, superseded annotation |
| DatasetVersion | Frozen selection, exclusions, redaction policy, source snapshot hashes, annotation/evaluation versions, split policy |

Keep these additions above `bt-agent`. A dedicated dataset/evaluation layer should consume canonical APIs. A native scheduler can drive `bt-server` through `bt-client`, as the pilot already does. A small local review client should use the same APIs; a required Python or cloud service should not become the basic execution or archival dependency.

Record a capture capability report for every snapshot: provider reasoning availability, wire-body capture, tool-output truncation, usage availability, environment snapshot availability, missing attachments and known capture failures. “Complete” must have a declared meaning. A hidden provider reasoning process cannot be recovered by choosing a better harness.

### Repeated trials and seeds

Separate three controls: dataset ordering seed, environment/task seed, and provider sampling seed. A replicate index is required even when no provider seed is supported. Preserve requested values, effective values, provider support and model revision. A seed is not a cross-provider determinism guarantee.

Run each independent trial in a fresh workspace or sandbox. Do not use branches over one shared mutable directory as independent samples. Pin task fixtures, tool implementations, system instructions, context budget, retry policy, approval policy and network rules. Make cache reuse and warm-up policy explicit when comparing latency or cost.

Compare two different questions separately: model quality under a fixed Belltower harness, and end-to-end agent quality across harnesses. The latter includes prompts, tools, compaction and policies. It must not be reported as a pure model comparison.

### Scoring and human review

Store outcome correctness, runtime completion, harness/provider failure, cost and human preference separately. Report both all-trial success and any conditional model-quality score, with their denominators. A judge failure is not a model failure; silently dropping infrastructure failures also biases results.

Start with task verifiers plus a small rubric: correctness, unsupported claims, tool behavior, unnecessary work and recoverability. Allow review of exact events and model-visible context. Blind model identities where practical and randomize pairwise left/right order. Preserve individual ratings and disagreements before adjudication. A revised rubric or judge should create new evaluations without regenerating the trace.

For rankings, report per-task results and uncertainty, not only a global average. Repeated attempts on one task are clustered observations. Keep pass@1, pass@k, and best-of-N results distinct and account for their budgets. Do not tune on the held-out evaluation set, and keep failed/low-scoring traces in the archive even if a later training export excludes them.

## Delivery sequence and decision gates

1. **Evidence gate.** Fix streaming boundaries and terminal status; record all model attempts including compaction; snapshot effective requests; deterministic migrations; unknown usage; honest actors. Add provider fixtures for fragmented Unicode, malformed frames, EOF, cancellation, length stops, tools and maintenance failures. Pass recovery and export/import checks on the exact build.
2. **Experiment gate.** Define task/trial/snapshot IDs, fresh workspaces, repetitions, budgets and an explicit seed capability contract. Run a small versioned corpus across at least two providers, with several repetitions per task. Validate linkage and failure denominators before reporting a leaderboard.
3. **Review gate.** Review frozen traces locally, attach versioned ratings and pairwise decisions, rescore without rerunning, and export a reproducible curated dataset. Demonstrate a second person can validate a bundle and reproduce its derived view.
4. **Interop gate.** Implement one real Harbor or Inspect adapter, plus ATIF and existing OTel projections. Keep `.bt` and the canonical store authoritative. Only then optimize distributed execution, large-corpus storage and trainer integrations.

The go/no-go criterion is observable: can Belltower take a task through native repeated execution, immutable evidence, automatic scoring, human review, re-scoring and export with less uncertainty than the alternatives? If the milestone mainly rebuilds features already available in Pi Durable or OpenCode without improving that workflow, stop expanding the runtime and adopt the better-maintained foundation. If it succeeds, continue: the combined native research workflow is a coherent product.

## Runtime evidence

The native server ran three prompts twice using local `qwen3.5:latest`: exact text output, writing a marker file, and repairing a small Python project so its three unit tests pass. The second run restarted the server before checking each session. Model requests used the native compatible-provider path, not another coding agent.

| Check | Result |
|---|---|
| Original task assertions | 5 of 6 attempts passed |
| Failed attempt | Marker file correct, but provider supplied reasoning and `finish_reason=stop` without final answer text |
| Persisted ordinary-run evidence | 2,664 events and 1,200 raw rows across six sessions |
| Raw-to-completion references | No missing references or session/turn/call-ordinal mismatches in the inspection script |
| SQLite integrity and foreign keys | Passed for both run databases |
| Usage reporting | No raw usage frames; all recorded completion token totals zero despite generated output |
| JSONL after restart | Six exports parsed successfully and their entry counts matched the stored event counts |
| Portable bundles | All six exported, validated, imported into fresh databases, re-exported and validated with unchanged bundle hashes |
| Process crash during a synthetic stream | Five committed raw chunks survived `SIGKILL`; restart recorded `failed / interrupted_after_restart`; provider request count remained one |

The isolated research runner differs from `belltower-evals` only by supplying `approval_mode: None` to the current request struct. It intentionally preserves existing approval behavior so the recorded provenance problem remains visible. Its original second-run reports also contain three failures caused by an added research assertion searching for `completion.chunk` in JSONL whose enum payload spells it `CompletionChunk`. The independent structural recheck corrected the assertion; the original reports are retained, not rewritten as passing runs.

Evidence is retained in trace-analysis.json (`experiments/trace-analysis.json`), export-recheck.json (`experiments/export-recheck.json`), bundle-checks.json (`experiments/bundle-checks.json`), and the process-crash result (`experiments/crash-probe/result.json`). Scripts, synthetic probe sources, databases, exports and portable bundles remain in the research workspace. Belltower product source was not modified; the new review document is the only change inside its repository.

These smoke tests establish functioning execution and inspectable traces, not model rankings. Both runs use a local Qwen model on shared hardware; their overlap and warm state make latency comparisons inappropriate. The crash test covers a model stream, not power loss or an in-flight tool side effect. The broader fault-injection matrix remains part of the evidence gate.
