"""Run a packaged native service through enrollment, account discovery and a second client."""
import asyncio
import json
import os
from pathlib import Path
import socket
import ssl
import tempfile
import unittest
from urllib.parse import parse_qs, urlsplit
import uuid

from aiohttp import ClientSession, DummyCookieJar
from linux_service import healthy
from routed_test_client import login, router_fixture, signed_in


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
        env = dict(os.environ, HOME=str(root), SSL_CERT_FILE=str(root / "router.pem"), BELLTOWER_HOST_NAME="Lab Linux")
        gateway = bundle / "belltower-host/gateway"
        async def command(action):
            return await asyncio.create_subprocess_exec(gateway, action, resources, state, config, str(port), "local",
                env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        async def stop(process):
            if process.returncode is None:
                process.terminate()
            await process.wait()
        daemon = await command("run")
        self.addAsyncCleanup(stop, daemon)
        async with asyncio.timeout(20):
            while not await healthy(base, state / "server.token"):
                if daemon.returncode is not None:
                    self.fail((await daemon.stderr.read()).decode())
                await asyncio.sleep(.05)
        native_auth = {"Authorization": "Bearer " + (state / "server.token").read_text().strip()}
        async with ClientSession() as native:
            response = await native.post(base + "/sessions", headers=native_auth, json={
                "connection_id":"local", "project_root":str(root), "display_name":"Terminal draft"})
            self.assertLess(response.status, 300)
            private = (await response.json())["session"]["session_id"]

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
                approved = await http.post(origin + "/connect/desktop/approve", headers=owner, data=fields)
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
                path = "/w/" + space
                chats = (await (await mine("GET", path + "/chats")).json())["sessions"]
                self.assertIn(private, [chat["session_id"] for chat in chats])
                self.assertEqual((await theirs("GET", "/api/workspace?space=" + space)).status, 404)
                shared = await (await mine("POST", path + "/sessions", json={"display_name":"Review"})).json()
                invite = await (await mine("POST", f"/api/spaces/{space}/invite", json={})).json()
                token = parse_qs(urlsplit(invite["url"]).fragment)["invite"][0]
                self.assertEqual((await theirs("POST", "/join/" + token)).status, 303)
                shared_path = path + "/sessions/" + shared["session"]["session_id"]
                note = {"branch_id":shared["branch"]["branch_id"], "message_id":str(uuid.uuid4()), "text":"From a collaborator"}
                self.assertEqual((await theirs("POST", shared_path + "/chat", json=note)).status, 200)
                self.assertIn(note["text"], await (await mine("GET", shared_path + "/chat/window")).text())
                self.assertEqual((await theirs("GET", shared_path + "/file?path=notes")).status, 403)
                if os.environ.get("BT_TEST_CONTAINER_WORKSPACE") == "1":
                    enable = await command("containers")
                    out, err = await asyncio.wait_for(enable.communicate(), 180)
                    if enable.returncode:
                        log = state / "host-setup.log"
                        self.fail(err.decode() + (log.read_text()[-1800:] if log.exists() else ""))
                    self.assertIn(b"Containerized workspaces are ready", out)
                    await self.check_isolated_workspace(mine, theirs)
            off = await command("disconnect")
            await asyncio.wait_for(off.communicate(), 15)
            self.assertEqual(off.returncode, 0)
            self.assertFalse((await hosts(owner))[0]["online"])
            self.assertTrue(await healthy(base, state / "server.token"))

    async def check_isolated_workspace(self, mine, theirs):
        response = await mine("POST", "/api/spaces", json={"name": "Isolated lab"})
        self.assertEqual(response.status, 200, await response.text())
        space = (await response.json())["id"]
        try:
            response = await mine("POST", f"/w/{space}/sessions", json={"display_name": "Lab notes"})
            self.assertEqual(response.status, 200, await response.text())
            chat = (await response.json())["session"]["session_id"]
            file = f"/w/{space}/sessions/{chat}/file?path=notes.txt"
            self.assertEqual((await mine("POST", file, data=b"Observation 1")).status, 201)
            invite = await (await mine("POST", f"/api/spaces/{space}/invite", json={})).json()
            token = parse_qs(urlsplit(invite["url"]).fragment)["invite"][0]
            self.assertEqual((await theirs("POST", "/join/" + token)).status, 303)
            self.assertEqual(await (await theirs("GET", file)).read(), b"Observation 1")
        finally:
            removed = await mine("POST", f"/api/spaces/{space}/delete", json={})
            self.assertEqual(removed.status, 200, await removed.text())


if __name__ == "__main__":
    unittest.main()
