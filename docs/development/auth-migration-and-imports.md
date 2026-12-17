# Auth Migration and Import Strategy

Belltower needs a first-class auth subsystem, but it must remain honest about what credentials mean.

Related docs:

- [`../subsystems/providers-auth-and-models.md`](../subsystems/providers-auth-and-models.md)
- [`../planning/target-implementation-goals.md`](../planning/target-implementation-goals.md)
- [`./auth-storage.md`](./auth-storage.md)
- [`./provider-auth-compatibility-matrix.md`](./provider-auth-compatibility-matrix.md)
- [`../../AGENTS.md`](../../AGENTS.md)

## 1. Current credential boundaries

Use `belltower provider connect <connection>` for a supported API-key
connection. Belltower checks provider support before asking for a key or
executing a credential command. A private local model needs no provider key.

`bt-auth` resolves literal keys, environment references and command references
through the configured credential store. It can also store bearer tokens with
refresh secrets and account metadata. Only adapters that accept bearer
credentials can use them. Storage alone does not imply automatic token renewal.

`belltower login --device-auth` signs in to OpenSci. Codex and Claude Code
manage their own subscription credentials. To capture a session from either
application, use `bt-record`. See the [provider compatibility matrix](./provider-auth-compatibility-matrix.md).

## 2. What We Can Import Safely

Import is only safe when the external credential semantics actually match the Belltower provider semantics.

Safe or likely-safe categories:

- previous Belltower auth store formats
- API keys stored in shell env vars
- API keys exposed by password managers or shell commands
- provider-native API keys stored in external config files, if the file format and meaning are stable

These imports still need validation before Belltower should claim readiness.

## 3. What We Must Not Misrepresent

Do not import or advertise external auth data as a usable Belltower credential when:

- it is for a different product surface
- it is subscription-backed rather than API-billed
- it is scoped to a managed runtime with different permissions
- it only works through a separate CLI or app-server

Examples of risky categories:

- ChatGPT or Codex subscription tokens treated as generic OpenAI API keys
- Claude Code auth treated as Anthropic API billing auth
- Google Cloud local auth treated as a valid Vertex model auth path unless the actual provider implementation supports that exact path

## 4. Future Subscription-Backed Auth

If Belltower later supports subscription-backed or OAuth-backed providers, the rule is:

- create a distinct provider or auth strategy
- store refreshable credentials in Belltower's auth store
- document the runtime boundary clearly
- do not overload existing API-key providers with different semantics

## 5. Required Import Behavior

Any auth import path should:

1. detect candidate sources
2. explain what source was found
3. explain what will be imported
4. persist into Belltower's own auth store
5. validate the credential after import
6. report the actual usable state in `belltower doctor` and `belltower status`

Import alone is not success. Successful validation is success.

## 6. Human Acceptance Tests

For every new import path:

1. import a credential
2. run `belltower doctor`
3. run `belltower status --probe`
4. use the provider in a real session
5. remove the credential and verify the provider returns to `missing auth` or equivalent

The operator output must stay truthful before, during, and after the import.
