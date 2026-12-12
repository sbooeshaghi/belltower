# Install a Belltower host on Linux

**Prompt for an agent with shell access**

> Install Belltower under my Linux account. Start the private server and verify it. Ask whether I want Docker for isolated workspaces. Let me enter provider credentials and approve OpenSci with my ORCID. Confirm that my Mac can find this host and open the same chat.

## 1. Install on the server

```sh
curl -fsSL https://opensci.chat/install.sh | sh
"$HOME/.local/bin/belltower" service status
```

Use a regular SSH login. The installer checks the release checksum and starts a loopback server. At the Docker prompt, press Return for native workspaces. Choose Docker if collaborators should be able to edit files and use tools. A working rootless engine is sufficient. Installing a system engine or adding someone to the Docker group requires administrator access. The Docker group grants root-level control of the server. [Docker permissions](https://docs.docker.com/engine/install/linux-postinstall/)

For an unattended private install, use `sh -s -- --no-prompt`. To enable containers later with an existing engine, run `belltower service containers`. The service checks that it can access the engine that owns the workspace volumes.

## 2. Set up and open a chat

```sh
"$HOME/.local/bin/belltower"
```

The CLI opens a chat. Type a message or choose **/setup** from the `/` menu. Each step is optional.

1. Use `/setup access` for remote access. Give the operator the approval link and code privately. They can open the link on another device, match the eight-character code, sign in with ORCID and choose **Approve server**. Wait for **Host online**.
2. Use `/setup model` to choose a model provider. Select **Sign in with ORCID** to [approve a personal key for this installation](install.md#reuse-a-personal-key) where supported. This approval is separate from remote access. If a key is already in your SSH shell, setup offers to save it for the background service.
3. Use `/setup search` to choose a web search provider.

If your first message needs a model, Belltower opens setup and keeps the draft. Press Return again when you are ready to send.

## 3. Connect from a Mac or browser

Sign in to the Belltower Mac app with the approving ORCID. Open **Workspace**, select the online host by name and open its personal workspace. A chat created from the CLI is private to its owner and appears in that workspace. The browser also supports the workspace link printed by `belltower host`. Another account needs an invitation to a specific workspace.

To test together, create a workspace-visible chat and invite the collaborator from **Members**. Open the invitation with their own ORCID and exchange a message. For shared tool or file access, choose a containerized workspace. Provider credentials are managed on the host.

## Service controls

| To | Run on the server |
| --- | --- |
| Inspect the private server, remote connection and containers | `belltower service status` |
| Connect to OpenSci or repeat an expired approval | `belltower host` |
| Turn off remote access and keep working locally | `belltower host stop` |
| Stop or start the private server | `belltower service stop` or `belltower service start` |

On systemd hosts, check `loginctl show-user "$(id -un)" -p Linger` if the host disappears after logout. An administrator can enable lingering for an always-on host. [Installation guide](install.md#host-on-a-linux-server)
