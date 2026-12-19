# OpenSci routing

A host owner connects a machine to an OpenSci router. Guests open an invitation on the router's existing HTTPS origin and sign in using ORCID. Every host uses the same public endpoint. The host opens outbound connections and can run behind NAT.

| Owner | Responsibility |
| --- | --- |
| [OpenSci account chats](account-messages.md) | Serve the shared chat shell at `/connect/messages`. At `/connect/inbox`, verify the account, device and room permissions, order encrypted text and replay by cursor without a host. |
| Router | Serve the browser client, authenticate people with ORCID, pair browser and host WebSockets, and store encrypted personal keys when the account owner chooses to save them. Keep expiring grants and online connections in memory. |
| Host | Hold its private TLS key, verify the router's identity handoff, redeem invitations, enforce chat access, and run the existing team gateway and isolated workers. The task journal and files stay here. |
| Browser | Pin the host certificate from the invitation, run standard TLS over the paired connection, and speak the existing HTTP and streaming API to the host. |

For an account chat, the requesting device connects to an owned host only for agent features. It sends the addressed prompt and selected quotes over pinned TLS, then encrypts the committed answer for the chat. The host gateway rechecks the private task audience on message, approval and clarification writes. Account membership grants no workspace access.

The invitation URL identifies the host by its certificate fingerprint. Its fragment carries the one-time invite token. The client removes the token before sign-in redirects. A fresh host session is established inside TLS by redeeming a one-time code bound to the verified ORCID identity, intended host and a browser-generated S256 verifier. Signing out, changing accounts or letting the sign-in expire cancels outstanding codes from that sign-in. The relay authenticates each `GET /connect/hosts/{pin}` before reporting host availability. It returns a public connection ID for that sign-in with the host certificate (200), an offline host (503) or an unenrolled host (404). This lets a returning tab check for an account change even when the host or account directory is unavailable. A missing or expired login returns 401. The relay matches the ID against the current sign-in on every new WebSocket. A tab from a previous sign-in must reopen the workspace before continuing. The browser keeps the resulting host cookie inside the encrypted transport's HTTP client. Workspace credentials and commands have no route on the public relay.

The router can see who connected to which host, connection timing, and traffic volume. Its relay handles ciphertext. The browser and the current Mac app both load the workspace client from the OpenSci origin and trust that program to verify the host certificate. Losing a connection ends that client's streams. Reopening a chat reads the host's journal and does not submit an earlier command again.

The routed browser transport is a Rust WebAssembly client. It pins the invited certificate, uses TLS 1.3, and carries the existing workspace HTTP requests and event streams over the router's binary WebSocket. Each workspace client has a private in-memory HTTP cookie jar that it reuses when reconnecting to that host. Cancellation closes the affected request. Test the compiled client against a real TLS gateway, including streaming, a different certificate, and the privacy of the bytes the relay handles.

If a pooled connection drops before returning headers, the client may retry a
GET once on a fresh connection. It sends each POST only once. Uploads can
continue while bytes make progress. An idle connection or request awaiting
headers times out. The receive buffer holds up to 32 MiB of unread ciphertext
per connection. Larger files stream as the reader consumes them.

## Account and host identity

The controller verifies a native installation before live work. The OpenSci browser session authenticates a person to the router. A separate pairing step enrolls a host. The owner approves a short-lived challenge. The host proves possession of its pairing verifier and certificate key. The router records the certificate fingerprint, enrollment-secret hash and verified owner. The host checks membership and the chat audience on every open.

The Mac keeps local host shortcuts in the verified native profile. Remote shortcuts come from the matching OpenSci account. Rechecking or disconnecting a router session cannot assign a running local host to a different owner. On sign-out, discard active local device access and suspend the previous account's views. [Credential storage](../development/auth-storage.md) describes matching and disconnecting saved keys.

## Reconnect test

Use two accounts, a host and a tool with an observable result in an isolated folder. Disconnect the guest during execution, reopen the same chat and export it. Check for one invocation, its terminal event and the expected output. Repeat with an interrupted message acknowledgement. Reconnecting must never submit a mutation. Retry an uncertain send explicitly with its original identity.

[Host and router deployment](../../deploy/routed-host/README.md) · [Collaboration](../collaboration.md) · [Browser and Mac scenarios](../development/ui-flows.md)
