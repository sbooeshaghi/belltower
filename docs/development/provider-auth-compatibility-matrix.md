# Provider Auth Compatibility Matrix

Date: 2026-04-13

This document is the implementation gate for provider auth work.

Use it before adding:

- OAuth login flows
- subscription-backed auth
- auth import helpers
- provider/runtime support claims

Related docs:

- [`./auth-migration-and-imports.md`](./auth-migration-and-imports.md)
- [`./provider-integration-checklist.md`](./provider-integration-checklist.md)
- [`../subsystems/providers-auth-and-models.md`](../subsystems/providers-auth-and-models.md)
- [`../planning/target-implementation-goals.md`](../planning/target-implementation-goals.md)

## Rules

- Credential presence is not provider compatibility.
- Subscription-backed auth must not be overloaded into an API-key provider path.
- A provider/auth pair is only supportable when Belltower can:
  - store the credential in its own auth store
  - validate the connection through the real runtime path
  - list or otherwise truthfully report usable models
  - execute a real streamed completion
  - preserve raw output durability
- If any of those are missing, the auth path is not ready to ship.

## Runtime paths

| Connection | Credentials | Execution |
| --- | --- | --- |
| OpenRouter | OpenRouter API key | Compatible HTTP with optional reasoning settings |
| OpenAI API | OpenAI API key | Responses for GPT-5, GPT-6, o3-pro and codex-mini-latest. Chat Completions for legacy chat models. |
| Local compatible endpoint, Ollama | Usually none | Compatible HTTP with optional reasoning |
| Kimi | API key | Native K3 HTTP profile |
| Anthropic API | API key | Messages API with optional thinking |
| Codex and Claude Code subscription sessions | Managed by their native applications | Capture through `bt-record` |

The runtime and recorder preserve the reasoning each source discloses. A model can answer or call a tool without disclosing reasoning.

## Phase Gate Checklist

Before moving a provider/auth path from "unproven" to "supported", capture:

1. token source and refresh behavior
2. exact request headers and transport shape
3. model inventory behavior
4. streaming completion behavior
5. raw output durability behavior
6. operator-facing readiness states for:
   - missing auth
   - expired auth
   - refresh failure
   - entitlement mismatch
   - capability mismatch

If any item remains speculative, the path stays blocked.
