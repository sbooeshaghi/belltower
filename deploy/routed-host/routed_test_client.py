"""Browser-side ORCID and pinned TLS requests to an isolated test router."""

import asyncio
import base64
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import ssl
import subprocess
from contextlib import asynccontextmanager
from urllib.parse import parse_qs, urlsplit

from aiohttp import ClientSession, TCPConnector, web

import host
import router
from relay import until_either
from test_router import TestOrcid


async def approve_device_in_browser(root, url):
    script = Path(__file__).with_name("tests") / "account-keys.mjs"
    process = await asyncio.create_subprocess_exec("node", script, stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.DEVNULL, env=dict(os.environ, NODE_EXTRA_CA_CERTS=str(root / "router.pem")))
    try:
        await asyncio.wait_for(process.communicate(json.dumps({
            "url": url, "cert": os.fspath(root / "router.pem"),
        }).encode()), timeout=45)
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()
    if process.returncode:
        raise AssertionError("Browser account approval failed.")


async def router_fixture(root, *, hosts=None, build=None, routes=()):
    cert, key = root / "router.pem", root / "router.key"
    # System req defaults can add a second basicConstraints extension. Supply
    # the complete leaf profile so the fixture works across TLS distributions.
    profile = root / "router.cnf"
    profile.write_text(
        "[req]\nprompt = no\ndistinguished_name = subject\nx509_extensions = leaf\n"
        "[subject]\nCN = localhost\n"
        "[leaf]\nsubjectAltName = IP:127.0.0.1\nbasicConstraints = critical,CA:FALSE\n",
        encoding="ascii",
    )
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
            "-config",
            profile,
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
        return ClientSession(
            connector=TCPConnector(ssl=trust, force_close=True), **kwargs
        )

    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    origin = "https://127.0.0.1:" + str(sock.getsockname()[1])
    assets = router.HERE.parents[1] / "crates/bt-web/src/workspace"
    app = router.application(
        {
            "origin": origin,
            "hosts": hosts or {},
            "host_registry": str(root / "registry.sqlite"),
        },
        assets,
        build or root,
        signin=TestOrcid(),
    )
    app.add_routes(routes)
    runner = web.AppRunner(app)
    await runner.setup()
    router_site = web.SockSite(runner, sock, ssl_context=tls)
    return origin, client, runner, router_site


@asynccontextmanager
async def guest_tunnel(http, origin, pin, browser):
    """A loopback TCP adapter for a test client making ordinary HTTPS requests over the wire."""

    async with http.get(origin + "/connect/hosts/" + pin, headers=browser) as peer:
        peer.raise_for_status()
        connection = (await peer.json())["connection"]

    async def bridge(reader, writer):
        try:
            async with http.ws_connect(
                origin + "/connect/wire/" + pin, params={"connection":connection}, headers=browser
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


async def login(http, origin, person):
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
    r.raise_for_status()
    assert r.status == 303
    return {
        "Origin": origin,
        "Cookie": router.SESSION
        + "="
        + r.cookies[router.SESSION].value,
    }


@asynccontextmanager
async def signed_in(http, origin, pin, workspace_tls, browser):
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
        result.raise_for_status()
        headers["Cookie"] = (
            host.gateway.COOKIE
            + "="
            + result.cookies[host.gateway.COOKIE].value
        )
        yield request
