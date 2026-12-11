# Belltower acceptance journeys

Read a row with its setup below. Each row gives the user action, visible success criterion and the strongest observation available. **Pass** covers the specified environment and scope. **Fail** records an observed mismatch, including an identified code path. **Blocked** means part of the requested behavior still needs evidence. **Unsupported** identifies an unavailable combination. A fixture exercises a real interface against controlled data. An identity fixture cannot verify a production provider login. Status and scope matter more than a count of green checks.

## Environments and evidence

Baseline `42fc992` (v0.1.12). [CI](https://github.com/sbooeshaghi/belltower/actions/runs/48892410694) ran the Rust workspace and focused Windows tests. [Team installation](https://github.com/sbooeshaghi/belltower/actions/runs/48892410696) exercised the gateway, browser transport, Docker and scientific assays. [Release](https://github.com/sbooeshaghi/belltower/actions/runs/48892433646) built five CLI archives, verified two preview apps and ran the tagged installer. A separate [public installer run](https://github.com/sbooeshaghi/belltower/actions/runs/48898292242) used the advertised OpenSci URL on Ubuntu and Oracle Linux 9. A passed build alone is insufficient evidence for an interaction. The paths below identify the owning code and concrete checks. Use disposable projects, accounts and keys throughout.

| Setup | Interface, role and preconditions | Implementation and verification |
| --- | --- | --- |
| Install | Ordinary user, clean Linux x86-64 home, Docker when specified | [Linux installer and tests](../../deploy/routed-host/test_installer.py), [public job](../../.github/workflows/public-linux-install.yml), [release](../../.github/workflows/release.yml) |
| First | macOS Arm64 or packaged Linux, local user, clean terminal profile and loopback model | [Launcher](../../crates/belltower/src), [first-chat PTY](../../deploy/routed-host/test_first_chat.py) |
| Route | Linux host owner and separate guest, ORCID fixture, enrollment and outbound connector | [Router](../../deploy/routed-host/router.py), [router tests](../../deploy/routed-host/test_router.py), [desktop gateway](../../deploy/routed-host/test_desktop_gateway.py), [headless](../../deploy/routed-host/test_headless.py) |
| Key | Two disposable installations, owner and other account, controlled API endpoint | [Key service](../../deploy/routed-host/account_keys.py), [CLI transfers](../../deploy/routed-host/test_account_cli.py), [installation checks](../../crates/bt-readiness/src/installation_keys.rs) |
| Host | Packaged Linux native host, CLI owner, remote owner and guest clients. Docker for isolated projects | [Service and connector](../../deploy/routed-host/linux_service.py), [packaged handoff](../../deploy/routed-host/test_service_connection.py), [personal access](../../deploy/routed-host/test_personal_workspace.py) |
| Team | Linux, two verified participants and an outsider, shared host gateway, test model | [Gateway](../../deploy/reference-host/gateway.py), [membership](../../deploy/reference-host/test_store.py), [live collaboration](../../deploy/reference-host/test_host.py) |
| Mac | macOS WebKit, device owner with local and joined fixture workspaces | [Native shell](../../deploy/desktop/macos/main.m), [navigation fixture](../../deploy/desktop/macos/navigation_test.m) |
| Web | Hosted Chromium UI, owner unless specified, multiple fixture workspaces and a live task | [Shared views](../../crates/bt-web/src/workspace), [navigation](../../deploy/desktop/test-chat-navigation.mjs), [UI tests](../../crates/bt-web/tests), [invites](../../deploy/routed-host/invitation.test.mjs) |
| Wire | Chromium on Linux and WKWebView on macOS, invited user and enrolled fixture host | [WASM client](../../crates/bt-routed-client), [transport check](../../deploy/routed-host/test_browser_transport.py) |
| Term | Local terminal user, configured fixture provider, macOS tmux or Linux Rust input/render tests | [TUI](../../crates/bt-tui/src), [tmux driver](../../scripts/tui_acceptance.sh), [bindings](tui-testing.md) |
| Model | Linux, native operator, controlled local/remote providers and separate retrieval routes | [Readiness](../../crates/bt-readiness/src), [provider evidence](../../crates/bt-providers/tests/evidence.rs), [retrieval](../../crates/bt-tools/tests/web_providers.rs) |
| Native | Linux, local API client, private test server and journal, controlled providers | [Server cases](../../crates/bt-server/src/tests.rs), [runtime](../../crates/bt-runtime/src), [journal](../../crates/bt-session/src/store), [client](../../crates/bt-client) |
| Assay | Linux operator, native and nested Docker projects, fixture measurements and model | [Project binding](../../crates/bt-workspace), [figure oracle](../../scripts/workspace_assay_acceptance.py), [failure cases](../../scripts/evidence_acceptance.py) |
| Trace | Offline reader, Mac archive CLI or Linux export and recorder tests | [Recorder](../../crates/bt-recorder), [sample traces](../../examples/recording), [export](../../crates/bt-server/src/exports.rs), [telemetry](../../crates/bt-otel) |
| Win | Windows x64 standard user, MSVC ZIP and focused CI tests | [CI](../../.github/workflows/ci.yml), [shell](../../crates/bt-tools/src/shell.rs), [release](../../.github/workflows/release.yml) |

## A. Installation and first run

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 01 | Install | Open README on a Mac and find matching CLI or app | Architecture and destination are clear | Pass | Mac reader found both. Windows entry was missing. |
| 02 | Install | Open OpenSci Downloads and follow the CLI or app link | Correct platform and version are offered | Blocked | CLI links were checked. Static Mac publication is separate from the GitHub previews. |
| 03 | Install | Pipe the public installer to sh on clean Ubuntu | CLI version and private server are ready | Pass | The OpenSci one-liner and tagged installer both started a private service with remote access off. |
| 04 | Mac | Download, unpack and open the app on both chip families | First window survives system launch checks | Blocked | Both preview bundles and navigation fixtures passed after a retry. Downloaded first launch and Gatekeeper remain unverified. |
| 05 | Win | Extract the Windows ZIP, start belltower and open a chat | Packaged helpers are found | Blocked | Release checked version and doctor before archiving. Extracted ZIP use remains open. |
| 06 | Install | Install in Oracle Linux 9 without Docker, launch privately | No container dependency for a local chat | Pass | Packaged runtime and isolated first chat ran without a Docker socket. |
| 07 | Install | Install on Ubuntu with Docker, run service containers | Container support reports enabled | Pass | Public job enabled containers and ran a shared figure task. |
| 08 | Install | Decline Docker, retry with stopped daemon or restricted socket | Explain recovery and preserve native use | Pass | Installer fixtures exercised consent, inactive service, group access and failed transactions. |
| 09 | Install | Install as an unprivileged user with no sudo | CLI and private work remain available | Pass | Oracle job ran unprivileged with a read-only base and temporary home. |
| 10 | Install | Rerun, repair a broken helper, upgrade and check service status | Keep state and report installed version | Pass | Rerun, upgrade, corruption and service checks passed with fixtures. |
| 11 | First | Launch, choose model, set search and enable remote access | Each optional step returns to chat | Blocked | PTY covered model and search. Linux enrollment ran separately. |
| 12 | First | Run belltower and dismiss setup with Escape | Composer usable without enrollment | Pass | PTY reached the prompt before setup and returned after dismissal. |
| 13 | First | Configure only the model, quit, reopen setup | Saved choices remain and missing options are available | Blocked | Returning launch passed. Partial setup across process exit needs a distinct check. |
| 14 | Host | Run from the project directory and reopen on a second client | Host reports the original absolute folder | Pass | Packaged test matched project root, session and branch. |
| 15 | First | Occupy the configured Linux port, start, release it and retry | Diagnostic identifies port and recovery works | Pass | Linux PTY observed the conflict before setup and started the service on retry. |

## B. Identity, login and account management

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 16 | First | Start offline from OpenSci, choose a loopback model, ask a question | Reply without an account | Pass | Installed CLI returned the fixture reply without a login. |
| 17 | Mac | Sign in through the desktop account control | ORCID returns to the intended destination | Blocked | WebKit exercised sign-in transitions. Live provider login remains unverified. |
| 18 | Route | Choose browser sign-in, authorize ORCID and return | Intended account session is established | Blocked | Controlled callback and two-person login passed. Live ORCID was excluded. |
| 19 | Host | Start headless enrollment, compare the printed code and approve via the second client | Only the matching machine appears online | Pass | Packaged gateway connect printed a challenge. The other fixture HTTP client approved it and discovered the matching host. |
| 20 | Key | Cancel setup during login and reopen it over the same draft | Original text stays intact | Pass | Account CLI cancellation followed by approval preserved the draft. |
| 21 | Route | Submit mismatched, expired and consumed enrollment challenges | Invalid requests never bind a host | Blocked | Challenge verification and one-use checks ran. All expiry and mismatch paths need explicit coverage. |
| 22 | Mac | Reopen after joining and wait for account verification | Only current workspaces return | Blocked | Relaunch passed in the fixture. Persistent live ORCID cookies remain unverified. |
| 23 | Mac | Sign out while a private chat is open | Private access closes and cached entries disappear | Blocked | Gateway stream ended on logout. Pending native directory visibility needs verification. |
| 24 | Mac | Switch between two accounts with cached workspaces | Hide the previous account during revalidation | Fail | Directory passed cached joined entries while verification was pending. Navigation also flaked on an unchanged release. |
| 25 | Route | Expire login during a chat, sign back in | Stream closes and the intended chat returns | Blocked | Stream expiry and destination restoration passed separately. |
| 26 | Web | Follow an invite or chat link signed out, complete fixture sign-in | Original host and destination open | Pass | Return-path tests retained invitation, DM, draft and chat targets. |
| 27 | Route | Enroll two hosts and inspect directory from each identity | Each owner sees correct names, pins and presence | Pass | Two-host account isolation and offline picker checks passed. |
| 28 | Host | Stop sharing, continue private work and re-enable it | Private service stays up and host reconnects | Blocked | Host went offline with healthy native service. Explicit re-enable in that session remains open. |
| 29 | Team | Disconnect access, then try a previous client | End active access with scope clear | Blocked | Logout closes streams. Stop sharing keeps membership. Individual eviction is tracked separately. |

## C. Model and web provider setup

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 30 | First | Send initial draft, enter a fixture key and choose model | Selected model answers original task | Pass | PTY verified the model in the captured request. |
| 31 | Key | Configure later via CLI, TUI setup and owner settings | All routes update readiness | Blocked | CLI and TUI plus gateway admin routes passed. Full owner settings interaction remains. |
| 32 | Model | Discover an installed local model with no external key, send a task | Use the detected backend | Blocked | Loopback inventories passed. Installed local inference needs a separate check. |
| 33 | Model | Select different model, search and fetch endpoints | Each operation reaches its chosen adapter | Pass | Restarted approval batch produced and exported both independently configured results. |
| 34 | First | Run a first chat with no search configuration | No web setup gate | Pass | Fixture reply arrived before the search setup step. |
| 35 | Model | Select direct HTTP fetch with no search key and fetch text | Usable excerpt from the chosen source | Pass | HTTP default selection and retrieval cases passed independently of model setup. |
| 36 | Key | Enter rejected credentials, correct them and retry | Explain the error without saving a broken replacement | Blocked | Probe and replacement checks cover failures. Interactive recovery needs a joined case. |
| 37 | Key | Save a key under one identity, approve two installations separately | Only the approved installation gets each copy | Pass | CLI reuse and account isolation passed with fixture identities. |
| 38 | Key | Cancel or let the approval expire, inspect earlier settings | Prior copy is still valid | Blocked | Cancellation and one-use checks ran. Installed-copy comparison after expiry is pending. |
| 39 | Key | Replace, clear and reprobe the saved provider | Readiness reflects effective credential | Blocked | Removal and secret storage tests passed. End-to-end readiness after removal needs checking. |
| 40 | Model | Change model, endpoint and effort, then open another chat | Only saved defaults propagate | Blocked | Endpoint and setting revision tests passed. Combined current versus future behavior needs a user check. |
| 41 | Model | Select a missing model or stop its backend | Show unavailable with a way back to selection | Pass | Structured readiness identified missing models and discovery failure. |
| 42 | Model | Inject rate limit, malformed stream, interruption and network failure | Show distinct failures and preserve partial evidence | Blocked | Malformed and interrupted evidence checked. Interactive rate-limit recovery remains. |
| 43 | First | Send with no model, cancel, reopen setup, configure and send | Draft survives until deliberate send | Pass | Installed PTY exercised both cancellation and completion. |
| 44 | Team | Join a configured container chat and approve a task | No guest credential prompt | Pass | Packaged guest approved the owner's task using host configuration. |
| 45 | Key | Inspect guest responses, installation output and shared export | No provider key appears | Blocked | Public status, CLI output and every assay archive member excluded the model canary. Broader provider logging remains. |

## D. Workspaces, hosting and connections

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 46 | First | Launch inside a clean project, return to it | Local workspace binds that directory | Pass | Installed CLI opened privately and showed the invocation path. |
| 47 | Host | Enable containers and create a named workspace | Separate worker and persistent project area | Pass | Packaged Docker test opened a new project and exchanged files. |
| 48 | Web | Choose New chat and type before choosing anything | Usable default composer with no premature session | Pass | Fixture created no root until first send. |
| 49 | Web | Pick another workspace and Proofs before sending | One new root under that folder | Pass | Request and toolbar agreed on /workspace/Proofs. |
| 50 | Mac | Select a newly enrolled Linux host by name | Correct pinned project opens | Blocked | WebKit selected a fixture pin. End-to-end remote Linux pairing remains. |
| 51 | Wire | Open the enrolled host in a browser | Pinned transport, authenticated project and stream | Pass | Chromium and WebKit exercised the routed client against controlled hosts. |
| 52 | Host | Start via Linux CLI, open same task remotely | Session, branch, folder and pending prompt match | Pass | Remote owner approved the CLI task and read its result. |
| 53 | Mac | Start a remote task and ask for a file | File exists on the selected host | Blocked | Packaged remote execution passed through HTTP. Mac-to-host execution remains open. |
| 54 | Mac | Switch device, owner and joined workspaces, then return | Navigation restores the chosen workspace | Pass | Local WebKit fixture passed warm return, invitations and relaunch. |
| 55 | Web | Switch identically titled chats with different hosts and folders | Restore project, files and draft independently | Pass | Chromium isolated clones by host and workspace. |
| 56 | Route | Open an offline host and reconnect it | Offline feedback then fresh connection | Pass | Disabled picker and relay reconnection without frame replay passed in fixtures. |
| 57 | Team | Open an online host whose worker cannot start | Distinguishable startup error | Pass | Member received the worker-start failure. |
| 58 | Native | Drop SSE mid-turn and resume at consumed cursor | Keep working and deliver each event once | Pass | Server lag and replay tests covered catch-up. Terminal reconnection is tracked separately. |
| 59 | Native | Restart with a pending action and reopen session | Recover current settings, history and action | Pass | Batch approval and interrupted-work restart tests passed. |
| 60 | Host | Stop and start private service separately from sharing | Private and public state are distinguishable | Pass | Installer and service tests checked private status before access and after host stop. |
| 61 | Host | Close the client or SSH shell, then log out of host | Service behavior and persistence are clear | Blocked | Detached startup ran. Real logout and systemd lingering remain environment-dependent. |
| 62 | Host | Reopen a CLI project remotely and compare paths, keys and execution | Retain host-specific choices | Blocked | Path, service and approval matched. Full dependency and credential parity needs a second real host. |

## E. Collaboration, invitations and direct messages

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 63 | Web | From Members open Invite, review target, create link | Only deliberate creation issues an invite | Pass | Fixture saw zero requests on review and one on confirmation. |
| 64 | Mac | Open an invitation in the app and return after login | Joined workspace appears under correct account | Pass | WebKit fixture covered invitation handoff and return. |
| 65 | Web | Follow link as browser-only guest and accept | No local install needed | Pass | Browser invite and host redemption fixtures passed. |
| 66 | Route | Redeem while already signed in | Membership and destination match | Pass | Two-identity hosted login and join passed. |
| 67 | Web | Follow bad, stale or already consumed links | No unintended second grant | Blocked | Invalid, expired and lost-response cases covered. No independent revoke action found. |
| 68 | Web | Drop the first redemption response and reopen | Exactly one membership | Pass | Invitation test reopened as an existing member. |
| 69 | Team | Create creator-only, named and all-member chats | Audience remains separate from membership | Pass | Access-store and live hosted visibility checks passed. |
| 70 | Team | Invite a new person and enumerate roots, child sessions and search hits | Only eligible history and actions appear | Pass | Directory, chat-window, search, event and child visibility checks passed. |
| 71 | Team | Send a task as owner, reply and approve as a second person | Shared chat with distinct attribution | Pass | Hosted collaboration and packaged two-person figure passed. |
| 72 | Web | Address a person first, then include the agent | Human post versus model turn follows intent | Blocked | Browser tested human posting. Both mention forms need direct keyboard coverage. |
| 73 | Team | Try the same actions as owner, collaborator and assigned reader | Respect project and role grants | Unsupported | Personal guest and container collaborator checks pass. No assignable read-only role. |
| 74 | Host | Ask for a figure, approve as another container member | Actor and one result appear in both views | Pass | Matched actor, call ID, result and file bytes against archive. |
| 75 | Host | Attempt the operation as a personal guest | Controls hidden and host enforces restrictions | Pass | Personal policy and browser fixture restricted agent, file and approval operations. |
| 76 | Team | Open a pair DM, exchange notes, rename and reopen | Private, attributable human messages only | Pass | DM pair and gateway tests separated journal chat from model dispatch. |
| 77 | Team | Read shared project files while checking DM visibility | Shared files do not make DMs public | Pass | Pair isolation and separate workspace file grants verified. |
| 78 | Mac | Stop sharing and attempt to reuse the old connection | Disconnect remote clients with scope clear | Blocked | Connector offline and fixture revocation checked. Existing members survive stop sharing. |
| 79 | Web | Receive a later message, open it and inspect read positions | Dismiss unread state in the right chat | Pass | Notification tests covered DM heads, tabs, clones, reload and account scope. |
| 80 | Team | Open a shared URL as a member and an outsider | Route preserved, private content protected | Pass | Link routing plus host checks for windows, events and usage passed. |

## F. Terminal

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 81 | First | Run belltower in a project terminal and inspect guidance | Ready composer shows folder and model | Pass | Mac tester saw folder and model. The local label and model availability were ambiguous. |
| 82 | First | Choose provider, key and model using the keyboard | Return to the draft and submit | Pass | PTY completed model setup. Search configuration ran separately through the CLI. |
| 83 | Term | Type, edit, copy, paste and submit plain text | Only intended text is sent | Blocked | Typing, paste and sending passed. System clipboard copying remains manual. |
| 84 | Term | Use Shift+Enter and bracketed multiline paste | Insert newlines without accidental submit | Blocked | Input tests passed. Large paste on a real terminal remains open. |
| 85 | Term | Move across wrapped lines, browse history, delete words and undo | Cursor and recalled drafts remain coherent | Pass | Editor input tests and Ctrl+Y restoration passed. |
| 86 | Term | Type slash, filter, use arrows, Tab, Return and Escape | Predictable menu completion and dismissal | Blocked | Menu filtering and selection ran. Verify Tab in the installed terminal. |
| 87 | Term | Write a draft, press Ctrl+O, open setup and cancel | Original edits restored | Pass | Mac tester recovered exact draft. The retry notice incorrectly implied a send. |
| 88 | Term | Use question mark and /help to discover actions | Bindings and extended actions are visible | Pass | Live tester found the draft shortcut. Help tests cover secondary commands. |
| 89 | Term | Open /setup and choose access, model and search | Only available choices appear and each returns | Blocked | Linux PTY listed access. Model and account search exercised. Full remote setup through menu remains. |
| 90 | Term | Try /model, /models, /use and /defaults in two chats | Current selection and saved defaults are clear | Blocked | Fixture exercised /use. Complete scope comparison remains. |
| 91 | Term | Use /new, switch with an unsent draft and search /resume | Correct chat and text restored | Blocked | Draft switching passed. Fresh user discovered project scope only after an empty search. |
| 92 | Term | Compare /status and /doctor with a backend offline | Name the unavailable component and remedy | Blocked | Doctor and unavailable-inventory tests ran separately. |
| 93 | Term | Stream a task through a tool and finish the turn | Visible progress then one final response | Pass | Terminal and rendering cases cover streaming, reasoning and committed output. |
| 94 | Term | Run /inspect session after a tool | Inspect results and return without transcript duplication | Pass | tmux driver checks call details and one visible reply. |
| 95 | Term | Approve one shell request and deny a second by keyboard | Exactly the displayed actions resolve | Blocked | Keyboard approval passed. Denial and delayed same-ID cases need checks. |
| 96 | Term | Answer a clarification and wait for resumed work | One answer targets the displayed prompt | Blocked | Question menu tests pass. Stale decisions and actor evidence need verification. |
| 97 | Term | Submit a follow-up during work and use /steer | Queue or steer without losing text | Pass | Ordered queue tests and tmux steer sequence passed. |
| 98 | Term | Press Escape during a held model response | Cancellation with no late output | Pass | tmux and JSONL assertions exclude late text. |
| 99 | Term | Try Escape and Ctrl+C in menus, drafts, active work and idle | Back, clear, cancel or exit by context | Pass | Prompt undo and exit worked in the installed TUI. Input tests cover active work. |
| 100 | Term | Detach while a turn runs and rejoin | Original session continues | Blocked | Detached server work verified. Interactive terminal reattachment remains. |
| 101 | Term | Fork, switch branches, compact, inspect history and usage | Correct history and accounting on each branch | Blocked | Compaction and branch reads covered. Live branch changes and cost display need parity checks. |
| 102 | Term | Resize to short and narrow dimensions while streaming and typing | Stable cursor, transcript and draft | Blocked | Reflow and narrow rendering tests passed. Real resize stress remains. |
| 103 | Term | Render long Unicode, code, table and large tool output, scroll back | Safe wrapping with bounded work and usable history | Blocked | Unit tests cover wrapping, paste and scrollback. Combined stress remains. |
| 104 | Term | Break the event stream, keep it down and reconnect | Back off and resume exactly once | Fail | Retry counter resets at attempt creation. Error and closure can both schedule retries. |
| 105 | First | Exit and reopen, check terminal and session recovery | Terminal modes restored and history accessible | Blocked | Exit, prompt and return verified. Explicit terminal mode comparison remains. |

## G. Desktop and browser

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 106 | Web | Open a fresh application and type a first chat | Reach composer without an unnecessary wizard | Pass | Hosted composer focused automatically. Native direct mode requests a folder separately. |
| 107 | Web | Type before a workspace is ready, open setup and cancel | Draft survives setup and changing destination | Pass | Unsent text restored per workspace after cancellation. |
| 108 | Web | Use New chat, pick workspace, Proofs, a person, model and effort, send | One configured root and correct first post | Pass | Chromium checked folder, audience, budget, model and reasoning against the captured root. |
| 109 | Web | Compare selected chat toolbar and model with original controls | Accurate location, audience and model | Fail | Hosted controls matched. Direct browser labels even a remote native host as this computer. |
| 110 | Web | Type in A, switch to B, return to A | Unsent edits are scoped to A | Pass | Workspace drafts survived switching and cloned host IDs. Delayed sends tracked separately. |
| 111 | Web | Browse recents, choose Group by workspace, then restore recency | DMs interleave and grouping changes ordering only | Pass | Navigation fixture checked recent titles and grouping without a pinned section. |
| 112 | Web | Use Ctrl+K or Cmd+K, search for chat, person and workspace | Correct destinations without losing draft | Blocked | Keyboard search and draft preservation passed. All three search classes need comparison. |
| 113 | Web | Open each Lab notes title on different workspaces and a clone | Correct host and workspace distinguish them | Pass | Accessible names and host-specific navigation matched. |
| 114 | Team | Rename a disposable chat, search, link, export and remove | Operations respect audience and target | Blocked | Window search, export and deletion paths checked. Complete UI sequence remains. |
| 115 | Web | Resize left tray, collapse it, reopen and change width | Manual choice and navigation persist | Blocked | Collapse, reopen and responsive choice passed. Drag resizing still needs evidence. |
| 116 | Web | Resize Files, focus browser, Escape, close and reopen | Restored file and composer state | Blocked | Focus, Escape and reopen preserved file. Drag resizing remains. |
| 117 | Web | Keep both trays open across desktop and narrow widths | Usable split or intentional stacking | Pass | Chromium checked split, stacking and narrow sidebar overlay. |
| 118 | Web | Check title, both tray buttons and composer at each width | No unintended overlap | Pass | Bounding boxes and minimum conversation width passed. |
| 119 | Web | Open and dismiss each workspace, folder, member, model and effort picker | Keyboard and pointer both work | Blocked | Pointer selection and roster focus return passed. Full keyboard loop remains. |
| 120 | Web | Attach an image, preview, remove, fail and retry a send | Bytes persist only on success | Blocked | Preview removal, byte hash and protected retrieval passed. Failed upload recovery remains. |
| 121 | Web | Type @, filter and choose a person with arrow keys | Intended mention inserted and routed | Blocked | Existing cases exercise mentions in messages. Full keyboard selection remains. |
| 122 | Web | Stream Markdown, equations, code, images and tool rows | Incremental and final render agree | Pass | Prefix comparison, image-only and tool rendering checks passed on fixture inputs. |
| 123 | Web | Expand group then one tool, close it and inspect an error | Load only requested detail and retain chat | Pass | Browser materialized one step. Transcript tests distinguish failed maintenance. |
| 124 | Web | Approve, deny, answer, queue and cancel in an active task | Controls correspond to granted operations | Blocked | Approval and stop controls exist. Explicit native steering has no hosted route. Clarification binding needs checks. |
| 125 | Web | Open usage, inspect charges and set a draft budget | Separate settled, estimated and unknown costs | Pass | Cost renderer and limits tests passed. New root carried the chosen limit. |
| 126 | Web | Open subagents from usage and select a child then parent | Show correct graph, task usage and session state | Blocked | Graph restoration and per-child totals checked. Full interactive traversal remains. |
| 127 | Web | Open profile, notifications and settings below chats | Three accessible actions in a single row | Pass | Browser checked footer positions, account and signed-out Workspaces with one sign-in action. |
| 128 | Web | Find a setting, change it and leave settings | Original chat and draft restored | Blocked | Account and Workspaces return retained draft. Search plus edit needs a live case. |
| 129 | Mac | Go back and forward between projects, chats, files and settings | Restore destination without mixed history | Blocked | Warm workspace and chat navigation passed. Full cross-view history remains. |
| 130 | Mac | Relaunch or reload mid-response | Reattach with no duplicate transcript | Blocked | Relaunch and stream replay tested separately. |
| 131 | Web | Navigate without pointer, check focus, names, hover and disabled states | Reach controls and understand failures | Blocked | Roster focus, hidden menu, names and unavailable folder passed. Full traversal remains. |
| 132 | Web | Exercise empty, loading, offline and long-directory states | Stable layout and meaningful recovery | Blocked | Host errors and offline picker checked. Large-list interaction remains. |
| 133 | Mac | Compare shared workspace actions in WebKit and Chromium | Same names and grants where supported | Blocked | Shared assets and fixture navigation verified. Cross-engine full product parity remains. |
| 134 | Web | Count repeated controls and first-chat steps | One important action per decision | Pass | One signed-out sign-in button, no rail, no pins and no root before send. |

## H. Files, terminals and workspace execution

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 135 | Web | Open Files, browse nested folder and inspect its path | Listing follows active chat project | Pass | UI file tests plus nested hosted access passed. |
| 136 | Assay | Create, read, edit, rename and remove scratch files | Correct bytes in chosen workspace only | Blocked | Tool edits and file transfer checked. Complete rename and removal sequence remains. |
| 137 | Web | Preview and download text, image, PDF and generated SVG | Original bytes available for supported formats | Blocked | CSV preview and figure download checked. PDF and image browser round-trip remains. |
| 138 | Web | Open multiple tabs, close and reopen recent file, use back and forward | Each tab restores the right file | Blocked | Recent-file and focus mode passed. Full history loop remains. |
| 139 | Team | Start terminal in a nested chat and print working directory | Matches selected project | Pass | Hosted PTY test verified path, access and recorded operator. |
| 140 | Assay | Read input, write code and run it against project data | Result derives from the selected files | Pass | Native and worker assays verified the generated figure. |
| 141 | Team | Compare the same project in Files, shell, terminal and child | All see shared project changes | Pass | Hosted nested project and child case exercised the shared folder. |
| 142 | Assay | Repeat the analysis locally and in a nested container folder | Equivalent artifacts from both placements | Pass | Team job checked both normal and nested runs. |
| 143 | Win | Use Unicode and spaces with nested native paths and separators | Directory and shell preserve path identity | Blocked | Windows folder cases passed. Combined special-character case remains. |
| 144 | Native | Open a missing file and directory and run an unavailable command | Show useful errors and keep session usable | Blocked | Folder error and command failure paths covered. Combined recovery remains. |
| 145 | Win | Cancel a long command that has children | All descendants stop | Pass | Windows cancellation and timeout plus Unix shell tests passed. |
| 146 | Host | Compare personal guest and container access to files, host keys and peers | Correct isolation and grants | Blocked | Guest file denial and credential administration checked. Live network isolation is conditional. |
| 147 | Model | Fetch a complete resource to a project and read it with another tool | Saved original bytes match hash | Blocked | Complete-file and cancellation tests passed. Live download followed by use remains. |

## I. Agent behavior and scientific work

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 148 | First | Ask a simple question without tool calls | One assistant reply | Pass | Fresh terminal reached the fixture answer. |
| 149 | Assay | Ask for a figure with dependent file and calculation steps | Later calls use earlier results | Pass | Assay read data, ran project work and matched final output. |
| 150 | Model | Search alone, fetch alone, then use both in a task | Independent routing and recorded results | Pass | Adapter tests and two-client approval batch passed. |
| 151 | Model | Change the selected search backend only | Model and fetch stay unchanged | Blocked | Search selection reached its adapter. Complete before-and-after comparison remains. |
| 152 | Model | Switch model while retaining web settings | Existing search and fetch still route | Blocked | Separate selections verified. Combined switch needs a task. |
| 153 | Native | Call an MCP tool, stop the server, recover and retry | Other work proceeds during outage | Fail | Stdio and HTTP calls passed. Stalled stdio initialization has no discovery deadline. |
| 154 | Trace | Delegate a review, follow progress and inspect parent and child | Distinct identities and linked responses | Pass | Offline multiplayer example and runtime linkage tests verify delegation. |
| 155 | Native | Run sibling agents and inspect identities and total cost | Independent mailboxes and correct aggregate | Pass | Concurrent descendant, mailbox and task usage cases passed. |
| 156 | Native | Approve, deny, clarify, retry and interrupt tools | Attributable decisions and no unintended replay | Blocked | Approval races and interruption covered. Newer same-ID clarification is unguarded. |
| 157 | Native | Reach a spend or ancestor time limit | Stop at the limit and display the reason | Pass | Runtime tests exercise exhausted spend and inherited deadlines. |
| 158 | Assay | Read the plate CSV, generate an SVG and inspect trace | Figure agrees with the inputs and journal | Pass | Verified actual artifact plus source and recorded evidence. |
| 159 | Assay | Use the project’s Python toolchain for a scientific calculation | Computation runs in the chosen environment | Pass | Native and container runs verified the assay. |
| 160 | Assay | Change an input value and repeat | New output reflects the edit | Blocked | Original assay verified. Perturbed input still needs a run. |
| 161 | Trace | Inspect a failed analysis and its recorded tool error | Explain the failure from evidence | Blocked | Failure evidence checks cover provider interruption. A failed analysis walkthrough remains. |
| 162 | Host | Request a figure through terminal and remote clients | Same project identity, result and trace | Pass | Packaged remote approval case compared artifacts and live versus exported fields. |

## J. Trace, recovery and interoperability

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 163 | Trace | Verify and inspect the multiplayer archive, identify requester, approver, models and tools | Evidence explains the computation | Pass | Mac reviewer reproduced difference 5. Finding the approver required raw events. |
| 164 | Trace | Export a complete task and verify it offline | Matching snapshot and readable result | Pass | Packaged export and offline verification passed. A wrong digest was rejected. |
| 165 | Trace | Pack a parent and child and inspect the graph | Both members and links preserved | Pass | Portable round-trip and multiplayer archive verified. |
| 166 | Trace | Move a trace to another OS and review without the project | No local file dependency | Pass | Mac reviewer read checked-in archives without original files. Linux portable checks validate the same format. |
| 167 | Trace | Change original files after capture, then inspect attachments | Original evidence remains readable | Pass | Snapshot and image validation checks plus offline SVG retrieval succeeded. |
| 168 | Assay | Interrupt a model stream and inspect failure export | Preserve partial bytes and uncertain outcome | Pass | Failure and server-crash evidence scenarios passed. |
| 169 | Native | Restart during a pending approval or question and resume | Only that pending action can resume | Blocked | Restarted approval batch passed. Delayed same-ID answers need checks. |
| 170 | Native | Lose the POST acknowledgment, retry identical request and reconnect | Single admission and at most one tool effect | Fail | Human chat deduplicates. Agent admission creates a new start or queue event on retry. |
| 171 | Assay | Send malformed, failed, cancelled and reasoning-only model streams | Retain raw evidence and accurate terminal state | Pass | Provider failure cases and raw evidence tests passed. |
| 172 | Trace | Compare live events, replay, archive and OTLP for one call | Exact input and output correspond to the same call | Fail | Real archive appends assistant text after completion. Span builder already closed the call and infers input from a global suffix. |
| 173 | Trace | Follow disposable external Codex and Claude logs then inspect them | Capture original bytes, lineage and interruptions | Blocked | Recorder adapter and killed-follower tests passed. Fresh external harness sessions still to run. |
| 174 | Native | Run a trial, check output and review frozen evidence | Unknown grades remain distinct from failure | Blocked | Snapshot and grading unit checks passed. Full eval command needs a fresh run. |
| 175 | Trace | Compare task, child and per-call usage across changes | Preserve exact, estimated and unknown costs | Fail | Archive identified eight unpriced calls. TUI reduces known costs with its own floating-point sum. |

## K. Platforms and operations

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 176 | Install | Run packaged Linux on both architectures and baseline x86 CPU | Archive supports ordinary runtime dependencies | Pass | Native musl packages ran in Oracle 9. QEMU x86 exercised SQLite and TLS. |
| 177 | Install | Start and stop with systemd user service and fallback | State and restart behavior agree | Blocked | Detached path covered. Real systemd user login lifecycle still needed. |
| 178 | Mac | Open packaged CLI and app on both architectures | Shipped products start and navigate | Blocked | CLI PTYs and packaged helper ran. Downloaded app launch still unverified. |
| 179 | Win | Start CLI, select folder, execute shell and cancel descendants | Correct paths and cleanup | Blocked | Launcher and focused folder, shell and cancellation checks passed separately. Combined executable task remains. |
| 180 | Key | Use OS credential storage and fallback without a keychain | Private retrievable credential with documented behavior | Blocked | Fallback and file store passed. Unlocked OS stores excluded from disposable tests. |
| 181 | Wire | Sign in, reload and reconnect pinned workspace | Retain authorized session and event cursor | Blocked | Both browser transports and fixture redirects ran. Real provider refresh remains open. |
| 182 | First | Run a noninteractive task with structured output, then provoke failure | Machine-readable result and distinct exit status | Blocked | Packaged task produced JSON. Error-path exit needs a direct check. |
| 183 | Install | Interrupt or corrupt an installation and retry | Old usable state survives, malformed files repaired | Pass | Checksum, failed transaction, missing files and repair cases passed. |
| 184 | Install | Compare install instructions and advertised downloads to actual version | Matching platform, artifact and executable | Fail | Windows archive is hard to discover. Site staging and tagged release can diverge. |
| 185 | Mac | Collaborate on a remote Linux host, execute and inspect the archive on another OS | Complete handoff with identity and evidence | Blocked | Packaged collaboration and independent Mac archive review passed separately. Full Mac handoff remains. |

## L. Additional cases found in the review

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 186 | Term | Cancel manually opened setup over an unsent draft | Return without suggesting a failed send | Fail | Mac tester saw a retry notice despite no send. |
| 187 | Trace | Inspect a native archive with the recorder CLI help | Find archive review and approval evidence easily | Fail | Inspect rejected a path as an invalid UUID. List omitted imported native sessions. |
| 188 | Native | Reuse a provider call ID then deliver an old approval or answer | Reject an obsolete decision | Fail | Browser scopes approvals. Terminal and clarification submissions lack a mandatory instance. |
| 189 | Web | Delay posting in A, edit or switch to B, then resolve A | No draft loss and no error in B | Fail | Pending identity lives in the discarded view and success clears a newer stored draft. |
| 190 | Term | Switch branches on another client while the terminal follows a session | No sibling output displayed on the old branch | Blocked | Session-wide stream and branch-specific loader have different filtering. |
| 191 | Model | Count backend probes during one status or selection operation | Reuse the observation within that decision | Fail | Launcher resolves an already inventoried endpoint again. |
| 192 | Trace | Interrupt a remote trace push, reopen and retry | Preserve earlier heads and release the lock | Pass | Killed-writer and content-addressed snapshot tests passed. |
| 193 | Native | Queue a message with an image, change settings and resume work | Keep its bytes and original settings revision | Blocked | Queued image and settings checks exist separately. Joint scenario remains. |

## Verification order

1. Reproduce lost responses, same-ID decisions, account changes and call evidence using deterministic clients. Bind an accepted message to one operation, including when queued. A repeated message UUID must preserve the original operation, session, branch, actor and content. A conflicting reuse must fail. Reconnecting a reader must have no execution effect. Bind human responses to the prompt instance the client saw and preserve the verified actor.
2. Test visibility and recovery in the real clients. Protect unsent edits while a POST is pending. Keep private account entries out of unverified views. Compare journal, context manifest, archive, usage and OpenInference for the same task.
3. Exercise discovery with counted probes and an unavailable MCP endpoint. Retain independent provider selection and call-time provenance. Consolidate duplicated client decisions around existing host projections.
4. Trace shipped helpers and entry points before deleting a redundant lifecycle or script. Test the supported entry point after each removal. Check public documentation against actual archives, broaden Windows package coverage and avoid duplicate CI for the same change.
5. Retest affected journeys at the integrated revision, review any unsupported product choices and record operating-system or external-account gaps.

For an end-to-end retest, launch a clean terminal in a temporary project and configure a fixture model. Start a task that requires approval. Enroll the host, reopen that task through an authorized client and compare the folder and pending action. Repeat in an isolated workspace with a second participant. Match the resulting file bytes, journal actors, request and result IDs and charges to the exported task. Review the archive away from the original project.
