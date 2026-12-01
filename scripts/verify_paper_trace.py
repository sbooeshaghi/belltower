#!/usr/bin/env python3
"""Verify a SAMtools retrieval or two-source reviewer trial from its .bttrace, offline."""

import argparse
import hashlib
import json
from pathlib import Path
from urllib.parse import parse_qs, urlsplit
import zipfile


DOI = "10.1093/bioinformatics/btp352"
TITLE = "The Sequence Alignment/Map format and SAMtools"


def records(rows, kind):
    for row in rows:
        event = row["event"]
        if kind in event["payload"]:
            yield row["bundle_event_ordinal"], event, event["payload"][kind]


def read_session(archive, session_id):
    prefix = f"evidence/{session_id}/"
    rows = [json.loads(line) for line in archive.open(prefix + "events.jsonl")]
    positions = {row["event"]["event_id"]: row["bundle_event_ordinal"] for row in rows}
    requests = []
    for line in archive.open(prefix + "raw_chunk_refs.jsonl"):
        ref = json.loads(line)
        data = archive.read(prefix + ref["content"]["path"])
        assert "sha256:" + hashlib.sha256(data).hexdigest() == ref["content"]["hash"]
        chunk = json.loads(data)
        if chunk.get("kind") == "http_request":
            requests.append((positions[ref["event_id"]], ref, chunk["body"]))
    return rows, sorted(requests, key=lambda item: item[0])


def check_web_calls(rows, requests, backends, *, allow_errors=False):
    web_tools = {
        fn["name"]: fn["parameters"]["properties"]
        for tool in requests[0][2]["tools"]
        if (fn := tool["function"])["name"].startswith("web_")
    }
    assert web_tools.keys() == backends.keys(), "Unexpected model-facing web tools"
    assert all("backend" not in params for params in web_tools.values())
    asked = {
        call["call_id"]: (pos, call)
        for pos, _, call in records(rows, "ToolCallRequested")
    }
    calls = []
    for pos, event, finished in records(rows, "ToolExecutionFinished"):
        result = finished["result"]
        tool, key = result["tool_name"], result["call_id"]
        if tool not in backends:
            continue
        ask_pos, call = asked[key]
        output = result["output"]
        assert ask_pos < pos and call["tool_name"] == tool, key
        assert output["backend"] == backends[tool], (tool, output.get("backend"))
        # Match the next request in this turn, even when another turn restarts the call counter.
        seen_pos, ref, request = next(
            item
            for item in requests
            if item[0] > pos and item[1]["turn_id"] == event["turn_id"]
        )
        (wire,) = (
            msg["content"]
            for msg in request["messages"]
            if msg["role"] == "tool" and msg.get("tool_call_id") == key
        )
        raw = wire.encode()
        assert (
            raw
            == json.dumps(output, ensure_ascii=False, separators=(",", ":")).encode()
        ), f"Model input differs from the recorded result for {key}"
        row = {
            "tool": tool,
            "backend": output["backend"],
            "call_id": key,
            "request_event": ask_pos,
            "result_event": pos,
            "model_request_event": seen_pos,
            "next_model_call": ref["llm_call_ordinal"],
            "model_input_bytes": len(raw),
            "model_input_sha256": hashlib.sha256(raw).hexdigest(),
        }
        if result["is_error"]:
            assert allow_errors, (tool, output.get("status"), output.get("error"))
            row.update(
                is_error=True,
                url=call["arguments"].get("url"),
                status=output.get("status"),
                error=output.get("error"),
            )
            calls.append(row)
            continue
        if tool == "web_search":
            assert output["query"] == call["arguments"]["query"]
            assert any(
                marker in item["url"].lower()
                for item in output["results"]
                for marker in ("19505943", "pmc2723002", "btp352")
            ), "Paper missing from search results"
        else:
            assert output["requested_url"] == call["arguments"]["url"]
            text = output["body"]
            row.update(
                url=output["requested_url"],
                body_bytes=len(text.encode()),
                body_sha256=hashlib.sha256(text.encode()).hexdigest(),
                has_title=TITLE.casefold() in text.casefold(),
                has_doi=DOI in text.lower(),
                has_pmid="19505943" in text,
                truncated=output["truncated"],
            )
        calls.append(row)
    return calls


def final_answer(rows):
    _, _, end = list(records(rows, "TurnFinished"))[-1]
    assert end["status"] == "completed", end
    for pos, _, appended in reversed(list(records(rows, "MessageAppended"))):
        msg = appended["message"]
        if msg["role"] == "Assistant":
            text = "\n".join(
                part["Text"]["text"] for part in msg["parts"] if "Text" in part
            )
            if text:
                return pos, end["model"], text
    raise AssertionError("Missing assistant answer")


def check_two_sources(calls, *, require_search):
    fetches = [c for c in calls if c["tool"] == "web_fetch" and not c.get("is_error")]
    first, second = fetches
    a, b = urlsplit(first["url"]), urlsplit(second["url"])
    assert a.hostname == "www.ncbi.nlm.nih.gov" and a.path.rstrip("/") == (
        "/research/bionlp/RESTful/pubmed.cgi/BioC_json/19505943/unicode"
    ), first["url"]
    assert (
        b.hostname == "www.ebi.ac.uk"
        and b.path.rstrip("/") == "/europepmc/webservices/rest/search"
    )
    assert parse_qs(b.query).get("query") == ["EXT_ID:19505943"], second["url"]
    assert all(
        item["has_pmid"] and item["has_title"] and not item["truncated"]
        for item in fetches
    )
    assert not first["has_doi"] and second["has_doi"], (
        "DOI must be absent first and present second"
    )
    if require_search:
        assert any(
            c["tool"] == "web_search"
            and not c.get("is_error")
            and c["model_request_event"] < first["request_event"]
            for c in calls
        ), "Search did not precede the first fetch"
        # The parent had to see the omission before it could choose the second source.
        assert first["model_request_event"] < second["request_event"], (
            "Parent requested both sources before reading the first"
        )
    return second


def check_report(rows, child_rows, requests, root, child, final_pos):
    def delivered(events, direction):
        return [
            (p, e, v)
            for p, e, v in records(events, "RelatedSessionMessageRecorded")
            if v["direction"] == direction
            and v["message"]["kind"] == "result"
            and v["message"]["source_session_id"] == child
            and v["message"]["destination_session_id"] == root
        ]

    ((sent_pos, outgoing, sent),) = delivered(child_rows, "sent")
    ((received_pos, incoming, received),) = delivered(rows, "received")
    assert sent["message"] == received["message"]
    assert outgoing["event_id"] == received["counterpart_event_id"]
    assert incoming["event_id"] == sent["counterpart_event_id"]
    message = received["message"]
    assignments = [
        v["message"]
        for pos, _, v in records(child_rows, "RelatedSessionMessageRecorded")
        if pos < sent_pos
        and v["direction"] == "received"
        and v["message"]["kind"] == "instruction"
        and v["message"]["source_session_id"] == root
        and v["message"]["destination_session_id"] == child
    ]
    assert any(a["message_id"] == message["in_reply_to"] for a in assignments)
    # The parent can supply the candidate in a follow-up to the initial objective.
    assert any(
        DOI in a["text"].lower() and TITLE.casefold() in a["text"].casefold()
        for a in assignments
    ), "The reviewer never received the candidate citation"
    report = message["text"]
    assert DOI in report.lower() and TITLE.casefold() in report.casefold(), report
    sources = report.casefold().replace(" ", "")
    assert ("bioc" in sources or "ncbi" in sources) and "europepmc" in sources, report
    # A report can reach the parent as chat text or inside a serialized wait result.
    quoted = json.dumps(report, ensure_ascii=False)[1:-1]
    assert any(
        report in body or quoted in body
        for pos, _, req in requests
        if received_pos < pos < final_pos
        for msg in req["messages"]
        if isinstance(body := msg.get("content"), str)
    ), (
        "No captured parent request contains the reviewer's report before the final answer"
    )
    return {
        "message_id": message["message_id"],
        "in_reply_to": message["in_reply_to"],
        "child_event": sent_pos,
        "parent_event": received_pos,
        "text": report,
    }


def check_first_send(rows, report):
    sends = [
        (pos, event, call)
        for pos, event, call in records(rows, "ToolCallRequested")
        if call["tool_name"] == "send_agent_message"
        and call["arguments"]["kind"] in ("result", "error")
    ]
    assert len(sends) == 1, f"Expected one terminal send attempt, found {len(sends)}"
    pos, sent, call = sends[0]
    args = call["arguments"]
    assert args["kind"] == "result" and "in_reply_to" not in args
    ((finish_pos, finished),) = [
        (finish_pos, result)
        for finish_pos, event, body in records(rows, "ToolExecutionFinished")
        if event["turn_id"] == sent["turn_id"]
        and finish_pos > pos
        and (result := body["result"])["call_id"] == call["call_id"]
        and result["tool_name"] == "send_agent_message"
    ]
    assert not finished["is_error"], finished["output"]
    assert finished["output"]["message_id"] == report["message_id"]
    assert args["text"].strip() == report["text"]
    ((settlement_pos, settled),) = [
        (seq, item)
        for seq, _, item in records(rows, "RelatedSessionMessageSettled")
        if item["message_id"] == report["in_reply_to"]
    ]
    assert pos < report["child_event"] < settlement_pos < finish_pos
    assert settled["reply_message_id"] == report["message_id"]
    assert (
        settled["settling_turn_id"] == sent["turn_id"]
        and settled["reply_kind"] == "result"
    )
    return {
        "call_id": call["call_id"],
        "attempts": len(sends),
        "assignment": settled["message_id"],
    }


def verify(package, search_backend, fetch_backend, *, reviewed=False, first_send=False):
    backends = {"web_search": search_backend, "web_fetch": fetch_backend}
    with zipfile.ZipFile(package) as archive:
        task = json.loads(archive.read("task.json"))["task"]
        root = task["root"]
        rows, requests = read_session(archive, root)
        calls = check_web_calls(
            rows, requests, backends, allow_errors=reviewed or first_send
        )
        final_pos, model, answer = final_answer(rows)
        assert DOI in answer.lower() and TITLE.casefold() in answer.casefold(), answer
        result = {
            "paper": TITLE,
            "doi": DOI,
            "agent_model": model,
            "answer": answer,
            "session_id": root,
            "verified_calls": calls,
        }
        if not (reviewed or first_send):
            assert len(task["members"]) == 1, "Use --reviewed for the two-session trial"
            assert sum(1 for _ in records(rows, "ToolExecutionFinished")) == len(calls)
            assert {c["tool"] for c in calls} == backends.keys(), (
                "Missing web tool result"
            )
            assert all(
                c["has_title"] and c["has_doi"]
                for c in calls
                if c["tool"] == "web_fetch"
            )
            return result

        assert len(task["members"]) == 2
        (child,) = (m["session_id"] for m in task["members"] if m["parent"] == root)
        supporting = check_two_sources(calls, require_search=True)
        (spawn,) = (
            pos
            for pos, _, call in records(rows, "ToolCallRequested")
            if call["tool_name"] == "spawn_agent"
        )
        assert supporting["model_request_event"] < spawn, (
            "Delegation happened before the parent read the second source"
        )
        assert any(
            not f["result"]["is_error"]
            and f["result"]["output"]["child_session_id"] == child
            for _, _, f in records(rows, "ToolExecutionFinished")
            if f["tool_name"] == "spawn_agent"
        )
        child_rows, child_requests = read_session(archive, child)
        child_calls = check_web_calls(
            child_rows, child_requests, backends, allow_errors=True
        )
        child_support = check_two_sources(child_calls, require_search=False)
        _, child_model, _ = final_answer(child_rows)
        report = check_report(rows, child_rows, requests, root, child, final_pos)
        if first_send:
            report["first_send"] = check_first_send(child_rows, report)
        assert child_support["model_request_event"] < report["child_event"]
        result["reviewer"] = {
            "session_id": child,
            "agent_model": child_model,
            "verified_calls": child_calls,
            "report": report,
        }
        return result


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit(
            "Run without Python's -O option to enable the evidence checks."
        )
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--search", required=True)
    parser.add_argument("--fetch", default="direct_http")
    parser.add_argument(
        "--reviewed",
        action="store_true",
        help="Check the two-source trial and its independent reviewer",
    )
    parser.add_argument(
        "--first-send",
        action="store_true",
        help="Also require the reviewer's first explicit report to settle its assignment without supplying an ID",
    )
    args = parser.parse_args()
    print(
        json.dumps(
            verify(
                args.trace,
                args.search,
                args.fetch,
                reviewed=args.reviewed,
                first_send=args.first_send,
            ),
            indent=2,
            ensure_ascii=False,
        )
    )
