#!/usr/bin/env python3
"""Exercise one recorded agent tool sequence locally and in a disposable workspace."""

import argparse
from contextlib import ExitStack
from datetime import datetime, timezone
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import subprocess
import threading
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen
import uuid
import xml.etree.ElementTree as ET
import zipfile

EXAMPLE = Path(__file__).resolve().parents[1] / "examples/workspace-assay"
COMMAND = "python3 assay.py plate.csv figure.svg"
PROMPT = "Plot the blank-corrected control and treatment means from plate.csv and report their difference."
EXPECTED = {"blank": 2, "control": 6, "treatment": 11, "difference": 5}
SCRIPT = (EXAMPLE / "assay.py").read_text()
STEPS = [
    ("list", {}),
    ("read", {"path": "plate.csv"}),
    (
        "write",
        {
            "path": "assay.py",
            "content": SCRIPT.replace(
                "from statistics import mean", "from statistics import median"
            ),
        },
    ),
    (
        "edit",
        {
            "path": "assay.py",
            "search": "from statistics import median",
            "replace": "from statistics import mean",
        },
    ),
    ("search", {"query": "from statistics import mean", "path": "."}),
    ("shell", {"command": COMMAND}),
    ("read", {"path": "figure.svg"}),
]


class Provider(BaseHTTPRequestHandler):
    """Fix the model decisions so any observed difference comes from the backend."""

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data":[{"id":"workspace-assay"}]}')

    def do_POST(self):
        if self.headers.get("Authorization") != "Bearer " + self.server.model_key:
            self.send_error(401)
            return
        request = json.loads(self.rfile.read(int(self.headers["content-length"])))
        self.server.requests.append(request)
        index = len(self.server.requests) - 1
        delta = {"reasoning_content": "Check the next recorded analysis step."}
        reason = "stop"
        if index < len(STEPS):
            name, args = STEPS[index]
            delta["tool_calls"] = [
                {
                    "index": 0,
                    "id": f"step-{index}",
                    "type": "function",
                    "function": {"name": name, "arguments": json.dumps(args)},
                }
            ]
            reason = "tool_calls"
        else:
            delta["content"] = "The figure is in figure.svg. Treatment minus control is 5."
        payload = {"choices": [{"delta": delta, "finish_reason": reason}]}
        wire = ("data: " + json.dumps(payload) + "\n\ndata: [DONE]\n\n").encode()
        self.server.responses.append(wire)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(wire)


def run(*cmd, **kwargs):
    return subprocess.run(cmd, check=True, capture_output=True, **kwargs).stdout


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def check_figure(data):
    root = ET.fromstring(data)
    ns = {"s": "http://www.w3.org/2000/svg"}
    bars = {
        rect.get("id"): float(rect.get("height")) for rect in root.findall(".//s:rect[@id]", ns)
    }
    assert (
        set(bars) == {"control", "treatment"}
        and abs(bars["control"] / bars["treatment"] - 6 / 11) < 1e-5
    )
    assert {"6", "11", "Control", "Treatment"} <= {t.text for t in root.findall(".//s:text", ns)}


def verify_archive(package, db, restored, session, backend, figure, responses, project_root):
    prefix = f"evidence/{session}/"
    with zipfile.ZipFile(package) as archive, sqlite3.connect(db) as journal:

        def lines(name):
            return [json.loads(line) for line in archive.open(prefix + name)]

        events = [row["event"] for row in lines("events.jsonl")]
        live = [
            json.loads(row[0])
            for row in journal.execute(
                "select event_json from events where session_id=? order by seq_id", (session,)
            )
        ]
        # Portable manifests replace journal-local offsets and chunk IDs with references.
        assert [e["event_id"] for e in events] == [e["event_id"] for e in live]

        def tool_records(rows):
            return [
                e["payload"]
                for e in rows
                if "ToolCallRequested" in e["payload"] or "ToolExecutionFinished" in e["payload"]
            ]

        assert tool_records(events) == tool_records(live)
        (started,) = [e for e in events if "SessionStarted" in e["payload"]]
        assert started["attributes"]["belltower.workspace"]["backend"] == backend
        assert started["payload"]["SessionStarted"]["project_root"] == project_root
        results = [
            e["payload"]["ToolExecutionFinished"]["result"]
            for e in events
            if "ToolExecutionFinished" in e["payload"]
        ]
        assert [r["tool_name"] for r in results] == [name for name, _ in STEPS], results
        assert all(not r["is_error"] for r in results), results
        shell = results[-2]["output"]
        assert (
            shell["command"] == COMMAND
            and shell["status"] == 0
            and json.loads(shell["stdout"]) == EXPECTED
        )
        assert results[-1]["output"]["content"].rstrip() == figure.decode().rstrip()
        # Several events can reference the same captured chunk.
        by_ordinal = {}
        for ref in lines("raw_chunk_refs.jsonl"):
            blob = archive.read(prefix + ref["content"]["path"])
            assert by_ordinal.setdefault(ref["chunk_ordinal"], blob) == blob
        raw = [by_ordinal[index] for index in range(len(by_ordinal))]
        chunks = "select content from raw_chunks where session_id=? order by chunk_id"
        assert raw == [row[0] for row in journal.execute(chunks, (session,))]
        with sqlite3.connect(restored) as imported:
            assert raw == [row[0] for row in imported.execute(chunks, (session,))]
        wire = b"".join(
            bytes(v["bytes"])
            for v in map(json.loads, raw)
            if v.get("kind") == "http_response_bytes"
        )
        assert wire and wire == b"".join(responses)
        return {
            "events": len(events),
            "tool_calls": len(results),
            "raw_chunks": len(raw),
            "wire_bytes": len(wire),
        }


def assert_local_server_rejected(bins, db, env, reason):
    attempt = subprocess.run(
        [bins / "bt-server", "--port", str(free_port()), "--database", db],
        env=env,
        capture_output=True,
        timeout=10,
    )
    assert attempt.returncode and reason in attempt.stderr, attempt.stderr.decode()


def analyze(root, bins, container=None, nested_project=False):
    config = root / "config"
    config.mkdir(parents=True)
    project = root / "project"
    project.mkdir()
    csv = EXAMPLE / "plate.csv"
    skill = "Report signal in instrument units."
    expected_root = str(project)
    if container:
        expected_root = "/workspace/Projects/Assay" if nested_project else "/workspace"
        run("docker", "exec", container, "mkdir", "-p", expected_root)
        guest = ["docker", "exec", "-i", "--workdir", expected_root, container]
        run(*guest, "sh", "-c", "cat > plate.csv", input=csv.read_bytes())
        run(*guest, "sh", "-c", "mkdir -p .belltower/skills && cat > .belltower/skills/assay.md",
            input=skill.encode())
    else:
        shutil.copy(csv, project)
        skills = project / ".belltower/skills"
        skills.mkdir(parents=True)
        (skills / "assay.md").write_text(skill)
    with ExitStack() as stack:
        provider = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Provider))
        provider.requests, provider.responses = [], []
        provider.model_key = uuid.uuid4().hex
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        stack.callback(provider.shutdown)
        port = free_port()
        (config / "config.toml").write_text(
            f'[server]\nport = {port}\n[defaults]\ndefault_connection = "assay"\n'
            '[connections.assay]\nprovider = "openai-compatible"\n'
            f'base_url = "http://127.0.0.1:{provider.server_port}/v1"\n'
            'default_model = "workspace-assay"\nauth_sources = ["env:BT_ASSAY_MODEL_KEY"]\n'
        )
        base = f"http://127.0.0.1:{port}"
        db = root / "journal.sqlite"
        cmd = [bins / "bt-server", "--port", str(port), "--database", db, "--connection", "assay"]
        if container:
            cmd.extend(["--workspace-container", container])
        log = stack.enter_context((root / "server.log").open("w"))
        env = dict(
            os.environ,
            BELLTOWER_CONFIG_DIR=str(config),
            BELLTOWER_AUTH_STORE="file",
            BELLTOWER_TRUSTED_NATIVE="1",
            BT_ASSAY_MODEL_KEY=provider.model_key,
        )
        proc = subprocess.Popen(cmd, env=env, stdout=log, stderr=log)
        stack.callback(proc.wait, 10)
        stack.callback(proc.terminate)
        for _ in range(200):
            if proc.poll() is not None:
                raise RuntimeError((root / "server.log").read_text())
            try:
                urlopen(base + "/health", timeout=0.25).close()
                break
            except OSError:
                time.sleep(0.05)
        token_file = config / f"server-auth/http_127_0_0_1_{port}.token"
        token = token_file.read_text().strip()

        def api(route, data=None):
            req = Request(
                base + route,
                None if data is None else json.dumps(data).encode(),
                headers={"Content-Type": "application/json", "Authorization": "Bearer " + token},
            )
            with urlopen(req, timeout=30) as response:
                return response.read()

        status = json.loads(api("/status/inspect"))["inspection"]
        assert status["default_connection"] == "assay"
        info = json.loads(api("/server/info"))
        assert info.get("workspace_root") == ("/workspace" if container else None)
        if container:
            try:
                api("/sessions", {"project_root": str(project), "connection_id": "assay"})
            except HTTPError as exc:
                assert exc.code == 400 and b"Choose /workspace" in exc.read()
            else:
                raise AssertionError("Container accepted a host directory")
            assert not json.loads(api("/chats"))["sessions"]
        created = json.loads(
            api(
                "/sessions",
                {
                    "project_root": expected_root,
                    "connection_id": status["default_connection"],
                    "model_id": "workspace-assay",
                    "display_name": "Plate-reader assay",
                    "tool_mode": "standard",
                    "approval_mode": "auto",
                },
            )
        )
        session = created["session"]["session_id"]
        assert created["session"]["project_root"] == expected_root
        branch = created["branch"]["branch_id"]
        now = datetime.now(timezone.utc)
        api(
            f"/sessions/{session}/message",
            {
                "branch_id": branch,
                "message": {
                    "message_id": str(uuid.uuid4()),
                    "participant": "Ada",
                    "role": "User",
                    "parts": [{"Text": {"text": PROMPT}}],
                    "created_at": [
                        now.year,
                        now.timetuple().tm_yday,
                        now.hour,
                        now.minute,
                        now.second,
                        0,
                        0,
                        0,
                        0,
                    ],
                },
            },
        )
        for _ in range(400):
            events = json.loads(api(f"/sessions/{session}/events"))["events"]
            if any("TurnFinished" in e["payload"] for e in events):
                break
            time.sleep(0.1)
        assert len(provider.responses) == len(STEPS) + 1, [e["payload"] for e in events[-3:]]
        assert skill in provider.requests[0]["messages"][0]["content"]
        if container:
            assert not list(project.iterdir()), (
                "container execution wrote to a directory on the host"
            )
            figure = run(*guest, "cat", "figure.svg")
            if nested_project:
                run("docker", "exec", container, "test", "!", "-e", "/workspace/figure.svg")
        else:
            figure = (project / "figure.svg").read_bytes()
        check_figure(figure)
        (root / "figure.svg").write_bytes(figure)
        package = root / "assay.bttrace"
        package.write_bytes(api(f"/sessions/{session}/task.bttrace"))
        with zipfile.ZipFile(package) as archive:
            for name in archive.namelist():
                assert provider.model_key.encode() not in archive.read(name), name
        run(bins / "bt-record", "ingest", package)
        restored = root / "restored.sqlite"
        for _ in range(2):
            run(bins / "bt-record", "--db", restored, "import", package)
        report = verify_archive(
            package, db, restored, session, "docker" if container else "local", figure, provider.responses, expected_root
        )
        # A separate authenticated client uses the private transport token and host defaults.
        client = root / "client"
        client.mkdir(mode=0o700)
        join_file = shutil.copy(token_file, client / "join.token")
        reply = json.loads(run(
            bins / "belltower", "run", "--server", base, "--token-file", join_file,
            *(["--project-root", expected_root] if nested_project or not container else []),
            "--prompt", "Name the output figure.", "--json", "--no-setup",
            env={**{k:v for k,v in os.environ.items() if k.startswith("BELLTOWER_ACCOUNT_") or k=="TMPDIR"},
                 "HOME": str(client), "PATH": os.environ["PATH"], "BELLTOWER_CONFIG_DIR": str(client)},
            cwd=client if container else project, timeout=45,
        ))
        assert reply["turn_status"] == "completed" and "figure.svg" in reply["assistant_text"]
        assert (reply["connection_id"], reply["model_id"]) == ("assay", "workspace-assay")
        sessions = json.loads(api("/sessions"))["sessions"]
        assert next(s for s in sessions if s["session_id"] == reply["session_id"])["project_root"] == expected_root
        if not container:
            for folder_args in ([], ["--project-root", "."]):
                local = json.loads(run(
                    bins / "belltower", "run", "--no-setup", "--json", *folder_args,
                    "--prompt", "Name the output figure.", env=env, cwd=project, timeout=45,
                ))
                assert local["turn_status"] == "completed"
                sessions = json.loads(api("/sessions"))["sessions"]
                assert next(s for s in sessions if s["session_id"] == local["session_id"])["project_root"] == expected_root
        assert_local_server_rejected(bins, db, env, b"another Belltower controller")
        if container:
            # Once the workspace stops, a human shell call must be recorded as failed.
            run("docker", "stop", "-t", "1", container)
            probe = "echo workspace-offline-probe"
            try:
                api(
                    f"/sessions/{session}/commands/shell",
                    {"branch_id": branch, "command": probe, "raw_input": probe},
                )
            except HTTPError as exc:
                assert exc.code >= 400
            history = json.loads(api(f"/sessions/{session}/events"))["events"]
            failure = [
                e["payload"]["ToolExecutionFinished"]["result"]
                for e in history
                if "ToolExecutionFinished" in e["payload"]
            ][-1]
            assert failure["is_error"] and failure["output"]["command"] == probe
            assert "workspace worker failed" in failure["output"]["error"]["message"]
            report["stopped_container_failed_closed"] = True
    if container:
        assert_local_server_rejected(bins, db, env, b"journal belongs to workspace")
    return {**report, "figure_sha256": sha256(figure).hexdigest(), "means": EXPECTED}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--image", default="belltower-workspace")
    parser.add_argument("--nested-project", action="store_true", help="Run the container assay in a subfolder of its workspace.")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    bins = args.bin_dir.resolve()
    local = analyze(out / "local", bins)
    container = (
        run(
            "docker",
            "run",
            "-d",
            "--network",
            "none",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--tmpfs",
            "/tmp",
            "--volume",
            "/workspace",
            args.image,
        )
        .decode()
        .strip()
    )
    try:
        check = EXAMPLE.parents[1] / "containers/workspace/check-tools.sh"
        run("docker", "exec", container, "/bin/sh", "-lc", check.read_text())
        remote = analyze(out / "container", bins, container, args.nested_project)
    finally:
        run("docker", "rm", "--force", "--volumes", container)
    assert (out / "local/figure.svg").read_bytes() == (out / "container/figure.svg").read_bytes()
    report = json.dumps({"local": local, "container": remote}, indent=2)
    (out / "results.json").write_text(report + "\n")
    print(report)


if __name__ == "__main__":
    main()
