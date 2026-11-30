# Hugging Face trace compatibility

Reviewed 2026-10-30 against the official
[Agent Traces guidance](https://huggingface.co/docs/hub/agent-traces) and
[Session Traces Format](https://huggingface.co/docs/hub/session-traces-format).

## Supported path

Hugging Face documents native rendering of original Codex and Claude Code JSONL
sessions uploaded to a dataset or bucket. bt-record captures those bytes without
conversion and can recover them using `extract`, including after importing a
portable task. This is our compatibility path; `.bttrace` itself is our own ZIP
container, not a documented Hub viewer input.

```sh
bt-record --db received.sqlite import task.bttrace
bt-record --db received.sqlite list
bt-record --db received.sqlite extract SESSION_UUID --out session.jsonl
```

Extract each captured child separately as well. Keep the `.bttrace` as the
whole-task archive: its validated parent graph, snapshot identity, coverage and
capture-health fields are additional Belltower data. Do not assume another viewer
reconstructs the same task hierarchy or displays all unknown records.

## Review findings

| Area | Current bt-record behavior and limit |
| --- | --- |
| Source fidelity | Native JSONL is the evidence; normalization and UI labels are derived. Import/extract retains exact bytes. |
| Calls and results | IDs, arguments and results remain in the source. Our UI pairs only unique forward calls/results in one session and origin. |
| Child naming | Recorded task names or uniquely linked spawn descriptions label the UI. Names do not change native evidence or identity. |
| Incomplete captures | Partial and invalid bytes are retained, with capture health reported separately. Lossless extraction is not a guarantee that an external JSONL parser accepts a partial final line. |
| Scope | Only session logs are packaged. Files merely downloaded or referenced by the agent are not bundled. Content printed into a log remains part of that log. |
| Usage | Reported source usage is preserved; bt-record does not invent deduplicated token totals from overlapping/inherited records. |
| Privacy | Raw extraction is not redaction. `share --redact-secrets` creates a separate per-session derivative for common secret patterns, not a complete PII/private-code scrubber; it cannot currently combine with `--children`. |
| Hosted integration | No Hub uploader or live Hub renderer acceptance test. Local format compatibility is verified below; hosted behavior remains unverified. |

HF recommends reviewing/redacting before public publication or using private
storage. Our recorder stays local and makes no automatic publication decision.

## Custom harnesses

HF's STS format uses a session header and message envelopes, with optional
reasoning, model, timestamps and linked tool calls/results. It also documents Pi
format as an alternative. Our `task.json`/`inspect` output is **not** STS. The
standalone recorder currently attaches Codex/Claude source logs, so converting
these into STS adds no value to the supported export path. If we later export
Belltower's own harness sessions to HF, implement an explicit derived exporter
and verify hosted rendering; retain the original evidence and task manifest.

## Verification

The local acceptance run imported the frozen real Codex and Claude `.bttrace`
packages into fresh databases, extracted all six sessions, matched every byte
count and SHA-256 to the task manifest, parsed all complete JSONL records, and
checked the native harness envelopes. No trace was sent to Hugging Face.
Results: sibling research directory
`experiments/hf-review-20261030/extraction.json`.

The recorder suite separately exercises interruptions, malformed/partial evidence,
roundtrips, tamper rejection and redacted derivatives. Successful recovery of
malformed evidence is intentionally different from external viewer acceptance.
