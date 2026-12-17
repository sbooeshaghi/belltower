# Auth Storage

OpenSci sign-in establishes who can work. Provider credentials determine which services the controller can use. Signed-in installations of the same owner can use matching account keys by default. Disconnect a target to deny that installation access.

## Purpose

`bt-auth::account` serializes login and renewal per installation. The native client keeps an opaque session locator in the account directory. macOS and Windows use the OS credential store. Linux keeps the secret in a private, randomly named file in `/dev/shm` and requires a new login after that storage disappears. A disposable loopback issuer with a test CA uses the test directory on other platforms. Local provider storage settings never choose session storage.

`bt-auth::vault` resolves a connected account key before consulting local credential sources. Failure to fetch a connected key fails that lookup. An unavailable OpenSci vault never redirects a save to a local file.

## Local provider storage

These modes apply to credentials outside the account vault, including local endpoints, provider OAuth and environment references.

- `auto`
  - default mode when no explicit override is provided
- `file`
  - persist credentials in the managed auth store JSON file
- `keychain`
  - persist credentials in the OS keychain when the build includes the
    `keychain-backend` feature
- `ephemeral`
  - read credentials from environment variables only; writes and deletes fail
    closed

## Selection Rules

The first applicable local storage setting wins.

1. `belltower provider connect <id> --storage ...` or `belltower web connect <id> --storage ...`
2. `BELLTOWER_AUTH_STORE`
3. default `auto`

In `auto` mode, local credentials are checked in this order.

1. ephemeral environment variables for that connection, when present
2. keychain credential, when available
3. file-store credential as fallback

In `auto` mode, writes follow the available local store.

- writes go to keychain when available
- otherwise writes go to file storage
- auto mode does not silently migrate an existing file credential into keychain

When file storage is selected, including through automatic fallback,
`--api-key-command` stores the command and `--api-key-env` stores the variable
name. The file records the source type separately. Only older entries without
a source type use `!` to identify a command. The controller caches command
results for its process lifetime. Restart it after rotating the underlying key.
Use `--storage file` explicitly when the credential must remain a reference
on a machine with a keychain. Keychain storage saves the resolved value.

If a previous CLI saved an unusable command reference, repeat
`belltower provider connect <id> --storage file --api-key-command '<command>'`
with the corrected CLI, then run `belltower credentials test model <id>`.
Use a trusted command that prints only the key. Keep the key itself out of
the command line. A matching connected OpenSci key takes precedence over local
references.

## Operator Truth

- `belltower doctor`
  - reports the configured auth-storage summary at the top level
  - reports the resolved auth source per connection, including tried backend
    order when auto mode is involved
- `belltower status`
  - reports the same canonical auth-storage summary and per-connection source
    truth

Use `belltower credentials list` to distinguish an connected account key from local and external sources. Signed-out diagnostics only report basic availability.

## Installation Settings contract

A trusted installation administrator can list, set, test and remove the
installation’s model and search API keys. The native launcher and Settings use the
`bt-readiness` administrator interface. Model IDs come from supported API-key connections. Enabled search
backends use their existing `web:<id>` entries. The selected model and search backend are independent installation settings.

The machine interface accepts a literal key via standard input only. Its
responses expose the effective credential's presence and source class and
whether a managed entry exists, including when environment credentials take
precedence. Provider tests use a bounded authenticated request to the selected
connection and discard provider response content. Key operations belong to
the installation control plane and never produce session or agent tool events.

Run `belltower credentials list` for the configured API-key connections.
The `status`, `set`, `allow`, `disconnect`, `test` and `remove` verbs take `model <id>` or
`search <id>`. Successful commands write JSON metadata to standard output.
`stored` identifies removable entries, `configured` identifies an effective
API key, and `source` describes the effective credential as `opensci`, `stored` or
`external`. A disconnected target can still appear in the account inventory.
An external fallback can remain after disconnection. `test` adds `tested: true`
on success and reports a fixed error message on failure.

OpenRouter uses its authenticated `GET /key` endpoint. Other model connections
test whether their model inventory denies anonymous access and accepts the key.
A public model inventory yields an unsupported test result. Search tests run
one search on the chosen backend and can consume provider quota.

The managed file store serializes writers with a sibling lock, then replaces
the store atomically. On Unix the new store has mode 0600. Keychain writers
share an OS-account lock for updates to the credential index.

## Personal account keys

Sign in with ORCID before changing credentials. OpenSci stores saved API keys encrypted under the issuer, subject, provider kind, configured ID, provider profile and HTTPS endpoint. Inventory requests return only descriptors and authorization state. Local model endpoints, OAuth credentials and environment references stay outside the vault.

On a second installation, sign in with the same account and choose the configured provider in `/setup`. Belltower uses its matching saved key automatically. Changing the endpoint or adapter changes the target. A disconnected target stays disconnected on that installation until you run, for example, `belltower credentials allow search exa`.

The controller requests the current secret for execution. After rotation the next resolution receives the replacement key. Use `belltower credentials disconnect search exa` to revoke access for that installation. Removing the account key stops retrieval everywhere. Revoke a compromised key with its provider as well. OpenSci and the authorized controller can read the key during use. Shared chats use the host’s configured services.
