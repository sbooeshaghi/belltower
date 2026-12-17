# Routed workspaces

## Linux installation and first chat

Installation starts an authenticated loopback server under the installing account. Docker is an optional installation choice. An explicit OpenSci approval connects the host to the owner's account. The router lists only that account's enrolled machines and their connection status. The host authorizes every workspace request and keeps workspace names, membership, journals and installation credentials.

### Personal provider keys

A signed-in person can explicitly save a model or search API key to their ORCID account. OpenSci encrypts these records at rest and scopes each one to its issuer, person, provider and endpoint. Listing or editing an account returns metadata. Existing installation keys, environment variables and subscription tokens are outside the account store.

The owner can authorize a copy of one saved key on an enrolled host. The router verifies both the person's session and the receiving host's registered identity. A standalone CLI uses a short-lived approval with a matching code and a verifier held by the CLI. The receiving installation checks its configured endpoint, records the account on the imported key, and can use it offline. Personal key management is available to workspace guests. Joining a workspace grants no access to a guest's saved keys. Group chats continue to use the workspace provider.

Acceptance includes two accounts with the same provider, two independently approved installations, reconnecting without re-entry, rotating and removing a key, expired grants, and a guest attempting to provision someone else's host. Installation copies can be replaced or removed in the existing credential settings.

The CLI opens a chat after a skippable setup for OpenSci, model access and web search. The terminal and desktop use the selected host's provider settings. In a native workspace, the owner can run tools. Collaborators can send human messages. Collaborator tool use requires a container workspace. A failed container stays assigned to its original execution environment.

Acceptance covers an unattended install, a declined Docker install, skipping all setup, recovering an unsent first message, owner discovery on a second device, an offline host and a guest sending a human message without access to the native shell.

A workspace owner connects a machine to an OpenSci router. Guests open an invitation on the router's existing HTTPS origin and sign in using ORCID. Every host uses the same public endpoint. The host opens outbound connections and can run behind NAT.

| Owner | Responsibility |
| --- | --- |
| Router | Serve the browser client, authenticate people with ORCID, pair browser and host WebSockets, and store encrypted personal keys when the account owner chooses to save them. Keep expiring grants and online connections in memory. |
| Host | Hold its private TLS key, verify the router's identity handoff, redeem invitations, enforce chat access, and run the existing team gateway and isolated workers. The journal and files stay here. |
| Browser | Pin the host certificate from the invitation, run standard TLS over the paired connection, and speak the existing HTTP and streaming API to the host. |

The invitation URL identifies the host by its certificate fingerprint. Its fragment carries the one-time invite token. The client removes the token before sign-in redirects. A fresh host session is established inside TLS by redeeming a one-time code bound to the verified ORCID identity, intended host and a browser-generated S256 verifier. Signing out, changing accounts or letting the sign-in expire cancels outstanding codes from that sign-in. The relay authenticates each `GET /connect/hosts/{pin}` before reporting host availability. It returns a public connection ID for that sign-in with the host certificate (200), an offline host (503) or an unenrolled host (404). This lets a returning tab check for an account change even when the host or account directory is unavailable. A missing or expired login returns 401. The relay matches the ID against the current sign-in on every new WebSocket. A tab from a previous sign-in must reopen the workspace before continuing. The browser keeps the resulting host cookie inside the encrypted transport's HTTP client. Workspace credentials and commands have no route on the public relay.

The router can see who connected to which host, connection timing, and traffic volume. Its relay handles ciphertext. The browser and the current Mac app both load the workspace client from the OpenSci origin and trust that program to verify the host certificate. Losing a connection ends that client's streams. Reopening a chat reads the host's journal and does not submit an earlier command again.

The routed browser transport is a Rust WebAssembly client. It pins the invited certificate, uses TLS 1.3, and carries the existing workspace HTTP requests and event streams over the router's binary WebSocket. Each workspace client has a private in-memory HTTP cookie jar that it reuses when reconnecting to that host. Cancellation closes the affected request. Test the compiled client against a real TLS gateway, including streaming, a different certificate, and the privacy of the bytes the relay handles.

If a pooled connection drops before returning headers, the client may retry a
GET once on a fresh connection. It sends each POST only once. Uploads can
continue while bytes make progress. An idle connection or request awaiting
headers times out. The receive buffer holds up to 32 MiB of unread ciphertext
per connection. Larger files stream as the reader consumes them.

The first acceptance test uses two ORCID accounts, a Mac host, and Lean in an isolated workspace. Disconnect the guest after the proof has entered the compiler. Reopen the same chat, export it, and check the journal for one invocation, one successful finish and the expected proof output. The router must work without a per-host DNS or certificate-authority registration.

## Desktop hosting and joining

New desktop workspaces open directly on the host computer. The local window authenticates with a device credential held by the operating-system user and pins the gateway certificate. Its assets, membership checks, worker, journal and files all come from that gateway. Creating, reopening and editing a local workspace must work with the router unreachable.

Sharing is a property of an individual workspace. The device owner requests sharing, approves enrollment if needed, signs in with OpenSci and explicitly creates an invitation. The gateway grants remote access only to shared workspaces and their members. Stopping sharing closes their remote streams and invalidates outstanding invitations. Existing members can reconnect if the owner shares again. Signing out of OpenSci leaves device access available. Workspaces shared before this feature retain their membership and reachability.

The host retains a stable participant identity for local work. Verified ORCID enrollment binds the device owner to that participant for remote work. Opening either way uses the same chat audience, event IDs and files. The desktop directory keeps device-owned entries available across sign-out and scopes joined entries to the verified OpenSci account.

The desktop app owns machine setup and the window that displays the routed workspace. Joining an invitation needs only the window. Hosting starts the existing gateway and workspace image in a local container engine. Browser and desktop participants use the same ORCID identity, invitations, Settings, permissions, journal and export. The app can open an already running host without taking ownership of its process.

A new host generates its certificate and enrollment secret locally. The owner approves a short-lived pairing in an ORCID-authenticated browser. The host completes it over HTTPS with the private pairing verifier and a signature made with its certificate key. The host registration stores the certificate fingerprint, enrollment-secret hash and verified owner. Approval expires, registration is retryable, and a registered fingerprint cannot be reassigned. Existing operator-enrolled hosts continue to connect.

The desktop package contains the host setup and an isolated workspace runtime or its build inputs. Only the gateway can manage the local engine. Worker containers receive their workspace volume. Closing a workspace window disconnects its client; stopping the host is a separate action. A second computer must be able to host with its own keys and join the first computer from the same app.

## Headless hosting

The Linux installer downloads a checksum-verified release for the machine's architecture into the user's account. The CLI, its helpers and the host controller are statically linked so a release can run on servers with older glibc. Release checks run the packaged programs on Oracle Linux 9 as well as Ubuntu. Installation and upgrades preserve host identity and Docker volumes.

Linux installation and unattended updates start a private loopback server. The interactive installer offers Docker for isolated workspaces and asks separately before granting access to the system Docker socket. The CLI’s first run offers OpenSci enrollment and provider setup. After owner approval the installed service connects outbound independently of Docker. The owner can find the host from another signed-in device. A workspace invitation grants the recipient only the access authorized on that host. Repeated starts use the same identity and journal. Service status distinguishes the local server, remote connection and configured container support. A Docker access error must be visible before reporting container readiness. Test fresh approval, an already enrolled server, restart, and owner and guest access through the routed gateway.

## Checks for the desktop and shared gateway

Home opens a new chat in the current or most recently used available workspace. Keep the composer at the bottom, with its workspace, folder, members and model visible before sending. A new draft starts with the author as its only member. The workspace picker offers joining by link and opening the directory. Workspace owners can create an invitation from Members after reviewing its destination.

On a fresh Mac, allow typing before setup. Carry that first draft only into the new local workspace the user creates, then let them review its settings and send. An incoming invitation takes precedence over Home. Opening Home alone must never start Docker, share a workspace or create a chat.

Start a chat by choosing its workspace, project folder and members beside the first message. Show the selected model on the composer and apply it before the first turn. The workspace identifies the host, filesystem and execution environment for the lifetime of that chat. A project is an existing directory in that filesystem, initially the workspace root. Record the directory on the session and use it for tools, files and terminals. Selecting a folder leaves workspace permissions intact. Keep unsent drafts on the client, scoped to their participant and destination. Sending creates the root session on the selected host.

The chat sidebar shows recent conversations and can group them by workspace. Selecting one resolves its host, workspace and chat or DM peer together. A DM belongs to two people in one workspace. The file pane starts closed in a DM and opens onto that workspace’s shared files. The host checks membership and chat access on every open. A client may remember names and destinations for navigation. Keep other hosts’ shortcuts in the desktop’s isolated navigation view. The router serves the shared browser UI.

Exercise a blank workspace, a first message to selected readers, a failed first send and retry, and switching between two workspaces that have identically named chats. Verify which people, files and chat appear after each switch, including entry via a direct link.

- Scope drafts, unread markers and closed subagent tabs to the host, workspace and participant. Two Macs can hold copies of the same workspace and serve them through the same OpenSci origin.
- Confirm that an invitation survives a temporary host failure and that a returning member can reopen their workspace. Keep invitation redemption and workspace access decisions on the host.
- Exercise owner-managed provider keys, guest membership and host restart through the routed gateway. Run these checks alongside the standalone installation and offline trace tests.
- Keep the original author.link handoff available to installations that selected it. Direct ORCID and routed hosts take member names from their own verified sign-in.


### Chat navigation and reasoning

The chat list can span workspaces. Filtering the list preserves the open conversation, its draft, and its file browser. Creating a chat from a filtered list targets that workspace. Each chat resolves its folder, human membership and provider settings on the host that owns it. The desktop directory remains in WebKit’s isolated content world. A deferred invitation belongs to the verified account and host in the tab where it was opened.

A host can advertise interactive reasoning with `reasoning_levels`. Changing the level records an attribute on a settings revision. Queued turns use their admitted revision, and changing model routes restores the provider default. An immutable launch pin takes precedence. Legacy hosts continue using the existing provider default. The cost and time limits in a draft apply at session creation.
