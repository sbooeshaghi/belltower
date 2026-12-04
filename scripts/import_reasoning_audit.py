"""Convert a verified reasoning audit's public provider table to Belltower catalog data."""
import argparse
import csv
import hashlib
import json
from datetime import date
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("table", type=Path)
parser.add_argument("--through", type=date.fromisoformat, required=True, help="last observation date (YYYY-MM-DD)")
args = parser.parse_args()
digest = hashlib.sha256(args.table.read_bytes()).hexdigest()
manifest = (args.table.parent / "SHA256SUMS").read_text().splitlines()
if f"{digest}  {args.table.name}" not in manifest:
    parser.error("provider table does not match its SHA256SUMS")

models = {}
categories = {"Reasoning text": "text", "Summary": "summary", "None": "none_readable", "Unknown": "inconclusive"}
with args.table.open(newline="") as stream:
    for row in csv.DictReader(stream):
        category = row["category"]
        if category == "Mixed":
            fields = set(row["normal_stop_fields"].split("|"))
            readable = fields & {"Text field", "Summary field"}
            if len(readable) != 1 or not (fields - readable) or not (fields - readable) <= {"Count only", "Opaque only", "Zero count"}:
                raise ValueError(f"Unrecognized mixed outcome: {fields}")
            label = "text_or_none" if "Text field" in readable else "summary_or_none"
            if (label == "text_or_none" and int(row["empty_answer_with_reasoning"]) > 0
                    and "Text field" not in row["complete_fields"].split("|")):
                label = "text_without_answer_or_none"
        else:
            label = categories[category]
        providers = models.setdefault(row["model"], {})
        if row["provider"] in providers:
            raise ValueError(f"Duplicate observation for {row['model']} at {row['provider']}")
        providers[row["provider"]] = label

print(json.dumps({"observed_through": args.through.isoformat(), "source_sha256": digest, "models": models}, indent=2, ensure_ascii=False))
