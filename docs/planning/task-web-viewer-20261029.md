# Local task web viewer

## Outcome and boundary

Add `bt-record serve` to open a loopback-only web viewer for `.bttrace` uploads.
Reuse the portable archive validator and canonical store to derive both the task
document and exact source bytes. No second parser, runtime, hosted service,
database migration, frontend build system or external asset dependency.

Keep one verified task in memory. A successful upload replaces it; a rejected
upload leaves the current task available. Temporary validation files are cleaned
up. The existing recorder database is never opened. Archive validation happens
off the HTTP executor with at most one upload/validation in flight.

## Reader experience

A file picker/drop target leads to a shared elapsed-time overview with a lane
per session, including child relationships. Select an event from a lane or a
searchable, filterable chronological list to inspect its content, source line,
byte range and raw record. Download each session's original JSONL. Show coverage,
unknown completion, partial evidence and inherited context honestly. Untimed
records stay browsable without fabricated timestamps. Time placement uses
reported clocks; the UI does not infer causality or successful outcomes.

## Transport and safety

Embed plain HTML/CSS/JavaScript in the Rust binary. Use the existing workspace
Axum/Tokio dependencies. Bind only 127.0.0.1, validate Host/Origin, require a
custom upload header, disable caching/CORS and serve a restrictive CSP. Render
untrusted content as text. Uploads and raw byte-range responses are bounded.
Raw requests identify the frozen snapshot so a replaced task cannot return a
different trace to an older browser tab. No server path or shell endpoint.

## Acceptance

- HTTP upload, validated document, raw byte ranges and exact downloads with
  real Codex evidence and child sessions.
- Corrupt upload preserves the existing task; invalid ranges and stale snapshot
  requests fail; untrusted HTML renders as text; foreign origins are rejected.
- Browser test: file upload, lanes, event selection, search/filter, raw inspection,
  partial/unknown records and narrow viewport; inspect rendered screenshots.
- Native affected-crate format/check/tests and frontend pure timeline tests.

## Summary-first refinement

The user wants a human-readable review first and evidence on drill-down. Add a
summary card above the timeline. A separately submitted summary is a claim,
not verified evidence. In its absence show the last recorded root assistant
response, explicitly labeled as such; do not generate or imply a new summary.

Provide an example submission sidecar and schema outside bt-record's archive
contract: version, trace snapshot hash, required natural-language summary, and
optional generic metadata. The application accepting submissions requires the
summary. The general-purpose recorder and its `.bttrace` format remain unchanged.
Paper-specific rubrics and user confirmations belong to the external workflow.
The prototype can load this sidecar in the browser, verify its snapshot binding,
and show metadata in a collapsed disclosure. No domain-specific fields or grading
logic are added to the recorder. The website can adopt its own visual style.

## Verified outcome

Implemented `bt-record serve` with an embedded frontend and loopback-only native
transport. It opens one validated task without touching the recorder database.
The summary-first UI exposes session lanes, searchable activity/all-record views,
child filters, paired tools, source ranges and exact downloads. A generic optional
submission sidecar is implemented in the frontend only; its example schema and
agent instructions require a summary in the external submission workflow.

Validation:

- 36 native recorder tests pass, including HTTP uploads, byte-exact source/range
  responses, corrupt uploads preserving the active task, snapshot changes,
  local Host/Origin protection and upload/concurrency bounds.
- Six frontend tests pass for timeline ordering, untimed/inherited evidence,
  dense buckets, full record access, required summary validation and source-based
  fallback selection. Formatting, syntax, build and crate checks pass.
- Real Codex and Claude packages: six sessions and all 488 normalized event byte
  ranges match the original sources through HTTP. Partial snapshots remain
  explicit; corrupted uploads do not replace the active task.
- Browser file-picker upload, timeline selection, filtering and source inspection
  work. The downloaded Codex edit record matches its original 539 bytes exactly.
  The 390-pixel viewport has no horizontal overflow. Invalid UTF-8 is disclosed,
  and embedded script text is rendered literally with no injected script/dialog.
- The summary links to the actual root response at line 86. A sidecar for a
  different snapshot is rejected; the matching sidecar renders readable prose
  with metadata collapsed. The demo sidecar copies the recorded agent response
  and explicitly records that provenance; no new summary is invented.

Local evidence: `../belltower-research-20261020/experiments/task-viewer-20261029/`
contains the HTTP acceptance report, demo sidecar, fixture package and screenshots.
The native format and data contract remain unchanged. This is a local prototype;
website hosting, persistent submission metadata and domain-specific requirements
remain responsibilities of the consuming application.

## Chat-thread refinement

Make the main session the default readable conversation: user bubbles, assistant
prose, and collapsed adjacent tool/reasoning/status activity. Select child
sessions without interleaving their conversations. Keep the summary and shared
timeline as disclosures and retain the full searchable record view. Evidence
opens in an accessible dialog rather than occupying half the conversation.

Conversation order is source order within a session, including untimed records.
Tool results may be nested under a call only when its ID is unambiguous within
the same session and evidence origin; missing results and orphan results stay
explicit. No grouping changes stored events, timestamps, statuses or bytes.
Unknown and context records remain accessible in All records. Filtering must not
invent a missing result. Pagination bounds rendering for long conversations.

Reference: existing openai/codex clone at c465563, particularly TUI
history_cell/{activity_group,activity_details,messages}. The public checkout
contains the terminal UI, not the desktop web UI. Reuse the interaction pattern,
with original browser presentation and no new runtime dependencies.

Exit tests: grouping across messages, same-ID collisions across sessions/origins,
missing and out-of-order results, untimed source order; existing native/HTTP
checks on real Codex and Claude packages; browser conversation, child switch,
tool expansion, raw drill-down, record search and narrow-layout checks.

### Chat outcome

Implemented the conversation-first presentation with child-session tabs, user
bubbles, safe assistant prose (including tables), expandable activity and paired
tool results. Original evidence opens in a dialog; summary, timeline and full
records remain available. No archive, adapter or Rust transport changes.

Validation: 36 native tests and eight frontend tests pass; build, crate check and
format checks pass. The real Codex/Claude HTTP acceptance report checks all 488
source ranges across six sessions, with exact raw bytes and partial-snapshot
handling. Browser checks cover Codex grouped calls/results, the failed file-read
record and raw dialog, child conversations, full-record search, real Claude
upload and its result table, and a 390-pixel viewport without horizontal overflow.
Evidence: `experiments/task-viewer-20261029/chat-results.json` and `chat-view.png`
under the sibling research directory. The real traces were reused; no new model
runs were needed for this presentation-only change.

## Readable tool activity and simpler review

Add a small presentation-only formatter for command inputs, file edits/patches,
and tool output envelopes. It must never execute recorded scripts or infer that
a requested edit succeeded. Literal commands/patches in Codex scripts are labeled
as inputs; structured FileChange records are separate observed evidence, never
joined to a call by timing. Keep unknown fields and unsupported formats available,
with exact source links on every formatted input/result/change. Exit codes and
reported errors take precedence over outer script completion. No native data
contract or adapter changes.

Make Summary and Timeline open at the top. Remove duplicated conversation labels
and explanatory chrome; retain incomplete-evidence warnings, session navigation,
All records, and source drill-down. Test real Codex nested execution outputs,
patch changes, Claude Bash/Read/Write/Edit and failures, unknown formats, inert
script/HTML, missing results and preservation of the source projection.

### Readable-tools outcome

Commands and file operations now appear directly in activity rows; expanded rows
show decoded output, individual exit codes, requested patches and before/after
edits. Explicit Codex FileChange records have their own source-linked rows. The
formatter is an inert browser projection; raw evidence and the v1 contract are
unchanged. Summary and Timeline open at the top, with duplicate labels and the
redundant lower All records button removed.

Validation: 36 native and 15 frontend tests pass; format, check and build pass.
Saved Codex/Claude acceptance still verifies all 488 source ranges and six full
session downloads byte-for-byte. Browser verification covered Codex's failed
file read (Exit 1, readable output, original 1,796-byte record), recorded
intervals.py changes, Claude's summarize.py replacement and reported result,
and a 390-pixel viewport with no horizontal overflow or browser errors.
Screenshots and tool-display-results.json are in the sibling research project's
experiments/task-viewer-20261029 directory.

## Linked task conversations

Keep a bounded summary preview above the task timeline and source-ordered chat.
Timeline selection must switch sessions, reveal the containing activity group
(including paired results and paginated content), and focus the exact chat item.
Evidence remains a separate, one-click action. Show failed calls and unmatched
results in collapsed group summaries. Link captured children at unambiguous,
recorded delegation results; ambiguous or unsupported links remain available in
task navigation. A child breadcrumb returns to its delegation point. Preserve
session reading position when switching tabs. No dependencies, archive changes,
new generated summaries, or inferred execution success.

Exit checks: focused presentation tests for pairing, failures, missing results,
conservative child association and paginated jumps; native crate checks; real
Codex/Claude archive and exact-byte HTTP acceptance; browser checks of both
traces, timeline-to-chat navigation, child return and raw evidence.

### Linked-conversations outcome

Summary previews are bounded and expandable. Chat keeps readable tool groups,
now with failed/unmatched indicators. Recorded Codex and Claude delegation
results link captured children beside their activity group, with a breadcrumb
back to the exact parent call. Tabs retain reading position and expanded groups.
Timeline clicks in Conversation reveal/focus the exact message, call or nested
result across sessions and pages; Evidence remains a separate raw-source dialog.
Search is available directly in chat. No dependencies or package changes.

Validation: 36 native and 18 frontend tests pass; format/check/build pass. Real
Codex/Claude packages resolve all four child links and all 209 chat destinations
(including inherited activity). HTTP acceptance verifies 488 exact ranges across
six sessions, corrupt-upload recovery and a partial snapshot. Browser checks
cover Codex's Exit 1 command and 1,796-byte original result, cross-session jumps,
child return, Claude's before/after edit and 917-byte result, summary expansion,
and child navigation at 390px without horizontal overflow or console errors.
The final served assets were compared byte-for-byte with the workspace. Evidence
is under `experiments/linked-viewer-20261030` in the sibling research directory.
Existing real runs were reused; no additional model calls were required.

## Contained chat workspace

Match the supplied sketch: viewport-height page, bounded summary above a framed
chat with its own scrollbar. Keep timestamps, grouped expandable tools, child
links and raw evidence. Timeline becomes a compact disclosure so the conversation
has useful space by default. Search sits at the bottom of the read-only chat.
Long messages, summaries and tool sections have bounded previews, reversible
expansion and bounded scroll areas. Session reading positions, pagination and
timeline jumps must target the chat scroller and nested activity scrollers, never
move the document. Preserve the native reader and unchanged evidence contract.

Validate both saved real traces in the browser, including long prompts, tool
output, child return, timeline jumps, summary expansion and small viewports;
check that document height stays fixed and content remains reachable.

### Contained-chat outcome

The viewport now contains a bounded summary and a framed chat with independent
scrolling, timestamps, session tabs and a bottom search field. Long user setup
messages start with one line; ordinary messages, tool sections and the summary
have bounded previews with full-text expansion and Show less. Expanded text and
tool groups scroll internally. The timeline is a compact overlay that closes on
selection, retaining chat space even on short screens. Timeline and child-return
navigation scroll the chat and nested tool group, leaving the document fixed.

Validation: 36 native and 19 frontend tests pass, plus format/check/build. Real
Codex and Claude HTTP acceptance still verifies all 488 exact source ranges.
Browser checks cover previews/expansion, Codex's failed command, nested result
navigation, Claude's file edit and exact 917-byte result, child return, and the
full-record list. Document height equals viewport height at normal size,
390×700 and 820×600; summary expansion preserves independently scrollable chat.
The final served assets match the workspace. Screenshots and verification results
are under `experiments/contained-chat-20261030` in the sibling research directory.

## Minimal chat surface

Remove the timeline, full-record mode, evidence inspector/buttons, summary upload,
provenance captions, task statistics and footer from this prototype UI. Keep the
native validated package and exact-source endpoints unchanged. Show only a bounded
summary and chat with one session navigation row, timestamps, expandable tool
activity, child links and search. Keep actual incomplete-capture notices concise.
Search filters the current conversation, preserves tool call/result context,
highlights literal case-insensitive matches safely, and reveals matches beyond
collapsed previews. No new dependencies. Validate literal/Unicode search, real
Codex and Claude chat/tool matches, clearing search, child switching, fixed-height
layout, and absence of the removed controls.

### Minimal-chat outcome

The viewer now shows a summary, one main/child-session navigation row, and the
scrollable chat with expandable messages and tool groups. Timeline, evidence
controls, full-record mode, summary upload and descriptive captions are removed.
Search highlights literal case-insensitive matches, opens matching tool groups,
keeps their call/result context, and reveals matches beyond normal previews.

Validation: 36 native and 21 frontend tests pass, plus format/check/build. Real
Codex/Claude HTTP acceptance verifies all 488 source ranges across six sessions,
including partial snapshots. Browser checks verify Codex command/output matches,
Claude child-session edits and long-message highlights, expansion, child switching,
clearing search and no console errors. Document height equals viewport height at
normal size and 390×700, with no horizontal overflow at the narrow size. Results
and screenshots are in `experiments/minimal-chat-20261030` in the sibling research
directory. The local viewer is refreshed with the real Codex example.

## Nested scroll handoff

Load the real Claude example and remove scroll containment from message bodies,
tool groups and tool output. Retain containment on the outer chat so the summary
and page stay fixed. Use native CSS scroll chaining, with no wheel interception
or new dependencies. Verify wheel gestures over short messages and at nested
scroll boundaries, plus tool expansion and child navigation on the real trace.

Verified on the real Claude task: scroll gestures over a child message move the
chat; a tool result scrolls its group to its 247px boundary, then further gestures
move the outer chat (842.5px) while document scroll stays zero. Main/child switching
and expandable commands remain usable. Native format/check/build and all 36
recorder tests pass. The served CSS matches the workspace and the viewer is left
open on the Claude task.

## Recorded child names and Hub compatibility

Use existing explicit task names first, then a recorded name or description from
a uniquely linked delegation call. Never infer a role from prompt text or timing;
missing/ambiguous links retain the generic label. This is a display projection,
not a change to task identities or raw evidence. Test valid Claude Agent/Task
descriptions, explicit-name precedence, malformed inputs and ambiguous links.
Review the current Hugging Face Agent Traces and Session Traces Format guidance
against native extraction and packaging. Verify original Codex/Claude JSONL can
be recovered from real packages locally; distinguish supported source formats
from unverified hosted rendering and the custom whole-task archive.

Outcome: Claude's tabs now use "Implement summarize.py fix" and "Review
summarize.py against rubric" from its Agent calls; Codex retains implement/review.
The browser is refreshed on Claude and child navigation is verified without console
errors. 22 frontend and 36 native tests pass, plus format/check/build. A local
import/extract check on six real sessions matches source hashes and lengths and
parses the recovered native JSONL. The Hugging Face review is documented in
`docs/subsystems/hugging-face-traces.md`; hosted rendering and custom `.bttrace`
ingestion are not claimed. Results and screenshot are in sibling research
`experiments/hf-review-20261030`.
