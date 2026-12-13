"""The same ORCID can authorize two installations without persisting key copies."""

import asyncio
import json
import os
import ssl
from pathlib import Path
import tempfile
import unittest

from aiohttp import ClientSession, DummyCookieJar, TCPConnector
from routed_test_client import login
from test_native_account import identity, approve_process, command, run


@unittest.skipUnless(os.environ.get("BT_SERVER_BIN"), "requires built CLI")
class AccountCliTests(unittest.IsolatedAsyncioTestCase):
    async def test_two_installations_reuse_one_personal_key(self):
        binary = Path(os.environ["BT_SERVER_BIN"]).resolve().with_name("belltower")
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            env = {"PATH": os.defpath, "HOME": temp, "BELLTOWER_AUTH_STORE": "file"}
            async with identity(root, env) as approve:
                one, two = [
                    dict(
                        env,
                        COMPUTERNAME=label,
                        BELLTOWER_CONFIG_DIR=str(root / label),
                        BELLTOWER_ACCOUNT_DIR=str(root / label / "account"),
                    )
                    for label in ("mac", "atlas")
                ]
                for profile in (one, two):
                    await approve_process(
                        await command(binary, profile, root, "login", "--device-auth"),
                        approve,
                    )

                async def change(profile, action, secret=None):
                    proc = await asyncio.create_subprocess_exec(
                        binary,
                        "credentials",
                        action,
                        "search",
                        "exa",
                        env=profile,
                        cwd=temp,
                        stdin=asyncio.subprocess.PIPE,
                        stdout=asyncio.subprocess.PIPE,
                        stderr=asyncio.subprocess.PIPE,
                    )
                    out, err = await asyncio.wait_for(proc.communicate(secret), 15)
                    self.assertEqual(proc.returncode, 0, err)
                    self.assertNotIn(b"disposable-credential", out + err)
                    return json.loads(out)["credential"]

                key = b"disposable-credential-one"
                self.assertEqual((await change(one, "set", key))["source"], "opensci")
                row = await change(two, "status")
                self.assertTrue(row["account_available"])
                self.assertFalse(row["configured"])
                self.assertEqual((await change(two, "allow"))["source"], "opensci")
                await change(one, "set", b"disposable-credential-two")
                self.assertTrue((await change(two, "status"))["configured"])
                self.assertFalse((await change(two, "disconnect"))["configured"])
                self.assertTrue((await change(one, "status"))["configured"])
                await change(two, "allow")

                # Revoke only Atlas from a signed-in browser. The original Mac
                # keeps access, and another login on Atlas needs a new grant.
                origin = env["BELLTOWER_ACCOUNT_ORIGIN"]
                tls = ssl.create_default_context(cafile=env["BELLTOWER_ACCOUNT_CA_FILE"])
                async with ClientSession(
                    connector=TCPConnector(ssl=tls), cookie_jar=DummyCookieJar()
                ) as http:
                    browser = await login(http, origin, "first")
                    listing = await http.post(
                        origin + "/connect/device/devices", headers=browser, json={}
                    )
                    rows = (await listing.json())["devices"]
                    self.assertCountEqual([d["machine"] for d in rows], ["mac", "atlas"])
                    atlas = next(d["id"] for d in rows if d["machine"] == "atlas")
                    result = await http.post(
                        origin + "/connect/device/forget",
                        headers=browser,
                        json={"id": atlas},
                    )
                    self.assertEqual(result.status, 200)
                request = await command(
                    binary, two, root, "run", "--no-setup", "--prompt", "test", "--json"
                )
                _, err = await asyncio.wait_for(request.communicate(), 15)
                self.assertNotEqual(request.returncode, 0)
                self.assertEqual(json.loads(err)["error"]["code"], "login_required")
                self.assertTrue((await change(one, "status"))["configured"])
                await approve_process(
                    await command(binary, two, root, "login", "--device-auth"), approve
                )
                self.assertFalse((await change(two, "status"))["configured"])
                await change(two, "allow")
                await change(one, "remove")
                self.assertFalse((await change(two, "status"))["configured"])
                for profile in (one, two):
                    await run(await command(binary, profile, root, "logout"))
                    for path in Path(profile["BELLTOWER_CONFIG_DIR"]).rglob("*"):
                        if path.is_file():
                            self.assertNotIn(
                                b"disposable-credential", path.read_bytes()
                            )
