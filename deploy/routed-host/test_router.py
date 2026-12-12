import asyncio
import base64
from contextlib import closing
import hashlib
from pathlib import Path
import secrets
import sqlite3
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlparse

from aiohttp import WSServerHandshakeError, web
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
        config = {"origin": ORIGIN, "hosts": {self.pin: router.digest(self.secret)},
                  "host_registry": str(self.state/"hosts.sqlite")}
        self.app = router.application(config, router.HERE.parents[1] / "crates/bt-web/src/workspace",
                                      self.state, signin=TestOrcid())
        self.client = TestClient(TestServer(self.app))
        await self.client.start_server()
        self.addAsyncCleanup(self.client.close)
        self.auth = {"Authorization": "Bearer " + self.secret}

    async def test_router_origin_serves_join_and_health_without_a_workspace_gateway(self):
        home = await self.client.get("/")
        self.assertEqual(home.status, 200)
        self.assertIn("/connect/home.mjs", await home.text())
        self.assertEqual((await self.client.get("/connect/home.mjs")).status, 200)
        health = await self.client.get("/health")
        self.assertEqual(await health.json(), {"status": "ok", "service": "belltower-router"})
        install = await self.client.get("/install.sh", allow_redirects=False)
        self.assertEqual(install.status, 302)
        self.assertEqual(install.headers["Location"],
                         "https://github.com/sbooeshaghi/belltower/releases/latest/download/install.sh")
        for path in ("/workspace", "/api/workspaces"):
            self.assertEqual((await self.client.get(path)).status, 404)

    async def test_router_serves_the_built_rust_client(self):
        for name in ("workspace-tls.js", "workspace-tls_bg.wasm"):
            (self.state / name).write_bytes(name.encode())
            response = await self.client.get("/connect/" + name)
            self.assertEqual(response.status, 200)
            self.assertEqual(await response.read(), name.encode())

    async def login(self, person, destination=None, *, previous=None):
        first = await self.client.get("/connect/login/" + (destination or self.pin), allow_redirects=False)
        state = parse_qs(urlparse(first.headers["Location"]).query)["state"][0]
        params = {"state": state, "code": person}
        path = "/auth/callback"
        self.assertEqual((await self.client.get(path, params=params)).status, 401)
        cookie = router.FLOW + "=" + first.cookies[router.FLOW].value
        if previous:
            cookie += "; " + previous["Cookie"]
        response = await self.client.get(path, params=params,
            headers={"Cookie": cookie}, allow_redirects=False)
        self.assertEqual(response.status, 303)
        if destination in ("desktop", "account", "keys"):
            self.assertEqual(response.headers["Location"], "/connect/" + destination)
        self.assertEqual((await self.client.get(path, params=params)).status, 401)
        return {"Origin": ORIGIN, "Cookie": router.SESSION + "=" + response.cookies[router.SESSION].value}

    async def test_account_directory_signin_without_known_host(self):
        browser = await self.login("first", "account")
        response = await self.client.get("/connect/desktop/account", headers=browser)
        self.assertEqual(response.status, 200)
        self.assertEqual((await response.json())["subject"], PEOPLE["first"][0])

    async def test_personal_keys_are_private_persistent_and_bound_to_one_installation(self):
        base = "/connect/keys"
        self.assertEqual((await self.client.get(base)).status, 200)
        self.assertEqual((await self.client.get(base + "/list")).status, 401)
        owner, guest = await self.login("first", "keys"), await self.login("second", "keys")
        subject = PEOPLE["first"][0]
        target = {"kind": "search", "id": "exa", "provider": "exa", "endpoint": "https://api.exa.ai"}
        literal = "fixture-" + secrets.token_hex(16)
        common = {"subject": subject, "target": target}
        async def change(action, headers=owner, **fields):
            return await self.client.post(base + "/" + action, headers=headers, json=common | fields)
        self.assertEqual((await change("save", guest, key=literal)).status, 409)
        self.assertEqual((await change("save", {**owner,"Origin":"https://elsewhere.example"}, key=literal)).status, 403)
        self.assertEqual(await (await change("save", key=literal)).json(), {"ok": True})
        inventory = await (await self.client.get(base + "/list", headers=owner)).json()
        self.assertEqual(inventory["keys"], [target])
        self.assertNotIn(literal, str(inventory))
        self.assertEqual((await (await self.client.get(base + "/list", headers=guest)).json())["keys"], [])
        host_pin, enrollment = "b" * 64, secrets.token_urlsafe(32)
        with closing(sqlite3.connect(self.state / "hosts.sqlite")) as db, db:
            db.execute("INSERT INTO hosts VALUES (?,?,?)", (host_pin, router.digest(enrollment), subject))
            sealed, revision = db.execute("SELECT sealed, revision FROM account_keys").fetchone()
            self.assertNotIn(literal.encode(), sealed)
            from account_keys import AccountKeys
            path = self.state / "hosts.sqlite.keys"
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            reopened = AccountKeys(db, path, "https://orcid.org")
            self.assertEqual(reopened.open(subject, target, revision), literal)
        self.assertEqual((await change("host-grant", pin=self.pin)).status, 403)
        self.assertEqual((await change("host-grant", guest, subject=PEOPLE["second"][0], pin=host_pin)).status, 404)
        other = {"subject": PEOPLE["second"][0]}
        self.assertEqual((await change("save", guest, **other, key="second-fixture-key")).status, 200)
        self.assertEqual((await change("host-grant", guest, **other, pin=host_pin)).status, 403)
        code = (await (await change("host-grant", pin=host_pin)).json())["code"]
        url = base + "/redeem/" + host_pin
        auth = {"Authorization": "Bearer " + enrollment}
        body = {"code": code, "target": target}
        self.assertEqual((await self.client.post(url, headers=owner, json=body)).status, 403)
        self.assertEqual((await self.client.post(url, headers=self.auth, json=body)).status, 401)
        self.assertEqual((await self.client.post(url, headers=auth, json=body | {"target":target | {"id":"other"}})).status, 403)
        installed = await self.client.post(url, headers=auth, json=body)
        self.assertEqual(installed.headers["Cache-Control"], "no-store")
        self.assertEqual(await installed.json(), {"key":literal, "account":"https://orcid.org/" + subject, "target":target})
        self.assertEqual((await self.client.post(url, headers=auth, json=body)).status, 401)
        expired = (await (await change("host-grant", pin=host_pin)).json())["code"]
        later = router.time.monotonic() + 91
        with patch.object(router, "time", SimpleNamespace(monotonic=lambda: later)):
            self.assertEqual((await self.client.post(url, headers=auth, json={"code":expired,"target":target})).status, 401)

        verifier = secrets.token_urlsafe(32)
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
        claim = {"target":target, "verifier":verifier}
        async def redeem():
            return await self.client.post(base + "/redeem", json=claim)
        async def approve():
            return await change("cli-grant", challenge=challenge)
        self.assertEqual((await redeem()).status, 202)
        self.assertEqual((await approve()).status, 200)
        self.assertEqual((await self.client.post(base + "/redeem", headers=owner, json=claim)).status, 403)
        self.assertEqual((await (await redeem()).json())["key"], literal)
        self.assertEqual((await redeem()).status, 202)
        self.assertEqual((await approve()).status, 200)
        self.assertEqual((await change("save", key=literal + "-rotated")).status, 200)
        self.assertEqual((await redeem()).status, 409)
        self.assertEqual((await change("remove")).status, 200)
        self.assertEqual((await redeem()).status, 409)
        self.assertEqual((await (await self.client.get(base + "/list", headers=owner)).json())["keys"], [])
        verifier = secrets.token_urlsafe(32)
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
        claim["verifier"] = verifier
        self.assertEqual((await change("cli-grant", guest, **other, challenge=challenge)).status, 200)
        self.assertEqual((await (await redeem()).json())["key"], "second-fixture-key")
        self.assertEqual((await change("cli-grant", guest, **other, challenge=challenge)).status, 200)
        await self.client.post("/connect/logout", headers=guest, allow_redirects=False)
        self.assertEqual((await redeem()).status, 403)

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

    async def test_pending_signin_ends_with_its_browser_session(self):
        for reason in ("logout", "switch", "expiry"):
            with self.subTest(reason=reason):
                browser = await self.login("first")
                verifier = secrets.token_urlsafe(32)
                challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
                now = router.time.monotonic()
                # Issue a fresh code just before the browser session expires.
                issued = now + 43190 if reason == "expiry" else now
                with patch.object(router, "time", SimpleNamespace(monotonic=lambda: issued)):
                    response = await self.client.post("/connect/grant/" + self.pin, headers=browser,
                                                      data={"challenge":challenge})
                    code = (await response.json())["code"]
                if reason == "logout":
                    self.assertEqual((await self.client.post("/connect/logout", headers=browser)).status, 200)
                elif reason == "switch":
                    await self.login("second", previous=browser)
                with patch.object(router, "time", SimpleNamespace(monotonic=lambda: issued + 15)):
                    response = await self.client.post("/connect/redeem/" + self.pin, headers=self.auth,
                                                      data={"code":code, "verifier":verifier})
                    self.assertEqual(response.status, 401)

    async def test_desktop_registers_two_hosts_and_keeps_their_owners_separate(self):
        from desktop_host import pairing
        import sqlite3
        from contextlib import closing
        for person in PEOPLE:
            state = self.state/person
            pin, cert, secret = initialize(state)
            browser = await self.login(person, "desktop")
            url, proof = pairing(ORIGIN, state, pin, cert, secret)
            fields = dict(x.split("=",1) for x in url.split("#")[1].split("&"))
            owner = PEOPLE[person][0]
            claim, approve = "/connect/desktop/claim", "/connect/desktop/approve"
            self.assertEqual((await self.client.post(claim, data=proof)).status, 202)
            self.assertEqual((await self.client.post(approve, data=fields)).status, 403)
            self.assertEqual((await self.client.post(approve, data=fields, headers=browser)).status, 200)
            self.assertEqual((await self.client.post(claim, data=proof | {"credential":"0"*64})).status, 403)
            self.assertEqual((await (await self.client.post(claim, data=proof)).json())["owner"], owner)
            self.assertEqual((await self.client.post(claim, data=proof)).status, 202)
            path = "/connect/desktop/hosts/"+pin
            self.assertEqual((await self.client.get(path)).status, 401)
            auth = {"Authorization":"Bearer "+secret}
            self.assertEqual((await (await self.client.get(path, headers=auth)).json())["owner"], owner)
            other = await self.login("second" if person == "first" else "first", "desktop")
            self.assertEqual((await self.client.post(approve, data=fields, headers=other)).status, 200)
            self.assertEqual((await self.client.post(claim, data=proof)).status, 409)
            with closing(sqlite3.connect(self.state/"hosts.sqlite")) as db:
                self.assertEqual(db.execute("SELECT owner,credential FROM hosts WHERE pin=?", (pin,)).fetchone(),
                                 (owner, router.digest(secret)))
            directory = "/connect/desktop/account"
            self.assertNotIn(pin, [row["pin"] for row in (await (await self.client.get(directory, headers=other)).json())["hosts"]])
            offline = (await (await self.client.get(directory, headers=browser)).json())["hosts"]
            self.assertFalse(next(row for row in offline if row["pin"] == pin)["online"])
            peer = "/connect/hosts/" + pin
            self.assertEqual((await self.client.get(peer)).status, 401)
            unknown = "/connect/hosts/" + "0"*64
            self.assertEqual((await self.client.get(unknown)).status, 401)
            missing = await self.client.get(unknown, headers=browser)
            self.assertEqual(missing.status, 404)
            unavailable = await self.client.get(peer, headers=browser)
            self.assertEqual(unavailable.status, 503)
            connection = (await unavailable.json())["connection"]
            self.assertEqual(await unavailable.json(), {"code":"host_offline", "connection":connection})
            self.assertEqual(await missing.json(), {"code":"host_unenrolled", "connection":connection})
            other_peer = await self.client.get(peer, headers=other)
            self.assertNotEqual((await other_peer.json())["connection"], connection)
            ws = await self.client.ws_connect("/connect/control/"+pin, headers=auth | {"X-Belltower-Control":"ack-v1", "X-Belltower-Host-Name":"evolution"})
            await ws.send_str(base64.b64encode(cert).decode())
            self.assertTrue((await ws.receive_json(timeout=2))["ready"])
            self.assertTrue((await (await self.client.get(path, headers=auth)).json())["online"])
            active = await (await self.client.get(peer, headers=browser)).json()
            self.assertEqual(active["connection"], connection)
            online = (await (await self.client.get(directory, headers=browser)).json())["hosts"]
            self.assertIn({"pin":pin, "name":"evolution", "online":True}, online)
            await ws.close()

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
        peer = await r.json()
        self.assertEqual(peer["certificate"], self.cert)
        route = "/connect/wire/" + self.pin
        guest_peer = await (await self.client.get(path, headers=guest)).json()
        connection = {"connection":guest_peer["connection"]}
        for body in [b"first TLS record", b"fresh TLS record"]:
            wire = await self.client.ws_connect(route, params=connection, headers=guest)
            ticket = (await control.receive_json(timeout=2))["connect"]
            attach = await self.client.ws_connect(f"/connect/attach/{self.pin}/{ticket}", headers=self.auth)
            await wire.send_bytes(body)
            self.assertEqual(await attach.receive_bytes(timeout=2), body)
            await attach.send_bytes(b"reply")
            self.assertEqual(await wire.receive_bytes(timeout=2), b"reply")
            await wire.close()
            await attach.close()
        switched = await self.login("first", previous=guest)
        with self.assertRaises(WSServerHandshakeError) as rejected:
            await self.client.ws_connect(route, params=connection, headers=switched)
        self.assertEqual(rejected.exception.status, 401)
        await control.close()

    async def test_relay_serves_its_own_client_and_exact_enrollment(self):
        page = await self.client.get("/connect/" + self.pin + "/workspace")
        self.assertIn("/connect/bootstrap.mjs", await page.text())
        script = await self.client.get("/connect/invitation.mjs")
        self.assertEqual(script.status, 200)
        self.assertIn("openInvitation", await script.text())
        self.assertEqual(page.headers["Referrer-Policy"], "no-referrer")
        self.assertEqual((await self.client.get("/connect/assets/nonexistent.mjs")).status,404)
        self.assertEqual((await self.client.get("/connect/" + "0"*64 + "/workspace")).status,404)
        self.assertEqual((await self.client.get("/connect/control/" + self.pin)).status,401)
        control = "/connect/control/" + self.pin
        for headers in (self.auth | {"Origin": ORIGIN}, {"Authorization": self.secret}):
            self.assertEqual((await self.client.get(control, headers=headers)).status, 401)
