# MCP

This document covers the MCP subsystem:

- `bt-mcp`
- the MCP-facing parts of `bt-runtime`
- protocol/server/TUI surfaces that expose MCP state

The useful case-study lesson from both `pi` and Hermes is that MCP should be treated as a first-class subsystem, not an add-on bolted to a local tool registry.

## Purpose

MCP is Belltower's external tool extension boundary.

It should let Belltower:

- discover external tool servers
- manage their lifecycle
- surface their health and degraded state
- expose their tools through the same runtime path as built-in tools

## Supported Transport Modes

The stable target includes:

- stdio MCP servers
- streamable HTTP/SSE MCP servers

Important rule:

- transport differences should not leak into the rest of the harness more than necessary

## Runtime Model

MCP tools should be normalized into the same operational path as built-ins:

- same approval path
- same session events
- same export path
- same raw/structured telemetry expectations where applicable

This is crucial. If MCP becomes a parallel execution path, it will undermine the whole harness design.

The approval path includes the same durable request snapshot contract used for
built-in tools. When an MCP tool pauses for approval, Belltower stores the
request fingerprint, argument hash, redacted preview, tool metadata, initiator,
surface, and policy/registry evidence available at request time. The later
approval decision is recorded as a separate resolution. This keeps historical
MCP approvals inspectable even if the external server disappears, reloads with a
different schema, or changes its tool metadata.

The snapshot’s `registry_schema_hash` is a SHA-256 digest of the configured
server and discovered descriptor, including the original server and tool
names, destination, description and input schema. Only the digest enters
the fingerprint. Changing a destination, credential or descriptor invalidates
reuse. If the binding changes during approval, the resumed turn records an
error and the replacement receives no call. Dispatch also checks the live
descriptor while holding the session lock shared with reload. Each call
refreshes `tools/list` on that session before issuing `tools/call`. This
checks for changes even if a notification is still waiting on the transport.
An interrupted call with an unknown outcome is never retried automatically.

Simple names such as `mcp_fixture_echo_remote` stay readable. Names that
would lose information through normalization, truncation or an ambiguous
server boundary get a suffix derived from both original names. Duplicate
names in one inventory degrade that server.

The MCP server receives the tool’s complete argument object. For example,
a schema may require `call_id` as a record identifier. That value appears
in the approval preview and travels to the server. Belltower keeps the
provider’s tool call ID and the MCP JSON-RPC request ID separate.

## Degraded State Handling

MCP servers must have visible lifecycle state:

- configured
- discovered
- ready
- degraded

The operator should be able to see this in TUI, API, and inspection surfaces.

Current interpretation:

- `configured`: the server is known to the runtime but has not established a live session yet
- `discovered`: the transport/session is alive, but Belltower has not yet cached a tool inventory for the current runtime
- `ready`: Belltower has a live server and a cached discovered tool inventory
- `degraded`: the last MCP initialization, discovery, or call path failed and the reason is operator-visible

Each enabled server has up to five seconds for discovery, including transport
initialization and `tools/list`. Discovery runs across servers concurrently.
A server that times out appears as degraded and contributes no tools to that
discovery result. Healthy servers and built-in tools remain available. An
interrupted stdio exchange closes its transport and terminates the managed
child process. The next discovery request can reconnect and retry.

Configure the final HTTP endpoint directly. MCP rejects all 3xx responses
to keep credentials and tool arguments at the approved destination.

Calls have a 120-second deadline including the wait for the server. A
timeout after dispatch leaves the outcome unknown. Check the remote state
before retrying. Stdio frames, HTTP JSON responses and individual SSE
events have an 8 MiB limit. The HTTP reader ignores progress notifications
and completes when it receives the matching JSON-RPC response, even if
the server keeps the stream open.

The current operator/query surfaces are:

- TUI `/mcp` and `/doctor`
- API routes for coherent MCP inventory, servers, tools, and reload
- `inspect({ query: "mcp" })` through the normal inspection tool path

Important rule:

- clients should have one coherent MCP inventory path when they need servers and tools together, instead of racing separate server and tool endpoints and reconstructing truth locally

## Scope Boundary

Belltower v1 supports MCP as the domain-extension boundary.

It does not require:

- generalized plugin hosting
- a broader extension runtime beyond MCP/custom tools

Those are explicitly separate concerns.

## Human Checkpoints

1. configure a simple stdio MCP server
2. verify it appears through `/mcp`, `/doctor`, or `inspect({ query: "mcp" })`
3. call one MCP tool from a session
4. replay the resulting session/tool events
5. repeat with streamable HTTP/SSE MCP when that path is complete

## Current Priorities

- stronger catalogue ranking and MCP-heavy prompt exposure
- richer approval and timeout visibility on top of the current `/mcp` and inspection surfaces
