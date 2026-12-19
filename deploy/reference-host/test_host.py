"""Black-box checks for the hosted sign-in, workspace, and chat contract."""

import asyncio
import base64
import io
import hashlib
import json
import os
import sqlite3
import tempfile
import time
import unittest
import uuid
import zipfile
from contextlib import closing
from functools import partial
from pathlib import Path
from urllib.parse import parse_qs, urlparse
from unittest.mock import AsyncMock, Mock, patch

from aiohttp import ClientPayloadError, ClientSession, web
from aiohttp.test_utils import TestClient, TestServer
import gateway
from gateway import COOKIE, FLOW, application
from identity import AuthorLink
from store import Store, digest
from workers import REPO, Workers

ORIGIN = "https://lab.example"
OWNER = "0000-0000-0000-0001"


class HostedCase(unittest.IsolatedAsyncioTestCase):
    def signin(self, issuer):
        return AuthorLink(issuer)

    async def asyncSetUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.store = Store(self.base / "access.db")

        self.author = web.Application()
        self.provider_routes = {}

        async def provider(request):
            path = "/sessions/{id}" if request.method == "PUT" and request.path.startswith("/sessions/") else request.path
            return await self.provider_routes[request.method, path](request)

        self.author.router.add_route("*", "/{path:.*}", provider)
        upstream = TestServer(self.author)
        await upstream.start_server()
        self.addAsyncCleanup(upstream.close)
        self.issuer = str(upstream.make_url("/")).rstrip("/")

        async def resources(app):
            async with ClientSession() as http:
                app["http"] = http
                workers = Workers(
                    self.base,
                    http,
                    connection="local",
                    server=os.environ.get(
                        "BT_SERVER_BIN", REPO / "target/debug/bt-server"
                    ),
                    image=os.environ.get("BT_WORKER_IMAGE", "belltower-workspace"),
                )
                app["workers"] = workers
                try:
                    yield
                finally:
                    await workers.close()

        self.launcher = self.base / "belltower"
        self.app = application(
            self.store,
            resources,
            origin=ORIGIN,
            signin=self.signin(self.issuer),
            initial_owner=OWNER,
            connection="local",
            credential_command=partial(gateway.run_credential_command, self.launcher, self.base),
        )
        self.client = TestClient(TestServer(self.app))
        await self.client.start_server()
        self.addAsyncCleanup(self.client.close)


class HostedTests(HostedCase):
    async def test_sign_in_and_trace_viewer_use_shared_sather_assets(self):
        sign_in = await self.client.get("/workspace")
        self.assertIn('src="/workspace/sather/clock.mjs"', await sign_in.text())
        for prefix in ("/workspace/sather/", "/viewer/sather/"):
            for name, mime in (("Sather-16.svg", "image/svg+xml"), ("clock.mjs", "text/javascript")):
                response = await self.client.get(prefix + name)
                self.assertEqual(response.status, 200)
                self.assertEqual(response.content_type, mime)
            self.assertEqual((await self.client.get(prefix + "unknown.svg")).status, 404)

    async def test_only_host_owner_controls_storage_even_in_another_members_folder(self):
        def sign_in(subject):
            return {"Cookie": COOKIE + "=" + self.store.login(subject, subject),
                    "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
        owner, member = sign_in(OWNER), sign_in("Member")
        space = self.store.create("Member", "Research")
        self.store.redeem(self.store.invite(space, "Member"), OWNER)
        path = f"/w/{space}/storage"
        limits = {"folder_mib": 123, "reserve_mib": 25}

        async def measure(request):
            self.assertEqual(request.headers["Authorization"], "Bearer controller")
            if request.method == "POST":
                self.assertEqual(await request.json(), limits)
            return web.json_response({"limits": limits, "free_bytes": 12345, "used_bytes": 10})

        for method in ("GET", "POST"):
            self.provider_routes[method, "/storage"] = measure
        with patch.object(self.app["workers"], "get", return_value=(self.issuer, "controller")) as worker:
            for method in ("GET", "POST"):
                response = await self.client.request(method, path, headers=member, json=limits)
                self.assertEqual(response.status, 403)
            worker.assert_not_called()
            for method in ("GET", "POST"):
                response = await self.client.request(method, path, headers=owner,
                                                     json=limits if method == "POST" else None)
                self.assertEqual(response.status, 200)
                self.assertEqual((await response.json())["limits"], limits)

    async def test_lost_join_redirect_recovers_only_for_recipient_while_shared(self):
        self.store.login("Owner", "Owner")
        def headers(person):
            return {"Cookie": COOKIE + "=" + self.store.login(person, person), "Origin": ORIGIN}
        guest, other = headers("Guest"), headers("Other")
        space = self.store.create("Owner", "Study")
        path = "/join/" + self.store.invite(space, "Owner")
        for method in ("POST", "GET", "POST"):
            response = await self.client.request(method, path, headers=guest, allow_redirects=False)
            self.assertEqual(response.status, 303)
            self.assertEqual(response.headers["Location"], f"/workspace?space={space}")
        self.assertEqual((await self.client.get(path, headers=other, allow_redirects=False)).status, 400)
        self.store.stop_sharing(space, "Owner")
        self.assertEqual((await self.client.post(path, headers=guest, allow_redirects=False)).status, 400)

    async def test_chat_link_grants_messages_and_file_reads_in_one_root_without_host_membership(self):
        def login(name):
            return {"Cookie": COOKIE + "=" + self.store.login(name, name), "Origin": ORIGIN,
                    "X-Belltower-Workspace": "1"}
        owner, guest, other = map(login, ("Owner", "Guest", "Other"))
        space = self.store.create("Owner", "Study")
        root, hidden, branch = (str(uuid.uuid4()) for _ in range(3))
        self.store.register_chat(space, root, "Owner", [])
        self.store.register_chat(space, hidden, "Owner", None)
        self.store.redeem(self.store.invite(space, "Owner"), "Other")
        api = f"/api/spaces/{space}/chats/{root}/invite"
        issued = await (await self.client.post(api, headers=owner)).json()
        token = issued["url"].split("/")[-1]
        preview = "/api/invitations/preview"
        sessions = [{"session_id": root, "display_name": "Paper"}, {"session_id": hidden}]
        with patch.object(self.app["workers"], "conversation_rows", return_value=sessions):
            details = await (await self.client.post(preview, headers=guest, json={"token":token})).json()
            self.assertEqual((details["title"], details["task"], details["owner"]), ("Paper", root, "Owner"))
            self.assertFalse(self.store.visible(space, "Guest"))
        self.assertTrue(details["guest_agent"] and details["guest_files"])
        chat = f"/w/{space}/sessions/{root}"
        with patch.object(self.app["workers"], "get") as worker:
            initial = await (await self.client.get(chat+"/audience", headers=owner)).json()
            self.assertEqual(self.store.chat_sizes(space), {root:1, hidden:2})
            watch = asyncio.create_task(self.client.get(chat+"/audience?after="+initial["revision"], headers=owner))
            async with asyncio.timeout(2):
                while not self.app["audience_changes"]:
                    await asyncio.sleep(.01)
            worker.assert_not_called()
        for attempt in (guest, guest, other):
            result = await self.client.post("/join/" + token, headers=attempt, allow_redirects=False)
            if attempt == other:
                self.assertEqual(result.status, 400)
            else:
                self.assertEqual(result.status, 303)
                self.assertEqual(result.headers["Location"], f"/workspace?space={space}&task={root}")
        change = await (await asyncio.wait_for(watch, 2)).json()
        self.assertNotEqual(initial["revision"], change["revision"])
        self.assertEqual({r["name"] for r in change["readers"]}, {"Owner", "Guest"})
        self.assertEqual(self.store.chat_sizes(space), {root:2, hidden:2})
        self.assertEqual(Store(self.store.path).visible(space, "Guest"), {root})
        self.assertEqual(self.store.visible(space, "Other"), {hidden})
        with patch.object(self.app["signin"], "refresh_names"):
            data = await (await self.client.get(f"/api/workspace?space={space}&task={root}", headers=guest)).json()
        hosted = data["hosted"]
        self.assertEqual(hosted["visible_task"], root)
        for unavailable in (hidden, str(uuid.uuid4())):
            check = await self.client.get(f"/api/workspace?space={space}&task={unavailable}", headers=guest)
            self.assertNotIn("visible_task", (await check.json())["hosted"])
        self.assertTrue(hosted["chat_only"] and hosted["text_only"])
        self.assertFalse(hosted["manage_storage"])
        self.assertFalse(hosted["can_create"] or hosted["project_folders"] or hosted["members"])
        path = f"/w/{space}/"
        chat = path + "sessions/" + root
        with patch.object(self.app["workers"], "get") as worker:
            for url in [api, "/api/spaces", path+"sessions", path+"direct", path+"storage",
                        chat+"/file?path=new.csv", chat+"/terminal", chat+"/approve", chat+"/spawn", chat+"/approval-mode",
                        path+"sessions/"+hidden+"/message"]:
                self.assertIn((await self.client.post(url, json={}, headers=guest)).status, [403, 404], url)
            private = path+"sessions/"+hidden
            for url in [path+"projects", path+"storage", private+"/directory", private+"/file?path=sample.csv",
                        private+"/chat/window", chat+"/task.bttrace", chat+"/subagents/stream?"+hidden+"=0"]:
                self.assertIn((await self.client.get(url, headers=guest)).status, [403, 404], url)
            worker.assert_not_called()

        async def location(request):
            return web.json_response({"root_session_id":root, "active_branch_id":branch})
        async def message(request):
            envelope = await request.json()
            self.assertEqual(envelope["participants"], {"Guest":"Guest", "Owner":"Owner"})
            body = envelope["request"]
            if "message" in body:
                self.assertNotIn("participant", body["message"])
            else:
                self.assertEqual(body["participant"], request.headers["X-Belltower-Actor"])
            return web.json_response({"actor": request.headers["X-Belltower-Actor"]})
        self.provider_routes["GET", f"/sessions/{root}/location"] = location
        self.provider_routes["POST", f"/sessions/{root}/chat"] = message
        self.provider_routes["POST", f"/sessions/{root}/message"] = message
        with patch.object(self.app["workers"], "get", return_value=(self.issuer, "fixture")):
            async def chats(request):
                self.assertEqual(request.query["activity_for"], "Guest")
                return web.json_response({"sessions": sessions, "incoming": {root:13, hidden:14},
                                          "agent_replies": {root:13, hidden:14}})
            self.provider_routes["GET", "/chats"] = chats
            listing_response = await self.client.get(path+"chats?activity_for=Owner", headers=guest)
            activity = await listing_response.json()
            self.assertEqual(activity["incoming"], {root:13})
            self.assertEqual(activity["agent_replies"], {root:13})

            async def listing(request):
                return web.json_response({"entries":["sample.csv"], "more":False})
            async def preview_file(request):
                return web.Response(body=b"count\n3\n" if request.query.get("path") == "sample.csv" else b"")
            self.provider_routes["GET", f"/sessions/{root}/directory"] = listing
            self.provider_routes["GET", f"/sessions/{root}/file"] = preview_file
            files = await self.client.get(chat+"/directory", headers=guest)
            self.assertEqual((await files.json())["entries"], ["sample.csv"])
            for suffix in ("", "&download=file"):
                file = await self.client.get(chat+"/file?path=sample.csv"+suffix, headers=guest)
                self.assertEqual(await file.read(), b"count\n3\n")
            sent = await self.client.post(chat+"/chat", headers=guest,
                json={"text":"hello", "participant":"Owner", "branch_id":branch, "participants":{"Other":"Fake"}})
            self.assertEqual((await sent.json())["actor"], "Guest")
            body = {"branch_id":branch, "message":{"role":"User", "participant":"Owner",
                    "parts":[{"Text":{"text":"@agent count rows"}}]}}
            asked = await self.client.post(chat+"/message", headers=guest, json=body)
            self.assertEqual((await asked.json())["actor"], "Guest")
            for actor in (owner, guest):
                # The same owner can still read via the shared host view.
                # A private account task must stop exposing this folder after an invitation.
                for path in ("/directory?private=1", "/file?path=sample.csv&private=1", "/workflow?private=1"):
                    rejected = await self.client.get(chat+path, headers=actor)
                    self.assertIn(rejected.status, (403, 404))
                upload = await self.client.post(chat+"/file?path=new.csv&private=1", headers=actor, data=b"no")
                self.assertIn(upload.status, (403, 404))
                rejected = await self.client.post(chat+"/message?private=1", headers=actor, json=body)
                self.assertIn(rejected.status, (403, 404))
            for invalid in [dict(body, branch_id=hidden), dict(body, message={
                    "role":"User", "parts":[{"Text":{"text":"just saying hi to `@agent` in code"}}]})]:
                rejected = await self.client.post(chat+"/message", headers=guest, json=invalid)
                self.assertIn(rejected.status, (403, 404))
            for actor in (owner, guest):
                audience = await (await self.client.get(chat+"/audience", headers=actor)).json()
                self.assertEqual({a["subject"] for a in audience["readers"]}, {"Owner", "Guest"})


    async def test_personal_chat_invitation_keeps_its_scope_across_workspace_join(self):
        space = self.store.personal_workspace(OWNER)
        invited, human, shared, branch = (str(uuid.uuid4()) for _ in range(4))
        self.store.register_chat(space, invited, OWNER, [])
        self.store.register_chat(space, human, OWNER, [], people_only=True)
        self.store.register_chat(space, shared, OWNER, None)
        workers = self.app["workers"]

        async def location(request):
            return web.json_response({"root_session_id":invited, "active_branch_id":branch})

        async def directory(request):
            return web.json_response({"entries":["sample.csv"]})

        async def message(request):
            body = (await request.json())["request"]
            self.assertNotIn("participant", body["message"])
            return web.json_response({"actor": request.headers["X-Belltower-Actor"]})

        async def listing(request):
            return web.json_response({"sessions": [{"session_id":root} for root in (invited, human, shared)]})

        self.provider_routes.update({
            ("GET", "/chats"): listing,
            ("GET", f"/sessions/{invited}/location"): location,
            ("POST", f"/sessions/{invited}/message"): message,
            **{("GET", f"/sessions/{root}/directory"): directory for root in (invited, human)},
        })
        path = f"/w/{space}"

        async def check(headers, joined):
            result = await self.client.get(f"/api/workspace?space={space}", headers=headers)
            hosted = (await result.json())["hosted"]
            self.assertEqual(hosted["chat_only"], not joined)
            self.assertTrue(hosted["text_only"])
            rows = await (await self.client.get(path+"/chats", headers=headers)).json()
            rows = {row["session_id"]: row for row in rows["sessions"]}
            self.assertEqual(set(rows), {invited, human, shared} if joined else {invited, human})
            self.assertTrue(rows[invited]["guest_files"] and rows[invited]["guest_agent"])
            self.assertTrue(rows[human]["guest_files"])
            self.assertFalse(rows[human]["guest_agent"])
            if joined:
                self.assertFalse(rows[shared].get("guest_files"))
                self.assertFalse(rows[shared].get("guest_agent"))
            for root, expected in ((invited, 200), (human, 200), (shared, 403 if joined else 404)):
                response = await self.client.get(f"{path}/sessions/{root}/directory", headers=headers)
                self.assertEqual(response.status, expected)
            for root, text, expected in ((invited, "@agent count rows", 200),
                                         (invited, "Count rows", 403), (human, "@agent count rows", 403),
                                         (shared, "@agent count rows", 403 if joined else 404)):
                response = await self.client.post(f"{path}/sessions/{root}/message", headers=headers,
                    json={"branch_id":branch,"message":{"role":"User","parts":[{"Text":{"text":text}}]}})
                self.assertEqual(response.status, expected, await response.text())
                if expected == 200:
                    self.assertEqual((await response.json())["actor"], headers["X-Belltower-Participant"])
            self.assertEqual((await self.client.get(path+"/projects", headers=headers)).status, 403)

        with (patch.object(self.app["signin"], "refresh_names"),
              patch.object(workers, "personal", space, create=True),
              patch.object(workers, "project", return_value="/workspace", create=True),
              patch.object(workers, "catalog_lock", asyncio.Lock(), create=True),
              patch.object(workers, "get", return_value=(self.issuer, "fixture"))):
            for actor, member_first in (("Guest", False), ("Member", True)):
                cookie = self.store.login(actor, actor)
                headers = {"Cookie": COOKIE+"="+cookie, "Origin": ORIGIN, "X-Belltower-Workspace":"1",
                           "X-Belltower-Participant": actor}
                if member_first:
                    self.store.join(self.store.invite(space, OWNER), actor)
                for root in (invited, human):
                    self.store.join(self.store.invite(space, OWNER, root=root), actor)
                await check(headers, member_first)
                if not member_first:
                    self.store.join(self.store.invite(space, OWNER), actor)
                    await check(headers, True)

    async def test_membership_loss_during_startup_does_not_turn_a_guest_into_an_approver(self):
        self.store.login("Owner", "Owner")
        login = self.store.login("Member", "Member")
        headers = {"Cookie": COOKIE + "=" + login, "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
        space = self.store.create("Owner", "Study")
        root = str(uuid.uuid4())
        self.store.register_chat(space, root, "Owner", [])
        self.store.join(self.store.invite(space, "Owner", root=root), "Member")
        self.store.join(self.store.invite(space, "Owner"), "Member")

        async def downgrade(_):
            with self.store.connect() as db:
                db.execute("DELETE FROM members WHERE workspace=? AND subject='Member'", (space,))
            return self.issuer, "controller"

        with patch.object(self.app["workers"], "get", side_effect=downgrade):
            result = await self.client.post(f"/w/{space}/sessions/{root}/approve", headers=headers,
                                            json={"decision": {"Approved": {}}})
            self.assertEqual(result.status, 404)
            self.assertTrue(self.store.can_view(space, "Member", root))

    async def test_logout_between_native_commit_and_registration_preserves_private_reservation(self):
        login = self.store.login("Owner", "Owner")
        headers = {"Cookie": COOKIE + "=" + login, "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
        space = self.store.create("Owner", "Study")
        request_id = str(uuid.uuid4())
        payload = {"request_id":request_id, "audience":[]}
        roots = []
        async def create(request):
            roots.append(request.path.split("/")[-1])
            if len(roots) == 1:
                self.store.logout(login)
            return web.json_response({"session": {"session_id": roots[-1]}})

        path = f"/w/{space}/sessions"
        self.provider_routes["PUT", "/sessions/{id}"] = create
        with patch.object(self.app["workers"], "get", return_value=(self.issuer, "controller")):
            self.assertEqual((await self.client.post(path, headers=headers, json=payload)).status, 401)
            self.assertEqual(self.store.visible(space, "Owner"), set())
            headers["Cookie"] = COOKIE + "=" + self.store.login("Owner", "Owner")
            changed = await self.client.post(path, headers=headers, json=dict(payload, audience=None))
            self.assertEqual(changed.status, 409)
            self.assertEqual((await self.client.post(path, headers=headers, json=payload)).status, 200)
            self.assertEqual(roots, [roots[0], roots[0]])
            self.assertEqual(self.store.visible(space, "Owner"), set(roots))

    async def test_first_message_creation_retry_keeps_one_private_root(self):
        cookie = self.store.login("owner", "Owner")
        space = self.store.create("owner", "Drafts")
        headers = {"Cookie": COOKIE + "=" + cookie, "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
        request_id = str(uuid.uuid4())
        payload = {"request_id": request_id, "display_name": "Check the result", "audience": [], "project": "Paper/Proofs", "model_id": "lab/model"}
        path = f"/w/{space}/sessions"
        creations = []

        async def create(request):
            body = await request.json()
            self.assertNotIn("request_id", body)
            self.assertEqual(body["project_root"], "/workspace/Paper/Proofs")
            self.assertEqual(body["model_id"], "lab/model")
            root, branch = request.path.split("/")[-1], str(uuid.uuid4())
            self.assertNotEqual(root, request_id)
            creations.append(root)
            return web.json_response({"session": {"session_id": root}, "branch": {"branch_id": branch}})

        async def folders(request):
            self.assertEqual(request.query["path"], "Paper/Proofs")
            return web.json_response({"folders": [], "after": None})

        self.provider_routes["GET", "/projects"] = folders
        self.provider_routes["PUT", "/sessions/{id}"] = create
        with patch.object(self.app["workers"], "get", return_value=(self.issuer, "test")):
            for bad in ("/etc", "../other", "valid/../other", "links//unsafe", 12):
                rejected = await self.client.post(path, headers=headers, json={**payload, "project": bad})
                self.assertEqual(rejected.status, 400)
            first, retry = await asyncio.gather(*(self.client.post(path, headers=headers, json=payload) for _ in range(2)))
            self.assertEqual(first.status, 200)
            self.assertEqual(await first.json(), await retry.json())
            self.assertEqual(len(creations), 1)
            self.assertEqual(self.store.visible(space, "owner"), set(creations))
            changed = await self.client.post(path, headers=headers, json={**payload, "audience": None})
            self.assertEqual(changed.status, 409)
            self.assertIsNone(self.store.creation_receipt(space, "another-person", request_id))
            self.store.delete_chat(space, creations[0], "owner")
            self.assertIsNone(self.store.creation_receipt(space, "owner", request_id))
            deleted = await self.client.post(path, headers=headers, json=payload)
            self.assertEqual(deleted.status, 410)
            self.assertEqual(self.store.visible(space, "owner"), set())
            self.assertEqual(len(creations), 1)

    async def test_installation_credentials_require_site_owner_and_same_origin(self):
        def headers(subject):
            return {
                "Cookie": COOKIE + "=" + self.store.login(subject, subject),
                "Origin": ORIGIN, "X-Belltower-Workspace": "1",
            }

        owner, other, member = headers(OWNER), headers("other"), headers("member")
        space = self.store.create("other", "Owned by someone else")
        self.store.redeem(self.store.invite(space, "other"), OWNER)
        self.store.redeem(self.store.invite(space, "other"), "member")
        base = "/api/admin/credentials"
        with patch.object(self.app["signin"], "refresh_names"):
            for login, can_manage in ((owner, True), (other, False), (member, False)):
                info = await (await self.client.get("/api/workspace", headers=login)).json()
                self.assertIs(info["hosted"]["account"]["can_manage_provider_keys"], can_manage)
                self.assertEqual(info["hosted"]["host_owner"]["subject"], OWNER)
                self.assertEqual(info["hosted"]["spaces"][0]["owner"], "other")

        # No belltower executable exists in this fixture. A successful authorization
        # check on a denied request would instead try it and return a service error.
        for login, status in ((other, 404), (member, 404), ({"Origin": ORIGIN}, 401)):
            self.assertEqual((await self.client.get(base, headers=login)).status, status)
            self.assertEqual((await self.client.post(base + "/custom", headers=login, json={})).status, status)
            for action in ("set", "test", "remove", "allow", "disconnect"):
                res = await self.client.post(base + "/search/exa/" + action, headers=login, json={})
                self.assertEqual(res.status, status)

        path = base + "/model/openrouter/set"
        for invalid in (
            {**owner, "Origin": "https://other.example"},
            {k: v for k, v in owner.items() if k != "Origin"},
            {k: v for k, v in owner.items() if k != "X-Belltower-Workspace"},
        ):
            self.assertEqual((await self.client.post(path, headers=invalid, json={"key": "test"})).status, 403)
            self.assertEqual((await self.client.post(base + "/custom", headers=invalid, json={})).status, 403)
        self.assertEqual((await self.client.get(base, headers={**owner, "X-Belltower-Participant": "other"})).status, 401)
        self.assertEqual((await self.client.get(base, headers={**owner, "Origin": "https://other.example"})).status, 403)

        with patch.object(self.app["workers"], "get", return_value=("http://127.0.0.1:1", "test")):
            self.assertEqual((await self.client.get("/w/" + space + base, headers=owner)).status, 404)
            self.assertEqual((await self.client.post("/w/" + space + path, headers=owner, json={})).status, 404)

        for body in ({}, {"key": "a" * 8193}, {"key": "a\nb"}, {"key": "a", "subject": OWNER}, {"key": "a", "if_scope": "--help"}):
            self.assertEqual((await self.client.post(path, headers=owner, json=body)).status, 400)
        self.assertEqual((await self.client.post(path, headers=owner, data="value")).status, 415)
        async def chunks():
            for _ in range(5):
                yield b"a" * 16384
        response = await self.client.post(path, headers={**owner, "Content-Type": "application/json"}, data=chunks())
        self.assertEqual(response.status, 413)

    async def test_installation_credentials_use_native_cli_and_only_return_status(self):
        headers = {
            "Cookie": COOKIE + "=" + self.store.login(OWNER, OWNER),
            "Origin": ORIGIN, "X-Belltower-Workspace": "1",
        }
        base = "/api/admin/credentials"
        secret = "private-fixture-sentinel"
        row = {"kind": "model", "id": "openrouter", "label": "OpenRouter", "source": "stored", "scope": "a" * 64,
               "writable": True, "configured": True, "stored": True, "account_available": False}
        # Model and search secrets belong to the same site CLI used by bt-host.
        with patch("gateway.asyncio.create_subprocess_exec", new_callable=AsyncMock) as start:
            async def run(action, kind=None, id_=None, *, fail=False, conflict=False):
                public = {**row, "kind": kind or row["kind"], "id": id_ or row["id"]}
                entry = {**public, "private": secret}
                data = {"credentials": [entry]} if action == "list" else {"credential": entry}
                if action == "test":
                    data["tested"] = True
                output = secret.encode() if fail else json.dumps(data).encode()
                if conflict:
                    output = b'{"error":"scope_changed"}\n'
                proc = Mock(returncode=int(fail or conflict), communicate=AsyncMock(return_value=(output, None)))
                start.return_value = proc
                args = [action]
                key = secret.encode() if action == "set" else None
                if action == "list":
                    res = await self.client.get(base, headers=headers)
                else:
                    args += [kind, id_, "--if-scope", row["scope"]]
                    body = {"if_scope": row["scope"]}
                    if action == "set":
                        body["key"] = secret
                    res = await self.client.post(f"{base}/{kind}/{id_}/{action}", headers=headers, json=body)
                self.assertEqual(start.call_args.args, (str(self.launcher), "credentials", *args))
                options = start.call_args.kwargs
                self.assertEqual(options["stdin"], asyncio.subprocess.PIPE if key else asyncio.subprocess.DEVNULL)
                self.assertEqual(options["stderr"], asyncio.subprocess.DEVNULL)
                self.assertEqual(options["env"]["BELLTOWER_CONFIG_DIR"], str(self.base / "provider"))
                self.assertEqual(options["env"]["BELLTOWER_AUTH_STORE"], "file")
                self.assertNotIn(secret, options["env"].values())
                proc.communicate.assert_awaited_once_with(key)
                self.assertEqual(res.status, 409 if conflict else 400 if fail else 200)
                self.assertNotIn(secret, await res.text())
                if not fail and not conflict:
                    expected = {"credentials": [public]} if action == "list" else {"credential": public}
                    if action == "test":
                        expected["tested"] = True
                    self.assertEqual(await res.json(), expected)

            await run("list")
            await run("allow", "model", "openrouter", conflict=True)
            for kind, id_ in (("model", "openrouter"), ("search", "exa")):
                for action in ("set", "allow", "disconnect", "test", "remove"):
                    await run(action, kind, id_)
            await run("test", "search", "exa", fail=True)

    async def test_stopped_journals_are_visible_before_their_first_upgrade(self):
        workers = self.app["workers"]
        space, root = str(uuid.uuid4()), str(uuid.uuid4())
        for folder in (space, "messages"):
            path = workers.root / folder / "journal.sqlite"
            path.parent.mkdir()
            with closing(sqlite3.connect(path)) as db, db:
                db.executescript("""
                    CREATE TABLE sessions(session_id, display_name, updated_at, project_root, parent_session_id);
                    CREATE TABLE chat_titles(session_id, title);
                    CREATE TABLE events(event_id, session_id, seq_id, event_kind);
                    CREATE TABLE message_projection(event_id, content_json, role);
                    INSERT INTO message_projection VALUES (1, '{"participant":"guest"}', 'User');
                """)
                db.execute("INSERT INTO sessions VALUES (?, 'First post', 'today', '/project', NULL)", (root,))
                db.execute("INSERT INTO chat_titles VALUES (?, 'A chat')", (root,))
                db.execute("INSERT INTO events VALUES (1, ?, 2, 'message.appended')", (root,))
            before = path.read_bytes()
            if folder == space:
                self.assertEqual(workers.conversation_rows(space), [
                    dict(session_id=root, display_name="A chat", updated_at="today", project_root="/project", empty=0)
                ])
            else:
                self.assertEqual(workers.message_activity([root], "owner"), [(root, "today", 2)])
                self.assertEqual(workers.message_activity([root], "guest"), [(root, "today", None)])
                self.assertEqual(workers.message_activity([str(uuid.uuid4())], "owner"), [])
            self.assertFalse(workers.active)
            self.assertEqual(path.read_bytes(), before)

    async def test_directory_recovers_a_dormant_message_wal_without_opening_project_files(self):
        headers = {"Cookie": COOKIE + "=" + self.store.login("owner", "Owner"), "X-Belltower-Workspace": "1"}
        space = self.store.create("owner", "Lab")
        direct = self.store.reserve_direct("owner", "owner")
        self.store.direct_root(space, "owner", "owner", register=direct)
        workers = self.app["workers"]
        path = workers.root / "messages/journal.sqlite"
        path.parent.mkdir()
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("PRAGMA journal_mode=WAL")
            db.executescript("""
                CREATE TABLE rows(session_id, updated_at, empty);
                CREATE VIEW host_chat_directory AS SELECT * FROM rows;
                CREATE VIEW host_message_activity AS SELECT session_id, 2 AS seq_id, 'owner' AS participant FROM rows;
            """)
            db.execute("INSERT INTO rows VALUES (?, 'today', 0)", (direct,))

        async def recover():
            with closing(sqlite3.connect(path)) as db:
                self.assertEqual(db.execute("PRAGMA journal_mode=DELETE").fetchone()[0], "delete")

        with patch("store._on_nfs", return_value=True), patch.object(workers, "messages", side_effect=recover) as start, \
                patch.object(workers, "get", side_effect=AssertionError("opened a project")):
            for _ in range(2):
                response = await self.client.get(f"/w/{space}/chats?view=directory", headers=headers)
                self.assertEqual(response.status, 200)
                self.assertEqual((await response.json())["direct_updated"], {"owner": "today"})
            start.assert_awaited_once()

    async def test_sidebar_directory_only_reads_visible_conversation_metadata(self):
        def headers(subject):
            return {"Cookie": COOKIE + "=" + self.store.login(subject, subject), "X-Belltower-Workspace": "1"}
        owner, guest, stranger = (headers(name) for name in ("owner", "guest", "stranger"))
        space = self.store.create("owner", "Lab")
        self.store.redeem(self.store.invite(space, "owner"), "guest")
        shared, private, direct, other_dm = (str(uuid.uuid4()) for _ in range(4))
        self.store.register_chat(space, shared, "owner", None)
        self.store.register_chat(space, private, "owner", [])
        with self.store.connect() as db:
            db.executemany("INSERT INTO direct_chats VALUES (?,?,?,?)",
                           [(space,"guest","owner",direct), (space,"owner","owner",other_dm)])
        path = f"/w/{space}/chats?view=directory&activity_for=owner"
        workers = self.app["workers"]
        folder = workers.root / space
        with patch.object(workers, "get", side_effect=AssertionError("A directory read started a worker")):
            empty = await (await self.client.get(path, headers=guest)).json()
            self.assertEqual(empty["sessions"], [])
            self.assertFalse(folder.exists())
            folder.mkdir()
            with closing(sqlite3.connect(folder / "journal.sqlite")) as db, db:
                # Supply only the public read contract. The host must not need
                # the controller's underlying event or session table layout.
                db.executescript("CREATE TABLE rows(session_id,display_name,updated_at,empty,project_root);"
                                 "CREATE VIEW host_chat_directory AS SELECT * FROM rows;")
                db.executemany("INSERT INTO rows VALUES (?,?,?,?,'/workspace/parent/Plots')", [
                    (shared, "Shared", "2026-02-03", 0), (private, "Private", "2026-02-02", 1),
                    (direct, "Pair", "2026-02-04", 0), (other_dm, "Personal", "2026-02-05", 1),
                ])
            visible = await (await self.client.get(path, headers=guest)).json()
            self.assertEqual([s["session_id"] for s in visible["sessions"]], [shared])
            self.assertEqual(visible["sessions"][0]["folder"], "Plots")
            self.assertNotIn("/workspace/parent", json.dumps(visible))
            self.assertEqual({p["subject"] for p in visible["members"]}, {"owner", "guest"})
            self.assertEqual(visible["direct_updated"], {"owner": "2026-02-04"})
            mine = await (await self.client.get(path, headers=owner)).json()
            self.assertEqual({s["session_id"] for s in mine["sessions"]}, {private, shared})
            self.assertEqual([s["session_id"] for s in mine["sessions"] if s["empty"]], [private])
            self.assertEqual(mine["direct_updated"], {"guest":"2026-02-04"})
            self.assertEqual((await self.client.post(f"/w/{space}/sessions/{direct}/chat",
                              headers={**guest, "Origin": ORIGIN}, json={})).status, 404)
            self.assertEqual((await self.client.get(path, headers=stranger)).status, 404)

    @unittest.skipUnless(os.environ.get("BELLTOWER_ACCOUNT_CA_FILE"), "run with with_account.py")
    async def test_direct_messages_cross_folders_without_a_project_worker(self):
        def login(subject):
            return {"Cookie": COOKIE + "=" + self.store.login(subject, subject),
                    "X-Belltower-Workspace": "1", "Origin": ORIGIN}
        lin, mira, owner = map(login, ["Lin", "Mira", "Owner"])
        first, second = (self.store.create("Owner", label) for label in ("One", "Two"))
        for space in (first, second):
            for person in ("Lin", "Mira"):
                self.store.redeem(self.store.invite(space, "Owner"), person)
        workers = self.app["workers"]
        async def open_dm(space, headers, peer):
            response = await self.client.post(f"/w/{space}/direct", headers=headers, json={"peer":peer})
            self.assertEqual(response.status, 200, await response.text())
            return await response.json()
        async def directory(space, headers):
            return await (await self.client.get(f"/w/{space}/chats?view=directory", headers=headers)).json()
        with patch.object(workers, "get", side_effect=AssertionError("DM requested execution")), \
             patch.object(workers, "docker", side_effect=AssertionError("DM requested Docker")):
            direct_root = self.store.direct_root
            def interrupt_registration(*args, register=None):
                if register:
                    raise PermissionError()
                return direct_root(*args)
            with patch.object(self.store, "direct_root", side_effect=interrupt_registration) as register:
                interrupted = await self.client.post(f"/w/{first}/direct", headers=lin, json={"peer":"Mira"})
                self.assertEqual(interrupted.status, 404)
                pending = register.call_args.kwargs["register"]
            self.assertFalse(self.store.direct_readers(first, pending, "Lin"))
            await workers.close()
            a, b = await asyncio.gather(open_dm(first, lin, "Mira"), open_dm(second, mira, "Lin"))
            self.assertEqual(a, b)
            self.assertEqual(a["session_id"], pending)
            self.assertEqual((await directory(first, lin))["direct_updated"], {})
            self.assertEqual(await open_dm(first, lin, "Lin"), await open_dm(second, lin, "Lin"))
            path = "/sessions/" + a["session_id"]
            # The controller itself cannot run a model or serve a project,
            # even independently of the gateway's route restrictions.
            backend, token = await workers.messages()
            async with ClientSession(headers={"Authorization":"Bearer " + token}) as http:
                for route in ("/projects", path + "/file"):
                    self.assertEqual((await http.get(backend + route)).status, 403, route)
                self.assertEqual((await http.get(backend + "/connections")).status, 404)
                self.assertEqual((await http.get(backend + path + "/usage")).status, 404)
                self.assertEqual((await http.post(backend + path + "/message", json={})).status, 404)
            note = {"message_id":str(uuid.uuid4()), "branch_id":a["branch_id"], "text":"Hello"}
            sent = await self.client.post(f"/w/{first}{path}/chat", headers=lin, json=note)
            self.assertEqual(sent.status, 200, await sent.text())
            await workers.close()
            self.assertEqual(set((await directory(second, mira))["direct_incoming"]), {"Lin"})
            self.assertEqual((await directory(first, owner))["direct_updated"], {})
            self.assertEqual(a, await open_dm(second, lin, "Mira"))
            combined = await self.client.post(f"/w/{second}/direct", headers=mira,
                                              json={"peer":"Lin","window":True})
            self.assertEqual(combined.status, 200, await combined.text())
            opened = await combined.json()
            window = await self.client.get(f"/w/{second}{path}/chat/window", headers=mira)
            self.assertEqual(opened.pop("window"), await window.json())
            self.assertEqual(opened, b)
            retry = await self.client.post(f"/w/{second}{path}/chat", headers=lin, json=note)
            self.assertEqual(await retry.json(), await sent.json())
            for suffix in ("file", "directory", "usage"):
                self.assertEqual((await self.client.get(f"/w/{second}{path}/{suffix}", headers=mira)).status, 404)
            self.assertEqual((await self.client.get(f"/w/{first}{path}/chat/window", headers=owner)).status, 404)
            self.store.delete_space(first, "Owner")
            history = await self.client.get(f"/w/{second}{path}/chat/history", headers=mira)
            self.assertEqual(sum("MessageAppended" in e["payload"] for e in (await history.json())["events"]), 1)
            self.assertEqual((await self.client.get(f"/w/{first}{path}/chat/history", headers=mira)).status, 404)

    async def test_window_search_and_event_reads_use_the_chat_audience(self):
        def account(subject):
            return {"Cookie": COOKIE + "=" + self.store.login(subject, subject), "X-Belltower-Workspace": "1"}
        owner, guest = account("owner"), account("guest")
        space = self.store.create("owner", "Lab")
        self.store.redeem(self.store.invite(space, "owner"), "guest")
        private, child, evidence = (str(uuid.uuid4()) for _ in range(3))
        direct = self.store.reserve_direct("guest", "guest")
        self.store.register_chat(space, private, "owner", [])
        self.store.direct_root(space, "guest", "guest", register=direct)

        async def native_read(request):
            if request.match_info["action"] == "location":
                sid = request.match_info["id"]
                return web.json_response({"root_session_id": private if sid == child else sid})
            if request.match_info["action"] == "subagents/stream":
                return web.Response(content_type="text/event-stream", text=f": {request.query[child]}\n\n")
            return web.json_response({"q": request.query.get("q")})

        native = web.Application()
        native.router.add_get("/sessions/{id}/{action:.*}", native_read)
        async with TestServer(native) as upstream:
            endpoint = str(upstream.make_url("/")).rstrip("/")
            with patch.object(self.app["workers"], "get", return_value=(endpoint, "test-token")), \
                 patch.object(self.app["workers"], "messages", return_value=(endpoint, "test-token")):
                stream = f"/w/{space}/sessions/{private}/subagents/stream?{child}=17"
                response = await self.client.get(stream, headers=owner)
                self.assertEqual(response.content_type, "text/event-stream")
                self.assertEqual(await response.text(), ": 17\n\n")
                self.assertEqual((await self.client.get(stream, headers=guest)).status, 404)
                self.assertIn((await self.client.get(stream.replace(private, direct), headers=guest)).status, [403, 404])
                for session, allowed, denied in ((private, owner, guest), (child, owner, guest), (direct, guest, owner)):
                    url = "/w/" + space + "/sessions/" + session + "/"
                    for path in ("chat/window", "chat/search?q=needle", "chat/events/" + evidence):
                        response = await self.client.get(url + path, headers=allowed)
                        self.assertEqual(response.status, 200, path)
                        if path.startswith("chat/search"):
                            self.assertEqual((await response.json())["q"], "needle")
                        self.assertEqual((await self.client.get(url + path, headers=denied)).status, 404, path)

    async def test_health_reports_exhausted_state_storage(self):
        self.assertEqual((await self.client.get("/health")).status, 200)
        for blocks, inodes in [(0, 100), (100, 0)]:
            with self.subTest(blocks=blocks, inodes=inodes), patch(
                "store.os.statvfs", return_value=Mock(f_bavail=blocks, f_files=100, f_favail=inodes)
            ):
                response = await self.client.get("/health")
                self.assertEqual(response.status, 503)
                self.assertEqual((await response.json())["status"], "unavailable")

    def test_controllers_see_late_provider_files_and_keep_workspace_overrides(self):
        workers = self.app["workers"]
        first, second = str(uuid.uuid4()), str(uuid.uuid4())
        config = workers.controller_config(first)
        private_config = self.base / second / "config"
        private_config.mkdir(parents=True)
        (private_config / "auth.json").write_text("workspace credential")
        workers.controller_config(second)
        self.assertFalse((config / "auth.json").exists())
        workers.controller_config(first)  # Reopening before login is valid.

        provider = self.base / "provider"
        provider.mkdir()
        for name in ("auth.json", "config.toml"):
            (provider / name).write_text("installation setting")
            self.assertEqual((config / name).read_text(), "installation setting")
        replacement = provider / "next"
        replacement.write_text("rotated credential")
        replacement.replace(provider / "auth.json")
        self.assertEqual((config / "auth.json").read_text(), "rotated credential")
        self.assertEqual((private_config / "auth.json").read_text(), "workspace credential")

    async def test_online_host_reports_workspace_start_failure_to_a_member(self):
        owner = self.store.login("owner", "Ada")
        space = self.store.create("owner", "Lab")
        path = "/w/" + space + "/chats"
        def headers(cookie):
            return {"Cookie": COOKIE + "=" + cookie, "X-Belltower-Workspace": "1"}
        with patch.object(self.app["workers"], "docker", side_effect=OSError("internal engine socket detail")) as docker:
            stranger = self.store.login("other", "Lin")
            self.assertEqual((await self.client.get(path, headers=headers(stranger))).status, 404)
            docker.assert_not_called()
            with self.assertLogs("gateway", level="WARNING"):
                response = await self.client.get(path, headers=headers(owner))
            self.assertEqual(response.status, 503)
            message = await response.text()
            self.assertIn("host is online", message)
            self.assertIn("controller log", message)
            self.assertNotIn("internal engine socket detail", message)

    async def test_workspace_creation_rechecks_access_after_upload_and_provisioning(self):
        self.store.login(OWNER, OWNER)
        space = self.store.create(OWNER, "Research")
        token = self.store.login("Member", "Member")
        self.store.redeem(self.store.invite(space, OWNER), "Member")
        headers = {"Cookie": COOKIE + "=" + token, "Origin": ORIGIN}
        workers = self.app["workers"]
        with patch.object(workers, "prepare") as prepare, patch.object(
            workers, "check_containers", create=True
        ) as check:
            invalid = await self.client.post("/api/spaces", json={"name": "  "}, headers=headers)
            self.assertEqual(invalid.status, 400)
            check.assert_not_called()

            check.side_effect = lambda: self.store.delete_space(space, OWNER)
            denied = await self.client.post("/api/spaces", json={"name": "Too late"}, headers=headers)
            self.assertEqual(denied.status, 404)
            self.assertFalse(self.store.workspaces("Member"))

            # The owner can create another workspace, but the login must still be valid.
            owner = self.store.login(OWNER, OWNER)
            headers["Cookie"] = COOKIE + "=" + owner
            read_json = web.Request.json

            async def expire_during_upload(request):
                body = await read_json(request)
                self.store.logout(owner)
                return body

            with patch.object(web.Request, "json", expire_during_upload):
                expired = await self.client.post("/api/spaces", json={"name": "Expired"}, headers=headers)
            self.assertEqual(expired.status, 401)
            check.assert_called_once()
            prepare.assert_not_called()
            self.assertFalse(self.store.workspaces(OWNER))

    async def test_workspace_limit_rechecked_after_container_setup(self):
        token = self.store.login(OWNER, OWNER, initial_owner=OWNER)
        headers = {"Cookie": COOKIE + "=" + token, "Origin": ORIGIN}
        workers = self.app["workers"]
        with (
            patch.dict(os.environ, BT_WORKSPACE_LIMIT="2"),
            patch.object(workers, "prepare") as prepare,
            patch.object(workers, "check_containers", create=True,
                         side_effect=lambda: self.store.create(OWNER, "Last slot")),
        ):
            result = await self.client.post("/api/spaces", json={"name": "Extra"}, headers=headers)
            self.assertEqual(result.status, 409)
            prepare.assert_not_called()
            self.assertEqual([row["name"] for row in self.store.workspaces(OWNER)], ["Workspace", "Last slot"])

    async def test_pending_removals_survive_engine_outage_and_mismatch(self):
        self.store.login(OWNER, OWNER)
        first, second, third = [self.store.create(OWNER, name) for name in ("One", "Two", "Three")]
        for space in (first, second, third):
            self.store.delete_space(space, OWNER)

        failures = {first: web.HTTPServiceUnavailable(), second: web.HTTPConflict()}

        async def remove(space):
            if space in failures:
                raise failures.pop(space)

        with patch.object(self.app["workers"], "remove", side_effect=remove):
            await gateway.clean_pending_removals(self.app)
            self.assertCountEqual(self.store.pending_removals(), [first, second])
            await gateway.clean_pending_removals(self.app)
            self.assertFalse(self.store.pending_removals())

    async def test_shared_lookup_storage_failure_is_retryable(self):
        path = "/w/" + str(uuid.uuid4()) + "/chats"
        busy = sqlite3.OperationalError("private diagnostic")
        busy.sqlite_errorcode = sqlite3.SQLITE_BUSY
        for error in (OSError("foreign claim at private path"), busy):
            with patch.object(self.store, "shared", side_effect=error):
                response = await self.client.get(path)
                self.assertEqual(response.status, 503)
                self.assertNotIn(str(error), await response.text())

    async def test_pending_removal_respects_controller_and_node_claims(self):
        import fcntl

        self.store.login(OWNER, OWNER)
        space = self.store.create(OWNER, "Isolated lab")
        self.store.delete_space(space, OWNER)
        folder = self.base / space
        folder.mkdir()
        journal = folder / "journal.sqlite"
        journal.write_bytes(b"evidence")
        claim = folder / "journal.sqlite.node"
        workers = self.app["workers"]
        with patch.object(workers, "_remove_container") as remove:
            with (folder / "journal.sqlite.controller.lock").open("wb") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                await gateway.clean_pending_removals(self.app)
                self.assertIn(space, self.store.pending_removals())
            owner = "bt-boot-" + str(uuid.uuid4())
            claim.symlink_to(owner)
            await gateway.clean_pending_removals(self.app)
            self.assertEqual(os.readlink(claim), owner)
            self.assertEqual(journal.read_bytes(), b"evidence")
            self.assertIn(space, self.store.pending_removals())
            remove.assert_not_called()
            claim.unlink()
            await gateway.clean_pending_removals(self.app)
            remove.assert_awaited_once_with(space)
            self.assertFalse(folder.exists())
            self.assertNotIn(space, self.store.pending_removals())

    async def test_workspace_cleanup_can_retry_after_its_container_is_removed(self):
        workers = self.app["workers"]
        space, neighbour = str(uuid.uuid4()), str(uuid.uuid4())
        for owner in (space, neighbour):
            folder = self.base / owner
            folder.mkdir()
            (folder / "journal.sqlite").write_bytes(b"fixture")
        name, other = "bt-space-" + space, "bt-space-" + neighbour
        resources = {"container": {name, other}, "volume": {name+"-files", other+"-files"}}
        async def listing(command, kind, action, *args, **kwargs):
            self.assertEqual((command, action), ("docker", "ls"))
            output = "\n".join(sorted(resources[kind])).encode()
            return Mock(returncode=0, communicate=AsyncMock(return_value=(output, b"")))
        async def remove(kind, action, *args):
            self.assertEqual(action, "rm")
            self.assertIn(args[-1], (name, name+"-files"))
            resources[kind].remove(args[-1])
            return 0
        with patch("workers.asyncio.create_subprocess_exec", side_effect=listing):
            async def fail_volume(kind, *args):
                return 1 if kind == "volume" else await remove(kind, *args)
            with patch.object(workers, "docker", side_effect=fail_volume):
                with self.assertRaises(RuntimeError):
                    await workers.remove(space)
            self.assertTrue((self.base / space / "journal.sqlite").is_file())
            with patch.object(workers, "docker", side_effect=remove):
                await workers.remove(space)
                await workers.remove(space)
        self.assertFalse((self.base / space).exists())
        self.assertEqual((self.base / neighbour / "journal.sqlite").read_bytes(), b"fixture")
        self.assertEqual(resources, {"container": {other}, "volume": {other+"-files"}})

    async def test_removal_respects_chat_audiences_and_workspace_ownership(self):
        def account(subject):
            return {"Cookie": COOKIE + "=" + self.store.login(subject, subject), "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
        owner, member = account(OWNER), account("peer")
        space = self.store.create(OWNER, "Research")
        other = self.store.create(OWNER, "Other")
        self.store.redeem(self.store.invite(space, OWNER), "peer")
        invitation = self.store.invite(space, OWNER)
        shared, private = str(uuid.uuid4()), str(uuid.uuid4())
        self.store.register_chat(space, shared, OWNER, None)
        self.store.register_chat(space, private, "peer", [])
        base = "/api/spaces/" + space
        def chat(root): return base + "/chats/" + root + "/delete"
        state = "Working"
        async def workflow(request):
            return web.json_response({"inspection": {"nodes": [{"runtime_state": state}]}})
        native = web.Application()
        native.router.add_get("/sessions/{id}/workflow", workflow)
        async with TestServer(native) as upstream:
            endpoint = str(upstream.make_url("/")).rstrip("/")
            with patch.object(self.app["workers"], "get", return_value=(endpoint, "test-token")):
                self.assertEqual((await self.client.post(chat(private), headers=owner)).status, 404)
                self.assertEqual((await self.client.post(chat(shared), headers=member)).status, 404)
                self.assertEqual((await self.client.post(chat(shared), headers=owner)).status, 409)
                state = "WaitingOnApproval"
                self.assertEqual((await self.client.post(chat(shared), headers=owner)).status, 200)
                self.assertEqual(self.store.visible(space, "peer"), {private})
        with patch.object(self.app["workers"], "remove") as remove:
            self.assertEqual((await self.client.post(base + "/delete", headers=member)).status, 404)
            self.assertEqual((await self.client.post(base + "/delete", headers=owner)).status, 200)
            remove.assert_awaited_once_with(space)
            self.assertEqual(self.store.pending_removals(), [])
        self.assertEqual(self.store.workspaces("peer"), [])
        self.assertEqual([w["id"] for w in self.store.workspaces(OWNER)], [other])
        with self.assertRaises(ValueError):
            self.store.redeem(invitation, "peer")
        self.assertEqual((await self.client.get("/api/workspace?space=" + space, headers=owner)).status, 404)
        self.store.delete_space(other, OWNER)
        self.assertEqual(self.store.pending_removals(), [other])
        started, release = asyncio.Event(), asyncio.Event()

        async def start(space):
            started.set()
            await release.wait()
            return ("test", space)

        workers = self.app["workers"]
        with patch.object(workers, "_open", side_effect=start) as opened:
            try:
                response = await self.client.post("/api/spaces", json={"name": "Fresh"}, headers=owner)
                self.assertEqual(response.status, 200)
                fresh = (await response.json())["id"]
                await asyncio.wait_for(started.wait(), 2)
                self.assertEqual((await self.client.post("/api/spaces", json={"name": "No"}, headers=member)).status, 404)
                first = asyncio.create_task(workers.get(fresh))
                await asyncio.sleep(0)
            finally:
                release.set()
            self.assertEqual(await first, ("test", fresh))
            opened.assert_awaited_once_with(fresh)

    async def test_browser_bound_signin(self):
        import base64

        async def token(request):
            form = await request.post()
            actual = (
                base64.urlsafe_b64encode(
                    hashlib.sha256(form["code_verifier"].encode()).digest()
                )
                .rstrip(b"=")
                .decode()
            )
            self.assertEqual(actual, challenge)
            return web.json_response(
                {
                    "iss": self.issuer,
                    "aud": ORIGIN,
                    "sub": "0000-0000-0000-0001",
                    "name": "Test user",
                }
            )

        self.provider_routes["POST", "/auth/belltower/token"] = token
        res = await self.client.get("/auth/start", allow_redirects=False)
        params = parse_qs(urlparse(res.headers["Location"]).query)
        challenge = params["code_challenge"][0]
        callback = (
            "/auth/callback?iss="
            + self.issuer
            + "&code="
            + "a" * 43
            + "&state="
            + params["state"][0]
        )
        expected = res.cookies[FLOW].value
        res = await self.client.get(callback, allow_redirects=False)
        self.assertEqual(res.status, 400)
        previous = self.store.login("another-subject", "Previous browser account")
        res = await self.client.get(
            callback,
            headers={"Cookie": FLOW + "=" + expected + "; " + COOKIE + "=" + previous},
            allow_redirects=False,
        )
        self.assertEqual(res.status, 303)
        self.assertIsNone(self.store.account(previous))
        changed = await self.client.get("/api/workspace", headers={
            "Cookie": COOKIE + "=" + res.cookies[COOKIE].value,
            "X-Belltower-Participant": "another-subject",
        })
        self.assertEqual(changed.status, 401)
        self.assertEqual(
            self.store.account(res.cookies[COOKIE].value)["name"], "Test user"
        )
        res = await self.client.get(
            callback,
            headers={"Cookie": FLOW + "=" + expected},
            allow_redirects=False,
        )
        self.assertEqual(res.status, 400)

    async def test_signed_in_member_name_follows_verified_public_profile(self):
        subject = "0000-0000-0000-0001"
        cookie = self.store.login(subject, "placeholder")
        self.store.create(subject, "Study")
        profile = {"userName": "fil", "creditName": "", "orcid": subject}
        hits = []

        async def canonical(request):
            hits.append("resolve")
            raise web.HTTPFound("/" + profile["userName"])

        async def public_profile(request):
            return web.json_response(profile)

        self.provider_routes["HEAD", "/" + subject] = canonical
        self.provider_routes["GET", "/api/getAuthor/fil"] = public_profile
        self.provider_routes["GET", "/api/getAuthor/renamed"] = public_profile
        headers = {"Cookie": COOKIE + "=" + cookie}
        await self.client.get("/api/workspace", headers=headers)
        adapter = self.app["signin"]
        await asyncio.gather(*adapter.profile_tasks)
        current = await (
            await self.client.get("/api/workspace", headers=headers)
        ).json()
        self.assertEqual(current["hosted"]["account"]["name"], "fil")
        self.assertEqual(
            current["hosted"]["members"], [{"subject": subject, "name": "fil"}]
        )
        self.assertEqual(hits, ["resolve"])
        profile.update(userName="renamed")
        adapter.profile_due.clear()
        await self.client.get("/api/workspace", headers=headers)
        await asyncio.gather(*adapter.profile_tasks)
        self.assertEqual(self.store.account(cookie)["name"], "renamed")
        profile.update(orcid="0000-0000-0000-0002", creditName="Different person")
        await adapter.sync_profile_name(self.app["http"], self.store, subject)
        self.assertEqual(self.store.account(cookie)["name"], "renamed")

    async def test_only_owner_can_rename_a_workspace(self):
        token = self.store.login(OWNER, "Ada", initial_owner=OWNER)
        space = self.store.workspaces(OWNER)[0]["id"]
        guest = self.store.login("peer", "Lin")
        self.store.redeem(self.store.invite(space, OWNER), "peer")
        path = f"/api/spaces/{space}/name"
        for cookie, name, expected in [(guest, "Other", 404), (token, "  ", 400), (token, " Assay ", 200)]:
            response = await self.client.post(path, json={"name": name}, headers={"Cookie": COOKIE+"="+cookie, "Origin": ORIGIN})
            self.assertEqual(response.status, expected)
        self.assertEqual(self.store.workspaces("peer")[0]["name"], "Assay")

    async def test_workspace_and_viewer_assets_come_from_the_checkout(self):
        token = self.store.login(OWNER, "Mira", initial_owner=OWNER)
        headers = {"Cookie": COOKIE + "=" + token}
        space = self.store.workspaces(OWNER)[0]["id"]
        web_assets = REPO / "crates/bt-web/src/workspace"
        for asset in sorted(web_assets.iterdir()):
            if asset.suffix not in (".mjs", ".css"):
                continue
            async with self.client.get("/workspace/" + asset.name, headers=headers) as response:
                self.assertEqual(response.status, 200, asset.name)
                self.assertEqual(response.content_type, "text/css" if asset.suffix == ".css" else "text/javascript")
                self.assertEqual(await response.read(), asset.read_bytes())
        for filename in ["missing.mjs", "index.html", "katex.LICENSE"]:
            async with self.client.get("/workspace/" + filename, headers=headers) as response:
                self.assertEqual(response.status, 404, filename)
        for route, asset in [
            ("/workspace", "crates/bt-web/src/workspace/index.html"),
            ("/viewer/?space=" + space, "crates/bt-recorder/src/web/index.html"),
            ("/viewer/app.js", "crates/bt-recorder/src/web/app.js"),
            ("/viewer/mentions.mjs", "crates/bt-web/src/workspace/mentions.mjs"),
            ("/viewer/agent-graph.mjs", "crates/bt-web/src/workspace/agent-graph.mjs"),
            ("/viewer/agent-graph.css", "crates/bt-web/src/workspace/agent-graph.css"),
            ("/viewer/prose.mjs", "crates/bt-web/src/workspace/prose.mjs"),
            ("/viewer/katex.mjs", "crates/bt-web/src/workspace/katex.mjs"),
        ]:
            async with self.client.get(route, headers=headers) as response:
                self.assertEqual(response.status, 200, route)
                self.assertEqual(await response.read(), (REPO / asset).read_bytes())

    async def test_workspace_member_can_inspect_the_configured_model_catalog(self):
        cookie = self.store.login(OWNER, "Mira", initial_owner=OWNER)
        space = self.store.workspaces(OWNER)[0]["id"]
        headers = {"Cookie": COOKIE + "=" + cookie, "X-Belltower-Workspace": "1"}
        route = "/models/connections/local/endpoints"
        model = "~example/latest"
        async def catalog(request):
            self.assertEqual(request.query.get("model"), model)
            return web.json_response({"model_id": model, "endpoints": []})

        native = web.Application()
        native.router.add_get(route, catalog)
        async with TestServer(native) as upstream:
            endpoint = str(upstream.make_url("/")).rstrip("/")
            with patch.object(self.app["workers"], "get", return_value=(endpoint, "fixture")):
                response = await self.client.get("/w/" + space + route, params={"model": model}, headers=headers)
                self.assertEqual(response.status, 200)
                self.assertEqual(await response.json(), {"model_id": model, "endpoints": []})

    async def test_recorded_image_uses_the_chat_audience(self):
        owner = self.store.login("owner", "Mira")
        other = self.store.login("other", "Lin")
        space = self.store.create("owner", "Microscopy")
        self.store.redeem(self.store.invite(space, "owner"), "other")
        chat = str(uuid.uuid4())
        self.store.register_chat(space, chat, "owner", [])
        pixels = b"GIF89a"
        route = "/sessions/" + chat + "/images/sha256:" + hashlib.sha256(pixels).hexdigest()

        async def image(request):
            return web.Response(body=pixels, content_type="image/gif")

        async def location(request):
            return web.json_response({"root_session_id": chat})

        native = web.Application()
        native.router.add_get(route, image)
        native.router.add_get("/sessions/" + chat + "/location", location)
        async with TestServer(native) as upstream:
            endpoint = str(upstream.make_url("/")).rstrip("/")
            with patch.object(self.app["workers"], "get", return_value=(endpoint, "fixture")):
                for cookie, expected in [(owner, 200), (other, 404)]:
                    response = await self.client.get("/w/" + space + route, headers={
                        "Cookie": COOKIE + "=" + cookie, "X-Belltower-Workspace": "1",
                    })
                    self.assertEqual(response.status, expected)
                    if expected == 200:
                        self.assertEqual(await response.read(), pixels)

    async def test_terminal_stream_and_controls_require_chat_access_and_stamp_the_operator(self):
        owner = self.store.login("owner", "Ada")
        other = self.store.login("other", "Lin")
        space = self.store.create("owner", "Workspace")
        self.store.redeem(self.store.invite(space, "owner"), "other")
        root, branch, terminal = [str(uuid.uuid4()) for _ in range(3)]
        self.store.register_chat(space, root, "owner", [])
        requests = []

        async def location(request):
            return web.json_response({"root_session_id": root, "active_branch_id": branch})

        async def handle(request):
            self.assertEqual((await request.json())["participant"], "owner")
            requests.append(request.headers["X-Belltower-Actor"])
            return web.Response(body=b'{"id":"fixture"}\n', content_type="application/x-ndjson")

        native = web.Application()
        native.router.add_get(f"/sessions/{root}/location", location)
        for suffix in ("terminal", "terminal/" + terminal):
            native.router.add_post(f"/sessions/{root}/{suffix}", handle)
        async with TestServer(native) as upstream:
            with patch.object(self.app["workers"], "get", return_value=(str(upstream.make_url("/")).rstrip("/"), "fixture")):
                for suffix in ("terminal", "terminal/" + terminal):
                    path = f"/w/{space}/sessions/{root}/{suffix}"
                    payload = {"participant":"impersonated", "branch_id":branch}
                    for login, expected in ((other,404), (owner,200)):
                        response = await self.client.post(path,json=payload,headers={
                            "Origin":ORIGIN, "Cookie":COOKIE+"="+login, "X-Belltower-Workspace":"1"})
                        self.assertEqual(response.status,expected)
                        if expected == 200:
                            self.assertEqual(response.content_type,"application/x-ndjson")
                            self.assertEqual(await response.read(),b'{"id":"fixture"}\n')
                    self.assertEqual(requests[-1],"owner")
                self.assertEqual(len(requests),2)

    async def test_task_usage_and_budget_follow_private_chat_audience(self):
        owner = self.store.login("owner", "Mira")
        teammate = self.store.login("other", "Lin")
        space = self.store.create("owner", "Fixture")
        self.store.redeem(self.store.invite(space, "owner"), "other")
        root, child, branch = (str(uuid.uuid4()) for _ in range(3))
        self.store.register_chat(space, root, "owner", [])
        usage = {"root_session_id": root, "sessions": [{"session_id": child}]}
        updates = []

        async def location(request):
            return web.json_response({"root_session_id": root, "active_branch_id": branch})

        async def read_usage(request):
            return web.json_response(usage)

        async def update_budget(request):
            updates.append(await request.json())
            return web.json_response({})

        def headers(login):
            return {
                "Origin": ORIGIN,
                "Cookie": COOKIE + "=" + login,
                "X-Belltower-Workspace": "1",
            }

        native = web.Application()
        native.router.add_get("/sessions/{id}/location", location)
        native.router.add_get("/sessions/" + root + "/task-usage", read_usage)
        native.router.add_post("/sessions/" + child + "/budget", update_budget)
        async with TestServer(native) as upstream:
            endpoint = str(upstream.make_url("/")).rstrip("/")
            with patch.object(self.app["workers"], "get", return_value=(endpoint, "fixture")):
                base = "/w/" + space + "/sessions/"
                path = base + root + "/task-usage"
                self.assertEqual((await self.client.get(path, headers=headers(teammate))).status, 404)
                response = await self.client.get(path, headers=headers(owner))
                self.assertEqual(await response.json(), usage)

                path = base + child + "/budget"
                body = {"branch_id": branch, "budget": {"max_cost_usd": 0.5}}
                denied = await self.client.post(path, json=body, headers=headers(teammate))
                self.assertEqual(denied.status, 404)
                wrong_branch = await self.client.post(path, json={**body, "branch_id": root}, headers=headers(owner))
                self.assertEqual(wrong_branch.status, 404)
                self.assertEqual(updates, [])
                allowed = await self.client.post(path, json=body, headers=headers(owner))
                self.assertEqual(allowed.status, 200)
                self.assertEqual(updates, [body])

    async def test_private_chat_decisions_use_verified_participant(self):
        owner = self.store.login("owner", "Mira")
        teammate = self.store.login("other", "Lin")
        space = self.store.create("owner", "Fixture")
        self.store.redeem(self.store.invite(space, "owner"), "other")
        root, branch = str(uuid.uuid4()), str(uuid.uuid4())
        self.store.register_chat(space, root, "owner", [])
        updates = []

        async def location(request):
            return web.json_response({"root_session_id": root, "active_branch_id": branch})

        async def mode(request):
            if request.method == "POST":
                self.assertEqual(request.headers["X-Belltower-Actor"], "owner")
                updates.append(await request.json())
            return web.json_response(bool(updates))

        def headers(cookie):
            return {
                "Origin": ORIGIN,
                "Cookie": COOKIE + "=" + cookie,
                "X-Belltower-Actor": "impersonated",
                "X-Belltower-Workspace": "1",
            }

        native = web.Application()
        native.router.add_get("/sessions/" + root + "/location", location)
        for action in ("approval-mode", "approve", "answer", "chat"):
            native.router.add_route("*", "/sessions/" + root + "/" + action, mode)
        async with TestServer(native) as upstream:
            endpoint = str(upstream.make_url("/")).rstrip("/")
            with patch.object(
                self.app["workers"], "get", return_value=(endpoint, "fixture")
            ):
                path = "/w/" + space + "/sessions/" + root + "/approval-mode"
                body = {
                    "automatic": True,
                    "participant": "claimed",
                    "branch_id": branch,
                }
                denied = await self.client.post(
                    path, json=body, headers=headers(teammate)
                )
                self.assertEqual(denied.status, 404)
                self.assertEqual(updates, [])
                allowed = await self.client.post(
                    path, json=body, headers=headers(owner)
                )
                self.assertEqual(allowed.status, 200)
                self.assertEqual(updates, [{**body, "participant":"owner"}])

                # The participant is derived from the authenticated connection.
                root_path = path.removesuffix("/approval-mode")
                answer = {"request_seq": 27, "call_id": "question", "response": "A1", "participant": "claimed"}
                decision = {"request_seq": 30, "call_id": "write-1", "tool_name": "write",
                            "decision": {"Approved": {"decided_by": "claimed", "scope": "Session"}}}
                for action, payload in (("answer", answer), ("approve", decision)):
                    url = root_path + "/" + action
                    count = len(updates)
                    denied = await self.client.post(url, json=payload, headers=headers(teammate))
                    self.assertEqual(denied.status, 404)
                    self.assertEqual(len(updates), count)
                    allowed = await self.client.post(url, json=payload, headers=headers(owner))
                    self.assertEqual(allowed.status, 200)
                self.assertEqual(updates[1], {**answer, "participant":"owner"})
                self.assertEqual(updates[2]["request_seq"], 30)
                self.assertEqual(updates[2]["decision"]["Approved"], {
                    "decided_by":"owner", "scope":"Once", "source":{"kind":"human"},
                })
                for name in ("Mira", "Renamed"):
                    self.store.update_name("owner", name)
                    response = await self.client.post(root_path + "/chat", headers=headers(owner),
                        json={"text":"Hi", "branch_id":branch, "participants":{"other":"Fake"}})
                    self.assertEqual(response.status, 200)
                    self.assertEqual(updates[-1]["participants"], {"owner":name})
                self.assertTrue(
                    await (await self.client.get(path, headers=headers(owner))).json()
                )

    async def test_private_task_stream_and_child_decisions_end_when_host_shares(self):
        def login(name):
            return {"Cookie": COOKIE + "=" + self.store.login(name, name), "Origin": ORIGIN,
                    "X-Belltower-Workspace": "1"}
        owner, guest = login(OWNER), login("Guest")
        space = self.store.create(OWNER, "Study")
        root, child, branch, other = (str(uuid.uuid4()) for _ in range(4))
        self.store.register_chat(space, root, OWNER, [], account_task=True)
        self.store.register_chat(space, other, OWNER, [])
        token = self.store.invite(space, OWNER, root=root)
        release = asyncio.Event()
        decisions = []

        async def stream(request):
            self.assertEqual(request.headers["Last-Event-ID"], "24")
            self.assertFalse(request.query)
            res = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await res.prepare(request)
            await res.write(b": connected\n\n")
            await release.wait()
            await res.write(b"data: shared answer\n\n")
            return res

        async def location(request):
            return web.json_response({"root_session_id": root, "active_branch_id": branch})

        async def approve(request):
            self.assertFalse(request.query)
            decisions.append(await request.json())
            return web.Response(status=202)

        scope = f"/w/{space}"
        route = f"/sessions/{root}/events/stream"
        self.provider_routes["GET", route] = stream
        self.provider_routes["GET", f"/sessions/{child}/location"] = location
        self.provider_routes["POST", f"/sessions/{child}/approve"] = approve
        child_path = f"{scope}/sessions/{child}/approve?private=1&private_root="
        stream_path = scope + route + "?private=1"
        body = {"branch_id": branch, "request_seq": 24, "decision": {"Denied": {"decided_by": "guest"}}}
        with patch.object(self.app["workers"], "get", return_value=(self.issuer, "fixture")):
            ordinary = f"{scope}/sessions/{other}/location?private=1"
            self.assertEqual((await self.client.get(ordinary, headers=owner)).status, 403)
            for bound, data, status in [(other, body, 404), (root, dict(body, branch_id=root), 404), (root, body, 202)]:
                response = await self.client.post(child_path+bound, headers=owner, json=data)
                self.assertEqual(response.status, status)
            self.assertEqual(decisions[0]["decision"]["Denied"]["decided_by"], OWNER)
            response = await self.client.get(stream_path, headers={**owner, "Last-Event-ID": "24"})
            self.assertEqual(response.status, 200)
            self.assertEqual(await response.content.readline(), b": connected\n")
            # No local wake-up. Another process can accept the invitation.
            Store(self.store.path).join(token, "Guest")
            release.set()
            self.assertEqual(await asyncio.wait_for(response.read(), 2), b"\n")
            self.assertFalse(self.store.account_tasks(space))
            self.assertTrue(self.store.can_view(space, "Guest", root))
            for actor in (owner, guest):
                self.assertIn((await self.client.get(stream_path, headers=actor)).status, (403, 404))
                response = await self.client.post(child_path+root, headers=actor, json=body)
                self.assertIn(response.status, (403, 404))
            self.assertEqual(len(decisions), 1)

    async def test_private_stream_ends_on_logout_or_login_expiry(self):
        self.store.login("a", "Ada")
        space = self.store.create("a", "Team")
        root = self.store.direct_root(space, "a", "a", register=self.store.reserve_direct("a", "a"))
        route = "/sessions/" + root + "/events/stream"
        release = asyncio.Event()
        async def stream(request):
            res = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await res.prepare(request)
            await res.write(b": connected\n\n")
            await release.wait()
            return res
        native = web.Application()
        native.router.add_get(route, stream)
        async with TestServer(native) as upstream:
            with patch.object(self.app["workers"], "messages", return_value=(str(upstream.make_url("/")).rstrip("/"), "fixture")):
                try:
                    for expired in (False, True):
                        login = self.store.login("a", "Ada")
                        if expired:
                            with self.store.connect() as db:
                                db.execute("UPDATE sessions SET expires=? WHERE digest=?", (time.time() + 0.6, digest(login)))
                        headers = {"Cookie": COOKIE + "=" + login, "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
                        url = "/w/" + space + route
                        res = await self.client.get(url, headers=headers)
                        self.assertEqual(await res.content.readexactly(13), b": connected\n\n")
                        if not expired:
                            await self.client.post("/auth/logout", headers=headers, allow_redirects=False)
                        try:
                            self.assertEqual(await asyncio.wait_for(res.content.read(), timeout=3), b"")
                        except ClientPayloadError:
                            pass  # A closed HTTP chunked stream can end before its final chunk.
                        self.assertEqual((await self.client.get(url, headers=headers)).status, 401)
                finally:
                    release.set()

    async def check_direct_messages(self, request, space, owner, lin, mira):
        async def open_dm(cookie, peer):
            return await request(cookie, "direct", "POST", json={"peer": peer})

        first, second = await asyncio.gather(open_dm(lin, "Test.C"), open_dm(mira, "Test.B"))
        self.assertEqual(first, second)
        self.assertNotEqual(first, await open_dm(lin, "Test.B"))
        path = "sessions/" + first["session_id"]
        posts = [(lin, "Test.B", "@Test.C shall we ask @agent later?"),
                 (mira, "Test.C", "@Test.B yes, tomorrow.")]
        for cookie, author, text in posts:
            payload = {"branch_id": first["branch_id"], "message_id": str(uuid.uuid4()), "text": text}
            ack = await request(cookie, path + "/chat", "POST", json=payload)
            self.assertEqual(ack, await request(cookie, path + "/chat", "POST", json=payload))

        expected = [(author, text) for _, author, text in posts]
        for cookie in (lin, mira):
            history = (await request(cookie, path + "/chat/history"))["events"]
            messages = [e["payload"]["MessageAppended"]["message"] for e in history if "MessageAppended" in e["payload"]]
            self.assertEqual([(m["participant"], m["parts"][0]["Text"]["text"]) for m in messages], expected)
            chats = (await request(cookie, "chats"))["sessions"]
            self.assertNotIn(first["session_id"], [s["session_id"] for s in chats])
        for suffix in ("chat/history", "events/stream", "task.bttrace"):
            await request(owner, path + "/" + suffix, status=404)
        # Asking for a different identity cannot reveal its incoming private messages.
        self.assertEqual((await request(owner, "chats?activity_for=Test.B"))["direct_incoming"], {})
        for cookie, peer in ((lin, "Test.C"), (mira, "Test.B")):
            listing = await request(cookie, "chats?activity_for=Test.A")
            self.assertEqual(set(listing["direct_incoming"]), {peer})
            self.assertGreater(listing["direct_incoming"][peer], 0)
            self.assertNotIn(first["session_id"], listing["incoming"])
        for suffix in ("message", "spawn", "terminal"):
            await request(lin, path + "/" + suffix, "POST", status=404, json={})

        archive = await request(mira, path + "/task.bttrace")
        recording = await self.client.post("/viewer/api/task?space=" + space, data=archive, headers={
            "Cookie": COOKIE + "=" + lin, "Origin": ORIGIN, "X-Bt-Viewer": "1",
            "Content-Type": "application/octet-stream",
        })
        self.assertEqual(recording.status, 200)
        session, = (await recording.json())["document"]["sessions"]
        self.assertEqual(session["participants"], {"Test.B": "Lin", "Test.C": "Mira"})
        entries = [row["entry"] for row in session["events"]]
        self.assertEqual([(e["title"], e["text"]) for e in entries if e["kind"] == "user"], expected)
        self.assertFalse(any(e["kind"] in ("assistant", "tool", "turn") for e in entries))

    async def check_chat_project(self, request, owner, space, workspace_chat):
        worker = "bt-space-" + space
        self.assertEqual(await self.app["workers"].docker("exec", worker, "mkdir", "-p", "/workspace/Proofs/Lab"), 0)
        self.assertIn("Proofs", (await request(owner, "projects"))["folders"])
        self.assertIn("Lab", (await request(owner, "projects?path=Proofs"))["folders"])
        result = await request(owner, "sessions", "POST", json={"project": "Proofs/Lab", "audience": []})
        session, branch = result["session"], result["branch"]["branch_id"]
        self.assertEqual(session["project_root"], "/workspace/Proofs/Lab")
        chat = "sessions/" + session["session_id"]
        await request(owner, chat + "/file?path=answer.txt", "POST", status=201, data=b"42\n")
        self.assertEqual(await request(owner, workspace_chat + "/file?path=Proofs/Lab/answer.txt"), b"42\n")
        self.assertEqual((await request(owner, chat + "/directory"))["entries"], ["answer.txt"])

        headers = {"Cookie": COOKIE + "=" + owner, "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
        terminal = chat + "/terminal"
        async with self.client.post("/w/" + space + "/" + terminal, headers=headers,
                                    json={"branch_id": branch, "cols": 80, "rows": 24}) as response:
            self.assertEqual(response.status, 200)
            ready = json.loads(await response.content.readline())
            mode = os.environ.get("BT_WORKSPACE_NETWORK", "controlled")
            self.assertEqual(ready["offline"], mode == "offline")
            self.assertEqual(ready["proxy"], mode == "controlled")
            handle = ready["id"]
            await request(owner, terminal + "/" + handle, "POST", status=202, json={
                "branch_id": branch, "action": "input", "text": "pwd; cat answer.txt; exit\n",
            })
            output = bytearray()
            async with asyncio.timeout(15):
                async for line in response.content:
                    frame = json.loads(line) if line.strip() else {}
                    if "output" in frame:
                        output.extend(base64.b64decode(frame["output"]))
            self.assertIn(b"/workspace/Proofs/Lab", output)
            self.assertIn(b"\n42\r\n", output)

        spawned = await request(owner, chat + "/spawn", "POST", json={
            "parent_branch_id": branch, "objective": "Inspect the observations", "dispatch": False,
        })
        child = spawned["child_session"]
        self.assertEqual(child["parent_session_id"], session["session_id"])
        self.assertEqual(child["project_root"], session["project_root"])
        child_file = "sessions/" + child["session_id"] + "/file?path=answer.txt"
        self.assertEqual(await request(owner, child_file), b"42\n")
        stream = "/w/" + space + "/" + chat + "/subagents/stream?" + child["session_id"] + "=0"
        async with asyncio.timeout(10), self.client.get(stream, headers=headers) as response:
            self.assertEqual(response.status, 200)
            frame = await response.content.readuntil(b"\n\n")
            event = next(json.loads(line[5:]) for line in frame.splitlines() if line.startswith(b"data:"))
            self.assertEqual(event["data"]["session_id"], child["session_id"])

        archive = await request(owner, chat + "/task.bttrace")
        with zipfile.ZipFile(io.BytesIO(archive)) as trace:
            events = [json.loads(line)["event"] for name in trace.namelist() if name.endswith("/events.jsonl")
                      for line in trace.read(name).splitlines()]
        folders = {event["session_id"]: event["payload"]["SessionStarted"]["project_root"]
                   for event in events if "SessionStarted" in event["payload"]}
        self.assertEqual(folders, dict.fromkeys((session["session_id"], child["session_id"]), "/workspace/Proofs/Lab"))

    @unittest.skipUnless(
        os.environ.get("BT_TEST_DOCKER") == "1",
        "set BT_TEST_DOCKER=1 for native Docker workspaces",
    )
    async def test_live_storage_policy(self):
        owner = self.store.login(OWNER, "Owner")
        space = self.store.create(OWNER, "Storage test")
        workers = self.app["workers"]
        headers = {"Cookie": COOKIE + "=" + owner, "Origin": ORIGIN, "X-Belltower-Workspace": "1"}
        base = f"/w/{space}/"
        try:
            measured = await self.client.get(base+"storage", headers=headers)
            self.assertEqual(measured.status, 200, await measured.text())
            previous = (await measured.json())["limits"]
            self.assertEqual(previous, {"folder_mib":8192, "reserve_mib":1024})
            created = await self.client.post(base+"sessions", headers=headers,
                json={"display_name":"Storage", "audience":[], "project":""})
            chat = base+"sessions/"+(await created.json())["session"]["session_id"]
            file = chat + "/file?path=keep"
            self.assertEqual((await self.client.post(file, headers=headers, data=b"before")).status, 201)
            for limits in ({"folder_mib":0,"reserve_mib":1}, {**previous, "folder":"other"}):
                self.assertEqual((await self.client.post(base+"storage",headers=headers,json=limits)).status,400)
            updated = {"folder_mib":64, "reserve_mib":1048576000}
            saved = await self.client.post(base+"storage", headers=headers, json=updated)
            self.assertEqual((await saved.json())["limits"], updated)
            self.assertEqual((await self.client.get(file, headers=headers)).status, 200)
            upload = chat + "/file?path=after"
            self.assertEqual((await self.client.post(upload,headers=headers,data=b"after")).status,507)
            await workers.close()
            self.assertEqual((await (await self.client.get(base+"storage",headers=headers)).json())["limits"],updated)
            restored = await self.client.post(base+"storage",headers=headers,json=previous)
            self.assertEqual(restored.status,200)
            self.assertEqual((await self.client.post(upload,headers=headers,data=b"after")).status,201)
            self.assertEqual(await (await self.client.get(file,headers=headers)).read(),b"before")
        finally:
            await workers.close()
            await workers.docker("rm","-f","bt-space-"+space)
            await workers.docker("volume","rm","bt-space-"+space+"-files")

    @unittest.skipUnless(os.environ.get("BT_TEST_DOCKER") == "1","requires disposable Docker workers")
    async def test_live_collaboration(self):
        names = {"Test.A": "Ada", "Test.B": "Lin", "Test.C": "Mira"}
        a, b, c = (self.store.login(subject, name) for subject, name in names.items())
        space = self.store.create("Test.A", "Test workspace")
        other = self.store.create("Test.B", "Separate workspace")
        self.store.redeem(self.store.invite(space, "Test.A"), "Test.B")

        async def request(
            cookie, path, method="GET", status=200, space_id=space, **args
        ):
            headers = {
                "Cookie": COOKIE + "=" + cookie,
                "Origin": ORIGIN,
                "X-Belltower-Workspace": "1",
            }
            res = await self.client.request(
                method, "/w/" + space_id + "/" + path, headers=headers, **args
            )
            data = await res.read()
            self.assertEqual(res.status, status, (path, res.status, data[:300]))
            if "application/json" in res.headers.get("Content-Type", ""):
                return await res.json()
            return data

        async def create_at_root(audience):
            return await request(
                a,
                "sessions",
                "POST",
                json={"display_name": "Test", "audience": audience, "project": ""},
            )

        try:
            # Chat visibility and choice of working folder are independent.
            group = await create_at_root(None)
            self.assertEqual(group["session"]["connection_id"], "local")
            solo = await create_at_root([])
            route = "sessions/" + group["session"]["session_id"]
            private = "sessions/" + solo["session"]["session_id"]
            branch = group["branch"]["branch_id"]
            messages = [
                (a, "Test.A", "@Test.B what is the mean?"),
                (b, "Test.B", "@Test.A the shared mean is 5."),
            ]
            for sender, _, message in messages:
                await request(
                    sender,
                    route + "/chat",
                    "POST",
                    json={
                        "branch_id": branch,
                        "participant": "claimed",
                        "message_id": str(uuid.uuid4()),
                        "text": message,
                    },
                )
            history = str(await request(a, route + "/chat/history"))
            for _, subject, message in messages:
                self.assertIn(subject, history)
                self.assertIn(message, history)
            self.assertNotIn("claimed", history)
            child = await request(
                a,
                private + "/spawn",
                "POST",
                json={
                    "parent_branch_id": solo["branch"]["branch_id"],
                    "objective": "Review",
                    "dispatch": False,
                },
            )
            childpath = "sessions/" + child["child_session"]["session_id"]
            await request(a, childpath + "/workflow")
            for path in [private, childpath]:
                for suffix in [
                    "workflow",
                    "chat/history",
                    "task.bttrace",
                    "events/stream",
                    "subagents/stream",
                    "directory",
                ]:
                    await request(b, path + "/" + suffix, status=404)
            self.assertEqual(
                [s["session_id"] for s in (await request(b, "chats"))["sessions"]],
                [group["session"]["session_id"]],
            )
            await request(c, "chats", status=404)
            self.store.redeem(self.store.invite(space, "Test.A"), "Test.C")
            await self.check_direct_messages(request, space, a, b, c)
            await request(c, private + "/task.bttrace", status=404)
            await request(c, childpath + "/events/stream", status=404)
            await request(a, "chats", space_id=other, status=404)
            self.assertFalse((await request(b, "chats", space_id=other))["sessions"])
            await request(
                a,
                route + "/file?path=observations.csv",
                "POST",
                status=201,
                data=b"signal\n2\n8\n",
            )
            self.assertEqual(
                await request(b, route + "/file?path=observations.csv"),
                b"signal\n2\n8\n",
            )
            self.assertEqual(
                await request(c, route + "/file?path=observations.csv"),
                b"signal\n2\n8\n",
            )
            self.assertIn(
                "observations.csv", str(await request(a, private + "/directory"))
            )
            fresh = await request(a, "sessions", "POST", json={"audience": []})
            self.assertNotEqual(fresh["session"]["project_root"], group["session"]["project_root"])
            folder = "sessions/" + fresh["session"]["session_id"] + "/directory"
            self.assertNotIn("observations.csv", (await request(a, folder))["entries"])
            second = await request(
                b, "sessions", "POST", space_id=other, json={"display_name": "Separate", "project": ""}
            )
            secondpath = "sessions/" + second["session"]["session_id"]
            self.assertNotIn(
                "observations.csv",
                str(await request(b, secondpath + "/directory", space_id=other)),
            )
            archive = await request(b, route + "/task.bttrace")
            res = await self.client.post(
                "/viewer/api/task?space=" + space,
                data=archive,
                headers={
                    "Cookie": COOKIE + "=" + b,
                    "Origin": ORIGIN,
                    "X-Bt-Viewer": "1",
                    "Content-Type": "application/octet-stream",
                },
            )
            self.assertEqual(
                res.status, 200, await res.text() if res.status != 200 else ""
            )
            document = (await res.json())["document"]
            (session,) = document["sessions"]
            self.assertEqual(
                session["participants"], {"Test.A": "Ada", "Test.B": "Lin"}
            )
            entries = [event["entry"] for event in session["events"]]
            self.assertEqual(
                [
                    (entry["title"], entry["text"])
                    for entry in entries
                    if entry["kind"] == "user"
                ],
                [(subject, message) for _, subject, message in messages],
            )
            self.assertFalse(any(entry["kind"] == "assistant" for entry in entries))
            await self.check_chat_project(request, a, space, route)
            delete_headers = {"Cookie": COOKIE + "=" + a, "Origin": ORIGIN}
            base = "/api/spaces/" + space
            self.assertEqual((await self.client.post(base + "/chats/" + group["session"]["session_id"] + "/delete", headers=delete_headers)).status, 200)
            await request(b, route + "/chat/history", status=404)
            await request(a, private + "/chat/history")
            self.assertEqual((await self.client.post(base + "/delete", headers=delete_headers)).status, 200)
            self.assertFalse((self.base / space / "journal.sqlite").exists())
            workers = self.app["workers"]
            self.assertNotEqual(await workers.docker("container", "inspect", "bt-space-" + space), 0)
            self.assertNotEqual(await workers.docker("volume", "inspect", "bt-space-" + space + "-files"), 0)
            self.assertEqual(await workers.docker("container", "inspect", "bt-space-" + other), 0)

        finally:
            workers = self.app["workers"]
            await workers.close()
            for isolated in (space, other):
                # These names are fresh UUIDs from this disposable test store.
                await workers.docker("rm", "-f", "bt-space-" + isolated)
                await workers.docker("volume", "rm", "bt-space-" + isolated + "-files")
