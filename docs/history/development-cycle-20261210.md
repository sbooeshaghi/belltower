# Belltower development and release profile

On December 10, 2026, publishing v0.1.7 took **51m 47s** from the tag push. The final Intel Mac preview became downloadable **1h 04m 16s** after the push. The largest controllable delays were a serial verification job, repeated builds of the same commit, and transferring finished Mac archives through the maintainer's laptop. [Release](https://github.com/sbooeshaghi/belltower/actions/runs/48663504124) · [Mac build](https://github.com/sbooeshaghi/belltower/actions/runs/48672106691) · [Published assets](https://github.com/sbooeshaghi/belltower/releases/tag/v0.1.7)

## Where time went

This checkout has no active pre-commit or pre-push hook. The measured clock starts when GitHub receives the tag.

| v0.1.7 measurement | Elapsed | Impact |
| --- | ---: | --- |
| Verification before any packaging started | 18m 08s | Source installation took 8m 54s, workspace tests took 4m 08s, and rerunning foundation checks took 2m 08s. |
| Longest successful platform package, x86 Linux | 18m 57s | Native binaries took 5m 47s, the two Docker images took 10m 29s, and packaging with validation took 1m 58s. The other platforms ran concurrently. |
| Apple silicon runner availability | 15m 01s on the first attempt | The job ended without a runner. A retry built the package in 7m 39s. Part of the first wait overlapped Linux builds. |
| Duplicate CI and Team runs on the tag | 24m 37s of summed job time | The same commit also ran both workflows on the main push. These jobs overlapped in wall time. |
| Publication and public Linux installer check | 31s and 1m 29s | Ubuntu exercised Docker. Oracle Linux 9 exercised a new installation without Docker. |
| Mac build, then transfer of both previews | 4m 48s for the build and 7m 38s from build completion to final upload | The two ZIPs totaled 777 MiB. GitHub and the staging host can exchange them directly. |

The job times come from both release attempts and the main and tag runs. Release v0.1.4 took about 33 minutes and v0.1.6 about 35. On v0.1.7 the local router test log spans about one second. The local staging manifest was written 1h 03m after the tag, while Mac assets were arriving. An operator's sudo prompt and the subsequent live activation require a separate measurement. [v0.1.4](https://github.com/sbooeshaghi/belltower/actions/runs/48455863008) · [v0.1.6](https://github.com/sbooeshaghi/belltower/actions/runs/48606428737) · [Main CI](https://github.com/sbooeshaghi/belltower/actions/runs/48663504231) · [Tag CI](https://github.com/sbooeshaghi/belltower/actions/runs/48663504125) · [Main Team installation](https://github.com/sbooeshaghi/belltower/actions/runs/48663504545) · [Tag Team installation](https://github.com/sbooeshaghi/belltower/actions/runs/48663504328)

## Development loop

Run the smallest behavioral check that exercises the changed boundary. Pull requests and pushes to main run the full Rust and team workflows. To check a branch before opening a pull request, run CI and Team installation manually from Actions. Release can reuse only the checks from a push to main at the exact source revision. A tag produces the distributable CLI, host runtime and desktop apps. OpenSci can stage a web-only update from its matching source revision. Changes to a packaged host or desktop client need a corresponding build. [OpenSci deployment](../../deploy/routed-host/README.md) · [Desktop packaging](../../deploy/desktop/README.md)

| Change | First local check |
| --- | --- |
| Chat, folders, members or recorder UI | `node --test crates/bt-web/tests/*.mjs crates/bt-recorder/tests/*.mjs deploy/routed-host/*.test.mjs` |
| Mac navigation, sign-in or invitation handoff | `sh deploy/desktop/test-navigation` |
| Model adapter or model streaming | `cargo test --locked -p bt-providers` |
| Web search or fetch adapter | `cargo test --locked -p bt-tools --test web_providers` |
| Model and web tools used together by two scientists | `cargo test --locked -p bt-server tests::approval_batch::two_clients_resume_weather_batch_after_restart_and_export_both_results -- --exact` |
| Session storage, replay or evidence | `cargo test --locked -p bt-session` |
| Terminal behavior including cancellation | `BELLTOWER_TUI_ACCEPTANCE_TURNS=3 bash scripts/tui_acceptance.sh tmux` |

On the development Mac, the 93 Node cases took **1.47s** and the native WebKit navigation test took **3.08s**. Both use isolated fixtures. In CI the foundation runner now reads the outcomes of the full Rust suite, including the owning binary and the successful result of each required case. Checking a recorded full run locally took **0.19s**. A missing, ignored or failed required case blocks it. Standalone `make acceptance` still runs test bodies. With Cargo caches warm, one run of the old standalone check took **100.28s** and one run of the revised check took **89.22s** on the same Mac, including the new provider coverage.

## Release changes

- Resolve the tag once. Start the five packages and the fresh Linux installation in parallel. Confirm both CI and Team installation succeeded on the exact source commit before publication. A matching push to main can supply those results. A standalone tag or an unavailable lookup runs the suites within the release. An in-flight main run must finish successfully. [Release workflow](../../.github/workflows/release.yml)
- Clippy type-checks all Rust targets. The workspace suite includes agent purity and host-controller tests. Clean host installation keeps its own destination and can reuse Cargo build artifacts from the earlier installation in that job. Windows process containment, Chromium and native WebKit remain required before publication. [CI](../../.github/workflows/ci.yml) · [Team checks](../../.github/workflows/team-installation.yml)
- The Mac workflow verifies the published musl runtime for each architecture, checks both ad-hoc-signed preview bundles, and attaches them to the release. A retry checks existing assets by digest. Packaging historical GNU-only preview tags is outside this workflow. The staging host verifies its downloads before an operator activates OpenSci. [Mac workflow](../../.github/workflows/desktop.yml)

Replaying the v0.1.7 job durations with this dependency order gives **about 20 minutes from tag to CLI publication** under normal runner availability. This is a forecast. The original verification and slowest successful package alone took 37m 05s in series. The next tag will supply an end-to-end measurement. The 10m 29s Linux image build is the next place to experiment with per-architecture Docker layer caching. Keep the packaged-runtime startup, isolation and checksum checks in that experiment.

For OpenSci, record when the stage verifies, when the operator starts activation, and when the public health check succeeds. The previous stage assembled its manifest and activation checks in release-specific scripts. A reusable staging command could retain the expected previous-file hashes and release checksums while removing that repeated operator work.

## Test review against the product

An independent agent inventoried all six workflows, 23 Rust crates, 13 Node test modules, 13 top-level Python host test files, and the standalone acceptance drivers. The baseline had 954 Rust test declarations across 108 source files. The reviewer traced selected assertions to their writers and consumers. Platform-specific and credentialed checks have different execution requirements.

The review covered the following ownership boundaries.

| Boundary | Code exercised | Behavior worth keeping |
| --- | --- | --- |
| Agent loop and workspace | `bt-agent`, `bt-core`, `bt-context`, `bt-runtime`, `bt-tools`, `bt-workspace`, `bt-mcp` | Provider-independent orchestration, the selected working directory, tools, approvals, cancellation and instructions. |
| Providers and credentials | `bt-auth`, `bt-models`, `bt-providers`, `bt-readiness` | Model selection, credentials, discovery and truthful completion across provider implementations. |
| Local and remote clients | `belltower`, `bt-tui`, `bt-web`, `bt-hostctl`, `bt-client`, `bt-routed-client`, `bt-server`, `bt-protocol`, both Python hosts and the native desktop shell | Each interface reaches the same session with the intended identity, files and access rights. OpenSci routes to that host. |
| Scientific evidence and its consumers | `bt-session`, `bt-recorder`, `bt-eval`, `bt-otel` | Recover the inputs, tool results and outputs of a run. Export, evaluate and inspect that evidence without coupling the harness to a particular consumer. |

| Product behavior | Review finding and decision |
| --- | --- |
| Choose a model, a search backend and a fetch backend independently | The two-client approval test uses a separately configured model, OpenAI for search and Exa for fetch, then reopens the session and verifies both tool results in exported evidence. It and the web-provider adapter suite are now named foundation checks. [Cross-provider test](../../crates/bt-server/src/tests/approval_batch.rs) · [Adapter tests](../../crates/bt-tools/tests/web_providers.rs) |
| Work on the same project files from different interfaces | The existing local and container assay compares actual figure bytes and recorded evidence. Team CI now checks both the default workspace root and a selected subfolder. [Assay](../../scripts/workspace_assay_acceptance.py) |
| Trust a scientific result after a disconnect, crash or replay | Team CI now runs all four native process-failure cases against the binaries it just built. They preserve received bytes, catch malformed or reasoning-only responses, and check that restart does not issue a second model request. [Evidence acceptance](../../scripts/evidence_acceptance.py) |
| Tell whether the model actually answered | A transcript search could match the user's own prompt before the assistant answered. The live test now requires a completed turn and the final assistant text on the right branch and turn. The TUI cancellation check now matches the serialized assistant role. Both scripts finish building their binaries before starting UI timeouts. [Live check](../../scripts/live_acceptance.sh) · [TUI check](../../scripts/tui_acceptance.sh) |
| Distinguish exercised features from credentialed checks | The real keychain test formerly returned success when disabled. It now appears as ignored until run with an unlocked OS keychain. The real OTLP export also has an explicit credentialed gate. [Keychain test](../../crates/bt-auth/tests/storage_backends.rs) |
| Maintain the current data format | Removed the prototype `trace_id` conversion together with its dedicated test. It scanned every stored event on database open even though the current writer never emits that top-level field. Current replay, import, rollback, identity and cross-client evidence checks stay in the suite. [Session store](../../crates/bt-session/src/migration.rs) |

The subsequent storage cleanup removed the pre-composite-key approval conversion,
old cost-budget rewrite, and directory-backed remote reads. Current checks cover
session-scoped call IDs, zero-cost budgets, and incremental remote push/pull. The export named `legacy-bundle` is a current public option, and the recorder fixture called `old.bttrace` is produced by today's writer. A filename alone is insufficient grounds for deleting coverage. [Projection tests](../../crates/bt-session/src/store/tests.rs) · [Remote storage](../../crates/bt-session/src/sync.rs) · [Recorder fixture](../../crates/bt-recorder/tests/portable.rs)

Two meaningful checks still run separately. The real two-worker firewall test needs a Linux host with the documented network configuration. The desktop Chromium navigation fixture exercises UI flows beyond the routed transport tests. Use the firewall check for networking changes and the UI fixture for navigation changes. [Network test setup](../../deploy/reference-host/README.md) · [Desktop UI fixture](../../deploy/desktop/test-chat-navigation.mjs)

## Verification of this change

The updated workspace passed 948 Rust tests on macOS, with the OS keychain and credentialed OTLP tests explicitly ignored. The Node suite, native WebKit navigation, terminal cancellation/export, Clippy and OpenAPI drift checks passed. An isolated model completed a real turn through the CLI and server. The same fixture rejected a token that appeared only in the user's message.

The local and nested Docker assays each made seven tool calls and emitted 162 events. They produced byte-identical figures with a treatment difference of five instrument units. All four native process-failure scenarios preserved evidence across restart and export/import. The container run used the verified v0.1.7 worker from the installed preview in a disposable VM and the locally built harness binaries.

All six workflow definitions passed actionlint. The release lookup identified the original main checks and returned both fallback suites for an unknown commit. Offline checks rejected failed, cancelled and mismatched runs, missing or ignored foundation cases, and corrupt or incomplete preview inputs. They also exercised partial asset upload and retry. The release timing estimate and GitHub-hosted execution of this revision await its first tag.
