"""Pair browser and host WebSockets. The streams carry host-terminated TLS."""

import asyncio
import base64
import hashlib
import hmac
import json
import secrets
from contextlib import suppress

from aiohttp import WSMsgType, web

PIN = r"[a-f0-9]{64}"
FRAME = 128 * 1024


def socket():
    return web.WebSocketResponse(heartbeat=30, compress=False, max_msg_size=FRAME)


async def forward(source, sink):
    async for frame in source:
        if frame.type != WSMsgType.BINARY:
            break
        await sink.send_bytes(frame.data)


async def until_either(a, b):
    tasks = [asyncio.create_task(a), asyncio.create_task(b)]
    try:
        done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        for task in done:
            task.result()
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)


class Relay:
    def __init__(self, keys, account, origin):
        self.keys = keys
        self.account = account
        self.origin = origin
        self.hosts = {}
        self.streams = {}

    def authorized_host(self, request, pin):
        scheme, _, secret = request.headers.get("Authorization", "").partition(" ")
        expected = self.keys.get(pin)
        if (not expected or scheme != "Bearer" or request.headers.get("Origin") or len(secret) != 43
                or not hmac.compare_digest(hashlib.sha256(secret.encode()).hexdigest(), expected)):
            raise web.HTTPUnauthorized()

    async def control(self, request):
        pin = request.match_info["pin"]
        self.authorized_host(request, pin)
        if pin in self.hosts:
            raise web.HTTPConflict(text="This host is already connected.")
        ws = socket()
        await ws.prepare(request)
        try:
            first = await ws.receive(timeout=10)
            if first.type != WSMsgType.TEXT or len(first.data) > 12000:
                return ws
            cert = base64.b64decode(first.data, validate=True)
            if hashlib.sha256(cert).hexdigest() != pin or pin in self.hosts:
                return ws
            if name := request.headers.get("X-Belltower-Host-Name"):
                self.keys.remember_name(pin, name)
            self.hosts[pin] = (ws, first.data)
            if request.headers.get("X-Belltower-Control") == "ack-v1":
                await ws.send_json({"ready": True})
            async for _ in ws:
                break
        except (ValueError, TimeoutError, ConnectionError):
            pass
        finally:
            if self.hosts.get(pin, (None,))[0] is ws:
                del self.hosts[pin]
                for host, ready, finished in list(self.streams.values()):
                    if host is ws:
                        ready.cancel()
                        finished.set()
            await ws.close()
        return ws

    async def peer(self, request):
        connection = self.account(request)["connection"]
        pin = request.match_info["pin"]
        if pin not in self.keys:
            return web.json_response({"code": "host_unenrolled", "connection": connection}, status=404)
        host = self.hosts.get(pin)
        if not host:
            return web.json_response({"code": "host_offline", "connection": connection}, status=503)
        return web.json_response({"certificate": host[1], "connection": connection})

    async def wire(self, request):
        # Browsers supply Origin on this same-origin WebSocket handshake.
        if request.headers.get("Origin") != self.origin:
            raise web.HTTPForbidden()
        authenticated = self.account(request)
        # A surviving tab retains its host cookies. Its public connection ID
        # must still belong to the same router sign-in on every reconnect.
        if request.query.get("connection") != authenticated["connection"]:
            raise web.HTTPUnauthorized(text="Sign-in changed. Reopen the workspace.")
        host = self.hosts.get(request.match_info["pin"])
        if not host:
            raise web.HTTPServiceUnavailable(text="This workspace host is offline.")
        if len(self.streams) >= 256:
            raise web.HTTPServiceUnavailable(text="All relay connections are in use.")
        peer = socket()
        await peer.prepare(request)
        ticket = secrets.token_urlsafe(32)
        ready = asyncio.get_running_loop().create_future()
        finished = asyncio.Event()
        self.streams[ticket] = (host[0], ready, finished)
        try:
            await host[0].send_str(json.dumps({"connect": ticket}))
            other = await asyncio.wait_for(ready, 12)
            async with asyncio.timeout_at(authenticated["until"]):
                await until_either(until_either(forward(peer, other), forward(other, peer)),
                                   until_either(finished.wait(), authenticated["ended"].wait()))
        except (ConnectionError, TimeoutError):
            pass
        finally:
            self.streams.pop(ticket, None)
            finished.set()
            await peer.close()
        return peer

    async def attach(self, request):
        pin = request.match_info["pin"]
        self.authorized_host(request, pin)
        entry = self.streams.get(request.match_info["ticket"])
        if not entry or entry[0] is not self.hosts.get(pin, (None,))[0] or entry[1].done():
            raise web.HTTPNotFound()
        ws = socket()
        await ws.prepare(request)
        try:
            if not entry[1].done():
                entry[1].set_result(ws)
                await entry[2].wait()
        finally:
            with suppress(ConnectionError):
                await ws.close()
        return ws

    def routes(self):
        return [
            web.get("/connect/hosts/{pin:" + PIN + "}", self.peer),
            web.get("/connect/control/{pin:" + PIN + "}", self.control),
            web.get("/connect/wire/{pin:" + PIN + "}", self.wire),
            web.get("/connect/attach/{pin:" + PIN + "}/{ticket:[A-Za-z0-9_-]{43}}", self.attach),
        ]
