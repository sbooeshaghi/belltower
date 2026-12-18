"""Exercise the native journal across an owner client and an invited text-only client."""
import asyncio
import json
import os
from functools import partial
from pathlib import Path
import socket
import ssl
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import uuid

from aiohttp import ClientSession, web
from aiohttp.test_utils import TestClient, TestServer
from host import RouterIdentity
from test_native_account import identity, approve_process, command, run
import gateway
from linux_service import healthy, terminal_chat
from linux_workers import LinuxWorkspaces
from store import Store

SERVER = Path(os.environ.get("BT_SERVER_BIN", gateway.REPO / "target/debug/bt-server"))
OWNER = "0000-0000-0000-0001"
GUEST = "0000-0000-0000-0002"
ORIGIN = "https://router.example"


class PersonalChatAccessTests(unittest.IsolatedAsyncioTestCase):
    async def test_chat_only_invite_stays_chat_only_after_isolation_is_available(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.enterContext(patch.dict(os.environ, BELLTOWER_CONFIG_DIR=str(root)))
        (root / "server.token").write_text("fixture")
        old, new, branch = (str(uuid.uuid4()) for _ in range(3))
        sessions = [{"session_id": old, "project_root": "/no-files"},
                    {"session_id": new, "project_root": "/workspace/Paper"}]
        requests = []

        async def controller(request):
            self.assertEqual(request.headers["Authorization"], "Bearer fixture")
            requests.append(request.path)
            if request.path == "/server/info":
                return web.json_response({"workspace_root": "/workspace"})
            if request.path in ("/sessions", "/chats"):
                return web.json_response({"sessions": sessions})
            if request.path.endswith("/location"):
                return web.json_response({"root_session_id": request.path.split("/")[2], "active_branch_id": branch})
            return web.json_response({})

        upstream = web.Application()
        upstream.router.add_route("*", "/{path:.*}", controller)
        server = TestServer(upstream)
        await server.start_server()
        self.addAsyncCleanup(server.close)
        store = Store(root / "access.sqlite")
        space = store.personal_workspace(OWNER)
        for chat in (old, new):
            store.register_chat(space, chat, OWNER, [])
        token = store.invite(space, OWNER, root=old)
        factory = partial(LinuxWorkspaces, native_url=str(server.make_url("")).rstrip("/"), store=store, owner=OWNER)
        resources = partial(gateway.worker_resources, state=root, server=SERVER, image="unused",
                            connection="local", worker_factory=factory)
        app = gateway.application(store, resources, origin=ORIGIN, signin=SimpleNamespace(issuer=ORIGIN),
                                  initial_owner=OWNER, connection="local", credential_command=None)
        async with TestClient(TestServer(app)) as client:
            headers = {"Origin": ORIGIN, "Cookie": gateway.COOKIE + "=" + store.login(GUEST, GUEST),
                       "X-Belltower-Workspace": "1"}
            preview = await client.post("/api/invitations/preview", headers=headers, json={"token": token})
            details = await preview.json()
            self.assertFalse(details["guest_files"] or details["guest_agent"])
            store.join(token, GUEST)
            store.join(store.invite(space, OWNER, root=new), GUEST)
            base = "/w/" + space
            for suffix in ("", "?view=directory"):
                listing = await client.get(base + "/chats" + suffix, headers=headers)
                rows = {s["session_id"]: s for s in (await listing.json())["sessions"]}
                self.assertFalse(rows[old]["guest_files"] or rows[old]["guest_agent"])
                self.assertTrue(rows[new]["guest_files"] and rows[new]["guest_agent"])
            for chat, status in ((old, 403), (new, 200)):
                path = base + "/sessions/" + chat
                self.assertEqual((await client.get(path + "/directory", headers=headers)).status, status)
                body = {"branch_id": branch, "message": {"role": "User", "parts": [{"Text": {"text": "@agent help"}}]}}
                self.assertEqual((await client.post(path + "/message", headers=headers, json=body)).status, status)
            sent = await client.post(base + "/sessions/" + old + "/chat", headers=headers,
                                     json={"branch_id": branch, "text": "Hello"})
            self.assertEqual(sent.status, 200)
        self.assertEqual(requests.count("/sessions"), 1)
        self.assertNotIn("/sessions/" + old + "/message", requests)


@unittest.skipUnless(SERVER.is_file(), "Build bt-server or set BT_SERVER_BIN")
class PersonalWorkspaceTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        config = self.root / "config"
        self.project = self.root / "files"
        self.project.mkdir()
        (self.project / "Paper").mkdir()
        self.enterContext(patch.dict(os.environ, BELLTOWER_CONFIG_DIR=str(config), BELLTOWER_PROJECT_BASE=str(self.project)))
        env = dict(os.environ)
        authorize = await self.enterAsyncContext(identity(self.root,env))
        env["BELLTOWER_TRUSTED_NATIVE"] = "1"
        env.update(BELLTOWER_PROVIDER_CA_FILE=str(self.root / "router.pem"),
                   BELLTOWER_SERVICE_CONFIG=str(config), BELLTOWER_AUTH_STORE="file")
        self.enterContext(patch.dict(os.environ,env))
        launcher = SERVER.with_name("belltower")
        await approve_process(await command(launcher, env, self.root,"login","--device-auth"),authorize)
        async def logout():
            await run(await command(launcher,env,self.root,"logout"))
        self.addAsyncCleanup(logout)
        self.token = self.root / "server.token"
        self.token.write_text(str(uuid.uuid4()))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        self.native = f"http://127.0.0.1:{port}"
        self.port = port
        await self.start_server()
        self.store = Store(self.root / "access.sqlite")
        factory = partial(LinuxWorkspaces, native_url=self.native, store=self.store, owner=OWNER)
        resources = partial(gateway.worker_resources, state=self.root, server=SERVER, image="unused",
                            connection="local", worker_factory=factory)
        app = gateway.application(self.store, resources, origin=ORIGIN, signin=RouterIdentity(ORIGIN, "a"*64, ""),
                                  initial_owner=OWNER, connection="local",
                                  credential_command=partial(gateway.run_credential_command, launcher, self.root))
        self.client = TestClient(TestServer(app))
        await self.client.start_server()
        self.addAsyncCleanup(self.client.close)
        self.owner = self.headers(OWNER)
        self.guest = self.headers(GUEST)
        self.space = self.store.workspaces(OWNER)[0]["id"]
        self.base = "/w/" + self.space

    async def test_owner_registers_gateway_on_running_host(self):
        key = "fixture-gateway-key"
        calls = []
        redirected = []

        async def provider(request):
            if request.headers.get("Authorization") != "Bearer " + key:
                raise web.HTTPUnauthorized()
            if request.method == "GET":
                return web.json_response({"data": [{"id": "lab/model"}, {"id": "lab/other"}]})
            data = await request.json()
            calls.append(data["model"])
            chunk = {"choices": [{"index": 0, "delta": {"content": "Lab model answered"}, "finish_reason": "stop"}]}
            return web.Response(text="data: " + json.dumps(chunk) + "\n\ndata: [DONE]\n\n",
                                content_type="text/event-stream")

        async def anthropic(request):
            if request.headers.get("x-api-key") != key or not request.headers.get("anthropic-version"):
                raise web.HTTPUnauthorized()
            if request.path.startswith("/redirect/"):
                raise web.HTTPTemporaryRedirect(location="/unexpected")
            return web.json_response({"data": [{"id": "lab/claude", "type": "model"}]})

        async def unexpected(request):
            redirected.append(request.path)
            return web.json_response({"data": []})

        api = web.Application()
        api.router.add_get("/proxy/v1/models", provider)
        api.router.add_post("/proxy/v1/chat/completions", provider)
        api.router.add_get("/messages-api/v1/models", anthropic)
        api.router.add_get("/redirect/v1/models", anthropic)
        api.router.add_get("/unexpected", unexpected)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(self.root / "router.pem", self.root / "router.key")
        upstream = TestServer(api)
        await upstream.start_server(ssl=tls)
        self.addAsyncCleanup(upstream.close)
        target = dict(kind="model", id="Janelia", provider="openai-compatible",
                      endpoint=str(upstream.make_url("/proxy/v1")))

        async def request(path, body=None):
            response = (await self.client.get(path, headers=self.owner) if body is None
                        else await self.client.post(path, headers=self.owner, json=body))
            self.assertNotIn(key, await response.text())
            self.assertLess(response.status, 300, await response.text())
            return await response.json() if response.status != 202 else None

        admin = "/api/admin/credentials"
        catalog = self.base + "/connections?refresh=true"
        self.assertNotIn("Janelia", [c["id"] for c in (await request(catalog))["connections"]])
        add = dict(target=target, if_scope=(await request(admin))["custom_scope"], key=key)
        denied = await self.client.post(admin + "/custom", headers=self.guest, json=dict(add, action="discover"))
        self.assertEqual(denied.status, 404)
        alt = dict(target, id="Messages", provider="anthropic", endpoint=str(upstream.make_url("/messages-api")))
        self.assertEqual((await request(admin + "/custom", dict(add, target=alt, action="discover")))["models"],
                         ["lab/claude"])
        alt["endpoint"] = str(upstream.make_url("/redirect"))
        failed = await self.client.post(admin + "/custom", headers=self.owner,
                                        json=dict(add, target=alt, action="discover"))
        self.assertGreaterEqual(failed.status, 400)
        self.assertNotIn(key, await failed.text())
        self.assertFalse(redirected)
        self.assertFalse(any(row["id"] == "Messages" for row in (await request(admin))["credentials"]))
        found = await request(admin + "/custom", dict(add, action="discover"))
        self.assertEqual(found["models"], ["lab/model", "lab/other"])
        self.assertEqual(calls, [])
        saved = await request(admin + "/custom", dict(add, action="set", default_model="lab/other"))
        self.assertTrue(saved["credential"]["gateway"])
        [connection] = [c for c in (await request(catalog))["connections"] if c["id"] == "Janelia"]
        self.assertEqual(connection["default_model"], "lab/other")
        inventory = await request(self.base + "/models/connections/Janelia")
        self.assertTrue(inventory["connections"][0]["probe_ready"])
        created = await request(self.base + "/sessions", dict(connection_id="Janelia", audience=[],
                                display_name="Private model", model_id="lab/model"))
        self.assertEqual(created["session"]["connection_id"], "Janelia")
        path = self.base + "/sessions/" + created["session"]["session_id"]
        message = {"role": "User", "parts": [{"Text": {"text": "Hello"}}], "message_id": str(uuid.uuid4()),
                   "created_at": [2026, 1, 0, 0, 0, 0, 0, 0, 0]}
        await request(path + "/message", dict(branch_id=created["branch"]["branch_id"], message=message))
        for _ in range(100):
            if "Lab model answered" in json.dumps(await request(path + "/chat/window")):
                break
            await asyncio.sleep(.05)
        else:
            self.fail("Expected the streamed gateway reply in the hosted chat")
        self.assertEqual(set(calls), {"lab/model"})
        manage = admin + "/model/Janelia/"
        key = "fixture-rotated-key"
        updated = await request(manage + "set", dict(if_scope=saved["credential"]["scope"], key=key))
        scope = dict(if_scope=updated["credential"]["scope"])
        self.assertTrue((await request(manage + "test", scope))["tested"])
        await request(manage + "remove", scope)
        self.assertNotIn("Janelia", [c["id"] for c in (await request(catalog))["connections"]])

    @unittest.skipUnless(SERVER.with_name("bt-tui").is_file(), "Build the terminal client")
    async def test_terminal_and_service_check_independent_access_to_the_same_server(self):
        async def connections(*options):
            return await command(SERVER.with_name("bt-tui"), dict(os.environ), self.root,
                                 "--server", self.native + "/", *options, "connections")
        await run(await connections())
        stale = self.root / "other-client.token"
        stale.write_text(str(uuid.uuid4()))
        process = await connections("--token-file", str(stale))
        out, err = await asyncio.wait_for(process.communicate(), 10)
        self.assertNotEqual(process.returncode, 0)
        self.assertNotIn(stale.read_bytes(), out + err)
        self.assertTrue(await healthy(self.native, self.token))
        await run(await connections())

    async def test_native_destination_is_named_for_the_host(self):
        with patch.dict(os.environ, BELLTOWER_HOST_NAME="atlas"):
            response = await self.client.get("/api/workspace", headers=self.owner)
        hosted = (await response.json())["hosted"]
        native = next(row for row in hosted["spaces"] if row["id"] == self.space)
        self.assertTrue(native["native"])
        self.assertEqual(native["name"], "atlas")

    async def start_server(self):
        port = self.port
        self.server = await asyncio.create_subprocess_exec(str(SERVER), "--host", "127.0.0.1",
            "--port", str(port), "--join-token-file", str(self.token),
            stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL)
        self.addAsyncCleanup(self.stop_server)
        for _ in range(100):
            if await healthy(self.native, self.token):
                break
            await asyncio.sleep(.05)
        else:
            self.fail("The native server did not start")

    async def test_crash_after_native_commit_recovers_one_private_chat_and_folder(self):
        path = self.base + "/sessions"
        payload = {"request_id":str(uuid.uuid4()), "audience":[], "people_only":True}
        async def create():
            return await self.client.post(path, headers=self.owner, json=payload)

        with patch.object(self.store, "register_chat", side_effect=PermissionError()) as publish:
            self.assertEqual((await create()).status, 404)
            root = publish.call_args.args[1]
        await self.stop_server()
        await self.start_server()
        # Discard anything the original host might have remembered in memory.
        reopened = Store(self.store.path)
        self.assertIsNone(reopened.creation_receipt(self.space, OWNER, payload["request_id"]))
        listing = await self.client.get(self.base + "/chats", headers=self.owner)
        self.assertEqual((await listing.json())["sessions"], [])
        self.assertEqual(reopened.visible(self.space, OWNER), set())
        [folder] = self.project.glob("Chat-*")
        recovered = await create()
        self.assertEqual(recovered.status, 200, await recovered.text())
        created = await recovered.json()
        self.assertEqual(created["session"]["session_id"], root)
        self.assertEqual(Path(created["session"]["project_root"]), folder.resolve())
        self.assertEqual(created, await (await create()).json())
        self.assertEqual(list(self.project.glob("Chat-*")), [folder])
        self.assertEqual(reopened.visible(self.space, OWNER), {root})
        self.assertEqual(reopened.human_chats(self.space), {root})

    async def test_default_folders_are_per_chat_and_retries_keep_the_same_folder(self):
        async def create(**body):
            result = await self.client.post(self.base + "/sessions", headers=self.owner, json=body)
            self.assertEqual(result.status, 200, await result.text())
            return Path((await result.json())["session"]["project_root"])
        request = dict(request_id=str(uuid.uuid4()), display_name="Same title", audience=[])
        first = await create(**request)
        self.assertEqual(await create(**request), first)
        second = await create(**dict(request, request_id=str(uuid.uuid4())))
        self.assertNotEqual(first, second)
        for folder in (first, second):
            self.assertTrue(folder.is_dir())
            self.assertEqual(folder.parent, self.project.resolve())
        self.assertEqual(await create(display_name="Chosen", audience=[], project=""), self.project.resolve())

    def headers(self, subject):
        token = self.store.login(subject, subject, initial_owner=OWNER)
        return {"Origin": ORIGIN, "Cookie": gateway.COOKIE + "=" + token, "X-Belltower-Workspace":"1"}

    async def stop_server(self):
        if self.server.returncode is None:
            self.server.terminate()
        await self.server.wait()

    async def test_chat_link_preserves_target_and_messages_without_host_access(self):
        created = await self.client.post(self.base + "/sessions", headers=self.owner,
                                         json={"display_name":"Study group", "audience":[], "people_only":True})
        self.assertEqual(created.status, 200, await created.text())
        info = await created.json()
        root = info["session"]["session_id"]
        args = SimpleNamespace(url=self.native, token=self.token)
        self.assertEqual(await terminal_chat(args, self.store, self.space, OWNER, root), "Study group")
        with self.assertRaises(ValueError):
            await terminal_chat(args, self.store, self.space, OWNER, str(uuid.uuid4()))
        issue = await self.client.post(f"/api/spaces/{self.space}/chats/{root}/invite", headers=self.owner)
        self.assertEqual(issue.status, 200, await issue.text())
        token = (await issue.json())["url"].split("/")[-1]
        preview = await self.client.post("/api/invitations/preview", headers=self.guest, json={"token":token})
        self.assertEqual(preview.status, 200, await preview.text())
        details = await preview.json()
        self.assertTrue(details["people_only"])
        self.assertFalse(details["guest_agent"] or details["guest_files"])
        self.assertEqual((details["title"], details["task"]), ("Study group",root))
        joined = await self.client.post("/join/"+token, headers=self.guest, allow_redirects=False)
        self.assertEqual(joined.status, 303, await joined.text())
        self.assertEqual(joined.headers["Location"], f"/workspace?space={self.space}&task={root}")
        directory = await self.client.get(self.base + "/chats?view=directory", headers=self.guest)
        [chat] = (await directory.json())["sessions"]
        self.assertTrue(chat["people_only"])
        self.assertNotIn("folder", chat)
        path = self.base + "/sessions/" + root
        for suffix in ("/directory", "/file?path=readings.csv"):
            self.assertEqual((await self.client.get(path+suffix, headers=self.guest)).status, 403)
        message = {"branch_id":info["branch"]["branch_id"], "message_id":str(uuid.uuid4()), "text":"First observation"}
        posted = await self.client.post(path+"/chat", headers=self.guest, json=message)
        self.assertEqual(posted.status, 200, await posted.text())
        self.assertIn(message["text"], await (await self.client.get(path+"/chat/window", headers=self.owner)).text())
        self.assertEqual((await self.client.post(self.base+"/sessions", headers=self.guest, json={})).status, 403)
        self.assertEqual((await self.client.post(path+"/message", headers=self.owner, json={})).status, 403)

    async def test_same_journal_and_guest_permissions(self):
        private_token = self.root / "config" / "server-auth" / f"http_127_0_0_1_{self.port}.token"
        auth = {"Authorization":"Bearer " + private_token.read_text().strip(),
                "X-Belltower-Actor":GUEST}
        async with ClientSession() as cli:
            # The installation bearer cannot claim a gateway reservation or
            # assert another actor through a header or the request body.
            reserved = self.native + "/sessions/" + str(uuid.uuid4())
            denied = await cli.put(reserved, headers=auth, json={
                "connection_id":"local", "project_root":"", "approval_mode":"prompt"})
            self.assertEqual(denied.status, 403)
            response = await cli.post(self.native + "/sessions", headers=auth, json={
                "connection_id":"local", "project_root":str(self.project), "display_name":"From the terminal"})
            self.assertLess(response.status, 300, await response.text())
            opened = await response.json()
            private = opened["session"]["session_id"]
            private_path = self.native + "/sessions/" + private + "/chat"
            post = await cli.post(private_path, headers=auth, json={
                "branch_id":opened["branch"]["branch_id"], "participant":GUEST,
                "message_id":str(uuid.uuid4()), "text":"Private note", "participants":{GUEST:"Fake"}})
            self.assertEqual(post.status, 200, await post.text())
            events = (await (await cli.get(private_path + "/history", headers=auth)).json())["events"]
            [author] = [e["payload"]["MessageAppended"]["message"]["participant"] for e in events
                        if "MessageAppended" in e["payload"]]
            self.assertEqual(author, OWNER)
            self.assertFalse(any("SessionParticipantsRecorded" in e["payload"] for e in events))
            before = await self.client.get("/api/workspace", headers=self.guest)
            self.assertEqual(before.status, 404)
            listing = await self.client.get(self.base + "/chats", headers=self.owner)
            self.assertEqual([s["session_id"] for s in (await listing.json())["sessions"]], [private])
            owner_info = await self.client.get("/api/workspace", headers=self.owner)
            self.assertTrue((await owner_info.json())["hosted"]["project_folders"])
            folders = await self.client.get(self.base + "/projects", headers=self.owner)
            self.assertEqual((await folders.json())["folders"], ["Paper"])
            shared = await self.client.post(self.base + "/sessions", headers=self.owner,
                                             json={"display_name":"Together", "project":"Paper"})
            self.assertEqual(shared.status, 200, await shared.text())
            created = await shared.json()
            self.assertEqual(created["session"]["project_root"], str((self.project / "Paper").resolve()))
            root = created["session"]["session_id"]
            invite = self.store.invite(self.space, OWNER)
            self.store.redeem(invite, GUEST)
            info = await self.client.get("/api/workspace", headers=self.guest)
            guest = (await info.json())["hosted"]
            self.assertTrue(guest["text_only"])
            for headers, task, expected in (
                (self.owner, private, private), (self.guest, private, None),
                (self.guest, str(uuid.uuid4()), None), (self.guest, root, root),
            ):
                result = await self.client.get("/api/workspace", headers=headers,
                    params={"space": self.space, "task": task})
                self.assertEqual((await result.json())["hosted"].get("visible_task"), expected)
            self.assertFalse(guest["project_folders"])
            for suffix in ("", "?view=directory"):
                listing = await self.client.get(self.base + "/chats" + suffix, headers=self.guest)
                visible = (await listing.json())["sessions"]
                self.assertEqual([s["session_id"] for s in visible], [root])
                self.assertNotIn("project_root", visible[0])
                self.assertFalse(visible[0].get("folder"))
            directory = await self.client.get(self.base + "/chats?view=directory", headers=self.owner)
            chat = next(s for s in (await directory.json())["sessions"] if s["session_id"] == root)
            self.assertEqual(chat["folder"], "Paper")
            self.assertNotIn("project_root", chat)
            forbidden = await self.client.get(self.base + "/sessions/" + private + "/chat/window", headers=self.guest)
            self.assertIn(forbidden.status, (403,404))
            path = self.base + "/sessions/" + root
            message = {"branch_id": created["branch"]["branch_id"], "message_id":str(uuid.uuid4()), "text":"Hello from the other computer"}
            posted = await self.client.post(path + "/chat", headers=self.guest, json=message)
            self.assertEqual(posted.status, 200, await posted.text())
            history = await cli.get(self.native + "/sessions/" + root + "/chat/window", headers=auth)
            self.assertIn(message["text"], await history.text())
            for action in ("file?path=notes", "directory", "task.bttrace", "approvals"):
                denied = await self.client.get(path+"/"+action, headers=self.guest)
                self.assertEqual(denied.status, 403, action)
            for action in ("terminal", "message", "spawn", "approve", "answer", "cancel", "budget", "approval-mode", "name"):
                denied = await self.client.post(path+"/"+action, headers=self.guest)
                self.assertEqual(denied.status, 403, action)
            for action in ("projects", "connections"):
                self.assertEqual((await self.client.get(self.base+"/"+action, headers=self.guest)).status, 403, action)
            extra = await self.client.post("/api/spaces", headers=self.owner, json={"name":"Isolated"})
            self.assertEqual(extra.status,409)
            self.assertIn("prepared when you create",await extra.text())
