# OpenSci account chats

[Message someone](../collaboration.md#message-someone) · [Router build](../../deploy/routed-host/README.md#run-a-router) · [Implementation plan](../planning/account-messages.md)

An account chat and a hosted task can appear in one conversation. OpenSci stores the encrypted conversation. The execution host keeps the task trace. People can exchange text while every host is offline. Existing host DMs retain their original journals and gateway permissions.

```mermaid
flowchart LR
    A[Approved Mac app or browser] <-->|Encrypted messages| R[OpenSci HTTPS router]
    B[Other approved devices] <-->|Encrypted messages| R
    R <-->|Verified account and device proof| J[bt-inbox · SQLite]
    A -->|Address agent with prompt and quotes| H[Authorized Belltower host]
    H -->|Commit| T[Task trace]
    T -->|Committed answer for this request| A
```

## Ownership

The [router](../../deploy/routed-host/router.py) serves the shared Belltower chat shell at `/connect/messages`. The [account client](../../deploy/routed-host/inbox.mjs) supplies the conversation and composer state. The directory combines account rows and host shortcuts using IDs, titles, activity, counts and unread state. Each destination checks access when opened.

The Mac verifies the current OpenSci session and uses a persistent WebKit store separate from hosted pages. Only the bundled directory in an isolated content world can invoke native navigation. Each browser profile has its own messaging device per account. The CLI prints the browser link and can open it interactively. Opening a chat requires a connection to OpenSci. An open conversation can queue text offline.

The router retains ORCID, origin validation, the installation directory, provider vault and relay. The in-process Rust extension in [bt-inbox](../../crates/bt-inbox/src/lib.rs) owns the separate account journal. Human delivery requires no task server, worker, provider key or new listener. The Python adapter serializes calls off the event loop and wakes only accounts whose cursors advanced in the committed transaction. The changed account IDs stay inside the router. A dropped wakeup only delays delivery until the next cursor check.

The journal binds its database to the configured origin and ORCID issuer. Account identity is the verified ORCID iD. The Saved messages chat has one member. A sorted pair of IDs identifies one direct conversation. A request can target an exact iD before the recipient signs up. Acceptance is required before messaging. Groups start separate histories with 3–16 mutual contacts. Each account has separate limits for incoming and outgoing requests (64 each), active conversations (511) and Saved messages (one). A sender can withdraw a request and a member can leave a group. Blocking closes the direct thread and removes the blocker from groups shared with that person.

## Delivery and storage

- An explicit conversation ID survives ORCID sign-in and device approval. An unavailable target disables composition. Draft text is encrypted in tab storage for the originating device and audience. A pending group creation retains its operation across reload until reconciliation. An intentional second group gets a new operation.
- The client seals text to its own device before enqueueing it in browser storage. A short Web Lock orders admissions across tabs. Human sends share a delivery lock. Private answers have independent operation locks so an unavailable execution host cannot block human delivery.
- Before transmission the sender fetches the approved device directory, checks the intended audience and seals the message for those devices. The server checks the device proof, membership and exact recipient set in the same transaction as the append. The author and operation ID identify a retry. Changed destination or bytes conflict.
- Each commit assigns a per-room sequence and advances the participants' cursors. A receipt confirms storage. It makes no claim that someone has read the text. For an uncertain response, the browser checks the receipt before offering to retry the original encrypted request. A normal reconnect cannot submit agent work.
- The browser loads recent history in pages of at most 50 messages and 1 MiB of envelopes. It uses a single account long poll per open page. Reopening fetches an authorized snapshot. Read positions are local. No server read receipts or push previews are sent. The client retains scrollback for up to eight visited conversations. For each active device, the journal references its latest encrypted presence record by sequence. The marker is visible to the router. The host name and whether the agent joined or left stay encrypted. A roster change invalidates previous presence. Unmarked historical ciphertext cannot supply a presence index.
- Protect the registry directory and back up the inbox as a separate SQLite database. Validate restored databases offline against the original origin and issuer. The journal includes personal metadata. It has rate and size limits, but no automatic message expiry or global disk quota. Monitor storage and plan retention before public rollout.

## Trust and recovery

Browser WebCrypto generates a non-exportable RSA private key. A pinned, locally bundled [jose](../../deploy/routed-host/build-inbox-jose) build produces General JWE with RSA-OAEP-256 and A256GCM. The protected content includes the room, sender, sending device, operation, audience and text. The router authenticates authors. Messages are not independently signed. OpenSci knows account and device metadata, relationships, timings, message sizes and sequence numbers. The client trusts OpenSci to serve the browser code and correct public keys. This initial device scheme has no forward secrecy.

The first device enrolls when the account opens messaging. An approved device verifies the fingerprint of each additional device. Pending and revoked devices cannot list chats, fetch history, approve devices or send. An account can have up to eight active or pending devices.

Approval covers future messages. For [history transfer](../../deploy/routed-host/inbox-crypto.mjs), an approved device authenticates messages it can read and wraps their content keys for another approved device on the same account. The [journal](../../crates/bt-inbox/src/messages.rs) checks both devices and current membership on each batch. It stores supplementary keys separately, preserving the original messages and receipts. Revocation removes those grants and blocks future access. It cannot retract copies already obtained. Losing all approved devices loses access. ORCID sign-in alone cannot recover private keys.

## Agent boundary

1. **Add agent** binds an owned host to this device and chat. The composer reuses the hosted folder and model pickers. The [task client](../../deploy/routed-host/inbox-tasks.mjs) seals the link locally and posts the agent's presence. Changing the folder starts a fresh task context. Changing models updates the current task. Other participants gain no host permissions.
2. **@agent** followed by **Send** authorizes the prompt, selected quotes and automatic return of the answer. Typing or pasting `@agent` has no special effect. Admission compares the displayed room, participants and link revision under a per-room lock. A sealed intent includes the text needed to repair an interrupted enqueue. The client verifies the chat receipt before submitting work. A new model choice and each prompt carry an expected host settings revision. The host checks for an existing receipt first and refuses new work on a different revision. A queued turn keeps its admitted settings.
3. The [host adapter](../../deploy/routed-host/inbox-agent.mjs) uses the existing pinned connection and private task API. The host owns credentials, costs, tools, approvals and the trace. A follow-up uses the same host context. The requesting device reuses the hosted tool inspector, one-time approvals and agent question form. Other participants see the shared messages and have no approval controls.
4. The client follows committed events for the submitted message, branch and resumed turns. It uses the hosted transcript projection for model and finish status. The requester can handle nested approvals while the parent runs. Use **Open task** for children that continue after the parent finishes.
5. The requesting device keeps the exact task, branch and answer event in a sealed source record. The host validates its private ownership and the answer event before release. Sharing the task permanently ends that grant. The account journal checks the current chat recipients at append. These are separate transactions on independent machines. The next observation cursor advances only after a receipt. Failed or canceled work returns a status. Answers over 32 KiB stay on the host. Files and the full trace require separate authorization.

## Shared interface

The [account shell](../../deploy/routed-host/inbox-shell.mjs) binds the existing [Belltower controls](../../crates/bt-web/src/workspace/app.mjs) for navigation, notifications, settings and the resizable browser. The Mac WebView uses its isolated content world for restricted navigation, command-line setup and the existing notification bridge. Only a live requesting page can announce a newly delivered completion. A peer receiving the same answer does not also announce completion. Its notification list uses local unread state. Loading an account history cannot ring the Mac completion bell.

The [task view](../../deploy/routed-host/inbox-browser.mjs) gets the host and task from the requesting device’s verified link. It reads host usage when the task becomes active or changes phase and loads the workflow on opening the browser. The gateway checks private audience on task reads, uploads and actions. A change of chat, audience, account or task invalidates the browser context. Shared text and agent presence confer no access.

The same [provider editor](../../crates/bt-web/src/workspace/provider-keys.mjs) supports both the authorized host inventory and the OpenSci account inventory. The latter permits replacement and removal of existing keys. Adding, discovering and testing providers requires a host. Account membership alone grants no host administration rights.

Private execution tasks stay out of Recent chats. Use **Open task** on the originating device or search for “agent task” on the host to inspect one and export its trace. Sharing the host task makes it a separate hosted chat and blocks further private prompts from the account conversation.

The requesting device must be available to return the answer. Reopening that chat resumes observation of a recorded task without submitting work again. A deliberate retry preserves the original request identity and timestamp. An independent response ID lets the outbox reconcile a lost acknowledgement. A membership change blocks forwarding until the requester disconnects the agent. Disconnecting removes the local link while work may continue on the host. Transferring chat history to another device does not transfer task controls.
