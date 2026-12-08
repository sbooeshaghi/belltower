"""An ORCID test issuer, the real desktop gateway, and two guests of the encrypted relay."""

import asyncio
import base64
import hashlib
import json
import secrets
import socket
import ssl
import subprocess
import sys
import tempfile
import unittest
from contextlib import asynccontextmanager, suppress
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

from aiohttp import ClientSession, DummyCookieJar, TCPConnector, web

import host
import desktop_host
import router
from relay import until_either
from test_router import PEOPLE, TestOrcid


@asynccontextmanager
async def guest_tunnel(http, origin, pin, browser):
    """A loopback TCP adapter for a test client making ordinary HTTPS requests over the wire."""

    async def bridge(reader, writer):
        try:
            async with http.ws_connect(
                origin + "/connect/wire/" + pin, headers=browser
            ) as ws:

                async def outbound():
                    while chunk := await reader.read(65536):
                        await ws.send_bytes(chunk)

                async def inbound():
                    async for msg in ws:
                        writer.write(msg.data)
                        await writer.drain()

                await until_either(outbound(), inbound())
        finally:
            writer.close()
            await writer.wait_closed()

    async with await asyncio.start_server(bridge, "127.0.0.1", 0) as server:
        yield "https://127.0.0.1:" + str(server.sockets[0].getsockname()[1])


class DesktopGatewayTests(unittest.IsolatedAsyncioTestCase):
    async def test_new_host_invite_join_and_reopen(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cert, key = root / "router.pem", root / "router.key"
            subprocess.run(
                [
                    "openssl",
                    "req",
                    "-x509",
                    "-newkey",
                    "ec",
                    "-pkeyopt",
                    "ec_paramgen_curve:prime256v1",
                    "-nodes",
                    "-days",
                    "1",
                    "-subj",
                    "/CN=localhost",
                    "-addext",
                    "subjectAltName=IP:127.0.0.1",
                    "-keyout",
                    key,
                    "-out",
                    cert,
                ],
                check=True,
                capture_output=True,
            )
            tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            tls.load_cert_chain(cert, key)
            trust = ssl.create_default_context(cafile=str(cert))

            def client(**kwargs):
                return ClientSession(connector=TCPConnector(ssl=trust, force_close=True), **kwargs)

            sock = socket.socket()
            sock.bind(("127.0.0.1", 0))
            origin = "https://127.0.0.1:" + str(sock.getsockname()[1])
            assets = router.HERE.parents[1] / "crates/bt-web/src/workspace"
            app = router.application(
                {
                    "origin": origin,
                    "hosts": {},
                    "host_registry": str(root / "registry.sqlite"),
                },
                assets,
                root,
                signin=TestOrcid(),
            )
            runner = web.AppRunner(app)
            await runner.setup()
            await web.SockSite(runner, sock, ssl_context=tls).start()
            state = root / "My Host"
            pin, der, secret = host.initialize(state)
            workspace_tls = ssl.create_default_context(
                cafile=str(state / "identity/host.pem")
            )
            options = SimpleNamespace(
                origin=origin,
                server=sys.executable,
                image="unused",
                connection="openrouter",
            )

            def start():
                return asyncio.create_task(
                    desktop_host.desktop(options, state, pin, der, secret, host.serve)
                )

            async def wait_stage(name, process):
                async with asyncio.timeout(15):
                    while True:
                        if process.done():
                            await process
                            self.fail("Unexpected desktop gateway exit")
                        path = state / "desktop-status.json"
                        if (
                            path.exists()
                            and (info := json.loads(path.read_text()))["stage"] == name
                        ):
                            return info
                        await asyncio.sleep(0.03)

            async def stop(process):
                process.cancel()
                with suppress(asyncio.CancelledError):
                    await process

            try:
                with (
                    patch.object(desktop_host, "ClientSession", client),
                    patch.object(host.gateway, "ClientSession", client),
                    patch.object(host.gateway, "refresh_names"),
                ):
                    async with client(cookie_jar=DummyCookieJar()) as http:

                        async def login(person):
                            r = await http.get(
                                origin + "/connect/login/desktop", allow_redirects=False
                            )
                            flow = parse_qs(urlsplit(r.headers["Location"]).query)[
                                "state"
                            ][0]
                            cookie = router.FLOW + "=" + r.cookies[router.FLOW].value
                            r = await http.get(
                                origin + "/auth/callback",
                                params={"state": flow, "code": person},
                                headers={"Cookie": cookie},
                                allow_redirects=False,
                            )
                            self.assertEqual(r.status, 303)
                            return {
                                "Origin": origin,
                                "Cookie": router.SESSION
                                + "="
                                + r.cookies[router.SESSION].value,
                            }

                        owner, guest = await login("first"), await login("second")
                        process = start()
                        try:
                            pending = await wait_stage("approval", process)
                            fields = {
                                k: v[0]
                                for k, v in parse_qs(
                                    urlsplit(pending["approval"]).fragment
                                ).items()
                            }
                            self.assertEqual(
                                fields["challenge"][:8].upper(), pending["code"]
                            )
                            self.assertEqual(
                                (
                                    await http.post(
                                        origin + "/connect/desktop/approve",
                                        headers=owner,
                                        data=fields,
                                    )
                                ).status,
                                200,
                            )
                            await wait_stage("online", process)

                            @asynccontextmanager
                            async def signed_in(browser):
                                verifier = secrets.token_urlsafe(32)
                                challenge = (
                                    base64.urlsafe_b64encode(
                                        hashlib.sha256(verifier.encode()).digest()
                                    )
                                    .decode()
                                    .rstrip("=")
                                )
                                r = await http.post(
                                    origin + "/connect/grant/" + pin,
                                    headers=browser,
                                    data={"challenge": challenge},
                                )
                                grant = await r.json()
                                async with guest_tunnel(
                                    http, origin, pin, browser
                                ) as base:
                                    headers = {
                                        "Origin": origin,
                                        "X-Belltower-Workspace": "1",
                                    }

                                    async def request(method, path, **kwargs):
                                        return await http.request(
                                            method,
                                            base + path,
                                            headers=headers,
                                            ssl=workspace_tls,
                                            server_hostname="workspace.invalid",
                                            allow_redirects=False,
                                            **kwargs,
                                        )

                                    result = await request(
                                        "POST",
                                        "/routed/session",
                                        json={
                                            "code": grant["code"],
                                            "verifier": verifier,
                                        },
                                    )
                                    self.assertEqual(result.status, 200)
                                    headers["Cookie"] = (
                                        host.gateway.COOKIE
                                        + "="
                                        + result.cookies[host.gateway.COOKIE].value
                                    )
                                    yield request

                            async with (
                                signed_in(owner) as mine,
                                signed_in(guest) as theirs,
                            ):
                                info = (
                                    await (await mine("GET", "/api/workspace")).json()
                                )["hosted"]
                                space = info["space"]
                                self.assertTrue(
                                    info["account"]["can_manage_provider_keys"]
                                )
                                self.assertEqual(
                                    (
                                        await theirs(
                                            "GET", "/api/workspace?space=" + space
                                        )
                                    ).status,
                                    404,
                                )
                                link = (
                                    await (
                                        await mine(
                                            "POST",
                                            "/api/spaces/" + space + "/invite",
                                            json={},
                                        )
                                    ).json()
                                )["url"]
                                invited = parse_qs(urlsplit(link).fragment)
                                self.assertEqual(invited["space"], [space])
                                self.assertEqual(
                                    (
                                        await theirs(
                                            "POST", "/join/" + invited["invite"][0]
                                        )
                                    ).status,
                                    303,
                                )
                                info = (
                                    await (
                                        await theirs(
                                            "GET", "/api/workspace?space=" + space
                                        )
                                    ).json()
                                )["hosted"]
                                self.assertEqual(
                                    {m["subject"] for m in info["members"]},
                                    {p[0] for p in PEOPLE.values()},
                                )
                                self.assertFalse(
                                    info["account"]["can_manage_provider_keys"]
                                )
                                self.assertIn(
                                    (
                                        await theirs("GET", "/api/admin/credentials")
                                    ).status,
                                    (403, 404),
                                )
                            await stop(process)
                            process = start()
                            await wait_stage("online", process)
                            async with signed_in(guest) as reopened:
                                info = (
                                    await (
                                        await reopened("GET", "/api/workspace")
                                    ).json()
                                )["hosted"]
                                self.assertEqual(info["space"], space)
                            self.assertEqual(
                                json.loads(
                                    (state / "desktop-binding.json").read_text()
                                ),
                                dict(owner=PEOPLE["first"][0], pin=pin, origin=origin),
                            )
                        finally:
                            await stop(process)
            finally:
                await runner.cleanup()
