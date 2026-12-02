# A self-hosted Belltower for teams

A scientist should be able to run Belltower in a project directory. A lab should be able to install the same release once, invite collaborators, and give each project a shared computer. Both use the same harness and trace format.

A **workspace** owns the computer and files. A **chat** has an audience and a history. A private chat can produce a figure that everyone in the workspace can open. Exporting the chat includes its subagent sessions for offline review.

## What works today

| Installation | Identity and access | Providers and evidence |
| --- | --- | --- |
| A developer's computer | The local user opens a project, runs the CLI or connects a browser with the native server token. Commands run with that user's permissions. | A local reasoning model or a configured API connection can use independent search credentials. The native journal exports to the offline viewer. |
| A team using the reference host | The gateway verifies direct ORCID sign-in or the pilot's author.link handoff. Invitations grant workspace access. The gateway checks chat audiences for both parent and child sessions. Project files are shared across the workspace. | An administrator supplies credentials. Each workspace gets its own controller, journal, Docker worker, and files volume. The same native trace records people, models, tools and child sessions. |

A lab can install the reference host from this repository with its own ORCID registration. Institutional OIDC and restoring onto replacement workers remain future work. Docker-backed journals bind to the exact worker container. Restarting that container preserves the binding. The reference host restricts each controller to its configured model connection. Children inherit their parent's connection and model by default, and can select another model on that connection. [Host setup and keys](../../deploy/reference-host/README.md) · [Workspace binding](../../crates/bt-session/src/store.rs) · [Child connection selection](../../crates/bt-server/src/agent_tools.rs)

## What goes in the repository

| Part | Responsibility |
| --- | --- |
| Native harness | The Rust runtime orders turns and applies tool approvals. `bt-session` owns the journal, including raw model output. The server streams committed events to clients. `bt-auth` resolves provider credentials. [Harness architecture](../architecture/overview.md) |
| Team host | Add one optional Rust package, `crates/bt-host`, with modules for human sign-in, access, and workspace management. It serves the existing UI and calls the private native server through its authenticated protocol. |
| Workspace execution | Keep the local-directory and Docker backends. A hosted workspace keeps a journal and project volume. While active, it runs one native server and one worker. Chats and subagents share that worker. [Execution design](./scientific-workspace.md#workspace-execution) |
| Clients and installation | Keep the terminal, browser client, and offline viewer. Ship their assets, native binaries, and matching worker image from one release. Put reusable service definitions, network policy, and sample settings in `deploy/`. Operators supply site settings and secrets. [Install guide](../install.md) |

Rust lets the host reuse Belltower's typed HTTP client and SQLite tooling. The dependency runs from host to harness, so a change to sign-in stays in the host. HTML, JavaScript, and CSS suit the browser, service files describe installation, and Python works well for black-box tests. Scientists choose their own analysis language.

## Delivery order

### 1. Make the working system reproducible

The repository now contains the native browser client, recorder, worker image, and assay test. The [reference gateway](../../deploy/reference-host/README.md) starts from an empty database and exercises the same HTTP interface as the pilot. Its browser assets come directly from the Rust crates. The pilot history import stays specific to that deployment. Use the reference gateway until the Rust host passes the same external tests.

From a clean checkout and empty state, build the worker and binaries, run the sign-in and access tests, and run the existing scripted assay locally and in Docker. Both must yield a blank mean of **2**, corrected means of **6 and 11**, a difference of **5**, and identical SVG bytes. [Assay acceptance test](../../scripts/workspace_assay_acceptance.py)

### 2. Make sign-in and collaboration portable

For an independent site, the reference host signs people in directly with the site's ORCID public API client. The operator registers the HTTPS callback and supplies the initial owner's iD. The host owns OAuth, invitations, and browser sessions. Both direct ORCID and the pilot's author.link adapter supply the same verified participant identity to the harness.

One checkout should build the native binaries and matching worker image, keep site settings and provider credentials in a private directory outside the checkout, and start the gateway on loopback behind the operator's HTTPS proxy. Repeating setup must preserve credentials, ownership, and workspaces. Verify the installation from a fresh clone, including a browser-bound callback, an invitation, and separate model and search configuration.

On a shared server the gateway and its controllers can run in a container backed by a dedicated service account's rootless Docker engine. The site's Unix socket controls only that engine. Each workspace still gets its own worker and files volume. Publish the gateway on host loopback, terminate HTTPS in the site's reverse proxy, and keep the machine's other container engine out of the application. Test workspace creation, file access, and which engine owns the worker.

The collaboration and hosted workspace specs give membership different owners. Adopt one rule in both. The host verifies the person, checks their workspace and chat access, and supplies their ID to the harness. The harness checks any approval against the pending tool call and chat policy and records the decision. Membership lives in the host database. Attribution lives in the trace. [Collaboration design](../architecture/participants-and-collaboration.md#collaboration-is-owned-by-the-harness) · [Hosted audiences](./scientific-workspace.md#hosted-workspaces-and-chat-audiences)

Port sign-in, invitations, and a human-only chat first. Keep the author.link ORCID handoff as one adapter. Use a maintained OpenID Connect (OIDC) library for institutional sign-in and offer a tested Keycloak recipe for labs running their own login service. Map the verified issuer and subject to a durable participant ID. Preserve pilot IDs across upgrades and display-name changes. [OIDC identity rules](https://openid.net/specs/openid-connect-core-1_0.html#ClaimStability) · [Self-hosted Keycloak](https://www.keycloak.org/server/containers)

Test two people mentioning each other without calling a model. A third workspace member can open a shared figure. Access checks must deny that member the private chat, its child stream, and its export. Interrupt creation between saving the native session and its audience. Retrying must produce exactly one chat with the intended audience.

### 3. Make workspaces durable

Today a Docker-backed journal is bound to an exact container ID. Give the workspace a lasting ID and store its journal-to-volume association outside agent-writable files. On worker replacement, verify the volume and exclusive controller ownership before resuming. Record which worker actually ran the task. [Current journal binding](../../crates/bt-session/src/store.rs)

Test that a replacement worker can resume with the correct volume and that recovery refuses a different volume or a second writer. Interrupt a turn just after a file write. Reconnecting must show the stored result or an explicit interruption. Count the writes to verify it happened once.

### 4. Give the shared computer controlled internet access

The reference host now offers offline execution and an optional public-web Docker bridge. The host firewall permits public IPv4 HTTP and HTTPS for package installs, code, and data downloads. It blocks connections to the host and other workers. The gateway switches existing workers in place so journals retain their container bindings. Install project libraries on the persistent volume. Model and search credentials belong to the controller. [Configure and test workspace networking](../../deploy/reference-host/README.md#give-workspace-commands-public-web-access)

Reuse the controller's Exa and OpenAI search adapters and direct HTTP or Exa fetch. For explicit uploads and dataset imports, record the actor, source, destination, size, and content hash on success, or the failure. The volume holds the dataset and the trace holds the evidence. [Web retrieval tools](../subsystems/tools-context-and-approvals.md#web-retrieval-providers) · [Portable trace contents](../subsystems/portable-task-contract.md#contents)

Have one person install a package and another import it from a different chat. Verify that a second workspace has separate files and packages, its worker is unreachable from the first, and offline analysis still works.

### 5. Ship and restore one complete installation

Support one Linux machine with Docker, SQLite, systemd, and an HTTPS reverse proxy. Compose can start optional services such as the lab's login service. The installer should take an administrator from a release to a verified owner, an invitation, and a working chat.

Replace the pilot's fixed hostname and OpenRouter selection with installation settings for the public URL, sign-in provider, native model connection, storage, and network policy. Use the selected connection for the picker, main turns, and child defaults. Check streamed tool use and disclosed reasoning on the actual endpoint. [Provider contract](../subsystems/providers-auth-and-models.md#provider-model)

Rehearse an upgrade on a disposable installation. Pause writes and take a consistent backup of the access database, journals, and volumes. Include the login service's state if self-hosted. Restore on another machine, supply its secrets, register its sign-in callback, and reopen the same authorized chats and files.

## Release test

Run the plate-reader task on **author.link with ORCID and OpenRouter** and on **a fresh installation with its own issuer and a local reasoning model**. Exercise the local model directly and through LiteLLM. Use two people and a subagent. Verify the known means and figure, switch models on the pilot, and check that a standing approval applies only in its chat. Open the export offline and check names, mentions, answering models, and the child report. Compare raw evidence byte for byte after export and import, and open an older trace. [Assay inputs](../../examples/workspace-assay) · [Task viewer](../subsystems/task-web-viewer.md)

Also run the local CLI in a project directory on a machine without Docker or team sign-in. Consider Kubernetes when a host needs to place workspaces across multiple machines. That change belongs in workspace management.
