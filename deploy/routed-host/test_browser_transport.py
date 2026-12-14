"""Run the shipped Rust/Wasm module through the account-bound router in Chromium or macOS WebKit."""

import asyncio
import base64
import errno
import hashlib
import os
import secrets
import ssl
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from aiohttp import DummyCookieJar, web

import host
import relay
import router
from routed_test_client import login, router_fixture


def browser_command(root, url):
    browser = os.environ["BT_TEST_BROWSER"]
    cert = root / "router.pem"
    # Both browser fixtures trust only the temporary outer router. The production
    # transport independently verifies the certificate of the invited workspace.
    if browser == "webkit":
        runner, der = root / "webkit-test", root / "router.der"
        der.write_bytes(ssl.PEM_cert_to_DER_cert(cert.read_text()))
        subprocess.run(["xcrun", "clang", "-fobjc-arc", "-framework", "Cocoa", "-framework", "WebKit",
                        "-framework", "Security", router.HERE / "tests/webkit-transport.m", "-o", runner], check=True)
        return [runner, url, der]
    spki = subprocess.check_output(["openssl", "x509", "-in", cert, "-noout", "-pubkey"])
    spki = subprocess.check_output(["openssl", "pkey", "-pubin", "-outform", "DER"], input=spki)
    outer_key = base64.b64encode(hashlib.sha256(spki).digest()).decode()
    return [browser, "--headless=new", "--disable-gpu", "--no-first-run", "--disable-background-networking",
            "--user-data-dir=" + str(root / "chrome"), "--ignore-certificate-errors-spki-list=" + outer_key, url]


async def remove_browser_directory(directory):
    # A Chromium helper can finish flushing the profile just after the main process exits.
    for attempt in range(6):
        try:
            directory.cleanup()
            return
        except OSError as error:
            if error.errno != errno.ENOTEMPTY or attempt == 5:
                raise
            await asyncio.sleep(0.1 * 2**attempt)


@unittest.skipUnless(os.environ.get("BT_TEST_BROWSER"), "set BT_TEST_BROWSER to Chromium or webkit")
class BrowserTransportTests(unittest.IsolatedAsyncioTestCase):
    async def test_pinned_stream_and_private_workspace_cookie(self):
        directory = tempfile.TemporaryDirectory()
        self.addAsyncCleanup(remove_browser_directory, directory)
        root = Path(directory.name)
        pin, der, credential = host.initialize(root / "workspace")
        other, other_der, other_credential = host.initialize(root / "other")
        marker = secrets.token_urlsafe(32)
        first = asyncio.Event()
        finished = asyncio.Event()
        result = asyncio.get_running_loop().create_future()
        requests, wire = [], bytearray()
        attempts = {"GET": 0, "POST": 0}
        cookie = "private=" + secrets.token_hex(16)
        http_cookie = None

        async def session(request):
            # Exercise the production browser exchange, including redemption
            # over a second connection bearing the workspace's enrollment.
            async with http.post(origin + "/connect/redeem/" + pin, data=await request.json(),
                                 headers={"Authorization": "Bearer " + credential}) as response:
                if response.status != 200:
                    raise web.HTTPUnauthorized()
                person = await response.json()
            return web.json_response({"subject": person["sub"]})

        async def stream(request):
            requests.append(
                (
                    request.path,
                    await request.text(),
                    request.headers.get("Origin"),
                    request.headers.get("Authorization"),
                    request.headers.get("Cookie"),
                )
            )
            response = web.StreamResponse(
                headers={
                    "Content-Type": "text/event-stream",
                    "Set-Cookie": cookie + "; HttpOnly; Secure; Path=/private",
                }
            )
            await response.prepare(request)
            await response.write(b"data: first\n\n")
            await first.wait()
            await response.write(("data: " + marker + "\n\n").encode())
            return response

        async def identity(request):
            return web.Response(text="yes" if request.headers.get("Cookie") == cookie else "no")

        async def redirect(request):
            raise web.HTTPFound("/identity")

        async def wait(request):
            response = web.StreamResponse()
            await response.prepare(request)
            await response.write(b"waiting")
            await finished.wait()
            return response

        async def preview(request):
            if request.headers.get("If-None-Match") == '"preview"':
                return web.Response(status=304)
            return web.Response(text=str(request.transport.get_extra_info("peername")), headers={"ETag": '"preview"'})

        async def disconnect(request):
            method = request.method
            attempts[method] += 1
            if attempts[method] == 1:
                # The workspace accepted the request. Lose the reply on this connection.
                request.transport.abort()
            return web.Response(text=method)

        async def upload(request):
            return web.Response(text=str(len(await request.read())))

        async def download(request):
            response = web.StreamResponse()
            await response.prepare(request)
            chunk = b"f" * (64 * 1024)
            for _ in range(36):
                for _ in range(16):
                    await response.write(chunk)
                await asyncio.sleep(0.001)
            return response

        async def stalled_headers(request):
            await finished.wait()
            return web.Response()

        workspace = web.Application()
        workspace.add_routes(
            [
                web.post("/routed/session", session),
                web.post("/stream", stream),
                web.get("/private/identity", identity),
                web.get("/identity", identity),
                web.get("/redirect", redirect),
                web.get("/wait", wait),
                web.get("/preview", preview),
                web.route("*", "/disconnect", disconnect),
                web.post("/upload", upload),
                web.get("/download", download),
                web.get("/stalled", stalled_headers),
            ]
        )
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_3
        tls.load_cert_chain(root / "workspace/identity/host.pem", root / "workspace/identity/key.pem")
        inner = web.AppRunner(workspace, access_log=None)
        await inner.setup()
        self.addAsyncCleanup(inner.cleanup)
        await web.TCPSite(inner, "127.0.0.1", 0, ssl_context=tls).start()

        async def page(request):
            response = web.Response(
                content_type="text/html", text='<script type="module" src="/check.mjs"></script>'
            )
            router.set_cookie(response, router.SESSION, http_cookie, 90)
            return response

        async def script(request):
            return web.FileResponse(router.HERE / "tests/browser-transport.mjs")

        async def fixture(request):
            return web.json_response({"pin": pin, "other": other, "marker": marker})

        async def saw_first(request):
            self.assertNotIn("private", request.cookies)
            first.set()
            return web.Response()

        async def done(request):
            if not result.done():
                result.set_result(await request.text())
            return web.Response()

        routes = [
            web.get("/test", page),
            web.get("/check.mjs", script),
            web.get("/fixture", fixture),
            web.post("/first", saw_first),
            web.post("/result", done),
        ]
        build = Path(os.environ.get("BT_ROUTE_BUILD", router.HERE / "build"))
        origin, client, outer, site = await router_fixture(
            root,
            routes=routes,
            build=build,
            hosts={pin: router.digest(credential), other: router.digest(other_credential)},
        )
        self.addAsyncCleanup(outer.cleanup)
        await site.start()
        forward = relay.forward

        async def observe(source, sink):
            async def send(data):
                wire.extend(data)
                await sink.send_bytes(data)

            await forward(source, SimpleNamespace(send_bytes=send))

        command = browser_command(root, origin + "/test")
        async with client(cookie_jar=DummyCookieJar()) as http:
            auth = await login(http, origin, "first")
            http_cookie = auth["Cookie"].partition("=")[2]
            tasks = []
            try:
                for fingerprint, cert, secret in (
                    (pin, der, credential),
                    (other, other_der, other_credential),
                ):
                    ready = asyncio.Event()
                    tasks.append(
                        asyncio.create_task(
                            host.connect(
                                http,
                                origin,
                                fingerprint,
                                secret,
                                cert,
                                inner.addresses[0][1],
                                lambda status, event=ready: event.set() if status == "online" else None,
                            )
                        )
                    )
                    await asyncio.wait_for(ready.wait(), 10)
                with patch.object(relay, "forward", observe):
                    browser = await asyncio.create_subprocess_exec(
                        *command,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                    try:
                        self.assertEqual(await asyncio.wait_for(result, 45), "ok")
                    finally:
                        browser.terminate()
                        await browser.wait()
            finally:
                first.set()
                finished.set()
                for task in tasks:
                    task.cancel()
                await asyncio.gather(*tasks, return_exceptions=True)
        self.assertEqual(requests, [("/stream", marker, origin, None, None)])
        self.assertEqual(attempts, {"GET": 2, "POST": 1})
        self.assertGreater(len(wire), 100)
        self.assertNotIn(marker.encode(), wire)
        self.assertNotIn(cookie.encode(), wire)
