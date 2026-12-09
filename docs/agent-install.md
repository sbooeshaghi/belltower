# Install a fresh Belltower host on Ubuntu

The Ubuntu server runs the workspace and keeps its files, provider keys, and session traces. It connects outbound to OpenSci. The owner and collaborators can use Belltower on their Macs or join from a browser.

**Give this to an agent with shell access to your Ubuntu server**

> Install a new Belltower host under my Linux account using this guide. When the server prints an OpenSci approval link and code, send them to me privately and leave the command running. I’ll approve it with my ORCID. Then verify the host is online and give me the workspace link for my Mac.

## 1. Prepare Ubuntu

Use a regular SSH login on Ubuntu 24.04 LTS (amd64 or arm64). The binary installer uses curl, CA certificates and standard Ubuntu utilities. It downloads the CLI and the matching workspace runtime.

Check Docker **as the account that will run Belltower**. If this prints a server version, go straight to step 2. An existing local rootless engine works too.

```bash
docker info --format 'Docker server {{.ServerVersion}}'
```

On a bare server without Docker, install and start the system engine.

```bash
sudo apt-get update
sudo apt-get install -y docker.io
sudo systemctl enable --now docker
```

If the system engine reports `permission denied`, an administrator can grant the hosting account access. The `docker` group gives its members root-level control of the server. From the hosting account, run the command below, reconnect over SSH, and repeat the Docker check. [Docker permissions](https://docs.docker.com/engine/install/linux-postinstall/)

```bash
sudo usermod -aG docker "$(id -un)"
```

## 2. Install and start the host

Run this command on Ubuntu. Select **Host** to connect from your Mac or **Local chat** to work in the terminal without OpenSci.

```sh
curl -fsSL https://opensci.chat/install.sh | sh
```

An agent can pipe the installer to `sh -s -- --no-prompt`, then start hosting explicitly. The default identity and journals live in `~/.belltower-host`. An existing host with a custom directory needs the same `--state` on each host command.

```bash
"$HOME/.local/bin/belltower" host
```

## 3. Approve on the Mac

1. The **owner** opens the approval URL from the Ubuntu terminal, checks that the displayed code matches, signs in with their ORCID, and chooses **Approve server**.
2. Once the page says **Your workspace is ready**, choose **Open in Belltower** or **Continue in browser**. If the Mac app asks for ORCID, use the account that approved the server. The terminal also prints an HTTPS workspace link you can paste into **Join** in the app.
3. The **installing agent** runs the command below. Confirm the output says **Host is online.** and gives the same workspace link. The owner can now close SSH. Docker keeps the gateway running.

```bash
"$HOME/.local/bin/belltower" host status
```

If the setup terminal disconnects, use this status command to recover the current approval or workspace link. If approval expired, rerun the start command with the same state directory.

## 4. Invite the other Mac

In the workspace, the owner opens **⋯ → Invite to workspace → Copy invitation** and sends the single-use link privately. The collaborator opens it, chooses **Open in Belltower** or **Continue in browser**, signs in with their own ORCID, and chooses **Accept invitation**.

To check both Macs before adding a model key, choose **New chat → Everyone in this workspace**. Start a message with `@`, select the other person, and send “Can you see this?” Have them reply the same way. When you want a model to answer, the owner can add their OpenRouter key in **Settings → Model providers**.
