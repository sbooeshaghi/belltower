# Belltower for Mac

Belltower uses the same workspace UI in the desktop app and the browser. A Mac can host its own workspace and join workspaces on other computers.

## Open the app

Unzip the Mac ZIP and move **Belltower.app** to Applications. A universal ZIP works on both Apple silicon and Intel. The architecture-specific ZIPs from a successful [Belltower desktop build](https://github.com/sbooeshaghi/belltower/actions/workflows/desktop.yml) also include a prebuilt workspace runtime. The preview supports macOS 13 or later. These builds have an ad-hoc signature. Apple notarization is pending.

**To join**, follow an invitation and choose **Open in Belltower** or **Continue in browser**. Sign in with ORCID if prompted, then accept the invitation to open its workspace. The **Join** button on the home screen also accepts invitation and chat links. Guests can join without installing Docker or setting up provider keys.

**To work locally**, start Docker Desktop, choose **New workspace**, and enter a name. Belltower loads the bundled runtime on first use. The lightweight developer ZIP builds it locally. Home lists the workspace under **On this Mac** with **Sharing off**. You can create chats, open files and export traces without an OpenSci account. Cloud model and search calls need their own provider credentials and network connection.

**To return**, click a workspace on Home or its initials below **B**. Home shows the owner and sorts workspaces by when you opened them. The rail keeps its order and reopens the last chat you viewed in each workspace. **B** returns to Home. After an upgrade, **Open existing workspace** lets you sign in to your previous host if needed.

The Mac app keeps the two most recently visited workspace pages in memory alongside the current page. Switching back restores the open chat and its unsent draft after the host confirms access. On a first visit, the current screen stays visible while the workspace connects.

1. Open **Settings** inside your workspace to add model and search keys using the same credential store as the CLI.
2. Choose **Share via OpenSci** from the workspace menu. For a new host, compare the code and approve your Mac with ORCID. Sign in as the host owner and choose **Create invite link**. Send the link to your collaborator. Each person signs in with their own ORCID. **Stop sharing** closes remote access. Existing members can reconnect when you share that workspace again.
3. Keep the Mac awake, Docker running, and the host online while collaborating. Closing the window leaves hosting active. Use **Belltower → Hosting…** to stop or reconnect the host.
4. Use **Download trace (.bttrace)** from a chat's menu to review the session offline.

For a [bug report](https://github.com/sbooeshaghi/belltower/issues/new), include whether you were hosting or joining, what you clicked, what happened, and the event ID if the chat showed one. A full trace can contain both participants' messages and files. Share that evidence privately when needed.

The Mac stores its host identity, provider credentials, and workspace journals under `~/Library/Application Support/OpenSci/WorkspaceHost/`. Shared files live in the original Docker engine's per-workspace volumes. Each workspace worker is isolated from the host filesystem, credentials, Docker socket, and network. Model calls and web search/fetch use the gateway's connection. To bring a public file into a workspace, ask the agent to download it with `web_fetch`.

## How it fits together

The desktop launcher starts the team gateway and opens its `bt-web` UI on loopback with a device credential and pinned certificate. The gateway serves a separate TLS listener for OpenSci collaboration. Its access store records which workspaces the owner has shared. Both listeners use one worker manager, one set of files and one journal per workspace. A guest machine can open an invitation without setting up a runtime.

The home page and Go lifecycle helper are separate from the macOS window. A new platform shell can reuse the gateway, host-registration protocol, and workspace UI. The app build is separate from the Linux team-host installation.

The desktop directory keeps local workspaces under the OS user and joined workspaces under the signed-in OpenSci account. Each host supplies its own membership list. The app identifies a workspace by the host fingerprint and workspace ID and remembers its last chat locally. The routed page has an isolated navigation control. Only the bundled home can start or stop a host.

## Build from source

On a Mac with Xcode command-line tools, Go, and Python 3, run the following in the repository. This developer build includes the native Docker build context. Docker builds the images on the first **Start hosting**.

```sh
python3 deploy/desktop/package.py mac --out target/desktop
```

The [build workflow](../../.github/workflows/desktop.yml) builds and checks the actual workspace and gateway images on Linux for each CPU, then packages the matching Mac app. To package a prebuilt runtime, give `package.py mac` the matching `--arch arm64|amd64` and `--runtime DIRECTORY`. The source revision and archive SHA-256 are checked before inclusion. Release maintainers can pass `--sign` with an installed Developer ID Application identity before submitting the app for notarization.
