# Belltower on Mac and the web

## Joining a conversation

Keep people and invitations with the conversation, as in [Messages](https://support.apple.com/en-lamr/guide/messages/icht3268ad23/mac).
Use the narrow scope of a [Slack single-channel guest](https://slack.com/help/articles/202518103-Understand-guest-roles-in-Slack).
The owner opens a chat, chooses its people and creates a private link. The
recipient sees the destination and access before accepting. Acceptance opens
that exact chat even with an existing host connection. Reopening after a
lost acknowledgement must work for the same recipient only. Check that a
second private chat and unrelated people stay hidden. From both sides of
an invitation, open the right-hand browser, preview and download a file
in the chat’s isolated folder. Repeat with a people-only chat. Check that
switching folders clears the preview and recent files. A guest can ask the
agent to use tools in an isolated AI chat. The host retains control of
approvals. Check that a chat link grants no uploads, terminal or new chats. Keep the
host's chat open during acceptance and verify the name, participant count
and mention choices update without another message or reload.

Show the host owner and participants at the right of the title bar. Use
matching human and agent counts in the chat list and title. Host grouping
uses plain headings. Direct messages use the same anchored composer. Host DMs are human only.
An account chat requires an explicit **@agent** action to address an added agent. Verify an automatic chat title changes both surfaces
without changing activity order, and that manual names survive a late reply.

The chat list is the way home. A new chat, a conversation and a direct message occupy the same central column. Settings replaces the conversation and both trays until you return. A dialog makes one choice, then closes. Account sign-in, joining a host, operating a local runtime and reviewing an offline trace are the few journeys that leave this layout.

```mermaid
flowchart TD
  M[Launch Belltower] --> G{Installation signed in?}
  G -->|No| O[ORCID in default browser · approve code]
  O -->|Approved| L[This Mac]
  G -->|Yes| L
  W[OpenSci in browser] -->|Get Belltower| DL[Mac app or CLI for your platform]
  DL -->|Mac app| M
  W -->|Set up a Linux host| LI[Copy commands · sign in with ORCID]
  DL -->|Linux| LI
  LI -->|Optional remote access| PAIR[Confirm server code]
  PAIR --> H
  W -->|Sign in or return| H[Your hosts · API keys and devices]
  H -->|Open online host| R[Verify account and host]
  W -->|Paste link| I[Invitation]
  I -->|Browser or app| R
  R -->|Requested chat or accepted invitation| C
  R -->|Offline / expired| H
  L --> C
  subgraph C[Shared chat window]
    S[Recent chats · search · notifications] <--> T[Conversation or DM]
    S <--> N[New chat · host · folder · audience · model]
    N -->|Send| T
    S <--> P[Settings · account · general · API keys · hosts]
    N <-->|Connect model or add search| P
    T <-->|Back to app| P
    T <--> F[Files · terminal · agent graph]
    T -->|Approval or question| T
  end
  C <-->|Switch host| R
  C <-->|Mac only| D[Hosting · isolated folders · join via link]
  T -->|Download trace| V[Offline review]
```

## How to read the map

**M** means the native Mac shell, **W** the OpenSci browser, and **Both** the shared client. A signed-in user can take the ordinary paths. Choose the computer in Host, then select a host folder or an isolated folder on that computer. An archive hides old destinations and chats from navigation and preserves the underlying history and memberships. Actions marked owner, member or available depend on the active host and the host’s permissions. Seeing an old row never grants access. The host determines files, provider availability and access to hosted chats. OpenSci checks account chat membership independently.

The last column points to verification paths. A check covers the scenarios it actually drives. **Review** marks a path still needing a manual or live check. The [larger acceptance inventory](journeys.md) tracks CLI, installation, runtime, evidence and platform coverage separately.

| Check | Where to exercise it |
| --- | --- |
| Mac | [Native WebKit navigation](../../deploy/desktop/macos/navigation_test.m) via `make ui-check-mac` with a disposable login and simulated remote hosts |
| Chat | [Chromium navigation](../../deploy/desktop/test-chat-navigation.mjs) with controlled host responses, connection failures, account switches and narrow windows |
| Local | [Private chat](../../deploy/desktop/test-personal-chat.mjs) with the real local helper, a disposable profile and a test provider |
| Auth | [Router](../../deploy/routed-host/test_router.py), [installation handoff](../../deploy/routed-host/test_native_account.py) and [browser approval](../../deploy/routed-host/tests/account-keys.mjs) with a fixture issuer |
| Messages | [Two accounts with no hosts](../../deploy/routed-host/test_inbox_browser.py), [device access and recovery](../../deploy/routed-host/test_inbox.py), [agent in a chat](../../deploy/routed-host/test_inbox_chat.py), [task replay](../../deploy/routed-host/inbox-agent.test.mjs), [encrypted queue](../../deploy/routed-host/inbox-crypto.test.mjs) and [Mac device and directory](../../deploy/desktop/macos/test_messages.py) |
| Invite | [Link parsing and redemption](../../deploy/routed-host/invitation.test.mjs) and [enrollment](../../deploy/routed-host/enroll.test.mjs) |
| UI | [Interaction and rendering tests](../../crates/bt-web/tests) for the file browser, live events, transcript, model picker, graph and notifications |

## Start, sign in and return

| ID | Entry and action | Expected result and way back | Check |
| --- | --- | --- | --- |
| 01 | M · launch with no valid session, choose Sign in with ORCID | The system browser can use saved passwords. Compare the displayed code, approve, and return to Belltower. Cancellation keeps the sign-in screen available. | Mac, Auth · live ORCID review |
| 02 | M · relaunch with a valid session | Return to the signed-in profile and open a private chat. A pending invitation or explicit destination takes priority. A failed account check offers recovery. Launch a second copy and verify only one app runs. Quit and relaunch. | Mac |
| 02a | M · open a second build on the same account | The first copy keeps its private chat open. The second explains the conflict. Quit the first and choose **Try Again** in the second. The same chat appears without another login. | Mac |
| 03 | W · visit `/` signed out | Get Belltower starts installation. Join with a link opens a paste field. Set up a Linux host goes straight to terminal commands. Sign in with ORCID opens your own computers. | Auth |
| 03a | W · open `/download/`, change platform, then go back | Only the selected platform’s instructions are visible. Mac app, Linux, Mac CLI and Windows each have a direct link. Verify the matching archive and checksum. `#cli` chooses the terminal instructions. `#agent` opens the installation prompts. | Auth · release links |
| 03b | W · use `/download/#linux` on another computer | Copy both commands exactly, including straight quotes. If copying is blocked, select both lines for manual copying. Run on the Linux server. Sign in first. Use `/setup` for providers and `/host` for optional remote access. | Auth, Invite |
| 03c | W · sign in at `/connect/account` or revisit `/` | Show online hosts first. Only those rows open. An offline host offers recovery and refresh. With no connected host, keep joining and installation available. A guest can reopen a saved chat link. | Auth, Chat |
| 03d | W · follow an invitation or paste it at `/#join` | Continue in browser works without installing Belltower or supplying a key. Open in Belltower hands off to the Mac app. After ORCID, verify who is inviting you, the chat or host, and what joining permits. Join opens the exact chat. Later leaves the invitation unredeemed. | Auth, Invite, Chat |
| 04 | W · follow `/connect/device` from the CLI or app | Check the code and approve this installation or decline. Invalid, expired and already used codes cannot be approved again. Return to the requesting device. | Auth |
| 05 | W · follow a host enrollment request at `/connect/desktop` | Match the code to the computer you are enabling for remote access. After server approval, wait for the host to come online and choose browser or app. Invitations remain separate. | Invite · live review |
| 06 | W · cancel ORCID at a valid callback | Choose retry for the original destination or Hosts. The consumed callback cannot be reused. The return path keeps a valid chat, draft or DM destination. | Auth, Invite |
| 07 | W · expand API keys and devices on Hosts, or open `/connect/keys` | Same page, with the section expanded for a direct link. Review devices, revoke a device or replace/remove a saved account key. Collapse to clear an unsubmitted secret. | Auth · live revocation review |
| 08 | Both · Account → Sign out | Mac returns to the login gate. Browser sign-out returns to the host sign-in page. An account change must invalidate the previous host view and local chat shortcuts. Check that a running Mac host owned by the previous account is unavailable. A network failure offers retry. | Mac, Chat, Auth |
| 09 | Both · switch apps/tabs during a routed session | Recheck the connection in the background. Keep the current draft and focus for an unchanged login. Hide the previous account’s content if the browser login changes or disappears. An older response cannot override a newer check. A lost connection alone cannot establish a different identity. | Chat |

## Choose and reach the right chat

| ID | Entry and action | Expected result and way back | Check |
| --- | --- | --- | --- |
| 10 | Both · open a host link, optionally with `?space=…&task=…` | Open the requested chat after verifying access. A missing chat must be reported instead of choosing another. An offline host offers reconnection or Hosts. | Mac, Chat |
| 11 | Both · pick a local or remote chat while a local draft needs a model | The selected chat determines the host, folder, audience and model. A pending switch cannot submit the previous draft. A local setup prompt cannot block the hosted conversation. | Mac, Chat |
| 12 | Both · browse Recent chats, group by host, hover or focus a row | Host conversations appear after the first message. Account rows include requests and Saved messages. A person shared across several folders appears once per host. The same person on two hosts has separate histories. Opening a row leaves the activity order intact. Offline rows cannot be opened from search. | Chat |
| 13 | Both · use ⌘K or Ctrl+K, search by chat, person or host, press Enter | A match opens directly. In Settings the shortcut focuses the section filter. Escape cancels search. Empty results stay in the list. | Chat |
| 14 | Both · choose New chat or press ⌘N in the Mac app | A hosted draft starts at `#new-chat`. In a browser account chat, New chat opens the conversation picker. Only Send starts the task. An existing chat remains available in the list. | Mac, Chat, Local |
| 15 | Both · choose the host above the draft | Choose an available host or This Mac where supported. Restore that destination’s draft and provider choices. Return through the selector or recent chats. | Mac, Chat |
| 16 | Both · switch between tasks, DMs and drafts, then use Back or Forward | Restore the matching conversation and unsent text. Choosing a different chat in the same workspace adds a history entry. Switching hosts rechecks access. Navigation never resends the message. | Chat, Mac |
| 17 | Both · open Notifications at the foot of the tray | Inspect, dismiss or open an item, then return to chats. Opening a different page does not mark an unseen conversation as read. | UI, Chat |
| 17a | Mac · allow notifications, switch away and receive a reply in a connected chat | A finished reply or incoming message triggers a private alert. Click to open the conversation. Streaming, tool calls, your own messages and repeat listings stay quiet. Foreground and permission-denied cases keep the in-app bell. | Mac, UI |
| 18 | Both · collapse, resize and reopen the chat or file tray | The active view stays reachable. On narrow windows open one tray at a time, then return to the composer. | Chat |

## Create, work and inspect

| ID | Entry and action | Expected result and way back | Check |
| --- | --- | --- | --- |
| 19 | Both · enter text before provider setup | Keep the draft. Connect to LLM opens the provider picker. A missing key in the model picker links owners to API keys. Web search is optional. Complete setup, return, review and send. On another person’s host use the host’s available providers. | Local, Chat |
| 20 | Both · review folder before the first message | Pick the host first. Search the folder menu for a project. Open a folder to browse its contents, or choose New isolated folder where available. A worker supplies a new isolated chat folder by default. On This Mac, choose a native directory with the system folder picker. On an owned Linux host, choose **Host folders · Only you**. Check that an invited guest cannot open the native chat or its files. Navigate subfolders, use the selected folder or cancel. Clear a selection to get a fresh chat folder without losing the draft. Chat-only mode explains why tools and files are unavailable. | Local, Chat, Mac |
| 21 | Both · choose members in a shared context | Start privately, check individual names or choose everyone including future members. Search larger lists. Turn off Include AI agent for a people-only conversation. Invite to chat opens a review before creating a link. Host membership, chat audience and working folder are separate decisions. | Chat · two live users review |
| 22 | Both · choose model, endpoint and reasoning | Search available models. Compare routes where supported, go back to the model list or cancel. Only supported reasoning controls appear. | Chat, UI |
| 23 | Both · in a hosted chat, add an image or use @ to mention an available participant | Review/remove the image or dismiss the picker. A failed first send retains the draft. If a reload lost the image bytes, reattach or explicitly discard before sending. | Chat |
| 24 | Both · send, retry a failed first post, reload during a turn | A successful first message opens its task. Retry keeps the pending request identity for the same content. Resume the committed stream without replaying a submission. Lose a reply acknowledgement and reload the same tab. Check that explicit retry uses the same message ID and payload, even after an image must be reattached. A different account or branch must never inherit a pending send. Verify queued messages show their text and attachments and appear once after dispatch. A reply waits for the selected image. If a hosted chat returns with an unsent image after reload, reattach the image or remove it before sending. | Chat, Local, UI |
| 25 | Both · read streamed output, scroll up, inspect an event | Review Markdown, math, code, images, tool arguments, results and errors. Collapse details or jump to latest. | Chat, UI |
| 26 | Both · answer a question, approve/deny a tool, steer or stop a turn | Only available actions are presented. The recorded outcome appears in the conversation. A failed request leaves a visible recovery path. | Chat · live permissions review |
| 27 | Both · click the token count and cost | Compare each agent’s last prompt size with cumulative usage. Check model and tool calls, elapsed time and subagent totals. Set a token limit, reach it, raise it and send a follow-up. Verify that earlier tools are not replayed. Pending charges use a compact indicator that keeps the composer on one line. Open the breakdown for exact charges and pending counts. Click outside or press Escape to dismiss. Adjust supported limits or inspect parent/child activity. Leave two agents running in the background, reconnect and open each from the graph. Check both transcripts are current, then return to the main chat from the heading. | Chat, UI |
| 28 | Both · select the chat title or open the row menu | Rename or search the session. Navigate matches and close search. Where authorized, copy a link, download evidence or explicitly confirm deletion. A link does not grant access. | Chat · destructive actions review |
| 29 | Both · search for an existing host DM and open the same person through another folder | Send a DM with no running container, agent or file access. Check the same history and draft on both routes. Older folder histories are read-only. Start shared chat opens a separate draft with that person and a folder choice. No private text carries over. A chat invitation alone grants no direct messaging access. | Chat, Mac |
| 29a | Both · New chat → Message someone with all hosts offline | Choose Add contact… in the sidebar. Send a request by ORCID, accept on the other account and exchange text. Check the same chat list, composer, unread state, Saved messages and a separate group history. | Messages |
| 29b | Both · open the same account on a second device | Verify the fingerprint, approve the device and check that older messages remain locked until Transfer history. Revoke it and verify that access ends. | Messages |
| 29c | Both · Add agent, choose a host, check the folder and model in the composer, quote a message and use @agent before Send | Only the addressed request starts work. The host receives the prompt and quotes. Keep sending human text and switch chats during execution. The committed answer appears once for both people. Reload, remove the agent and paste `@agent` as text. No extra task starts. | Messages, Review |
| 29d | Both · interrupt an agent request during approval or clarification | Choose a response while a second person sends text. Reopen the chat on the requesting device, inspect the tool arguments and approve once. Verify that only the requester can continue or stop work and reconnecting cannot repeat it. Keep human messages available during a host outage. | Messages, Review |
| 29e | Both · open Notifications or Settings in an account chat | Follow a contact request to its conversation. Check Account, General, API keys and Hosts. Replace a saved key without a host. With an agent, check the selected host and browse models. Return to the draft and its open file. On Mac check Command Line Tools and ⌘[. | Messages, Mac |
| 29f | Both · inspect an addressed agent’s work from an account chat | On the requesting device check usage, edit limits, inspect the graph, upload a CSV, open its preview and start a terminal. Switch to Saved messages. Verify that task data disappears. Check the other participant sees the answer with no private files, usage or terminal. Remove the agent from another tab and verify access closes. | Messages, Review |
| 29g | Both · follow a conversation link through login | Open the original room after approval. Cancel, retry and use Back. Try a closed or missing room. No replacement conversation or active composer appears. A protected draft can return only to its original audience. | Messages |
| 29h | Browser · change an agent folder in a second tab while sending | Keep the first draft and quotes. Check zero host writes, provider calls or duplicate posts. Change a task model on the host. Ask again only after a fresh selection. | Messages, Review |
| 29i | Both · retry a group after losing its create response | Reopen the same group. Deliberately create another with the same people. Withdraw a pending contact request and leave a group. Check other members retain history. | Messages |
| 29j | Both · ask an agent, leave the chat and open Settings | Open the completion notice, inspect the source on the requesting device and return to the original task after removing the agent. Reopening history stays silent. A peer sees text without private controls. | Messages, Review |
| 29k | Both · send over 50 messages, reopen and share a running host task | Check agent visibility before scrolling. Verify an output-limited answer shows Truncated and the reported model. Share the task before the next answer and check that private forwarding ends while human chat still works. | Messages, Review |
| 30 | Both · open the folder or file tray, choose New tab | The browser opens from a new Mac draft, even with no worker. Show available folders or an explanation of file access. Click a folder or file to open it in the current tab. The disclosure arrow expands a folder in place. Check that a deep path stays on one line with its filename. Open a hidden parent from **…** and expand the browser to restore the breadcrumbs. Click a breadcrumb to return, its chevron to open a sibling, or the filename to edit the path. Enter opens the destination and Escape cancels. Verify Back and Forward. Use the arrow keys and Enter to browse, Backspace to go up and ⌘-click or Ctrl-click for a separate tab. Check path entry, recent files, previews, uploads where allowed and file or folder downloads. Switch to another workspace and return in the same browser tab. The hosted chat restores its file tabs and their relative paths after checking access. Expand the browser, then choose Back to chat. | Chat, UI |
| 31 | Both · open Terminal in the file browser where available | Check the active project and the offline notice on a disconnected worker before running a command. Close the tab or return to the chat. Runtime and permissions govern availability. | Review on a worker |
| 32 | Both · download a chat’s `.bttrace` | Open the file in the separate trace viewer. A server exposing the viewer uses `/viewer/`. Closing the review leaves the chat intact. | Review with an export |

Both the first message and follow-ups use the bottom composer. Type `/` to filter available actions, navigate with arrows, select with Enter or Tab and dismiss with Escape. A path such as `/tmp/input.csv` stays ordinary message text. **+** opens attachments and contextual actions without replacing a draft.

## Settings, hosts and invitations

| ID | Entry and action | Expected result and way back | Check |
| --- | --- | --- | --- |
| 33 | Both · sidebar settings or profile menu → a section | Settings has its own sidebar and content pane. Search sections, press Enter to select and Escape to clear or leave. Back to app restores the previous draft, chat and file tabs. | Chat |
| 34 | Both · Account or General | Check the current identity, manage keys, sign out, change Enter behavior or timestamps, and review chat approval preferences where available. Leave via Back or the chat tray. | Chat, Mac |
| 34a | M · General → Command-line tools | From a local or hosted chat, search for CLI. Cancel the native prompt or install the bundled commands in `~/.local/bin`. Existing commands stay intact. Open Terminal and start a chat through the installed link. | Mac |
| 35 | Both · owner → API keys | The API keys table shows the provider, use, status and actions for model, search, fetch and custom keys. Click Add key on OpenAI and check for a focused, visible field on the first click. Save, test, replace or remove supported keys in place. An outdated confirmation cannot silently switch endpoints. Search testing runs one search. Direct fetch needs no search key. | Local, Chat |
| 35a | Both · owner → API keys → Add provider | Supply the gateway format, name, HTTPS base URL and key. Find models from this host or enter an ID. Save, choose the provider and a model in a new chat and send. A second signed-in host sees the connection. Replacement and removal apply while the host runs. Guests cannot administer keys. | [Hosted chat](../../deploy/routed-host/test_personal_workspace.py), [two installations](../../deploy/routed-host/test_account_cli.py) |
| 36 | Both · sign in on a second host | The owner’s matching account keys are available without another prompt. Replace or remove a key across hosts, sign out one device and check that others retain access. Guests cannot manage the owner’s keys. | Local, Chat, Auth |
| 37 | Both · Hosts in Settings or the new-chat host menu | Compare host, location, owner and connection status in one table. In the browser open the account directory when needed. On Mac, ⌘1 reaches Hosts. Choose an existing conversation to leave Settings. | Mac, Chat |
| 37a | Both · host owner → Settings → Hosts → Isolated folder storage | See usage and free space. Lower the allowance below current use, check the warning and restore the limit. Confirm a guest cannot read or change limits and existing files remain readable while writes are paused. | Chat, reference-host Docker tests |
| 38 | M · Hosting, Start hosting or Stop hosting | Runtime setup and Docker recovery belong here. Return to the chat layout when ready. Private chat-only access and a previously bound worker have different requirements. | Mac · live Docker review |
| 39 | Both · owner → New isolated folder where supported | Choose a host, then open the folder picker. Give the isolated folder an optional name and confirm. Regular New chat never requires this form. Owners can rename or delete the current folder in Settings → Hosts. A rename updates the table in place. Deletion requires confirmation and cancel keeps the folder. | Mac, Chat · live creation review |
| 40 | Both · invite or share from a hosted context | The owner can create a single-use link in the people picker. A new conversation opens with its draft intact. A Mac sharing handoff requires account confirmation. Copy the invitation and return to the same chat. | Invite · live sharing review |
| 41 | Both · Join via link or open `#invite=…&space=…` | Validate the destination. Choose the app or browser where offered. Authenticate, check the chat title, host, AI presence and access, then accept or defer. Joining opens the intended chat, including for an existing host member. Deferred invitations stay in that account’s tab. An expired invitation offers a route back. | Invite, Mac, Chat |
| 42 | M · switch between a hosted page and This Mac, disconnect, or reopen | Check access before revealing a prepared page. Suspend the connection and verify a single retry of the requested destination. A second stall releases navigation. No message or tool call is retried. A failed host or revoked grant must not expose an old chat. Use Back, This Mac or Hosts to recover. | Mac, Chat |

## Implementation boundaries

* [Mac shell](../../deploy/desktop/macos/main.m) and [directory](../../deploy/desktop/macos/WorkspaceDirectory.m) own system-browser login, native account state, trusted destinations and switching WebKit views. [Local management](../../deploy/desktop/home/home.js) handles host operations and recovery.
* [OpenSci installation](../../deploy/routed-host/download/index.html) separates platform choice from sign-in and host setup.
* [OpenSci Hosts](../../deploy/routed-host/home.mjs), [account tools](../../deploy/routed-host/account-keys.mjs), [bootstrap](../../deploy/routed-host/bootstrap.mjs) and [invitation handoff](../../deploy/routed-host/invitation.mjs) own browser entry and routing. A routed host uses `/connect/<pin>/workspace`. A direct helper serves `/workspace`.
* The [shared client](../../crates/bt-web/src/workspace/) owns the screen inside both shells. `app.mjs` and `live.mjs` coordinate sessions. `chat-directory.mjs`, `chat-start.mjs` and `direct-messages.mjs` own entry and drafts. `settings.mjs` routes `#settings/account`, `#settings/general`, `#settings/keys` and `#settings/workspaces` (Hosts). `provider-keys.mjs` handles credentials. `file-browser.mjs`, `terminal.mjs` and `agent-graph.mjs` own the right tray.
* [Preview and test instructions](../../deploy/desktop/README.md) describe the development loop. A local fixture checks these routes without accessing a scientist’s real accounts, provider keys or history.
