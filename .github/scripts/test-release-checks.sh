#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cat > "$scratch/gh" <<'SH'
#!/bin/sh
case "$1" in
  run) exit 1 ;;
  api) printf '%s\n' "$RECEIPT" ;;
  *) exit 2 ;;
esac
SH
chmod +x "$scratch/gh"
export PATH="$scratch:$PATH" GITHUB_REPOSITORY=test/belltower GITHUB_OUTPUT="$scratch/output"
sha=0123456789abcdef0123456789abcdef01234567
bash "$here/release-checks.sh" find "$sha"
diff -u <(printf 'ci=\nteam_installation=\n') "$GITHUB_OUTPUT"
export RECEIPT="$sha main push .github/workflows/ci.yml completed success"
bash "$here/release-checks.sh" verify "$sha" 23 ''
valid=$RECEIPT
for RECEIPT in "${valid/$sha/0000000000000000000000000000000000000000}" "${valid/main/other}" \
    "${valid/push/pull_request}" "${valid/ci.yml/other.yml}" "${valid/success/failure}" "${valid/success/cancelled}"; do
  if bash "$here/release-checks.sh" verify "$sha" 23 ''; then
    echo "Accepted the wrong check: $RECEIPT" >&2
    exit 1
  fi
done
