# Belltower documentation

Belltower runs an agent on a computer you choose. OpenSci handles sign-in and connects people to hosts. The host runs the work and keeps the journal. A chat can also be just people.

## Start here

| I want to… | Guide |
| --- | --- |
| Install Belltower | [Mac app](install.md#install-the-mac-app) · [Mac CLI](install.md#install-the-mac-cli) · [Linux](install.md#host-on-a-linux-server) · [Windows](install.md#install-the-windows-cli) |
| Choose a model, search service or lab gateway | [Provider setup](install.md#choose-providers) · [Custom endpoints](install.md#custom-model-providers) · [Key storage](development/auth-storage.md) |
| Run on a second computer | [Linux host](agent-install.md) · [Mac host](../deploy/desktop/README.md) |
| Invite a collaborator | [Chat access and shared files](collaboration.md) |
| Check how an answer was produced | [Trace specification and worked assay](session-trace.md) · [Offline viewer](subsystems/task-web-viewer.md) |
| Record another harness or grade a run | [Standalone recorder](subsystems/standalone-recorder.md) · [Native evaluations](subsystems/native-evaluations.md) |

## Develop and operate Belltower

Start with the [system diagram, component ownership and platform matrix](architecture/system-map.md). It follows a request from a single user and then a pair of collaborators. The [architecture overview](architecture/overview.md) describes the invariants.

| Area | Implementation and contracts |
| --- | --- |
| Clients | [Launcher and TUI](subsystems/launcher-and-tui.md) · [TUI architecture](subsystems/tui-architecture.md) · [Mac and web navigation](development/ui-flows.md) |
| Server | [Core, protocol and API](subsystems/core-protocol-and-server.md) · [OpenAPI](api/README.md) · [Example client](examples/reference-client.md) |
| Agent | [Session, runtime and agent](subsystems/session-runtime-and-agent.md) · [Context, tools and approvals](subsystems/tools-context-and-approvals.md) · [Subagents](architecture/subagents-and-session-graphs.md) |
| Integrations | [Providers and models](subsystems/providers-auth-and-models.md) · [Provider checklist](development/provider-integration-checklist.md) · [MCP](subsystems/mcp.md) |
| Evidence | [Event write path](architecture/event-taxonomy-and-write-path.md) · [Provider output](architecture/provider-output-and-transcript-model.md) · [Portable tasks](subsystems/portable-task-contract.md) · [Telemetry](subsystems/telemetry-and-exports.md) |
| Hosting | [OpenSci router](../deploy/routed-host/README.md) · [Independently operated team site](../deploy/reference-host/README.md) |
| Verification | [236 user journeys](development/journeys.md) · [Terminal tests](development/tui-testing.md) · [Release checks](development/releasing.md) |

For contributions, read [AGENTS.md](../AGENTS.md), the [developer guidelines](development/developer-guidelines.md) and the [source-of-truth matrix](development/source-of-truth-matrix.md). [Planning](planning/current-sprint.md) describes work to verify. [Historical records](history/README.md) preserve previous decisions and observations.
