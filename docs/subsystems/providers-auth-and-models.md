# Providers, Auth, and Models

This document covers:

- `bt-providers`
- `bt-auth`
- `bt-models`
- the provider/model/auth parts of `belltower`

The closest `pi` analogue is `@mariozechner/pi-ai`, while Hermes provides the best operator UX patterns for setup, login, and model selection.

## Purpose

`belltower run --reasoning-effort medium` pins the effort for a session.
API clients can set the same optional `execution.reasoning_effort` on session
creation. The runtime applies it to each model request, including follow-up
calls after tools. Unsupported pins fail explicitly. Without a pin the normal
provider defaults apply.

This layer makes Belltower actually usable with real model backends.

It is responsible for:

- provider execution and validation
- credential storage and resolution
- local model/backend discovery
- truthful capability reporting in launcher and TUI surfaces

## Provider Model

A provider supplies an ID, a connection probe, a streaming completion and
optionally a model inventory. Implementations normalize disclosed reasoning,
assistant text, tool calls and usage. OpenRouter's terminal stream or generation
receipt supplies its account charge. An installation can also set decimal rates
for a connection and model. The runtime records the rate with the request and
the session store derives totals from the trace. The shared pricing catalog
supplies estimates when measured usage is available.

On a direct OpenAI connection the adapter selects the wire protocol for the
model. GPT-5 and GPT-6 reasoning models use Responses for the entire turn,
including calls with no tools. A named reasoning effort and the output-token
limit apply to each tool round. Belltower reconstructs the input from its own
transcript, including matching call IDs and any same-model encrypted reasoning
items. Transport requests, response bytes, and reported usage use the normal
session evidence path. OpenAI-compatible servers keep their own protocol.
A gateway that implements the OpenAI Responses contract can opt in with
`provider = "openai"` and its own base URL.

The session records each tool proposal separately. When a response requests
several tools, the OpenAI-compatible adapter sends those proposals back in
one assistant `tool_calls` array followed by the corresponding tool results.

Web search and fetch use their own adapters and credentials. A chat can use
them through any model connection. [Web retrieval providers](tools-context-and-approvals.md#web-retrieval-providers)

OpenRouter uses the compatible HTTP adapter with `OPENROUTER_API_KEY`. The
published DeepSeek V3.2 profile uses this adapter. Signed and encrypted details are retained
in the raw evidence. [OpenRouter reasoning contract](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens)

OpenRouter chooses the serving endpoint by default and applies the model's reasoning defaults.
An explicit thinking setting requests the chosen effort, token budget, or disabled
state. An assistant answer or tool call may arrive with reasoning text, a
provider-written summary, encrypted details, or no reasoning. All four are valid.
The live and offline chat label summaries. Token usage alone supplies no text.

The OpenRouter picker compares prices, latency, limits, modality and reasoning
for models and their serving routes. Prices are in USD per million tokens. Model rows show the range of
provider prices and median times to first token over the previous 30 minutes.
Equal bounds display as one value. Max In is the context window shared by input
and output. Max Out is the completion limit. A model row shows the largest
listed route limit in each column. Different routes may supply the two maxima.
A dash means the catalog omitted the measurement. OpenRouter requires
authentication for latency statistics. A single model catalog quote is labeled
“listed” until provider ranges are available. The browser loads visible models
first. Sorting by a range compares all matching models, lowest minimum first
or highest maximum first. The server caches route lookups for five minutes.

Reasoning is **Yes** for a model when at least one sampled provider returned
reasoning text. **No** means every sampled provider had a conclusive result
and none returned text. A dash means the evidence is missing or inconclusive.
Selecting a model shows **Raw**, **Summary**, or **None** for each named
provider. A mixed observation shows both outcomes. Cell descriptions include
the audit context and separately identify any provider-advertised controls.
The December 1–3, 2026 audit covered 926 model and named-provider pairs. Each
observation applies to the named provider and may span several catalog routes.
The shipped observations work offline and do not influence routing. To update
them, run `python3 scripts/import_reasoning_audit.py /path/to/model-providers.csv
--through YYYY-MM-DD` on one line and write the result to
`crates/bt-providers/data/openrouter-reasoning.json`. The importer checks the
table's SHA-256 against the adjacent audit manifest.

**Data retention** describes the policy advertised for an inference route.
OpenRouter names three tiers. **ZDR** means no routine storage after processing.
**Safety retention** permits storage for abuse prevention. Both tiers exclude
training. **Retention and training** permits storage and may permit training
under the endpoint's terms. **Unknown** means Belltower has no verified tier
for that exact model and route. **Automatic** shows **Depends on route**.

The OpenRouter adapter matches the public retention feed by model ID and
endpoint tag, including the tier suffix. A listed route with an explicit
`safety_retention: false` has ZDR. A true value identifies safety retention.
The feed supplies neither retention periods nor affirmative classifications
of its unlisted routes. Those routes show Unknown. Each observation carries
its source and UTC check time. The public feed is shared across model lookups.
If it is unavailable, the model picker and inference remain usable.
Selecting a route records the advertised policy with the chat settings.
Actual serving providers come from completion responses. Enforcement follows
the OpenRouter account, key, and request settings. [Data policy tiers](https://openrouter.ai/docs/guides/features/zdr#data-policy-tiers) · [Public route feed](https://openrouter.ai/api/v1/endpoints/zdr)

**Automatic** sends the selected model ID to OpenRouter. A floating alias follows
its current target on each request. When OpenRouter publishes an `alias_target.slug`,
the picker lists that model's endpoints. Choosing one pins the displayed target
model and exact endpoint tag with fallbacks disabled. An alias without a published
target uses its own endpoint list.
The choice is saved with the chat's model settings. Queued work uses its admitted
settings revision. A model or connection change starts with automatic routing.
The raw request records the routing instruction. The optional `serving_provider`
on `completion.finished` comes from the gateway response and can also be present
on automatically routed calls. When the response identifies its model, the same
event records `gen_ai.response.model`. The chat and offline viewer use this value
to label the answer.
[OpenRouter endpoint catalog](https://openrouter.ai/docs/api/api-reference/endpoints/list-all-endpoints-for-a-model) · [OpenRouter reasoning contract](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens)

In December 2026 checks, `amazon/ergo-1.0` through Bedrock returned a summary
and encrypted reasoning. The same model through `morph/fp4` returned typed
text on both the tool request and follow-up in a small test. Gemini Hydrogen
supplied text for the first call of a pilot turn and only a signature for the
next. Explicit high effort still produced encrypted-only tool calls in separate
Gemini tests. These observations describe individual calls and routes.

When the same OpenRouter model and routing choice continue after a tool call,
the adapter sends back its original typed reasoning blocks, including signatures.
Switching either preserves conversation text and tool results and drops those
backend-specific blocks from the outgoing history. A normal stop still needs an answer, refusal, structured
result, or tool action. Interrupted streams and upstream failures retain their
original error and evidence.

Native Codex/ChatGPT and Claude Code sessions are capture sources for
`bt-record`. They are excluded from the runtime provider factory.

A tool batch needs a usable call ID and tool name for every call. If a streaming response lacks either or signals tool use without a call, reject the batch before execution and retain the raw evidence. Anthropic’s initial output count is provisional. The final usage update replaces it. A textless refusal remains visible on reload without revealing internal provider fields.

## Provider limits and recovery

The native streaming adapters share a controller-owned table keyed by connection, model and endpoint. The host account owns the connection. Keys and prompts stay out of this table. An explicit temporary HTTP 429 or a recognized overload refusal can delay every caller using the same route. Honor the longest valid server wait. A known transient code without timing information uses 2, 4 and 8 seconds plus jitter. Permanent quota, billing, authorization and input failures stop. An interruption or malformed response after acceptance also stops.

| What the provider reports | What Belltower does |
| --- | --- |
| HTTP 401 or a 401 inside a Chat Completions stream | Record `provider_authentication` and stop. Name an expired key only when the provider confirms it. The host owner can open **Manage API keys** from the chat. The response stays in the trace. Human messages already recorded in the chat remain visible. |
| Rate limit or overload | Wait on this model route, then retry. This includes `model_at_capacity` and OpenRouter HTTP 429 with matching code and `limit_source = upstream_provider_shared_pool`, even without a wait header. A generic HTTP 503 needs a matching structured error code and a valid [Retry-After](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3). Routing or policy refusals and a provider veto (`x-should-retry: false`) prevent resending. |
| Stream accepted, then failed | Stop without resending. For a Chat Completions stream with a structured error, show the numeric failure status when available. Keep the provider's original message in the recorded evidence. |
| Credits reserved by other requests | Wait across models on this connection. Only [OpenRouter](https://openrouter.ai/docs/api_reference/limits) HTTP 402 with `in_flight_budget_exhausted`, `openrouter_in_flight_budget` and a positive `Retry-After` authorizes a retry. |
| Insufficient credit or spending limit | Stop and show the relevant action. For `openrouter_key_limit`, identify the OpenRouter API key limit without displaying account spending in chat. This also covers [OpenAI](https://developers.openai.com/api/docs/guides/error-codes) quota and spend codes and [Claude](https://platform.claude.com/docs/en/api/errors) billing errors or `error.details.error_code = enforced_spend_limit_reached`, even on HTTP 429. Unknown 402 responses prompt a billing check. |

The first real caller probes the route after the deadline. Other waiting callers follow in order, spaced by 200 ms after acceptance. Each completion has up to three retries and 180 seconds of cumulative waiting within its task budget. Cancellation drops the waiter. The host never changes endpoints or resends a tool to recover a model call.

## Auth Model

Connections declare credential sources. The server resolves credentials and
owns authenticated provider requests. Launcher, status and TUI consume the
same readiness inspection. A successful inventory probe establishes endpoint
availability. Each inspection shares its catalog result across readiness and model
selection. An explicit refresh resolves credentials again. When a compatible
gateway denies catalog access, a configured model can be tried without
claiming its inference permissions have been verified. The session captures the evidence supplied on each completion.

OpenSci verifies the ORCID identity before live use. Client settings and chat history belong to an issuer and subject. The Mac and Windows clients use the operating system credential store for the native session. Linux stores the session in an owner-only volatile file and requires fresh sign-in after reboot.

For supported HTTPS providers, `bt-auth::vault` requests the current revision from the encrypted OpenSci account vault. Signed-in installations of the owner can use the key by default for the exact model or search target. [Account key matching](../development/auth-storage.md#personal-account-keys) includes the configured ID, provider profile and HTTPS endpoint. Settings and readiness use metadata. Actual requests can expose the key to the trusted controller and provider. The controller keeps it outside worker environments and the journal. The admitted model route stays fixed across a turn. Each new completion and authenticated web call resolves its credentials again, including calls after tool use. Direct HTTP fetch needs no provider key. Removing the saved key clears grants for that target. Disconnecting a single grant leaves other installations connected.

Provider OAuth, local backends and references to environment variables or credential commands remain separate. `belltower login` authorizes OpenSci, `belltower provider connect` chooses model credentials and `belltower web connect` chooses search credentials.

The Mac app's private server lists Keychain accounts using attributes.
Background provider checks, host switches and sign-in cannot ask for
Keychain consent. A locked key keeps its provider selected. Sending a message
requests model access before creating the chat or dispatching a reply.
Denying access leaves the draft intact. Search is optional and has its own
**Enable** control. A one-time grant lasts only for that item in
the current private server process. Replacing or removing it invalidates
the grant. The CLI retains its normal interactive access.

**Settings → API keys** lists both model and search credentials. The owner can disconnect and reconnect a target per installation. A private Mac and its hosted controller have distinct installation identities. Guest accounts cannot administer the host’s keys.

**Add provider** registers an HTTPS OpenAI-compatible Chat Completions or Anthropic Messages gateway with a default model. The host uses the selected adapter for discovery, and accepts a manual model ID when listing is restricted. Only an explicit registration adds a connection. A saved key by itself still requires a matching configured target.

The account inventory projects public connection metadata into configuration and the running host’s catalog. A host pinned with `--connection` keeps that restriction. Built-ins and operator definitions take precedence. A registered provider can use only its matching account grant, even if a same-named local key exists. Key replacement preserves the provider and model. Removal withdraws the registration. The hosted client requests `/connections?refresh=true` after changes made by the separate credential command.

## Provider Validation

Every implemented provider should support:

- connection validation
- completion execution
- model inventory where the upstream supports it
- token/cost normalization where possible
- raw stream durability

This validation path must feed:

- `belltower doctor`
- `belltower status --probe`
- TUI `/status`
- setup-time readiness checks

Runtime session transitions must also reject unconfigured connection IDs before
creating a session or writing a settings revision. Dynamic readiness and model
availability remain provider/readiness concerns, but the configured connection
catalog is runtime truth for session state.

Remote status and model inventory use the same bounded catalog request. A
successful non-empty list can verify that a model is listed. For compatible
gateways that deny access to the list or do not serve a catalog route, a
configured model remains selectable with the catalog unavailable state. The
first user-initiated completion determines whether the gateway accepts it.
Authentication rejection, invalid catalog responses and connectivity failures
stay distinct. Readiness never sends a completion.

Important rule:

- readiness detail may stay human-readable, but the blocked/ready reason class must stay structured and centralized in `bt-readiness`
- when runtime model inventory is discoverable and non-empty, `bt-readiness` should surface configured-model unavailability centrally instead of leaving launcher or TUI surfaces to infer it
- readiness may use bounded or asynchronous probes for startup usability, but
  the runtime provider-construction gate is still authoritative for whether a
  turn can enter context preparation and provider execution

## Local Models

Local inference is a first-class part of Belltower's product boundary.

At minimum Belltower should detect:

- Ollama
- LM Studio
- llama.cpp-compatible servers

`bt-models` matches the local connection URL to the first configured
backend after ignoring the query, fragment, trailing slash, and a trailing
`/v1`. `bt-readiness` owns model selection against the observed inventory.
The launcher displays the choices and asks for a selection when appropriate.
A connection inventory uses one backend observation for its model list and
readiness result. The CLI's status and doctor commands share a fresh discovery
pass across their readiness, connection inventory, and local backend sections.
Model setup reuses the inventory shown during selection when checking the
selected model. Provider validation still checks the configured inference
endpoint, and model identity evidence is still observed at provider call time.

After a successful provider probe, `bt-readiness` reports whether the
matched backend exposes models and whether the configured default appears
among them. A local endpoint without a configured backend match uses the
provider probe alone. Setup keeps the default or accepts an explicit model
when discovery offers no choices. For remote providers, a successful
non-empty inventory may establish that the configured model is unavailable.

## Design Commitments

- provider support is centralized
- auth resolution is centralized
- local capability reporting is truthful
- provider catalog and pricing/context data stay data-driven
- curated connection model selectors and fallbacks stay small, explicit, and catalog-driven
- discovered models should come from the connection or backend at runtime, not manual registration
- connection-scoped model inventories should treat runtime discovery as canonical when discovery is available
- the configured default model may influence preference order, but it must not appear as discoverable inventory unless the backend actually exposed it
- persisted future-session defaults should only be accepted from the discoverable inventory when discovery is available
- user-defined custom connections remain the escape hatch for private or institutional endpoints

## Human Checkpoints

1. Configure `OPENROUTER_API_KEY` or start a local inference endpoint.
2. Choose a chat model with the capabilities the task uses.
3. `belltower doctor`
4. `belltower status --probe`
5. `belltower setup --connection local`
6. verify that local readiness changes when the configured model is not actually present

## Current Priorities

The next improvements for this layer are:

- shared auth-method and runtime-credential seams for the next non-key provider
- auth import/migration helpers
- deeper custom-endpoint discovery and guidance on top of the current `/status` / `/models` / `/doctor` surfaces
- more provider conformance coverage
- richer local model lifecycle actions beyond discovery, building on `/models`
- deeper `/use` guidance for blocked or misconfigured connections before send

## Native Kimi K3

The embedded `kimi` connection uses `provider = "kimi"`, model `kimi-k3`, and
`https://api.moonshot.ai/v1`. Credentials resolve through `MOONSHOT_API_KEY`,
`KIMI_API_KEY`, or the existing connection credential store. Connection names
may change without changing the provider's behavior. No external agent CLI is used.

The profile implements the [K3 contract](https://platform.kimi.ai/docs/guide/kimi-k3-quickstart)
checked on 2026-10-20: text, exposed `reasoning_content`, tool calling and tool-result
continuation, low/high/max effort (default max), `max_completion_tokens`, streamed usage,
and JSON-schema output without simultaneous tools. Unsupported effort, disabled thinking,
and separate thinking budgets fail explicitly. Fixed sampling fields are omitted from the
effective request; the logical request snapshot preserves what was requested. Images/video
and seeds are not implemented. Prices remain explicitly unknown pending verified cache/TTL
billing mappings. Kimi is fixture-tested; no live Kimi credential was available for this slice.

The adapter reconstructs assistant reasoning and tool-call messages before corresponding tool
results. The runtime commits assistant content before tools or another provider call. Raw
response bytes remain the authoritative record when normalized transcript representation
changes formatting (for example JSON tool arguments).

Native HTTP adapters share `transport.rs`: the request body is yielded for durable recording
before HTTP execution, then response status and exact received byte chunks before SSE decoding.
Malformed responses and HTTP error bodies therefore remain available. Auth headers are excluded.
OpenAI-compatible streams require both a finish reason and `[DONE]`; Anthropic requires
`message_stop`; Responses requires a completed/incomplete terminal response. EOF alone is failure.
Compatible backends are requested to include streamed usage. Missing usage is never a measured zero.

### Explicit Ollama execution profile

The native `ollama` provider profile uses the OpenAI-compatible transport with
Ollama's documented seed field. The built-in `ollama` connection points at
localhost:11434. Generic compatible endpoints do not inherit that capability.
Unsupported seed requests are rejected by provider/runtime validation; native
trials record the requested seed and explicitly omit it for unsupported profiles.
Local calls contribute a measured charge when the installation sets a rate.
Without one, the trace still counts each call. See
[Native evaluations](native-evaluations.md) for repeated seeded trials.
