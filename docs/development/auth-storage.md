# Auth Storage

This document defines the current auth-storage seam for Belltower launcher and
readiness flows.

## Purpose

The auth-storage policy lives in `bt-auth`. Launcher, readiness, and provider
flows consume that policy; they do not reconstruct backend precedence locally.

## Storage Modes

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

Explicit selection precedence:

1. `belltower login --storage ...`
2. `BELLTOWER_AUTH_STORE`
3. default `auto`

`auto` resolution precedence for a given connection:

1. ephemeral environment variables for that connection, when present
2. keychain credential, when available
3. file-store credential as fallback

`auto` write behavior:

- writes go to keychain when available
- otherwise writes go to file storage
- auto mode does not silently migrate an existing file credential into keychain

## Operator Truth

- `belltower doctor`
  - reports the configured auth-storage summary at the top level
  - reports the resolved auth source per connection, including tried backend
    order when auto mode is involved
- `belltower status`
  - reports the same canonical auth-storage summary and per-connection source
    truth

These surfaces are the operator contract. They should describe the actual
backend used to resolve a credential, not a launcher guess and not a hardcoded
file path.

## Installation Settings contract

A trusted installation administrator can list, set, test and remove the
installation's model and search API keys. The native launcher and standalone Settings call the shared
`bt-readiness` administrator interface. It selects the same configured store and credential IDs as login
and logout. Model IDs come from supported API-key connections. Enabled search
backends use their existing `web:<id>` entries. The selected model and search backend are independent installation settings.

The machine interface accepts a literal key via standard input only. Its
responses expose the effective credential's presence and source class and
whether a managed entry exists, including when environment credentials take
precedence. Provider tests use a bounded authenticated request to the selected
connection and discard provider response content. Key operations belong to
the installation control plane and never produce session or agent tool events.

Run `belltower credentials list` for the configured API-key connections.
The `status`, `set`, `test`, and `remove` verbs take `model <id>` or
`search <id>`. Successful commands write JSON metadata to standard output.
`stored` identifies removable entries, `configured` identifies an effective
API key, and `source` describes the effective credential as `stored` or
`external`. After removal, a configured external fallback can remain active.
`writable` reflects the selected storage mode. `test` adds `tested: true`
on success and reports a fixed error message on failure.

OpenRouter uses its authenticated `GET /key` endpoint. Other model connections
test whether their model inventory denies anonymous access and accepts the key.
A public model inventory yields an unsupported test result. Search tests run
one search on the chosen backend and can consume provider quota.

The managed file store serializes writers with a sibling lock, then replaces
the store atomically. On Unix the new store has mode 0600. Keychain writers
share an OS-account lock for updates to the credential index.

## Personal account keys

An ORCID sign-in identifies the owner of an optional OpenSci model or search key. The router stores each literal encrypted under that issuer and subject, provider kind, configured ID, provider profile and HTTPS endpoint. The account inventory exposes only those descriptors. A user saves a literal on the account page explicitly. Existing installation credentials, environment references and OAuth tokens stay in their existing stores.

`belltower credentials use-account model <id>` and `search <id>` display a one-time approval link. The installation holds the private verifier. The account owner verifies the displayed code and approves that specific key. An enrolled host can also redeem an owner-issued grant for its own fingerprint using its enrollment credential. The gateway checks its authenticated installation administrator and its native provider descriptor before installing a copy. Grants are single-use, expire within five minutes for a CLI or 90 seconds for a host, and become unusable when the issuing login ends or the saved key changes.

The installed entry records the account and pins the provider profile and endpoint. Updates to the endpoint require a new approval. Ordinary local key selection and store precedence apply, including external overrides. Rotation or removal from the account affects future imports. An installed copy can be replaced or removed independently through the normal credential controls. Shared workspaces use the host’s effective key for all participants.
