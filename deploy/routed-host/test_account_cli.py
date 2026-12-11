"""Authorize two standalone installations against one isolated HTTPS account service."""
import asyncio
import json
import os
from pathlib import Path
import secrets
import socket
import tempfile
import unittest
from urllib.parse import parse_qs, urlsplit

from aiohttp import DummyCookieJar
from routed_test_client import approve_key_in_browser, login, router_fixture
from test_router import PEOPLE


@unittest.skipUnless(os.environ.get("BT_SERVER_BIN"), "requires the built native CLI beside bt-server")
class AccountCliTests(unittest.IsolatedAsyncioTestCase):
    async def test_chat_can_cancel_then_approve_orcid_and_keep_the_draft(self):
        from test_first_chat import Terminal

        binary = Path(os.environ["BT_SERVER_BIN"]).resolve().with_name("belltower")
        if not binary.with_name("bt-tui").is_file():
            self.skipTest("requires the native terminal client")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / "config"
            config.mkdir()
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                (config / "config.toml").write_text(f"[server]\nport={sock.getsockname()[1]}\n")
            origin, client, runner, site = await router_fixture(root)
            await site.start()
            env = {"HOME": str(root), "PATH": os.defpath, "TERM": "xterm-256color",
                   "BELLTOWER_CONFIG_DIR": str(config), "BELLTOWER_AUTH_STORE": "file",
                   "BELLTOWER_ACCOUNT_ORIGIN": origin, "BELLTOWER_ACCOUNT_CA_FILE": str(root / "router.pem")}
            term = Terminal(binary, env, directory)

            async def expect(text):
                return await asyncio.to_thread(term.expect, text, 15)

            try:
                await expect(b"Ask a question")
                term.send(b"my draft [1]")
                await expect(b"my draft [1]")
                for cancel in (True, False):
                    term.send(b"\x0fsetup search\r")  # Ctrl+O keeps the unfinished message.
                    await expect(b"Choose a web search provider")
                    term.send(b"exa\r")
                    await expect(b"ORCID")
                    term.send(b"\x1b[B\r")
                    await expect(b"Open ")
                    url = urlsplit((await expect(b"\n")).decode().strip())
                    self.assertEqual(url.path, "/connect/keys")
                    fields = parse_qs(url.fragment)
                    challenge = fields["cli"][0]
                    self.assertIn(challenge[:8].encode(), await expect(b"Press Esc to go back"))
                    if cancel:
                        term.send(b"\x1b")
                        await expect(b"my draft [1]")
                        self.assertFalse((config / "auth.json").exists())
                        continue
                    secret = "fixture-" + secrets.token_hex(16)
                    async with client(cookie_jar=DummyCookieJar()) as http:
                        browser = await login(http, origin, "first")
                        target = json.loads(fields["target"][0])
                        self.assertEqual(target["id"], "exa")
                        data = {"subject": PEOPLE["first"][0], "target": target}
                        for route, field in (("save", {"key": secret}), ("cli-grant", {"challenge": challenge})):
                            response = await http.post(origin + "/connect/keys/" + route, headers=browser, json=data | field)
                            self.assertEqual(response.status, 200)
                    output = await expect(b"my draft [1]")
                    output += await expect(b"Web search preference set to exa")
                    self.assertNotIn(secret.encode(), output)
            finally:
                term.close()
                await runner.cleanup()

    async def test_two_installations_reuse_one_personal_key(self):
        binary = Path(os.environ["BT_SERVER_BIN"]).resolve().with_name("belltower")
        secret = "cli-fixture-" + secrets.token_hex(16)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            origin, client, runner, site = await router_fixture(root)
            await site.start()
            try:
                async with client(cookie_jar=DummyCookieJar()) as http:
                    for index in range(2):
                        browser = await login(http, origin, "first")
                        config = root / ("installation-" + str(index))
                        config.mkdir()
                        env = {"HOME":str(config), "PATH":os.defpath, "BELLTOWER_CONFIG_DIR":str(config),
                               "BELLTOWER_AUTH_STORE":"file", "BELLTOWER_ACCOUNT_ORIGIN":origin,
                               "BELLTOWER_ACCOUNT_CA_FILE":str(root / "router.pem")}
                        process = await asyncio.create_subprocess_exec(
                            binary, "credentials", "use-account", "search", "exa", env=env,
                            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
                        try:
                            prompt = (await asyncio.wait_for(process.stderr.readline(), 10)).decode()
                            url = urlsplit(prompt.removeprefix("Open ").strip())
                            self.assertEqual(url.path, "/connect/keys")
                            fields = parse_qs(url.fragment)
                            target, challenge = json.loads(fields["target"][0]), fields["cli"][0]
                            self.assertIn(challenge[:8], (await process.stderr.readline()).decode())
                            base = origin + "/connect/keys/"
                            data = {"subject":PEOPLE["first"][0], "target":target}
                            if os.environ.get("PLAYWRIGHT_MODULE"):
                                await approve_key_in_browser(root, url.geturl(), secret if index == 0 else None)
                            else:
                                if index == 0:
                                    saved = await http.post(base + "save", headers=browser, json=data | {"key":secret})
                                    self.assertEqual(saved.status, 200)
                                approved = await http.post(base + "cli-grant", headers=browser, json=data | {"challenge":challenge})
                                self.assertEqual(approved.status, 200)
                            inventory = await (await http.get(base + "list", headers=browser)).json()
                            self.assertEqual(inventory["keys"], [target])
                            out, err = await asyncio.wait_for(process.communicate(), 15)
                            self.assertNotIn(secret.encode(), out + err)
                            self.assertEqual(process.returncode, 0, err.decode())
                            row = json.loads(out)["credential"]
                            self.assertEqual((row["source"],row["account"]), ("stored","https://orcid.org/" + data["subject"]))
                        finally:
                            if process.returncode is None:
                                process.kill()
                                await process.wait()
            finally:
                await runner.cleanup()
