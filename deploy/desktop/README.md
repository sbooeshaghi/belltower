# Belltower for Mac

Belltower uses the same workspace UI in the desktop app and the browser. A Mac can host its own workspace and join workspaces on other computers.

## Open the app

Unzip the Mac ZIP and move **Belltower.app** to Applications. A universal ZIP works on both Apple silicon and Intel. The architecture-specific ZIPs from a successful [Belltower desktop build](https://github.com/sbooeshaghi/belltower/actions/workflows/desktop.yml) also include a prebuilt workspace runtime. The preview supports macOS 13 or later. These builds have an ad-hoc signature. Apple notarization is pending.

**To join**, paste an invitation into **Join a workspace** and sign in with ORCID, or open the same link directly in a browser. Joining requires only the invitation and an internet connection.

**To host**, open Docker Desktop on your Mac and choose **Start hosting** in Belltower. On first use the app loads the bundled runtime, or builds it locally for the lightweight universal ZIP. Choose **Approve with ORCID**, compare the code, and approve this computer. Your workspace opens when OpenSci confirms the connection.

1. Open **Provider keys** on the app home or **Settings** inside your workspace. Add your model and search keys using the same credential store as the CLI.
2. Choose **Invite** from the workspace menu and send the single-use link to your collaborator. Each person signs in with their own ORCID.
3. Keep the Mac awake, Docker running, and the host online while collaborating. Closing the window leaves hosting active. **Stop hosting** disconnects guests and preserves the workspace. **Start hosting** reconnects it.
4. Use **Download trace (.bttrace)** from a chat's menu to review the session offline.

For a [bug report](https://github.com/sbooeshaghi/belltower/issues/new), include whether you were hosting or joining, what you clicked, what happened, and the event ID if the chat showed one. A full trace can contain both participants' messages and files. Share that evidence privately when needed.

The Mac stores its host identity, provider credentials, and workspace journals under `~/Library/Application Support/OpenSci/WorkspaceHost/`. Shared files live in the original Docker engine's per-workspace volumes. Each workspace worker is isolated from the host filesystem, credentials, Docker socket, and network. Model calls and web search/fetch use the gateway's connection. To bring a public file into a workspace, ask the agent to download it with `web_fetch`.

## How it fits together

The desktop launcher starts the existing team gateway and opens the routed `bt-web` UI. OpenSci authenticates participants, remembers the host fingerprint and owner, and relays the encrypted connection. The gateway on the host checks workspace membership and stores the trace. A guest machine can open a workspace without setting up a runtime. An already-connected host using the same Mac identity opens directly.

The home page and Go lifecycle helper are separate from the macOS window. A new platform shell can reuse the gateway, host-registration protocol, and workspace UI. The app build is separate from the Linux team-host installation.

## Build from source

On a Mac with Xcode command-line tools, Go, and Python 3, run the following in the repository. This developer build includes the native Docker build context. Docker builds the images on the first **Start hosting**.

```sh
python3 deploy/desktop/package.py mac --out target/desktop
```

The [build workflow](../../.github/workflows/desktop.yml) builds and checks the actual workspace and gateway images on Linux for each CPU, then packages the matching Mac app. To package a prebuilt runtime, give `package.py mac` the matching `--arch arm64|amd64` and `--runtime DIRECTORY`. The source revision and archive SHA-256 are checked before inclusion. Release maintainers can pass `--sign` with an installed Developer ID Application identity before submitting the app for notarization.
