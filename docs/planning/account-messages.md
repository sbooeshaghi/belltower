# OpenSci account messaging implementation plan

The first milestone is two ORCID accounts exchanging text with no Belltower host, model or runtime. Keep all hosted DMs in their original journals and under their original membership checks. Account conversations remain accessible from the OpenSci account, Mac and hosted chat surfaces even when a host is down.

1. Preserve the authenticated connection pool. Reduce the current hosted DM open to one authorized request for metadata and the first window. Measure against the two-profile browser fixture and preserve cursor replay, account changes and archive access.
2. Implement new messaging storage in Rust as an in-process module of the existing OpenSci public backend. The router retains ORCID sessions and CSRF checks. Keep one database writer for this journal with separate storage from provider keys. No new daemon or public listener. Port remaining Python endpoints only after testing router, vault, identity and relay parity.
3. Deliver account messaging independent of host boot. Start from a contact request, a previously accepted contact or Saved messages. Conversations have stable identifiers. Authorize each read, receipt, change feed and send. Encrypt content to approved devices locally before submission. Enroll additional devices explicitly. Reject stale recipient sets. Persist an immutable outgoing operation before sending. Show pending content, reconcile uncertain receipts, sync after reconnect and keep account state separate.
4. Use one Belltower chat list, transcript and anchored composer for account conversations and hosted work. Add an agent as an optional participant by choosing a host, folder and model. Explicitly address the agent to authorize sending the request and selected context and returning the committed answer to the current conversation automatically. Pasted text, ordinary replies, replay and reconnection cannot start work. Host permissions, charging, tools and scientific evidence stay with the execution host.
5. Prefer destination-owned execution with independently authorized inputs and evidence. Keep the current agent lineage inside its journal. Defer a new distributed scheduler, network filesystem and peer transport.

## In-app integration

- Use the existing Belltower chat shell from both OpenSci and the Mac app. Reuse the verified OpenSci sign-in, keep a durable messaging device per account and isolate it from host content and native privileges. Switching away must leave ordinary hosted chats intact.
- Let an approved device transfer history to a verified, approved device belonging to the same person. Keep the original messages immutable. Store only supplementary encrypted message keys. Check both devices and room membership for every batch. No master key, escrow or recovery through sign-in alone.
- Keep human composition and delivery active during agent work. Show activity and the answer in the conversation. Reuse Belltower's pinned host transport, authorizations, model selection, approvals, progress, cancellation and trace. Keep execution controls scoped to the authorized requester. Recover work by reading committed history and deduplicate shared answers by stable identity. An unavailable host must leave the human conversation usable.
- Exercise device transfer, revocation, account changes, task interruption, concurrent messages, committed answer sharing and reconnection in disposable profiles. Verify Mac packaging separately before release.

### Shared interface checks

Compare the installed app and the account client against the same navigation, notification list, settings, and right tray. Keep resize, expand, keyboard, file navigation and preview behavior in bt-web. An account chat has no implicit project. Opening the browser cannot provision a folder, contact another member’s host or start an agent. When this device has an authorized task, use that task’s project and host client. Clear file and terminal state when leaving its scope. Keep account settings usable with zero hosts. Check both accounts, desktop navigation, narrow layouts, drafts, revocation and return from settings in disposable profiles.

Release gates include disposable authenticated two-person browser tests with zero hosts, independent device enrollment and removal, ciphertext at rest, account swap, revocation, lost response, concurrent retry, restart, cursor catch-up and no unintended paid work. Test on Mac and live hosts before rollout. Never migrate, deploy or send real messages merely to test. Track implementation and remaining gates in the architecture guide.

## Consistency and recovery pass

Bind Send and picker changes to the visible conversation, audience and device link. Reject stale destinations and keep protected drafts across sign-in and navigation. Recover pending group and message intents without inferring permission to launch work. Provide withdrawal and group leave, and preserve closed contact restrictions separately from active capacity. Maintain the latest encrypted agent presence independently of transcript paging.

A task becoming shared ends its private return path. Apply owner-only authorization to live observation, child decisions and answer release. Resolve the model and outcome from committed host evidence, with a private source reference for the requester. Never expose a host capability through the account journal. Keep activity and notification delivery scoped to live, authorized views.

Wake only accounts whose journal cursors changed. Keep cursor catch-up, authenticated readiness checks, restore and Mac relaunch coverage. Preserve the existing Belltower controls and explicitly scoped historical host conversations.
