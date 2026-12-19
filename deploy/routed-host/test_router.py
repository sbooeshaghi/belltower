import asyncio
import base64
from contextlib import closing
import hashlib
from pathlib import Path
import re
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
        self.assertEqual((await self.client.get("/health?require=messages")).status, 503)
        health = await self.client.get("/health")
        self.assertEqual(await health.json(), {"status": "ok", "service": "belltower-router"})
        install = await self.client.get("/install.sh", allow_redirects=False)
        self.assertEqual(install.status, 302)
        self.assertEqual(install.headers["Location"],
                         "https://github.com/sbooeshaghi/belltower/releases/latest/download/install.sh")
        for path in ("/workspace", "/api/workspaces"):
            self.assertEqual((await self.client.get(path)).status, 404)

    async def test_standalone_router_serves_public_install_page_and_shared_styles_only(self):
        for path, allowed in (("/download/", {"text/html"}), ("/download/style.css", {"text/css"}),
                              ("/download/download.mjs", {"text/javascript", "application/javascript"})):
            response = await self.client.get(path)
            self.assertEqual(response.status, 200)
            self.assertIn(response.content_type, allowed)
        download = await self.client.get("/download/")
        self.assertIn('/connect/sather/clock.mjs', await download.text())
        for name, mime in (("Sather-16.svg", "image/svg+xml"), ("Sather-64.svg", "image/svg+xml"),
                           ("clock.mjs", "text/javascript")):
            response = await self.client.get("/connect/sather/" + name)
            self.assertEqual(response.status, 200)
            self.assertEqual(response.content_type, mime)
        self.assertEqual((await self.client.get("/connect/sather/Sather-24.svg")).status, 404)

        for path in ("/download/README.md", "/download/account-keys.mjs", "/download/router.py"):
            self.assertEqual((await self.client.get(path)).status, 404)

    async def test_router_serves_the_built_rust_client(self):
        for name in ("workspace-tls.js", "workspace-tls_bg.wasm"):
            (self.state / name).write_bytes(name.encode())
            response = await self.client.get("/connect/" + name)
            self.assertEqual(response.status, 200)
            self.assertEqual(await response.read(), name.encode())

    async def test_only_versioned_client_files_are_reused_across_hosts(self):
        page = await self.client.get("/connect/" + self.pin + "/workspace")
        self.assertEqual(page.headers["Cache-Control"], "no-store")
        html = await page.text()
        base = re.search(r'src="(/connect/ui/[0-9a-f]{64}/)bootstrap\.mjs"', html)[1]
        for name in ("transport.mjs", "assets/live.mjs", "assets/style.css", "workspace-tls.js"):
            self.assertIn(base + name, html)
        self.assertIn('href="/connect/sather/Sather-16.svg"', html)
        self.assertNotIn("katex.mjs", html)
        self.assertNotIn("xterm.mjs", html)
        bridge = await self.client.get("/connect/assets/live.mjs")
        self.assertIn(base + "assets/live.mjs", await bridge.text())
        self.assertNotIn("immutable", bridge.headers["Cache-Control"])
        module = await self.client.get(base + "assets/app.mjs", headers={"Accept-Encoding": "gzip"})
        self.assertEqual(module.headers["Content-Encoding"], "gzip")
        self.assertIn("immutable", module.headers["Cache-Control"])
        plain = await self.client.get(base + "assets/app.mjs", headers={"Accept-Encoding": "identity"})
        self.assertNotIn("Content-Encoding", plain.headers)
        self.assertEqual(await module.read(), await plain.read())
        for path in (base + "router.py", base + "assets/index.html", base + "desktop/account",
                     "/connect/ui/" + "0"*64 + "/assets/app.mjs"):
            error = await self.client.get(path)
            self.assertEqual(error.status, 404)
            self.assertEqual(error.headers["Cache-Control"], "no-store")

    async def test_client_revision_tracks_transitive_changes_and_freezes_the_served_bytes(self):
        assets = self.state / "assets"
        assets.mkdir()
        (assets / "index.html").write_text('<script src="/workspace/app.mjs"></script>')
        leaf = assets / "thread.mjs"
        leaf.write_text("export const version = 1;")
        before, _, _, serve = router.chat_client(assets, self.state)
        self.assertEqual(before, router.chat_client(assets, self.state)[0])
        leaf.write_text("export const version = 2;")
        self.assertNotEqual(before, router.chat_client(assets, self.state)[0])
        old = await serve(SimpleNamespace(match_info={"file":"assets/thread.mjs"}, headers={}))
        self.assertEqual(old.body, b"export const version = 1;")
        revision = router.chat_client(assets, self.state)[0]
        (self.state / "workspace-tls_bg.wasm").write_bytes(b"new transport")
        self.assertNotEqual(revision, router.chat_client(assets, self.state)[0])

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
        self.assertTrue(response.cookies[router.SESSION]["httponly"])
        view = response.cookies[router.VIEW]
        self.assertTrue(view["secure"])
        self.assertFalse(view["httponly"])
        self.assertNotEqual(view.value, response.cookies[router.SESSION].value)
        if destination in ("desktop", "account", "keys", "device"):
            self.assertEqual(response.headers["Location"], "/connect/" + destination)
        self.assertEqual((await self.client.get(path, params=params)).status, 401)
        return {"Origin": ORIGIN, "Cookie": router.SESSION + "=" + response.cookies[router.SESSION].value}

    async def test_device_is_bound_to_orcid_verifier_and_installation(self):
        from native_account import hashed
        person = await self.login("first", "device")
        other = await self.login("second", "device")
        target = dict(kind="search",id="exa",provider="exa",endpoint="https://api.exa.ai")
        verifier = secrets.token_urlsafe(32)
        subject = PEOPLE["first"][0]

        async def post(action, data=None, headers=None, status=200):
            r = await self.client.post("/connect/device/"+action, json=data or {}, headers=headers)
            self.assertEqual(r.status,status,action)
            return await r.json() if status==200 else None

        async def new():
            return (await post("start", dict(machine="atlas", challenge=hashed(verifier))))["code"]

        cancelled = await new()
        await post("cancel", dict(code=cancelled,verifier=verifier))
        await post("confirm", dict(code=cancelled,subject=subject), person, 410)
        code=await new()
        poll=dict(code=code,verifier=verifier)
        await post("poll",poll,status=202)
        await post("poll",poll,status=429)
        await post("poll",dict(code=code,verifier=secrets.token_urlsafe(32)),status=403)
        confirm=dict(code=code, subject=subject, approve=True)
        await post("confirm",confirm,other,409)
        await post("confirm",confirm,person)
        await post("confirm",confirm,person,409)
        session=await post("poll",poll)
        await post("poll",poll,status=410)
        self.assertEqual(session["name"], PEOPLE["first"][1])
        bearer={"Authorization":"Bearer "+session["access"]}
        self.assertEqual((await post("status",headers=bearer))["subject"], subject)
        await post("key",dict(target=target),bearer,404)
        await post("save",dict(target=target,key="fake-first"),bearer)
        self.assertNotIn("fake-first",str(await post("list", headers=bearer)))
        self.assertEqual((await post("key",dict(target=target),bearer))["key"],"fake-first")
        await post("key",dict(target=dict(target,endpoint="https://other.example")),bearer,404)
        handoff = await post("handoff",headers=bearer)
        controller = await post("claim",handoff)
        await post("claim",handoff,status=410)
        child = {"Authorization":"Bearer "+controller["access"]}
        self.assertEqual(controller["name"], PEOPLE["first"][1])
        self.assertEqual((await post("key",dict(target=target),child))["key"],"fake-first")
        await post("disconnect",dict(target=target),child)
        await post("key",dict(target=target),child,403)
        self.assertEqual((await post("key",dict(target=target),bearer))["key"],"fake-first")
        await post("web",headers=child,status=403)
        await post("handoff",headers=child,status=403)
        await post("allow",dict(target=target),child)
        self.assertEqual((await post("key",dict(target=target),child))["key"],"fake-first")
        restarted = await post("claim", await post("handoff", headers=bearer))
        self.assertEqual(restarted["installation"], controller["installation"])
        await post("status", headers=child, status=401)
        await post("refresh", dict(refresh=controller["refresh"]),status=401)
        controller = restarted
        child = {"Authorization":"Bearer "+controller["access"]}
        self.assertEqual((await post("key",dict(target=target),child))["key"],"fake-first")
        for action, expected in (("save","fake-second"),("remove",None)):
            result=await self.client.post("/connect/keys/"+action, headers=person,
                                          json=dict(target=target,key=expected,subject=subject))
            self.assertEqual(result.status,200)
            if expected:
                self.assertEqual((await post("key",dict(target=target),bearer))["key"],expected)
            else:
                await post("key",dict(target=target),bearer,404)
        refreshed = await post("refresh",dict(refresh=session["refresh"]))
        await post("refresh",dict(refresh=session["refresh"]),status=401)
        await post("status",headers=bearer,status=401)
        bearer={"Authorization":"Bearer "+refreshed["access"]}
        device=dict(id=session["installation"])
        await post("forget",device,other,403)
        web = await self.client.post("/connect/device/web", headers=bearer, json={})
        self.assertEqual(web.status, 200)
        desktop = {"Origin": ORIGIN, "Cookie": router.SESSION+"="+web.cookies[router.SESSION].value}
        grant = await self.client.post("/connect/grant/"+self.pin, headers=desktop,
                                      data={"challenge": hashed(verifier)})
        self.assertEqual(grant.status, 200)
        self.assertEqual(grant.headers["Cache-Control"], "no-store")
        fields = {"code": (await grant.json())["code"], "verifier": verifier}
        await post("forget",device,person)
        self.assertEqual((await self.client.post("/connect/redeem/"+self.pin, headers=self.auth, data=fields)).status,401)
        self.assertEqual((await self.client.get("/connect/desktop/account", headers=desktop)).status,401)
        await post("status",headers=child,status=401)
        await post("refresh",dict(refresh=controller["refresh"]),status=401)
        await post("status",headers=bearer,status=401)
        await post("refresh",dict(refresh=refreshed["refresh"]),status=401)

    async def test_cancelled_signin_can_retry_the_same_destination_once(self):
        for target in (self.pin, "keys", "device", "messages?room=01010101-1122-3344-5566-123456789abc"):
            url = "/connect/login/" + target
            first = await self.client.get(url, allow_redirects=False)
            state = parse_qs(urlparse(first.headers["Location"]).query)["state"][0]
            cookie = router.FLOW + "=" + first.cookies[router.FLOW].value
            params = {"state": state, "error": "access_denied"}
            cancelled = await self.client.get("/auth/callback", params=params, headers={"Cookie": cookie})
            self.assertEqual(cancelled.status, 401)
            body = await cancelled.text()
            self.assertIn('href="' + url + '"', body)
            self.assertIn('href="/connect/account"', body)
            self.assertNotIn(state, body)
            self.assertFalse(cancelled.cookies[router.FLOW].value)
            again = await self.client.get("/auth/callback",
                params={"state": state, "code": "first"}, headers={"Cookie": cookie}, allow_redirects=False)
            self.assertEqual(again.status, 401)

    async def test_messages_login_returns_only_to_the_requested_room(self):
        room = "01010101-1122-3344-5566-123456789abc"
        for requested, expected in [(room, room), ("other/path", "unavailable"), ("", "unavailable")]:
            first = await self.client.get("/connect/login/messages", params={"room": requested}, allow_redirects=False)
            state = parse_qs(urlparse(first.headers["Location"]).query)["state"][0]
            cookie = router.FLOW + "=" + first.cookies[router.FLOW].value
            result = await self.client.get("/auth/callback", params={"state": state, "code": "first"},
                                           headers={"Cookie": cookie}, allow_redirects=False)
            self.assertEqual(result.headers["Location"], "/connect/messages#" + expected)

    async def test_account_directory_signin_without_known_host(self):
        browser = await self.login("first", "account")
        response = await self.client.get("/connect/desktop/account", headers=browser)
        self.assertEqual(response.status, 200)
        self.assertEqual(response.headers["Cache-Control"], "no-store")
        self.assertEqual((await response.json())["subject"], PEOPLE["first"][0])

    async def test_personal_keys_are_private_persistent_and_bound_to_one_account(self):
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
        self.assertEqual(inventory["name"], PEOPLE["first"][1])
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
        # Retire the endpoints that exported persistent copies, even for owners.
        for action in ("cli-grant", "host-grant", "redeem"):
            self.assertIn((await change(action)).status, (404,405))
        self.assertEqual((await change("save", guest, subject=PEOPLE["second"][0], key="second-fixture-key")).status,200)
        self.assertEqual((await change("remove")).status,200)
        self.assertEqual((await (await self.client.get(base+"/list",headers=owner)).json())["keys"],[])
        self.assertEqual((await (await self.client.get(base+"/list",headers=guest)).json())["keys"],[target])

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
                    signed_out = await self.client.post("/connect/logout", headers=browser)
                    self.assertEqual(signed_out.status, 200)
                    self.assertEqual(signed_out.cookies[router.VIEW]["max-age"], "0")
                elif reason == "switch":
                    await self.login("second", previous=browser)
                with patch.object(router, "time", SimpleNamespace(monotonic=lambda: issued + 15)):
                    response = await self.client.post("/connect/redeem/" + self.pin, headers=self.auth,
                                                      data={"code":code, "verifier":verifier})
                    self.assertEqual(response.status, 401)

    async def test_enrollment_rejects_consent_for_a_previous_account(self):
        from desktop_host import pairing

        state = self.state / "new-host"
        pin, cert, secret = initialize(state)
        url, proof = pairing(ORIGIN, state, pin, cert, secret)
        browser = await self.login("first", "desktop")
        directory = "/connect/desktop/account"
        preview = await (await self.client.get(directory, headers=browser)).json()
        fields = dict(parse_qs(urlparse(url).fragment))
        approval = {k: fields[k][0] for k in ("pin", "challenge")} | {"subject": preview["subject"]}
        self.assertEqual(approval["subject"], PEOPLE["first"][0])
        active = await self.login("second", "desktop", previous=browser)
        approve, claim = "/connect/desktop/approve", "/connect/desktop/claim"
        self.assertEqual((await self.client.post(approve, headers=active, data=approval)).status, 409)
        self.assertEqual((await self.client.post(claim, data=proof)).status, 202)
        original = await self.login("first", "desktop", previous=active)
        self.assertEqual((await self.client.post(approve, headers=original, data=approval)).status, 200)
        result = await self.client.post(claim, data=proof)
        self.assertEqual(result.status, 200)
        self.assertEqual((await result.json())["owner"], PEOPLE["first"][0])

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
            self.assertEqual((await self.client.post(approve, data=fields, headers=browser)).status, 409)
            fields["subject"] = owner
            self.assertEqual((await self.client.post(approve, data=fields, headers=browser)).status, 200)
            self.assertEqual((await self.client.post(claim, data=proof | {"credential":"0"*64})).status, 403)
            self.assertEqual((await (await self.client.post(claim, data=proof)).json())["owner"], owner)
            self.assertEqual((await self.client.post(claim, data=proof)).status, 202)
            path = "/connect/desktop/hosts/"+pin
            self.assertEqual((await self.client.get(path)).status, 401)
            auth = {"Authorization":"Bearer "+secret}
            self.assertEqual((await (await self.client.get(path, headers=auth)).json())["owner"], owner)
            other = await self.login("second" if person == "first" else "first", "desktop")
            other_subject = PEOPLE["second" if person == "first" else "first"][0]
            self.assertEqual((await self.client.post(approve, data=fields, headers=other)).status, 409)
            self.assertEqual((await self.client.post(approve, data=fields | {"subject": other_subject}, headers=other)).status, 200)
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
            hint = {"Cookie": router.VIEW + "=" + connection}
            self.assertEqual((await self.client.get(peer, headers=hint)).status, 401)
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
            # Joined hosts only supply status for the exact routes already known.
            joined = await (await self.client.get(directory+"?known="+pin+",invalid", headers=other)).json()
            self.assertEqual(joined["online"], {pin: True})
            self.assertNotIn(pin, {h["pin"] for h in joined["hosts"]})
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
        self.assertRegex(await page.text(), r"/connect/ui/[0-9a-f]{64}/bootstrap\.mjs")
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
