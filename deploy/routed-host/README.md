# Routed workspaces

A guest signs in at the router's HTTPS address. The workspace owner's computer connects out to that same address. Its gateway checks invitations and chat membership and runs Belltower and Docker locally. All hosts share the router's DNS record and ORCID callback.

## Connect a host

For a Mac, open the [Belltower desktop app](../desktop/README.md) and choose **Start hosting**. The app registers this computer through ORCID and connects outbound. The following commands support a manually enrolled host.

Install the [team host prerequisites](../reference-host/README.md), build the Belltower binaries and workspace image, and choose a private state directory. Run from the repository root with Python 3.11 or later and the reference host's Python dependencies.

```sh
python3 deploy/routed-host/host.py enroll --state "$HOME/.belltower-host"
```

Give the resulting pair of hashes to the router operator for enrollment. Keep the state directory on the host. Its identity directory contains the private key and enrollment credential. With Docker running, start the connector and leave it running while collaborators use the workspace.

```sh
python3 deploy/routed-host/host.py serve --state "$HOME/.belltower-host" \
  --origin https://opensci.chat --owner YOUR-ORCID-ID \
  --server target/debug/bt-server --image belltower-workspace --connection openrouter
```

Open the printed link and sign in as the owner. Use **Workspace → Invite** and give the resulting link to a collaborator privately. They sign in with their own ORCID and accept the invitation. After joining, they can bookmark their chat and reconnect with the same account. Model and search keys are managed on the host in Settings.

## Run a router

Build the browser client using Go and the pinned module dependency. Put the output beside the router code.

```sh
deploy/routed-host/build-browser "$PWD/deploy/routed-host/build"
```

Set `BT_ROUTE_CONFIG` to the path of a private JSON file with `origin`, `environment` (`production` or `sandbox`), the ORCID application's `client_id` and `client_secret`, and a `hosts` object containing the enrolled hash pairs. Register `<origin>/auth/callback` with ORCID. Start `python3 deploy/routed-host/router.py` behind HTTPS. The default listener is `127.0.0.1:7426`. The router needs its own code, the built browser client, and the workspace UI assets.

To allow self-service desktop hosting, set `host_registry` to a persistent, private SQLite file writable by the router and install OpenSSL. `hosts` can be empty. To let an existing manually enrolled host move into the app, map its fingerprint to its verified owner ORCID in an optional `host_owners` object. Keep the same router origin and registry volume across upgrades.

An existing hosted installation can use the [Apache routing rules](apache.conf) in its HTTPS virtual host. Keep OAuth query strings out of access logs. The router keeps sign-in sessions in memory. Restarting it requires a fresh browser sign-in and hosts reconnect automatically.

The invite URL pins the host's certificate. Standard TLS 1.3 protects the workspace traffic between the guest's browser and the host, inside the relay connection. The router authenticates the ORCID identity and supplies the browser client. It sees connection metadata. Files, session journals and workspace credentials belong to the host. See the [trust boundaries and reconnect test](../../docs/planning/routed-workspaces.md).
