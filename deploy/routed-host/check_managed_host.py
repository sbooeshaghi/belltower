"""Opt-in scheduled Linux acceptance. Run under with_account.py and run-bundle-check."""
import asyncio
from contextlib import asynccontextmanager, closing
import json
import os
from pathlib import Path
import sqlite3
import sys
import uuid
import tempfile
from types import SimpleNamespace
from urllib.parse import urlsplit

from aiohttp import ClientSession, DummyCookieJar
from aiohttp.test_utils import TestClient, TestServer

SERVER = Path(os.environ["BT_SERVER_BIN"]).resolve(strict=True)
RESOURCES = SERVER.parent / "belltower-host"
DEPLOY = Path(__file__).resolve().parents[1]
if not (DEPLOY / "reference-host/gateway.py").exists():
    DEPLOY = RESOURCES / "gateway-lib/app/deploy"
sys.path[:0] = [str(DEPLOY / "reference-host"), str(DEPLOY / "routed-host")]
import gateway
from linux_workers import LinuxWorkspaces, managed_isolation
from store import Store

OWNER = "0000-0000-0000-0001"
GUEST = "0000-0000-0000-0002"


@asynccontextmanager
async def host(root):
    origin = os.environ["BELLTOWER_ACCOUNT_ORIGIN"]
    store = Store(root / "access.sqlite")

    async def resources(app):
        async with ClientSession(cookie_jar=DummyCookieJar()) as http:
            app["http"] = http
            app["workers"] = LinuxWorkspaces(
                root, http, server=SERVER, image="unused", connection="openai",
                native_url=None, store=store, owner=OWNER, resources=RESOURCES,
            )
            try:
                yield
            finally:
                await app["workers"].close()

    app = gateway.application(store, resources, origin=origin, signin=SimpleNamespace(issuer=origin),
                              initial_owner=OWNER, connection="openai", credential_command=None)
    async with TestClient(TestServer(app)) as client:
        cookies = {OWNER: store.login(OWNER, "Ada"), GUEST: store.login(GUEST, "Lin")}

        async def api(path, body=None, *, user=OWNER, status=200):
            headers = {"Cookie": gateway.COOKIE + "=" + cookies[user], "Origin": origin,
                       "X-Belltower-Workspace": "1"}
            args = {"data": body} if isinstance(body, bytes) else {"json": body}
            async with client.request("GET" if body is None else "POST", path, headers=headers,
                                      allow_redirects=False, **args) as response:
                raw = await response.read()
                assert response.status == status, (path, response.status, raw[:500])
                return json.loads(raw) if response.content_type == "application/json" and raw else raw

        yield api, app["workers"]


async def check(root):
    config = root / "profile"
    config.mkdir(mode=0o700)
    os.environ.update(BELLTOWER_CONFIG_DIR=str(config), BELLTOWER_AUTH_STORE="file",
                      BT_WORKSPACE_NETWORK="offline")
    os.environ.pop("PYTHONHOME", None)
    if not managed_isolation(SERVER, root):
        raise RuntimeError("This check requires managed isolation.")
    async with host(root) as (api, workers):
        space = (await api("/api/spaces", {"name": "Scheduled lab"}))["id"]
        folder = root / space
        claim = folder / "journal.sqlite.node"
        base = "/w/" + space
        sessions = base + "/sessions"
        created = await api(sessions, {"audience": [], "display_name": "Shared assay"})
        chat = created["session"]["session_id"]
        assert created["session"]["project_root"] == "/workspace/Chat-" + chat
        private = (await api(sessions, {"audience": [], "display_name": "Private notes"}))["session"]
        path = sessions + "/" + chat
        source = path + "/file?path=sample.csv"
        result = path + "/file?path=result.csv"
        await api(source, b"signal\n17\n", status=201)
        # The human shell operation is a controller API, never a routed guest operation.
        url, token = await workers.get(space)
        command = "cat sample.csv > result.csv"
        async with workers.client.post(
            url + "/sessions/" + chat + "/commands/shell",
            json={"branch_id": created["branch"]["branch_id"], "command": command, "raw_input": "!" + command},
            headers={"Authorization": "Bearer " + token, "X-Belltower-Actor": OWNER},
        ) as response:
            assert response.status == 202, await response.text()
        assert await api(result) == b"signal\n17\n"
        invite = await api(f"/api/spaces/{space}/chats/{chat}/invite", {})
        await api(urlsplit(invite["url"]).path, {}, user=GUEST, status=303)
        await api(path + "/file?path=denied.csv", b"no", user=GUEST, status=403)
        await api(sessions + "/" + private["session_id"] + "/location", user=GUEST, status=404)

        async def directory(request):
            rows = (await request(base + "/chats?view=directory", user=GUEST))["sessions"]
            assert [row["session_id"] for row in rows] == [chat], rows
            assert rows[0]["guest_files"] and "folder" not in rows

        await directory(api)
        assert await api(result, user=GUEST) == b"signal\n17\n"
        # Create a real DM. Its journal must be recoverable independently of the project.
        dm = await api(base + "/direct", {"peer": OWNER})
        note = {"message_id": str(uuid.uuid4()), "branch_id": dm["branch_id"], "text": "Private note"}
        await api(sessions + "/" + dm["session_id"] + "/chat", note)
        assert (folder / "isolation/managed.json").is_file()
        print("PASS: shared controller, shell, scoped invitation and live directory", flush=True)

    assert not os.path.lexists(claim), "Controller left a node claim on close"
    messages = root / "messages/journal.sqlite"
    assert not os.path.lexists(str(messages) + ".node")
    with closing(sqlite3.connect(messages)) as db:
        assert db.execute("PRAGMA journal_mode=WAL").fetchone()[0] == "wal"
    async with host(root) as (api, workers):
        listing = await api(base + "/chats?view=directory")
        assert OWNER in listing["direct_updated"]
        assert "messages" in workers.active and space not in workers.active
        print("PASS: recovered a dormant message WAL without starting the project", flush=True)
        await directory(api)
        assert space not in workers.active and not os.path.lexists(claim)
        assert await api(result, user=GUEST) == b"signal\n17\n"
        assert space in workers.active
        await directory(api)
        await api("/api/spaces/" + space + "/delete", {})
        assert not folder.exists() and not (root / (".removing-" + space)).exists()
        await api(result, user=GUEST, status=404)
        print("PASS: stopped directory, restart, guest read and workspace deletion", flush=True)
    with closing(sqlite3.connect(messages)) as db:
        assert db.execute("PRAGMA journal_mode").fetchone()[0] == "delete"
        assert db.execute("PRAGMA integrity_check").fetchone()[0] == "ok"


if __name__ == "__main__":
    if not __debug__ or urlsplit(os.environ.get("BELLTOWER_ACCOUNT_ORIGIN", "")).hostname != "127.0.0.1":
        raise RuntimeError("Run without optimization under the loopback with_account.py fixture.")
    with tempfile.TemporaryDirectory(dir=os.getenv("BT_TEST_DIR")) as temp:
        state = Path(temp).resolve()
        try:
            asyncio.run(check(state))
        except Exception:
            for log in state.glob("*/controller.log"):
                print(log.read_text(errors="replace")[-2000:], file=sys.stderr)
            raise
