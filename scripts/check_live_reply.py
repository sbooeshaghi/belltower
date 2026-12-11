"""Check the one turn sent to a fresh live-acceptance session. Exit 75 while it is pending."""

import json
from pathlib import Path
import sys


def check_reply(events, branch, expected):
    events = [event for event in events if event["branch_id"] == branch]
    starts = [
        e["payload"]["TurnStarted"]["turn_id"]
        for e in events
        if "TurnStarted" in e["payload"]
    ]
    ends = [e for e in events if "TurnFinished" in e["payload"]]
    if not ends:
        return 75
    if len(starts) != 1 or len(ends) != 1:
        raise ValueError("Expected exactly one turn in the new session")
    turn = starts[0]
    finish = ends[0]["payload"]["TurnFinished"]
    if finish["turn_id"] != turn or ends[0]["turn_id"] != turn:
        raise ValueError("Completion belongs to a different turn")
    if finish["status"] != "completed":
        raise ValueError(f"Turn {turn} ended with {finish['status']}")
    answer = None
    for event in events:
        if "TurnFinished" in event["payload"]:
            break
        message = event["payload"].get("MessageAppended", {}).get("message")
        if event.get("turn_id") == turn and message and message["role"] == "Assistant":
            answer = "".join(
                part["Text"]["text"] for part in message["parts"] if "Text" in part
            ).strip()
    if answer != expected:
        raise ValueError(
            "The completed turn did not contain the expected assistant reply"
        )
    return 0


if __name__ == "__main__":
    path, branch, expected = sys.argv[1:]
    try:
        rows = [
            json.loads(line)
            for line in Path(path).read_text().splitlines()
            if line.strip()
        ]
        sys.exit(check_reply(rows, branch, expected))
    except ValueError as error:
        sys.exit(str(error))
