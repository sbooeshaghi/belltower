# Work with other people

A host is the computer running Belltower. A folder determines which project files a chat uses. The audience determines who can read and participate in that chat. Signing in on a second computer gives you access to your own hosts. Inviting someone else gives them the access described by the invitation.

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

Direct messages require a shared membership on the host. The same pair of people has one thread per host, regardless of folder. A DM has no working directory or agent. To work with an agent together, start a separate shared chat. Private messages stay in their original conversation.

## Recover a connection

If a host is offline, check `belltower service status` on Linux and confirm remote access is online. In the Mac app, reselect the original host and chat. Reopening a chat reads committed history. Check the latest activity before sending a replacement for an unconfirmed message. A restart of the OpenSci router may require another browser sign-in.

[Host setup and limits](install.md#host-on-a-linux-server) · [Identity and permissions](architecture/overview.md#collaborative-execution) · [Browser and Mac checks](development/ui-flows.md)
