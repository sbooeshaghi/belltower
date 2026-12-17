# December 2026 harness review

Three independent reviewers examined the 21 changes from `8861d9f` through `280101c`. They followed the trace from a provider request through a long turn, a delegated task, a workspace fork, and the live and offline readers. This is a record of findings and regressions. The [session trace specification](../session-trace.md) defines the portable contract.

## Changes reviewed

- **Accounting and limits.** Per-call billing evidence, task and child budgets, and the workspace usage bar.
- **Model inputs and tools.** Post-tool compaction, exact message recall, paged raw chunks, numbered web excerpts, opt-in planning, discovered tools, and input/output limits for the selected route.
- **Collaboration.** Lifetime subagent allowances, graph navigation and closable tabs, report deduplication, and paging and searching long conversations.
- **Providers and credentials.** Resolving aliases and pins, recording the answering model, displaying advertised retention for the served catalog, and managing provider keys through the installation owner's credential store.
- **Portability.** Forking into an independent workspace with optional files, retaining the source event, and reading native task evidence offline.

## Findings and fixes

| Area | What could go wrong | Fix and regression |
| --- | --- | --- |
| Forking a task | A fresh workspace could recover a pending child instruction or reuse a tool approval from the sender, even when the fork point preceded the delegation. | Each imported member with history has a recorded boundary. The controller can act on work admitted on the receiving side. A server regression forks before delegation, reopens the checkout, issues new work, then packs and restores it again. It checks the original instruction and approval remain inspectable. [Fork contract](../architecture/session-bundles-and-trace-sync.md#branching-across-bundles) |
| Portable checkpoints | A text-only session with a post-tool checkpoint could declare v1. A reader using the published schema rejected its own producer's output. | Checkpoints and post-tool compaction require inner event format v3. Ordinary text and image-only sessions can still use v1 and v2. The export suite exercises both triggers, with and without a checkpoint, and compares imported evidence byte for byte. Remote heads use their own format version. [Version rules](../session-trace.md) |
| Input budgeting | Reasoning blocks actually replayed to a model could count as zero input. In a parallel tool batch, the first proposals could also be omitted from the preview budget. | The adapter selects what it will replay for that connection, model and route. The context builder accounts for those selections and all proposals in the latest batch. Manual compaction can use the same selection without credentials. The tests cover matching and foreign replay and a two-call batch that only fits when a result is previewed. [Context contract](../subsystems/tools-context-and-approvals.md) |
| Cost and duration | An OpenTelemetry export could retain a catalog estimate after the journal received a different charge. A later receipt could lengthen the turn in a trace collector. | JSON and protobuf exports use the same SQLite snapshot. Tests check a late zero, an interrupted call, separate paid attempts, and the recorded finish time. Receipts retain their original timestamps. [Telemetry contract](../subsystems/telemetry-and-exports.md) |
| Budget checkpoints | Finishing a budgeted turn decoded the entire chat, including unrelated tool output and earlier turns, while holding the store lock. | The reader uses the existing turn index to select the four kinds of events used by the checkpoint. Tests cover older events with a payload-only turn ID, restart and unrelated history. [Budget reader](../../crates/bt-session/src/store/budget.rs) |
| Queued follow-ups | A failed turn could leave a queued message beyond the browser's loaded history. Retrying the first message could hide the next one. | The latest window identifies the pending queue head from the controller projection. The browser refreshes it after a failure and checks the original event ID before offering a retry. Tests cover two queued messages, reload, out-of-order refresh and a historical fork. [Chat window](../../crates/bt-session/src/store/chat_window.rs) |
| Chat search | Clearing a search could leave the transcript on the old match and hide a streaming reply. | Closing search, clearing it or replacing the query discards the abandoned jump. Live updates continue while the user inspects history. [Browser regressions](../../crates/bt-web/tests/chat-window.test.mjs) |

## Compatibility decisions

- A verified, unchanged archive retains its original evidence and encoding. Continuing that history selects the format required by the resulting events.
- An independent workspace fork takes its authority from the receiving controller. An ordinary restore of a trusted native journal preserves locally recorded work. For old packages that predate per-member fork boundaries, use the fork operation to start an independent workspace.
- The inspector and telemetry exporter use the charge available in the journal at the time of the read. A provider can settle a call later. Exact tokenization and the provider's future charge are outside the harness.
- The audit found no need for another tool or a second history store. Search and fetch still record the provider result that the model received. Whether a model quotes a returned passage accurately is tested against that evidence.

## Offline verification

On a saved 575-event session containing a post-tool checkpoint, the native recorder restored all 155 evidence files byte for byte. A fresh fork identified the selected turn's original event ID and hash. The new bundle retained the original 575 event lines as an exact prefix, added its branch event, and validated all 576 records against the declared v3 schema. The six frozen v1 and v2 schema files matched the original v2 release.

These commands verify both public example archives from a checkout.

```sh
cargo run --locked --bin bt-record -- verify examples/recording/plate-reader.bttrace
cargo run --locked --bin bt-record -- verify examples/recording/multiplayer-plate-reader.bttrace
```

## Desktop and OpenSci follow-up

The desktop pass followed both entry points from enrollment and invitation through the team gateway to the native controller, worker, provider credential store, journal and offline reader. The [crate map](../architecture/overview.md#workspace-structure) and the earlier findings above cover the harness beneath both entry points.

| Area | Finding and disposition |
| --- | --- |
| Browser state | On one router origin, two hosts can serve copies with identical workspace, chat and participant IDs. Drafts, read positions and closed subagent tabs now include the host route in their storage scope. Direct installations and recorded examples keep their existing scope. The first chat listing also supplies notification positions. |
| Invitations | The browser checks membership before attempting redemption. A temporary host failure preserves the invitation. If the reply is lost after a successful redemption, opening it again resumes the existing membership. A successful reply identifies the workspace to open. Recorded examples only show workspace actions they can perform. |
| Sign-in and credentials | The original author.link adapter owns its optional public-profile refresh. Direct ORCID and routed hosts use the verified name from sign-in. The native launcher and client share the endpoint-first token file order, including the fallback for older installations. Provider keys still use the installation's existing CLI store. |
| Release and tests | The two-person routed test covers host enrollment, guest access, owner-only keys and reopening after a restart. Its Docker case retries a direct message with the same ID and verifies the attribution and single message in a native export. Both desktop packaging jobs explicitly install the Go toolchain. |

The existing Lean reconnect export verified offline with 221 events and 53 raw evidence entries. Its two terminal connections identified the same compiler process, one compiler start, exit status zero and a matching compiled object. Both public plate-reader archives also passed native verification. These checks can be repeated on the saved evidence without contacting a model.

Standalone server hosting, direct and container workers, historic event versions and existing operator-enrolled hosts remain supported. Each still has a reader, an installation, or a tested workflow. The old top-level project summary now points to the maintained module map.
