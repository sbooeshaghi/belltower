# Shared research chat

The journal owns model calls, messages, timing and usage. The browser reads those records. The reference host owns membership, chat visibility and workspace resources.

| Work item | Observation | Acceptance check |
| --- | --- | --- |
| Export a long chat | The reference host stages uncompressed evidence in a 128 MiB temporary filesystem. | Export to private disk-backed staging. Verify the package including child sessions. |
| Context summary budget | A capped maintenance call produces a provider error and a second fallback notice while the research turn continues. | Reserve output for the summary, preserve the provider finish reason and record the digest fallback once. |
| Model identity and delegation | Streaming replies lack a call label. Maintenance and answer calls share a turn. Agent spawns can supply model overrides and lose a pinned endpoint. | Attribute the answer to its own call. Agent-created reviewers inherit the parent's model and route. |
| Stop | The native cancellation operation already exists. The web composer has no stop control. | Stop the selected active session, including from a second client. Keep the draft and any committed evidence. |
| Chat navigation and deletion | Root chats are listed oldest first. Hosted membership and chat registration have no removal operation. | Order by last activity. Check ownership, scope and the effect on shared files before removing a chat or workspace. |
| Math | The shared prose renderer displays TeX delimiters verbatim. | Render inline and display math in chat and the offline viewer. Preserve code, ordinary prices and the original text. |
| Model picker | Catalog rows have fixed ordering. Endpoint limits are available but hidden. | Sort visible columns, show comparable input/output price ranges, display published endpoint differences and distinguish missing prices from zero. |
| Usage | The journal has call-level usage, cost and latency. The chat has no overview. | Display token use, recorded cost, elapsed time, latency and model names with honest coverage on partial history. |
| Message search | Filtering removes surrounding conversation. Searching older history has no navigation or progress cue. | Find an earlier message, highlight matches and jump to its position in the conversation. |

Use disposable chats for lifecycle tests. Private scientific chats and exported evidence stay outside the repository.

### Call charges and model selection

Record a provider's USD charge once on the existing completion-finished event using the OpenInference total-cost attribute. A reported zero is a charge. Use the existing catalog estimate only when the provider omits its charge. Session usage, budgets and export consumers share the same precedence. Reading an old snapshot must preserve its bytes.

The model picker compares listed input and output prices and recent median time to first token across the model's serving routes. Load route details on demand and reuse them. Reasoning labels describe a dated observation for an exact model and named provider. Keep advertised controls, observed disclosures and the evidence in an individual session distinct. An untested model or provider remains unknown.

## Verification

In two independent Chrome clients connected to a native server, a participant switched models and another stopped the next turn during streaming. The first reply kept its original model. The second displayed the new model as it streamed. A deterministic provider reported 15 tokens for the completed call. The browser found two matching messages from before its initial history page and preserved the surrounding conversation. A fresh offline viewer read the exported archive, displayed both names and typeset the recorded fraction without external assets.

The hosted lifecycle tests use disposable workspaces. Deleting a chat removes access to its thread and children while keeping the journal and shared files. Workspace deletion revokes membership and invitations and removes the controller, container, files and journal. Interrupted cleanup is retried. The case reported by the two researchers was inspected in the signed-in chat. Offline verification of that specific archive requires a successful server export.
