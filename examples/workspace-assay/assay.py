"""Plot blank-corrected plate-reader means using the Python standard library."""
import csv
import json
from pathlib import Path
from statistics import mean
import sys

groups = {}
with open(sys.argv[1], newline="") as stream:
    for row in csv.DictReader(stream):
        groups.setdefault(row["condition"], []).append(float(row["signal"]))
blank = mean(groups["blank"])
means = {group: mean(groups[group]) - blank for group in ("control", "treatment")}
print(json.dumps({"blank": blank, **means, "difference": means["treatment"] - means["control"]}))

parts = ['<svg xmlns="http://www.w3.org/2000/svg" width="440" height="250" viewBox="0 0 440 250">',
         '<title>Blank-corrected plate-reader signal</title>',
         '<rect width="440" height="250" fill="white"/>',
         '<g font-family="sans-serif" fill="#22332e">',
         '<text x="20" y="30" font-size="19">Blank-corrected signal</text>']
# Scale the full range across both sides of zero.
low, high = min(0, *means.values()), max(0, *means.values())
scale = 138 / (high - low or 1)
origin = 196 + low * scale
parts.append(f'<path d="M 56 {origin:g} H 384" stroke="#aab9b1"/>')
for (group, value), x, color in zip(means.items(), (110, 258), ("#50766b", "#3167a0")):
    top = min(origin, origin - value * scale)
    parts.extend([f'<rect id="{group}" x="{x}" y="{top:g}" width="72" height="{abs(value) * scale:g}" fill="{color}"/>',
                  f'<text x="{x + 36}" y="{top - 6:g}" text-anchor="middle">{value:g}</text>',
                  f'<text x="{x + 36}" y="225" text-anchor="middle">{group.title()}</text>'])
parts.append('</g></svg>')
Path(sys.argv[2]).write_text("\n".join(parts) + "\n", encoding="utf-8")
