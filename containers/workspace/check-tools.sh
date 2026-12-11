#!/bin/sh
# Run as the workspace user in a fresh image.
set -eu
for tool in bash awk sed grep find xargs sort cut diff tar gzip xz zstd zip unzip \
    sha256sum git curl wget fd rg jq file less ps apt-get python3 pip rustc cargo cc make cmake pkg-config \
    pdfinfo pdftotext pdftoppm
do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
test "$(id -u)" -ne 0
skills=/workspace/.belltower/skills
printf '%s\n' '{"operation":"instructions"}' | bt-workspace --project . |
    jq -e --rawfile pointer "$skills/pdf.md" --rawfile guide "$skills/pdf/SKILL.md" \
        'any(.[]; .title == "pdf" and .body == $pointer) and all(.[]; .body != $guide)' >/dev/null
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
python3 -m venv env
env/bin/python -m pip --version >/dev/null
printf 'sample,value\na,2\nb,6\n' > data.csv
awk -F, 'NR > 1 { sum += $2 } END { print sum/(NR-1) }' data.csv | jq -e '. == 4' >/dev/null
zip -q data.zip data.csv
unzip -p data.zip data.csv | cmp - data.csv
