# Install a fresh Belltower host on Linux

The Linux server runs the workspace and keeps its files, provider keys, and session traces. It connects outbound to OpenSci. The owner and collaborators can use Belltower on their Macs or join from a browser.

**Give this to an agent with shell access to your Linux server**

> Install a new Belltower host under my Linux account using this guide. Check Docker as my user. Ask before installing system packages or granting Docker group access. When Belltower prints an OpenSci approval link and code, give them to me privately and leave the command running. I’ll approve it with my ORCID. Then verify the host is online and give me the workspace link for my Mac.

## 1. Install Belltower and choose Host

Use a regular SSH login on an x86-64 or arm64 Linux server. The installer uses curl, CA certificates and standard GNU/Linux utilities. It downloads the portable CLI and matching workspace runtime. Ubuntu 24.04 and Oracle Linux 9 are tested release targets.

Run the installer as the account that will host the workspace.

```sh
curl -fsSL https://opensci.chat/install.sh | sh
```

Choose **Host**. If Docker is missing, press **y** to install it and enable its service at boot, or **Enter** to leave only Belltower installed. On Ubuntu the installer uses the distribution's `docker.io` package. On Oracle Linux 9 it uses Docker's official RPM repository. Review DNF's transaction and match any new Docker signing key to the fingerprint printed in the terminal. On a managed server an administrator can provide Docker access for your hosting account. **Local chat** and **Finish** skip Docker setup. [Docker's Oracle Linux instructions](https://docs.docker.com/engine/install/oraclelinux/)

If the newly installed Docker socket denies access, the installer offers to add your account to the `docker` group. This grants root-level control of the server. With your approval, the installer starts Belltower as your user in the same SSH session. If your system requires a fresh login for the new group, it tells you to reconnect and run the command below. An existing working Docker engine, including rootless Docker, goes directly to host approval.

```sh
"$HOME/.local/bin/belltower" host
```

### Unattended installs and Docker access

For an unattended CLI install, pipe the installer to `sh -s -- --no-prompt`. Before running `belltower host`, check Docker from the same account. A server version means it is ready.

```sh
docker info --format 'Docker server {{.ServerVersion}}'
```

If an existing engine reports `permission denied`, check the selected Docker context. For a system engine, an administrator can approve `sudo usermod -aG docker "$(id -un)"` from the hosting account. Reconnect over SSH and repeat the check. For a missing engine, rerun the installer interactively and choose **Host**. [Docker permissions](https://docs.docker.com/engine/install/linux-postinstall/)

An administrator who manages packages separately can install the same Ubuntu engine with `sudo apt-get update`, `sudo apt-get install -y --no-remove docker.io`, and `sudo systemctl enable --now docker.service`.

The default host directory is `~/.belltower-host`. An existing host with a custom directory needs the same `--state` on each host command.

## 2. Approve on the Mac

1. The **owner** opens the approval URL from the Linux terminal, checks that the displayed code matches, signs in with their ORCID, and chooses **Approve server**.
2. Once the page says **Your workspace is ready**, choose **Open in Belltower** or **Continue in browser**. If the Mac app asks for ORCID, use the account that approved the server. The terminal also prints an HTTPS workspace link you can paste into **Join** in the app.
3. The **installing agent** runs the command below. Confirm the output says **Host is online.** and gives the same workspace link. The owner can now close SSH. Docker keeps the gateway running.

```bash
"$HOME/.local/bin/belltower" host status
```

If the setup terminal disconnects, use this status command to recover the current approval or workspace link. If approval expired, rerun the start command with the same state directory.

## 3. Invite the other Mac

In the workspace, the owner opens **⋯ → Invite to workspace → Copy invitation** and sends the single-use link privately. The collaborator opens it, chooses **Open in Belltower** or **Continue in browser**, signs in with their own ORCID, and chooses **Accept invitation**.

To check both Macs before adding a model key, choose **New chat → Everyone in this workspace**. Start a message with `@`, select the other person, and send “Can you see this?” Have them reply the same way. When you want a model to answer, the owner can add their OpenRouter key in **Settings → Model providers**.
