# Belltower for Mac

Belltower uses the same workspace UI in the desktop app and the browser. A Mac can host its own workspace and join workspaces on other computers.

## Open the app

Choose **Apple silicon** or **Intel** on the [OpenSci download page](https://opensci.chat/download/). Both ZIPs include the workspace runtime. Open the ZIP, move **Belltower.app** to **Applications**, and open it. The preview supports macOS 13 or later. It has an ad-hoc signature and is awaiting Apple notarization. [Apple’s first-open guidance](https://support.apple.com/en-us/102445) · [Mac CLI](https://opensci.chat/download/#cli) · [Agent installation prompts](https://opensci.chat/download/#agent)

The same v0.1.12 app ZIPs are available directly from GitHub Releases. [Apple silicon](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.12/Belltower-Apple-silicon.zip) · [Intel](https://github.com/sbooeshaghi/belltower/releases/download/v0.1.12/Belltower-Intel.zip)

**To join**, follow an invitation and choose **Open in Belltower** or **Continue in browser**. Sign in with ORCID if prompted, then accept the invitation to open its workspace. You can also paste an invitation or chat link under **Workspace → Join via link…**. Guests can join without installing Docker or setting up provider keys.

**To work locally**, type a message on Home and choose **Open local chat**. Start Docker Desktop if prompted. Belltower opens your local workspace, creating **My workspace** on first use. Review the draft, choose a folder and model if needed, and send. To create a separate named workspace, choose **Workspace → New workspace…**. Belltower loads the bundled runtime on first use. The lightweight developer ZIP builds it locally. New local workspaces start with sharing off. You can create chats, open files and export traces without an OpenSci account. Cloud model and search calls need their own provider credentials and network connection.

**To return**, choose a chat or a person in **Recent chats**. Conversations with activity appear newest first across workspaces. People without a conversation appear below them. Choose **Group chats by workspace** to organize the same list by workspace. Duplicate names include the workspace beneath them. Press **⌘K** (**Ctrl+K** on Linux) to search by conversation, person, or workspace. Opening a result selects its workspace and opens the conversation there.

Profile, notifications, and settings are below the chat list. **Settings → Workspaces** lists workspaces and owners, with actions to create a workspace, join one, and find remote hosts.

The workspace browser’s **New tab** opens files, the terminal, or the agent graph where available. It also lists recently viewed files from the current workspace folder. Choose **Expand workspace browser** for a full-window view and **Back to chat** to return to your draft.

Search settings by name, then use **Back to chat** to return to the same conversation.

**New chat** starts a private draft in the selected workspace. Use **Folder** to choose where the agent works and **Members** to include specific people or everyone in that workspace. To bring in someone new, the workspace owner can choose **Members → Invite to workspace…**. Choose the model and reasoning level in the composer, then send the first message to create the chat. The usage bar above the composer opens limits and the subagent graph. The graph and files open in the workspace browser. In a DM, the browser opens on request and shows the workspace’s shared files.

The Mac app keeps the two most recently visited workspace pages in memory alongside the current page. Switching back restores the open chat and its unsent draft after the host confirms access. On a first visit, the current screen stays visible while the workspace connects.

1. Open **Settings** inside your workspace to add model and search keys using the same credential store as the CLI.
2. Choose **Share via OpenSci** from the workspace menu. For a new host, compare the code and approve your Mac with ORCID. Sign in as the host owner and choose **Create invite link**. Send the link to your collaborator. Each person signs in with their own ORCID. **Stop sharing** closes remote access. Existing members can reconnect when you share that workspace again.
3. Keep the Mac awake, Docker running, and the host online while collaborating. Closing the window leaves hosting active. Use **Belltower → Hosting…** to stop or reconnect the host.
4. Use **Download trace (.bttrace)** from a chat's menu to review the session offline.

For a [bug report](https://github.com/sbooeshaghi/belltower/issues/new), include whether you were hosting or joining, what you clicked, what happened, and the event ID if the chat showed one. A full trace can contain both participants' messages and files. Share that evidence privately when needed.

The Mac stores its host identity, provider credentials, and workspace journals under `~/Library/Application Support/OpenSci/WorkspaceHost/`. Shared files live in the original Docker engine's per-workspace volumes. Each workspace worker is isolated from the host filesystem, credentials, Docker socket, and network. Model calls and web search/fetch use the gateway's connection. To bring a public file into a workspace, ask the agent to download it with `web_fetch`.

## How it fits together

The desktop launcher starts the team gateway and opens its `bt-web` UI on loopback with a device credential and pinned certificate. The gateway serves a separate TLS listener for OpenSci collaboration. Its access store records which workspaces the owner has shared. Both listeners use one worker manager, one set of files and one journal per workspace. A guest machine can open an invitation without setting up a runtime.

The Mac shell uses the bundled `desktop-host` helper for gateway start, status, and stop. On Linux, the bundled user service supervises the private native server and its optional OpenSci connection. Linux calls the shared Rust helper when preparing Docker workspace images and recording the selected engine. Both platforms use the same workspace image and OpenSci registration protocol. [Host controller](../../crates/bt-hostctl/src/main.rs) · [Linux service](../routed-host/linux_service.py)

The desktop directory keeps local workspaces under the OS user and joined workspaces under the signed-in OpenSci account. Each host supplies its own membership list. The app identifies a workspace by the host fingerprint and workspace ID and remembers its last chat locally. The routed page has an isolated navigation control. Only the bundled home can start or stop a host.

### Lifecycle verification

The supported desktop operations and Linux container preparation replace the Rust tests for the former Linux Docker gateway commands.

| Former check | Current coverage |
| --- | --- |
| Start, repeat start, and stop the Docker gateway | The desktop helper tests check loopback binding, restart, and reuse of the same container. The bundled runtime check verifies first launch and confirms the host identity survives restart. [Helper tests](../../crates/bt-hostctl/tests/lifecycle.rs) · [Bundled runtime](check-runtime.py) |
| Docker errors, private state, the original engine, source and archive integrity, and concurrent start and stop | The helper tests exercise those guarantees through desktop start and stop or Linux container preparation. They also check that Linux container preparation writes engine and socket settings without creating a gateway. [Helper tests](../../crates/bt-hostctl/tests/lifecycle.rs) |
| Ignore a receipt older than the Docker gateway | The former helper compared a status file with the container start time. The Linux service matches enrollment receipts to its request ID. [Linux service](../routed-host/linux_service.py) |
| Headless enrollment and a duplicate gateway | The routed gateway tests verify ownership, enrollment, and its serving lock. The packaged Linux service test verifies the approval code, private CLI journal handoff, and disconnect with local service still running. [Gateway tests](../routed-host/test_headless.py) · [Packaged service](../routed-host/test_service_connection.py) |

## Build from source

On a Mac with Xcode command-line tools, Rust via rustup, and Python 3.11+, run the following in the repository. The default universal build needs both Rust targets. Docker builds the images on the first **Start hosting**.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
python3 deploy/desktop/package.py mac --out target/desktop
```

Run `deploy/desktop/test-navigation` on a Mac to exercise Home, workspace switching, sign-in, and invitation handling in WebKit. With Playwright and Chromium installed, `node deploy/desktop/test-chat-navigation.mjs` exercises first messages, DMs, and file navigation across two simulated hosts. Both tests use isolated browser storage.

Publishing a tag starts both Mac preview builds. Each build verifies the corresponding published Linux runtime, exercises navigation in WebKit, and checks the packaged app. Once both pass, GitHub attaches the two ZIPs and their checksums to the same release. OpenSci staging can fetch those assets directly. [Desktop workflow](../../.github/workflows/desktop.yml)

For an artifacts-only build, run `gh workflow run desktop.yml`. It builds and tests fresh runtimes. Supply `-f release_tag=TAG` to use the verified runtimes from a current release. To build locally with an existing runtime, give `package.py mac` the matching `--arch arm64|amd64` and `--runtime DIRECTORY`. The packager checks the source revision, architecture and runtime SHA-256. Release maintainers can pass `--sign` with a Developer ID Application identity before submitting the app for notarization.
