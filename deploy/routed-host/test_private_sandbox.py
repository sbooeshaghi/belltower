"""Exercise the default controller twice, including a stopped worker and missing engine."""

import asyncio
from contextlib import asynccontextmanager
import json
import os
from pathlib import Path
import subprocess
import unittest
from uuid import uuid4

from aiohttp import ClientSession, CookieJar
from test_first_chat import first_chat_fixture
from test_native_account import approve_process, command, identity, run


@unittest.skipUnless(os.environ.get("BT_SERVER_BIN"), "requires built CLI")
class PrivateSandbox(unittest.IsolatedAsyncioTestCase):
    async def task(self, root, env, native=False):
        cli = Path(os.environ["BT_SERVER_BIN"]).resolve().with_name("belltower")
        return json.loads(
            await run(
                await command(
                    cli,
                    env,
                    root,
                    "run",
                    *(["--native"] if native else []),
                    "--no-setup",
                    "--connection",
                    "openai",
                    "--prompt",
                    "Check this assay",
                    "--json",
                )
            )
        )

    async def desktop_chats(self, root, config, env, sandbox):
        """Use the private desktop handshake. Never expose the CLI or gateway token."""
        server = Path(os.environ["BT_SERVER_BIN"]).resolve()
        scope_file = config / "desktop-sandbox/scope.json"
        process = await asyncio.create_subprocess_exec(
            server, "--desktop", "--database", root / "desktop.sqlite",
            cwd=root, env=env, stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
        try:
            line = await asyncio.wait_for(process.stdout.readline(), 60)
            if not line:
                self.fail((await process.stderr.read()).decode())
            ready = json.loads(line)
            base = f"http://127.0.0.1:{ready['port']}"
            async with ClientSession(cookie_jar=CookieJar(unsafe=True)) as http:
                self.assertEqual((await http.get(base + "/workspace")).status, 401)
                launch = await http.get(
                    base + "/workspace", headers={"X-Belltower-Launch": ready["secret"]}
                )
                self.assertEqual(launch.status, 200)
                await launch.read()
                info = await (await http.get(base + "/api/workspace")).json()
                self.assertEqual(info["sandbox"], sandbox)
                self.assertEqual(info["model_only"], not sandbox)
                self.assertEqual(info["project_root"], "/workspace" if sandbox else "/no-files")
                self.assertTrue(info["host_folders"])
                self.assertEqual((await http.post(base + "/native/sessions", json={})).status, 403)
                native = root / "Private project α"
                native.mkdir(exist_ok=True)
                (native / "input.txt").write_text("private")
                headers = {"X-Belltower-Workspace": "1", "Origin": base}
                response = await http.post(
                    base + "/native/sessions", headers=headers,
                    json={"display_name": "Local files", "project_root": str(native), "connection_id": "openai"},
                )
                self.assertEqual(response.status, 200, await response.text())
                chosen = (await response.json())["session"]
                self.assertEqual(chosen["project_root"], str(native.resolve()))
                folders = []
                for name in ("First task", "Another task"):
                    response = await http.post(
                        base + "/sessions",
                        headers={"X-Belltower-Workspace": "1", "Origin": base},
                        json={"display_name": name, "project_root": "", "connection_id": "openai"},
                    )
                    self.assertEqual(response.status, 200, await response.text())
                    folders.append((await response.json())["session"]["project_root"])
                if sandbox:
                    self.assertNotEqual(*folders)
                    for folder in folders:
                        self.assertTrue(folder.startswith("/workspace/Chat-"), folder)
                else:
                    self.assertEqual(folders, ["/no-files", "/no-files"])
                    self.assertFalse(scope_file.exists())
                self.assertFalse(list(root.glob("Chat-*")))
                listing = await (await http.get(base + "/chats", headers=headers)).json()
                self.assertEqual(len(listing["sessions"]), 3)
                self.assertIn(chosen["session_id"], [s["session_id"] for s in listing["sessions"]])
                response = await http.get(base + "/sessions/" + chosen["session_id"] + "/files", headers=headers)
                self.assertEqual(response.status, 200, await response.text())
                self.assertIn("input.txt", await response.text())
        finally:
            process.stdin.close()
            await asyncio.wait_for(process.wait(), 15)
            if scope_file.exists():
                self.remove_worker(scope_file)

    @staticmethod
    def remove_worker(scope_file):
        scope = json.loads(scope_file.read_text())
        if scope["volume"].startswith("bt-private-"):
            subprocess.check_output(["docker", "rm", "-f", scope["container"]], timeout=25)
            subprocess.check_output(["docker", "volume", "rm", scope["volume"]], timeout=25)

    async def test_missing_engine_has_no_project_access(self):
        server = Path(os.environ["BT_SERVER_BIN"]).resolve()
        cli = server.with_name("belltower")
        with first_chat_fixture() as (root, config, env, provider, port):
            env.update(
                OPENAI_API_KEY="fixture-model-key",
                DOCKER_HOST="unix://" + str(root / "missing.sock"),
                BELLTOWER_WORKER_IMAGE="sha256:" + "0" * 64,
            )
            async with identity(root, env) as approve:
                await approve_process(
                    await command(cli, env, root, "login", "--device-auth"), approve
                )
                try:
                    result = await self.task(root, env)
                    self.assertEqual(result["assistant_text"], "Fixture reply")
                    self.assertTrue((config / "model-only.sqlite").exists())
                    self.assertFalse((config / "sandbox/scope.json").exists())
                    self.assertNotIn(
                        "shell", str(provider.requests[0].get("tools", []))
                    )
                    self.assertFalse(provider.requests[0].get("tools"))
                    result = await self.task(root, env, native=True)
                    self.assertEqual(result["assistant_text"], "Fixture reply")
                    self.assertTrue((config / "native.sqlite").exists())
                    self.assertIn("shell", str(provider.requests[-1].get("tools", [])))
                    await self.desktop_chats(root, config, env, False)
                finally:
                    await run(await command(cli, env, root, "logout"))

    async def test_owner_resumes_model_only_chat_after_isolation(self):
        worker = os.environ.get("BT_TEST_WORKER")
        if not worker and os.environ.get("BT_TEST_DOCKER") == "1":
            worker = os.environ.get("BT_WORKER_IMAGE")
        if not worker:
            self.skipTest("requires prebuilt Docker worker")
        from linux_service import healthy

        image = subprocess.check_output(
            ["docker", "image", "inspect", "--format", "{{.Id}}", worker], text=True, timeout=25
        ).strip()
        server = Path(os.environ["BT_SERVER_BIN"]).resolve()
        cli = server.with_name("belltower")
        with first_chat_fixture() as (root, config, env, provider, port):
            base = f"http://127.0.0.1:{port}"
            gateway = root / "server.token"
            env.update(OPENAI_API_KEY="fixture-model-key", BT_WORKSPACE_NETWORK="offline",
                       BELLTOWER_SERVICE_CONFIG=str(config),
                       BELLTOWER_WORKER_IMAGE=image, BELLTOWER_PROJECT_BASE=str(root))

            @asynccontextmanager
            async def owner_service(settings):
                gateway.write_text(str(uuid4()))
                gateway.chmod(0o600)
                process = await command(server, settings, root, "--port", str(port), "--web",
                                        "--manage-keys", "--owner-folders", "--join-token-file", gateway)
                try:
                    async with asyncio.timeout(60):
                        while not await healthy(base, gateway):
                            if process.returncode is not None:
                                self.fail((await process.stderr.read()).decode())
                            await asyncio.sleep(.05)
                    token = config / "server-auth" / f"http_127_0_0_1_{port}.token"
                    headers = {"Authorization": "Bearer " + token.read_text().strip()}
                    async with ClientSession(base, headers=headers, raise_for_status=True) as http:
                        yield http
                finally:
                    if process.returncode is None:
                        process.terminate()
                    await asyncio.wait_for(process.wait(), 15)

            async with identity(root, env) as approve:
                await approve_process(await command(cli, env, root, "login", "--device-auth"), approve)
                try:
                    offline = dict(env, DOCKER_HOST="unix://" + str(root / "missing.sock"))
                    offline.pop("DOCKER_CONTEXT", None)
                    async with owner_service(offline) as http:
                        prior = json.loads(await run(await command(
                            cli, env, root, "run", "--server", base, "--no-setup", "--connection", "openai",
                            "--prompt", "Remember sample 17", "--json")))
                        self.assertEqual(prior["assistant_text"], "Fixture reply")
                        old = prior["session_id"]
                        path = "/sessions/" + old
                        before = (await (await http.get(path)).json())["inspection"]
                        self.assertEqual(before["session"]["project_root"], "/no-files")

                    async with owner_service(env) as http:
                        new = await http.post("/sessions", json={
                            "connection_id": "openai", "display_name": "Isolated assay", "project_root": ""})
                        isolated = (await new.json())["session"]["session_id"]
                        folder = "/workspace/Chat-" + isolated
                        for route in ("/sessions", "/chats"):
                            sessions = (await (await http.get(route)).json())["sessions"]
                            self.assertCountEqual([(s["session_id"], s["project_root"]) for s in sessions],
                                                  [(old, "/no-files"), (isolated, folder)], route)
                        reopened = (await (await http.get(path)).json())["inspection"]
                        self.assertEqual(reopened["session"]["project_root"], "/no-files")
                        self.assertEqual(reopened["active_branch"]["branch_id"], prior["branch_id"])
                        for resource in ("/directory", "/file?path=sample.csv"):
                            denied = await http.get(path + resource, raise_for_status=False)
                            self.assertEqual(denied.status, 403)
                            self.assertEqual((await denied.json())["code"], "sandbox_required")
                        message = {"role": "User", "message_id": str(uuid4()),
                                   "parts": [{"Text": {"text": "Which sample?"}}],
                                   "created_at": [2026, 1, 0, 0, 0, 0, 0, 0, 0]}
                        posted = await http.post(path + "/message", json={
                            "branch_id": prior["branch_id"], "message": message})
                        self.assertEqual((await posted.json())["session_id"], old)
                        async with asyncio.timeout(15):
                            while True:
                                turns = (await (await http.get(path + "/turns")).json())["turns"]
                                if len(turns) == 2 and all(t["finished_at"] for t in turns):
                                    break
                                await asyncio.sleep(.05)
                        self.assertEqual([t["status"] for t in turns], ["completed", "completed"])
                        context = json.dumps(provider.requests[-1]["messages"])
                        self.assertIn("Remember sample 17", context)
                        self.assertIn("Which sample?", context)
                        self.assertFalse(provider.requests[-1].get("tools"))
                finally:
                    scope = config / "sandbox/scope.json"
                    if scope.exists():
                        self.remove_worker(scope)
                    await run(await command(cli, env, root, "logout"))

    @unittest.skipUnless(
        os.environ.get("BT_TEST_WORKER"), "requires prebuilt Docker worker"
    )
    async def test_private_volume_and_worker_survive_relaunch(self):
        cli = Path(os.environ["BT_SERVER_BIN"]).resolve().with_name("belltower")

        def docker(*args):
            return subprocess.check_output(
                ["docker", *args], text=True, timeout=25
            ).strip()

        image = docker(
            "image", "inspect", "--format", "{{.Id}}", os.environ["BT_TEST_WORKER"]
        )
        with first_chat_fixture() as (root, config, env, provider, port):
            env["OPENAI_API_KEY"] = "fixture-model-key"
            # Simulate a previous release using the same worker with a distinct
            # immutable image ID. Only the disposable fixture owns this image.
            seed = docker("create", image)
            try:
                previous = docker("commit", "--change", "LABEL test.previous=true", seed)
            finally:
                docker("rm", seed)
            self.addCleanup(docker, "image", "rm", previous)
            self.assertNotEqual(image, previous)
            env["BELLTOWER_WORKER_IMAGE"] = previous
            path = config / "sandbox/scope.json"
            async with identity(root, env) as approve:
                await approve_process(
                    await command(cli, env, root, "login", "--device-auth"), approve
                )
                try:
                    await self.task(root, env)
                    if os.name == "posix":
                        self.assertEqual(path.parent.stat().st_mode & 0o077, 0)
                    scope = json.loads(path.read_text())
                    worker = scope["container"]
                    self.assertNotIn("fixture-model-key", docker("inspect", worker))
                    self.assertNotIn(str(root), docker("inspect", worker))
                    docker(
                        "exec", worker, "sh", "-c", "echo saved > /workspace/result.txt"
                    )
                    docker("stop", "--time", "1", worker)
                    self.assertEqual(scope["image"], previous)
                    # An explicit pin must still match. A different version
                    # bundled with an updated app must not rebind the journal.
                    failed = await command(
                        cli.with_name("bt-server"),
                        dict(env, BELLTOWER_WORKER_IMAGE=image),
                        root, "--port", "0",
                    )
                    _, err = await asyncio.wait_for(failed.communicate(), 12)
                    self.assertNotEqual(failed.returncode, 0)
                    self.assertIn(b"installation or storage has changed", err)
                    del env["BELLTOWER_WORKER_IMAGE"]
                    await self.task(root, env)
                    self.assertEqual(json.loads(path.read_text()), scope)
                    self.assertEqual(
                        docker("exec", worker, "cat", "/workspace/result.txt"), "saved"
                    )
                    # An inaccessible bound engine may not silently choose a different backend.
                    failed = await command(
                        cli.with_name("bt-server"),
                        dict(env, DOCKER_HOST="unix://" + str(root / "missing.sock")),
                        root,
                        "--port",
                        "0",
                    )
                    _, err = await asyncio.wait_for(failed.communicate(), 12)
                    self.assertNotEqual(failed.returncode, 0)
                    self.assertIn(b"original host connection", err)
                    self.assertFalse((config / "model-only.sqlite").exists())
                    if not os.environ.get("BT_TEST_BUNDLED_RUNTIME"):
                        env["BELLTOWER_WORKER_IMAGE"] = image
                    await self.desktop_chats(root, config, env, True)
                finally:
                    if path.exists():
                        self.remove_worker(path)
                    await run(await command(cli, env, root, "logout"))
