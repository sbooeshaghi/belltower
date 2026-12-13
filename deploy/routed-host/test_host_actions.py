"""The terminal shares the gateway's owner binding and one-time invitations."""
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import tempfile
import os
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

import linux_service as service


class HostActions(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.state = Path(tmp.name)
        self.origin = "https://router.example"
        self.owner = "0000-0000-0000-0001"
        self.enterContext(patch.dict(os.environ, BELLTOWER_ACCOUNT_SUBJECT=self.owner))
        self.args = SimpleNamespace(state=self.state, manifest={"origin": self.origin})
        self.pin, _, _ = service.initialize(self.state)
        service.save(self.state / "desktop-binding.json",
                     dict(owner=self.owner, origin=self.origin, pin=self.pin))

    def test_enrollment_is_separate_from_login(self):
        import asyncio
        self.assertEqual(asyncio.run(service.linked_owner(self.args)), self.owner)
        self.assertFalse((self.state / "remote.json").exists())
        with self.assertRaisesRegex(ValueError, "Start remote access"):
            service.invite(self.args)
        with patch.dict(os.environ, BELLTOWER_ACCOUNT_SUBJECT="0000-0000-0000-0002"), self.assertRaisesRegex(ValueError, "owns this host"):
            asyncio.run(service.linked_owner(self.args))
        self.args.manifest["origin"] = "https://other.example"
        with self.assertRaisesRegex(ValueError, "original router"):
            asyncio.run(service.linked_owner(self.args))

    @patch("linux_service.running", return_value=True)
    def test_invite_requires_choice_and_is_redeemable_once(self, _running):
        service.save(self.state / "remote.json", "live")
        service.save(self.state / "headless-status.json", dict(stage="online", request_id="live"))
        with redirect_stdout(StringIO()) as output, patch("builtins.input", return_value=""):
            service.invite(self.args)
        self.assertNotIn("#invite=", output.getvalue())
        with redirect_stdout(StringIO()) as output, patch("builtins.input", return_value="1"):
            service.invite(self.args)
        self.assertIn("no tools or files", output.getvalue())
        url = urlsplit(output.getvalue().splitlines()[-1])
        self.assertEqual(url.path, f"/connect/{self.pin}/workspace")
        fields = parse_qs(url.fragment)
        store = service.Store(self.state / "access.sqlite")
        guest = "0000-0000-0000-0002"
        store.login(guest, "Guest", initial_owner=self.owner)
        self.assertEqual(store.redeem(fields["invite"][0], guest), store.personal_workspace(self.owner))
        with self.assertRaises(ValueError):
            store.redeem(fields["invite"][0], guest)
