"""Exercise the built Rust journal through the router, with no hosts or real identities."""

import asyncio
from contextlib import closing
import json
from pathlib import Path
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import patch
import uuid

from aiohttp.test_utils import TestClient, TestServer

import router
import test_router


BUILD = router.HERE / "build"
DEVICE = "X-OpenSci-Device"
SECRET = "X-OpenSci-Device-Secret"
ACCOUNT = "X-OpenSci-Account"
CONNECTION = "X-OpenSci-Connection"


def sealed(device):
    # Opaque wire fixture, larger than the ordinary router body limit.
    # Browser tests exercise encryption and decryption with actual keys.
    return json.dumps({
        "protected": "eyJhbGciOiJSU0EtT0FFUC0yNTYiLCJlbmMiOiJBMjU2R0NNIn0",
        "iv": secrets.token_urlsafe(12), "tag": secrets.token_urlsafe(16),
        "ciphertext": secrets.token_urlsafe(16 * 1024),
        "recipients": [{"header": {"kid": device}, "encrypted_key": secrets.token_urlsafe(384)}],
    })


@unittest.skipUnless((BUILD / "bt_inbox.so").is_file(), "Run build-inbox build to test the router module")
class InboxTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.config = {"origin": test_router.ORIGIN, "hosts": {},
                       "host_registry": str(Path(tmp.name) / "hosts.sqlite")}
        await self.start_router()

    async def start_router(self):
        assets = router.HERE.parents[1] / "crates/bt-web/src/workspace"
        app = router.application(self.config, assets, BUILD, signin=test_router.TestOrcid())
        self.client = TestClient(TestServer(app))
        await self.client.start_server()
        self.assertEqual((await self.client.get("/health?require=messages")).status, 200)
        self.addAsyncCleanup(self.client.close)

    async def browser(self, person="first", *, previous=None):
        headers = await test_router.RouteTests.login(self, person, "messages", previous=previous)
        response = await self.client.get("/connect/desktop/account", headers=headers)
        account = await response.json()
        self.assertTrue(account["messaging"])
        self.assertEqual(account["hosts"], [])
        return headers | {ACCOUNT: account["subject"], CONNECTION: account["connection"],
                          DEVICE: str(uuid.uuid4()), SECRET: secrets.token_urlsafe(32)}

    async def call(self, headers, op, *, status=200, **fields):
        async with self.client.post("/connect/inbox", headers=headers, json={"op": op, **fields}) as response:
            self.assertEqual(response.status, status)
            self.assertEqual(response.headers["Cache-Control"], "no-store")
            text = await response.text()
            if headers.get(SECRET):
                self.assertNotIn(headers[SECRET], text)
                self.assertNotIn(router.digest(headers[SECRET]), text)
            if op != "history" or status != 200:
                self.assertNotIn("ciphertext", text)
            return json.loads(text) if response.content_type == "application/json" else text

    async def register(self, headers):
        key = json.dumps({"kty": "RSA", "e": "AQAB", "n": secrets.token_urlsafe(384)})
        device = {"id": headers[DEVICE], "name": "Browser", "key": key}
        return (await self.call(headers, "register", device=device))["devices"]

    async def test_origin_signin_and_connection_are_all_required(self):
        first = await self.browser()
        await self.call(first | {"Cookie": ""}, "list", status=401)
        await self.call(first | {"Origin": "https://elsewhere.example"}, "list", status=403)
        await self.call(first | {SECRET: ""}, "list", status=403)
        other = await self.browser("second", previous=first)
        await self.call(first, "list", status=401)
        await self.call(other | {ACCOUNT: first[ACCOUNT]}, "list", status=401)
        await self.call(other | {CONNECTION: first[CONNECTION]}, "list", status=401)
        self.assertEqual((await self.call(other, "list"))["rooms"], [])
        await self.register(other)
        self.assertEqual(len((await self.call(other, "list"))["rooms"]), 1)

    async def test_pending_device_cannot_approve_itself_or_read_saved_messages(self):
        owner = await self.browser()
        self.assertTrue((await self.register(owner))[0]["approved"])
        room = (await self.call(owner, "list"))["rooms"][0]["id"]
        send = dict(room=room, device=owner[DEVICE], recipients=[owner[DEVICE]],
                    operation=str(uuid.uuid4()), envelope=sealed(owner[DEVICE]))
        self.assertEqual(await self.call(owner, "send", **send), {"seq": 1})
        pending = await self.browser()
        self.assertFalse((await self.register(pending))[1]["approved"])
        self.assertEqual((await self.call(pending, "list"))["rooms"], [])
        for headers in (pending, pending | {DEVICE: owner[DEVICE]}):
            # The router must replace even a valid digest supplied in the JSON.
            error = await self.call(headers, "approve", id=pending[DEVICE], status=403,
                                    current_device=owner[DEVICE], device_hash=router.digest(owner[SECRET]))
            self.assertEqual(error, {"code": "device_pending"})
            await self.call(headers, "history", room=room, after=0, status=403)
        other = await self.browser("second")
        await self.register(other)
        self.assertEqual(await self.call(other, "history", room=room, after=0, status=403),
                         {"code": "no_access"})
        await self.call(owner, "approve", id=pending[DEVICE])
        await self.call(owner, "revoke", id=pending[DEVICE])
        self.assertEqual((await self.call(pending, "list"))["rooms"], [])
        await self.call(pending, "history", room=room, after=0, status=403)

        await self.client.close()
        await self.start_router()
        await self.call(owner, "list", status=401)
        resumed = await self.browser()
        resumed.update({DEVICE: owner[DEVICE], SECRET: owner[SECRET]})
        self.assertEqual(await self.call(resumed, "send", **send), {"seq": 1})
        history = await self.call(resumed, "history", room=room, after=0)
        self.assertEqual([m["envelope"] for m in history["messages"]], [send["envelope"]])

    async def test_rejecting_pending_device_ends_its_zero_cursor_poll(self):
        owner, pending = await self.browser(), await self.browser()
        await self.register(owner)
        await self.register(pending)
        poll = asyncio.create_task(self.call(pending, "changes", after=0))
        done, _ = await asyncio.wait([poll], timeout=0.05)
        self.assertFalse(done)
        await self.call(owner, "revoke", id=pending[DEVICE])
        self.assertEqual(await asyncio.wait_for(poll, 3), {"cursor": 0, "revoked": True})
        forged = pending | {SECRET: owner[SECRET]}
        self.assertEqual(await self.call(forged, "changes", after=1), {"cursor": 0})

    async def test_recovery_wakes_only_the_account_and_survives_restart(self):
        owner = await self.browser()
        await self.register(owner)
        room = (await self.call(owner, "list"))["rooms"][0]["id"]
        envelope = sealed(owner[DEVICE])
        await self.call(owner, "send", room=room, device=owner[DEVICE], recipients=[owner[DEVICE]],
                        operation=str(uuid.uuid4()), envelope=envelope)
        phone = await self.browser()
        await self.register(phone)
        await self.call(owner, "approve", id=phone[DEVICE])
        snapshot = await self.call(phone, "list")
        self.assertEqual(snapshot["rooms"][0]["recovery_revision"], 0)
        self.assertTrue(all(device["subject"] == owner[ACCOUNT] for device in snapshot["devices"]))
        poll = asyncio.create_task(self.call(phone, "changes", after=snapshot["cursor"]))
        done, _ = await asyncio.wait([poll], timeout=.05)
        self.assertFalse(done)
        key = secrets.token_urlsafe(384)
        grant = dict(room=room, id=phone[DEVICE], keys=[{"seq": 1, "encrypted_key": key}])
        self.assertEqual(await self.call(owner, "recover", **grant), {"added": 1})
        cursor = (await asyncio.wait_for(poll, 3))["cursor"]
        self.assertGreater(cursor, snapshot["cursor"])
        updated = (await self.call(phone, "list"))["rooms"][0]
        self.assertGreater(updated["recovery_revision"], 0)
        self.assertEqual(updated["last"], 1)
        # Neither JSON arguments nor an ID with the wrong proof switch devices.
        original = await self.call(owner, "history", room=room, after=0, current_device=phone[DEVICE],
                                   device_hash=router.digest(phone[SECRET]))
        self.assertNotIn("recovery_key", original["messages"][0])
        await self.call(owner | {DEVICE: phone[DEVICE]}, "history", room=room, after=0, status=403)

        await self.client.close()
        await self.start_router()
        resumed = await self.browser()
        resumed.update({DEVICE: phone[DEVICE], SECRET: phone[SECRET]})
        self.assertEqual((await self.call(resumed, "list"))["rooms"][0], updated)
        recovered = await self.call(resumed, "history", room=room, after=0)
        self.assertEqual(recovered["messages"][0].pop("recovery_key"), key)
        self.assertEqual(recovered, original)

    async def test_contact_wakes_a_poll_and_logout_ends_the_next_one(self):
        sender, recipient = await self.browser(), await self.browser("second")
        await self.register(sender)
        await self.register(recipient)

        async def poll(status=200):
            cursor = (await self.call(recipient, "list"))["cursor"]
            task = asyncio.create_task(self.call(recipient, "changes", after=cursor, status=status))
            done, _ = await asyncio.wait([task], timeout=0.05)
            self.assertFalse(done, "poll with the current cursor returned immediately")
            return cursor, task

        cursor, changes = await poll()
        await self.call(sender, "request", peer=recipient[ACCOUNT])
        result = await asyncio.wait_for(changes, 3)
        self.assertGreater(result["cursor"], cursor)
        self.assertEqual(set(result), {"cursor"})
        _, changes = await poll(status=401)
        logout = await self.client.post("/connect/logout", headers=recipient)
        self.assertEqual(logout.status, 200)
        await asyncio.wait_for(changes, 3)

    async def test_only_changed_accounts_wake_and_timeout_recovers_missed_commit(self):
        # Count journal reads, since a spurious wake can be invisible over HTTP.
        await self.client.close()
        loop = asyncio.get_running_loop()
        reads = asyncio.Queue()
        journal = router.inbox.load(BUILD, self.config["host_registry"],
                                    test_router.ORIGIN, router.ORCID_SITES["production"])

        class Counted:
            @staticmethod
            def execute(subject, name, body):
                result = journal.execute(subject, name, body)
                if json.loads(body)["op"] == "changes":
                    loop.call_soon_threadsafe(reads.put_nowait, subject)
                return result

        with patch.object(router.inbox, "load", return_value=Counted()):
            await self.start_router()
        owner, other = await self.browser(), await self.browser("second")
        await self.register(owner)
        await self.register(other)
        room = (await self.call(owner, "list"))["rooms"][0]["id"]
        send = dict(room=room, device=owner[DEVICE], recipients=[owner[DEVICE]],
                    operation=str(uuid.uuid4()), envelope=sealed(owner[DEVICE]))
        await self.call(owner, "send", **send)

        async def poll(headers):
            cursor = (await self.call(headers, "list"))["cursor"]
            task = asyncio.create_task(self.call(headers, "changes", after=cursor))
            self.assertEqual(await asyncio.wait_for(reads.get(), 3), headers[ACCOUNT])
            return cursor, task

        _, first = await poll(owner)
        _, second = await poll(owner)
        with patch.object(router.inbox, "POLL_SECONDS", 1):
            old, missed = await poll(other)
        # A lost acknowledgement is a no-op even for the sender's polls.
        self.assertEqual(await self.call(owner, "send", **send), {"seq": 1})
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(reads.get(), .05)
        send["operation"] = str(uuid.uuid4())
        await self.call(owner, "send", **send)
        results = await asyncio.wait_for(asyncio.gather(first, second), 3)
        self.assertEqual(results[0], results[1])
        for _ in range(2):
            self.assertEqual(await asyncio.wait_for(reads.get(), 3), owner[ACCOUNT])
        # A writer outside this adapter cannot signal the waiting account.
        body = json.dumps({"op": "request", "peer": other[ACCOUNT], "current_device": owner[DEVICE],
                           "device_hash": router.digest(owner[SECRET])})
        journal.execute(owner[ACCOUNT], "Owner", body)
        self.assertGreater((await asyncio.wait_for(missed, 3))["cursor"], old)
        self.assertEqual(reads.get_nowait(), other[ACCOUNT])
        self.assertTrue(reads.empty())

    async def test_backup_restore_preserves_receipts_and_refuses_wrong_origin_or_issuer(self):
        owner = await self.browser()
        await self.register(owner)
        room = (await self.call(owner, "list"))["rooms"][0]["id"]
        send = dict(room=room, device=owner[DEVICE], recipients=[owner[DEVICE]], presence=True,
                    operation=str(uuid.uuid4()), envelope=sealed(owner[DEVICE]))
        await self.call(owner, "send", **send)
        snapshot = await self.call(owner, "list")
        self.assertEqual(snapshot["rooms"][0]["presence"], [1])
        source = self.config["host_registry"] + ".inbox"
        restored = self.config["host_registry"] + ".restored"
        with closing(sqlite3.connect(source)) as db, closing(sqlite3.connect(restored + ".inbox")) as backup:
            db.backup(backup)
            self.assertEqual(backup.execute("PRAGMA integrity_check").fetchone(), ("ok",))
            self.assertEqual(backup.execute("PRAGMA foreign_key_check").fetchall(), [])
        await self.client.close()
        origin, issuer = test_router.ORIGIN, router.ORCID_SITES["production"]
        for site, provider in [("https://other.example", issuer), (origin, "https://other.example")]:
            with self.assertRaisesRegex(RuntimeError, "another issuer"):
                router.inbox.load(BUILD, restored, site, provider)
        self.config["host_registry"] = restored
        await self.start_router()
        resumed = await self.browser()
        resumed.update({DEVICE: owner[DEVICE], SECRET: owner[SECRET]})
        self.assertEqual(await self.call(resumed, "list"), snapshot)
        self.assertEqual(await self.call(resumed, "send", **send), {"seq": 1})
        history = await self.call(resumed, "history", room=room, after=0, limit=1)
        self.assertEqual(history["messages"][0]["envelope"], send["envelope"])
        self.assertFalse(history["more"])
