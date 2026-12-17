"""Real native login and model calls against the disposable HTTPS router and provider."""

import asyncio
from contextlib import asynccontextmanager
import json
import os
from pathlib import Path
import re
import tempfile
import unittest

from aiohttp import DummyCookieJar
from routed_test_client import approve_device_in_browser, login, router_fixture
from test_first_chat import Terminal, first_chat_fixture
from test_router import PEOPLE


@asynccontextmanager
async def identity(root, env):
    origin, client, runner, site = await router_fixture(root)
    await site.start()
    try:
        env.update(
            BELLTOWER_ACCOUNT_ORIGIN=origin,
            BELLTOWER_ACCOUNT_CA_FILE=str(root / "router.pem"),
            BELLTOWER_ACCOUNT_DIR=str(root / "account"),
        )
        async with client(cookie_jar=DummyCookieJar()) as http:

            async def authorize(code, person="first", *, expected_status=200):
                browser = await login(http, origin, person)
                reply = await http.post(
                    origin + "/connect/device/confirm",
                    headers=browser,
                    json={"code": code, "approve": True, "subject": PEOPLE[person][0]},
                )
                assert reply.status == expected_status, reply.status
                return browser

            yield authorize
    finally:
        await runner.cleanup()


async def approve_process(process, authorize):
    while True:
        line = await asyncio.wait_for(process.stderr.readline(), 20)
        if not line:
            raise AssertionError("No device code was displayed.")
        match = re.search(rb"\b([A-Z2-9]{4})-([A-Z2-9]{4})\b", line)
        if match:
            await authorize(b"".join(match.groups()).decode())
            break
    out, err = await asyncio.wait_for(process.communicate(), 20)
    assert process.returncode == 0, (out, err)


async def command(binary, env, cwd, *args):
    return await asyncio.create_subprocess_exec(
        binary,
        *args,
        env=env,
        cwd=cwd,
        stdin=asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )


async def run(process):
    out, err = await asyncio.wait_for(process.communicate(), 45)
    if process.returncode:
        raise AssertionError((out, err))
    return out


@unittest.skipUnless(os.environ.get("BT_SERVER_BIN"), "requires built release binaries")
class NativeAccount(unittest.IsolatedAsyncioTestCase):
    async def test_login_resume_task_logout(self):
        server = Path(os.environ["BT_SERVER_BIN"]).resolve()
        binary = server.with_name("belltower")
        with first_chat_fixture() as (root, config, env, provider, port):
            async with identity(root, env) as approve:
                env["OPENAI_API_KEY"] = "fixture-model-key"
                args = (
                    "run",
                    "--no-setup",
                    "--connection",
                    "openai",
                    "--prompt",
                    "Check this assay",
                    "--json",
                )

                async def blocked():
                    process = await command(binary, env, root, *args)
                    _, err = await process.communicate()
                    self.assertNotEqual(process.returncode, 0)
                    self.assertEqual(json.loads(err)["error"]["code"], "login_required")

                await blocked()
                target = ("--server", "http://127.0.0.1:1", "--database", "private.sqlite")
                for program, options in (
                    (binary, ("chat", "--server", target[1], "--no-setup")),
                    (binary, ("resume", "--server", target[1])),
                    (binary, ("setup", "model")),
                    (binary, ("model", "--non-interactive")),
                    (binary, ("provider", "connect", "openai")),
                    (binary, ("credentials", "list")),
                    (binary, ("web", "status")),
                    (binary, ("host", "invite")),
                    (binary, ("service", "start")),
                    (binary, ("eval", "run", "task", "--out", "trials", "--target", "openai:gpt", *target)),
                    (server, ("--port", "0")),
                    (server, ("--web", "--manage-keys", "--port", "0")),
                    (server.with_name("bt-tui"), ("health",)),
                    (server, ("--desktop", "--database", str(root / "private.sqlite"))),
                ):
                    process = await command(program, env, root, *options)
                    _, err = await asyncio.wait_for(process.communicate(), 10)
                    self.assertNotEqual(process.returncode, 0)
                    self.assertIn(b"login_required", err, options)
                self.assertFalse((root / "trials").exists())
                for options in (("eval", "inspect", "missing", "trial"), ("eval", "compare", "missing")):
                    offline = await command(binary, env, root, *options)
                    _, err = await asyncio.wait_for(offline.communicate(), 10)
                    self.assertNotEqual(offline.returncode, 0)
                    self.assertNotIn(b"login_required", err)
                self.assertFalse((root / "private.sqlite").exists())
                self.assertFalse(provider.requests)
                self.assertFalse((config / "auth_token").exists())
                await approve_process(
                    await command(binary, env, root, "login", "--device-auth"), approve
                )
                self.assertIn(
                    PEOPLE["first"][0].encode(),
                    await run(await command(binary, env, root, "login")),
                )
                self.assertFalse((root / "host" / "remote.json").exists())
                # A signed-in controller for another owner cannot execute a task.
                wrong_owner = dict(env, BELLTOWER_ACCOUNT_SUBJECT=PEOPLE["second"][0])
                denied = await command(binary, wrong_owner, root, *args)
                _, err = await asyncio.wait_for(denied.communicate(), 10)
                self.assertNotEqual(denied.returncode, 0)
                self.assertIn(b"owns this host", err)
                self.assertFalse(provider.requests)
                reply = json.loads(await run(await command(binary, env, root, *args)))
                self.assertEqual(reply["assistant_text"], "Fixture reply")
                self.assertEqual(len(provider.requests), 1)
                await run(await command(binary, env, root, "logout"))
                await blocked()
                self.assertEqual(len(provider.requests), 1)

    async def test_tui_login_cancel_retry_and_logout(self):
        binary = Path(os.environ["BT_SERVER_BIN"]).resolve().with_name("belltower")
        with first_chat_fixture() as (root, config, env, provider, port):
            # The login test must never provision a container engine on the
            # developer's machine. PrivateSandbox tests that separate flow.
            env.update(SSH_CONNECTION="fixture", OPENAI_API_KEY="fixture-model-key",
                       BELLTOWER_TRUSTED_NATIVE="1")
            async with identity(root, env) as approve:
                term = Terminal(binary, env, root)

                async def expect(text):
                    return await asyncio.to_thread(term.expect, text, 16)

                async def device_code():
                    term.send(b"\r")
                    screen = await expect(b"Press Esc to go back.")
                    self.assertIn(env["BELLTOWER_ACCOUNT_ORIGIN"].encode() + b"/connect/device", screen)
                    match = re.search(rb"([A-Z2-9]{4})-([A-Z2-9]{4})", screen)
                    self.assertIsNotNone(match)
                    return b"".join(match.groups()).decode()

                try:
                    await expect(b"Welcome to Belltower")
                    abandoned = await device_code()
                    term.send(b"\x1b")
                    await expect(b"Welcome to Belltower")
                    await approve(abandoned, expected_status=410)
                    status = await run(await command(
                        binary.with_name("bt-server"), env, root, "--desktop-account", "status"
                    ))
                    self.assertEqual(json.loads(status), {"signedOut": True})
                    await approve(await device_code())
                    await expect(b"Ask a question")
                    term.send(b"/logout\r")
                    await expect(b"Signed out of OpenSci")
                    self.assertFalse(provider.requests)
                finally:
                    await asyncio.to_thread(term.close)

    async def test_desktop_browser_handoff_and_account_switch(self):
        server = Path(os.environ["BT_SERVER_BIN"]).resolve()
        binary = server.with_name("belltower")
        with first_chat_fixture() as (root, config, env, provider, port):
            async with identity(root, env) as approve:

                async def desktop(action):
                    return json.loads(
                        await run(
                            await command(
                                server, env, root, "--desktop-account", action
                            )
                        )
                    )

                self.assertEqual(await desktop("status"), {"signedOut": True})
                process = await asyncio.create_subprocess_exec(
                    server,
                    "--desktop-account",
                    "login",
                    cwd=root,
                    env=env,
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                prompt = json.loads(
                    await asyncio.wait_for(process.stdout.readline(), 10)
                )
                self.assertTrue(prompt["url"].endswith("#" + prompt["code"]))
                if os.environ.get("PLAYWRIGHT_MODULE"):
                    await approve_device_in_browser(root, prompt["url"])
                else:
                    await approve(prompt["code"])
                first = json.loads(
                    await asyncio.wait_for(process.stdout.readline(), 10)
                )
                self.assertEqual(await process.wait(), 0)
                self.assertIn("HttpOnly", first["cookie"])
                self.assertIn("Secure", first["cookie"])
                self.assertEqual(first["subject"], PEOPLE["first"][0])
                await run(await command(binary, env, root, "credentials", "list"))
                ticket = await run(
                    await command(server, env, root, "--desktop-account", "handoff")
                )
                helper_env = dict(
                    env,
                    BELLTOWER_ACCOUNT_DIR=str(root / "gateway"),
                    BELLTOWER_CONFIG_DIR=str(root / "provider"),
                )
                watcher = await asyncio.create_subprocess_exec(
                    server,
                    "--desktop-account",
                    "controller",
                    cwd=root,
                    env=helper_env,
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                try:
                    watcher.stdin.write(ticket)
                    watcher.stdin.close()
                    self.assertEqual(
                        (await asyncio.wait_for(watcher.stdout.readline(), 10))
                        .strip()
                        .decode(),
                        first["subject"],
                    )
                    self.assertTrue((await desktop("logout"))["signedOut"])
                    disconnected = await command(
                        binary, helper_env, root, "credentials", "list"
                    )
                    _, err = await asyncio.wait_for(disconnected.communicate(), 10)
                    self.assertNotEqual(disconnected.returncode, 0)
                    self.assertIn(b"login_required", err)
                    self.assertNotEqual(await asyncio.wait_for(watcher.wait(), 20), 0)
                finally:
                    if watcher.returncode is None:
                        watcher.terminate()
                        await watcher.wait()
                await approve_process(
                    await command(binary, env, root, "login", "--device-auth"),
                    lambda code: approve(code, "second"),
                )
                second = await desktop("status")
                self.assertNotEqual(first["profile"], second["profile"])
                denied = await command(binary, env, root, "credentials", "list")
                out, err = await denied.communicate()
                self.assertTrue(denied.returncode)
                self.assertFalse(out)
                self.assertIn(b"different OpenSci account", err)
                await desktop("logout")
                await approve_process(
                    await command(binary, env, root, "login", "--device-auth"), approve
                )
                self.assertEqual((await desktop("status"))["profile"], first["profile"])
                await run(await command(binary, env, root, "credentials", "list"))
                await desktop("logout")
