"""OpenSci account authentication and HTTP delivery for the Rust message journal."""

import asyncio
import hashlib
import importlib.util
import json
import re
import time
from weakref import WeakValueDictionary

from aiohttp import web

MAX_REQUEST = 320 * 1024
POLL_SECONDS = 24


def load(build, registry_path, origin, issuer):
    module = build / "bt_inbox.so"
    if not registry_path or not module.is_file():
        return None
    spec = importlib.util.spec_from_file_location("bt_inbox", module)
    native = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(native)
    return native.Inbox(str(registry_path) + ".inbox", origin + "\n" + issuer)


def routes(journal, account, same_origin, conversations):
    # The in-memory signal only shortens the wait. A missed signal, another
    # process or a restart is harmless because changes are read by cursor.
    waiters = WeakValueDictionary()
    writer = asyncio.Lock()

    def authorize(request):
        actor = account(request)
        if (request.headers.get("X-OpenSci-Account") != actor["sub"]
                or request.headers.get("X-OpenSci-Connection") != actor["connection"]):
            raise web.HTTPUnauthorized()
        return actor

    async def dispatch(request):
        same_origin(request)
        actor = authorize(request)
        proof = request.headers.get("X-OpenSci-Device-Secret", "")
        if not re.fullmatch(r"[A-Za-z0-9_-]{43}", proof):
            raise web.HTTPForbidden()
        if request.content_type != "application/json":
            raise web.HTTPUnsupportedMediaType()
        try:
            data = await request.clone(client_max_size=MAX_REQUEST).json()
            if not isinstance(data, dict) or not isinstance(data.get("op"), str):
                raise ValueError()
        except (ValueError, RecursionError):
            raise web.HTTPBadRequest() from None
        data["device_hash"] = hashlib.sha256(proof.encode("ascii")).hexdigest()
        data["current_device"] = request.headers.get("X-OpenSci-Device", "")
        body = json.dumps(data, separators=(",", ":"))
        op = data["op"]
        until = min(time.monotonic() + POLL_SECONDS, actor["until"])
        while True:
            # Serialize before entering the executor. Long polls don't occupy a
            # worker or the journal lock while waiting. Recheck after every wait.
            async with writer:
                authorize(request)
                try:
                    result, changed = await asyncio.to_thread(
                        journal.execute, actor["sub"], actor["name"], body)
                except ValueError as error:
                    code = str(error)
                    status = {"no_access":403, "device_pending":403, "rate_limit":429,
                              "unavailable":503, "invalid":400}.get(code, 409)
                    return web.json_response({"code":code}, status=status)
                except RuntimeError:
                    return web.json_response({"code":"unavailable"}, status=503)
                for subject in changed:
                    event = waiters.pop(subject, None)
                    if event is not None:
                        event.set()
                authorize(request)
                delay = until - time.monotonic()
                if op != "changes" or delay <= 0 or json.loads(result) != {"cursor": data.get("after")}:
                    return web.Response(text=result, content_type="application/json")
                # Subscribe before releasing the writer. Only live polls hold
                # the event, so timeouts and disconnects leave no entries.
                wake = waiters.setdefault(actor["sub"], asyncio.Event())
            waits = [asyncio.create_task(e.wait()) for e in (wake, actor["ended"])]
            try:
                await asyncio.wait(waits, return_when=asyncio.FIRST_COMPLETED, timeout=delay)
            finally:
                for task in waits:
                    task.cancel()

    async def page(request):
        if not journal:
            raise web.HTTPServiceUnavailable(text="Messages are unavailable on this OpenSci installation.")
        return web.Response(text=conversations, content_type="text/html")

    paths = [web.get("/connect/messages", page)]
    if journal:
        paths.append(web.post("/connect/inbox", dispatch))
    return paths
