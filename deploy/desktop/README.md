# Belltower for Mac

Belltower on Mac and in the browser uses the same chat interface. Each chat has a host, a working folder and an audience.

## Open the app

Choose **Apple silicon** or **Intel** on the [OpenSci download page](https://opensci.chat/download/). Both ZIPs include the workspace runtime. Open the ZIP, move **Belltower.app** to **Applications**, and open it. The app requires macOS 13 or later. Both downloads are signed with Developer ID and notarized by Apple. [Mac CLI](https://opensci.chat/download/#cli) · [Agent installation prompts](https://opensci.chat/download/#agent)

On [GitHub Releases](https://github.com/sbooeshaghi/belltower/releases/latest), choose the ZIP ending in `-notarized.zip` for your chip. The ZIPs without that suffix are the original ad hoc previews. Verify your download against its matching `.zip.sha256` file.

**Start locally** with **Connect to LLM** and enter a provider key or select a running local model. Sending before setup keeps your draft for review. **Add web search** is optional. Each new chat gets its own folder under `~/Belltower` on first send unless you choose a folder under the composer. The CLI uses the directory where you run `belltower`. Tools run with your account’s filesystem permissions.

**Return to a chat** and send your message. If macOS asks to use a saved model key, grant access to continue. Declining keeps your draft. Choose **Enable** beside web search if it needs its own permission.

**Switch hosts** from the selector under the new chat composer. Choose **This Mac** for private work. To connect to another machine, sign in with ORCID from the profile menu or **Settings → Account**, then choose the host by name. You can sign out in either place. Each machine uses its saved providers. Approve an account key separately for each installation.

**To join**, follow an invitation and choose **Open in Belltower** or **Continue in browser**, or choose **Join via link** under the composer. Sign in if prompted and accept the invitation. Guests can join without installing Docker or supplying provider keys.

**For shared tools and files on this Mac**, choose **Hosts → New container**. The app loads its bundled Docker runtime the first time you host. Developer builds without that runtime build it locally. Sharing starts off.

**To return**, choose a chat or person in **Recent chats**. Conversations appear newest first across hosts. Choose **Group chats by host** to organize the same list. Press **⌘K** (**Ctrl+K** on Linux) to search by conversation, person or host. Duplicate names include their host. Profile, notifications and settings are below the chat list.

The file browser’s **New tab** opens files, the terminal or the agent graph where available. Choose **Expand file browser** for a full-window view and **Back to chat** to return.

Search settings by name, then use **Back to chat** to return to the same conversation.

**New chat** (⌘N) starts a private draft on the current host. Use **Folder** to choose where the agent works and **Members** to include specific people or everyone with access. **Invite to host** gives someone access to the selected host or container. Choose the chat audience separately. Choose the model and reasoning level, then send the first message. The usage bar above the composer opens limits and the subagent graph.

The Mac app keeps the private chat view and up to two recently visited hosted pages in memory alongside the current page. Switching back restores the open chat and its unsent draft after the host confirms access. On a first visit, the current screen stays visible while the host connects.

1. Open **Settings → API keys** on the selected host to manage model and search keys. OpenSci keys appear alongside matching providers. Copying one to a host requires your approval.
2. Choose **Share via OpenSci** from the container menu. For a new host, compare the code and approve your Mac with ORCID. Sign in as the host owner and choose **Create invite link**. Send the link to your collaborator. Each person signs in with their own ORCID. **Stop sharing** closes remote access. Existing members can reconnect when you share that container again.
3. Keep the Mac awake, Docker running, and the host online while collaborating. Closing the window leaves hosting active. Use **Belltower → Hosting…** to stop or reconnect the host.
4. Use **Download trace (.bttrace)** from a chat's menu to review the session offline.

For a [bug report](https://github.com/sbooeshaghi/belltower/issues/new), include whether you were hosting or joining, what you clicked, what happened, and the event ID if the chat showed one. A full trace can contain both participants' messages and files. Share that evidence privately when needed.

The private app journal lives in `~/Library/Application Support/OpenSci/Personal/`. Private chats use the local CLI’s provider settings and credential store. The Mac stores its separate hosting identity, provider credentials, and workspace journals under `~/Library/Application Support/OpenSci/WorkspaceHost/`. Shared files live in the original Docker engine's per-workspace volumes. Each workspace worker is isolated from the host filesystem, credentials, Docker socket, and network. Model calls and web search/fetch use the gateway's connection. To bring a public file into a workspace, ask the agent to download it with `web_fetch`.

## How it fits together

For a private chat the app starts its bundled `bt-server` on an ephemeral loopback port and opens the shared chat client in a separate WebKit view. Closing the app ends the private server. For hosting, the desktop launcher starts the team gateway and opens its `bt-web` UI on loopback with a device credential and pinned certificate. The gateway serves a separate TLS listener for OpenSci collaboration. Its access store records which workspaces the owner has shared. Both listeners use one worker manager, one set of files and one journal per workspace. A guest machine can open an invitation without setting up a runtime.

The Mac shell uses the bundled `desktop-host` helper for gateway start, status, and stop. On Linux, the bundled user service supervises the private native server and its optional OpenSci connection. Linux calls the shared Rust helper when preparing Docker workspace images and recording the selected engine. Both platforms use the same workspace image and OpenSci registration protocol. [Host controller](../../crates/bt-hostctl/src/main.rs) · [Linux service](../routed-host/linux_service.py)

Local workspaces stay available to the Mac user while OpenSci checks the account, when the network is unavailable and after sign-out. After OpenSci verifies the current account, Home and the sidebar show its joined workspaces, conversations and remote hosts. The app can then reopen a joined workspace automatically unless you’ve started typing on Home. Signing in from Home opens the verified account’s directory.

While you work locally, the app can prepare up to two previously visited online hosts you own after verifying your identity. Opening a chat checks the account and permissions again. Each host supplies its own membership list. The app identifies a workspace by the host fingerprint and workspace ID and remembers its last chat locally. The routed page has an isolated navigation control. Only the bundled home can start or stop a host.

## Build from source

On a Mac with Xcode command-line tools, Rust via rustup, and Python 3.11+, run the following in the repository. The default universal build needs both Rust targets. Docker builds the images on the first **Start hosting**.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
python3 deploy/desktop/package.py mac --out target/desktop
```

Run `deploy/desktop/test-navigation target/desktop/Belltower.app` on a Mac to exercise private launch, workspace switching, sign-in, and invitations in WebKit. With Playwright and Chromium installed, run `node deploy/desktop/test-personal-chat.mjs target/desktop/Belltower.app/Contents/MacOS/bt-server` to check first send and restart against a local fixture provider. Run `node deploy/desktop/test-chat-navigation.mjs` for the hosted flows. All three tests use isolated browser storage.

Publishing a tag starts both Mac preview builds. Each build verifies the corresponding published Linux runtime, exercises navigation in WebKit, and checks the packaged app. Once both pass, GitHub attaches the two ZIPs and their checksums to the same release. OpenSci staging can fetch those assets directly. [Desktop workflow](../../.github/workflows/desktop.yml)

For an artifacts-only build, run `gh workflow run desktop.yml`. It builds and tests fresh runtimes. Supply `-f release_tag=TAG` to use the verified runtimes from a current release. To build locally with an existing runtime, give `package.py mac` the matching `--arch arm64|amd64` and `--runtime DIRECTORY`. The packager checks the source revision, architecture and runtime SHA-256. Release maintainers can pass `--sign` with a Developer ID Application identity before submitting the app for notarization.
