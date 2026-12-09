# Routed workspaces

A workspace owner connects a machine to an OpenSci router. Guests open an invitation on the router's existing HTTPS origin and sign in using ORCID. Every host uses the same public endpoint. The host opens outbound connections and can run behind NAT.

| Owner | Responsibility |
| --- | --- |
| Router | Serve the trusted browser client, authenticate people with ORCID, and pair authenticated browser and host WebSockets. Keep expiring sign-in codes and online connections in memory. |
| Host | Hold its private TLS key, verify the router's identity handoff, redeem invitations, enforce chat access, and run the existing team gateway and isolated workers. The journal and files stay here. |
| Browser | Pin the host certificate from the invitation, run standard TLS over the paired connection, and speak the existing HTTP and streaming API to the host. |

The invitation URL identifies the host by its certificate fingerprint. Its fragment carries the one-time invite token. The client removes the token before sign-in redirects. A fresh host session is established inside TLS by redeeming a one-time code bound to the verified ORCID identity, intended host and a browser-generated S256 verifier. The browser keeps the resulting host cookie inside the encrypted transport's HTTP client. Workspace credentials and commands have no route on the public relay.

The router can see who connected to which host, connection timing, and traffic volume. Its relay handles ciphertext. The browser and the current Mac app both load the workspace client from the OpenSci origin and trust that program to verify the host certificate. Losing a connection ends that client's streams. Reopening a chat reads the host's journal and does not submit an earlier command again.

The first acceptance test uses two ORCID accounts, a Mac host, and Lean in an isolated workspace. Disconnect the guest after the proof has entered the compiler. Reopen the same chat, export it, and check the journal for one invocation, one successful finish and the expected proof output. The router must work without a per-host DNS or certificate-authority registration.

## Desktop hosting and joining

New desktop workspaces open directly on the host computer. The local window authenticates with a device credential held by the operating-system user and pins the gateway certificate. Its assets, membership checks, worker, journal and files all come from that gateway. Creating, reopening and editing a local workspace must work with the router unreachable.

Sharing is a property of an individual workspace. The device owner requests sharing, approves enrollment if needed, signs in with OpenSci and explicitly creates an invitation. The gateway grants remote access only to shared workspaces and their members. Stopping sharing closes their remote streams and invalidates outstanding invitations. Existing members can reconnect if the owner shares again. Signing out of OpenSci leaves device access available. Workspaces shared before this feature retain their membership and reachability.

The host retains a stable participant identity for local work. Verified ORCID enrollment binds the device owner to that participant for remote work. Opening either way uses the same chat audience, event IDs and files. The desktop directory keeps device-owned entries available across sign-out and scopes joined entries to the verified OpenSci account.

The desktop app owns machine setup and the window that displays the routed workspace. Joining an invitation needs only the window. Hosting starts the existing gateway and workspace image in a local container engine. Browser and desktop participants use the same ORCID identity, invitations, Settings, permissions, journal and export. The app can open an already running host without taking ownership of its process.

A new host generates its certificate and enrollment secret locally. The owner approves a short-lived pairing in an ORCID-authenticated browser. The host completes it over HTTPS with the private pairing verifier and a signature made with its certificate key. The router persists only the certificate fingerprint, enrollment-secret hash and verified owner. Approval expires, registration is retryable, and a registered fingerprint cannot be reassigned. Existing operator-enrolled hosts continue to connect.

The desktop package contains the host setup and an isolated workspace runtime or its build inputs. Only the gateway can manage the local engine. Worker containers receive their workspace volume. Closing a workspace window disconnects its client; stopping the host is a separate action. A second computer must be able to host with its own keys and join the first computer from the same app.

## Headless hosting

On a Linux server, `belltower host` starts a persistent gateway on the owner's local Docker engine. The first start checks that the gateway can run the workspace image, then pairs the server using the same ORCID approval as desktop sharing. An existing registration reuses its verified owner. The command presents the owner’s workspace link after the router acknowledges the gateway. The browser and Mac app use the existing workspace route and invitation flow.

Repeated starts use the same identity, access database, journals and Docker volumes. Closing SSH only disconnects the operator. Stopping the host is explicit. A Docker permission error must be visible before enrollment or a ready message. Test fresh approval, an already enrolled server, restart, and owner and guest access through the routed gateway.

## Checks for the desktop and shared gateway

- Scope drafts, unread markers and closed subagent tabs to the host, workspace and participant. Two Macs can hold copies of the same workspace and serve them through the same OpenSci origin.
- Confirm that an invitation survives a temporary host failure and that a returning member can reopen their workspace. Keep invitation redemption and workspace access decisions on the host.
- Exercise owner-managed provider keys, guest membership and host restart through the routed gateway. Run these checks alongside the standalone installation and offline trace tests.
- Keep the original author.link handoff available to installations that selected it. Direct ORCID and routed hosts take member names from their own verified sign-in.
