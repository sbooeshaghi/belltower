# Belltower for Mac

Belltower on Mac and in the browser uses the same chat interface. Each chat has a host, a working folder and an audience.

## Open the app

Choose **Apple silicon** or **Intel** on the [OpenSci download page](https://opensci.chat/download/#mac). Both ZIPs include the workspace runtime. Open the ZIP, move **Belltower.app** to **Applications**, and open it. The app requires macOS 13 or later. Both downloads are signed with Developer ID and notarized by Apple. [Mac CLI](https://opensci.chat/download/#mac-cli) · [Agent installation prompts](https://opensci.chat/download/#agent)

On [GitHub Releases](https://github.com/sbooeshaghi/belltower/releases), use the version listed on OpenSci and choose the ZIP ending in `-notarized.zip` for your chip. The ZIPs without that suffix are the original ad hoc previews. Verify your download against its matching `.zip.sha256` file.

**Start on this Mac** by signing in with ORCID in your browser. Compare the device code and approve. Choose **Connect to LLM** and use an existing key, enter one or select a local model. Web search is optional. Sending before setup keeps the draft. A new chat in a worker gets a separate folder unless you choose one. Folders in one private volume share the same security boundary.

**Return to a chat** with a valid session. When Docker is unavailable on first use, you can chat without tools, files or local project context. A previously bound sandbox requires the same engine, volume and worker to reopen.

**Switch between Mac builds** by quitting the running copy with ⌘Q before opening another. Belltower runs once per Mac user. Opening it again normally brings the running copy forward.

**Switch hosts** from the selector above the message box in **New chat**. Choose **This Mac** for private work. To connect to another machine, sign in with ORCID from the profile menu or **Settings → Account**, then choose the host by name. You can sign out in either place. Hosts you own use matching account keys automatically. Choose a folder or an existing or new sandbox on that host separately. A dimmed chat belongs to an offline host. **Settings → Hosts** lets you archive old chats and sandboxes on this device and restore them without deleting any files.

**To join**, follow an invitation and choose **Open in Belltower** or **Continue in browser**, or choose **Join via link** in the host menu. Sign in if prompted and accept the invitation. Guests can join without installing Docker or supplying provider keys.

**For shared tools and files on this Mac**, choose **This Mac** and select **New isolated folder** in the folder picker. The app loads its bundled Docker runtime the first time you host. Developer builds without that runtime build it locally. Sharing starts off.

**To return**, choose a chat or person in **Recent chats**. Conversations appear newest first across hosts. Choose **Group chats by host** to organize the same list. Press **⌘K** (**Ctrl+K** on Linux) to search by conversation, person or host. Duplicate names include their host. Profile, notifications and settings are below the chat list.

**Message alerts.** Choose **Allow** when macOS asks about notifications. When Belltower is in the background, a completed agent reply in a connected chat can trigger a **Task complete** alert with [Light](macos/Sather/NOTICE.md), a recording of the Berkeley carillon. A human reply triggers **New message**. The Dock clock shows local time. **Reduce Motion** keeps the bell still. Click it to return to the conversation. Chat names and message text stay private. In the foreground, use the bell in the sidebar. Change alerts and sounds in **System Settings → Notifications → Belltower**.

The file browser’s **New tab** opens files, the terminal or the agent graph where available. The address shows the full path on the host. For guests it starts at the shared folder (`/`). Click a folder name to go there or its arrow to browse its contents. Long paths stay on one line. Use **…** to jump to any hidden folder. Click the filename or **Edit path** to type an absolute path or one relative to the current folder. Press Enter to open it or Escape to cancel. Choose **Expand file browser** for a full-window view and **Back to chat** to return.

Settings has its own sidebar. Search by name or open **API keys** from the profile menu to add, test, replace or remove keys in place. Choose **Back to app** to resume the same draft and file tabs.

**New chat** (⌘N) starts a private draft on the current host. Above the message box, choose the host, folder and who can see the chat. Clear a selected folder with **×** to use a fresh chat folder. On a shared host, choose **Only you** to select specific members or everyone with access. **Invite someone** opens a review of the destination before you create a link. Choose the chat audience separately.

Choose the model and reasoning level beside Send. Type **/** to search actions, use the arrow keys to choose one, and press Enter or Tab. Escape dismisses the list. **+** opens attachments and other available actions.

Choose **Limits** before sending or click the token count during a chat. The amount in parentheses is the model cost. Estimates and pending charges are labeled. The popover shows calls, time, subagent usage and links to limits and the agent graph. Click outside or press Escape to close it.

The Mac app keeps the private chat view and up to two recently visited hosted pages in memory alongside the current page. Switching back restores the open chat and its unsent draft after the host confirms access. On a first visit, the current screen stays visible while the host connects.

1. Open **Settings → API keys** on the selected host. Check the model and search connections. Add any missing keys.
2. Open the chat’s member list, choose **Invite to chat**, then **Continue to OpenSci**. For a new host, compare the code and approve your Mac with ORCID. Sign in as the host owner and choose **Create invite link**. Send the link to your collaborator. Each person signs in with their own ORCID. Owners can rename the current folder, stop sharing or confirm deletion under **Settings → Hosts → Current folder**. Existing members can reconnect when you share the folder again.
3. Keep the Mac awake, Docker running, and the host online while collaborating. Closing the window leaves hosting active. Use **Belltower → Hosting…** to stop or reconnect the host.
4. Use **Download trace (.bttrace)** from a chat's menu to review the session offline.

For a [bug report](https://github.com/sbooeshaghi/belltower/issues/new), include whether you were hosting or joining, what you clicked, what happened, and the event ID if the chat showed one. A full trace can contain both participants' messages and files. Share that evidence privately when needed.

The Mac stores private journals under `~/Library/Application Support/OpenSci/Personal/<profile>/`. The account determines the profile. The hosting identity and workspace journals use `~/Library/Application Support/OpenSci/WorkspaceHost/`. Docker volumes hold worker files. A worker has no host home, engine socket or provider credentials. The controller handles model and web requests.

## How it fits together

For a private chat the app starts its bundled `bt-server` on an ephemeral loopback port and opens the shared chat client in a separate WebKit view. Closing the app ends the private server. For hosting, the desktop launcher starts the team gateway and opens its `bt-web` UI on loopback with a device credential and pinned certificate. The gateway serves a separate TLS listener for OpenSci collaboration. Its access store records which workspaces the owner has shared. Both listeners use one worker manager, one set of files and one journal per workspace. A guest machine can open an invitation without setting up a runtime.

The Mac shell uses the bundled `desktop-host` helper for gateway start, status, and stop. On Linux, the bundled user service supervises the private native server and its optional OpenSci connection. Linux calls the shared Rust helper when preparing Docker workspace images and recording the selected engine. Both platforms use the same workspace image and OpenSci registration protocol. [Host controller](../../crates/bt-hostctl/src/main.rs) · [Linux service](../routed-host/linux_service.py)

The application checks its OpenSci session before loading local history. Sign-out clears the embedded browser session and cached views and stops the private controller. The Mac hosting controller obtains a separate session with a one-use handoff ticket tied to the Mac session. It uses matching keys from the same account and loses access when you revoke the parent session.

While you work locally, the app can prepare up to two pages on online hosts you own after verifying your identity. It prioritizes the last folder you visited on each host. Opening a chat or direct message rechecks the account and permissions before showing the page. Each host supplies its own membership list. The app identifies a workspace by the host fingerprint and workspace ID and remembers its last chat locally. The routed page has an isolated navigation control. Only the bundled home can start or stop a host.

Choose **New chat → Message someone** to [chat through OpenSci](../../docs/collaboration.md#message-someone) without a running host. Account conversations appear in the same chat list as hosted work. **Add agent** connects a host you own. Use **@agent** to address it and return its answer to everyone in the chat. Existing host DMs keep their separate histories and membership rules.

The app verifies the OpenSci account before opening the conversation. A dedicated WebKit store keeps the messaging device and encrypted outbox across launches. A browser profile needs its own approval. Use **Account → Messaging devices → Transfer history** from an approved device to read earlier messages on another device.

Use Settings from any conversation. **API keys** opens on the current agent’s host when available. Choose **OpenSci account** to replace or remove a saved key without connecting to a host. **Hosts** shows the machines you can reach.

The right-hand browser is available in account chats, including conversations with no folder. Once you send an agent a request, the device that started the task can open its files, terminal and agent graph where supported. Click the token count for usage and limits. Other people in the conversation receive the answer. To share files with them, use a hosted chat with an isolated folder.

### Sather artwork

The [optical variants](../../crates/bt-web/src/workspace/sather) are the source for both web and native marks. On macOS with librsvg installed, run `python3 deploy/desktop/macos/make-icon.py` to regenerate the Finder icon. Choose artwork by display size before scaling for Retina. Finder uses 10:10, and the smallest favicon stays static. The app loads the SVGs directly, redraws once a minute or after a clock change or wake, and animates only during a completion. Notification Center plays the bundled recording at the first peak, subject to system delivery and sound settings.

## Preview edits to the shared chat client

Run `make ui-preview` from the checkout to open a fresh private chat in Chrome. It uses an installed `bt-server`, the existing disposable OpenSci account fixture, a local model stub, and a temporary journal and sample project. Docker, production login, and provider keys are unnecessary. On a Mac it looks in `~/Applications` and `/Applications` for the Belltower app, then checks `PATH` for `bt-server`. Set `BT_SERVER_BIN` to choose a specific compatible helper.

The preview uses Google Chrome, Node.js 22+, and the router's Python test dependencies. If you already have the dependencies, pass `PYTHON` and `PLAYWRIGHT_MODULE` to reuse them. To install them once, run:

```sh
python3 -m venv target/ui-preview
target/ui-preview/bin/python -m pip install -r deploy/routed-host/requirements.txt
npm install --prefix target/ui-preview --no-audit --no-fund --ignore-scripts playwright-core@1.56.1
make ui-preview
```

The preview tab loads the checkout’s HTML, CSS, and JavaScript from `crates/bt-web/src/workspace/`. Save a change and reload with **⌘R** or **Ctrl+R**. Chats and files persist across reloads until you close the preview tab. Add `PREVIEW_ARGS=--check` to run a headless chat and verify that its reply survives a reload. Set `CHROME_EXECUTABLE` if Chrome is installed in a custom location.

Run `make ui-check-mac` for the native sign-in gate, host switching, drafts, invitations and navigation in WebKit. It builds the debug helper once if missing, compiles the test shell in a temporary folder and loads the checkout’s shared UI. It leaves your installed app and profile alone. This check requires Xcode command-line tools and Rust.

After Rust, API or static asset route changes, run `cargo build --locked -p bt-server` to refresh that helper. To use it in Chrome, run `BT_SERVER_BIN="$PWD/target/debug/bt-server" make ui-preview`. Use the packaged build for signing, Docker runtime and distribution checks.

See [the shared UI map](../../docs/development/ui-flows.md) for Mac and browser entry points, transitions and recovery paths.

## Command-line tools

**Settings → General → Command-line tools** offers to link `belltower` and `bt-record` in `~/.local/bin` for the current Mac user. The native confirmation applies even while viewing a remote chat. Opening Settings only checks availability. Installation preserves existing commands and shell files. See [Terminal setup and the independent Mac CLI](../../docs/install.md#install-the-mac-cli).

The launcher, terminal UI and recorder live in `Contents/Helpers` so the launcher and GUI have distinct paths on case-insensitive volumes. The launcher follows its installation link and finds the same signed server and workspace runtime as the app. Sign the nested binaries before signing the app. The standalone archive continues to carry its own helpers.

## Build from source

On a Mac with Xcode command-line tools, Rust via rustup, and Python 3.11+, run the following in the repository. The default universal build needs both Rust targets. Docker builds the images on the first **Start hosting**.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
python3 deploy/desktop/package.py mac --out target/desktop
```

With the router test dependencies installed, run `BT_SERVER_BIN=target/desktop/Belltower.app/Contents/MacOS/bt-server python3 deploy/routed-host/with_account.py sh deploy/desktop/test-navigation target/desktop/Belltower.app` on a Mac. This uses a disposable HTTPS identity and a private test profile.

Publishing a tag starts both Mac preview builds. Each build verifies the corresponding published Linux runtime, exercises navigation in WebKit, and checks the packaged app. Once both pass, GitHub attaches the two ZIPs and their checksums to the same release. OpenSci staging can fetch those assets directly. [Desktop workflow](../../.github/workflows/desktop.yml)

For an artifacts-only build, run `gh workflow run desktop.yml`. It builds and tests fresh runtimes. Supply `-f release_tag=TAG` to use the verified runtimes from a current release. To build locally with an existing runtime, give `package.py mac` the matching `--arch arm64|amd64` and `--runtime DIRECTORY`. The packager checks the source revision, architecture and runtime SHA-256. Release maintainers can pass `--sign` with a Developer ID Application identity before submitting the app for notarization.
