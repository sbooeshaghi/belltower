"""Exercise the native journal across an owner client and an invited text-only client."""
import asyncio
import os
from functools import partial
from pathlib import Path
import socket
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import uuid

from aiohttp import ClientSession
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
        self.store = Store(self.root / "access.sqlite")
        factory = partial(LinuxWorkspaces, native_url=self.native, store=self.store, owner=OWNER)
        resources = partial(gateway.worker_resources, state=self.root, server=SERVER, image="unused",
                            connection="local", worker_factory=factory)
        app = gateway.application(self.store, resources, origin=ORIGIN, signin=RouterIdentity(ORIGIN, "a"*64, ""),
                                  initial_owner=OWNER, connection="local", credential_command=None)
        self.client = TestClient(TestServer(app))
        await self.client.start_server()
        self.addAsyncCleanup(self.client.close)
        self.owner = self.headers(OWNER)
        self.guest = self.headers(GUEST)
        self.space = self.store.workspaces(OWNER)[0]["id"]
        self.base = "/w/" + self.space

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
        auth = {"Authorization": "Bearer " + self.token.read_text()}
        async with ClientSession() as cli:
            response = await cli.post(self.native + "/sessions", headers=auth, json={
                "connection_id":"local", "project_root":str(self.project), "display_name":"From the terminal"})
            self.assertLess(response.status, 300, await response.text())
            private = (await response.json())["session"]["session_id"]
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
