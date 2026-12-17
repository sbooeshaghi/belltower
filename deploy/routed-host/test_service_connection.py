"""Run a packaged native service through enrollment, account discovery and a second client."""
import asyncio
import hashlib
import io
import json
import os
from pathlib import Path
import socket
import ssl
import tempfile
import unittest
from urllib.parse import parse_qs, urlsplit
import uuid
import zipfile

from aiohttp import DummyCookieJar, web
from aiohttp.test_utils import TestServer
from linux_service import healthy, preparing_sandbox
from routed_test_client import login, router_fixture, signed_in
from test_router import PEOPLE
from test_native_account import approve_process, command as cli_command, run as checked


PROMPT = "Plot the mean signal from observations.txt."
OBSERVATIONS = b"2\n8\n"
FIGURE = b'<svg xmlns="http://www.w3.org/2000/svg"><rect width="5" height="2"/></svg>\n'
PLOT = """awk '{s+=$1} END {printf "<svg xmlns=\\"http://www.w3.org/2000/svg\\"><rect width=\\"%g\\" height=\\"2\\"/></svg>\\n",s/NR}' observations.txt >> figure.svg"""
REPLY = "The mean signal is 5. The plot is in figure.svg."


async def model_completion(request):
    request_data = await request.json()
    messages = request_data["messages"] if request_data.get("tools") else []
    if not messages or any(m["role"] == "tool" for m in messages):
        delta, finish = {"content": REPLY}, "stop"
    else:
        delta = {"tool_calls": [{"index": 0, "id": "plot", "type": "function",
                                 "function": {"name": "shell", "arguments": json.dumps({"command": PLOT})}}]}
        finish = "tool_calls"
    chunk = {"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
    return web.Response(text="data: " + json.dumps(chunk) + "\n\ndata: [DONE]\n\n", content_type="text/event-stream")


@unittest.skipUnless(os.getenv("BT_TEST_LINUX_BUNDLE"), "requires a native Linux release bundle")
class ServiceConnectionTest(unittest.IsolatedAsyncioTestCase):
    async def test_owner_discovers_the_cli_journal_and_invites_a_guest(self):
        bundle = Path(os.environ["BT_TEST_LINUX_BUNDLE"]).resolve()
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        origin, client, router, site = await router_fixture(root)
        self.addAsyncCleanup(router.cleanup)
        await site.start()
        resources, state, config = root / "resources", root / "state", root / "config"
        resources.mkdir()
        config.mkdir()
        model = web.Application()
        async def models(request):
            return web.json_response({"data": [{"id": "handoff-model"}]})
        model.router.add_get("/v1/models", models)
        model.router.add_post("/v1/chat/completions", model_completion)
        upstream = TestServer(model)
        await upstream.start_server()
        self.addAsyncCleanup(upstream.close)
        (config / "config.toml").write_text(
            '[defaults]\ndefault_connection = "handoff"\n[connections.handoff]\n'
            f'provider = "openai-compatible"\nbase_url = "{upstream.make_url("/v1")}"\n'
            'default_model = "handoff-model"\nauth_sources = ["env:BT_HANDOFF_KEY"]\n'
        )
        runtime = bundle / "belltower-host"
        manifest = json.loads((runtime / "runtime.json").read_text())
        (resources / "runtime.json").write_text(json.dumps(dict(manifest, origin=origin)))
        for name in ("hostctl", "runtime.tar.gz"):
            (resources / name).symlink_to(runtime / name)
        for name in ("bt-server", "belltower"):
            (root / name).symlink_to(bundle / name)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        base = f"http://127.0.0.1:{port}"
        with (config / "config.toml").open("a") as settings:
            settings.write(f"[server]\nport = {port}\n")
        env = dict(os.environ, HOME=str(root), SSL_CERT_FILE=str(root / "router.pem"), BELLTOWER_HOST_NAME="Lab Linux",
                   BELLTOWER_ACCOUNT_ORIGIN=origin, BELLTOWER_ACCOUNT_CA_FILE=str(root/"router.pem"),
                   BELLTOWER_ACCOUNT_DIR=str(root/"account"),BELLTOWER_ACCOUNT_SUBJECT=PEOPLE["first"][0],
                   BELLTOWER_CONFIG_DIR=str(config), BELLTOWER_AUTH_STORE="file", BT_HANDOFF_KEY="fixture")
        gateway = bundle / "belltower-host/gateway"
        async def command(action):
            return await asyncio.create_subprocess_exec(gateway, action, resources, state, config, str(port), "local",
                env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        async def stop(process):
            if process.returncode is None:
                process.terminate()
            await process.wait()
        async def authorize(code):
            async with client(cookie_jar=DummyCookieJar()) as http:
                owner = await login(http,origin,"first")
                response = await http.post(origin+"/connect/device/confirm",headers=owner,
                    json={"code":code,"approve":True,"subject":PEOPLE["first"][0]})
                self.assertEqual(response.status,200)
        self.published_without_receipts = (
            os.getenv("INSTALLER_URL") == "https://opensci.chat/install.sh"
            and (await checked(await cli_command(bundle/"belltower", env, root, "--version"))).strip() == b"belltower 0.1.28"
        )
        await approve_process(await cli_command(bundle/"belltower",env,root,"login","--device-auth"),authorize)
        async def logout():
            await checked(await cli_command(bundle/"belltower",env,root,"logout"))
        self.addAsyncCleanup(logout)
        if os.environ.get("BT_TEST_CONTAINER_WORKSPACE") == "1":
            def clean_worker():
                from test_private_sandbox import PrivateSandbox
                scope = config / "sandbox/scope.json"
                if scope.exists():
                    PrivateSandbox.remove_worker(scope)
            self.addCleanup(clean_worker)
        daemon = await command("run")
        self.addAsyncCleanup(stop, daemon)
        # The public archive fetches the worker on first use. Like the launcher,
        # extend the readiness check only while a controller holds the setup lock.
        clock = asyncio.get_running_loop().time
        deadline = clock() + 20
        async with asyncio.timeout(300):
            while not await healthy(base, state / "server.token"):
                if daemon.returncode is not None:
                    self.fail((await daemon.stderr.read()).decode())
                if clock() >= deadline:
                    self.assertTrue(preparing_sandbox(config), "Server did not become ready within 20s")
                    print("The controller is still preparing the private sandbox.", flush=True)
                    deadline = clock() + 20
                await asyncio.sleep(.05)
        client_token = config / "server-auth" / f"http_127_0_0_1_{port}.token"
        self.assertNotEqual(client_token.read_bytes(), (state/"server.token").read_bytes())
        project = root / "Terminal project"
        project.mkdir()
        (project / "observations.txt").write_bytes(OBSERVATIONS)
        run = await asyncio.create_subprocess_exec(
            bundle / "belltower", "run", "--server", base,
            "--connection", "handoff", "--no-setup", "--prompt", PROMPT, "--json", cwd=project,
            env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
        self.addAsyncCleanup(stop, run)
        out, err = await asyncio.wait_for(run.communicate(), 30)
        self.assertEqual(run.returncode, 0, err.decode())
        terminal = json.loads(out)
        private = terminal["session_id"]
        native_folder = root / "Native research Ω"
        native_folder.mkdir()
        (native_folder / "observations.txt").write_bytes(OBSERVATIONS)
        local = await asyncio.create_subprocess_exec(
            bundle / "belltower", "run", "--native", "--connection", "handoff", "--no-setup",
            "--prompt", PROMPT, "--json", cwd=native_folder, env=env,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
        self.addAsyncCleanup(stop, local)
        output, error = await asyncio.wait_for(local.communicate(), 30)
        self.assertEqual(local.returncode, 0, error.decode())
        native = json.loads(output)
        self.assertEqual(native["turn_status"], "awaiting_approval")
        self.assertIn(terminal["turn_status"], ("completed","awaiting_approval"), terminal)
        self.assertFalse((project / "figure.svg").exists())

        async with client(cookie_jar=DummyCookieJar()) as http:
            owner, guest = await login(http, origin, "first"), await login(http, origin, "second")
            async def hosts(account):
                result = await http.get(origin + "/connect/desktop/account", headers=account)
                return (await result.json())["hosts"]
            self.assertEqual(await hosts(owner), [])
            connect = await command("connect")
            self.addAsyncCleanup(stop, connect)
            async with asyncio.timeout(25):
                line = await connect.stdout.readline()
                if not line:
                    self.fail((await connect.stderr.read()).decode())
                self.assertIn(b"Open https://", line, line)
                fields = {key:value[0] for key,value in parse_qs(urlsplit(line.decode().split()[1]).fragment).items()}
                fields.pop("client")
                self.assertIn(fields["challenge"][:8].upper().encode(), await connect.stdout.readline())
                approved = await http.post(origin + "/connect/desktop/approve", headers=owner, data=fields | {"subject": PEOPLE["first"][0]})
                self.assertEqual(approved.status, 200)
                out, err = await connect.communicate()
                self.assertEqual(connect.returncode, 0, err)
                self.assertIn(b"Host online", out)
            pin = fields["pin"]
            visible = await hosts(owner)
            self.assertEqual([(h["pin"],h["name"],h["online"]) for h in visible], [(pin,"Lab Linux",True)])
            self.assertEqual(await hosts(guest), [])
            trust = ssl.create_default_context(cafile=str(state / "identity/host.pem"))
            async with signed_in(http, origin, pin, trust, owner) as mine, signed_in(http, origin, pin, trust, guest) as theirs:
                info = (await (await mine("GET", "/api/workspace")).json())["hosted"]
                space = info["space"]
                self.assertEqual(next(row["name"] for row in info["spaces"] if row["id"] == space), "Lab Linux")
                owner_space = next(row for row in info["spaces"] if row.get("host_folders"))
                await self.check_owner_folder(mine, theirs, owner_space["id"], project)
                personal = "/w/" + owner_space["id"]
                visible = (await (await mine("GET", personal + "/chats")).json())["sessions"]
                self.assertEqual(next(s for s in visible if s["session_id"] == native["session_id"])["project_root"],
                                 str(native_folder.resolve()))
                native_path = personal + "/sessions/" + native["session_id"]
                self.assertIn((await theirs("GET", native_path + "/directory")).status, (403,404))
                await self.approve_plot(mine, mine, native_path, PEOPLE["first"][0])
                self.assertTrue((native_folder / "figure.svg").is_file())
                path = "/w/" + space
                chats = (await (await mine("GET", path + "/chats")).json())["sessions"]
                opened = next(chat for chat in chats if chat["session_id"] == private)
                self.assertIn(opened["project_root"], ("/workspace","/no-files"))
                cli_path = f"{path}/sessions/{private}"
                location = await (await mine("GET", cli_path + "/location")).json()
                self.assertEqual(location["root_session_id"], private)
                self.assertEqual(location["active_branch_id"], terminal["branch_id"])
                if opened["project_root"] == "/no-files":
                    self.assertEqual(terminal["turn_status"],"completed")
                    self.assertEqual(terminal["assistant_text"],REPLY)
                    self.assertFalse(info["project_folders"])
                    self.assertEqual((await mine("GET", cli_path+"/file?path=observations.txt")).status,403)
                else:
                    self.assertEqual(terminal["turn_status"],"awaiting_approval")
                    uploaded = await mine("POST",cli_path+"/file?path=observations.txt",data=OBSERVATIONS)
                    self.assertEqual(uploaded.status,201)
                    await self.approve_plot(mine, mine, cli_path, PEOPLE["first"][0],
                                            uploads=[("observations.txt", OBSERVATIONS)])
                self.assertFalse((project / "figure.svg").exists())
                remote = await (await mine("POST", path + "/sessions", json={"audience": []})).json()
                self.assertTrue(remote["session"]["project_root"].startswith(opened["project_root"]))
                self.assertNotEqual(remote["session"]["session_id"], private)
                self.assertEqual((await theirs("GET", "/api/workspace?space=" + space)).status, 404)
                shared = await (await mine("POST", path + "/sessions", json={"display_name":"Review"})).json()
                invite = await (await mine("POST", f"/api/spaces/{space}/invite", json={})).json()
                token = parse_qs(urlsplit(invite["url"]).fragment)["invite"][0]
                self.assertEqual((await theirs("POST", "/join/" + token)).status, 303)
                # Reusing a connection still checks the requested chat's audience.
                check = f"/api/workspace?space={space}&task="
                shared_id = shared["session"]["session_id"]
                for client_get, task, expected in ((mine, private, private), (theirs, private, None),
                                                   (theirs, shared_id, shared_id)):
                    result = await (await client_get("GET", check + task)).json()
                    self.assertEqual(result["hosted"].get("visible_task"), expected)
                shared_path = path + "/sessions/" + shared_id
                note = {"branch_id":shared["branch"]["branch_id"], "message_id":str(uuid.uuid4()), "text":"From a collaborator"}
                self.assertEqual((await theirs("POST", shared_path + "/chat", json=note)).status, 200)
                self.assertIn(note["text"], await (await mine("GET", shared_path + "/chat/window")).text())
                self.assertEqual((await theirs("GET", shared_path + "/file?path=notes")).status, 403)
                if os.environ.get("BT_TEST_CONTAINER_WORKSPACE") == "1":
                    # No explicit preparation. Creating the first isolated folder does it.
                    await self.check_isolated_workspace(mine, theirs)
                    enable = await command("containers")
                    out, err = await asyncio.wait_for(enable.communicate(), 180)
                    if enable.returncode:
                        log = state / "host-setup.log"
                        self.fail(err.decode() + (log.read_text()[-1800:] if log.exists() else ""))
                    self.assertEqual(out.count(b"Shared containers are ready."), 1)
            off = await command("disconnect")
            await asyncio.wait_for(off.communicate(), 15)
            self.assertEqual(off.returncode, 0)
            self.assertFalse((await hosts(owner))[0]["online"])
            self.assertTrue(await healthy(base, state / "server.token"))

    async def approve_plot(self, reader, approver, path, subject, *, requester=None, uploads=()):
        async def window():
            response = await reader("GET", path + "/chat/window")
            self.assertEqual(response.status, 200, await response.text())
            page = await response.json()
            return sorted(page["events"] + page["context"], key=lambda row: row["seq_id"])

        async with asyncio.timeout(20):
            while True:
                events = await window()
                pending = [e for e in events if "ToolApprovalRequested" in e["payload"]]
                if pending:
                    break
                await asyncio.sleep(.05)
        messages = [row["payload"]["MessageAppended"]["message"] for row in events
                    if "MessageAppended" in row["payload"]]
        question, = [m for m in messages if m["role"] == "User" and m["parts"] == [{"Text": {"text": PROMPT}}]]
        if requester is not None:
            self.assertEqual(question["participant"], requester)
        directory = await approver("GET", path + "/directory")
        self.assertEqual(directory.status, 200)
        files = (await directory.json())["entries"]
        self.assertIn("observations.txt", files)
        self.assertNotIn("figure.svg", files)
        pending, = pending
        request = pending["payload"]["ToolApprovalRequested"]
        body = {"call_id": request["call_id"], "tool_name": "shell", "request_seq": pending["seq_id"],
                "decision": {"Approved": {"decided_at": pending["occurred_at"], "decided_by": "browser",
                                         "scope": "Once", "source": {"kind": "human"}}}}
        approved = await approver("POST", path + "/approve", json=body)
        self.assertEqual(approved.status, 202, await approved.text())
        async with asyncio.timeout(20):
            while True:
                events = await window()
                if REPLY in json.dumps(events):
                    break
                await asyncio.sleep(.05)
        decisions = [e["payload"]["ToolApprovalResolved"] for e in events if "ToolApprovalResolved" in e["payload"]]
        self.assertEqual([d["decision"]["Approved"]["decided_by"] for d in decisions], [subject])
        self.assertEqual([d["call_id"] for d in decisions], [request["call_id"]])
        self.check_plot_tools(events, request["call_id"], uploads)
        # Match portable fields shared by the live journal and the frozen archive.
        proof = {
            row["event_id"]: row for row in events
            if any(key in row["payload"] for key in ("ToolCallRequested", "ToolApprovalRequested", "ToolApprovalResolved", "ToolExecutionFinished"))
            or row["payload"].get("MessageAppended", {}).get("message") == question
        }
        for client in (reader, approver):
            figure = await client("GET", path + "/file?path=figure.svg")
            self.assertEqual(figure.status, 200)
            self.assertEqual(await figure.read(), FIGURE)
            trace = await client("GET", path + "/task.bttrace")
            self.assertEqual(trace.status, 200)
            with zipfile.ZipFile(io.BytesIO(await trace.read())) as archive:
                recorded = [json.loads(line)["event"]
                            for name in archive.namelist() if name.endswith("/events.jsonl")
                            for line in archive.read(name).splitlines()]
            by_id = {row["event_id"]: row for row in recorded}
            for event_id, live in proof.items():
                for field in ("session_id", "branch_id", "turn_id", "payload"):
                    self.assertEqual(by_id[event_id][field], live[field], (event_id, field))

    def check_plot_tools(self, events, approved_id, uploads):
        # The published installer predates upload journaling. Always require
        # receipts from candidates, including builds with the same version.
        calls = [e["payload"]["ToolCallRequested"] for e in events if "ToolCallRequested" in e["payload"]]
        results = [e["payload"]["ToolExecutionFinished"] for e in events if "ToolExecutionFinished" in e["payload"]]
        if self.published_without_receipts:
            uploads = ()
        recorded = [c for c in calls if c["tool_name"] == "upload_file"]
        self.assertEqual([c["arguments"] for c in recorded], [
            {"participant": PEOPLE["first"][0], "path": path, "size_bytes": len(data),
             "sha256": hashlib.sha256(data).hexdigest()} for path, data in uploads
        ])
        expected = [("upload_file", c["call_id"]) for c in recorded] + [("shell", approved_id)]
        self.assertEqual(len(set(expected)), len(expected))
        self.assertCountEqual([(c["tool_name"], c["call_id"]) for c in calls], expected)
        self.assertEqual([(r["tool_name"], r["call_id"]) for r in results], expected)
        for result in results:
            self.assertFalse(result["result"]["is_error"])
        for result, (path, _) in zip(results[:-1], uploads, strict=True):
            self.assertEqual(result["result"]["output"], {"status": 201, "path": path})

    async def check_owner_folder(self, mine, theirs, space, project):
        from time import monotonic

        base = f"/w/{space}"
        folders = await mine("GET", base + "/projects")
        self.assertEqual(folders.status, 200, await folders.text())
        self.assertIn(project.name, (await folders.json())["folders"])
        self.assertEqual((await mine("POST", f"/api/spaces/{space}/invite", json={})).status, 404)
        self.assertEqual((await mine("POST", base + "/sessions", json={"audience": None})).status, 403)
        created = await mine("POST", base + "/sessions", json={"audience": [], "project": project.name})
        self.assertEqual(created.status, 200, await created.text())
        session = (await created.json())["session"]
        self.assertEqual(session["project_root"], str(project.resolve()))
        path = base + "/sessions/" + session["session_id"]
        uploaded = await mine("POST", path + "/file?path=private.txt", data=b"owner only")
        self.assertEqual(uploaded.status, 201, await uploaded.text())
        self.assertEqual((project / "private.txt").read_bytes(), b"owner only")
        for endpoint in ("/api/workspace?space=" + space, base + "/projects", base + "/chats", path + "/file?path=private.txt"):
            self.assertIn((await theirs("GET", endpoint)).status, (403, 404))
        timings = []
        for _ in range(6):
            start = monotonic()
            read = await mine("GET", path + "/file?path=private.txt")
            self.assertEqual(await read.read(), b"owner only")
            timings.append(round((monotonic() - start) * 1000, 1))
        print("Routed owner reads on an established connection (ms)", timings, flush=True)

    async def check_isolated_workspace(self, mine, theirs):
        response = await mine("POST", "/api/spaces", json={"name": "Isolated lab"})
        self.assertEqual(response.status, 200, await response.text())
        space = (await response.json())["id"]
        try:
            response = await mine("POST", f"/w/{space}/sessions", json={"display_name": "Lab notes"})
            self.assertEqual(response.status, 200, await response.text())
            session = (await response.json())["session"]
            self.assertRegex(session["project_root"], r"^/workspace/Chat-[^/]+$")
            chat = session["session_id"]
            file = f"/w/{space}/sessions/{chat}/file?path=notes.txt"
            self.assertEqual((await mine("POST", file, data=b"Observation 1")).status, 201)
            invite = await (await mine("POST", f"/api/spaces/{space}/invite", json={})).json()
            token = parse_qs(urlsplit(invite["url"]).fragment)["invite"][0]
            self.assertEqual((await theirs("POST", "/join/" + token)).status, 303)
            self.assertEqual(await (await theirs("GET", file)).read(), b"Observation 1")
            path = f"/w/{space}/sessions/{chat}"
            uploaded = await mine("POST", path + "/file?path=observations.txt", data=OBSERVATIONS)
            self.assertEqual(uploaded.status, 201)
            location = await (await mine("GET", path + "/location")).json()
            message = {"role": "User", "parts": [{"Text": {"text": PROMPT}}], "message_id": str(uuid.uuid4()),
                       "created_at": [2026, 1, 0, 0, 0, 0, 0, 0, 0]}
            sent = await mine("POST", path + "/message", json={"branch_id": location["active_branch_id"], "message": message})
            self.assertEqual(sent.status, 202, await sent.text())
            await self.approve_plot(mine, theirs, path, PEOPLE["second"][0], requester=PEOPLE["first"][0],
                                    uploads=[("notes.txt", b"Observation 1"), ("observations.txt", OBSERVATIONS)])
        finally:
            removed = await mine("POST", f"/api/spaces/{space}/delete", json={})
            self.assertEqual(removed.status, 200, await removed.text())


if __name__ == "__main__":
    unittest.main()
