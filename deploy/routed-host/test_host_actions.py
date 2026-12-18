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
import uuid
from unittest.mock import AsyncMock, MagicMock, patch
from urllib.parse import parse_qs, urlsplit

import linux_service as service
from linux_workers import LinuxWorkspaces
from workers import WorkspaceStartError


class SharedWorkspaces(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.enterContext(patch.dict(os.environ, BELLTOWER_CONFIG_DIR=str(self.root / "profile"), LSB_JOBID="17"))
        self.enterContext(patch("linux_workers.sys.platform", "linux"))
        self.probe = self.enterContext(patch("linux_workers.subprocess.check_output", return_value="managed\n"))
        self.launch = self.enterContext(patch("workers.asyncio.create_subprocess_exec"))
        self.launch.return_value = MagicMock(returncode=None, wait=AsyncMock())
        self.space = str(uuid.uuid4())
        self.folder = self.root / self.space
        self.server = self.root / "bt-server"

    def workers(self):
        client = MagicMock()
        client.get.return_value.__aenter__.return_value.status = 200
        return LinuxWorkspaces(self.root, client, server=self.server, connection="local",
                               image="unused", resources=self.root / "resources",
                               store=MagicMock(), owner="owner", native_url="http://localhost")

    async def test_managed_start_reopen_and_delete(self):
        workers = self.workers()
        workers.check_containers()
        workers.prepare(self.space)
        first = await workers.get(self.space)
        self.assertEqual(first, await workers.get(self.space))
        self.assertEqual(workers.project(self.space), "/workspace")
        self.probe.assert_called_once()
        self.assertEqual(self.probe.call_args.args[0], [self.server, "--isolation-probe"])
        self.launch.assert_called_once()
        args = self.launch.call_args.args
        self.assertNotIn("--workspace-container", args)
        state = self.folder / "isolation"
        self.assertEqual(args[args.index("--isolated-state") + 1], str(state))
        self.assertEqual(state.stat().st_mode & 0o777, 0o700)
        self.assertEqual(self.launch.call_args.kwargs["env"]["LSB_JOBID"], "17")
        (state / "managed.json").write_text("pin")
        (self.folder / "journal.sqlite").touch()
        await workers.close()

        self.probe.return_value = "engine"
        with self.assertLogs(level="ERROR"), self.assertRaises(service.web.HTTPServiceUnavailable):
            await self.workers().get(self.space)
        self.launch.assert_called_once()
        self.probe.return_value = "managed"
        reopened = self.workers()
        await reopened.get(self.space)
        self.assertIn(str(state), self.launch.call_args.args)
        self.assertEqual((state / "managed.json").read_text(), "pin")
        await reopened.remove(self.space)
        self.assertFalse(self.folder.exists())
        self.assertEqual(self.launch.call_count, 2)

    async def test_probe_failure_retry_and_missing_storage(self):
        workers = self.workers()
        self.probe.side_effect = [FileNotFoundError("operator detail"), "unknown", "managed"]
        for _ in range(2):
            with self.assertLogs(level="ERROR"), self.assertRaises(service.web.HTTPServiceUnavailable) as exc:
                await workers.get(self.space)
            self.assertNotIn("operator detail", exc.exception.text)
        self.folder.mkdir()
        (self.folder / "journal.sqlite").touch()
        with self.assertRaises(WorkspaceStartError):
            await workers.get(self.space)
        self.launch.assert_not_called()
        self.assertFalse((self.folder / "isolation").exists())

    async def test_managed_setup_never_calls_hostctl(self):
        resources = self.root / "resources"
        resources.mkdir()
        (resources / "runtime.json").write_text("{}")
        command = ["gateway", "containers", str(resources), str(self.root), str(self.root), "4000", "local"]
        with patch.object(sys, "argv", command), patch("subprocess.run") as helper, redirect_stdout(StringIO()):
            previous = os.umask(0o077)
            try:
                service.main()
            finally:
                os.umask(previous)
        self.probe.assert_called_once()
        helper.assert_not_called()

    async def test_scheduled_job_never_starts_a_bound_engine(self):
        (self.root / "desktop-engine").write_text("original")
        with self.assertLogs(level="ERROR"), self.assertRaises(service.web.HTTPServiceUnavailable):
            await self.workers().get(self.space)
        self.probe.assert_not_called()
        self.launch.assert_not_called()

    async def test_managed_cleanup_survives_interrupted_tree_removal(self):
        state = self.folder / "isolation"
        state.mkdir(parents=True)
        (state / "managed.json").write_text("pin")
        (self.folder / "journal.sqlite").touch()
        workers = self.workers()

        def interrupted(folder):
            (folder / "isolation" / "managed.json").unlink()
            raise OSError("interrupted")

        with patch("workers.shutil.rmtree", side_effect=interrupted), self.assertRaisesRegex(OSError, "interrupted"):
            await workers.remove(self.space)
        await self.workers().remove(self.space)
        self.assertFalse(list(self.root.iterdir()))
        self.launch.assert_not_called()

    async def test_bound_engine_does_not_probe_or_switch(self):
        os.environ.pop("LSB_JOBID")
        (self.root / "desktop-engine").write_text("original")
        (self.root / "container-socket").write_text("/run/test.sock")
        self.probe.side_effect = ['{"bin":"/bin/docker"}', 'other']
        with self.assertLogs(level="ERROR"), self.assertRaises(service.web.HTTPServiceUnavailable):
            await self.workers().get(self.space)
        self.assertEqual([call.args[0][1] for call in self.probe.call_args_list], ["headless-containers", "info"])
        self.launch.assert_not_called()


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
        (self.state / "desktop-engine").write_text("bound")
        helper = self.state / "hostctl"
        helper.write_text("#!/bin/sh\necho 'Choose a private host folder.' >&2\nexit 7\n")
        helper.chmod(0o700)
        launcher = [sys.executable, service.__file__]
        if bundle := os.environ.get("BT_TEST_LINUX_BUNDLE"):
            launcher = ["sh", Path(__file__).with_name("run-bundle-check"), bundle, "linux_service.py"]
        result = subprocess.run(
            [*launcher, "containers", self.state, self.state, self.state, "4000", "local"],
            capture_output=True, text=True, env={k: v for k, v in os.environ.items() if k != "LSB_JOBID"},
        )
        self.assertEqual(result.stderr, "Choose a private host folder.\n")
        self.assertEqual(result.returncode, 7)
        self.assertEqual(result.stdout, "")

    def test_scheduled_launch_stays_in_the_job(self):
        self.args.resources = self.state
        self.args.url, self.args.token = "http://localhost", self.state / "token"
        with patch.dict(os.environ, LSB_JOBID="42"), patch("linux_service.running", side_effect=[False, False, True]), \
                patch("linux_service.healthy", return_value=True), patch("shutil.which", return_value="/bin/systemctl"), \
                patch("subprocess.run") as ctl, patch("subprocess.Popen") as launch:
            service.start(self.args)
        ctl.assert_not_called()
        self.assertEqual(launch.call_args.kwargs["env"]["LSB_JOBID"], "42")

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
