"""ORCID-authenticated entry point to isolated native Belltower workspaces."""

import asyncio
import base64
import hashlib
import hmac
import html
import os
import re
import secrets
import time
from pathlib import Path
from urllib.parse import urlencode, urlsplit
from aiohttp import ClientError, ClientSession, ClientTimeout, DummyCookieJar, web
from store import Store
from workers import REPO, Workers

COOKIE = "__Host-bt-user"
FLOW = "__Host-bt-login"
ID = r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}"
ORCID = r"[0-9]{4}-[0-9]{4}-[0-9]{4}-[0-9]{3}[0-9X]"
GET = re.compile(
    r"(?:approval-mode|workflow|chat/history|events/stream|directory|file|task\.bttrace|branches/"
    + ID
    + "/turns/"
    + ID
    + "/raw_chunks/page)"
)
POST = re.compile(
    r"(?:|name|chat|message|spawn|approve|approval-mode|answer|file|queue/"
    + ID
    + "/dispatch)"
)


def page(title, body):
    return web.Response(
        text=f"""<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Belltower</title><link rel="stylesheet" href="/workspace.css"><main class="hosting-entry"><strong>Belltower</strong><h1>{html.escape(title)}</h1>{body}</main></html>""",
        content_type="text/html",
    )


def cookie(response, name, value, age):
    response.set_cookie(
        name, value, max_age=age, httponly=True, secure=True, samesite="Lax", path="/"
    )


def identity(request):
    account = request.app["store"].account(request.cookies.get(COOKIE, ""))
    if not account:
        raise web.HTTPUnauthorized(text="Sign in with ORCID.")
    return dict(account)


@web.middleware
async def guard(request, handler):
    if (
        request.method == "POST"
        and request.headers.get("Origin") != request.app["origin"]
    ):
        raise web.HTTPForbidden()
    try:
        return await handler(request)
    except PermissionError:
        raise web.HTTPNotFound()
    except (ValueError, KeyError, TypeError):
        raise web.HTTPBadRequest(text="Invalid request.")
    except (asyncio.TimeoutError, OSError, RuntimeError):
        raise web.HTTPServiceUnavailable(text="Workspace temporarily unavailable.")


async def headers(request, response):
    response.headers.update(
        {
            "Cache-Control": "no-store",
            "X-Content-Type-Options": "nosniff",
            "Referrer-Policy": "strict-origin",
            "Content-Security-Policy": "default-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'; img-src 'self' blob: data:; frame-src blob:; media-src blob:",
        }
    )


async def login(request):
    dest = request.query.get("next", "/workspace")
    if not re.fullmatch(
        r"/workspace(?:\?[a-zA-Z0-9=&_-]{1,256})?|/join/[A-Za-z0-9_-]{43}|/viewer/(?:\?[a-zA-Z0-9=&_-]{1,256})?",
        dest,
    ):
        dest = "/workspace"
    state, verifier = secrets.token_urlsafe(32), secrets.token_urlsafe(48)
    flows = request.app["flows"]
    now = time.monotonic()
    for old in [k for k, v in flows.items() if v[0] < now]:
        del flows[old]
    if len(flows) >= 2048:
        raise web.HTTPTooManyRequests()
    binding = secrets.token_urlsafe(32)
    flows[state] = (now + 600, binding, verifier, dest)
    challenge = (
        base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
        .rstrip(b"=")
        .decode()
    )
    result = web.HTTPFound(
        request.app["issuer"]
        + "/auth/belltower/authorize?"
        + urlencode(
            {
                "state": state,
                "code_challenge": challenge,
                "code_challenge_method": "S256",
                "redirect_uri": request.app["origin"] + "/auth/callback",
            }
        )
    )
    cookie(result, FLOW, binding, 600)
    return result


async def callback(request):
    state = request.query.get("state", "")
    flow = request.app["flows"].get(state)
    if (
        not flow
        or flow[0] < time.monotonic()
        or not hmac.compare_digest(flow[1], request.cookies.get(FLOW, ""))
    ):
        raise web.HTTPBadRequest(
            text="Sign-in expired. Return to Belltower and try again."
        )
    del request.app["flows"][state]
    if request.query.get("iss") != request.app["issuer"]:
        raise web.HTTPUnauthorized()
    if request.query.get("error") == "access_denied":
        return page("Sign-in cancelled", '<a href="/workspace">Return to Belltower</a>')
    code = request.query.get("code", "")
    if not re.fullmatch(r"[A-Za-z0-9_-]{43}", code):
        raise web.HTTPBadRequest()
    async with request.app["http"].post(
        request.app["issuer"] + "/auth/belltower/token",
        data={
            "code": code,
            "code_verifier": flow[2],
            "grant_type": "authorization_code",
            "redirect_uri": request.app["origin"] + "/auth/callback",
        },
        allow_redirects=False,
        timeout=ClientTimeout(total=15),
    ) as upstream:
        if upstream.status != 200:
            raise web.HTTPUnauthorized(text="Author.link did not confirm the sign-in.")
        payload = await upstream.json()
    if (
        payload.get("iss") != request.app["issuer"]
        or payload.get("aud") != request.app["origin"]
    ):
        raise web.HTTPUnauthorized()
    subject = payload.get("sub")
    if not isinstance(subject, str) or not re.fullmatch(ORCID, subject):
        raise web.HTTPUnauthorized()
    name = payload.get("name") or subject
    token = request.app["store"].login(
        subject, name[:100], initial_owner=request.app["initial_owner"]
    )
    result = web.HTTPSeeOther(flow[3])
    cookie(result, COOKIE, token, 43200)
    cookie(result, FLOW, "", 0)
    return result


def welcome(request):
    href = "/auth/start?" + urlencode({"next": request.rel_url.path_qs})
    return page(
        "Your workspaces",
        f'<a class="control" href="{html.escape(href)}">Sign in with ORCID via author.link</a>',
    )


async def join(request):
    if not request.app["store"].account(request.cookies.get(COOKIE, "")):
        return welcome(request)
    if request.method == "GET":
        return page(
            "Join workspace",
            '<p>Members share workspace files and workspace-wide chats.</p><form method="post"><button class="control">Accept invitation</button></form>',
        )
    space = request.app["store"].redeem(
        request.match_info["token"], identity(request)["subject"]
    )
    raise web.HTTPSeeOther("/workspace?space=" + space)


async def home(request):
    store = request.app["store"]
    account = store.account(request.cookies.get(COOKIE, ""))
    if not account:
        return welcome(request)
    if not store.workspaces(account["subject"]):
        return page(
            "Workspace invitation needed",
            "<p>Ask a workspace owner for an invitation link, then open it while signed in.</p>",
        )
    return web.FileResponse(request.app["assets"] / "index.html")


async def sync_profile_name(app, subject):
    # Resolve the canonical public handle, then verify the account still owns it.
    timeout = ClientTimeout(total=4)
    try:
        async with app["http"].head(
            app["issuer"] + "/" + subject, allow_redirects=False, timeout=timeout
        ) as response:
            path = response.headers.get("Location", "")
            if response.status != 302 or not re.fullmatch(r"/[A-Za-z0-9_.-]+", path):
                return
        async with app["http"].get(
            app["issuer"] + "/api/getAuthor" + path,
            allow_redirects=False,
            timeout=timeout,
        ) as response:
            if response.status != 200:
                return
            profile = await response.json()
        if (
            not isinstance(profile, dict)
            or profile.get("orcid") != subject
            or profile.get("userName") != path[1:]
        ):
            return
        credit = profile.get("creditName")
        name = (credit.strip() if isinstance(credit, str) else "") or profile[
            "userName"
        ]
        app["store"].update_name(subject, re.sub(r"[\x00-\x1f\x7f]", " ", name)[:100])
    except (ClientError, asyncio.TimeoutError, ValueError):
        # A public-profile outage must not interrupt a chat or erase its cached name.
        return


async def profile_refreshes(app):
    pending = app["profile_tasks"] = set()
    app["profile_due"] = {}
    yield
    for task in pending:
        task.cancel()
    await asyncio.gather(*pending, return_exceptions=True)


def refresh_names(app, members):
    now = time.monotonic()
    for member in members:
        subject = member["subject"]
        if not re.fullmatch(ORCID, subject) or now < app["profile_due"].get(subject, 0):
            continue
        app["profile_due"][subject] = now + 60
        task = asyncio.create_task(sync_profile_name(app, subject))
        app["profile_tasks"].add(task)
        task.add_done_callback(app["profile_tasks"].discard)


async def workspace(request):
    account = identity(request)
    spaces = request.app["store"].workspaces(account["subject"])
    if not spaces:
        raise PermissionError()
    space = request.query.get("space") or spaces[0]["id"]
    members = request.app["store"].members(space, account["subject"])
    refresh_names(request.app, members)
    return web.json_response(
        {
            "live": True,
            "project_root": "/workspace",
            "hosted": {
                "account": account,
                "spaces": spaces,
                "space": space,
                "members": members,
            },
        }
    )


async def spaces(request):
    user = identity(request)["subject"]
    store = request.app["store"]
    if not store.workspaces(user):
        raise PermissionError()
    with store.connect() as db:
        n = db.execute("SELECT COUNT(*) FROM workspaces").fetchone()[0]
    if n >= int(os.environ.get("BT_WORKSPACE_LIMIT", "12")):
        raise web.HTTPConflict(text="Workspace limit reached.")
    body = await request.json()
    return web.json_response({"id": store.create(user, body["name"])})


async def invite(request):
    token = request.app["store"].invite(
        request.match_info["space"], identity(request)["subject"]
    )
    return web.json_response({"url": request.app["origin"] + "/join/" + token})


async def logout(request):
    request.app["store"].logout(request.cookies.get(COOKIE, ""))
    result = web.HTTPSeeOther("/workspace")
    cookie(result, COOKIE, "", 0)
    return result


async def asset(request):
    name = request.match_info.get("file", "style.css")
    if name not in {
        "style.css",
        "app.mjs",
        "live.mjs",
        "mentions.mjs",
        "preview.mjs",
        "file-browser.mjs",
        "files.mjs",
        "thread.mjs",
    }:
        raise web.HTTPNotFound()
    response = web.FileResponse(request.app["assets"] / name)
    response.content_type = "text/css" if name.endswith(".css") else "text/javascript"
    return response


async def proxy(request):
    if request.headers.get("X-Belltower-Workspace") != "1":
        raise web.HTTPForbidden()
    subject = identity(request)["subject"]
    space = request.match_info["space"]
    store = request.app["store"]
    workspace_members = store.members(space, subject)
    path = request.match_info["tail"]
    method = request.method
    connection = request.app["connection"]
    roots = store.visible(space, subject)
    backend, token = await request.app["workers"].get(space)
    http = request.app["http"]
    auth = {"Authorization": "Bearer " + token}

    async def native_json(endpoint):
        async with http.get(
            backend + "/" + endpoint, headers=auth, allow_redirects=False
        ) as res:
            if res.status != 200:
                raise web.HTTPNotFound()
            return await res.json()

    if (method, path) == ("GET", "chats"):
        chats = (await native_json("chats"))["sessions"]
        return web.json_response(
            {"sessions": [s for s in chats if s["session_id"] in roots]}
        )
    body = None
    if (method, path) == ("POST", "sessions"):
        data = await request.json()
        if not isinstance(data, dict):
            raise web.HTTPBadRequest()
        readers = data.pop("audience", None)
        members = {r["subject"] for r in store.members(space, subject)}
        if readers is not None and (
            not isinstance(readers, list) or any(r not in members for r in readers)
        ):
            raise PermissionError()
        body = {
            k: data[k] for k in ("display_name", "objective", "model_id") if k in data
        }
        body.update(
            project_root="/workspace",
            connection_id=connection,
            approval_mode="prompt",
        )
        async with http.post(backend + "/sessions", headers=auth, json=body) as res:
            if res.status >= 300:
                return web.Response(
                    status=res.status,
                    body=await res.read(),
                    content_type="application/json",
                )
            new = await res.json()
        # Unregistered roots are always invisible, even if a create fails partway through.
        store.register_chat(space, new["session"]["session_id"], subject, readers)
        return web.json_response(new)
    catalog = f"models/connections/{connection}"
    if not (method == "GET" and path in ("connections", catalog, catalog + "/endpoints")):
        match = re.fullmatch(r"sessions/(" + ID + r")(?:/(.*))?", path)
        if not match:
            raise web.HTTPNotFound()
        session, action = match[1], match[2] or ""
        if action == "audience" and method == "GET":
            return web.json_response(
                {"readers": store.audience(space, session, subject)}
            )
        if not (
            (method == "GET" and GET.fullmatch(action))
            or (method == "POST" and POST.fullmatch(action))
        ):
            raise web.HTTPNotFound()
        workflow = None
        if session not in roots or (method == "POST" and action != "file"):
            workflow = (await native_json("sessions/" + session + "/workflow"))[
                "inspection"
            ]
            if workflow["root_session_id"] not in roots:
                raise PermissionError()
        if method == "POST" and action != "file":
            body = await request.json()
            if not isinstance(body, dict) or "execution" in body:
                raise web.HTTPBadRequest()
            root = workflow["root_session_id"]
            readers = store.audience(space, root, subject)
            request.app["workers"].set_participants(
                space, root, workspace_members if readers is None else readers
            )
            branches = {
                node["active_branch_id"]
                for node in workflow["nodes"]
                if node["session"]["session_id"] == session
            }
            for field in ("branch_id", "parent_branch_id"):
                if field in body and body[field] not in branches:
                    raise PermissionError()
            if action in ("chat", "spawn", "approval-mode"):
                body["participant"] = subject
            if action == "message":
                msg = body["message"]
                if (
                    msg["role"] != "User"
                    or not isinstance(msg["parts"], list)
                    or not all(
                        isinstance(p, dict)
                        and set(p) == {"Text"}
                        and isinstance(p["Text"], dict)
                        and isinstance(p["Text"].get("text"), str)
                        for p in msg["parts"]
                    )
                ):
                    raise web.HTTPBadRequest()
                msg["participant"] = subject
            if action == "approve":
                decision = body["decision"]
                if not isinstance(decision, dict) or list(decision) not in (
                    ["Approved"],
                    ["Denied"],
                ):
                    raise web.HTTPBadRequest()
                detail = next(iter(decision.values()))
                if not isinstance(detail, dict):
                    raise web.HTTPBadRequest()
                detail.update(
                    decided_by=subject, source={"kind": "human"}, scope="Once"
                )
                body["scope"] = "Once"
            if "connection_id" in body and body["connection_id"] not in (
                None,
                connection,
            ):
                raise web.HTTPBadRequest()
    for name in ("If-None-Match", "Last-Event-ID"):
        if name in request.headers:
            auth[name] = request.headers[name]
    args = {}
    if body is not None:
        args["json"] = body
    elif method == "POST":
        args["data"] = await request.read()
        auth["Content-Type"] = "application/octet-stream"
    async with http.request(
        method,
        backend + "/" + path,
        params=request.query,
        headers=auth,
        allow_redirects=False,
        **args,
    ) as res:
        if 300 <= res.status < 400 and res.status != 304:
            raise web.HTTPBadGateway()
        out = web.StreamResponse(
            status=res.status,
            headers={
                k: v
                for k, v in res.headers.items()
                if k.lower()
                in (
                    "content-type",
                    "content-disposition",
                    "x-workspace-file-size",
                    "etag",
                )
            },
        )
        await out.prepare(request)
        async for part in res.content.iter_any():
            await out.write(part)
        return out


async def viewer(request):
    account = request.app["store"].account(request.cookies.get(COOKIE, ""))
    if not account:
        return welcome(request)
    spaces = request.app["store"].workspaces(account["subject"])
    if not spaces:
        raise web.HTTPForbidden()
    if "space" not in request.query:
        raise web.HTTPFound(
            "/viewer/?" + urlencode({**request.query, "space": spaces[0]["id"]})
        )
    request.app["store"].members(request.query["space"], account["subject"])
    return web.FileResponse(request.app["viewer_assets"] / "index.html")


async def viewer_asset(request):
    name = request.match_info["file"]
    if name == "mentions.mjs":
        return await asset(request)
    files = {
        "app.css": "app.css",
        "app.js": "app.js",
        "submission.js": "submission.mjs",
        "timeline.js": "timeline.mjs",
        "tool-format.mjs": "tool-format.mjs",
    }
    if name not in files:
        raise web.HTTPNotFound()
    response = web.FileResponse(request.app["viewer_assets"] / files[name])
    response.content_type = "text/css" if name.endswith(".css") else "text/javascript"
    return response


async def viewer_upload(request):
    subject = identity(request)["subject"]
    space = request.query["space"]
    request.app["store"].members(space, subject)
    if request.method == "HEAD":
        return web.Response(status=204)
    if (
        request.headers.get("X-Bt-Viewer") != "1"
        or request.content_type != "application/octet-stream"
    ):
        raise web.HTTPUnsupportedMediaType()
    limit = 256 * 1024 * 1024
    if request.content_length is None or request.content_length > limit:
        raise web.HTTPRequestEntityTooLarge(
            max_size=limit, actual_size=request.content_length or 0
        )
    backend, token = await request.app["workers"].get(space)
    async with request.app["http"].post(
        backend + "/viewer/api/task",
        data=request.content.iter_chunked(65536),
        headers={
            "Authorization": "Bearer " + token,
            "Content-Type": "application/octet-stream",
            "X-Bt-Viewer": "1",
        },
        allow_redirects=False,
    ) as res:
        out = web.StreamResponse(
            status=res.status, headers={"Content-Type": "application/json"}
        )
        await out.prepare(request)
        async for chunk in res.content.iter_chunked(65536):
            await out.write(chunk)
        return out


async def health(request):
    return web.json_response({"status": "ok", "service": "belltower-hosted"})


def application(store, resources, *, origin, issuer, initial_owner, connection):
    app = web.Application(middlewares=[guard], client_max_size=32 * 1024 * 1024)
    app.update(
        store=store,
        origin=origin,
        issuer=issuer,
        initial_owner=initial_owner,
        connection=connection,
        assets=REPO / "crates/bt-web/src/workspace",
        viewer_assets=REPO / "crates/bt-recorder/src/web",
        flows={},
    )
    app.cleanup_ctx.extend([resources, profile_refreshes])
    app.on_response_prepare.append(headers)
    app.add_routes(
        [
            web.get("/", home),
            web.get("/workspace", home),
            web.get("/health", health),
            web.get("/workspace.css", asset),
            web.get("/workspace/{file}", asset),
            web.get("/auth/start", login),
            web.get("/auth/callback", callback),
            web.post("/auth/logout", logout),
            web.get("/join/{token}", join),
            web.post("/join/{token}", join),
            web.get("/api/workspace", workspace),
            web.post("/api/spaces", spaces),
            web.post("/api/spaces/{space}/invite", invite),
            web.get("/viewer/", viewer),
            web.head("/viewer/api/task", viewer_upload),
            web.post("/viewer/api/task", viewer_upload),
            web.get("/viewer/{file}", viewer_asset),
            web.get("/w/{space}/{tail:.*}", proxy),
            web.post("/w/{space}/{tail:.*}", proxy),
        ]
    )
    return app


def https_origin(value):
    url = urlsplit(value)
    if (
        url.scheme != "https"
        or not url.hostname
        or url.username is not None
        or url.password is not None
        or url.path not in ("", "/")
        or url.query
        or url.fragment
    ):
        raise ValueError("Expected an HTTPS origin.")
    return "https://" + url.netloc


if __name__ == "__main__":
    os.umask(0o077)
    state = Path(os.environ["BT_HOST_STATE"]).resolve()
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    owner = os.environ["BT_INITIAL_OWNER"]
    if not re.fullmatch(ORCID, owner):
        raise ValueError("BT_INITIAL_OWNER must be an ORCID iD.")
    connection = os.environ.get("BT_CONNECTION", "local")
    image = os.environ.get("BT_WORKER_IMAGE", "belltower-workspace")
    server = Path(
        os.environ.get("BT_SERVER_BIN", REPO / "target/debug/bt-server")
    ).resolve()

    async def resources(app):
        async with ClientSession(
            cookie_jar=DummyCookieJar(),
            timeout=ClientTimeout(total=None, sock_connect=10),
        ) as client:
            app["http"] = client
            app["workers"] = Workers(
                state, client, server=server, image=image, connection=connection
            )
            try:
                yield
            finally:
                await app["workers"].close()

    app = application(
        Store(state / "access.sqlite"),
        resources,
        origin=https_origin(os.environ["BT_PUBLIC_ORIGIN"]),
        issuer=https_origin(os.environ["BT_AUTHORLINK_ISSUER"]),
        initial_owner=owner,
        connection=connection,
    )
    web.run_app(
        app,
        host="127.0.0.1",
        port=int(os.environ.get("BT_PORT", "7401")),
        access_log=None,
    )
