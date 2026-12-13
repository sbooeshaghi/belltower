# Install a Belltower host on Linux

**Prompt for an agent with shell access**

> Install Belltower under my Linux account. Check the installation and show me the ORCID sign-in instructions. I will approve the device and choose which providers it may use. Check Docker availability before setting up isolated tools. Ask before enabling remote access or changing system settings.

## 1. Install on the server

```sh
curl -fsSL https://opensci.chat/install.sh | sh
"$HOME/.local/bin/belltower" service status
```

Use a regular SSH login. A fresh install verifies the release and leaves the private service stopped until sign-in. Chat works without Docker. Tools and files need a working engine and the verified Belltower worker. Prefer an existing rootless engine. Installing a system engine or changing Docker group membership can require an administrator. [Docker permissions](https://docs.docker.com/engine/install/linux-postinstall/)

For an unattended private install, use `sh -s -- --no-prompt`. To enable containers later with an existing engine, run `belltower service containers`. The service checks that it can access the engine that owns the workspace volumes.

## 2. Set up and open a chat

```sh
"$HOME/.local/bin/belltower"
```

Select **Sign in with ORCID**. Over SSH, open the link on a trusted device, compare the code and approve. For a separate sign-in step, run `belltower login --device-auth`. Keep codes and keys private.

1. Use `/setup model` to choose a provider and [approve a saved key for this installation](install.md#reuse-a-personal-key) or enter a new key.
2. Use `/setup search` to choose a web search provider.
3. To make the host available remotely, use `/host`. Approve that host with the same ORCID. Sign-in by itself keeps remote access off.

If your first message needs a model, Belltower opens setup and keeps the draft. Press Return again when you are ready to send.

## 3. Connect from a Mac or browser

In the Belltower Mac app, sign in with the approving ORCID. Open **New chat** and choose the host by name under the composer. Existing chats on that host appear alongside the chats on **This Mac**. You can also open the host link in a browser.

Use `/invite` on the host to invite another person, then include them in the chat through **Members**. Guests on the native host can exchange messages. For shared tools and files, invite them to a container. Provider credentials stay on the host.

## Service controls

| To | Run on the server |
| --- | --- |
| Inspect the private server, remote connection and containers | `belltower service status` |
| Connect to OpenSci or repeat an expired approval | `belltower host` |
| Turn off remote access and keep working locally | `belltower host stop` |
| Stop or start the private server | `belltower service stop` or `belltower service start` |

On systemd hosts, check `loginctl show-user "$(id -un)" -p Linger` if the host disappears after logout. An administrator can enable lingering for an always-on host. [Installation guide](install.md#host-on-a-linux-server)
