# Documentation source of truth

| Question | Authority | Update alongside it |
| --- | --- | --- |
| What does this revision actually do? | Code and focused tests, including shipped commands, browser assets and runtime registrations | [Subsystem guides](../subsystems/), operator instructions and [journeys](journeys.md) |
| What makes a valid recording? | [Session trace specification](../session-trace.md) and [schemas](../../schema/) | Writers, readers, fixtures, replay, export and telemetry |
| Who owns a decision? | [Architecture overview](../architecture/overview.md) and [system map](../architecture/system-map.md) | Affected contracts, callers and subsystem guides |
| How does the server interface work? | Protocol types, handlers and [generated OpenAPI](../api/README.md) | Client libraries, web and terminal callers and examples |
| What ships? | [Release workflow](../../.github/workflows/release.yml), download bytes and platform checks | [Install guide](../install.md), website, [release procedure](releasing.md) and platform matrix |
| How do we work on the repository? | [AGENTS.md](../../AGENTS.md) and [developer guidelines](developer-guidelines.md) | Test and development instructions |
| What remains to be done? | [Target requirements](../planning/target-implementation-goals.md) and [current verification scope](../planning/current-sprint.md) | Planning and parity notes |

If code violates an architectural invariant, fix it or explicitly revise the invariant with its consumers and tests. Resolve ambiguous decisions in the architecture guide before propagating them. Describe future behavior as planned. Keep dated audits and superseded decisions in [history](../history/README.md). Test results there apply only to the recorded revision.
