"""A server pairs once and serves the same workspace to two routed clients after restart."""

import asyncio
import io
import json
import os
import ssl
import subprocess
import sys
import tempfile
import unittest
import uuid
import zipfile
from contextlib import asynccontextmanager, nullcontext, suppress
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, patch
from urllib.parse import parse_qs, urlsplit

from aiohttp import DummyCookieJar

import host
import headless
from routed_test_client import login, router_fixture, signed_in
from test_router import PEOPLE


@asynccontextmanager
async def running(options, state):
    identity = host.initialize(state)
    task = asyncio.create_task(host.serve(options, state, *identity))

    async def stage(expected):
        async with asyncio.timeout(30):
            while True:
                if task.done():
                    await task
                    raise AssertionError("The gateway exited before " + expected)
                path = state / "headless-status.json"
                if path.exists():
                    info = json.loads(path.read_text())
                    if info["stage"] == expected:
                        return info
                await asyncio.sleep(0.05)

    try:
        yield identity[0], stage
    finally:
        task.cancel()
        with suppress(asyncio.CancelledError):
            await task


class HeadlessTests(unittest.IsolatedAsyncioTestCase):
    async def journal(self, request, space, chat):
        result = await request("GET", f"/w/{space}/sessions/{chat}/task.bttrace")
        self.assertEqual(result.status, 200)
        with zipfile.ZipFile(io.BytesIO(await result.read())) as trace:
            return trace.read(f"evidence/{chat}/events.jsonl")

    async def test_worker_failure_precedes_enrollment(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            pin, cert, secret = host.initialize(state)
            options = SimpleNamespace(action="headless", origin="https://router.example", image="missing")
            with patch.object(headless, "check_worker", side_effect=ValueError("Docker permission denied")), \
                    patch.object(headless, "registered_owner") as register:
                with self.assertRaisesRegex(ValueError, "permission denied"):
                    await host.serve(options, state, pin, cert, secret)
                register.assert_not_called()
            self.assertEqual(json.loads((state / "headless-status.json").read_text()),
                             {"stage": "error", "message": "Docker permission denied"})
            self.assertFalse((state / "access.sqlite").exists())

    async def test_approval_owner_guest_and_existing_state(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            state = root / "server"
            origin, client, runner, site = await router_fixture(root)
            self.addAsyncCleanup(runner.cleanup)
            await site.start()
            real_worker = os.getenv("BT_TEST_DOCKER") == "1"
            probe = nullcontext() if real_worker else patch.object(headless, "check_worker", new=AsyncMock())
            options = SimpleNamespace(action="headless", origin=origin,
                                      server=os.getenv("BT_SERVER_BIN", sys.executable),
                                      image=os.getenv("BT_WORKER_IMAGE", "test-worker"), connection="openrouter")
            with probe, patch.object(headless, "ClientSession", client), patch.object(host.gateway, "ClientSession", client):
                async with client(cookie_jar=DummyCookieJar()) as http:
                    owner, guest = await login(http, origin, "first"), await login(http, origin, "second")
                    async with running(options, state) as (pin, stage):
                        trust = ssl.create_default_context(cafile=str(state / "identity/host.pem"))
                        approval = await stage("approval")
                        fields = {k: v[0] for k, v in parse_qs(urlsplit(approval["approval"]).fragment).items()}
                        self.assertEqual((fields.pop("client"), fields["pin"], fields["challenge"][:8].upper()),
                                         ("headless", pin, approval["code"]))
                        # The host is enrolled only after its owner approves the code.
                        self.assertEqual((await http.get(origin + "/connect/hosts/" + pin, headers=owner)).status, 404)
                        self.assertEqual((await http.post(origin + "/connect/desktop/approve", headers=owner,
                                                         data=fields | {"subject": PEOPLE["first"][0]})).status, 200)
                        await stage("online")
                        with self.assertRaisesRegex(ValueError, "already runs this host"):
                            await host.serve(options, state, *host.initialize(state))
                        async with signed_in(http, origin, pin, trust, owner) as mine, \
                                signed_in(http, origin, pin, trust, guest) as theirs:
                            info = (await (await mine("GET", "/api/workspace")).json())["hosted"]
                            space = info["space"]
                            self.assertEqual(info["spaces"][0]["owner"], PEOPLE["first"][0])
                            self.assertTrue(info["account"]["can_manage_provider_keys"])
                            self.assertEqual((await theirs("GET", "/api/workspace?space=" + space)).status, 404)
                            invite = await (await mine("POST", f"/api/spaces/{space}/invite", json={})).json()
                            token = parse_qs(urlsplit(invite["url"]).fragment)["invite"][0]
                            self.assertEqual((await theirs("POST", "/join/" + token)).status, 303)
                            if real_worker:
                                name = "bt-space-" + str(uuid.UUID(space))
                                self.addCleanup(subprocess.run, ["docker", "volume", "rm", name + "-files"], capture_output=True)
                                self.addCleanup(subprocess.run, ["docker", "rm", "-f", name], capture_output=True)
                                created = await mine("POST", f"/w/{space}/sessions", json={"display_name": "Server proof"})
                                self.assertEqual(created.status, 200, await created.text())
                                chat = (await created.json())["session"]["session_id"]
                                path = f"/w/{space}/sessions/{chat}"
                                branch = (await (await mine("GET", path + "/location")).json())["active_branch_id"]
                                note = {"branch_id": branch, "message_id": str(uuid.uuid4()), "text": "Ready for review."}
                                self.assertEqual((await mine("POST", path + "/chat", json=note)).status, 200)
                                file = path + "/file?path=proof.txt"
                                self.assertEqual((await mine("POST", file, data=b"proof\n")).status, 201)
                                before = await self.journal(mine, space, chat)
                                self.assertIn(b"Ready for review.", before)
                    # The manual Ubuntu host predates this local owner receipt. It already has durable data.
                    (state / "desktop-binding.json").unlink()
                    async with running(options, state) as (same_pin, stage):
                        self.assertEqual(same_pin, pin)
                        await stage("online")
                        async with signed_in(http, origin, pin, trust, guest) as reopened:
                            after = (await (await reopened("GET", "/api/workspace")).json())["hosted"]
                            self.assertEqual(after["space"], space)
                            self.assertFalse(after["account"]["can_manage_provider_keys"])
                            if real_worker:
                                self.assertEqual(await (await reopened("GET", file)).read(), b"proof\n")
                                self.assertEqual(await self.journal(reopened, space, chat), before)
