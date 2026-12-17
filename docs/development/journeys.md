# Belltower acceptance journeys

See [Mac and browser navigation](ui-flows.md) for the route map, return paths and focused UI checks.

Read a row with its setup below. Each row gives the user action, visible success criterion and the strongest observation available. **Pass** covers the specified environment and scope. **Fail** records an observed mismatch, including an identified code path. **Blocked** means part of the requested behavior still needs evidence. **Unsupported** identifies an unavailable combination. A fixture exercises a real interface against controlled data. An identity fixture cannot verify a production provider login. Status and scope matter more than a count of green checks.

**ORCID cutover, 12 December 2026.** Rows marked “Cutover” describe the working tree and use disposable identities. Other results below describe earlier builds. Their anonymous startup, local execution and credential-copy assumptions have been superseded. See the [implementation record](../planning/orcid-and-sandbox-audit-20261212.md#implementation-record) for current release gaps.

## Environments and evidence

The initial [193-case assessment](https://github.com/sbooeshaghi/belltower/blob/a85cad8adbeb285e5685ad68a43cb6a17e99b693/docs/development/journeys.md) used `42fc992` (v0.1.12). [CI](https://github.com/sbooeshaghi/belltower/actions/runs/48892410694) ran the Rust workspace and focused Windows tests. [Team installation](https://github.com/sbooeshaghi/belltower/actions/runs/48892410696) exercised the gateway, browser transport, Docker and scientific assays. [Release](https://github.com/sbooeshaghi/belltower/actions/runs/48892433646) built five CLI archives, verified two preview apps and ran the tagged installer. A separate [public installer run](https://github.com/sbooeshaghi/belltower/actions/runs/48898292242) used the advertised OpenSci URL on Ubuntu and Oracle Linux 9. A passed build alone is insufficient evidence for an interaction. The paths below identify the owning code and concrete checks. Use disposable projects, accounts and keys throughout.

Rows 01–185 cover the original journeys. Rows 186–202 capture further cases found in direct trials and caller review. A [non-publishing package run](https://github.com/sbooeshaghi/belltower/actions/runs/48912126052) exercised the Windows ZIP and native credential stores. The [Mac preview job](https://github.com/sbooeshaghi/belltower/actions/runs/48912436935) verified launch and exit from both extracted ZIPs. The results combine packaged checks with focused retests of changed paths.

A Mac connected to a Linux Arm64 VM using a test ORCID callback, a controlled model and a pinned test certificate. Chrome resumed a CLI task. The native app used a test adapter for the isolated profile and test port. The archive comparison used the recorder after disconnecting the host. Browser return tests simulate the page lifecycle event for a cached tab.

Fixes and their regression cases include [duplicate sends](https://github.com/sbooeshaghi/belltower/pull/14), [prompt identity](https://github.com/sbooeshaghi/belltower/pull/21), [terminal resizing](https://github.com/sbooeshaghi/belltower/pull/24), [draft isolation](https://github.com/sbooeshaghi/belltower/pull/26), [queued inputs](https://github.com/sbooeshaghi/belltower/pull/27), [host model refresh](https://github.com/sbooeshaghi/belltower/pull/31), [reused tool IDs](https://github.com/sbooeshaghi/belltower/pull/34), [browser sign-in](https://github.com/sbooeshaghi/belltower/pull/38) and [format names](https://github.com/sbooeshaghi/belltower/pull/37).

| Setup | Interface, role and preconditions | Implementation and verification |
| --- | --- | --- |
| Install | Ordinary user, clean Linux x86-64 home, Docker when specified | [Linux installer and tests](../../deploy/routed-host/test_installer.py), [public job](../../.github/workflows/public-linux-install.yml), [release](../../.github/workflows/release.yml) |
| First | macOS Arm64 or packaged Linux, local user, clean terminal profile and loopback model | [Launcher](../../crates/belltower/src), [first-chat PTY](../../deploy/routed-host/test_first_chat.py) |
| Route | Linux host owner and separate guest, ORCID fixture, enrollment and outbound connector | [Router](../../deploy/routed-host/router.py), [router tests](../../deploy/routed-host/test_router.py), [desktop gateway](../../deploy/routed-host/test_desktop_gateway.py), [headless](../../deploy/routed-host/test_headless.py) |
| Key | Two disposable installations, owner and other account, controlled API endpoint | [Key service](../../deploy/routed-host/account_keys.py), [CLI transfers](../../deploy/routed-host/test_account_cli.py), [installation checks](../../crates/bt-readiness/src/installation_keys.rs) |
| Host | Packaged Linux native host, CLI owner, remote owner and guest clients. Docker for isolated projects | [Service and connector](../../deploy/routed-host/linux_service.py), [packaged handoff](../../deploy/routed-host/test_service_connection.py), [personal access](../../deploy/routed-host/test_personal_workspace.py) |
| Team | Linux, two verified participants and an outsider, shared host gateway, test model | [Gateway](../../deploy/reference-host/gateway.py), [membership](../../deploy/reference-host/test_store.py), [live collaboration](../../deploy/reference-host/test_host.py) |
| Mac | macOS WebKit, device owner with local, joined and remote fixture workspaces | [Native shell](../../deploy/desktop/macos/main.m), [navigation fixture](../../deploy/desktop/macos/navigation_test.m) |
| Web | Hosted Chromium UI, owner unless specified, multiple fixture workspaces and a live task | [Shared views](../../crates/bt-web/src/workspace), [navigation](../../deploy/desktop/test-chat-navigation.mjs), [UI tests](../../crates/bt-web/tests), [invites](../../deploy/routed-host/invitation.test.mjs) |
| Wire | Chromium on Linux or macOS and WKWebView on macOS, invited user and enrolled fixture host | [WASM client](../../crates/bt-routed-client), [transport check](../../deploy/routed-host/test_browser_transport.py) |
| Term | Local terminal user, configured fixture provider, macOS tmux, Linux PTY or Rust input and rendering tests | [TUI](../../crates/bt-tui/src), [tmux driver](../../scripts/tui_acceptance.sh), [bindings](tui-testing.md) |
| Model | Linux and macOS, native operator, local and controlled remote providers and separate retrieval routes | [Readiness](../../crates/bt-readiness/src), [provider evidence](../../crates/bt-providers/tests/evidence.rs), [retrieval](../../crates/bt-tools/tests/web_providers.rs) |
| Native | Linux or macOS, local API client, private test server and journal, controlled providers | [Server cases](../../crates/bt-server/src/tests.rs), [runtime](../../crates/bt-runtime/src), [journal](../../crates/bt-session/src/store), [client](../../crates/bt-client) |
| Assay | Linux and macOS operators, native and Linux Docker projects, fixture measurements and model | [Project binding](../../crates/bt-workspace), [figure oracle](../../scripts/workspace_assay_acceptance.py), [failure cases](../../scripts/evidence_acceptance.py) |
| Trace | Offline reader, Mac archive CLI or Linux export and recorder tests | [Recorder](../../crates/bt-recorder), [sample traces](../../examples/recording), [export](../../crates/bt-server/src/exports.rs), [telemetry](../../crates/bt-otel) |
| Eval | macOS, external Rust client, local test model, disposable task folders | [Protocol](../../crates/bt-protocol/src/dto.rs), [client](../../crates/bt-client), [approval handler](../../crates/bt-server/src/main.rs) |
| Win | Windows x64 standard user, MSVC ZIP and focused CI tests | [CI](../../.github/workflows/ci.yml), [shell](../../crates/bt-tools/src/shell.rs), [release](../../.github/workflows/release.yml) |

## A. Installation and first run

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 01 | Install | Open README on a Mac and find matching CLI or app | Architecture and destination are clear | Pass | README now leads to the matching Mac download and the Windows x64 ZIP. Checked both links and the installation guide. |
| 02 | Install | Open OpenSci Downloads and follow the CLI or app link | Correct platform and version are offered | Blocked | Public CLI download matched 0.1.12. OpenSci still advertised the earlier Mac build during the test. Desktop staging is separate. |
| 03 | Install | Install into an empty Linux profile, then launch the CLI | Installation finishes without opening a private session. The CLI requests ORCID login. | Blocked | Cutover. Atlas installer fixtures and the packaged first chat passed. The public URL still needs a release check. |
| 04 | Mac | Download, unpack and open the app on both chip families | First window survives system launch checks | Blocked | Both preview ZIPs passed extraction, signature, helper and Launch Services checks on the matching Mac runner. A quarantined browser download and Gatekeeper approval remain unverified. |
| 05 | Win | Extract the Windows ZIP, start belltower and open a chat | Packaged helpers are found | Pass | The Windows x64 runner extracted the ZIP into Windows CLI. The packaged launcher and helpers passed doctor and a real headless session returned the expected answer to one prompt. |
| 06 | Install | Start without Docker, sign in and use the test model | Receive a reply without local tool or project access | Pass | Cutover. Atlas completed a model-only chat. The missing-engine fixture also checked the provider request and separate journal. |
| 07 | Install | Install on Ubuntu with Docker, run service containers | Container support reports enabled | Pass | Public job enabled containers and ran a shared figure task. |
| 08 | Install | Decline Docker, retry with stopped daemon or restricted socket | Explain recovery and preserve native use | Pass | Installer fixtures exercised consent, inactive service, group access and failed transactions. |
| 09 | Install | Install as an unprivileged user with no sudo | CLI and private work remain available | Pass | Oracle job ran unprivileged with a read-only base and temporary home. |
| 10 | Install | Rerun, repair a broken helper, upgrade and check service status | Keep state and report installed version | Pass | Rerun, upgrade, corruption and service checks passed with fixtures. |
| 11 | First | Launch, choose model, set search and enable remote access | Each optional step returns to chat | Pass | In the packaged Linux terminal, connected a model, configured search and approved host enrollment on a second client. Each setup step returned to chat. |
| 12 | First | Run belltower and dismiss setup with Escape | Composer usable without enrollment | Pass | PTY reached the prompt before setup and returned after dismissal. |
| 13 | First | Configure only the model, quit, reopen setup | Saved choices remain and missing options are available | Pass | Saved only the model, restarted and finished search setup. The first request used the saved model and resuming made no second request. |
| 14 | Host | Run from the project directory and reopen on a second client | Host reports the original absolute folder | Pass | Packaged test matched project root, session and branch. |
| 15 | First | Occupy the configured Linux port, start, release it and retry | Diagnostic identifies port and recovery works | Pass | Linux PTY observed the conflict before setup and started the service on retry. |

## B. Identity, login and account management

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 16 | First | Request a task before login, approve the device code, retry and sign out | Only the signed-in task succeeds | Pass | Cutover. Mac and Atlas used the real CLI against a test router and a controlled model. |
| 17 | Mac | Sign in through the desktop account control | ORCID returns to the intended destination | Blocked | The native shell selected the correct identity and Linux host with a test callback. No live ORCID credentials were used. |
| 18 | Route | Choose browser sign-in, authorize ORCID and return | Intended account session is established | Blocked | Two accounts passed the browser callback and routed tests against a fixture. Live ORCID authentication remains unverified. |
| 19 | Host | Start headless enrollment, compare the printed code and approve via the second client | Only the matching machine appears online | Pass | Packaged gateway connect printed a challenge. The other fixture HTTP client approved it and discovered the matching host. |
| 20 | Key | Cancel setup during login and reopen it over the same draft | Original text stays intact | Pass | Account CLI cancellation followed by approval preserved the draft. |
| 21 | Route | Submit mismatched, expired and consumed enrollment challenges | Invalid requests never bind a host | Pass | A mismatched code, expired challenge and replay of an approval failed under controlled identities. |
| 22 | Mac | Reopen after joining and wait for account verification | Only current workspaces return | Blocked | Cold launch, same-account re-entry and identity separation passed with fixtures. Live ORCID cookie persistence is unverified. |
| 23 | Mac | Sign out while a private chat is open | Private access closes and cached entries disappear | Pass | Logout ended the gateway stream and pending grant. A cold client withheld joined entries pending identity verification. A stale tab could not reconnect. |
| 24 | Mac | Switch between two accounts with cached workspaces | Hide the previous account during revalidation | Pass | Reproduced a cached account appearing during verification. Cold starts now check the subject. Switching accounts invalidated the older grant and tab. |
| 25 | Route | Expire login during a chat, sign back in | Stream closes and the intended chat returns | Pass | A six-second router login expired during a live task. The old view offered sign-in. The same test account returned to the exact task and draft with no new worker write. |
| 26 | Web | Follow an invite or chat link signed out, complete fixture sign-in | Original host and destination open | Pass | Return-path tests retained invitation, DM, draft and chat targets. |
| 27 | Route | Enroll two hosts and inspect directory from each identity | Each owner sees correct names, pins and presence | Pass | Two-host account isolation and offline picker checks passed. |
| 28 | Host | Stop sharing, continue private work and re-enable it | Private service stays up and host reconnects | Pass | Stopped the last share, wrote to the private journal while offline and renamed the workspace. The guest regained access after the owner enabled sharing again. |
| 29 | Team | Disconnect access, then try a previous client | End active access with scope clear | Pass | Signing out closed the stream and invalidated the cookie with 401. A fresh sign-in restored membership. Stopping a share is a separate action. |

## C. Model and web provider setup

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 30 | First | Send initial draft, enter a fixture key and choose model | Selected model answers original task | Pass | PTY verified the model in the captured request. |
| 31 | Key | Configure later via CLI, TUI setup and owner settings | All routes update readiness | Pass | Used the CLI login, keyboard setup and owner settings. A guest lacked key controls. Removing a key exposed stale model readiness in the picker. See 194. |
| 32 | Model | Discover an installed local model with no external key, send a task | Use the detected backend | Pass | A fresh Mac profile used local llama3.2 through Ollama with no API key. It answered 72 and also attempted a write with no path. The journal recorded the error and the project stayed empty. |
| 33 | Model | Select different model, search and fetch endpoints | Each operation reaches its chosen adapter | Pass | Restarted approval batch produced and exported both independently configured results. |
| 34 | First | Run a first chat with no search configuration | No web setup gate | Pass | Fixture reply arrived before the search setup step. |
| 35 | Model | Select direct HTTP fetch with no search key and fetch text | Usable excerpt from the chosen source | Pass | HTTP default selection and retrieval cases passed independently of model setup. |
| 36 | Key | Enter rejected credentials, correct them and retry | Identify the failed check and allow correction before a task runs | Pass | An invalid key failed the probe. No task ran. Replacing it via hidden keyboard input allowed the task. Explicit storage saves before testing. |
| 37 | Key | Save an account key on one host and sign in on a second | Both can use matching targets without a key picker | Pass | The two-installation CLI test verified reuse, replacement and revocation with disposable accounts. |
| 38 | Key | Rotate or remove an account key, then request it again | Retrieval follows the current account record | Pass | Cutover. The router returned the replacement, then denied retrieval after deletion. |
| 39 | Key | Replace, clear and reprobe the saved provider | Readiness reflects effective credential | Pass | Replaced an installation key and ran a task. Removal made both the CLI test and the next task report missing credentials. See 194 for the browser picker. |
| 40 | Model | Change model, endpoint and effort, then open another chat | Only saved defaults propagate | Pass | The browser sent the chosen endpoint, model and effort. Captured local POSTs kept the current model, then used the saved one for new chats. An explicit server chose its own model. |
| 41 | Model | Select a missing model or stop its backend | Show unavailable with a way back to selection | Pass | Structured readiness identified missing models and discovery failure. |
| 42 | Model | Inject rate limit, malformed stream, interruption and network failure | Show distinct failures and preserve partial evidence | Pass | Isolated provider returned 429, malformed data, a truncated stream and a closed socket. Each command failed with an error, the partial chunk remained in the journal, and retry succeeded. |
| 43 | First | Send with no model, cancel, reopen setup, configure and send | Draft survives until deliberate send | Pass | Installed PTY exercised both cancellation and completion. |
| 44 | Team | Join a configured container chat and approve a task | No guest credential prompt | Pass | Packaged guest approved the owner's task using host configuration. |
| 45 | Key | Inspect guest responses, installation output and shared export | No provider key appears | Pass | Both model calls used a unique test key. The Linux service output, terminal, owner and guest views, and every exported file excluded it. Provider failures and CLI recovery also redacted the key. |

## D. Workspaces, hosting and connections

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 46 | First | Launch inside a clean project, return to it | Local workspace binds that directory | Pass | Installed CLI opened privately and showed the invocation path. |
| 47 | Host | Enable containers and create a named workspace | Separate worker and persistent project area | Pass | Packaged Docker test opened a new project and exchanged files. |
| 48 | Web | Choose New chat and type before choosing anything | Usable default composer with no premature session | Pass | Fixture created no root until first send. |
| 49 | Web | Pick another workspace and Proofs before sending | One new root under that folder | Pass | Request and toolbar agreed on /workspace/Proofs. |
| 50 | Mac | Select a newly enrolled Linux host by name | Correct pinned project opens | Pass | Native macOS WebKit found Lab Linux in the signed-in account picker and opened the enrolled ARM64 host by its pin. |
| 51 | Wire | Open the enrolled host in a browser | Pinned transport, authenticated project and stream | Pass | Chrome on macOS opened a Linux ARM64 host through the routed browser transport using the fixture identity. The pending request and the final result were visible. |
| 52 | Host | Start via Linux CLI, open same task remotely | Session, branch, folder and pending prompt match | Pass | The Mac opened the task created by the packaged Linux CLI and approved the pending shell command. The Linux client confirmed the session, branch, folder and decision actor. |
| 53 | Mac | Start a remote task and ask for a file | File exists on the selected host | Pass | Started a new chat in native WebKit in the personal host’s default project. Approved the shell command and saw the mean of 5. Linux verified the session folder and exact SVG bytes. |
| 54 | Mac | Switch device, owner and joined workspaces, then return | Navigation restores the chosen workspace | Pass | Local WebKit fixture passed warm return, invitations and relaunch. |
| 55 | Web | Switch identically titled chats with different hosts and folders | Restore project, files and draft independently | Pass | Chromium isolated clones by host and workspace. |
| 56 | Route | Open an offline host and reconnect it | Offline feedback then fresh connection | Pass | Disabled picker and relay reconnection without frame replay passed in fixtures. |
| 57 | Team | Open an online host whose worker cannot start | Distinguishable startup error | Pass | Member received the worker-start failure. |
| 58 | Native | Drop SSE mid-turn and resume at consumed cursor | Keep working and deliver each event once | Pass | Server lag and replay tests covered catch-up. Terminal reconnection is tracked separately. |
| 59 | Native | Restart with a pending action and reopen session | Recover current settings, history and action | Pass | Batch approval and interrupted-work restart tests passed. |
| 60 | Host | Stop and start private service separately from sharing | Private and public state are distinguishable | Pass | Installer and service tests checked private status before access and after host stop. |
| 61 | Host | Close the client or SSH shell, then log out of host | Service behavior and persistence are clear | Blocked | An SSH disconnect left the private service usable from a new session. The test host had user lingering enabled. A full host logout was not exercised. |
| 62 | Host | Reopen a CLI project remotely and compare paths, keys and execution | Retain host-specific choices | Pass | Linux retained the CLI project and connection through Mac handoff. Host-only fixture credentials served the model and awk wrote into the selected Linux folder. |

## E. Collaboration, invitations and direct messages

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 63 | Web | From Members open Invite, review target, create link | Only deliberate creation issues an invite | Pass | Fixture saw zero requests on review and one on confirmation. |
| 64 | Mac | Open an invitation in the app and return after login | Joined workspace appears under correct account | Pass | WebKit fixture covered invitation handoff and return. |
| 65 | Web | Follow link as browser-only guest and accept | No local install needed | Pass | Browser invite and host redemption fixtures passed. |
| 66 | Route | Redeem while already signed in | Membership and destination match | Pass | Two-identity hosted login and join passed. |
| 67 | Web | Follow bad, stale or already consumed links | No unintended second grant | Pass | Rejected invalid, expired and consumed links for the same and a third identity. A lost response did not duplicate membership. There is no separate invite revocation command in this path. |
| 68 | Web | Drop the first redemption response and reopen | Exactly one membership | Pass | Invitation test reopened as an existing member. |
| 69 | Team | Create creator-only, named and all-member chats | Audience remains separate from membership | Pass | Access-store and live hosted visibility checks passed. |
| 70 | Team | Invite a new person and enumerate roots, child sessions and search hits | Only eligible history and actions appear | Pass | Directory, chat-window, search, event and child visibility checks passed. |
| 71 | Team | Send a task as owner, reply and approve as a second person | Shared chat with distinct attribution | Pass | Hosted collaboration and packaged two-person figure passed. |
| 72 | Web | Address a person first, then include the agent | Human post versus model turn follows intent | Pass | Used the keyboard to address a teammate. The human post carried the person’s ID. Adding an explicit agent mention selected a model turn with the same participant ID. |
| 73 | Team | Try the same actions as owner, collaborator and assigned reader | Respect project and role grants | Unsupported | Personal guest and container collaborator checks pass. No assignable read-only role. |
| 74 | Host | Ask for a figure, approve as another container member | Actor and one result appear in both views | Pass | Matched actor, call ID, result and file bytes against archive. |
| 75 | Host | Attempt the operation as a personal guest | Controls hidden and host enforces restrictions | Pass | Personal policy and browser fixture restricted agent, file and approval operations. |
| 76 | Team | Open a pair DM, exchange notes, rename and reopen | Private, attributable human messages only | Pass | DM pair and gateway tests separated journal chat from model dispatch. |
| 77 | Team | Read shared project files while checking DM visibility | Shared files do not make DMs public | Pass | Pair isolation and separate workspace file grants verified. |
| 78 | Mac | Stop sharing and attempt to reuse the old connection | Disconnect remote clients with scope clear | Pass | Stopping one share ended the guest’s event stream and returned 404 for the chat while another workspace stayed online. Sharing preserves membership. |
| 79 | Web | Receive a later message, open it and inspect read positions | Dismiss unread state in the right chat | Pass | Notification tests covered DM heads, tabs, clones, reload and account scope. |
| 80 | Team | Open a shared URL as a member and an outsider | Route preserved, private content protected | Pass | Link routing plus host checks for windows, events and usage passed. |

## F. Terminal

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 81 | First | Run belltower in a project terminal and inspect guidance | Ready composer shows folder and model | Pass | Mac tester saw folder and model. The local label and model availability were ambiguous. |
| 82 | First | Choose provider, key and model using the keyboard | Return to the draft and submit | Pass | Selected model and search by keyboard. Linux enrollment also returned to chat after the second client matched the approval code. |
| 83 | Term | Type, edit, copy, paste and submit plain text | Only intended text is sent | Pass | Copied into a private tmux buffer and pasted Unicode. Edited the line with Backspace, Ctrl+U, Ctrl+W, Ctrl+A and Ctrl+E. No POST before Enter and exactly one afterward. |
| 84 | Term | Use Shift+Enter and bracketed multiline paste | Insert newlines without accidental submit | Pass | In tmux, Shift+Enter and Ctrl+J inserted newlines. A 320-line, 9,279-byte paste sent nothing until Return and then made one exact request. |
| 85 | Term | Move across wrapped lines, browse history, delete words and undo | Cursor and recalled drafts remain coherent | Pass | Editor input tests and Ctrl+Y restoration passed. |
| 86 | Term | Type slash, filter, use arrows, Tab, Return and Escape | Predictable menu completion and dismissal | Pass | Typed /mo, selected with arrows and Tab, dismissed with Escape and reopened the model picker with Return. |
| 87 | Term | Write a draft, press Ctrl+O, open setup and cancel | Original edits restored | Pass | Ctrl+O and cancellation restored the exact text. The old notice implied a failed send. See 186 for the correction. |
| 88 | Term | Use question mark and /help to discover actions | Bindings and extended actions are visible | Pass | Live tester found the draft shortcut. Help tests cover secondary commands. |
| 89 | Term | Open /setup and choose access, model and search | Only available choices appear and each returns | Pass | In a Linux ARM64 PTY, selected search and remote access via /setup, confirmed the host code from another client and returned to chat. Model setup preserved the pending draft. |
| 90 | Term | Try /model, /models, /use and /defaults in two chats | Current selection and saved defaults are clear | Pass | The released /new ignored the saved model. Exercised /models, /model and /use. Changed /defaults, then checked the original chat, /new, Ctrl+T and an explicit server against the captured requests. |
| 91 | Term | Use /new, switch with an unsent draft and search /resume | Correct chat and text restored | Pass | Used Ctrl+O to open a new chat and search /resume by partial title. Both chats recovered their drafts. Results are scoped to the project. |
| 92 | Term | Compare /status and /doctor with a backend offline | Name the unavailable component and remedy | Pass | A stopped backend used to produce an ambiguous ok. The terminal now separates server health from provider failure, offers recovery and reports a healthy provider after restart. |
| 93 | Term | Stream a task through a tool and finish the turn | Visible progress then one final response | Pass | Terminal and rendering cases cover streaming, reasoning and committed output. |
| 94 | Term | Run /inspect session after a tool | Inspect results and return without transcript duplication | Pass | tmux driver checks call details and one visible reply. |
| 95 | Term | Approve one shell request and deny a second by keyboard | Exactly the displayed actions resolve | Pass | A reused call ID hid the second command in 0.1.12. Three commands with one ID now show the right preview through branch switches and restart. Only the approved one ran. |
| 96 | Term | Answer a clarification and wait for resumed work | One answer targets the displayed prompt | Pass | The keyboard answer follows the displayed question. After prompt replacement an old answer is rejected, remains recoverable and cannot advance the new request. |
| 97 | Term | Submit a follow-up during work and use /steer | Queue or steer without losing text | Pass | Ordered queue tests and tmux steer sequence passed. |
| 98 | Term | Press Escape during a held model response | Cancellation with no late output | Pass | tmux and JSONL assertions exclude late text. |
| 99 | Term | Try Escape and Ctrl+C in menus, drafts, active work and idle | Back, clear, cancel or exit by context | Pass | Prompt undo and exit worked in the installed TUI. Input tests cover active work. |
| 100 | Term | Detach while a turn runs and rejoin | Original session continues | Pass | Detached during a held request, rejoined the active task and released the provider. Observed one POST and one completed answer. |
| 101 | Term | Fork, switch branches, compact, inspect history and usage | Restore the selected history and show session and whole-task usage | Pass | Forked and switched with Alt+P and Alt+N. History now labels both branches. Compaction reduced 5,854 tokens to 3,833. Usage distinguishes the chat and whole task. |
| 102 | Term | Resize to short and narrow dimensions while streaming and typing | Stable cursor, transcript and draft | Pass | Shrank the terminal to 70×8 during streaming and editing. All 31 parts remained in history, the draft stayed visible and Ctrl+C cleared it from scrollback. Also checked a wrapped question at 19×5. |
| 103 | Term | Render long Unicode, code, table and large tool output, scroll back | Safe wrapping with bounded work and usable history | Pass | The released build lost 55 rows. After repeated resizes, 96 numbered rows, the follow-up and 250 lines of tool output survived. Reopening made no extra provider request. |
| 104 | Term | Break the event stream, keep it down and reconnect | Back off and resume exactly once | Pass | Forced a disconnect. The stream retried once and replayed only new text. A separate sparse-page test restored all 250 messages and the command in order. |
| 105 | First | Exit and reopen, check terminal and session recovery | Terminal modes restored and history accessible | Pass | Four exits restored identical terminal modes. Reopened the saved chat, saw one replay and no new provider call. |

## G. Desktop and browser

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 106 | Web | Open a fresh application and type a first chat | Reach composer without an unnecessary wizard | Pass | Hosted composer focused automatically. Native direct mode requests a folder separately. |
| 107 | Web | Type before a workspace is ready, open setup and cancel | Draft survives setup and changing destination | Pass | Unsent text restored per workspace after cancellation. |
| 108 | Web | Use New chat, pick workspace, Proofs, a person, model and effort, send | One configured root and correct first post | Pass | Chromium checked folder, audience, budget, model and reasoning against the captured root. |
| 109 | Web | Compare selected chat toolbar and model with original controls | Accurate location, audience and model | Pass | Direct connections now name the actual host. Inspected the hosted folder, audience, model and reasoning against the captured first request. |
| 110 | Web | Type in A, switch to B, return to A | Unsent edits are scoped to A | Pass | Fixed loss of reply text across workspaces. Restored the right drafts under the verified identity. Rejected notes survived and uncertain sends stayed out of tab storage. |
| 111 | Web | Browse recents, choose Group by workspace, then restore recency | DMs interleave and grouping changes ordering only | Pass | Navigation fixture checked recent titles and grouping without a pinned section. |
| 112 | Web | Use Ctrl+K or Cmd+K, search for chat, person and workspace | Correct destinations without losing draft | Pass | Shortcut search found the person and matching chats, including duplicate titles. Workspace names filter their chats. Selecting the result preserved the earlier draft. |
| 113 | Web | Open each Lab notes title on different workspaces and a clone | Correct host and workspace distinguish them | Pass | Accessible names and host-specific navigation matched. |
| 114 | Team | Rename a disposable chat, search, link, export and remove | Operations respect audience and target | Pass | Removed a stale DM call that broke in-chat search. Retested search after renaming, inspected the copied link and exported bytes, then removed only the selected chat. |
| 115 | Web | Resize left tray, collapse it, reopen and change width | Manual choice and navigation persist | Pass | Dragged the left tray from 230 to 328 px, resized by keyboard and reopened it with the draft intact. |
| 116 | Web | Resize Files, focus browser, Escape, close and reopen | Restored file and composer state | Pass | Resized Files from 384 to 488 px and used keyboard, focus mode and Escape. Reopened the same CSV with the draft intact. |
| 117 | Web | Keep both trays open across desktop and narrow widths | Usable split or intentional stacking | Pass | Resized from 1,280 through 1,024, 820, 680 and 390 px and back. Both trays changed between split and overlay layouts. |
| 118 | Web | Check title, both tray buttons and composer at each width | No unintended overlap | Pass | Bounding boxes and minimum conversation width passed. |
| 119 | Web | Open and dismiss each workspace, folder, member, model and effort picker | Keyboard and pointer both work | Pass | Exercised workspace, folder, audience, model and reasoning controls by pointer and keyboard. Native typeahead selected the reasoning level. |
| 120 | Web | Attach an image, preview, remove, fail and retry a send | Keep the draft and bytes on failure and clear them after a successful send | Pass | The browser rejected an invalid type and allowed PNG preview and removal. A simulated 503 kept the preview and draft. The retry used the same ID and bytes. A slow image blocked Enter and Send, and late cancelled or superseded reads never replaced the selected image. A return to the workspace required reattachment or removal. |
| 121 | Web | Type @, filter and choose a person with arrow keys | Intended mention inserted and routed | Pass | Filtered people, selected via arrow and Enter and checked the participant ID on the human post. Two namesakes and a delayed roster also kept it away from the model. |
| 122 | Web | Stream Markdown, equations, code, images and tool rows | Incremental and final render agree | Pass | Prefix comparison, image-only and tool rendering checks passed on fixture inputs. |
| 123 | Web | Expand group then one tool, close it and inspect an error | Load only requested detail and retain chat | Pass | Browser materialized one step. Transcript tests distinguish failed maintenance. |
| 124 | Web | Approve, deny, answer, queue and cancel in an active task | Controls correspond to granted operations | Pass | Approved, denied and answered using the exact request sequence. A queued follow-up returned after reload. Stop selected the right branch and turn. Hosted chat offers queuing, with explicit steer in the TUI. |
| 125 | Web | Open usage, inspect charges and set a draft budget | Separate settled, estimated and unknown costs | Pass | Cost renderer and limits tests passed. New root carried the chosen limit. |
| 126 | Web | Open subagents from usage and select a child then parent | Show correct graph, task usage and session state | Pass | Opened the usage graph and selected child then parent. The active marker, transcript and 300 versus 1,300 tokens followed the selection. |
| 127 | Web | Open profile, notifications and settings below chats | Three accessible actions in a single row | Pass | Browser checked footer positions, account and signed-out Workspaces with one sign-in action. |
| 128 | Web | Find a setting, change it and leave settings | Original chat and draft restored | Pass | Used keyboard search in Settings, toggled Press Enter to send with Space and reopened Settings. The value and draft survived. |
| 129 | Web | Go back and forward between projects, chats, files and settings | Restore destination without mixed history | Pass | Chromium Back and Forward restored two same-workspace chats with their own drafts and returned through Settings. Switching away from a hosted workspace and back restored both file tabs and their previous and next paths. The Mac Back command and WKWebView Forward also restored two chats and their drafts. |
| 130 | Web | Relaunch or reload mid-response | Reattach with no duplicate transcript | Pass | Reloaded Chromium after partial output. Resumed from event 3, ignored a duplicate and rendered one user message and one answer without resubmission. |
| 131 | Web | Navigate without pointer, check focus, names, hover and disabled states | Reach controls and understand failures | Pass | Traversed keyboard controls at 1280 and 390 px. Dialogs, Find a chat, trays, Files, Settings and account restored focus. Checked empty results, names, hover and disabled Send. |
| 132 | Web | Exercise empty, loading, offline and long-directory states | Stable layout and meaningful recovery | Pass | Held a request, opened an empty workspace, recovered from a host error and reached row 149 of 150 by keyboard. |
| 133 | Mac | Compare shared workspace actions in WebKit and Chromium | Same names and grants where supported | Pass | Chrome reopened a Linux CLI task. Native WebKit started a new one on the same host. Both used the host picker, approved a command and showed its result. Native directory and service controls are Mac-specific. |
| 134 | Web | Count repeated controls and first-chat steps | One important action per decision | Pass | One signed-out sign-in button, no rail, no pins and no root before send. |

## H. Files, terminals and workspace execution

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 135 | Web | Open Files, browse nested folder and inspect its path | Listing follows active chat project | Pass | UI file tests plus nested hosted access passed. |
| 136 | Assay | Create, read, edit, rename and remove scratch files | Correct bytes in chosen workspace only | Pass | Used real file tools on a temporary project to create, read, edit, rename and remove a Unicode CSV. Verified the resulting files and the tool records. |
| 137 | Web | Preview and download text, image, PDF and generated SVG | Original bytes available for supported formats | Pass | Text, PNG, SVG and the PDF rendered in the workspace. The PDF also opened in the expanded preview after narrowing the fixture to the app origin. All four downloads matched their expected SHA-256 digests. |
| 138 | Web | Open multiple tabs, close and reopen recent file, use back and forward | Each tab restores the right file | Pass | Navigated twice in a file tab, closed it, retained a sibling and reopened the SVG from Recent. |
| 139 | Team | Start terminal in a nested chat and print working directory | Matches selected project | Pass | Hosted PTY test verified path, access and recorded operator. |
| 140 | Assay | Read input, write code and run it against project data | Result derives from the selected files | Pass | Native and worker assays verified the generated figure. |
| 141 | Team | Compare the same project in Files, shell, terminal and child | All see shared project changes | Pass | Hosted nested project and child case exercised the shared folder. |
| 142 | Assay | Repeat the analysis locally and in a nested container folder | Equivalent artifacts from both placements | Pass | Team job checked both normal and nested runs. |
| 143 | Win, Assay | Use Unicode and spaces with nested native paths and separators | Directory and shell preserve path identity | Pass | A Windows ZIP task ran from Research project Ω. The native assay renamed a CSV from Ω to Δ. Separate folder and shell tests checked Windows separators. |
| 144 | Native | Open a missing file and directory and run an unavailable command | Show useful errors and keep session usable | Pass | Observed missing-file and inaccessible-folder errors and status 127 for an absent executable. Read the valid input on retry. |
| 145 | Win | Cancel a long command that has children | All descendants stop | Pass | Windows cancellation and timeout plus Unix shell tests passed. |
| 146 | Host | Compare personal guest and container access to files, host keys and peers | Correct isolation and grants | Blocked | Personal guest file access and key administration were denied. Container project and file isolation passed. The live public web network test requires the optional bridge and host firewall. |
| 147 | Model | Fetch a complete resource to a project and read it with another tool | Saved original bytes match hash | Pass | Approved a fetch of IANA’s example domains page. The receipt, 5,091 bytes on disk and a later file read agreed on SHA-256 and size. |

## I. Agent behavior and scientific work

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 148 | First | Ask a simple question without tool calls | One assistant reply | Pass | Fresh terminal reached the fixture answer. |
| 149 | Assay | Ask for a figure with dependent file and calculation steps | Later calls use earlier results | Pass | Assay read data, ran project work and matched final output. |
| 150 | Model | Search alone, fetch alone, then use both in a task | Independent routing and recorded results | Pass | Adapter tests and two-client approval batch passed. |
| 151 | Model | Change the selected search backend only | Model and fetch stay unchanged | Pass | Changed only search from OpenAI to Exa between CLI tasks. The captured requests retained the first model and extract backend. |
| 152 | Model | Switch model while retaining web settings | Existing search and fetch still route | Pass | Switched the model from lab-alpha to lab-beta, keeping the same Exa search and extract endpoints. Verified the three request logs. |
| 153 | Native | Call an MCP tool, stop the server, recover and retry | Other work proceeds during outage | Pass | A stalled stdio server used to block discovery. Stdio and HTTP now have a five-second discovery deadline per server. Healthy calls and unavailable-server reporting passed. |
| 154 | Trace | Delegate a review, follow progress and inspect parent and child | Distinct identities and linked responses | Pass | Offline multiplayer example and runtime linkage tests verify delegation. |
| 155 | Native | Run sibling agents and inspect identities and total cost | Independent mailboxes and correct aggregate | Pass | Concurrent descendant, mailbox and task usage cases passed. |
| 156 | Native | Approve, deny, clarify, retry and interrupt tools | Attributable decisions and no unintended replay | Pass | Competing replies admitted one decision. Obsolete same-ID answers failed after replacement. Approval, denial, retry and interruption tests passed. |
| 157 | Native | Reach a spend or ancestor time limit | Stop at the limit and display the reason | Pass | The native client saw an exhausted budget. A subsequent message received HTTP 400 with a budget exhausted diagnostic and did not enter the queue. |
| 158 | Assay | Read the plate CSV, generate an SVG and inspect trace | Figure agrees with the inputs and journal | Pass | Verified actual artifact plus source and recorded evidence. |
| 159 | Assay | Use the project’s Python toolchain for a scientific calculation | Computation runs in the chosen environment | Pass | Native and container runs verified the assay. |
| 160 | Assay | Change an input value and repeat | New output reflects the edit | Pass | On the same task, corrected the bad input and changed one value from 14 to 18. The measured gap moved from 5 to 7 and the treated bar reached 13. |
| 161 | Trace | Inspect a failed analysis and its recorded tool error | Explain the failure from evidence | Pass | The malformed numeric cell produced ValueError and exit 1. Matched all 18 tool records to the archive, fixed the CSV and verified the new SVG. |
| 162 | Host | Request a figure through terminal and remote clients | Same project identity, result and trace | Pass | Packaged remote approval case compared artifacts and live versus exported fields. |

## J. Trace, recovery and interoperability

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 163 | Trace | Verify and inspect the multiplayer archive, identify requester, approver, models and tools | Evidence explains the computation | Pass | The offline reviewer reproduced a difference of 5. Previously this required reading raw events to find the approver. `bt-record inspect` with `--kind approval` now shows both participants. See 187. |
| 164 | Trace | Export a complete task and verify it offline | Matching snapshot and readable result | Pass | Packaged export and offline verification passed. A wrong digest was rejected. |
| 165 | Trace | Pack a parent and child and inspect the graph | Both members and links preserved | Pass | Portable round-trip and multiplayer archive verified. |
| 166 | Trace | Move a trace to another OS and review without the project | No local file dependency | Pass | Mac bt-record verified and inspected the Linux .bttrace after disconnection. The separate Linux and Chrome exports had identical SHA-256 digests. |
| 167 | Trace | Change original files after capture, then inspect attachments | Original evidence remains readable | Pass | Snapshot and image validation checks plus offline SVG retrieval succeeded. |
| 168 | Assay | Interrupt a model stream and inspect failure export | Preserve partial bytes and uncertain outcome | Pass | Failure and server-crash evidence scenarios passed. |
| 169 | Native | Restart during a pending approval or question and resume | Only that pending action can resume | Pass | Restarted the independent search and fetch batch. A repeated call ID retained the right command after server and terminal restart. Superseded answers were rejected. |
| 170 | Native | Lose the POST acknowledgment, retry identical request and reconnect | Single admission and at most one tool effect | Pass | Lost acknowledgments now reuse the receipt. Repeated queued, dispatched and dropped submissions did not repeat execution. The terminal also waits on an outstanding POST. |
| 171 | Assay | Send malformed, failed, cancelled and reasoning-only model streams | Retain raw evidence and accurate terminal state | Pass | Provider failure cases and raw evidence tests passed. |
| 172 | Trace | Compare live events, replay, archive and OTLP for one call | Exact input and output correspond to the same call | Pass | Fixed missing late output and inferred inputs. Manifest-based calls, repeated IDs, partial evidence and the exported conversation now match the committed events. |
| 173 | Trace | Follow disposable external Codex and Claude logs then inspect them | Capture original bytes, lineage and interruptions | Pass | Ran isolated Codex and Claude CLIs against local model fixtures. Followed their own logs, reopened captures, found both prompts and answers and extracted all 34,176 and 2,245 bytes unchanged. |
| 174 | Native | Run a trial, check output and review frozen evidence | Unknown grades remain distinct from failure | Pass | Ran 12 arithmetic trials plus import, export and grading checks including failed and interrupted evidence. Inspected the offline HTML report. |
| 175 | Trace | Compare task, child and per-call usage across changes | Preserve exact, estimated and unknown costs | Pass | The TUI uses the host task and session totals. Tests preserve estimates, unpriced or incomplete calls and mixed models. An eight-call unpriced archive stayed unpriced. |

## K. Platforms and operations

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 176 | Install | Run packaged Linux on both architectures and baseline x86 CPU | Archive supports ordinary runtime dependencies | Pass | Native musl packages ran in Oracle 9. QEMU x86 exercised SQLite and TLS. |
| 177 | Install | Start and stop with systemd user service and fallback | State and restart behavior agree | Pass | An isolated systemd user unit reused its PID on a second start and got a fresh PID after stop and restart. A separate packaged first-run PTY forced the detached fallback. |
| 178 | Mac | Open packaged CLI and app on both architectures | Shipped products start and navigate | Pass | Both Mac architectures opened the exact extracted app and confirmed a clean exit. The packaged CLI first-run PTY configured a provider, retained the draft and received the reply. Public download handling is tracked in 04. |
| 179 | Win | Start CLI, select folder, execute shell and cancel descendants | Correct paths and cleanup | Blocked | The Windows ZIP started a session in a Unicode directory. Separate Windows tests verified shell execution and descendant cancellation on timeout and cancel. Interactive cancellation in the packaged TUI was not exercised. |
| 180 | Key | Use OS credential storage and fallback without a keychain | Private retrievable credential with documented behavior | Pass | Apple silicon and Intel Keychain and Windows Credential Manager passed save, load, list, delete and absence checks on a disposable key. Separate tests verified file fallback and private file permissions. |
| 181 | Wire | Sign in, reload and reconnect pinned workspace | Retain authorized session and event cursor | Pass | Browser tests covered redirect, reload, new sign-in, resumed cursor and pinned reconnection. A changed account hid the old view. Live provider login is tracked separately in 18. |
| 182 | First | Run a noninteractive task with structured output, then provoke failure | Machine-readable result and distinct exit status | Pass | Piped input and JSON success exited 0. Forced provider denial produced a recorded failure and exit 1. Empty stdin exited 1 with a human diagnostic. |
| 183 | Install | Interrupt or corrupt an installation and retry | Old usable state survives, malformed files repaired | Pass | Checksum, failed transaction, missing files and repair cases passed. |
| 184 | Install | Compare install instructions and advertised downloads to actual version | Matching platform, artifact and executable | Blocked | README and installer identify the CLI and desktop builds separately. At review time the public CLI and GitHub previews were 0.1.12 while the OpenSci Mac download still advertised 0.1.11. |
| 185 | Mac, Host | Collaborate on a remote Linux host, execute and inspect the archive on another OS | Complete handoff with identity and evidence | Pass | On the Mac, Chrome resumed a Linux CLI task and approved its command. Its archive matched the Linux copy byte for byte. A separate shared chat captured a collaborator’s note. Offline inspection on the Mac confirmed the command, both actors across the two chats and two unpriced calls. |

## L. Additional cases found in the review

| # | Setup | Action | Expected | Result | Observation or gap |
| --- | --- | --- | --- | --- | --- |
| 186 | Term | Cancel manually opened setup over an unsent draft | Return without suggesting a failed send | Pass | Closing voluntary setup preserves a draft without implying a failed send. The retry notice remains for a failed send. |
| 187 | Trace | Inspect a native archive with the recorder CLI help | Find archive review and approval evidence easily | Pass | Inspect now opens a verified archive or a session ID. List includes native imports. Found the requesting and approving actors and unpriced calls in the multiplayer example. |
| 188 | Native | Reuse a provider call ID then deliver an old approval or answer | Reject an obsolete decision | Pass | Terminal and browser send the displayed request sequence. A stale or competing response cannot settle its replacement. The gateway attributes the accepted response. |
| 189 | Web | Delay posting in A, edit or switch to B, then resolve A | No draft loss and no error in B | Pass | Switched chats while a reply was in flight. Its error stayed with the original chat and a later edit survived. Retrying a human note kept the route, time and ID. |
| 190 | Term | Switch branches on another client while the terminal follows a session | No sibling output displayed on the old branch | Pass | An active branch change filtered sibling events without skipping later records. Replay and live delivery agreed. |
| 191 | Model | Count backend probes during one status or selection operation | Reuse the observation within that decision | Pass | Counted backend requests in the launcher and setup. A status or doctor operation dropped from three and two probes of two endpoints to one each. |
| 192 | Trace | Interrupt a remote trace push, reopen and retry | Preserve earlier heads and release the lock | Pass | Killed-writer and content-addressed snapshot tests passed. |
| 193 | Native | Queue a message with an image, change settings and resume work | Keep its bytes and original settings revision | Pass | After a model change and SQLite restart the turn recorded the original settings revision. The captured provider request kept the original message ID, image bytes, connection and model. |
| 194 | Web | Add and remove an owner key with the model menu open, then switch hosts | Refresh model, credential and effort choices only on the intended host | Pass | After a successful key change the browser invalidated the inventory and reasoning selection. A late answer from the previous host could not replace the new choices. |
| 195 | Term | Replace a pending approval or question before pressing Enter | Require a decision for the prompt now displayed | Pass | A replacement prompt required a fresh choice. The selected row stayed visible in a narrow terminal. The previous decision could not advance the new prompt. |
| 196 | Native | Repeat a tool ID across requests and mix policy, pending and human decisions | Count calls and decisions from distinct committed events | Pass | The journal counted both requests and their resolutions separately, including policy decisions. A pending request did not add a completed decision. |
| 197 | First | Send a draft with a stale model default and one available alternative | Use the discovered model and keep the prompt | Pass | The first send used an available alternative from the discovered inventory when the old default was absent. The original draft reached the provider. |
| 198 | Term | Use /defaults and /new with an explicit server | Use host defaults and avoid changing local settings | Pass | The explicit server used its own model. The client default stayed local and no client configuration was recorded on the remote host. |
| 199 | Trace | Request all HTTP export formats, an unknown format and a missing session | Wire names match documented routes and invalid input gives useful feedback | Pass | The raw response once used share_gpt. The response, route, schema and terminal now agree on sharegpt. Invalid names return a non-retryable 400 with choices. Missing sessions return 404. |
| 200 | First | Offer two local models and try a third choice or an unavailable --model | No unsupported model is saved | Pass | The old third option saved a missing ID. Both model and setup model now reject the extra choice. The configured model and file bytes are unchanged. |
| 201 | Wire | Switch accounts in a second tab, then return during a host outage | Conceal old content on confirmed identity change and keep drafts private | Pass | A delayed response could not reveal a previous account’s draft. Even with no account directory and an offline host, the relay identified a changed sign-in. Returning with the same login kept the text. |
| 202 | Eval | Run a separate evaluation client through read, write, one-time approval and export | The actual file and archived answer match the task | Pass | A separate evaluation client needed the current request sequence and legacy-bundle spelling. The adapted client passed exact answer, file creation and one approved shell task against a loopback model. |

## Repeating the checks

Start with the narrow test linked from the setup table. For retry, permission or evidence changes, also disconnect one real client, reopen the session and compare the answer, actions, files and charges with the exported record. A repeated message must keep its original operation, session, branch, actor and content. Conflicting reuse must fail. Reconnecting a reader must have no execution effect.

For an end-to-end retest, launch a clean terminal in a temporary project and configure a fixture model. Start a task that requires approval. Enroll the host, reopen that task through an authorized client and compare the folder and pending action. Repeat in an isolated workspace with a second participant. Match the resulting file bytes, journal actors, request and result IDs and charges to the exported task. Review the archive away from the original project.
