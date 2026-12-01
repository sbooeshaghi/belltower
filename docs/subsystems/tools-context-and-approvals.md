# Tools, Context, and Approvals

This document covers:

- `bt-tools`
- `bt-context`
- the approval parts of `bt-runtime`

The most useful `pi` patterns here are tool guardrails, file mutation serialization, and compaction invariants.

Read this together with:

- [`../architecture/tool-system-and-normalization.md`](../architecture/tool-system-and-normalization.md)
- [`../architecture/tool-policy.md`](../architecture/tool-policy.md)
- [`../architecture/claude-code-lessons-and-adoption.md`](../architecture/claude-code-lessons-and-adoption.md)

## Purpose

This layer determines whether Belltower behaves like a trustworthy harness or a fragile shell wrapper.

It is responsible for:

- built-in tool behavior
- guardrails and safety
- approval policies and persistence
- context window management
- compaction and summarization
- instruction and skill loading

## Built-In Tools

The stable harness should provide at least:

- `read`
- `write`
- `edit`
- `list`
- `search`
- `shell`
- `web_search`
- `web_fetch`
- `plan`
- `ask`
- `inspect`

The current `search` implementation now uses the native ripgrep crate
stack for repository-scale content and path search rather than shelling
out to `rg`. External web research is split into `web_search` (ranked
source discovery) and `web_fetch` (a bounded read of a specific public URL).

The current initial-release mode inventories are intentionally explicit:

- `standard`: `read`, `write`, `edit`, `list`, `search`, `shell`
- `extended`: `standard` plus `web_search`, `web_fetch`, `plan`, `ask`, `inspect`

There is no separate autonomous session mode in the current public surface.
If Belltower later adds one, it should only appear once it has distinct runtime semantics and a wider tool inventory.

Every built-in tool must integrate with:

- session events
- approval policy
- runtime control
- exportability

The current implementation now also expects every canonical tool to carry typed
metadata describing:

- risk
- read-only status
- concurrency safety
- interrupt behavior
- deferred-discovery status
- display grouping and catalogue tags

That metadata belongs in `bt-core` because it is runtime policy data, not just a
UI hint.

The wider policy model for visibility, approval, boundedness, concurrency, and
interrupt behavior is defined in:

- [`../architecture/tool-policy.md`](../architecture/tool-policy.md)

Inspection tools now follow the same tool contract rather than a second introspection path.

That means:

- canonical inspection/query services live in runtime/server
- agent-facing self-inspection is exposed through normal read-only tools
- inspection tools use the same tool-call and tool-result event flow as any other tool
- the broad model-facing inspection built-in is a single `inspect` tool with typed queries instead of a large family of separate `inspect_*` names
- `session_search` is the narrow exact-text session-history search tool; it
  returns canonical event/turn/tool references and must not grow into hidden
  memory or semantic retrieval

This keeps human and agent inspection aligned while preserving one auditable tool system.

The other important boundary is:

- built-in canonical names should be short and stable
- operational commands can still exist through `shell` and `bt ...`
- implicit session context should still be injected when it is cheaper and more truthful than a tool call

### Web Retrieval Providers

`web_search(query, site?, max_results?)` finds sources. Exa returns ranked
results. OpenAI uses hosted web search in the Responses API and returns cited
URLs first, followed by additional consulted URLs up to the requested limit.

`web_fetch(url, save_to?)` can save the original bytes of a public HTTPS URL
to a new workspace file. The controller verifies the certificate chain and
hostname on every hop and rejects a downgrade to HTTP. It creates the file
only after receiving a complete successful response within the workspace
transfer limit (8 MiB). The tool receipt records the relative path, byte
count, SHA-256 and each HTTPS origin's status and leaf certificate fingerprint.
The journal stores the receipt. The document stays in the workspace. The
workspace advertises an explicit destination choice to the model: a path saves
the file and `null` reads an excerpt. Existing clients can omit the destination.

`web_fetch(url, format?, max_bytes?)` reads a known URL. Direct HTTP is the
default and needs no key. It reports the origin status and final URL and checks
each redirect. Exa Contents supplies extracted text and its source URL. Use
direct HTTP when you need the raw response format.

Choose each backend independently in Belltower's `config.toml`. These settings
also apply when the chat model runs locally or through another provider.

```toml
[web]
search_backend = "openai"
fetch_backend = "direct_http"  # or "exa" for Exa Contents
```

For the selected search service, run its login command and paste the key at the prompt.

```bash
belltower web login openai --storage file
# For Exa search or fetch
belltower web login exa --storage file
belltower web status
```

The controller resolves `web:openai` and `web:exa` through the existing
credential store. It also accepts `OPENAI_API_KEY` or `EXA_API_KEY`.
`belltower web configure <id>` saves the search selection. The
`BELLTOWER_WEB_SEARCH_BACKEND` environment variable overrides it. With
neither set, the first enabled backend with a credential handles the search.
OpenAI search uses `gpt-5-mini` by default. Set `model` under
`[web.backends.openai]` to change the search model.

Every tool result identifies its backend. An export contains that result and
the recorded next model request, so a reviewer can compare what the tool
returned with what the agent saw. New adapters implement the operations they
support in `bt-tools`.
[OpenAI search adapter](../../crates/bt-tools/src/web/openai.rs) · [Exa search and fetch adapter](../../crates/bt-tools/src/web/exa.rs)

To reproduce the paper check, send this prompt in an extended-tools chat.

> Use web_search to find the original 2009 SAMtools paper by Li et al. Then use
> web_fetch to read https://www.ebi.ac.uk/europepmc/webservices/rest/search?query=EXT_ID%3A19505943&format=json
> and report the exact title and DOI from the record.

Export the chat to `paper.bttrace` and run the check with the backend IDs you
used. It compares both tool results with the recorded model inputs and checks
the final answer against the published title and DOI.

```sh
python3 scripts/verify_paper_trace.py paper.bttrace --search exa --fetch direct_http
```

For a two-source check, have the agent search for the same paper and fetch the
NCBI BioC abstract first. If the DOI is missing, have it fetch the Europe PMC
record, then delegate its candidate citation to one reviewer. Ask the reviewer
to fetch both URLs independently and report which text supports the DOI.
[NCBI BioC abstract](https://www.ncbi.nlm.nih.gov/research/bionlp/RESTful/pubmed.cgi/BioC_json/19505943/unicode) · [Europe PMC record](https://www.ebi.ac.uk/europepmc/webservices/rest/search?query=EXT_ID%3A19505943&format=json)

Export the whole task and add `--reviewed` to the command above. It checks the
order of the parent's source reads, the reviewer's own tool results, and the
delivery of the reviewer's report into the parent's model input before the
final answer. In the offline viewer, click the reviewer on the **Result**
message to inspect the child's source reads.

To exercise explicit delivery, ask that reviewer to send its report with
`send_agent_message`, `kind=result`, and the requester's session and branch.
Have it omit `in_reply_to`. Use `--first-send` to verify the two-source
review, the single successful tool attempt, and its assignment and delivery
receipts.

In a hosted installation these tools run in the controller. Both excerpt reads
and bounded file saves can work when the workspace shell is offline. File saves
always use direct HTTPS to retrieve original bytes. The configured fetch adapter
handles excerpt reads. Larger downloads and package installs use the shell's
network policy. [Workspace networking](../../deploy/reference-host/README.md#give-workspace-commands-public-web-access)

Each excerpt returns bounded content, a digest of the retained source bytes,
and a `truncated` flag. For Exa, the source bytes are its extracted text.

## Guardrails

This is one of the best places to copy mature behavior from `pi`.

Required guardrails include:

- project-root enforcement
- `.gitignore` awareness where appropriate
- binary detection
- output truncation
- per-file mutation serialization
- timeout and cancellation
- process-tree cleanup for shell commands

Important rule:

- guardrails are not optional UX polish; they are part of the harness contract

## Approval Model

Approvals must be first-class and persisted.

The runtime must support:

- policy auto-approval
- explicit human approve
- explicit human deny
- pending state with turn suspension
- replay of approval decisions
- explicit human-input pauses through `ask`

The current approval path now uses approval requirement plus tool metadata
instead of only hardcoded tool-name checks.
That is the right direction.

Approval requests now persist a durable request snapshot, not just the fact that
something is pending. The snapshot records the request fingerprint, an argument
hash, a redacted argument preview, the approval requirement, tool metadata,
initiator, surface, and optional registry/policy identifiers as they existed at
request time. Approval resolution is a separate durable record tied back to the
request fingerprint. This distinction matters: an old approval must remain
explainable and resumable even if the live tool registry, MCP inventory, or
policy wording changes later.

A participant can enable automatic approval for one live chat. The local session
store commits that grant and its operator event together. Restarting the server
restores the grant for the same session. Switching back to prompts removes it.
Each subsequent tool decision records the session policy as its source. Spawned
sessions default to their own approval settings for a chat granted this way.
The portable trace includes the audit events. The executable grant belongs to
the local session store.

The executable tool arguments still come from the canonical `tool.call.requested`
event. Redacted approval previews are audit/UI evidence only and must not become
the source used to execute a resumed tool.

`ask` is now a real native tool rather than a UI-only shortcut:

- the agent emits a canonical `ask` tool call
- the runtime persists the paused turn in `waiting_on_input`
- the TUI answers through the normal server/runtime path
- the resumed turn continues with a normal tool result message for that `ask` call

This keeps human-input pauses aligned with approvals while keeping the two pause reasons distinct.

The TUI must make the pending state visible and resolvable without guesswork.

## Context and Compaction

Belltower must support long-running sessions.

That means:

- token budgeting
- reserve-window logic
- summarization
- file-read/file-modified tracking
- branch-aware summaries
- compaction correctness

Important invariants copied from `pi` in spirit:

- tool calls and tool results must not be separated
- file tracking must survive compaction
- summaries must preserve actionable work state
- the compacted request must actually fit the target budget

## Instructions and Skills

v1 should stay minimal:

- managed built-in harness prompt assets
- generated runtime context
- generated tool-guidance sections
- global markdown skills
- project markdown skills
- deterministic composition
- reconstructable active instruction set

The built-in harness prompt also carries a validation discipline: for
file-producing, data-processing, and exact-output tasks, the agent should inspect
local instructions, tests, schemas, fixtures, or expected-output files when they
exist. When runtime context lists validation surfaces, the agent should inspect
the relevant surfaces before using `write` or `edit` for exact-output artifacts,
then run the smallest relevant validation command before finalizing. This is not
benchmark-specific behavior; it is part of Belltower's reproducibility contract
for scientific and engineering work.

For tabular or structured scientific data, the prompt also tells the agent to
align records by explicit identifiers such as dates, sample IDs, filenames, or
primary keys rather than assuming row order means correspondence. That rule is
part of the same reproducibility contract: it keeps data-processing behavior
general without hardcoding benchmark-specific answers.

The generated runtime context may also list detected validation surfaces such as
`README.md`, `tests/`, `schemas/`, `fixtures/`, or expected/golden-output files.
This is intentionally a hint inside the canonical prompt, not hidden execution:
the agent still uses normal tools to inspect those files and the rendered prompt
is captured in `turn.instructions.recorded`.

Validation-surface detection is deliberately bounded and path-only. `bt-context`
walks a small deterministic subset of the project tree, skips generated or
hidden directories such as `.git`, `.belltower`, `target`, and `node_modules`,
and records only relative paths. It does not read file contents or replace the
normal instruction resolver.

When `write` or `edit` is requested before the relevant listed validation
surface has been inspected, the server-side tool adapter returns a recoverable
tool error instead of mutating the workspace. Check surfaces such as tests,
specs, schemas, fixtures, expected outputs, and golden outputs are stricter than
instruction surfaces such as `README.md`: if a concrete check surface exists,
reading only the instruction surface is not enough to unlock mutation. The
preflight also tracks read results inside the active turn, because a model may
read validation files and write an artifact in the same provider/tool loop
before those intermediate tool messages are durably replayable as branch
history. That preflight is intentionally outside `bt-tools`: it depends on
session and turn history, while the built-in file tools remain mechanical
filesystem operations.

Each turn now records canonical instruction provenance in
`turn.instructions.recorded`. That event stores the resolved core prompt,
provider overlay, ordered markdown instructions, and exact rendered system
prompt used for the request. Reconstruction reads the session event log rather
than rereading mutable prompt or skills files from disk.

`cwd` in the prompt means the session working directory, which in v1 is `session.project_root` because shell execution is rooted there.

This is intentionally smaller than a general plugin system.

## Human Checkpoints

1. ask the agent to read a file
2. ask it to run a shell command requiring approval
3. approve once and deny once
4. run a long enough session to force compaction
5. verify the agent still retains actionable context afterward

## Current Priorities

- expand runtime use of tool metadata beyond approval, pause semantics, and deferred discovery
- improve approval rule richness and inspection
- continue hardening `plan`, `ask`, and `inspect` operator flows
- keep MCP external, unaliased, and discoverable through `catalogue`
- continue hardening tool guardrails and tool-result structure
