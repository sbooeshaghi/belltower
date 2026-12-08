import asyncio
import base64
import hashlib
from pathlib import Path
import secrets
import tempfile
import unittest
from urllib.parse import parse_qs, urlparse

from aiohttp import web
from aiohttp.test_utils import TestClient, TestServer

import router
from host import initialize

ORIGIN = "https://router.example.org"
PEOPLE = {"first": ("0000-0000-0000-0001", "Ada"), "second": ("0000-0000-0000-0002", "Lin")}


class TestOrcid:
    def authorize(self, origin, state, verifier):
        return "https://orcid.example/signin?state=" + state

    async def identify(self, http, origin, query, verifier):
        return PEOPLE[query["code"]]


class RouteTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = Path(directory.name)
        self.pin, cert, self.secret = initialize(self.state)
        self.cert = base64.b64encode(cert).decode()
        config = {"origin": ORIGIN, "hosts": {self.pin: router.digest(self.secret)}}
        self.app = router.application(config, router.HERE.parents[1] / "crates/bt-web/src/workspace",
                                      self.state, signin=TestOrcid())
        self.client = TestClient(TestServer(self.app))
        await self.client.start_server()
        self.addAsyncCleanup(self.client.close)
        self.auth = {"Authorization": "Bearer " + self.secret}

    async def login(self, person):
        first = await self.client.get("/connect/login/" + self.pin, allow_redirects=False)
        state = parse_qs(urlparse(first.headers["Location"]).query)["state"][0]
        params = {"state": state, "code": person}
        path = "/auth/callback"
        self.assertEqual((await self.client.get(path, params=params)).status, 401)
        response = await self.client.get(path, params=params,
            headers={"Cookie": router.FLOW + "=" + first.cookies[router.FLOW].value}, allow_redirects=False)
        self.assertEqual(response.status, 303)
        self.assertEqual((await self.client.get(path, params=params)).status, 401)
        return {"Origin": ORIGIN, "Cookie": router.SESSION + "=" + response.cookies[router.SESSION].value}

    async def test_identity_is_bound_to_its_host_verifier_and_one_exchange(self):
        for person in PEOPLE:
            browser = await self.login(person)
            verifier = secrets.token_urlsafe(32)
            challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
            path = "/connect/grant/" + self.pin
            wrong = await self.client.post(path, headers=browser | {"Origin":"https://other.example"}, data={"challenge":challenge})
            self.assertEqual(wrong.status, 403)
            code = (await (await self.client.post(path, headers=browser, data={"challenge":challenge})).json())["code"]
            path = "/connect/redeem/" + self.pin
            fields = {"code":code, "verifier":verifier}
            self.assertEqual((await self.client.post(path, data=fields)).status, 401)
            self.assertEqual((await self.client.post(path, data=fields | {"verifier":secrets.token_urlsafe(32)}, headers=self.auth)).status, 401)
            signed = await (await self.client.post(path, data=fields, headers=self.auth)).json()
            self.assertEqual((signed["sub"],signed["name"]), PEOPLE[person])
            self.assertEqual((signed["iss"],signed["aud"]), (ORIGIN,self.pin))
            self.assertEqual((await self.client.post(path, data=fields, headers=self.auth)).status, 401)

    async def test_relay_reconnects_without_replaying_frames(self):
        browser = await self.login("first")
        guest = await self.login("second")
        path = "/connect/hosts/" + self.pin
        self.assertEqual((await self.client.get(path)).status, 401)
        self.assertEqual((await self.client.get(path, headers=guest)).status, 503)
        control = await self.client.ws_connect("/connect/control/" + self.pin, headers=self.auth)
        await control.send_str(self.cert)
        for _ in range(20):
            r = await self.client.get(path, headers=browser)
            if r.status == 200:
                break
            await asyncio.sleep(.01)
        self.assertEqual((await r.json())["certificate"], self.cert)
        for body in [b"first TLS record", b"fresh TLS record"]:
            wire = await self.client.ws_connect("/connect/wire/" + self.pin, headers=guest)
            ticket = (await control.receive_json(timeout=2))["connect"]
            attach = await self.client.ws_connect(f"/connect/attach/{self.pin}/{ticket}", headers=self.auth)
            await wire.send_bytes(body)
            self.assertEqual(await attach.receive_bytes(timeout=2), body)
            await attach.send_bytes(b"reply")
            self.assertEqual(await wire.receive_bytes(timeout=2), b"reply")
            await wire.close()
            await attach.close()
        await control.close()

    async def test_relay_serves_its_own_client_and_exact_enrollment(self):
        page = await self.client.get("/connect/" + self.pin + "/workspace")
        self.assertIn("/connect/bootstrap.mjs", await page.text())
        self.assertEqual(page.headers["Referrer-Policy"], "no-referrer")
        self.assertEqual((await self.client.get("/connect/assets/nonexistent.mjs")).status,404)
        self.assertEqual((await self.client.get("/connect/" + "0"*64 + "/workspace")).status,404)
        self.assertEqual((await self.client.get("/connect/control/" + self.pin)).status,401)
        control = "/connect/control/" + self.pin
        for headers in (self.auth | {"Origin": ORIGIN}, {"Authorization": self.secret}):
            self.assertEqual((await self.client.get(control, headers=headers)).status, 401)
