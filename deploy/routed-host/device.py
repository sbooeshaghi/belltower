"""Authenticated device access and opt-in sharing for one desktop gateway."""

import asyncio
import hmac
import json
import re
import secrets
import time
from urllib.parse import urlencode

from aiohttp import ClientError, web

import desktop_host
import gateway
from site_config import ORCID_ID


class Device:
    def __init__(self, state, origin, pin, cert, secret, *, owner=None):
        self.state, self.origin, self.pin = state, origin, pin
        self.cert, self.enrollment = cert, secret
        self.route = origin + "/connect/" + pin + "/workspace"
        self.token = secrets.token_urlsafe(32)
        self.port = self.relay_port = None
        self.connector = None
        self.pending = {}
        self.expirations = {}
        self.remote_requests = {}
        self.progress = {"stage": "off"}
        binding = state / "desktop-binding.json"
        if binding.exists():
            known = json.loads(binding.read_text())
            if (known["origin"] != origin or known["pin"] != pin or
                    (owner and owner != known["owner"])):
                raise ValueError("This installation belongs to a different host or owner.")
            owner = known["owner"]
        if owner and not re.fullmatch(ORCID_ID, owner):
            raise ValueError("Invalid host owner.")
        principal = state / "desktop-principal.json"
        if principal.exists():
            identity = json.loads(principal.read_text())
            if identity["pin"] != pin:
                raise ValueError("The original device identity is required.")
            self.subject = identity["subject"]
        else:
            if (state / "access.sqlite").exists() and not owner:
                raise ValueError("Reconnect the existing host with its original owner.")
            self.subject = owner or "device-" + pin[:20]
            desktop_host.save(principal, {"pin": pin, "subject": self.subject})
        # On manually enrolled hosts the original operator is also the trace actor.
        # Preserve that binding when the app later starts the same data directory.
        if self.subject != "device-" + pin[:20]:
            if not re.fullmatch(ORCID_ID, self.subject) or (owner and owner != self.subject):
                raise ValueError("Reconnect this host with its original owner.")
            owner = self.subject
        if owner and not binding.exists():
            desktop_host.save(binding, {"origin": origin, "pin": pin, "owner": owner})
        self.owner = owner

    def status(self, stage, **details):
        self.progress = {"stage": stage, **details}
        desktop_host.save(self.state / "desktop-status.json",
                          {"stage": "local", "workspace": self.route, "sharing": stage})

    async def start(self, app, local_port, relay_port, *, container=False):
        self.port, self.relay_port = local_port, relay_port
        self.account = app["store"].device_account(self.subject, "Mac owner")
        desktop_host.save(self.state / "desktop-device.json",
                          {"port": local_port, "container": container, "token": self.token})
        self.status("off")
        if app["store"].shared():
            self.connect(app)

    async def close(self):
        for timer in self.expirations.values():
            timer.cancel()
        if self.connector:
            self.connector.cancel()
            await asyncio.gather(self.connector, return_exceptions=True)
        (self.state / "desktop-device.json").unlink(missing_ok=True)

    def connect(self, app):
        if self.connector and not self.connector.done():
            return
        self.status("connecting")
        self.connector = asyncio.create_task(self.run_connector(app))

    async def run_connector(self, app):
        from host import connect
        try:
            http = app["http"]
            if not self.owner:
                known = await desktop_host.identity(http, self.origin, self.pin, self.enrollment)
                owner = (known["owner"] if known else await desktop_host.pair(
                    http, self.origin, self.state, self.pin, self.cert, self.enrollment, self.status))
                if not isinstance(owner, str) or not re.fullmatch(ORCID_ID, owner):
                    raise ValueError("OpenSci could not verify the owner of this computer.")
                desktop_host.save(self.state / "desktop-binding.json",
                                  {"origin": self.origin, "pin": self.pin, "owner": owner})
                self.owner = owner
            await connect(http, self.origin, self.pin, self.enrollment, self.cert, self.relay_port, self.status)
        except (ClientError, TimeoutError, OSError, ValueError) as exc:
            self.status("error", message=str(exc) if isinstance(exc, ValueError)
                        else "OpenSci is unavailable. Try sharing again.")

    @web.middleware
    async def access(self, request, handler):
        local = request.transport.get_extra_info("sockname")[1] == self.port
        space = request.match_info.get("space") or request.query.get("space")
        if local:
            if not re.fullmatch(r"127\.0\.0\.1:[1-9][0-9]{0,4}", request.host) or not request.secure:
                raise web.HTTPForbidden()
            bearer = request.headers.get("Authorization", "")
            authorized = hmac.compare_digest(bearer.encode(), ("Bearer " + self.token).encode())
            if not authorized and not hmac.compare_digest(
                    request.cookies.get("__Host-bt-device", "").encode(), self.token.encode()):
                raise web.HTTPUnauthorized(text="Reopen this workspace in Belltower.")
            if request.path.startswith(("/routed/", "/join/", "/auth/")):
                raise web.HTTPNotFound()
            request["device_account"] = self.account
            request["device_origin"] = "https://" + request.host
            response = await handler(request)
            if authorized and request.method == "GET" and request.path == "/workspace":
                response.set_cookie("__Host-bt-device", self.token, secure=True, httponly=True,
                                    samesite="Strict", path="/")
            return response
        if request.path.startswith("/device/"):
            raise web.HTTPNotFound()
        task = asyncio.current_task()
        if space:
            self.remote_requests[task] = (space, request.transport)
        try:
            return await handler(request)
        finally:
            self.remote_requests.pop(task, None)

    def routes(self):
        return [web.post("/device/spaces/{space}/share", self.prepare),
                web.get("/device/spaces/{space}/share", self.progress_for),
                web.post("/device/spaces/{space}/stop", self.stop),
                web.post("/routed/share", self.confirm)]

    def owns(self, request):
        space = request.match_info["space"]
        if not any(row["id"] == space and row["owner"] == self.subject
                   for row in request.app["store"].workspaces(self.subject)):
            raise web.HTTPNotFound()
        return space

    async def prepare(self, request):
        space = self.owns(request)
        self.forget(space)
        self.pending[space] = (secrets.token_urlsafe(32), time.monotonic() + 600)
        def expire():
            self.forget(space)
            if not self.pending and not request.app["store"].shared() and self.connector:
                self.connector.cancel()
        self.expirations[space] = asyncio.get_running_loop().call_later(600, expire)
        self.connect(request.app)
        return await self.progress_for(request)

    async def progress_for(self, request):
        space = self.owns(request)
        token, expires = self.pending.get(space, ("", 0))
        if expires < time.monotonic():
            raise web.HTTPGone(text="Open Share via OpenSci again to continue.")
        data = dict(self.progress)
        if data["stage"] == "online":
            data["url"] = self.route + "#" + urlencode({"share": token, "space": space})
        return web.json_response(data)

    def forget(self, space):
        self.pending.pop(space, None)
        timer = self.expirations.pop(space, None)
        if timer:
            timer.cancel()

    async def confirm(self, request):
        if "device_account" in request or gateway.identity(request)["subject"] != self.subject:
            raise web.HTTPForbidden(text="Sign in with the OpenSci account that owns this Mac host.")
        body = await request.json()
        space, supplied = body["space"], body["token"]
        if not isinstance(space, str) or not isinstance(supplied, str):
            raise web.HTTPBadRequest()
        token, expires = self.pending.get(space, ("", 0))
        if expires < time.monotonic() or not hmac.compare_digest(token.encode(), supplied.encode()):
            raise web.HTTPGone(text="Open Share via OpenSci again on the host Mac.")
        invite = request.app["store"].invite(space, self.subject, enable_sharing=True)
        self.forget(space)
        return web.json_response({"url": request.app["invite_url"](space, invite)})

    async def stop(self, request):
        space = self.owns(request)
        request.app["store"].stop_sharing(space, self.subject)
        self.forget(space)
        for task, (target, transport) in list(self.remote_requests.items()):
            if target == space:
                if transport:
                    transport.close()
                task.cancel()
        if not request.app["store"].shared() and not self.pending and self.connector:
            self.connector.cancel()
            await asyncio.gather(self.connector, return_exceptions=True)
            self.status("off")
        return web.json_response({"sharing": False})
