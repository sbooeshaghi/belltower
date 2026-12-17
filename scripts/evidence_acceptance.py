#!/usr/bin/env python3
"""Native process-failure acceptance: run after building bt-server and belltower.

Uses an isolated localhost fixture and directories; never reads user credentials.
Retains databases, bundles, and a machine-readable report under --out.
"""
import argparse
import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import threading
import time
import urllib.request
import uuid


def check(mode, root, server_bin, cli_bin):
    run = root / mode
    run.mkdir()
    config = run / "config"
    config.mkdir()
    project = run / "project"
    project.mkdir()
    db = run / "belltower.sqlite"
    release = threading.Event()
    requests = []
    payloads = [f'data: {json.dumps({"choices": [{"delta": {"content": f"科学 🧬 {n}"}, "finish_reason": None}]}, ensure_ascii=False)}\r\n\r\n'.encode() for n in range(5)]
    terminal_frame = b'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n'
    if mode == "reasoning_only":
        payloads = [frame.replace(b'"content":', b'"reasoning_content":') for frame in payloads]
    expected = b"".join(payloads)
    if mode == "reasoning_only":
        expected += terminal_frame
    if mode == "malformed":
        expected += b"data: {bad json}\n\n"

    class Provider(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"data":[{"id":"trace-fixture"}]}')

        def do_POST(self):
            requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            try:
                for frame in payloads:
                    # Split inside a Unicode code point as well as SSE delimiters.
                    split = frame.index("科".encode()) + 1
                    self.wfile.write(frame[:split])
                    self.wfile.flush()
                    time.sleep(.01)
                    self.wfile.write(frame[split:])
                    self.wfile.flush()
                if mode == "crash":
                    release.wait(30)
                elif mode == "reasoning_only":
                    self.wfile.write(terminal_frame)
                    self.wfile.flush()
                elif mode == "malformed":
                    self.wfile.write(b"data: {bad json}\n\n")
                    self.wfile.flush()
                # disconnect intentionally has no terminal frame.
            except (BrokenPipeError, ConnectionResetError):
                pass

    provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    threading.Thread(target=provider.serve_forever, daemon=True).start()
    (config / "config.toml").write_text(f'[connections.local]\nbase_url = "http://127.0.0.1:{provider.server_port}/v1"\ndefault_model = "trace-fixture"\n')
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    env = {**os.environ, "BELLTOWER_CONFIG_DIR": str(config), "BELLTOWER_AUTH_STORE": "file"}
    token = config / "server-auth" / f"http_127_0_0_1_{port}.token"
    command = [str(server_bin), "--host", "127.0.0.1", "--port", str(port), "--database", str(db)]

    def start():
        process = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(200):
            if process.poll() is not None:
                raise RuntimeError("server exited during startup")
            try:
                urllib.request.urlopen(base + "/health", timeout=.2).close()
                return process
            except OSError:
                time.sleep(.05)
        process.kill()
        process.wait()
        raise RuntimeError("server startup timed out")

    def api(path, data):
        req = urllib.request.Request(base + path, data=json.dumps(data).encode(), headers={"Authorization": "Bearer " + token.read_text().strip(), "Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=10) as response:
            return json.load(response)

    def snapshot():
        with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as conn:
            events = [json.loads(row[0]) for row in conn.execute("SELECT event_json FROM events ORDER BY seq_id")]
            raw = [json.loads(row[0]) for row in conn.execute("SELECT content FROM raw_chunks ORDER BY chunk_id")]
            assert conn.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
            assert not conn.execute("PRAGMA foreign_key_check").fetchall()
        original = b""
        for item in raw:
            if item.get("kind") == "http_response_bytes":
                assert item["offset"] == len(original)
                original += bytes(item["bytes"])
        return events, raw, original

    process = None
    try:
        process = start()
        created = api("/sessions", {"project_root": str(project), "connection_id": "local", "model_id": "trace-fixture", "tool_mode": "standard", "display_name": mode})
        sid, bid = created["session"]["session_id"], created["branch"]["branch_id"]
        now = datetime.datetime.now(datetime.timezone.utc)
        message = {"message_id": str(uuid.uuid4()), "role": "User", "participant": "Ada", "parts": [{"Text": {"text": "Return the fixture text."}}], "created_at": [now.year, int(now.strftime("%j")), now.hour, now.minute, now.second, 0, 0, 0, 0]}
        api(f"/sessions/{sid}/message", {"branch_id": bid, "message": message})
        for _ in range(300):
            events, raw, original = snapshot()
            finished = [e for e in events if "TurnFinished" in e["payload"]]
            if original == expected and (mode == "crash" or finished):
                break
            time.sleep(.05)
        assert original == expected, "received bytes differ from fixture"
        if mode == "crash":
            assert not finished
            process.kill()
        else:
            assert finished
            process.terminate()
        process.wait(timeout=10)
        process = start()
        events_after, raw_after, original_after = snapshot()
        authors = [e["payload"]["MessageAppended"]["message"].get("participant")
                   for e in events_after if "MessageAppended" in e["payload"]
                   and e["payload"]["MessageAppended"]["message"]["role"] == "User"]
        # The signed-in subject wins over the untrusted name in the message.
        assert authors == ["0000-0000-0000-0001"], authors
        assert raw == raw_after and original == original_after
        terminal = [e["payload"]["TurnFinished"] for e in events_after if "TurnFinished" in e["payload"]]
        calls = [e["payload"]["CompletionFinished"] for e in events_after if "CompletionFinished" in e["payload"]]
        assert len(terminal) == len(calls) == 1
        assert terminal[0]["status"] == "failed"
        if mode == "reasoning_only":
            assert calls[0]["finish_reason"] == "Stop"
            assert any("Reasoning" in part for e in events_after
                       for part in e["payload"].get("MessageAppended", {}).get("message", {}).get("parts", []))
        else:
            assert calls[0]["finish_reason"].startswith("Error")
        assert calls[0]["usage"]["reported"] is False
        assert len(requests) == 1, "recovery must not replay the provider call"
        process.terminate()
        process.wait(timeout=10)
        process = None
        first, second = run / "session.bt", run / "roundtrip.bt"
        imported = run / "imported.sqlite"
        commands = [
            ["session", "export", sid, "--database", str(db), "--out", str(first)],
            ["session", "validate", str(first)],
            ["session", "import", str(first), "--database", str(imported)],
            ["session", "export", sid, "--database", str(imported), "--out", str(second)],
            ["session", "validate", str(second)],
        ]
        for args in commands:
            subprocess.run([str(cli_bin), *args], env=env, check=True, stdout=subprocess.DEVNULL)
        first_hash = json.loads((first / "manifest.json").read_text())["bundle_hash"]
        assert first_hash == json.loads((second / "manifest.json").read_text())["bundle_hash"]
        return {"mode": mode, "passed": True, "session_id": sid, "events": len(events_after), "raw_records": len(raw), "response_bytes": len(original), "provider_requests": len(requests), "bundle_hash": first_hash}
    finally:
        if process is not None:
            process.terminate()
            process.wait(timeout=10)
        release.set()
        provider.shutdown()
        provider.server_close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--bin-dir", type=Path, default=Path(__file__).resolve().parents[1] / "target" / "debug")
    args = parser.parse_args()
    root = args.out.resolve()
    root.mkdir(parents=True, exist_ok=False)
    target = args.bin_dir.resolve()
    results = []
    for mode in ("disconnect", "malformed", "crash", "reasoning_only"):
        result = check(mode, root, target / "bt-server", target / "belltower")
        results.append(result)
        print(json.dumps(result), flush=True)
    (root / "report.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
