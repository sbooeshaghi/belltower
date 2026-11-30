# Agent submission alongside a trace

The consuming website or task workflow requires two separate pieces:

1. `task.bttrace`: the frozen evidence, produced by `bt-record pack`.
2. `submission.json`: the agent's natural-language summary, bound to the
   `snapshot_hash` in the pack receipt.

A submission is incomplete without a nonempty summary. The
[example schema](submission.schema.json) expresses that requirement. The local
viewer accepts older trace-only packages for inspection and clearly labels its
fallback as the last recorded assistant response. This does not count as a
separately submitted summary.

Give the agent an instruction such as:

> Before submitting, write a concise natural-language summary for a human who
> has not read your session. Explain the task, what you did, what you found or
> changed, how you checked the result, and any unresolved problems or limits.
> Distinguish claims you verified from assumptions. Include the frozen trace's
> snapshot hash in `submission.json`. Do not call the task complete until the
> summary and trace are both ready for submission.

```json
{
  "version": 1,
  "trace_snapshot_hash": "sha256:<64 lowercase hex characters from pack>",
  "summary": "I reviewed … My main findings were … I checked … The remaining limitations are …",
  "metadata": {}
}
```

The summary is agent-provided narrative, not verified trace evidence. The website
should validate the sidecar and its snapshot binding before accepting a
submission, then show the summary first with links into the inspectable trace.
It can retain or version the sidecar independently. Hash binding associates the
summary with evidence; it does not authenticate the summary's author or claims.

The optional `metadata` object is owned by the consuming application. A paper
review workflow can put its rubric reference, user confirmation, or other
submission fields there and impose its own schema and requirements. Those are
not recorder fields. Neither the native recorder nor its `.bttrace` package
knows what a paper, rubric, or confirmation means.

In the prototype viewer, choose **Load submission summary** after opening the
trace. The sidecar is read locally in the browser and is not added to the archive
or uploaded to the native server. It remains until the page is refreshed or
another trace is opened. The website adopting this prototype should persist
submission metadata in its own submission flow and apply its own styling.
