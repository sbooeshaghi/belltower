# Work with other people

A host is the computer running Belltower. A folder determines which project files a chat uses. The audience determines who can read and participate in that chat. Signing in on a second computer gives you access to your own hosts. Inviting someone else gives them the access described by the invitation.

## Message someone

Choose **New chat → Message someone** in Belltower or **Messages** on the OpenSci account page. Run `belltower messages` to print the browser link. In a local interactive terminal it also tries to open the link. The Mac app and each browser profile have separate messaging devices.

1. Find an existing contact in the sidebar. For a new contact, choose **Add contact…**, enter their exact ORCID iD and choose **Send request**. They sign in with their own ORCID and choose **Accept**, **Decline** or **Block contact**. You can **Withdraw request** before they accept. Neither person needs a running host.
2. Send text with Return. Use Shift+Return for a line break. **Sent** means OpenSci stored the encrypted message. If you go offline with the chat open, messages stay **Queued** on that device. For **Delivery unconfirmed**, **Retry** checks the receipt before resending.
3. Choose **Saved messages** for notes. **New group** starts a separate history with two to fifteen other people. Everyone must have accepted one another as contacts. Choose **Leave group** from the title menu to leave. Blocking someone closes your direct chat and removes you from groups you share with them.

A chat link opens that conversation after sign-in and device approval. If access has ended, choose another chat from the sidebar. When you leave and return in the same tab, Belltower restores the text of your draft for the same audience. Select any quotes and **@agent** again after a reload.

### Add an agent to the conversation

1. Choose **Add agent** beside the composer. Select an online host you own. The composer shows the folder and model. Change either there before asking the agent. The host supplies credentials and pays for model calls. Other people in the chat can see that you added an agent. They gain no access to the host, its files or your controls.
2. Choose **Quote** on any messages you want the agent to see. Write your request, select the **@agent** button and check the destination and quotes. **Send** gives the host your prompt and selected quotes. **Everyone in this chat sees the prompt and automatically receives the final text answer.** Consider what the agent might reveal from its files and previous work before sending.
3. Keep chatting while the agent works. You handle tool approvals and questions in the chat. Plain messages, including pasted `@agent` text, stay between people. Use **Cancel @agent** before sending to switch back to a human message.

The same agent keeps its task context on the host. If the model changes in another window, review the model in the composer before asking again. Changing folders starts a new task. You can change the model on the same task. To remove it, open the participant list and choose **Remove agent**. The host keeps the full trace.

On the device that asked the question, **Open task** takes you to the host even after you remove the agent. **Source** shows the recorded branch and event IDs. If a reply hits the model’s output limit, it is marked **Truncated**. For a reply larger than 32 KiB, open the task to read it. If you share the host task with another person, private replies stop returning to this chat. Choose a new folder or remove and add the agent to start fresh.

If you close the app or tab during a task, reopen the chat on the requesting device to pick up the result. **Reconnect** checks the task. If submission is uncertain, **Retry same request** reuses the original request ID. Choosing **Remove agent** during a task stops forwarding new answers to this chat. Work may continue on the host. Use **Stop** to cancel a running turn.

### Read earlier messages on another device

In an account chat on the new device, open your profile and find the fingerprint under **Account → Messaging devices**. On an approved device, choose **Verify key**, compare the fingerprint and approve the new device. Approval covers future messages. Choose **Transfer history** on the approved device to share earlier messages it can read across all your current chats. Keep it open until the transfer finishes.

Keep at least one approved device. Signing in alone cannot recover lost keys. Revocation stops future access but cannot erase copies the device already has.

## Share one chat

1. On your [Mac](../deploy/desktop/README.md) or [Linux host](agent-install.md), enable remote access and confirm the host link with your ORCID account.
2. In **New chat**, select the host. Choose an isolated folder if the group will work with files. Choose a fresh folder for unrelated work. Check the audience before sending.
3. Open the participant list at the top right and choose **Invite to chat**. In a terminal, use `/invite` in the conversation. Review the destination before sharing the link privately.
4. The recipient signs in with their own ORCID, checks the host and chat, and selects **Join chat**. The link opens that conversation. The first recipient must accept within 24 hours.

A chat link gives the recipient access to its history. Check earlier messages and files before inviting someone. The link does not revoke permissions they already have.

| What the recipient can do with a chat link | People only | With an agent |
| --- | --- | --- |
| Read and send messages in that chat | Yes | Yes |
| Browse, preview and download files in its isolated folder | Yes | Yes |
| Ask the agent to use tools in the isolated folder | No | Yes, with `@agent` under the host's approval policy |
| Upload directly, use a terminal or approve tool calls | No | No |
| Create other chats, open other private chats or manage host keys | No | No |

The host supplies model credentials and pays for model calls. An agent can change files when its tools and policy allow it. **Chats that use the same folder share the files there**, even if they have different audiences. Native host folders remain private.

## Give broader access

Use a folder invitation such as `belltower host invite` only when the recipient should be a member with broader project access, including creating chats. The audience of each existing private chat still applies. Belltower does not offer an independently assignable read-only role.

Earlier direct messages stored on a host still require shared membership there. They retain their original permissions and history. They stay separate from account chats. Use **Start shared chat** in a host DM to open a new draft with that person and choose a folder. Private DM text stays behind.

## Recover a connection

If a host is offline, check `belltower service status` on Linux and confirm remote access is online. In the Mac app, reselect the original host and chat. Reopening a chat reads committed history. Check the latest activity before sending a replacement for an unconfirmed message. A restart of the OpenSci router may require another browser sign-in.

[Host setup and limits](install.md#host-on-a-linux-server) · [Identity and permissions](architecture/overview.md#collaborative-execution) · [Browser and Mac checks](development/ui-flows.md)
