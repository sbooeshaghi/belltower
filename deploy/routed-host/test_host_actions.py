"""The terminal shares the gateway's owner binding and one-time invitations."""
import asyncio
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import tempfile
import os
import subprocess
import sys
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

    def test_container_failure_preserves_helper_guidance_without_dumping_command(self):
        (self.state / "runtime.json").write_text("{}")
        helper = self.state / "hostctl"
        helper.write_text("#!/bin/sh\necho 'Choose a private host folder.' >&2\nexit 7\n")
        helper.chmod(0o700)
        launcher = [sys.executable, service.__file__]
        if bundle := os.environ.get("BT_TEST_LINUX_BUNDLE"):
            launcher = ["sh", Path(__file__).with_name("run-bundle-check"), bundle, "linux_service.py"]
        result = subprocess.run(
            [*launcher, "containers", self.state, self.state, self.state, "4000", "local"],
            capture_output=True, text=True,
        )
        self.assertEqual(result.stderr, "Choose a private host folder.\n")
        self.assertEqual(result.returncode, 7)
        self.assertEqual(result.stdout, "")

    def test_systemd_unit_uses_account_and_ca_paths_without_copying_secrets(self):
        command = (self.state / "bundle space" / "belltower", "service", "run", "--state", self.state)
        env = {
            "BELLTOWER_CONFIG_DIR": "/profile/$user",
            "BELLTOWER_ACCOUNT_DIR": "/profile/account",
            "BELLTOWER_ACCOUNT_ORIGIN": self.origin,
            "BELLTOWER_ACCOUNT_CA_FILE": "/ca files/router.pem",
            "BELLTOWER_PROVIDER_CA_FILE": "/ca files/provider%2026.pem",
            "BELLTOWER_AUTH_STORE": "file",
            "LAB_MODEL_KEY": "fixture-secret",
        }
        lines = service.service_unit(command, env).splitlines()
        self.assertIn('Environment="BELLTOWER_CONFIG_DIR=/profile/$user"', lines)
        self.assertIn('Environment="BELLTOWER_ACCOUNT_DIR=/profile/account"', lines)
        self.assertIn(f'Environment="BELLTOWER_ACCOUNT_ORIGIN={self.origin}"', lines)
        self.assertIn('Environment="BELLTOWER_ACCOUNT_CA_FILE=/ca files/router.pem"', lines)
        self.assertIn('Environment="BELLTOWER_PROVIDER_CA_FILE=/ca files/provider%%2026.pem"', lines)
        self.assertIn('Environment="BELLTOWER_AUTH_STORE=file"', lines)
        self.assertIn(f'ExecStart="{command[0]}" "service" "run" "--state" "{self.state}"', lines)
        self.assertFalse(any("LAB_MODEL_KEY" in line or "fixture-secret" in line for line in lines))

    def test_enrollment_is_separate_from_login(self):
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

    @patch("linux_service.running", return_value=True)
    def test_slash_invite_requires_confirmation_and_keeps_the_chat(self, _running):
        service.save(self.state / "remote.json", "live")
        service.save(self.state / "headless-status.json", dict(stage="online", request_id="live"))
        store = service.Store(self.state / "access.sqlite")
        space = store.personal_workspace(self.owner)
        guest = "0000-0000-0000-0002"
        store.login(guest, "Guest", initial_owner=self.owner)
        root = "cafe0000-0000-4000-abcd-000000000001"
        store.register_chat(space, root, self.owner, [])
        with patch.dict(os.environ, BELLTOWER_INVITE_CHAT=root), patch("linux_service.terminal_chat", return_value="Notes"):
            with redirect_stdout(StringIO()) as output, patch("builtins.input", return_value=""):
                service.invite(self.args)
            self.assertNotIn("#invite=", output.getvalue())
            with redirect_stdout(StringIO()) as output, patch("builtins.input", return_value="y"):
                service.invite(self.args)
        self.assertIn("Invite to chat · Notes", output.getvalue())
        self.assertIn("browse and download files", output.getvalue())
        self.assertIn("@agent", output.getvalue())
        fields = parse_qs(urlsplit(output.getvalue().splitlines()[-1]).fragment)
        self.assertEqual(store.join(fields["invite"][0], guest), (space,root))
        self.assertTrue(store.workspaces(guest)[0]["chat_only"])
        self.assertFalse(store.can_create(guest))

    def test_reconnect_waits_for_private_controller_on_cold_start(self):
        self.args.url = "http://127.0.0.1:7400"
        self.args.token = self.state / "server.token"
        self.args.config = self.state
        self.args.resources = self.state
        self.args.manifest["version"] = "a" * 64
        ready = False

        async def starting(url, token):
            nonlocal ready
            result, ready = ready, True
            return result

        async def attach(args, *rest):
            self.assertTrue(ready)
            self.assertEqual(args.native_url, self.args.url)
            args.report("online")

        with patch("linux_service.healthy", starting), patch("linux_service.serve", attach):
            asyncio.run(service.routed(self.args, "reconnect"))
        self.assertEqual(service.read(self.state / "headless-status.json"),
                         dict(stage="online", request_id="reconnect"))
