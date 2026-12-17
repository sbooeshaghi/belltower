# Task web viewer

```sh
cargo run -p bt-recorder --bin bt-record -- serve
```

Open `http://127.0.0.1:8787`, then choose or drop a `.bttrace` file. An installed
binary uses `bt-record serve`. `--port 0` chooses an available port and prints
its URL; `--port NUMBER` selects a specific one. Stop the command to close the
server and release the open trace.

The viewer is embedded in the native binary: no npm build, external fonts,
JavaScript libraries, Belltower agent server or provider credentials are needed.
It uses the [portable task validator](portable-task-contract.md). The original
recorder database and source paths are never opened. Uploads are sent only to
the local process, which holds one verified task in memory. Validation uses
temporary files that are removed afterward. Refreshing the page reconnects to
the same task; restarting the server starts empty. A rejected upload leaves the
previous task available. This is a local viewer, not a hosted sharing service.

## Reviewing a task

The prototype is a read-only agent chat. The fixed-height page shows a bounded
summary and a chat window with one session navigation row. **Agent graph** shows
the recorded parent and children as a selectable tree. A finished, failed, or
cancelled child's tab can be closed. Selecting its graph entry or a report from
that child reopens the same conversation. Closing the selected tab returns to
the nearest open parent. The main session stays pinned. Main and child sessions
keep separate conversations and reading positions. Captured children also appear
as links beside the delegation group when a unique recorded result identifies
them; otherwise they remain accessible in the navigation row.
Session labels prefer the recorded task name, then the explicit name or short
description on a uniquely linked spawn call (Claude's Agent/Task descriptions,
for example). Missing or ambiguous links keep a generic child label. Labels are
presentation only: the source, session IDs and verified parent graph do not change.

Messages and tool groups retain their timestamps. User bubbles, assistant prose,
commands, file edits and outputs are readable without a raw-record inspector.
Long content has a bounded preview, Read full / Show less controls and internal
scrolling. At their edges, messages, tool groups and outputs pass scroll gestures
to the surrounding chat; only the outer chat contains scrolling to keep the page
and summary fixed. Tool inputs/results pair only by a unique forward call ID in the same
session and origin. Failed or unmatched calls remain visible on collapsed groups.
Recorded success does not establish task correctness. Actual capture gaps show
a concise incomplete-capture notice; no completion state is inferred.

Search filters the current session and highlights literal, case-insensitive
matches. A matching tool result retains its call for context. Matching tool groups
open automatically, and previews include matches beyond their usual truncation
point. Highlighting creates text/mark nodes, never HTML from trace content or
search input. Clearing search restores the full conversation. Large conversations
are paginated in 40 blocks; expanded activity loads 100 rows at a time.

The summary currently uses the root session's last recorded assistant response.
It is not generated or verified by the viewer. Summary submission, application
rubrics and confirmations belong to the external consuming workflow. The
prototype no longer exposes summary upload, timeline, full-record mode, raw
source controls, capture statistics or metadata. Those records and bytes remain
unchanged in the package and native API, available for later interfaces.

## Evidence transport

The native reader still validates the full task and exposes exact original byte
ranges and complete session downloads. This presentation change removes controls,
not evidence. Unknown records, inherited context, source timestamps and incomplete
trailing bytes remain in `.bttrace`. No reasoning absent from the source is
reconstructed. The browser preserves source order rather than inferring global
causality from timestamps. Submission metadata remains separate from the package.

## Implementation and limits

`src/web.rs` supplies the small Axum transport and `src/web/` contains plain
HTML/CSS/JavaScript. The native validator hashes files during extraction,
replays each session in a private store, and checks regenerated canonical files
directly against that inventory. The browser receives the chat after validation.
Session source downloads and byte ranges are served from the verified snapshot.

Uploads are limited to 256 MiB with a 60-second body timeout and one validation
in flight. The same package expansion, entry and session limits apply as CLI
ingestion. This is not a streaming viewer: the verified task and raw bytes live
in process memory, and the normalized task document is sent to the browser.

The listener binds only `127.0.0.1`. Host and Origin checks, a custom upload
header, no CORS, no-store responses and a restrictive content security policy
protect the local reader boundary. Trace content is rendered as plain text;
recorded commands and paths cannot trigger execution or filesystem access.
Raw URLs include a snapshot identity; an older tab gets a conflict if another
upload replaces its task. Download endpoints expose only bytes in the verified
package, never arbitrary files on the machine.

## Validation

```sh
cargo fmt --all --check
cargo check -p bt-recorder --locked
cargo test -p bt-recorder --locked
node --test crates/bt-recorder/tests/*.test.mjs
```

HTTP tests require permission to bind loopback ports. They exercise uploads,
exact source ranges/downloads, child sessions, partial/invalid bytes, corrupt
uploads preserving current state, snapshot replacement and local-origin guards.
Frontend tests exercise shared time, untimed records, inherited context,
filtering, dense timeline buckets, source-order conversations and unambiguous
tool pairing (including interruptions, duplicate IDs and cross-session IDs),
conservative child links, collapsed failure indicators, preview bounds and
literal search offsets (including Unicode and regex metacharacters).
Tool-format tests use small saved real-trace excerpts (machine paths normalized)
for command failures, parallel outputs, file changes and Claude file tools, plus
unsupported/malformed formats, inert script content and source immutability. Preview tests cover long paragraphs, multiline output and Unicode boundaries.
Node is only a development test dependency.


For repeatable checks against saved real task packages, start the viewer, then:

```sh
python3 scripts/recorder_viewer_acceptance.py \
  --packages /path/to/recorder_portable_acceptance/output \
  --out /path/to/results.json
```

This verifies every event byte range and complete session download for the saved
Codex and Claude tasks, rejects a corrupt upload without losing the current task,
checks a partial snapshot, and leaves the Codex task open. It only sends requests
to the local loopback address.

The chat presentation takes inspiration from the existing public `openai/codex`
checkout at `c465563`, whose terminal history cells separate messages from
adjacent activity groups and retain reasoning in expanded details. Its
`history_cell/activity_preview.rs` and `exec_cell/render.rs` use short preview
bounds with full retained content for disclosure; this viewer follows that pattern. This is an
original browser implementation, not the proprietary desktop UI source.

## Live scientific workspace

For local UI development, run the debug server with
`BELLTOWER_WEB_DEV=1 cargo run -p bt-server -- --web` and open
`/workspace`. Refresh after editing HTML, CSS, or JavaScript in
`crates/bt-web/src/workspace/`. The running session and its journal stay open
during edits. The same setting works with `bt-record serve --workspace` for a
recorded example. Release binaries embed the client.

The composer shows the token count and model spend on one line. Open the usage
breakdown for exact charges, pending or estimated costs, summed turn time, tool
calls and models. Each agent shows its own last prompt size when reported.
**Task total** includes all descendants. Open the graph from
the breakdown to inspect a subagent and its usage, then return from the chat
heading. Parallel turns can add up to more than wall-clock time.

In a live chat, open **Limits** while the agent is idle. Spend and time include
descendants. Token and turn limits apply only to the selected agent. A call
can cross a limit. After raising it, send a message to continue or respond
to the outstanding approval.

A stop request names the active turn so a delayed click cannot cancel a subsequent turn.

Opening a live chat shows the latest exchange first. The session list, usage
totals, and workspace files can finish loading afterward. Scroll up to read
earlier messages. Select **Read full message** for long replies, or expand a
tool to read its full output. Chat search finds earlier passages directly in
the journal. The arrows or Enter and Shift+Enter move between matches.
Clearing or closing the search returns from an earlier match to the live chat.
After a failed turn, the first waiting follow-up is available to send even when
it was queued before the recent window. The latest window supplies
`pending_queue_event_id` from the controller's pending queue in the same
journal snapshot. Earlier windows carry no dispatch authority. The browser
refreshes this ID after a live failure and uses it for the retry button.

Scientific prose in live chat and the portable viewer uses the same renderer. It loads a bundled MIT-licensed KaTeX module on the first formula and produces browser-native MathML. Code and the original message text remain available in the trace.

Open a host link in the browser, sign in with ORCID and join the intended chat. The host checks membership and issues a browser session. The Mac app uses a private, authenticated bridge for its local controller. Native bearer tokens are reserved for programmatic clients. Use `bt-record serve` for offline work.

Create a chat with a server-side project directory and a configured model
connection. Other people can open its task link and work in the same session.
Messages between people become part of the chat history. Mention `@agent`
to ask the agent to respond. Its model input includes earlier messages on
this branch with their speaker labels and the original tagged request.
An identity-aware host can set `BELLTOWER_PARTICIPANT_DIR` to a controller-side
directory. Each `<root-session-id>.json` maps the stable participant IDs visible
in that chat to display names. The runtime supplies this data to the model
on a copy of the conversation, including in child sessions. The host owns the
names and audience. Local sessions work without a directory.

For example, a local controller can write `{"p1":"Sina","p2":"Fil"}` to the
chat's directory file. The next human chat post or turn submission records
a changed list. An export carries the latest recorded list for each session.
The offline viewer displays a post from `p1` containing `@p2` as a post
from Sina mentioning @Fil. Earlier traces can supply names through their
recorded model context. Unmapped IDs appear as written. Messages
between sessions link to the other session, including progress reports.
The archived posts and their source bytes retain the original IDs.

Older context can be summarized when the conversation approaches the model's
context limit. A tagged request received during an active turn is queued.
The **New subagent** button beside the session tabs gives a collaborator its own session and objective.
Click a collaborator agent to read or send messages to its session. When it
reports back, its message in the parent chat links to the source turn.

The live client uses the native event stream with cursor replay, along with
the existing approval, answer, and export routes. Live chat shows the full reply
with the same Markdown renderer as text arrives and after it is saved. A
maintenance completion shows “Compacting context” until its checkpoint is
recorded. The conversation shows that checkpoint, including a fallback when
one was used. Maintenance text stays in the trace. Reasoning and grouped tool calls start
collapsed. Expand a tool group to see its steps, then open a step to inspect its inputs, output, and recorded events while the reply continues.
**Download trace (.bttrace)** in the chat menu exports the whole task, including its child sessions. The standalone server authenticates with its join token. The reference host uses the signed-in account and enforces chat membership.

## Recorded scientific workspace

To open the mixed-provider assay from the adjacent research checkout:

```sh
bt-record serve --port 8788 --workspace \
  ../belltower-research-20261020/experiments/shared-assay/workspace.json
```

The command prints the local workspace URL. It imports the selected native
session directories into an in-memory canonical store and uses committed
message, tool, approval, queue, turn, and handoff events to render the recorded
conversation. Open the token and cost display above the composer for cumulative
usage, summed turn time, tools, models and subagents. Each agent shows its
last reported primary prompt size separately. Summaries count toward usage
but do not replace the primary prompt measurement. Use the agent graph to
switch conversations. Both live and recorded views use journal usage.
Concurrent turns each contribute their duration.

Missing provider costs stay visible as unavailable or partially priced.
The workspace name and its ellipsis menu share the sidebar header. This menu
switches workspaces, creates one, and offers the owner's invite, rename and
delete actions. Each chat row has an anchored menu with search, rename, download
and, when available, deletion. Copy chat link gives existing participants the
authenticated chat URL. Download trace saves a snapshot for offline reading.
The chat header lists its audience. Choose everyone, specific people or just
yourself when creating a chat.

The live sidebar can request the latest incoming message sequence alongside the
chat list. The native journal supplies one sequence per root conversation for
another person's message or a visible agent reply. An assistant's text can
precede a separate tool request in the same turn. Only a completed turn makes
its reply eligible, using the message sequence for the read position. The team host filters the
result by chat audience and translates existing direct conversations to their
recipient. Opening the workspace starts notifications from its current history.
New messages in other conversations show a browser notice and an unread marker.
Read positions belong to the browser profile and signed-in participant.
While the Mac app is in the background, its isolated WebKit script follows the
same notice. Notification Center receives a generic alert and an opaque ID.
Opening the alert uses that page's current notice after checking host access.
Signing out or quitting clears the alerts.

The plus beside the session tabs starts a named child with an objective. The
child belongs to the main chat even when the user is reading a sibling. The
native mailbox carries requests, progress and results between related sessions.
The new child opens as soon as the server admits it.

New tabs in the right tray open workspace files or an interactive terminal.
The terminal runs in the same workspace as the chat. It retains its directory
and foreground process when the user views a different tray tab. Closing the
tab or leaving the task ends the terminal. The session trace contains the
terminal's displayed bytes. The live client loads the bundled xterm.js 6.0.0 renderer and Fit addon 0.11.0 when the first terminal opens. Offline recordings offer the files contained in
the example. Files also shows the recorded summary, checks and archive when supplied.
The toolbar toggles the chat list. Profile, notifications and settings sit in its footer. Both trays open as drawers
on narrow windows. Drag either divider to resize its tray or drag it to the outer
edge to close. A focused divider also accepts arrow keys to resize and Home to
close. Reopening restores the width for that desktop or drawer layout.
Settings includes searchable sections for account details, chat preferences, API keys and hosts. Model and web search keys share one page.
Saving, replacing, or removing a model key in Settings refreshes provider discovery the next time the workspace needs it. Returning to a chat or draft rechecks reasoning options even when the selected model stays the same.
The provider pages show the operator commands for the installation. Browse
models opens the installation's catalog, including in an empty workspace.
Choosing a provider for a turn happens in the chat composer.

Recent chats puts shared chats and individual DMs in one activity-ordered list.
Opening a conversation never counts as activity. A host globe distinguishes
machines. Hovering or focusing a row shows its title, folder, host and age.
Group by host presents the same conversations under their host names.
Unnamed root chats use the first user message, with whitespace collapsed and
at most 56 characters including any ellipsis. Explicit names take precedence.
New chat and an exact conversation are distinct destinations. A host switch
must preserve that intent through authorization and connection reuse.
The current host supplies the accessible chats, members and DM activity for each
workspace. Other connected hosts can contribute their last known titles. Each
selection carries its host, workspace, conversation kind and identifier.
Selecting a person opens the pair’s private session in that workspace.
Every message, including a literal `@agent`, is a human chat post. The pair
can download the conversation as a native trace. The browser keeps its own
draft and pending message ID so a retry can acknowledge the original post.

An existing live conversation owns its text, attachment and pending send while switching chats in the same workspace view. In a signed-in workspace, unsent reply text also follows the same browser tab across workspace navigation and reload. It stays scoped to the signed-in participant, host, workspace and chat. Attachment bytes and pending sends stay in the current view. The browser clears the tab's saved copy at dispatch. Local validation leaves unsent text in place, and a confirmed drop restores it if it is still current. A first send addressed to a teammate waits for the chat audience before choosing a destination. Signing out in the workspace clears its saved replies from the tab. If browser storage is disabled, replies stay in the current workspace view. Closing the tab or restarting the browser ends this workflow unless the browser restores its tab session. Retrying unchanged content on the same branch uses the original message ID, destination and resolved mentions even while the roster reloads. If the host confirms a queued message was dropped, the next explicit send starts a new request. A late response belongs to the submitting conversation. It can clear only the acknowledged draft. Native web shows the serving address in the workspace label.

The offline example also previews workspace switching, chat audiences and
direct messages. Messages composed in that example stay in the browser tab.
Use the workspace menu to switch or create a browser-local workspace. Choose the
audience when starting a chat.
Files from the recording are shared across its chats. Extra prototype workspaces
start empty. Audience choices in the recorded example are local UI metadata.
The reference host checks real chat audiences against its membership directory.

The composer adds browser-local messages to the main chat or a new chat.
The local profile, preferences, and sent messages survive reload in the
same browser. Assay follow-ups appear below a local messages divider and stay
separate from the downloadable trace.
The chat displays named participant bubbles and agent replies. The composer shows the selected session’s model. The session
switcher immediately above the message field opens the main conversation or a named child, which links back to its
recorded parent turn. **Agent graph** beside **New subagent** opens the same
tree in the workspace browser. Closed tabs are a browser preference scoped to
the current participant and task. A new approval request makes a closed tab
visible again and keeps the current conversation selected. Workflow inspection
combines current runtime state with the latest recorded turn status. The graph,
task totals, and exported evidence continue to include every session.
A reviewer report appears where it arrived in the parent
chat, with the recorded findings, full report, and evidence available there.
Activity summaries describe completed actions. Expand them to see commands,
outputs, and recorded events. File previews and raw events open in a dialog
while the chat and right tray keep their reading positions. The ordinary
.bttrace viewer is available at the server root.

The local workspace manifest lists the root bundle before its child bundles
and optionally supplies a
short summary, independent checks, text files, and a downloadable archive.
Paths resolve relative to the manifest. The checks contain named expected and
observed values supplied by the assay test, so agent prose cannot mark a
check as passed. The local manifest is a presentation input. The recorder
keeps the original evidence in the native bundles.


Run `python3 examples/workspace-assay/preview.py` from the checkout to open
the published multiplayer assay in the workspace interface. The script uses
`bt-record` on PATH (or `--recorder PATH`), imports the verified archive into a
temporary journal, and opens the parent and reviewer with their shared CSV at
`http://127.0.0.1:8787/workspace`. It uses the recorded model responses.

With `bt-server --web`, `/viewer/?task=<session-id>` reads the current authenticated task export. Choose a saved archive
at `/viewer/` to inspect a specific snapshot. Each upload uses the same native
validator as the local viewer. Its response belongs to the requesting tab.
The hosted viewer keeps no current archive on the server. A file upload must
be selected again after refreshing. A task link reopens the current export.
