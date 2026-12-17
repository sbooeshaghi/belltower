# Release verification

The current focus is reliable chat delivery, account isolation and evidence fidelity across the CLI, desktop and hosted clients.

| Question | Where to verify |
| --- | --- |
| Which component owns a behavior? | [System map and platform matrix](../architecture/system-map.md) |
| What can a guest see and do? | [Collaboration guide](../collaboration.md) and the host permission tests |
| What survived a cancellation, interrupted stream or retry? | [Trace contract](../session-trace.md) and the session, provider and client tests |
| Which user paths have been exercised? | [Numbered journeys](../development/journeys.md) and [GUI scenarios](../development/ui-flows.md) |
| Is a particular build ready to distribute? | [Release checks](../development/releasing.md) and the runs attached to that commit |

Keep results tied to the tested revision, platform and account type. Repeat affected scenarios after fixes. Check the actual public downloads after a release. The [archive](../history/README.md) keeps prior decisions and their original verification scope.
