# Scientific workspace prototype

The plate-reader run exercises a shared parent conversation, a local reviewer,
a queued message, an approval pause, a return to the parent, and numerical
results that can be checked independently. This prototype opens the two
validated native session bundles alongside the independently recorded checks
and the small files supplied with the experiment.

## Live workspace

Serve the workspace client from the native server. Use the existing
authenticated protocol for task creation, message admission, event replay,
delegation, approvals, and session export. A task is a root session and its
related sessions. The collaborator list presents named people and agents
together. Selecting an agent opens its own conversation and routes the
composer to that session. Returned reports keep the source session and turn.

Start with the trusted-team server credential and declared display names.
Use a separate browser or tab for each human collaborator. Keep the bearer
token in memory and share task links without credentials. Preserve the
recorder's snapshot workflow on its existing listener.

A researcher can post to collaborators or explicitly ask the selected agent.
A chat post is an attributed user message on the session branch with no turn.
The session journal supplies replay, model context, live delivery and export.
Submitting the same chat post twice must return the original receipt. Check
this workflow with two independently connected clients, including reconnect.

## Shared-agent interface survey

Reviewed November 24, 2026. This compares documented product behavior, public
component examples, and selected open-source implementations. The comparisons
describe the named surfaces. Access and deployment can vary between editions.

### Working together

| Surface | What the interface makes visible | Design implication for Belltower |
| --- | --- | --- |
| **HumanLayer** | One task contains several sessions, task files, diffs, and comments. A teammate can prompt a shared live session. Shared prompt drafts add presence, named cursors, and recovery. | Closest reference for our overall layout. Keep the task as the workspace and attribute submitted messages first. Shared drafts can wait until researchers need to co-write prompts. [Tasks](https://docs.humanlayer.com/explanation/tasks) · [Multiplayer releases](https://docs.humanlayer.com/release-notes) |
| **Amp Multiplayer** | People can prompt in the same thread on a shared runner. The header shows owner and participants. Artifacts can be opened from chat and link back to their originating thread. | Strongest reference for showing who can act and where the work runs. Give permissions to view, prompt, and approve explicit labels. Link a file or finding to the turn that produced it. [Multiplayer](https://ampcode.com/docs/collaborate/multiplayer) · [Threads and artifacts](https://ampcode.com/docs/threads) |
| **YC Labs QM** | Personal, room, and project scopes have different audiences, files, and runtime contexts. Web and Slack use the same underlying core. | Put project and execution scope in task context. Keep collaborator identity and permission decisions on the server so the browser can render actual authority. [Scopes](https://labs.ycombinator.com/qm/scopes/) · [Source and architecture](https://github.com/yc-software/qm#architecture) |
| **Cursor Cloud Agents** | A subagent appears at the point of delegation, can show live progress, and links back to its parent. A parent waiting on children has an explicit status. Team follow-ups depend on access. | Keep the named child in the session list and show its status and returned finding at the point of handoff. Use the originating turn as the return address. [Cloud Agents releases](https://cursor.com/docs/release-notes/cloud-agents) · [Team controls](https://prod.cursor.com/docs/cloud-agent/settings) |
| **Claude Code agent teams and Agent Relay** | Claude teams have separate contexts, direct messages, and shared tasks. Relay adds agent-to-agent communication and searchable shared history across harnesses. | Parallel work needs a separate session and an explicit handoff. Keep the result in the parent's flow and open the child's transcript when requested. [Claude Code teams](https://code.claude.com/docs/en/agent-teams) · [Agent Relay](https://www.ycombinator.com/companies/agent-relay) |
| **Open WebUI** | Live team channels and shared conversation snapshots have separate access and interaction models. | Distinguish a live working session, a view-only share, and a downloaded snapshot by their available actions and audience. [Sharing](https://docs.openwebui.com/getting-started/sharing/) |

### Acting on the work

| Surface | What the interface makes visible | Design implication for Belltower |
| --- | --- | --- |
| **Codex** | Queue and steer are distinct controls. Changed-file summaries lead into per-file diffs and inline review. The open CLI bounds expanded transcript previews while retaining source content. | Keep the chat legible while work runs. Make send, queue, and steer unambiguous in a live client, and show file and test results at turn boundaries. [Codex Remote](https://developers.openai.com/blog/mastering-codex-remote-for-engineering) · [CLI activity source](https://github.com/openai/codex/blob/c465563/codex-rs/tui/src/history_cell/activity_preview.rs) |
| **OpenCode** | Web and TUI use the same server. The session screen separates the timeline, composer, and review surface. Snapshots can be addressed from a prior message. | Keep native execution and durable events behind the client. Address a point in the transcript by ID so related outputs and resumed work can reference it. [Web client](https://opencode.ai/docs/cli/web) · [Snapshots](https://opencode.ai/docs/snapshots) |
| **OpenHands Agent Canvas** | Chat and files sit alongside more operator-oriented surfaces for terminal, browser, and settings. The UI acts through the agent server. | Use the chat and a compact outputs panel as the default. Consider more tool interfaces when a specific scientific workflow needs them. [Agent Canvas](https://github.com/OpenHands/docs/blob/main/openhands/usage/agent-canvas/overview.mdx) |
| **Zed** | Following the agent is explicit. Changed-file counts open a review surface with hunk-level controls. | Give the reader control over whether the interface follows new activity. Start file review from an output or change, with an immediate return to the turn. [Agent panel](https://zed.dev/docs/ai/agent-panel) |
| **GitHub Copilot Agents** | Pull requests and commits lead back to the agent session. View-only sharing and active steering are distinct. | Link artifacts back to evidence from outside the chat. Review should retain the exact context of a claim or file change after the run ends. [Managing agent sessions](https://docs.github.com/en/copilot/how-tos/copilot-on-github/use-copilot-agents/manage-and-track-agents) |

### Reviewing evidence and scientific outputs

| Surface | What the interface makes visible | Design implication for Belltower |
| --- | --- | --- |
| **Langfuse and LangSmith** | Langfuse offers a readable session replay with search, turn jumps, trace details and anchored comments. LangSmith preserves nested operations and offers a message-oriented trajectory. | Closest references for evidence navigation. Open specific tool input or output from the chat, preserve the reading position, and give reviewers a stable event link. Keep annotations separate from canonical messages. [Langfuse sessions](https://langfuse.com/docs/observability/features/sessions) · [Langfuse comments](https://langfuse.com/docs/observability/features/comments) · [LangSmith](https://docs.langchain.com/langsmith/observability-concepts) |
| **Trackio and Arize Phoenix** | Trackio pairs tool calls with results and makes messages, operations, and execution totals searchable. Phoenix collects traces and presents nested spans for troubleshooting. | Keep the human transcript compact. Put token, latency, provider, and low-level records behind the relevant tool or turn. [Trackio traces](https://huggingface.co/docs/trackio/traces) · [Phoenix tracing](https://arize.com/docs/phoenix/learn/tracing/how-tracing-works) |
| **Inspect AI** | The log viewer organizes work by evaluation sample and reveals transcripts and results for that sample. Its score presentation can vary with the number and type of scores. | Keep evaluator results attached to the exact snapshot and criterion. A future trial comparison can use these records without adding score tables to each chat. [Inspect log viewer](https://inspect.aisi.org.uk/log-viewer.html) |
| **Quarto and marimo** | A scientific narrative connects code, inputs, and outputs. Quarto supports cross-references to computed output, and marimo tracks which output depends on current code. | The Results panel should identify the evaluated file version, inputs, and verifier behind a number. A future rerun can publish a new linked result and preserve the earlier one for comparison. [Quarto manuscript authoring](https://quarto.org/docs/manuscripts/authoring/vscode.html) · [marimo](https://docs.marimo.io/) · [Jupyter reproducibility guidance](https://doi.org/10.1371/journal.pcbi.1007007) |

Implementation references reviewed locally include Codex’s three-line activity
preview and separate full command renderer at `c465563`, OpenCode’s session
screen at `3fdb13b`, and Langfuse’s URL-driven session trace selection at
`6343bd8`. Trackio’s trace docs and Inspect’s sample score configuration were
available at `d101584` and `1579809`. The survey uses these sources and product
docs as design evidence. Hands-on usability findings are limited to the assay
prototype.

## Skills and pattern references

| Resource | When to use it |
| --- | --- |
| **Vercel Web Interface Guidelines** | Best first audit for the current repository. Review focus, semantics, keyboard interactions, motion, and long-content resilience against its bundled rules. Pair it with real browser checks. [Skill source](https://github.com/vercel-labs/agent-skills/blob/main/skills/web-design-guidelines/SKILL.md) |
| **Anthropic Frontend Design** or **OpenAI Frontend Skill** | Use one for a visual pass on hierarchy, type, spacing, and restraint. Write a brief around reading scientific conclusions and reviewing evidence. A product workspace has different needs from a landing page. [Anthropic skill](https://github.com/anthropics/skills/blob/main/skills/frontend-design/SKILL.md) · [OpenAI skill](https://developers.openai.com/blog/designing-delightful-frontends-with-gpt-5-4) |
| **Impeccable** | Its separate `critique` and `audit` workflows are useful when refining an existing UI. Critique the reading and navigation flow, then check measurable accessibility and performance. [Skill repository](https://github.com/pbakaus/impeccable) |
| **assistant-ui skills and primitives** | The most chat-specific reference for the relationship between a thread, its composer, tool views, and streaming state. Its thread pauses auto-follow when a reader scrolls back or opens a collapsed tool. Use its skills directly if a later frontend adopts its runtime. [Skills](https://www.assistant-ui.com/docs/llm) · [Thread primitive](https://www.assistant-ui.com/docs/primitives/thread) |
| **shadcn/ui AI Elements and IBM Carbon AI Chat** | Current component references for chat, tools, subagents, citations, and custom panels. shadcn/ui announced the replacement of Vercel’s AI SDK Elements, which had its own skill. Read the current patterns and translate the useful behaviors to native HTML. [Migration](https://ui.shadcn.com/docs/changelog/2026-10-ai-elements) · [Message Scroller](https://ui.shadcn.com/docs/components/base/message-scroller) · [Subagent](https://ui.shadcn.com/docs/ai-elements/base/subagent) · [Carbon AI Chat](https://chat.carbondesignsystem.com/tag/latest/docs/documents/Overview.html) |

The skill recommendation for Belltower is the Vercel audit plus one visual
pass. Use the chat component docs as behavioral references while the current
frontend uses plain HTML, CSS, and JavaScript. The listed skills are public
references considered in this survey.

## What to do with the assay workspace

The prototype already shows one shared chat, a named reviewer, independent
checks, and the task files. It groups policy approvals under their calls and
shows the reviewer’s human approval in the conversation. Its session jumps
and file previews work within the page. They currently have no stable
addresses, the session search resets on a session switch, and the checks come
from a separate local manifest without a UI link to their exact recorded
inputs. These are concrete differences from the strongest reference designs.

1. **Make a result traceable in two clicks.** Put a source action beside the
   supplied and held-out results. Open the fixture or code version first and
   offer the relevant turn or verifier record from there. Use durable session,
   turn, event, and artifact IDs for links. Distinguish independently replayed
   checks from the reviewer’s report. The assay’s numeric checks passed while
   DeepSeek violated the prompt’s tool and file constraints, so scientific
   check results and execution findings need separate labels. [HumanLayer tasks](https://docs.humanlayer.com/explanation/tasks) · [GitHub session provenance](https://docs.github.com/en/copilot/how-tos/copilot-on-github/use-copilot-agents/manage-and-track-agents)
2. **Keep the thread stable while someone reads.** Remember the selected
   session, reading position, and open evidence when moving between a
   handoff, a file, and its source. Search should highlight matches, step
   between them, and open just enough of the tool group to show the match.
   For a live session, follow only when the reader is already at the tail.
   Pause following during evidence inspection and offer a jump to new
   activity. [assistant-ui thread](https://www.assistant-ui.com/docs/primitives/thread) · [Langfuse replay](https://langfuse.com/docs/observability/features/sessions)
3. **Separate queue, approval, and completion.** Show Lin’s queued message
   and its eventual delivery with the same message ID. Label who requested
   and resolved an approval and identify whether it came from a person or
   policy. A live client should make queued, waiting on a child, awaiting
   approval, failed, and reconnecting recognizable with text. Show the
   pending action in its session and keep the snapshot browser read-only.
   [Codex Remote](https://developers.openai.com/blog/mastering-codex-remote-for-engineering) · [Cursor](https://cursor.com/docs/release-notes/cloud-agents) · [Microsoft HAX](https://www.microsoft.com/en-us/haxtoolkit/ai-guidelines/)
4. **Design for the reader’s viewport and input.** Keep sessions and results
   reachable on a narrow screen. Use keyboard-operable disclosures, restore
   focus when closing an inspector, and keep sticky controls from covering
   the focused item. In a future streaming client, announce coherent
   additions and state changes politely. Token-by-token screen-reader
   announcements would disrupt reading. Verify with a keyboard and an
   actual screen reader as well as automated checks. [WCAG 2.2](https://www.w3.org/TR/WCAG22/) · [ARIA chat log](https://www.w3.org/WAI/WCAG22/Techniques/aria/ARIA23) · [Modal dialog pattern](https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/)
5. **Give sharing a clear scope.** The exported assay is a review snapshot.
   A live browser client needs server-verified actor identity and separate
   authority to view, prompt, interrupt, and approve. A reviewer comment
   should point into a snapshot without becoming a prompt unless someone
   explicitly sends it. [Amp multiplayer](https://ampcode.com/docs/collaborate/multiplayer) · [QM scopes](https://labs.ycombinator.com/qm/scopes/) · [Open WebUI sharing](https://docs.openwebui.com/getting-started/sharing/)

Use the real assay as a regression fixture. Ask a reviewer to find the held-out
difference of −5, trace it to the script and CSV, identify Lin’s queued
follow-up, explain why Qwen paused, and return from the reviewer’s report to
the original delegation. Repeat with keyboard navigation and a narrow
viewport. Add a second fixture with a failed or incomplete turn to check that
the UI distinguishes completed execution, independent validation, and missing
evidence. When a live browser client exists, exercise two clients across a
disconnect and verify that replay restores the same ordered records and that
an approval is recorded once.

## Prototype boundary

Embed a separate workspace view in the existing local recorder server. Read
native session bundles through the canonical importer. Render a task overview,
the attributed parent and child conversations, bounded activity groups and an
independently supplied results panel. Use the recorded turn and event IDs for
navigation and evidence lookups. The local workspace manifest only selects
bundles, checks and files for this prototype. This requires no change to the
native trace contract or execution API.

## Assay trace acceptance

Keep receipt order in the evidence log. Build model context in delivery order,
placing a claimed wake message at the dispatch that consumes it. Keep its
original message and event references. Distinguish the provider's wire stop,
the harness outcome, and an executed tool. Preserve pending follow-ups across
a failed turn. Export a native task and its descendants from one SQLite read
snapshot using canonical trace-only bundles inside the existing archive.
Verify both the failed assay and the completed reviewer handoff.

## Workspace execution

Keep local execution as the default. A server may instead attach to one existing
Docker container. Every collaborator and child session uses its /workspace.
The six filesystem and shell tools and project discovery run there using the
same Rust implementations. The native server owns approvals, model connections,
session history and export. Record the execution target and prevent a journal
from silently reopening against a different workspace. Provisioning, volumes,
network policy and hosting belong outside the harness.

Accept this slice by running the same numerical analysis through both servers,
checking the expected values and figure bytes, and verifying both native trace
packages. A missing container must fail closed.

## Shared chat interaction

One pilot instance is one shared project. Show the project directory and shared
chat scope in navigation. Post ordinary messages to the team. An explicit
@agent mention dispatches the original attributed message to the selected
session. Derive the activity cue from native turn, completion and tool events.
Change the model through a native settings revision for subsequent messages.
Scope the hosted server's connection registry to OpenRouter while preserving
local provider choices. Keep existing invitations valid across pilot updates.

### Pilot review follow-up

A returning browser resumes its authenticated workspace. The client shows which project files the selected chat can access. The container instance shares one directory across every chat. New root chats can start without a title or objective. Renaming changes the session record and journals the operator action atomically. The thread shows retained tool output inline, with reasoning and raw event inspection available separately. Assistant attribution comes from the turn's recorded model. Export remains directly available on small screens. Verify native and browser flows, roll out during an idle interval, then repeat the three independent pilot reviews.

### Hosted workspaces and chat audiences

The hosted client receives its verified identity, current workspace, other memberships and directory of members from its host. New chats can be workspace-wide, personal, or shared with selected workspace members. Selecting a different audience starts a new chat. Every child session, event stream, and export uses its root chat's audience. Every file in a workspace is shared with that workspace's members, including files created from a personal chat.

The hosting service owns sign-in, membership, invitations and access checks. A workspace has its own controller, journal and analysis container. The native server records the participant supplied by its trusted host. The author.link integration uses the verified ORCID iD as that participant. Historical names retain their original attribution.

In a live chat, type @ or use the composer’s @ button to select an agent or a person. A people-only mention posts a team message. The hosted picker uses the chat audience and stores tagged participants by ORCID in the message text. On a standalone server, names come from participants who have posted in the task’s loaded history. Mentions appear inline for people reading the conversation.

“Always approve in this chat” resolves the current prompt and enables the native session’s automatic tool policy. Subsequent decisions carry the policy source in the trace. A collaborator can restore prompts in Settings. This grant is local to the selected main or side chat and persists in its local journal until disabled. An exported trace records the choice. The executable chat-wide grant stays in the originating journal.
