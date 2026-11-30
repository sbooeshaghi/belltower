#!/usr/bin/env python3
"""Exercise the native recorder CLI; optional real sources remain local.

Build first: cargo build -p bt-recorder --locked
python3 scripts/recorder_acceptance.py --out /absolute/new/directory \
  [--codex /path/to/rollout.jsonl] [--claude /path/to/session.jsonl]
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--codex", type=Path)
    parser.add_argument("--claude", type=Path)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[1]
    binary = (args.binary or repo / "target/debug/bt-record").resolve()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    cases = [("demo-codex", repo / "crates/bt-recorder/tests/fixtures/codex.jsonl"),
             ("demo-claude", repo / "crates/bt-recorder/tests/fixtures/claude.jsonl")]
    cases += [(f"local-{kind}", path.resolve()) for kind, path in
              [("codex", args.codex), ("claude", args.claude)] if path]
    logs, results = [], []

    def run(db, *arguments):
        command = [str(binary), "--db", str(db), *map(str, arguments)]
        result = subprocess.run(command, capture_output=True, text=True, timeout=120)
        logs.append({"command": command, "exit": result.returncode, "stderr": result.stderr})
        (out / "commands.json").write_text(json.dumps(logs, indent=2) + "\n")
        if result.returncode:
            raise RuntimeError(result.stderr)
        return json.loads(result.stdout)

    for name, source in cases:
        directory = out / name
        directory.mkdir()
        db = directory / "capture.sqlite"
        receipt = run(db, "attach", source)
        session = receipt["session_id"]
        repeat = run(db, "attach", source)
        # Real sources may grow. All checks below bind the latest receipt.
        assert repeat["session_id"] == session
        trace = run(db, "inspect", session)
        if name.startswith("demo"):
            assert repeat["added_bytes"] == 0
            assert any(e["kind"] == "tool_result" and "4" in e["text"] for e in trace["entries"])
        original = directory / "captured-source.jsonl"
        run(db, "extract", session, "--out", original)
        expected = "sha256:" + hashlib.sha256(original.read_bytes()).hexdigest()
        assert expected == repeat["source_hash"]
        # The source may append, but the observed prefix must remain identical.
        with source.open("rb") as stream:
            assert stream.read(original.stat().st_size) == original.read_bytes()
        bundle = run(db, "export", session, "--out", directory / "trace.bt")
        share = run(db, "share", session, "--out", directory / "review")
        run(db, "verify", directory / "review", "--expected-snapshot", share["snapshot_hash"])
        imported_db = directory / "imported.sqlite"
        imported = run(imported_db, "import", directory / "review")
        assert imported["snapshot_hash"] == share["snapshot_hash"]
        run(imported_db, "extract", session, "--out", directory / "imported-source.jsonl")
        assert original.read_bytes() == (directory / "imported-source.jsonl").read_bytes()
        roundtrip = run(imported_db, "export", session, "--out", directory / "roundtrip.bt")
        assert roundtrip["bundle_hash"] == bundle["bundle_hash"]
        redacted = run(db, "share", session, "--out", directory / "redacted-review", "--redact-secrets")
        run(db, "verify", directory / "redacted-review", "--expected-snapshot", redacted["snapshot_hash"])
        run(imported_db, "import", directory / "redacted-review")
        # Sharing a derivative must not mutate the original trace or its identity.
        unchanged = run(db, "export", session, "--out", directory / "after-redaction.bt")
        assert unchanged["bundle_hash"] == bundle["bundle_hash"]
        results.append({"case": name, "session_id": session,
                        "bytes": repeat["captured_bytes"], "source_hash": expected,
                        "records": len(trace["records"]), "entries": len(trace["entries"]),
                        "kinds": trace["counts"], "pending_tools": trace["pending_tools"],
                        "incomplete_tail": trace["incomplete_tail"],
                        "roundtrip_equal": True, "redacted_share_verified": True,
                        "bundle_hash": bundle["bundle_hash"],
                        "snapshot_hash": share["snapshot_hash"],
                        "review": str(directory / "review/index.html")})
    report = {"binary": str(binary), "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "scope": "Local capture/review/share; no uploads or model calls.", "cases": results}
    (out / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
