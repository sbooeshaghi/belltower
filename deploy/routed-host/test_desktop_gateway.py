"""An ORCID test issuer, the real desktop gateway, and two guests of the encrypted relay."""

import asyncio
import io
import json
import os
import secrets
import ssl
import subprocess
import sys
import tempfile
import unittest
import uuid
import zipfile
from contextlib import suppress
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

from aiohttp import DummyCookieJar

import host
from routed_test_client import login as browser_login, router_fixture, signed_in as workspace_session
from test_router import PEOPLE
from test_native_account import approve_process, command, run


class DesktopGatewayTests(unittest.IsolatedAsyncioTestCase):
    def test_manually_enrolled_owner_survives_app_start(self):
        from device import Device

        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            pin, der, secret = host.initialize(state)
            origin = "https://router.example"
            owner = PEOPLE["first"][0]
            store = host.Store(state / "access.sqlite")
            store.login(owner, "Original owner", initial_owner=owner)
            with self.assertRaisesRegex(ValueError, "original owner"):
                Device(state, origin, pin, der, secret)
            (state/"desktop-binding.json").write_text(json.dumps(dict(origin=origin, pin=pin, owner=owner)))
            original = Device(state, origin, pin, der, secret, owner=owner)
            resumed = Device(state, origin, pin, der, secret)
            self.assertEqual((resumed.subject, resumed.owner), (original.subject, owner))
            self.assertEqual(store.workspaces(resumed.subject)[0]["owner"], owner)
            with self.assertRaises(ValueError):
                Device(state, origin, pin, der, secret, owner=PEOPLE["second"][0])

    def cleanup_worker(self, space):
        # Only this test's freshly allocated workspace creates Docker resources.
        container = "bt-space-" + str(uuid.UUID(space))
        self.addCleanup(
            subprocess.run,
            ["docker", "volume", "rm", container + "-files"],
            capture_output=True,
        )
        self.addCleanup(
            subprocess.run, ["docker", "rm", "-f", container], capture_output=True
        )

    async def send_guest_dm(self, request, space, host_actor):
        direct = await request(
            "POST", f"/w/{space}/direct", json={"peer": host_actor}
        )
        self.assertEqual(direct.status, 200, await direct.text())
        chat = await direct.json()
        path = f"/w/{space}/sessions/{chat['session_id']}"
        message = {
            "branch_id": chat["branch_id"],
            "message_id": str(uuid.uuid4()),
            "text": "The proof is ready for review.",
        }
        reply = await request("POST", path + "/chat", json=message)
        self.assertEqual(reply.status, 200, await reply.text())
        return chat["session_id"], message, await reply.json()

    async def check_reconnected_dm(self, request, space, host_actor, sent, root):
        chat, message, original_receipt = sent
        direct = await request(
            "POST", f"/w/{space}/direct", json={"peer": host_actor}
        )
        self.assertEqual((await direct.json())["session_id"], chat)
        path = f"/w/{space}/sessions/{chat}"
        retry = await request("POST", path + "/chat", json=message)
        self.assertEqual(await retry.json(), original_receipt)
        response = await request("GET", path + "/task.bttrace")
        self.assertEqual(response.status, 200)
        archive = root / "review.bttrace"
        archive.write_bytes(await response.read())
        record = Path(os.environ["BT_SERVER_BIN"]).with_name("bt-record")
        verification = json.loads(subprocess.check_output([record, "verify", archive]))
        self.assertEqual(verification["session_id"], chat)
        with (
            zipfile.ZipFile(archive) as bundle,
            bundle.open(f"evidence/{chat}/events.jsonl") as rows,
        ):
            payloads = [json.loads(row)["event"]["payload"] for row in rows]
        messages = [
            p["MessageAppended"]["message"] for p in payloads if "MessageAppended" in p
        ]
        self.assertEqual(
            [(m["participant"], m["parts"][0]["Text"]["text"]) for m in messages],
            [(PEOPLE["second"][0], message["text"])],
        )
        self.assertFalse(
            any("CompletionRequested" in p or "TurnStarted" in p for p in payloads)
        )

    async def check_host_credentials(self, mine, theirs, state, http, origin, owner, pin):
        base = "/api/admin/credentials"
        expected = {("model", "openrouter"), ("search", "exa")}
        for kind, provider in expected:
            # Test-generated credentials exercise the real CLI store without calling a paid provider.
            secret = "desktop-test-" + secrets.token_hex(18)
            path = f"{base}/{kind}/{provider}/set"
            self.assertEqual(
                (await theirs("POST", path, json={"key": secret})).status, 404
            )
            saved = await mine("POST", path, json={"key": secret})
            self.assertEqual(saved.status, 200,await saved.text())
            public = await saved.json()
            self.assertTrue(public["credential"]["stored"])
            self.assertNotIn(secret, str(public))
        inventory = (await (await mine("GET", base)).json())["credentials"]
        self.assertEqual(
            {(row["kind"], row["id"]) for row in inventory if row["stored"]}, expected
        )
        self.assertFalse((state/"provider/auth.json").exists())
        target = next(row["account_target"] for row in inventory if row["id"] == "exa")
        subject = PEOPLE["first"][0]
        personal = "account-fixture-" + secrets.token_hex(16)
        base_account = origin + "/connect/keys/"
        data = {"subject":subject, "target":target}
        self.assertEqual((await http.post(base_account + "save", headers=owner, json=data | {"key":personal})).status, 200)
        path = base + "/search/exa/"
        self.assertEqual((await theirs("POST",path+"allow",json={})).status,404)
        disconnected = await mine("POST",path+"disconnect",json={})
        self.assertEqual(disconnected.status,200)
        self.assertFalse((await disconnected.json())["credential"]["configured"])
        used = await mine("POST",path+"allow",json={})
        self.assertEqual(used.status,200,await used.text())
        public = await used.json()
        self.assertEqual(public["credential"]["account"],"https://orcid.org/"+subject)
        self.assertEqual(public["credential"]["source"],"opensci")
        self.assertNotIn(personal,str(public))

    async def test_new_host_invite_join_and_reopen(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            origin, client, runner, router_site = await router_fixture(root, build=host.HERE / "build")
            state = root / "My Host"
            pin, der, secret = host.initialize(state)
            workspace_tls = ssl.create_default_context(
                cafile=str(state / "identity/host.pem")
            )
            options = SimpleNamespace(
                origin=origin,
                server=os.environ.get("BT_SERVER_BIN", sys.executable),
                image=os.environ.get("BT_WORKER_IMAGE", "unused"),
                connection="openrouter",
                owner=PEOPLE["first"][0], device_port=0, device_container=True,
            )

            async def start():
                if not os.environ.get("BT_SERVER_BIN"):
                    return asyncio.create_task(host.serve(options, state, pin, der, secret))
                ticket = await run(await command(options.server, parent_env, root,
                                                 "--desktop-account", "handoff"))
                (state/"controller.ticket").write_bytes(ticket)
                return asyncio.create_task(host.signed_gateway(options, state, pin, der, secret))

            async def wait_stage(name, process):
                async with asyncio.timeout(15):
                    while True:
                        if process.done():
                            await process
                            self.fail("Unexpected desktop gateway exit")
                        path = state / "desktop-status.json"
                        if path.exists():
                            info = json.loads(path.read_text())
                            if name in (info["stage"], info.get("sharing")) and (state/"desktop-device.json").exists():
                                return info
                        await asyncio.sleep(0.03)

            async def stop(process):
                process.cancel()
                with suppress(asyncio.CancelledError):
                    await process

            try:
                with (
                    patch.object(host.gateway, "ClientSession", client),
                ):
                    async with client(cookie_jar=DummyCookieJar()) as http:

                        def login(person):
                            return browser_login(http, origin, person)

                        await router_site.start()
                        if os.environ.get("BT_SERVER_BIN"):
                            self.enterContext(patch.dict(os.environ, BELLTOWER_ACCOUNT_ORIGIN=origin,
                                BELLTOWER_ACCOUNT_CA_FILE=str(root/"router.pem"), BELLTOWER_ACCOUNT_DIR=str(root/"account"),
                                BELLTOWER_CONFIG_DIR=str(state/"provider"), BELLTOWER_AUTH_STORE="file", HOME=str(root)))
                            parent_env = dict(os.environ, BELLTOWER_ACCOUNT_DIR=str(root/"mac-account"),
                                              BELLTOWER_CONFIG_DIR=str(root/"mac-config"))
                            binary = Path(options.server).with_name("belltower")
                            async def authorize(code):
                                user = await login("first")
                                r = await http.post(origin+"/connect/device/confirm",headers=user,
                                    json=dict(code=code,approve=True,subject=options.owner))
                                self.assertEqual(r.status,200)
                            await approve_process(await command(binary,parent_env,root,"login","--device-auth"),authorize)
                        process = await start()
                        try:
                            await wait_stage("local", process)
                            if helper := os.environ.get("BT_TEST_HOSTCTL"):
                                (root / "runtime.json").write_text(json.dumps({"origin": origin, "version": "a" * 64}))
                                # The container handoff is real, but this gateway runs in the
                                # test process. Only simulate Docker's loopback port mapping.
                                port = json.loads((state / "desktop-device.json").read_text())["port"]
                                docker = root / "docker"
                                docker.write_text(
                                    '#!/bin/sh\n'
                                    f'[ "$1" = port ] && [ "$3" = "{port}/tcp" ] || exit 1\n'
                                    f'echo "127.0.0.1:{port}"\n'
                                )
                                docker.chmod(0o700)
                                receipt = await asyncio.to_thread(subprocess.check_output,
                                    [helper, "status", root, state], env=dict(os.environ, PATH=str(root)))
                                self.assertEqual(json.loads(receipt).get("local"), f"https://127.0.0.1:{port}/workspace")

                            async def local(method, path, **kwargs):
                                desc = json.loads((state / "desktop-device.json").read_text())
                                base = "https://127.0.0.1:" + str(desc["port"])
                                return await http.request(method, base + path, ssl=workspace_tls,
                                    server_hostname="workspace.invalid", allow_redirects=False,
                                    headers={"Authorization":"Bearer " + desc["token"], "Origin":base,
                                             "X-Belltower-Workspace":"1"}, **kwargs)

                            fresh = (await (await local("GET", "/api/workspace")).json())["hosted"]
                            self.assertEqual(fresh["spaces"], [])
                            host_actor = fresh["account"]["subject"]
                            create = await local("POST", "/api/spaces", json={"name":"Proof workshop"})
                            space = (await create.json())["id"]
                            other = (await (await local("POST", "/api/spaces", json={"name":"Private notes"})).json())["id"]
                            self.assertFalse((state / "desktop-binding.json").exists())
                            chat_path = None
                            if os.environ.get("BT_TEST_DOCKER") == "1":
                                self.cleanup_worker(space)
                                created = await local("POST", f"/w/{space}/sessions", json={"display_name":"Local proof"})
                                self.assertEqual(created.status, 200, await created.text())
                                chat = (await created.json())["session"]["session_id"]
                                chat_path = f"/w/{space}/sessions/{chat}"
                                branch = (await (await local("GET", chat_path + "/location")).json())["active_branch_id"]
                                note = {"branch_id":branch, "message_id":str(uuid.uuid4()), "text":"Saved before sharing."}
                                self.assertEqual((await local("POST", chat_path + "/chat", json=note)).status, 200)
                                self.assertEqual((await local("POST", chat_path + "/file?path=proof.txt", data=b"proof\n")).status, 201)
                                async def events_from(request):
                                    exported = await request("GET", chat_path+"/task.bttrace")
                                    self.assertEqual(exported.status, 200)
                                    with zipfile.ZipFile(io.BytesIO(await exported.read())) as bundle:
                                        return [json.loads(row) for row in bundle.open(f"evidence/{chat}/events.jsonl")]
                                original = await events_from(local)
                            await stop(process)
                            process = await start()
                            await wait_stage("local", process)
                            self.assertEqual((await (await local("GET", "/api/workspace?space="+space)).json())["hosted"]["space"], space)
                            if chat_path:
                                self.assertEqual(await (await local("GET", chat_path+"/file?path=proof.txt")).read(), b"proof\n")
                            owner, guest = await login("first"), await login("second")
                            await local("POST", f"/device/spaces/{space}/share", json={})
                            await wait_stage("approval", process)
                            pending = await (await local("GET", f"/device/spaces/{space}/share")).json()
                            fields = {
                                k: v[0]
                                for k, v in parse_qs(
                                    urlsplit(pending["approval"]).fragment
                                ).items()
                            }
                            self.assertEqual(
                                fields["challenge"][:8].upper(), pending["code"]
                            )
                            self.assertEqual(
                                (
                                    await http.post(
                                        origin + "/connect/desktop/approve",
                                        headers=owner,
                                        data=fields | {"subject": PEOPLE["first"][0]},
                                    )
                                ).status,
                                200,
                            )
                            await wait_stage("online", process)

                            def signed_in(browser):
                                return workspace_session(http, origin, pin, workspace_tls, browser)

                            sent = None
                            async with (
                                signed_in(owner) as mine,
                                signed_in(guest) as theirs,
                            ):
                                progress = await (await local("GET", f"/device/spaces/{space}/share")).json()
                                share = {"space":space, "token":parse_qs(urlsplit(progress["url"]).fragment)["share"][0]}
                                self.assertEqual((await mine("GET", "/api/workspace?space="+space)).status, 404)
                                self.assertEqual((await mine("POST", f"/device/spaces/{other}/share", json={})).status, 404)
                                self.assertEqual((await theirs("POST", "/routed/share", json=share)).status, 403)
                                confirmed = await mine("POST", "/routed/share", json=share)
                                self.assertEqual(confirmed.status, 200, await confirmed.text())
                                link = (await confirmed.json())["url"]
                                info = (
                                    await (await mine("GET", "/api/workspace")).json()
                                )["hosted"]
                                self.assertEqual([w["id"] for w in info["spaces"]], [space])
                                self.assertEqual(info["account"]["orcid"], PEOPLE["first"][0])
                                self.assertEqual((await mine("GET", "/api/workspace?space="+other)).status, 404)
                                if os.environ.get("BT_SERVER_BIN"):
                                    await self.check_host_credentials(
                                        mine, theirs, state, http, origin, owner, pin
                                    )
                                self.assertTrue(
                                    info["account"]["can_manage_provider_keys"]
                                )
                                self.assertEqual(
                                    (
                                        await theirs(
                                            "GET", "/api/workspace?space=" + space
                                        )
                                    ).status,
                                    404,
                                )
                                # A native share must retain the selected chat through the
                                # browser handoff, even with a broader host invite outstanding.
                                if not chat_path:
                                    chat = str(uuid.uuid4())
                                    host.Store(state/"access.sqlite").register_chat(space,chat,host_actor,[])
                                scoped = await local("POST", f"/device/spaces/{space}/chats/{chat}/share", json={})
                                self.assertEqual(scoped.status, 200, await scoped.text())
                                intent = parse_qs(urlsplit((await scoped.json())["url"]).fragment)["share"][0]
                                receipt = await mine("POST", "/routed/share", json={"space":space,"token":intent})
                                details = await receipt.json()
                                self.assertEqual(details["task"], chat)
                                token = parse_qs(urlsplit(details["url"]).fragment)["invite"][0]
                                summary = await theirs("POST", "/api/invitations/preview", json={"token":token})
                                self.assertEqual((await summary.json())["task"], chat)
                                accepted = await theirs("POST", "/join/"+token)
                                self.assertEqual(accepted.headers["Location"], f"/workspace?space={space}&task={chat}")
                                dest = await theirs("GET", f"/api/workspace?space={space}&task={chat}")
                                scope = (await dest.json())["hosted"]
                                self.assertEqual(scope["visible_task"],chat)
                                self.assertTrue(scope["chat_only"])
                                self.assertFalse(scope["can_create"])
                                self.assertEqual((await theirs("POST", f"/w/{space}/sessions", json={})).status,403)
                                invited = parse_qs(urlsplit(link).fragment)
                                self.assertEqual(invited["space"], [space])
                                self.assertEqual(
                                    (
                                        await theirs(
                                            "POST", "/join/" + invited["invite"][0]
                                        )
                                    ).status,
                                    303,
                                )
                                info = (
                                    await (
                                        await theirs(
                                            "GET", "/api/workspace?space=" + space
                                        )
                                    ).json()
                                )["hosted"]
                                self.assertEqual(
                                    {m["subject"] for m in info["members"]},
                                    {host_actor, PEOPLE["second"][0]},
                                )
                                self.assertFalse(
                                    info["account"]["can_manage_provider_keys"]
                                )
                                if os.environ.get("BT_TEST_DOCKER") == "1":
                                    self.assertEqual(await (await theirs("GET", chat_path+"/file?path=proof.txt")).read(), b"proof\n")
                                    archive = root/"local-shared.bttrace"
                                    archive.write_bytes(await (await theirs("GET", chat_path+"/task.bttrace")).read())
                                    with zipfile.ZipFile(archive) as z:
                                        events = z.read(f"evidence/{chat}/events.jsonl").decode()
                                        self.assertIn("Saved before sharing.", events)
                                        self.assertIn(host_actor, events)
                                    record = Path(options.server).with_name("bt-record")
                                    self.assertEqual(json.loads(subprocess.check_output([record, "verify", archive]))["session_id"], chat)
                                    self.assertEqual((await events_from(theirs))[:len(original)], original)
                                    sent = await self.send_guest_dm(theirs, space, host_actor)
                                self.assertIn(
                                    (
                                        await theirs("GET", "/api/admin/credentials")
                                    ).status,
                                    (403, 404),
                                )
                            await stop(process)
                            process = await start()
                            await wait_stage("online", process)
                            async with signed_in(guest) as reopened:
                                info = (
                                    await (
                                        await reopened("GET", "/api/workspace")
                                    ).json()
                                )["hosted"]
                                self.assertEqual(info["space"], space)
                                if sent is not None:
                                    await self.check_reconnected_dm(reopened, space, host_actor, sent, root)
                                async with signed_in(owner) as mine:
                                    onward = await (await local("POST", f"/device/spaces/{other}/share", json={})).json()
                                    intent = parse_qs(urlsplit(onward["url"]).fragment)["share"][0]
                                    self.assertEqual((await mine("POST", "/routed/share", json={"space": other, "token":intent})).status, 200)
                                    stale = await (await mine("POST", f"/api/spaces/{space}/invite", json={})).json()
                                    self.assertEqual((await local("POST", f"/device/spaces/{space}/stop", json={})).status, 200)
                                    self.assertEqual((await mine("GET", "/api/workspace?space="+other)).status, 200)
                                    self.assertEqual((await reopened("GET", "/api/workspace?space="+space)).status, 404)
                                    self.assertEqual((await reopened("GET", f"/w/{space}/chats")).status, 404)
                                    self.assertEqual((await reopened("POST", "/join/"+parse_qs(urlsplit(stale["url"]).fragment)["invite"][0])).status, 400)
                                    self.assertEqual((await local("POST", f"/device/spaces/{other}/stop", json={})).status, 200)
                            self.assertEqual((await local("GET", "/api/workspace?space="+space)).status, 200)
                            self.assertFalse(host.Store(state/"access.sqlite").shared(space))
                            self.assertEqual(
                                json.loads(
                                    (state / "desktop-binding.json").read_text()
                                ),
                                dict(owner=PEOPLE["first"][0], pin=pin, origin=origin),
                            )
                        finally:
                            await stop(process)
            finally:
                if "binary" in locals():
                    await run(await command(binary,parent_env,root,"logout"))
                await runner.cleanup()
