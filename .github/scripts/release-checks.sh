#!/usr/bin/env bash
# Reuse only the two trusted main-push workflows for this exact source revision.
set -euo pipefail
mode=$1
sha=$2
shift 2
[[ $sha =~ ^[0-9a-f]{40}$ ]] || { echo "Expected a full commit SHA" >&2; exit 2; }
for workflow in ci team-installation; do
  if [[ $mode == find ]]; then
    # A standalone tag (or an unavailable lookup) runs the reusable suite locally in Actions.
    run=$(gh run list --repo "$GITHUB_REPOSITORY" --workflow "$workflow.yml" \
      --branch main --event push --commit "$sha" --limit 1 --json databaseId,status,conclusion \
      --jq '.[0] | select(. != null and (.status != "completed" or .conclusion == "success")) | .databaseId') || run=
    printf '%s=%s\n' "${workflow//-/_}" "$run" >> "$GITHUB_OUTPUT"
  elif [[ $mode == verify ]]; then
    run=$1
    shift
    [[ -n $run ]] || continue
    [[ $run =~ ^[0-9]+$ ]] || { echo "Invalid workflow run ID" >&2; exit 2; }
    echo "Checking https://github.com/$GITHUB_REPOSITORY/actions/runs/$run"
    while true; do
      receipt=$(gh api "repos/$GITHUB_REPOSITORY/actions/runs/$run" \
        --jq '[.head_sha,.head_branch,.event,.path,.status,(.conclusion // "pending")] | join(" ")')
      read -r source branch event path status conclusion <<< "$receipt"
      if [[ $source != "$sha" || $branch != main || $event != push || $path != ".github/workflows/$workflow.yml" ]]; then
        echo "Run $run does not belong to the expected $workflow push on $sha" >&2
        exit 1
      fi
      if [[ $status == completed ]]; then
        [[ $conclusion == success ]] || { echo "$workflow finished with $conclusion" >&2; exit 1; }
        break
      fi
      sleep 15
    done
  else
    echo 'Expected find or verify' >&2
    exit 2
  fi
done
