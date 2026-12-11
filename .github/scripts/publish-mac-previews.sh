#!/usr/bin/env bash
# Run from the downloaded artifact directory. A retry may find a partially uploaded set.
set -euo pipefail
for zip in Belltower-Apple-silicon.zip Belltower-Intel.zip; do
  expected=$(cat "$zip.sha256")
  actual=$(sha256sum "$zip")
  [[ $actual == "$expected" ]] || { echo "Checksum mismatch for $zip" >&2; exit 1; }
done
assets=$(gh release view "$TAG" --repo "$GITHUB_REPOSITORY" --json assets \
  --jq '.assets[] | [.name, .state, .digest] | @tsv')
missing=()
for asset in Belltower-{Apple-silicon,Intel}.zip{,.sha256}; do
  existing=$(awk -v name="$asset" '$1 == name {print $2, $3}' <<< "$assets")
  if [[ -z $existing ]]; then
    missing+=("$asset")
  elif [[ $existing != "uploaded sha256:$(sha256sum "$asset" | cut -d' ' -f1)" ]]; then
    echo "Release already has a different or incomplete $asset" >&2
    exit 1
  fi
done
if (( ${#missing[@]} )); then
  gh release upload "$TAG" "${missing[@]}" --repo "$GITHUB_REPOSITORY"
fi
