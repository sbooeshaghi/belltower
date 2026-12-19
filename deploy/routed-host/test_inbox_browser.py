"""Two real browser profiles on an empty OpenSci installation."""

import asyncio
from contextlib import closing
import json
import os
from pathlib import Path
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

import router
from routed_test_client import router_fixture
from test_router import PEOPLE


@unittest.skipUnless(
    os.environ.get("PLAYWRIGHT_MODULE") and os.environ.get("CHROME_EXECUTABLE")
    and (router.HERE / "build/bt_inbox.so").is_file(),
    "build-inbox into deploy/routed-host/build and set PLAYWRIGHT_MODULE and CHROME_EXECUTABLE",
)
class InboxBrowserTests(unittest.IsolatedAsyncioTestCase):
    async def test_contacts_live_messages_and_encrypted_history_without_a_host(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        origin, _, runner, site = await router_fixture(root, hosts={}, build=router.HERE / "build")
        self.addAsyncCleanup(runner.cleanup)
        await site.start()
        self.enterContext(patch.dict(PEOPLE, third=("0000-0000-0000-0003","Sam")))
        texts = [label + " " + secrets.token_hex(16) for label in ("Sample", "Result", "Offline", "New", "Group")]
        script = Path(__file__).with_name("tests") / "inbox-browser.mjs"
        cert = str(root / "router.pem")
        process = await asyncio.create_subprocess_exec(
            "node", script, stdin=asyncio.subprocess.PIPE, env=dict(os.environ, NODE_EXTRA_CA_CERTS=cert)
        )
        try:
            payload = dict(origin=origin, cert=cert, people=PEOPLE, texts=texts)
            await asyncio.wait_for(process.communicate(json.dumps(payload).encode()), timeout=90)
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()
        self.assertEqual(process.returncode, 0)

        database = root / "registry.sqlite.inbox"
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
            devices = db.execute("SELECT subject,id FROM devices WHERE status='approved'").fetchall()
            rows = db.execute("SELECT author,envelope FROM messages ORDER BY rowid").fetchall()
            self.assertEqual([author for author, _ in rows], [PEOPLE[p][0] for p in ("first", "second", "first", "second","third")])
            self.assertCountEqual([user for user, _ in devices], {author for author, _ in rows})
            for index, (_, envelope) in enumerate(rows):
                recipients = json.loads(envelope)["recipients"]
                ids = {r["header"]["kid"] for r in recipients}
                self.assertTrue({key for user,key in devices if user != PEOPLE["third"][0] or index == 4}.issubset(ids))
                self.assertEqual(len(ids), 3 if index >= 3 else 2)
        for file in root.glob(database.name + "*"):
            data = file.read_bytes()
            for text in texts:
                self.assertFalse(text.encode() in data, f"Plaintext found in {file.name}")
