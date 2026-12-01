#!/usr/bin/env python3
"""Verify the SAMtools paper retrieval example from an exported .bttrace, offline."""

import argparse
import hashlib
import json
from pathlib import Path
import zipfile


DOI = "10.1093/bioinformatics/btp352"
TITLE = "The Sequence Alignment/Map format and SAMtools"


def verify(package, search_backend, fetch_backend):
    with zipfile.ZipFile(package) as archive:
        (events_file,) = [p for p in archive.namelist() if p.endswith("/events.jsonl")]
        prefix = events_file.removesuffix("events.jsonl")
        events = [
            json.loads(line)["event"]["payload"] for line in archive.open(events_file)
        ]
        requests = []
        for line in archive.open(prefix + "raw_chunk_refs.jsonl"):
            ref = json.loads(line)
            chunk = json.loads(archive.read(prefix + ref["content"]["path"]))
            if chunk.get("kind") == "http_request":
                requests.append((ref["llm_call_ordinal"], chunk["body"]))

    calls = {
        call["call_id"]: call
        for event in events
        if (call := event.get("ToolCallRequested"))
    }
    expected = {"web_search": search_backend, "web_fetch": fetch_backend}
    requests.sort(key=lambda item: item[0])
    web_tools = {
        fn["name"]: fn["parameters"]["properties"]
        for tool in requests[0][1]["tools"]
        if (fn := tool["function"])["name"].startswith("web_")
    }
    assert web_tools.keys() == expected.keys(), "Unexpected model-facing web tools"
    assert all("backend" not in params for params in web_tools.values())
    verified = []
    for event in events:
        if "ToolExecutionFinished" not in event:
            continue
        result = event["ToolExecutionFinished"]["result"]
        tool, key = result["tool_name"], result["call_id"]
        assert tool in expected and calls[key]["tool_name"] == tool, (tool, key)
        output = result["output"]
        assert not result["is_error"], (tool, output)
        assert output["backend"] == expected[tool], (tool, output["backend"])

        # The outgoing model request is independent evidence of what the agent received.
        ordinal, wire = next(
            (ordinal, msg["content"])
            for ordinal, req in requests
            for msg in req["messages"]
            if msg.get("role") == "tool" and msg.get("tool_call_id") == key
        )
        recorded_bytes = json.dumps(
            output, ensure_ascii=False, separators=(",", ":")
        ).encode()
        assert wire.encode() == recorded_bytes, (
            f"Model input differs from the recorded result for {key}"
        )
        if tool == "web_search":
            assert output["query"] == calls[key]["arguments"]["query"]
            assert any(
                marker in item["url"].lower()
                for item in output["results"]
                for marker in ("19505943", "pmc2723002", "btp352")
            ), "Known paper missing from search results"
        else:
            assert output["requested_url"] == calls[key]["arguments"]["url"]
            assert DOI in output["body"].lower(), "DOI missing from fetched material"
            assert TITLE.lower() in output["body"].lower(), (
                "Title missing from fetched material"
            )
        verified.append(
            {
                "tool": tool,
                "backend": output["backend"],
                "call_id": key,
                "next_model_call": ordinal,
                "model_input_bytes": len(wire.encode()),
                "model_input_sha256": hashlib.sha256(wire.encode()).hexdigest(),
            }
        )

    assert {row["tool"] for row in verified} == expected.keys(), (
        "Missing web tool result"
    )
    final = next(
        event["TurnFinished"] for event in reversed(events) if "TurnFinished" in event
    )
    assert final["status"] == "completed", final
    answer = next(
        part["Text"]["text"]
        for event in reversed(events)
        if (message := event.get("MessageAppended", {}).get("message", {})).get("role")
        == "Assistant"
        for part in message["parts"]
        if "Text" in part
    )
    assert DOI in answer.lower() and TITLE.lower() in answer.lower(), answer
    return {
        "paper": TITLE,
        "doi": DOI,
        "agent_model": final["model"],
        "answer": answer,
        "verified_calls": verified,
    }


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit(
            "Run without Python's -O option to enable the evidence checks."
        )
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--search", required=True)
    parser.add_argument("--fetch", default="direct_http")
    args = parser.parse_args()
    print(
        json.dumps(
            verify(args.trace, args.search, args.fetch), indent=2, ensure_ascii=False
        )
    )
