# OpenSci hosts and routing

A guest signs in at the router's HTTPS address. The workspace owner's computer connects out to that same address. Its gateway checks invitations and chat membership and runs Belltower and Docker locally. All hosts share the router's DNS record and ORCID callback.

## Connect a host

On Linux, run `belltower` to sign in with ORCID and start a private chat. Choose providers in `/setup`. Use `/host` to enable remote access and approve the matching host. Sign in on your Mac or browser with the same ORCID. Signing out of this installation also ends its active service session.

The host directory reports whether the enrolled machine is connected. For an offline host, restore its OpenSci connection. If the host is online but a workspace fails to start, check its Docker engine and workspace controller log, then reload the workspace. The model picker shows the readiness reported by the native server. Missing model credentials belong on the host.

If your browser sign-in expires, choose **Sign in with ORCID** in the same tab. Returning with the same account reopens the chat and restores unsent reply text. Belltower does not resend a message on reconnect. When another tab switches accounts, a failed connection or a return to the tab checks the router sign-in before reopening the workspace. A network outage alone leaves the draft in place.

A chat link allows the guest to open the right-hand browser and read or download files in that chat’s isolated folder, including in people-only chats. In an isolated AI chat the guest can also ask `@agent` to run tools. Host-native files, uploads and terminals remain private to authorized operators. The reader can follow the agent graph and usage, send messages and search chat history. The owner reviews tools and answers agent questions. To let other participants approve tools and work on shared files, invite them to a containerized workspace and include them in the chat audience.

On a Mac, open the desktop app to work locally. In **New chat**, choose the host, open the folder picker and select **New isolated folder**. **Share via OpenSci** registers the computer through ORCID and connects it outbound. [Desktop app](../desktop/README.md)

### Manual operator enrollment

Installations with a statically configured router can still use the following commands.

Install the [team host prerequisites](../reference-host/README.md), build the Belltower binaries and workspace image, and choose a private state directory. Run from the repository root with Python 3.11 or later and the reference host's Python dependencies.

```sh
python3 deploy/routed-host/host.py enroll --state "$HOME/.belltower-host"
```

Give the resulting pair of hashes to the router operator for enrollment. Keep the state directory on the host. Its identity directory contains the private key and enrollment credential. With Docker running, start the connector and leave it running while collaborators use the workspace.

```sh
export BELLTOWER_ACCOUNT_ORIGIN=https://opensci.chat
export BELLTOWER_ACCOUNT_DIR="$HOME/.belltower-host/opensci"
target/debug/belltower login --device-auth
python3 deploy/routed-host/host.py serve --state "$HOME/.belltower-host" \
  --origin "$BELLTOWER_ACCOUNT_ORIGIN" --owner YOUR-ORCID-ID \
  --server target/debug/bt-server --image belltower-workspace --connection openrouter
```

Open the printed link and sign in as the owner. If the signed-in account changes before approval, review the new identity and confirm again. For a chat invitation, open the people menu in that chat and choose **Invite to chat**. Give the link to one collaborator privately. They choose **Continue in browser** or **Open in Belltower**, sign in with their own ORCID if prompted, and review the scope before joining. A host invitation grants broader access. If the confirmation reply is lost, they can reopen the same link under the account that accepted it until the link expires or sharing stops. After joining, they can bookmark their chat and reconnect with the same account. Model and search keys are managed on the host in Settings.

Use the Mac app to initialize a desktop host. Direct desktop access requires an existing owner binding or a fresh state directory. Adding a device port to an unbound host with existing access data cannot establish ownership. The app checks the signed-in owner and verifies the loopback endpoint against the private host certificate.

## Run a router

Router maintainers build the browser transport with Rust, a WebAssembly-capable Clang and the matching wasm-bindgen CLI. The build command prints the required CLI version if it is missing. On macOS, point `CC_wasm32_unknown_unknown` at a WebAssembly-capable LLVM clang. The Linux installer and the Mac app use the published router assets.

```sh
rustup target add wasm32-unknown-unknown
deploy/routed-host/build-browser "$PWD/deploy/routed-host/build"
deploy/routed-host/build-inbox "$PWD/deploy/routed-host/build"
```

Build the account chat extension **on the router platform** with CPython 3.10 or later. Set `PYTHON` to the service interpreter if needed. The script checks the import before replacing `bt_inbox.so`. The native library and `host_registry` enable Messages together. A missing library leaves the existing authenticated host routes usable with Messages disabled. Deploy `inbox.py`, `inbox.html`, `inbox.css` and the `inbox*.mjs` modules with the matching shared workspace assets. The router builds the account chat page from the shared chat shell at startup, even when messaging is disabled.

Account chats work without a connected host. An addressed agent request uses the existing pinned connection to the sender's host. The requesting device returns the committed answer to the chat. See [how to add an agent](../../docs/collaboration.md#add-an-agent-to-the-conversation).

For installations that offer Messages, check `GET /health?require=messages` after restart. It returns 503 when the journal is unavailable. The ordinary health endpoint remains usable on host-only installations. Verify that an authenticated `GET /connect/desktop/account` reports `messaging: true`, then use a disposable account to send and reopen a saved message. Test this before inviting real contacts. The local equivalents are `test_inbox.py`, `test_inbox_browser.py`, `test_inbox_chat.py` and the Mac WebKit relaunch fixture.

Use a private directory with protected backups for `<host_registry>.inbox`. Keep all database sidecars together when stopped or use a live SQLite backup. Test restoration with the same configured origin and issuer before rollout. [Storage, device trust and verification](../../docs/architecture/account-messages.md)

Deploy the generated JavaScript and Wasm together with `transport.mjs`, `bootstrap.mjs` and the workspace UI from the same release. Restart the router after changing these files. It takes a snapshot at startup and gives the shipped client a content-based URL so browsers can reuse it between hosts. Reload open chat tabs to use the new build. Account, grant and host responses remain uncached.

Set `BT_ROUTE_CONFIG` to the path of a private JSON file with `origin`, `environment` (`production` or `sandbox`), the ORCID application's `client_id` and `client_secret`, and a `hosts` object containing the enrolled hash pairs. Register `<origin>/auth/callback` with ORCID. Start `python3 deploy/routed-host/router.py` behind HTTPS. The default listener is `127.0.0.1:7426`. The router needs its own code, the built browser client, and the workspace UI assets.

Set `host_registry` to a persistent, private SQLite file writable by the router for native sign-in and account keys, including deployments with static host enrollment. Install OpenSSL for self-service desktop hosting. `hosts` can be empty. To let an existing manually enrolled host move into the app, map its fingerprint to its verified owner ORCID in an optional `host_owners` object. Keep the same router origin and registry volume across upgrades.

Deploy the entire `deploy/routed-host` directory with its Python requirements, including `native_account.py` and the device approval page. Preserve the relative layout of `deploy/reference-host/identity.py` and `deploy/reference-host/site_config.py` alongside it. The first key save creates a private 32-byte encryption key at `<host_registry>.keys`. Set `account_key_file` for a different private path. Back it up separately from the registry. Both are required to recover keys. The vault checks the signed-in installation and the exact endpoint at each lookup. All signed-in installations of the owner can use matching keys unless explicitly disconnected. The router and signed-in controller can read the current key. Set `BELLTOWER_ACCOUNT_ORIGIN` for a private HTTPS deployment and `BELLTOWER_ACCOUNT_CA_FILE` for a private CA.

The account integration tests use a temporary HTTPS router and fixture identities. With `BT_SERVER_BIN` pointing to a built `bt-server` beside `belltower`, run `python -m unittest discover -s deploy/routed-host`. To exercise the actual approval screen as well, build the browser transport and set `PLAYWRIGHT_MODULE` to the Playwright module path and `CHROME_EXECUTABLE` to Chromium.

For a dedicated router such as opensci.chat, proxy the entire HTTPS origin to the router. With Apache 2.4.47 or later, set the following directives in its TLS virtual host.

```apache
ProxyRequests Off
ProxyPass / http://127.0.0.1:7426/ upgrade=websocket connectiontimeout=5 timeout=600
ProxyPassReverse / http://127.0.0.1:7426/
CustomLog ${APACHE_LOG_DIR}/opensci-router-access.log "%t %m %>s"
```

The root page offers installation, joining via link and ORCID sign-in. Signed-in owners see their hosts first. A direct invitation skips this page. `GET /health` identifies the service as `belltower-router`. ORCID callbacks, host connections and browser connections use that same origin. The host runs the workspace gateway and worker and keeps workspace files, installed credentials and traces locally. Owners manage providers in **Settings → API keys** in the chat window. On the Hosts page, **API keys and devices** also lets a signed-in person rotate saved account keys or revoke installations. `/connect/keys` opens that section directly. When you return to a Hosts tab after switching accounts, it clears the previous account’s host list, devices and any API key you were editing before loading the current account.

### OpenSci downloads

OpenSci serves [its public download page](https://opensci.chat/download/) and versioned Mac ZIPs as static files. Include [download-apache.conf](download-apache.conf) in the OpenSci TLS virtual host before the catch-all proxy. Put the contents of [download](download/) in `/srv/opensci-downloads/`. Keep this directory on a separate filesystem from router state so archived builds cannot exhaust the space needed for sign-in and host registration.

The [tagged Mac build](../desktop/README.md#build-from-source) attaches ad hoc previews to GitHub after both architectures pass. For public distribution, sign the helper and app with Developer ID, submit each build to Apple, and staple the accepted tickets. Verify the ticket, signature and Gatekeeper assessment on each app after extracting the final ZIP. Publish both `-notarized.zip` files and their matching `.sha256` files as separate assets on the same release.

Fetch the four notarized assets onto the staging host from GitHub. Check free space for both builds with `df -h /srv/opensci-downloads`. Verify both checksums, place the files under `/srv/opensci-downloads/<tag>-notarized/`, then update the links in `index.html`. Keep earlier ZIPs at their original URLs. Update the CLI archive and checksum links for the same release. Deploy the HTML, module and stylesheet together. The router serves the shared [Sather assets](../../crates/bt-web/src/workspace/sather/) at `/connect/sather/` for the download, welcome and sign-in pages. Verify that Apache forwards this path to the router and permits the same-origin clock and its generated image as configured in [download-apache.conf](download-apache.conf). The router stays online during download updates.

Installations that share a domain with a separate gateway can use the [path-specific Apache rules](apache.conf). In either configuration, keep OAuth query strings and invitation links out of access logs. The router keeps sign-in sessions in memory. Restarting it requires a fresh browser sign-in and hosts reconnect automatically.

The invite URL pins the host's certificate. Standard TLS 1.3 protects the workspace traffic between the guest's browser and the host, inside the relay connection. The router authenticates the ORCID identity and supplies the browser client. It sees connection metadata. Files, session journals and workspace credentials belong to the host. See the [trust boundaries and reconnect test](../../docs/architecture/routing.md).
