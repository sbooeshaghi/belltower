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

Standard sessions offer `read`, `write`, `edit`, `list`, `search`, and `shell`.
Extended sessions also offer `web_search`, `web_fetch`, `session_search`,
`inspect`, `ask`, and the subagent tools. Workspace `search` uses the
native ripgrep crates. `session_search` finds journal entries that `inspect`
can read. `web_search` discovers external sources that `web_fetch` can read.

The structured `plan` tool is deprecated and off by default. An agent can
keep a checklist in a workspace file with its ordinary file tools. To
enable structured checklists for extended sessions, add this to the
controller’s `config.toml` and restart the controller.

```toml
[tools]
plan = true
```

With the tool enabled, the model sees the branch’s active checklist in
its system prompt. With either setting, exports preserve each recorded
`plan.updated` event and `inspect({"query":"plan"})` reads the branch’s
latest checklist.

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
- `session_search` finds a literal phrase, ignoring case, in the current
  branch and the history it inherited. Each hit includes an `event_id`.
  For example, a phrase in the second text part of a message returns
  `part_index: 1` and the character `offset` where the excerpt starts.
- `inspect(query="event", event_id=…, part_index=1, offset=…)` opens that
  passage with its original whitespace. Tool events, errors, and other
  searchable records open as JSON. Pass `next_offset` to read another
  page. To read from the beginning, omit `offset`. Offsets count Unicode
  scalar values.
- A compaction summary can point directly to a message. Open it with
  `inspect(query="message", message_id=…)`. The response includes the
  author, role, part count, and part type. The summarizer supplies search
  terms. The context assembler appends a bounded list of source message IDs
  from the journal to both model summaries and fallback digests.
- Both reads follow the current branch through its fork points. To open a
  result from `session_search(include_all_branches=true)`, pass its
  `branch_id`. Search and fetch are bound to the caller’s session. A
  subagent report becomes readable through the incoming message recorded
  there. Notifications are visible at receipt and wake messages at claim.

This keeps human and agent inspection aligned while preserving one auditable tool system.

The other important boundary is:

- built-in canonical names should be short and stable
- operational commands can still exist through `shell` and `bt ...`
- implicit session context should still be injected when it is cheaper and more truthful than a tool call

### Web Retrieval Providers

`web_search(query, site?, max_results?)` finds sources. Exa returns ranked
results. OpenAI uses hosted web search in the Responses API and returns cited
URLs first, followed by additional consulted URLs up to the requested limit.
The optional `openai_alpha` adapter uses OpenAI's Alpha Search API for both
discovery and reading. Search returns the provider's source snippets. A
`web_fetch` excerpt can take a zero-based `line` from the provider's rendering.
The receipt keeps the numbered text, its source and its returned line range.
To read beyond the excerpt, request one past its last line at the same URL.
If the requested line is missing, the error retains the passage actually
returned. It explains how to find another copy and open it to verify a
quotation. Line numbers belong to that URL's rendering and can change over time.
The controller supplies the provider conversation identity for each native
session. The normal tool result and the subsequent model request carry the
evidence into the session trace.

`web_fetch(url, save_to?)` can save the original bytes of a public HTTPS URL
to a new workspace file. The controller verifies the certificate chain and
hostname on every hop and rejects a downgrade to HTTP. It creates the file
only after receiving a complete successful response within the workspace
transfer limit (8 MiB). The tool receipt records the relative path, byte
count, SHA-256 and each HTTPS origin's status and leaf certificate fingerprint.
The journal stores the receipt. The document stays in the workspace.
Cancellation stops an excerpt or download in transit. Once file creation
begins, the controller waits for the write result and records it even if
the turn was cancelled. The
workspace advertises an explicit destination choice to the model: a path saves
the file and `null` reads an excerpt. Existing clients can omit the destination.
For a download, pass `url` and `save_to` alone and choose a visible workspace
path such as `papers/article.pdf`. `format`, `max_bytes` and `line` apply to excerpts.

`web_fetch(url, format?, max_bytes?, line?)` reads a known URL. Direct HTTP is the
default and needs no key. It reports the origin status and final URL and checks
each redirect. It sends the requested format in the HTTP `Accept` header.
Exa Contents supplies extracted Markdown and its source URL. Both backends
can render Markdown as plain text. Raw source requires direct HTTP.

Direct HTTP uses the origin media type and byte signatures to distinguish
HTML, source text, and binary files. For HTML, both readable formats use the
document body, including sibling sections and footnotes. They skip scripts,
styles, navigation and explicitly hidden elements. Markdown preserves headings,
links, lists, tables, code blocks, and inline math markup. Plain text renders
superscripts as `^(…)` and subscripts as `_(…)`. The origin's notation is
preserved even when a formula appears questionable.
The parser reads up to 1 MiB of HTML source before applying the model's
excerpt budget (at most 51,200 bytes and 2,000 lines). The receipt counts
and hashes the source bytes actually read. Its `truncated` flag covers either
limit. HTML with no visible body returns `no_readable_content`. An explicit
`raw` fetch reads the original source prefix. Native Markdown passes through
when requested as Markdown. Plain text, XML and code keep their line breaks,
indentation, and operators.
For a successful binary response, a text or Markdown request returns
`binary_requires_download` with the origin status and source-prefix digest.
For PDF text, save the document with `save_to` and read it with
`pdftotext` in the workspace. The reference workspace includes Poppler.
Earlier traces used `pdf_requires_download` for PDFs. An explicit `raw`
excerpt returns a bounded, lossy text preview. To save the original bytes,
send `{"url":"https://example.org/paper.pdf","save_to":"paper.pdf"}`.
The download receipt records the SHA-256 of the complete file.

Choose each backend independently in Belltower's `config.toml`. These settings
also apply when the chat model runs locally or through another provider.

```toml
[web]
search_backend = "openai"
fetch_backend = "direct_http"  # or "exa" for Exa Contents
```

To opt in with a key that has alpha access, use these settings in the same
configuration file. The built-in adapter uses `https://us.api.openai.com/v1/alpha/search`
and defaults to `gpt-6-luna`. Set `model` under `[web.backends.openai_alpha]`
to override it. It reads numbered text excerpts. Downloads with `save_to`
always use direct HTTPS.
Use `OPENAI_API_KEY` or, after enabling the adapter, store its credential
with `belltower web connect openai_alpha --storage file`.

```toml
[web]
search_backend = "openai_alpha"
fetch_backend = "openai_alpha"

[web.backends.openai_alpha]
enabled = true
```

For the selected search service, run its login command and paste the key at the prompt.

```bash
belltower web connect openai --storage file
# For Exa search or fetch
belltower web connect exa --storage file
belltower web status
```

The controller resolves `web:openai`, `web:openai_alpha` and `web:exa` through the existing
credential store. It also accepts `OPENAI_API_KEY` or `EXA_API_KEY`.
`belltower web configure <id>` saves the search preference. A directly
invoked tool call can supply a backend ID. For ordinary searches,
`BELLTOWER_WEB_SEARCH_BACKEND` overrides the saved preference. With
neither set, the first enabled backend with a resolved API key handles
the search. A selected backend without a key needs setup before it can
handle a search.

`belltower web status` shows the effective search backend in the current
environment, the saved preference, and the independent fetch backend.
The host service uses its own environment. Status reports configured keys
without sending a provider request. Use `belltower credentials test search
<id>` or **Settings → Search → Test** to verify a key. `/setup search`
prompts for an API key when the selected backend has an incompatible
credential.

OpenAI search uses `gpt-5.4-mini` by default. Set `model` under
`[web.backends.openai]` to change the search model. A model access failure
identifies the search model and preserves the provider error code without
copying arbitrary provider error messages into the trace. Text fetches keep
HTTP links alongside visible link text, resolved against the final page URL.

Every tool result identifies its backend. An export contains that result and
the recorded next model request, so a reviewer can compare what the tool
returned with what the agent saw. New adapters implement the operations they
support in `bt-tools`.
[Direct HTTP fetch and HTTPS downloads](../../crates/bt-tools/src/web/direct_http.rs) · [OpenAI search adapter](../../crates/bt-tools/src/web/openai.rs) · [OpenAI alpha search and fetch adapter](../../crates/bt-tools/src/web/openai_alpha.rs) · [Exa search and fetch adapter](../../crates/bt-tools/src/web/exa.rs)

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
network policy. Managed workers have an HTTP, HTTPS and SOCKS5h proxy by
default. The controller checks destinations even if the worker changes
its own proxy settings. Shell and terminal status distinguish the proxy
from an explicitly offline worker. For offline work, provide the actual
toolchain in the worker image or volume. See [workspace networking](../../deploy/reference-host/README.md#give-workspace-commands-public-web-access).

The host checks a shared volume allowance and free disk reserve before
admitting writes. This includes file uploads, fetch saves, agent tools,
chat folder creation and terminals. Running commands have a file size
ceiling and periodic checks for growth across files. Reaching a threshold
leaves reads and exports available. Limits are measured and can overshoot.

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

The [tool policy](../architecture/tool-policy.md#relationship-to-approvals)
uses the approval requirement and tool metadata. A pending request records its
fingerprint, argument hash, redacted argument preview, requirement, metadata,
initiator, surface and any registry or policy identifiers. Its resolution
refers back to the request fingerprint.

A provider’s call ID travels in the execution context. A tool can also
declare its own argument named `call_id`. The approval covers that value
and all nested fields, including values redacted in the preview. If the
saved fingerprint no longer matches the recorded arguments, deny the
request and ask the agent to try again.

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

The runtime supplies message IDs from committed inputs and related-session
receipts. These distinguish an active instruction or assignment from reports
and progress even when a provider encodes them all as user messages. Keep the
task, human corrections and the latest complete tool exchange in the working
context. Agent excerpts share at most one eighth of the remaining input, capped
by the tool-result allowance. Short references can outlive the excerpts.
Use the recipient's message ID with `inspect` to read the original evidence.

For an explicitly selected provider route, the runtime uses the context window
advertised for the admitted connection, concrete model and exact endpoint tag.
The picker and runtime share the endpoint catalog cache. The runtime holds the
selected window for the turn. Automatic routing and routes without an available
positive limit use the configured model-window table and its default.

Before each ordinary model call, the input estimate covers messages, the
system prompt, and the names, descriptions and parameter schemas of the tools
offered on that call. The provider adapter identifies the reasoning text or
replay blocks it will send to the selected model and route. The estimate
includes that representation once. Manual compaction uses the same adapter
projection for the session’s selected connection, model, endpoint and thinking
settings. It can size saved history offline without credentials. Compaction
keeps replay required by the latest tool batch with its proposals and accounts
for every proposal’s arguments when sizing result previews. The ordinary call reserves and requests the smaller of
the configured output reserve and the selected endpoint's positive advertised
output maximum. A missing or zero output maximum leaves the configured reserve
in effect. If that reserve leaves no room for input, the error reports both
the reserve and the window so the operator can adjust the configuration.
A catalogue lookup can promote a tool before the next call. Its definition
therefore participates in the next compaction decision, including after a
resume. The compaction event's before and after estimates include those fixed
input costs. If retained content and tools still exceed the input budget, the
call fails before provider admission. A maintenance call has its own tool-free
input and output allowance. When it uses the same pinned model, its output
budget also respects the endpoint maximum. A separately configured summarizer
uses its own model window and output budget.

## Instructions and Skills

The workspace prompt tells the agent how to interpret speakers and mentions,
inspect shared files, match data by identifier, and check its work. It directs
the agent to return formatted answers in chat and write a file when requested.
The shorter conversation prompt applies when a turn has no tools. It asks the
agent to answer from supplied evidence and identify missing observations. Edit the
shipped defaults in [00-core.md](../../data/prompts/00-core.md) and
[00-conversation.md](../../data/prompts/00-conversation.md).

The workspace prompt tells the agent to read an existing file and preserve
collaborators' edits. If the target text is missing or occurs more than once,
the `edit` tool asks the agent to reread the current file. Successful `read`
and `write` results record a `content_hash` over the exact file bytes, even
when the read returns a line range. The read worker opens a regular file
relative to the workspace and hashes it in chunks, checking cancellation
between chunks. It retains up to 50 KiB of the selected text for display.
Long excerpts also have a 2,000-line budget. A shortened result includes
`truncated: true`. Text within the output limits keeps its line endings. A whole-file `write` checks the version
recorded in that branch before the model requested the change. A new path
can be created immediately. If the file exists without a recorded version,
or its contents changed, the tool returns a conflict and asks for a fresh
read. File tools accept workspace-relative paths and the in-workspace paths
returned by `read` and `list`. After a retry succeeds, the workspace prompt
asks the agent to reopen the saved file and check both edits. The trace shows
whether that check occurred before the final reply.

The local and container backends use the same check. Native file mutations
through one workspace controller are serialized. Shell commands and external
editors have their own write behavior. The current fingerprint is SHA-256,
encoded as `sha256:` followed by 64 lowercase hex digits. If hashing large
files becomes a measured bottleneck, a workspace backend could use its own
revision token while keeping the same read and conditional-write behavior.
If traces show frequent conflicts between independent edits, revisit targeted
patches or a three-way merge that reports overlapping changes.

The November 2025 Codex prompt also addresses edits made by other
people. Claude Code 1.0.0 put its instruction to reread a changed file in the
write tool's response.
[Codex prompt](https://github.com/openai/codex/blob/daf77b845230c35c325500ff73fe72a78f3b7416/codex-rs/core/gpt_5_codex_prompt.md#L12-L16) · [Claude Code 1.0.0](https://www.npmjs.com/package/@anthropic-ai/claude-code/v/1.0.0)

After an edit, exercise the result the way a collaborator will use it.
For a configuration change, its parser can establish both that the file
loads and that the requested setting has the intended value.
[Anthropic's 2025 Claude Code workflows](https://www.anthropic.com/research/claude-code-best-practices)

One check for proposed clarification prompts is a chat where two labs report
1 of 2 and 8 of 10 samples passing. Equal weight per lab gives 65%. Equal
weight per sample gives 75%. After a participant chooses the weighting, the
agent can give a single answer. OpenAI's deep-research cookbook describes
clarification in ChatGPT and publishes a sample prompt for API developers.
[OpenAI deep-research cookbook](https://developers.openai.com/cookbook/examples/deep_research_api/introduction_to_deep_research_api#clarifying-questions-in-chatgpt-vs-the-deep-research-api)

The controller selects these assets at startup. It reads them from a source
checkout or an explicit `BELLTOWER_DATA_DIR/prompts/` directory. A standalone
binary carries the same defaults. Each turn combines its selected
prompt with the session objective, available tools or a tools-disabled notice,
provider notes, and enabled global and project instructions. A turn that
offers the optional `plan` tool also includes its active checklist.
Keep project conventions in `.belltower/skills/*.md` in the workspace.

### PDF skill

The standard workspace image seeds new empty workspace volumes with the
[OpenAI PDF skill](https://github.com/openai/skills/tree/49f948faa9258a0c61caceaf225e179651397431/skills/.curated/pdf)
and includes Poppler for extracting text and rendering pages. A short
[`pdf.md`](../../data/skills/pdf.md) points the agent to the full guide. The
instruction loader reads only top-level Markdown files. Opening the guide
with the ordinary `read` tool records its contents in the session trace.

To enable the same skill in a local project or an existing workspace, run
these commands from its root with the Belltower checkout path substituted:

```sh
mkdir -p .belltower/skills
cp -R /path/to/belltower/data/skills/pdf /path/to/belltower/data/skills/pdf.md .belltower/skills/
```

With Poppler installed, `pdftotext -f 2 -l 2 -layout paper.pdf -` extracts
page 2 and `pdftoppm -f 2 -l 2 -singlefile -png paper.pdf page-2` renders
it for visual review. Use `read` on the rendered PNG to give its pixels to the selected model. Attachments and raster reads accept up to 1 MiB per image. Crop the figure or lower the rendering resolution for larger pages. The upstream guide and its Apache-2.0 license are
distributed together in [data/skills/pdf](../../data/skills/pdf).

Tool-specific guidance follows the active tool list. Early ChatGPT plugins
likewise supplied model-facing usage instructions with each enabled tool.
[ChatGPT plugins](https://openai.com/index/chatgpt-plugins/) · [2023 retrieval plugin manifest](https://github.com/openai/chatgpt-retrieval-plugin/blob/c445cb3542ccc35785532acd942b101a4d4a6e50/.well-known/ai-plugin.json)

The generated runtime context may also list detected validation surfaces such as
`README.md`, `tests/`, `schemas/`, `fixtures/`, or expected/golden-output files.
The agent uses its normal workspace tools to read the relevant files.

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

Each turn stores its selected prompt, provider overlay, and ordered Markdown
instructions in `turn.instructions.recorded`. To see the exact system prompt
for a past turn, read `TurnInstructionProvenanceRecorded.provenance.rendered_system_prompt`
in the exported trace.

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
- continue hardening `ask` and `inspect` operator flows
- keep MCP external, unaliased, and discoverable through `catalogue`
- continue hardening tool guardrails and tool-result structure
