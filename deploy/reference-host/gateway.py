"""ORCID-authenticated entry point to isolated native Belltower workspaces."""

import asyncio
import hmac
import html
import json
import logging
import os
import re
import secrets
import sqlite3
import time
import uuid
import weakref
from contextlib import nullcontext
from functools import partial
from pathlib import Path
from urllib.parse import unquote, urlencode
from aiohttp import ClientError, ClientSession, ClientTimeout, DummyCookieJar, web
from identity import AuthorLink, Orcid, clean_name
from site_config import CALLBACK, ORCID_ID, ORCID_SITES, https_origin, load_site, provider_environment
from store import JournalNeedsRecovery, Store, digest
from workers import REPO, Workers, WorkspaceStartError

COOKIE = "__Host-bt-user"
FLOW = "__Host-bt-login"
ID = r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}"
# Keep one closed list of operations. A matching path grants nothing until
# the caller has access to the target and the operation is allowed there.
CHAT_READ = r"chat/(?:history|window|search|events/" + ID + ")"
COMMON_READ = re.compile(r"events/stream|" + CHAT_READ)
CHAT_INFO = {"location", "usage", "task-usage", "workflow", "reasoning", "approval-mode"}
ARCHIVE_READ = re.compile(r"task\.bttrace|images/sha256:[0-9a-f]{64}")
MEMBER_READ = re.compile(r"approvals|subagents/stream|branches/" + ID + "/turns/" + ID + "/raw_chunks/page")
PROJECT_WRITE = re.compile(r"name|file|terminal(?:/" + ID + ")?")
AGENT_WRITE = re.compile(r"message|spawn|cancel|approve|approval-mode|reasoning|budget|answer|queue/" + ID + "/dispatch")


def allows_session_operation(method, action, *, restricted, direct, archive, people_only, invitation):
    if method == "GET":
        if COMMON_READ.fullmatch(action):
            return True
        if direct:
            return not restricted and bool(ARCHIVE_READ.fullmatch(action))
        if action in CHAT_INFO:
            return True
        if action in ("directory", "file"):
            return not restricted or invitation.get("guest_files", False)
        return not restricted and bool(MEMBER_READ.fullmatch(action) or ARCHIVE_READ.fullmatch(action))
    if method != "POST" or archive:
        return False
    if action == "chat":
        return True
    if direct:
        return False
    if restricted:
        return action == "message" and invitation.get("guest_agent", False)
    # An empty suffix is POST /sessions/{id}, which edits the model settings.
    return bool(PROJECT_WRITE.fullmatch(action)) or (
        not people_only and (action == "" or bool(AGENT_WRITE.fullmatch(action))))


def page(title, body):
    return web.Response(
        text=f"""<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Belltower</title><link rel="stylesheet" href="/workspace.css"><link rel="icon" type="image/svg+xml" sizes="16x16" href="/workspace/sather/Sather-16.svg"><script type="module" src="/workspace/sather/clock.mjs"></script><main class="hosting-entry"><img src="/workspace/sather/Sather-64.svg" width="64" height="64" alt="" data-sather-clock><strong>Belltower</strong><h1>{html.escape(title)}</h1>{body}</main></html>""",
        content_type="text/html",
    )


def cookie(response, name, value, age):
    response.set_cookie(
        name, value, max_age=age, httponly=True, secure=True, samesite="Lax", path="/"
    )


def account_for(request):
    return request.get("device_account") or request.app["store"].account(request.cookies.get(COOKIE, ""))


def available_spaces(request, account):
    rows = request.app["store"].workspaces(account["subject"], shared_only="device_account" not in request)
    private = getattr(request.app["workers"], "host_folders", None)
    return [row for row in rows if row["id"] != private or account["subject"] == request.app["initial_owner"]]


def identity(request):
    account = account_for(request)
    if not account:
        raise web.HTTPUnauthorized(text="Sign in with ORCID.")
    expected = request.headers.get("X-Belltower-Participant")
    if expected is not None and unquote(expected) != account["subject"]:
        raise web.HTTPUnauthorized(text="The signed-in account changed. Reload the chat.")
    return dict(account)


@web.middleware
async def guard(request, handler):
    if (
        request.method == "POST"
        and request.headers.get("Origin") != request.get("device_origin", request.app["origin"])
    ):
        raise web.HTTPForbidden()
    space = request.match_info.get("space") or request.query.get("space")
    try:
        if space and "device_account" not in request and not request.app["store"].shared(space):
            raise web.HTTPNotFound()
        if space and space == getattr(request.app["workers"], "host_folders", None):
            if identity(request)["subject"] != request.app["initial_owner"]:
                raise web.HTTPNotFound()
        return await handler(request)
    except PermissionError:
        raise web.HTTPNotFound()
    except WorkspaceStartError as error:
        logging.getLogger(__name__).warning("Workspace startup failed", exc_info=True)
        raise web.HTTPServiceUnavailable(text="The host is online, but the chat service could not start. "
            "Ask the host operator to check the controller log, then retry.") from error
    except (ValueError, KeyError, TypeError):
        raise web.HTTPBadRequest(text="Invalid request.")
    except sqlite3.OperationalError as error:
        if ((getattr(error, "sqlite_errorcode", 0) or 0) & 255) not in {
            sqlite3.SQLITE_FULL, sqlite3.SQLITE_IOERR, sqlite3.SQLITE_CANTOPEN,
            sqlite3.SQLITE_READONLY, sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED,
        }:
            raise
        logging.getLogger(__name__).warning("Workspace storage error: %s", error)
        raise web.HTTPServiceUnavailable(text="Host storage is unavailable.") from error
    except (asyncio.TimeoutError, OSError, RuntimeError, ClientError):
        raise web.HTTPServiceUnavailable(text="Host temporarily unavailable.")


async def headers(request, response):
    response.headers.update(
        {
            "Cache-Control": "no-store",
            "X-Content-Type-Options": "nosniff",
            "Referrer-Policy": "strict-origin",
            "Content-Security-Policy": "default-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'; img-src 'self' blob: data:; frame-src blob:; media-src blob:",
        }
    )
    if request.path in {"/", "/workspace"} and response.content_type == "text/html":
        # The terminal renderer measures its cells and inserts its own CSS rules.
        response.headers["Content-Security-Policy"] += "; style-src 'self' 'unsafe-inline'"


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
    result = web.HTTPFound(
        request.app["signin"].authorize(request.app["origin"], state, verifier)
    )
    cookie(result, FLOW, binding, 600)
    raise result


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
    if request.query.get("error") == "access_denied":
        result = page("Sign-in cancelled", '<a href="/workspace">Return to Belltower</a>')
        cookie(result, FLOW, "", 0)
        return result
    if "error" in request.query:
        raise web.HTTPUnauthorized(text="Sign-in could not be confirmed. Try again.")
    subject, name = await request.app["signin"].identify(
        request.app["http"], request.app["origin"], request.query, flow[2]
    )
    if not isinstance(subject, str) or not re.fullmatch(ORCID_ID, subject):
        raise web.HTTPUnauthorized()
    name = clean_name(name) or subject
    token = request.app["store"].login(
        subject, name, initial_owner=request.app["initial_owner"]
    )
    revoke_login(request)
    result = web.HTTPSeeOther(flow[3])
    cookie(result, COOKIE, token, 43200)
    cookie(result, FLOW, "", 0)
    raise result


def welcome(request):
    href = "/auth/start?" + urlencode({"next": request.rel_url.path_qs})
    return page(
        "New isolated folder",
        f'<a class="control" href="{html.escape(href)}">{request.app["signin"].label}</a>',
    )


def isolated(workers, space, root=None):
    if space == getattr(workers, "host_folders", None):
        return False
    return space != getattr(workers, "personal", None) or workers.project(space, root) == "/workspace"


def chat_invitation_access(workers, space, root, people_only):
    files = isolated(workers, space, root)
    return {"guest_files": files, "guest_agent": files and not people_only}


def restricted_workspace(workers, space, subject, owner, chat_only):
    return chat_only or (
        space is not None and space == getattr(workers, "personal", None) and subject != owner
    )


async def invitation_details(request, info):
    info["accepted"] = info.pop("recipient") is not None
    operator = request.app["store"].host_owner(request.app["initial_owner"])
    if operator and info["owner"] != operator["name"]:
        info["inviter"] = info["owner"]
        info["owner"] = operator["name"]
    info["host"] = os.environ.get("BELLTOWER_HOST_NAME") or info["owner"]
    space, root = info["space"], info["task"]
    workers = request.app["workers"]
    info["messages_only"] = space == getattr(workers, "personal", None)
    if root:
        if info["messages_only"]:
            backend, key = await workers.get(space)
            async with request.app["http"].get(backend + "/chats", allow_redirects=False,
                    headers={"Authorization": "Bearer " + key}) as response:
                response.raise_for_status()
                sessions = (await response.json())["sessions"]
        else:
            try:
                sessions = await asyncio.to_thread(workers.conversation_rows, space)
            except JournalNeedsRecovery:
                # A link preview cannot authorize starting this host.
                sessions = []
        info["people_only"] = root in request.app["store"].human_chats(space)
        info.update(chat_invitation_access(workers, space, root, info["people_only"]))
        info["title"] = next((s.get("display_name") for s in sessions if s["session_id"] == root), None)
    return info


async def preview_invitation(request):
    data = await request.json()
    if not isinstance(data, dict) or not isinstance(data.get("token"), str):
        raise web.HTTPBadRequest()
    info = request.app["store"].invitation(data["token"], identity(request)["subject"])
    return web.json_response(await invitation_details(request, info))


def joined_location(space, task):
    return "/workspace?" + urlencode({"space": space, **({"task": task} if task else {})})


async def join(request):
    if not request.app["store"].account(request.cookies.get(COOKIE, "")):
        return welcome(request)
    store = request.app["store"]
    subject, token = identity(request)["subject"], request.match_info["token"]
    invitation = store.invitation(token, subject)
    # A lost redirect must not repeat the grant or depend on a running worker.
    if invitation["recipient"] == subject:
        raise web.HTTPSeeOther(joined_location(invitation["space"], invitation["task"]))
    if request.method == "GET":
        info = await invitation_details(request, invitation)
        title = info.get("title") or ("Chat" if info["task"] else info["name"])
        scope = ("Chat, browse and download files, or ask @agent to run tools." if info.get("guest_agent") else
                 "Chat and browse or download files in this folder." if info.get("guest_files") else
                 "Read and message in this chat only." if info["task"] else
                 "Join shared chats and create conversations." if info["messages_only"] else
                 "Includes shared chats, tools and all files in this folder.")
        return page("Join " + title,
            f'<p>Hosted by {html.escape(info["owner"])}. {scope}</p>'
            '<form method="post"><button class="control">Accept invitation</button></form>')
    space, task = store.join(token, subject)
    for (project, root), changed in list(request.app["audience_changes"].items()):
        if project == space and (not task or root == task):
            changed.set()
    raise web.HTTPSeeOther(joined_location(space, task))


async def home(request):
    store = request.app["store"]
    account = account_for(request)
    if not account:
        return welcome(request)
    if not available_spaces(request, account):
        if "device_account" in request:
            return page("On this Mac", "<p>Choose New isolated folder under Hosts in Belltower.</p>")
        if store.can_create(account["subject"]):
            return page("New isolated folder", '<form method="post" action="/api/spaces"><label>Folder name (optional) <input maxlength="80" name="name"></label> <button class="control">Create isolated folder</button></form>')
        return page(
            "Invitation needed",
            "<p>Ask the host owner for an invitation link, then open it while signed in.</p>",
        )
    return web.FileResponse(request.app["assets"] / "index.html")


async def workspace(request):
    account = identity(request)
    spaces = available_spaces(request, account)
    device = request.app.get("desktop")
    local = "device_account" in request
    if not spaces and not local:
        raise PermissionError()
    space = request.query.get("space") or (spaces[0]["id"] if spaces else None)
    if space and not any(row["id"] == space for row in spaces):
        raise PermissionError()
    store = request.app["store"]
    members = store.directory(space, account["subject"]) if space else []
    # A warm client can verify one known destination without transferring the
    # entire chat list. Never distinguish a private ID from an unknown one.
    task = request.query.get("task")
    visible_task = task if task and space and store.can_view(space, account["subject"], task) else None
    if refresh := getattr(request.app["signin"], "refresh_names", None):
        refresh(request.app["http"], request.app["store"], members)
    workers = request.app["workers"]
    native = getattr(workers, "personal", None)
    owner_space = getattr(workers, "host_folders", None)
    host_files = bool(space and space == owner_space)
    for row in spaces:
        if row["id"] == owner_space:
            row["host_folders"] = True
            row["sharing"] = False
        if row["id"] == native:
            row["native"] = True
            row["isolated"] = workers.project(native) == "/workspace"
            row["name"] = os.environ.get("BELLTOWER_HOST_NAME") or "Connected host"
    personal = space and space == native
    chat_only = any(row["id"] == space and row["chat_only"] for row in spaces)
    text_only = restricted_workspace(workers, space, account["subject"], request.app["initial_owner"], chat_only)
    model_only = bool(personal and workers.project(space) == "/no-files")
    return web.json_response(
        {
            "live": True,
            "model_only": model_only,
            "sandbox": isolated(workers, space),
            "host_folders": host_files,
            "project_root": workers.project(space) if (personal or host_files) and not text_only else "/workspace",
            "hosted": {
                "connection_id": workers.configured_connection() if hasattr(workers, "configured_connection") else request.app["connection"],
                "project_folders": not text_only and not model_only,
                "manage_storage": account["subject"] == request.app["initial_owner"] and not text_only and isolated(workers, space),
                "host_name": os.environ.get("BELLTOWER_HOST_NAME"),
                "host_owner": store.host_owner(request.app["initial_owner"]),
                "can_create": local or request.app["store"].can_create(account["subject"]),
                "text_only": text_only,
                "chat_only": chat_only,
                "reasoning_levels": True,
                **({"device": True, "public_route": device.route} if local else {}),
                "account": {
                    **account,
                    **({"orcid": device.owner} if device and device.owner and
                       account["subject"] == device.subject else {}),
                    "can_manage_provider_keys": account["subject"] == request.app["initial_owner"],
                },
                "spaces": spaces,
                "space": space,
                **({"visible_task": visible_task} if visible_task else {}),
                "members": members,
            },
        }
    )


async def run_credential_command(launcher, state, args, key):
    proc = await asyncio.create_subprocess_exec(
        str(launcher), "credentials", *args, env=provider_environment(state),
        stdin=asyncio.subprocess.PIPE if key is not None else asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL,
    )
    try:
        output, _ = await asyncio.wait_for(proc.communicate(key), timeout=60)
    finally:
        if proc.returncode is None:
            proc.kill()
            await proc.wait()
    if proc.returncode:
        if output.strip() == b'{"error":"scope_changed"}':
            raise web.HTTPConflict(text="The provider or its access changed. Reopen API keys to review it.")
        if args[0] == "list":
            raise web.HTTPServiceUnavailable(text="Could not read provider key status.")
        message = "Provider key test failed." if args[0] == "test" else "Could not update this provider key."
        raise web.HTTPBadRequest(text=message)
    # Only the native command's public credential fields belong in an HTTP response.
    fields = ("kind", "id", "label", "configured", "writable", "stored", "source")

    def row(value):
        public = {field: value[field] for field in fields}
        if value.get("custom") is True:
            public["custom"] = True
        if value.get("gateway") is True:
            public["gateway"] = True
        if "scope" in value:
            public["scope"] = value["scope"]
        target = value.get("account_target")
        if target:
            public["account_target"] = {f: target[f] for f in ("kind", "id", "provider", "endpoint")}
        public["account_available"]=value.get("account_available") is True
        if value.get("account"):
            public["account"] = value["account"]
        return public

    try:
        data = json.loads(output)
        if args[0] == "custom" and "models" in data:
            models = data["models"]
            if not isinstance(models, list) or not all(isinstance(m, str) for m in models):
                raise ValueError()
            return {"models": models}
        if args[0] == "list":
            result = {"credentials": [row(value) for value in data["credentials"]]}
            if "custom_scope" in data:
                result["custom_scope"] = data["custom_scope"]
            return result
        result = {"credential": row(data["credential"])}
        if args[0] == "test":
            if data["tested"] is not True:
                raise ValueError()
            result["tested"] = True
        return result
    except (KeyError, TypeError, ValueError):
        raise web.HTTPServiceUnavailable(text="Provider key status is unavailable.") from None


async def admin_credentials(request):
    account = identity(request)
    if account["subject"] != request.app["initial_owner"]:
        raise web.HTTPNotFound()
    if (request.headers.get("X-Belltower-Workspace") != "1"
            or request.headers.get("Origin", request.get("device_origin", request.app["origin"]))
            != request.get("device_origin", request.app["origin"])):
        raise web.HTTPForbidden()
    key = None
    args = ["list"]
    if request.method == "POST":
        if request.content_type != "application/json":
            raise web.HTTPUnsupportedMediaType()
        # Cap the decoded JSON, including streamed requests without a Content-Length.
        try:
            body = json.loads(await request.clone(client_max_size=64 * 1024).read())
        except (ValueError, RecursionError):
            raise web.HTTPBadRequest(text="Invalid request.") from None
        if not isinstance(body, dict):
            raise web.HTTPBadRequest(text="Invalid request.")
        if not request.match_info.get("kind"):
            # Custom endpoint details and the key are private stdin, never argv.
            if set(body) - {"key", "default_model"} != {"target", "action", "if_scope"}:
                raise web.HTTPBadRequest(text="Invalid custom provider.")
            identity(request)
            result = await request.app["credential_command"](["custom"], json.dumps(body).encode())
            identity(request)
            return web.json_response(result)
        kind, id_, action = (request.match_info[name] for name in ("kind", "id", "action"))
        if id_.startswith("-") or any(ord(c) < 32 or c == "/" for c in id_):
            raise web.HTTPBadRequest()
        args = [action, kind, id_]
        if "if_scope" in body:
            scope = body.pop("if_scope")
            if not isinstance(scope, str) or not re.fullmatch(r"[0-9a-f]{64}", scope):
                raise web.HTTPBadRequest(text="Invalid provider scope.")
            args += ["--if-scope", scope]
        if action == "set":
            if set(body) != {"key"} or not isinstance(body["key"], str):
                raise web.HTTPBadRequest(text="Enter a provider key.")
            key = body["key"].encode()
            if not 1 <= len(key) <= 8192 or not key.strip() or any(c < 32 or c == 127 for c in key):
                raise web.HTTPBadRequest(text="Invalid provider key.")
        elif body != {}:
            raise web.HTTPBadRequest(text="Invalid request.")
        # The login can expire or be revoked while a request body is arriving.
        identity(request)
    result = await request.app["credential_command"](args, key)
    identity(request)
    return web.json_response(result)


async def spaces(request):
    store = request.app["store"]
    local = "device_account" in request

    def authorize(expected=None):
        account = identity(request)
        if expected is not None and account["subject"] != expected:
            raise web.HTTPUnauthorized()
        if not local and not store.can_create(account["subject"]):
            raise PermissionError()
        if request.app.get("desktop") and not local and not available_spaces(request, account):
            raise PermissionError()
        with store.connect() as db:
            n = db.execute("SELECT COUNT(*) FROM workspaces").fetchone()[0]
        if n >= int(os.environ.get("BT_WORKSPACE_LIMIT", "12")):
            raise web.HTTPConflict(text="Folder limit reached.")
        return account["subject"]

    user = authorize()
    form = request.content_type == "application/x-www-form-urlencoded"
    if form:
        name = (await request.post())["name"].strip() or "Shared"
    else:
        name = (await request.json())["name"]
    name = store.workspace_name(name)
    # Both body transfer and engine setup can outlive the login, grant or last free slot.
    authorize(user)
    workers = request.app["workers"]
    if hasattr(workers, "check_containers"):
        await asyncio.to_thread(workers.check_containers)
        authorize(user)
    space = store.create(user, name, local=local)
    workers.prepare(space)
    if form:
        raise web.HTTPSeeOther("/workspace?space=" + space)
    return web.json_response({"id": space})


def disconnect(app, space, root=None):
    for task, (sid, chat, _) in list(app["workspace_requests"].items()):
        if sid == space and (root is None or chat == root):
            task.cancel()


async def rename_space(request):
    body = await request.json()
    request.app["store"].rename(request.match_info["space"], identity(request)["subject"], body["name"])
    return web.json_response({})


async def remove_space(request):
    space, subject = request.match_info["space"], identity(request)["subject"]
    store = request.app["store"]
    if space == getattr(request.app["workers"], "personal", None):
        raise web.HTTPConflict(text="The native host cannot be deleted.")
    store.delete_space(space, subject)
    disconnect(request.app, space)
    if space in store.pending_removals():
        await request.app["workers"].remove(space)
        store.finish_removal(space)
    return web.json_response({"deleted": True})


async def clean_pending_removals(app):
    for space in app["store"].pending_removals():
        try:
            await app["workers"].remove(space)
            app["store"].finish_removal(space)
        except (RuntimeError, OSError, asyncio.TimeoutError, web.HTTPServiceUnavailable, web.HTTPConflict):
            # The Linux host may still be reconnecting to the engine that owns this volume.
            continue


async def resume_removals(app):
    async def clean():
        while True:
            await clean_pending_removals(app)
            await asyncio.sleep(60)
    job = asyncio.create_task(clean())
    try:
        yield
    finally:
        job.cancel()
        await asyncio.gather(job, return_exceptions=True)


async def remove_chat(request):
    app, store = request.app, request.app["store"]
    space, root = request.match_info["space"], request.match_info["chat"]
    subject = identity(request)["subject"]
    if not store.can_delete_chat(space, root, subject):
        raise PermissionError()
    key = space, root
    if key in app["deleting_chats"] or any(
        sid == space and chat in (None, root) and method == "POST"
        for sid, chat, method in app["workspace_requests"].values()
    ):
        raise web.HTTPConflict(text="A chat request is in progress. Try again shortly.")
    app["deleting_chats"].add(key)
    try:
        url, token = await app["workers"].get(space)
        async with app["http"].get(url + "/sessions/" + root + "/workflow",
                                   headers={"Authorization": "Bearer " + token}) as response:
            response.raise_for_status()
            nodes = (await response.json())["inspection"]["nodes"]
        if any(node["runtime_state"] not in ("Idle", "WaitingOnInput", "WaitingOnApproval") for node in nodes):
            raise web.HTTPConflict(text="Stop the active turn in this chat or its subagent before deleting.")
        store.delete_chat(space, root, subject)
        disconnect(app, space, root)
        return web.json_response({"deleted": True})
    finally:
        app["deleting_chats"].discard(key)


async def invite(request):
    if "device_account" in request:
        raise web.HTTPForbidden(text="Sign in to OpenSci to create an invitation.")
    space = request.match_info["space"]
    token = request.app["store"].invite(space, identity(request)["subject"], root=request.match_info.get("chat"))
    return web.json_response({"url": request.app["invite_url"](space, token)})


def revoke_login(request):
    login_cookie = request.cookies.get(COOKIE)
    if not login_cookie:
        return
    request.app["store"].logout(login_cookie)
    for close in list(request.app["login_streams"].get(digest(login_cookie), ())):
        close()


async def logout(request):
    revoke_login(request)
    result = web.HTTPSeeOther("/workspace")
    cookie(result, COOKIE, "", 0)
    return result


async def sather(request):
    name = request.match_info["file"]
    response = web.FileResponse(request.app["assets"] / "sather" / name)
    response.content_type = "image/svg+xml" if name.endswith(".svg") else "text/javascript"
    return response


async def asset(request):
    name = request.match_info.get("file", "style.css")
    if not re.fullmatch(r"[A-Za-z0-9-]+\.(?:mjs|css)", name):
        raise web.HTTPNotFound()
    path = request.app["assets"] / name
    if not path.is_file() or path.is_symlink():
        raise web.HTTPNotFound()
    response = web.FileResponse(path)
    response.content_type = "text/css" if name.endswith(".css") else "text/javascript"
    return response


async def proxy(request):
    task = asyncio.current_task()
    registry = request.app["workspace_requests"]
    registry[task] = request.match_info["space"], None, request.method
    login_cookie = request.cookies.get(COOKIE)
    timer = None
    streams = request.app["login_streams"]
    def close_stream():
        if request.transport:
            request.transport.close()
        task.cancel()
    try:
        path = request.match_info["tail"]
        if login_cookie and (request.method == "GET" or path.endswith("/terminal")):
            expiry = request.app["store"].login_expiry(login_cookie)
            if expiry is None or expiry <= time.time():
                raise web.HTTPUnauthorized()
            key = digest(login_cookie)
            streams.setdefault(key, set()).add(close_stream)
            timer = asyncio.get_running_loop().call_later(expiry - time.time(), close_stream)
        workers = request.app["workers"]
        if request.match_info["space"] in (getattr(workers, "personal", None), getattr(workers, "host_folders", None)) and path in ("sessions", "direct", "chats"):
            async with workers.catalog_lock:
                return await proxy_workspace(request)
        return await proxy_workspace(request)
    finally:
        registry.pop(task, None)
        if timer:
            timer.cancel()
            streams[key].discard(close_stream)
            if not streams[key]:
                del streams[key]


def directory_rows(sessions):
    return [dict(session_id=s["session_id"], display_name=s.get("display_name"),
                 empty=bool(s.get("empty")),
                 updated_at=s.get("updated_at"), folder=Path(s.get("project_root") or "").name)
            for s in sessions]


async def chat_listing(request, space, sessions, *, activity, incoming=None, agent_replies=None):
    subject = identity(request)["subject"]
    store = request.app["store"]
    peers = store.direct_peers(space, subject) if activity else {}
    messages = []
    if peers:
        # A busy message journal must not block streams for other users.
        workers = request.app["workers"]
        try:
            messages = await asyncio.to_thread(workers.message_activity, peers, subject)
        except JournalNeedsRecovery:
            # Only the fileless controller may recover its own previous WAL.
            identity(request)
            await workers.messages()
            messages = await asyncio.to_thread(workers.message_activity, peers, subject)
        identity(request)
        peers = store.direct_peers(space, subject)
    members = store.directory(space, subject)
    roots = store.visible(space, subject)
    humans = store.human_chats(space)
    counts = store.chat_sizes(space)
    # A linked execution is searchable evidence, not a second conversation.
    # Once explicitly shared it is an ordinary hosted chat in its own right.
    linked = {root for root in store.account_tasks(space) if counts.get(root) == 1}
    workers = request.app["workers"]
    restricted = restricted_workspace(workers, space, subject, request.app["initial_owner"], not members)
    invited = store.invited_chats(space, subject) if restricted else set()
    rows = []
    for session in sessions:
        root = session["session_id"]
        if root not in roots:
            continue
        row = dict(session, people_only=root in humans, human_count=counts[root])
        if root in linked:
            row["account_task"] = True
        if root in invited:
            row.update(chat_invitation_access(workers, space, root, row["people_only"]))
        rows.append(row)
    result = {"sessions": rows}
    if not members:
        for row in result["sessions"]:
            row.pop("folder", None)
            row.pop("project_root", None)
    if activity:
        result["members"] = members
        result["direct_updated"] = {
            peers[s["session_id"]]: s["updated_at"] for s in sessions
            if s["session_id"] in peers and s.get("updated_at") and not s.get("empty")
        }
        result["direct_incoming"] = {}
        for root, updated, seq in messages:
            if root not in peers:
                continue
            result["direct_updated"][peers[root]] = updated
            if seq is not None:
                result["direct_incoming"][peers[root]] = seq
        if incoming is not None:
            result["incoming"] = {root: seq for root, seq in incoming.items() if root in roots and root not in linked}
            if agent_replies is not None:
                result["agent_replies"] = {
                    root: seq for root, seq in result["incoming"].items()
                    if root not in humans and agent_replies.get(root) == seq
                }
    return result


async def chat_audience(request, space, session, subject):
    """Watch access metadata without starting a controller or opening its journal."""
    store = request.app["store"]

    def snapshot():
        if identity(request)["subject"] != subject:
            raise PermissionError()
        readers = store.audience(space, session, subject)
        members = store.members(space, subject) if readers is None else readers
        return {"readers": readers, "members": members if readers is None else None,
                "revision": digest(json.dumps([readers is None, members])),
                "can_delete": store.can_delete_chat(space, session, subject)}

    # Subscribe before yielding. The revision also closes the gap between
    # requests, and lets a reconnect pick up a join missed while offline.
    current = snapshot()
    if request.query.get("after") == current["revision"]:
        watches = request.app["audience_changes"]
        key = (space, session)
        event = watches.setdefault(key, asyncio.Event())
        try:
            await asyncio.wait_for(event.wait(), timeout=20)
        except asyncio.TimeoutError:
            pass
        if event.is_set() and watches.get(key) is event:
            del watches[key]
        current = snapshot()
    return web.json_response(current)


async def proxy_workspace(request):
    if request.headers.get("X-Belltower-Workspace") != "1":
        raise web.HTTPForbidden()
    subject = identity(request)["subject"]
    space = request.match_info["space"]
    store = request.app["store"]
    chat_only = not store.directory(space, subject)
    path = request.match_info["tail"]
    # Check only the requested destination. The chat list reads the full set
    # after reading the worker. Other requests don't need that list at all.
    target = re.fullmatch(r"sessions/(" + ID + r")(?:/(.*))?", path)
    visible = target and store.can_view(space, subject, target[1])
    method = request.method
    workers = request.app["workers"]
    host_files = space == getattr(workers, "host_folders", None)
    if host_files and (subject != request.app["initial_owner"] or path == "direct"):
        raise web.HTTPForbidden(text="Host folders are private to the host owner.")
    personal = host_files or space == getattr(workers, "personal", None)
    if path == "storage" and (method not in ("GET", "POST") or chat_only
                              or subject != request.app["initial_owner"] or not isolated(workers, space)):
        raise web.HTTPForbidden()
    text_only = restricted_workspace(workers, space, subject, request.app["initial_owner"], chat_only)
    if text_only and not target and (method, path) != ("GET", "chats") and not (
            not chat_only and method == "POST" and path in ("sessions", "direct")):
        raise web.HTTPForbidden(text="This invitation does not grant that access.")
    if chat_only and target and not visible:
        raise web.HTTPNotFound()

    def reauthorize():
        if identity(request)["subject"] != subject:
            raise web.HTTPUnauthorized()
        if "device_account" not in request and not store.shared(space):
            raise web.HTTPNotFound()
        members = store.directory(space, subject)
        # An operation admitted as a member cannot continue as a guest.
        if not members and not chat_only:
            raise PermissionError()
        return members

    if method == "GET" and (watch := re.fullmatch(r"sessions/(" + ID + r")/audience", path)):
        return await chat_audience(request, space, watch[1], subject)
    directory = method == "GET" and path == "chats" and request.query.get("view") == "directory"
    if directory and not personal:
        try:
            sessions = await asyncio.to_thread(workers.conversation_rows, space)
        except JournalNeedsRecovery:
            # Use the authorized controller path below for a one-time conversion.
            reauthorize()
        else:
            return web.json_response(await chat_listing(request, space, directory_rows(sessions), activity=True))
    # The space in the URL is proof of membership, not the location of a DM.
    # Decide before touching the folder's engine, provider config or controller.
    opening = (method, path) == ("POST", "direct")
    direct = store.direct_readers(space, target[1], subject) if target and not visible else []
    messaging = opening or (target and not visible and store.host_direct(target[1]))
    if opening:
        fields = await request.json()
        peer = fields["peer"]
        include_window = fields.get("window") is True
        root = store.direct_root(space, subject, peer)
    elif messaging and not direct:
        raise web.HTTPNotFound()

    def authorize_operation(root, *, authorized_root):
        invite = {}
        # Never reveal whether another user's private chat is people-only.
        human = authorized_root and method == "POST" and not direct and store.people_only(space, root)
        if text_only and visible and root == target[1] and store.invited_chats(space, subject, root):
            invite = chat_invitation_access(workers, space, root, human)
        if not allows_session_operation(method, target[2] or "", restricted=text_only, direct=bool(direct),
                                       archive=bool(direct) and not messaging, people_only=human, invitation=invite):
            if direct or not (text_only or (human and method == "POST")):
                raise web.HTTPNotFound()
            raise web.HTTPForbidden(text="This invitation does not grant that access." if text_only
                                    else "This is a people-only chat.")

    if target:
        authorize_operation(target[1], authorized_root=visible)
    if messaging:
        try:
            backend, token = await workers.messages()
        except WorkspaceStartError as error:
            raise web.HTTPServiceUnavailable(text="The host could not open its message journal.") from error
        connection = "local"
    else:
        connection = workers.configured_connection() if hasattr(workers, "configured_connection") else request.app["connection"]
        project_base = workers.project(space) if personal else "/workspace"
        backend, token = await workers.get(space)
    http = request.app["http"]
    reauthorize()
    auth = {"Authorization": "Bearer " + token, "X-Belltower-Actor": subject}

    async def create_reserved(root, body):
        reauthorize()
        async with http.put(backend + "/sessions/" + root, headers=auth, json=body,
                            allow_redirects=False) as res:
            if res.status >= 300:
                if 400 <= res.status < 600:
                    return web.Response(status=res.status, body=await res.read(), content_type="application/json")
                raise web.HTTPBadGateway()
            created = await res.json()
        reauthorize()
        if created["session"]["session_id"] != root:
            raise web.HTTPBadGateway(text="Controller returned a different chat.")
        return created

    async def native_json(endpoint):
        async with http.get(
            backend + "/" + endpoint, headers=auth, allow_redirects=False
        ) as res:
            if res.status != 200:
                raise web.HTTPNotFound()
            return await res.json()

    owner = subject == request.app["initial_owner"]

    def selected_connection(value):
        if value is None or value == connection:
            return connection
        # An owner may select one of the controller's registered providers.
        # The runtime still checks membership in its (possibly pinned) catalog.
        if (not owner or not isinstance(value, str)
                or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", value)):
            raise web.HTTPBadRequest(text="Choose a provider available on this host.")
        return value

    if (method, path) == ("GET", "connections") and not owner:
        # Only the host owner should see private provider names and addresses.
        data = await native_json("connections")
        identity(request)
        return web.json_response({
            "default_connection": connection,
            "connections": [c for c in data["connections"] if c["id"] == connection],
        })

    if path == "storage":
        body = await request.json() if method == "POST" else None
        reauthorize()
        async with http.request(method, backend + "/storage", headers=auth, json=body,
                                allow_redirects=False) as response:
            data = await response.read()
            identity(request)
            return web.Response(status=response.status, body=data, content_type="application/json")
    if (method, path) == ("GET", "projects"):
        query = urlencode({k: request.query.get(k, "") for k in ("path", "after")})
        async with http.get(backend + "/projects?" + query, headers=auth, allow_redirects=False) as response:
            data = await response.read()
            identity(request)
            store.members(space, subject)
            return web.Response(body=data, status=response.status, content_type="application/json")
    if (method, path) == ("GET", "chats"):
        with_activity = "activity_for" in request.query
        endpoint = "chats?" + urlencode({"activity_for": subject}) if with_activity or directory else "chats"
        listing = await native_json(endpoint)
        identity(request)
        if personal and not text_only:
            store.import_personal_chats(space, subject, listing["sessions"])
        sessions = listing["sessions"]
        empty = set(listing.get("empty", ()))
        for session in sessions:
            if session["session_id"] in empty:
                session["empty"] = True
        if text_only:
            # Both the active chat list and background directory feed the same sidebar.
            for session in sessions:
                session.pop("project_root", None)
        if directory:
            sessions = directory_rows(sessions)
        return web.json_response(await chat_listing(request, space, sessions, activity=directory or with_activity,
                                                    incoming=listing.get("incoming"),
                                                    agent_replies=listing.get("agent_replies")))
    args = {}
    if opening:
        if root is None:
            key = tuple(sorted((subject, peer)))
            lock = request.app["direct_creation"].setdefault(key, asyncio.Lock())
            async with lock:
                identity(request)
                root = store.direct_root(space, subject, peer)
                if root is None:
                    reserved = store.reserve_direct(subject, peer)
                    created = await create_reserved(reserved, {
                        "display_name": "Direct messages", "project_root": "",
                        "connection_id": connection, "approval_mode": "prompt",
                    })
                    if isinstance(created, web.Response):
                        return created
                    root = store.direct_root(space, subject, peer, register=reserved)
        location = await native_json("sessions/" + root + "/location")
        if location["root_session_id"] != root:
            raise PermissionError()
        reauthorize()
        if not store.direct_readers(space, root, subject):
            raise PermissionError()
        result = {"session_id": root, "branch_id": location["active_branch_id"]}
        if include_window:
            result["window"] = await native_json("sessions/" + root + "/chat/window")
            reauthorize()
            if not store.direct_readers(space, root, subject):
                raise PermissionError()
        archives = store.direct_archives(subject, peer, shared_only="device_account" not in request)
        return web.json_response({**result, "archives": archives})
    if (method, path) == ("POST", "sessions"):
        data = await request.json()
        if not isinstance(data, dict):
            raise web.HTTPBadRequest()
        request_id = data.pop("request_id", None)
        if request_id is not None and (not isinstance(request_id, str) or not re.fullmatch(ID, request_id)):
            raise web.HTTPBadRequest(text="Invalid chat request ID.")
        readers = data.pop("audience", None)
        people_only = data.pop("people_only", False)
        if not isinstance(people_only, bool):
            raise web.HTTPBadRequest()
        people_only = people_only or text_only
        account_task = data.pop("account_task", False)
        if not isinstance(account_task, bool) or (account_task and (not owner or people_only or readers != [])):
            raise web.HTTPBadRequest(text="Agent tasks require an owner-only chat.")
        if account_task and not any(row["id"] == space and row["owner"] == subject
                                    for row in store.workspaces(subject)):
            raise PermissionError()
        if host_files and readers != []:
            raise web.HTTPForbidden(text="Choose an isolated folder to invite people.")
        members = {r["subject"] for r in store.members(space, subject)}
        if readers is not None and (
            not isinstance(readers, list) or any(r not in members for r in readers)
        ):
            raise PermissionError()
        body = {
            k: data[k] for k in ("display_name", "objective", "model_id", "budget") if k in data
        }
        project = data.get("project", "")
        if text_only and (project or set(body) - {"display_name"}):
            raise web.HTTPForbidden(text="Guest tools require a shared folder.")
        if not isinstance(project, str) or len(project) > 4096 or (project and any(
            part in ("", ".", "..") or len(part) > 255 or not part.isprintable()
            or "\\" in part or ":" in part for part in project.split("/")
        )):
            raise web.HTTPBadRequest(text="Choose a folder under the selected host directory.")
        body.update(
            # Absence requests a new chat folder. An explicit empty relative path selects the base.
            project_root=(project_base + ("/" + project if project else "")) if "project" in data or text_only else "",
            connection_id=selected_connection(data.get("connection_id")),
            approval_mode="prompt",
        )
        fingerprint = digest(json.dumps([body, readers, people_only, account_task], sort_keys=True))
        async with request.app["chat_creation"].setdefault((space, subject), asyncio.Lock()):
            reauthorize()
            request_id = request_id or str(uuid.uuid4())
            saved = store.creation_receipt(space, subject, request_id)
            if saved:
                if not store.can_view(space, subject, saved["root"]):
                    raise PermissionError()
                if saved["fingerprint"] != fingerprint:
                    raise web.HTTPConflict(text="This chat request has already been used.")
                return web.Response(text=saved["response"], content_type="application/json")
            if personal and project:
                # Native personal sessions must select an existing folder within the owner's files.
                await native_json("projects?" + urlencode({"path": project}))
            if host_files and project and not Path(project_base, project).resolve().is_relative_to(Path(project_base)):
                raise web.HTTPBadRequest(text="Choose a folder in your home directory.")
            reserved = store.reserve_root(space, subject, request_id, fingerprint)
            if reserved["fingerprint"] is None:
                raise web.HTTPGone(text="This chat was deleted. Start a new chat.")
            if reserved["fingerprint"] != fingerprint:
                raise web.HTTPConflict(text="This chat request has already been used.")
            new = await create_reserved(reserved["root"], body)
            if isinstance(new, web.Response):
                return new
            # Registration publishes access and the acknowledgement atomically.
            if people_only:
                new["session"]["people_only"] = True
            receipt = (request_id, fingerprint, json.dumps(new))
            store.register_chat(space, new["session"]["session_id"], subject, readers,
                                receipt=receipt, people_only=people_only, account_task=account_task)
        return web.json_response(new)
    private = False
    catalog = re.fullmatch(r"models/connections/([A-Za-z0-9][A-Za-z0-9._-]{0,127})(?:/endpoints)?", path)
    if not (method == "GET" and (path == "connections" or catalog and (owner or catalog[1] == connection))):
        if not target:
            raise web.HTTPNotFound()
        session, action = target[1], target[2] or ""
        location = None
        if (not visible and not direct) or (method == "POST" and action != "file"):
            location = await native_json("sessions/" + session + "/location")
            if direct and location["root_session_id"] != session:
                raise PermissionError()
        # A child session resolves to its parent here. Always recheck access to
        # the actual root after the asynchronous worker lookup.
        root = location["root_session_id"] if location else session
        request.app["workspace_requests"][asyncio.current_task()] = space, root, method
        if method == "POST":
            if action == "file":
                args["data"] = await request.read()
                auth["Content-Type"] = "application/octet-stream"
            else:
                body = await request.json()
                if not isinstance(body, dict) or "execution" in body:
                    raise web.HTTPBadRequest()
                args["json"] = body
        # Body transfer may also outlive a membership or a login.
        workspace_members = reauthorize()
        if (space, root) in request.app["deleting_chats"]:
            raise PermissionError()
        private = request.query.get("private") == "1"
        if private:
            if direct or not owner or request.query.get("private_root", session) != root:
                raise PermissionError()
            with store.connect() as db:
                if not store.private_task(db, space, root, subject):
                    raise web.HTTPForbidden(text="This task is no longer private. Open it on the host.")
        if direct:
            readers = store.direct_readers(space, root, subject)
            if not readers:
                raise PermissionError()
        elif "json" in args:
            readers = store.audience(space, root, subject)
        elif not store.can_view(space, subject, root):
            raise PermissionError()
        authorize_operation(root, authorized_root=True)
        if "json" in args:
            if action in ("chat", "message"):
                body.pop("participants", None)
                audience = workspace_members if readers is None else readers
                args["json"] = {
                    "request": body,
                    "participants": {member["subject"]: member["name"] for member in audience},
                }
            for field in ("branch_id", "parent_branch_id"):
                if field in body and body[field] != location["active_branch_id"]:
                    raise PermissionError()
            # Populate required DTO fields, discarding all client claims.
            # The controller derives authority only from the authenticated channel.
            body.pop("participant", None)
            if action in ("chat", "approval-mode", "answer", "terminal") or action.startswith("terminal/"):
                body["participant"] = subject
            if action == "message":
                msg = body.get("message")
                if (
                    not isinstance(msg, dict)
                    or msg.get("role") != "User"
                    or not isinstance(msg.get("parts"), list)
                    or not all(
                        isinstance(p, dict)
                        and (
                            (set(p) == {"Text"} and isinstance(p["Text"], dict)
                             and isinstance(p["Text"].get("text"), str))
                            or (set(p) == {"Image"} and isinstance(p["Image"], dict)
                                and set(p["Image"]) == {"image"})
                        )
                        for p in msg["parts"]
                    )
                ):
                    raise web.HTTPBadRequest()
                if text_only:
                    # Match the ordinary composer's explicit mention in this branch.
                    text = " ".join(part["Text"]["text"] for part in msg["parts"] if "Text" in part)
                    prose = re.sub(r"(`+)[\s\S]*?\1", " ", text)
                    if (session != root or body.get("branch_id") != location["active_branch_id"]
                            or not re.search(r"(?:^|\s)@agent(?=$|\s|[,:;!?.](?=\s|$))", prose, re.I)):
                        raise web.HTTPForbidden(text="Mention @agent to ask it to run tools here.")
                msg.pop("participant", None)
            if action == "approve":
                # The gateway checked the displayed branch above. The
                # controller uses the immutable approval sequence.
                body.pop("branch_id", None)
                decision = body["decision"]
                if not isinstance(decision, dict) or list(decision) not in (
                    ["Approved"],
                    ["Denied"],
                ):
                    raise web.HTTPBadRequest()
                detail = next(iter(decision.values()))
                if not isinstance(detail, dict):
                    raise web.HTTPBadRequest()
                detail.update(decided_by=subject, source={"kind": "human"}, scope="Once")
            if "connection_id" in body:
                selected_connection(body["connection_id"])
    for name in ("If-None-Match", "Last-Event-ID"):
        if name in request.headers:
            auth[name] = request.headers[name]
    async with http.request(
        method,
        backend + "/" + path,
        params=[(key, value) for key, value in request.query.items() if key not in ("private", "private_root")],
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
        # A stream can outlive its grant, including a join on another
        # gateway. Reuse a connection, never a read transaction, so each
        # forwarded chunk sees the latest committed access decision.
        with store.connect() if private else nullcontext() as db:
            if private and not store.private_task(db, space, root, subject):
                raise web.HTTPForbidden(text="This task is no longer private. Open it on the host.")
            await out.prepare(request)
            async for part in res.content.iter_any():
                if private and not store.private_task(db, space, root, subject):
                    break
                await out.write(part)
            return out


async def viewer(request):
    account = account_for(request)
    if not account:
        return welcome(request)
    spaces = available_spaces(request, account)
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
    if name in {"mentions.mjs", "prose.mjs", "katex.mjs", "agent-graph.mjs", "agent-graph.css"}:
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
    if space == getattr(request.app["workers"], "personal", None) and subject != request.app["initial_owner"]:
        raise web.HTTPForbidden(text="Guest tools require a shared folder.")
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
    if not request.app["store"].storage_ready():
        return web.json_response({"status": "unavailable", "service": "belltower-hosted"}, status=503)
    return web.json_response({"status": "ok", "service": "belltower-hosted"})


async def worker_resources(app, *, state, server, image, connection, worker_factory=Workers):
    async with ClientSession(cookie_jar=DummyCookieJar(),
                             timeout=ClientTimeout(total=None, sock_connect=10)) as client:
        app["http"] = client
        app["workers"] = worker_factory(state, client, server=server, image=image, connection=connection)
        try:
            if hasattr(app["workers"], "bind_personal"):
                await app["workers"].bind_personal(client)
            yield
        finally:
            await app["workers"].close()


def application(store, resources, *, origin, signin, initial_owner, connection, credential_command,
                invite_url=None, desktop=None):
    store.bind_issuer(signin.issuer)
    app = web.Application(middlewares=[desktop.access, guard] if desktop else [guard],
                          client_max_size=32 * 1024 * 1024)
    app.update(
        store=store,
        origin=origin,
        invite_url=invite_url or (lambda space, token: origin + "/join/" + token),
        signin=signin,
        initial_owner=initial_owner,
        connection=connection,
        credential_command=credential_command,
        assets=REPO / "crates/bt-web/src/workspace",
        viewer_assets=REPO / "crates/bt-recorder/src/web",
        flows={},
        login_streams={},
        direct_creation=weakref.WeakValueDictionary(),
        audience_changes=weakref.WeakValueDictionary(),
        workspace_requests={},
        deleting_chats=set(),
        chat_creation=weakref.WeakValueDictionary(),
    )
    if desktop:
        app["desktop"] = desktop
        app.add_routes(desktop.routes())
    app.cleanup_ctx.extend([resources, resume_removals])
    if close_profiles := getattr(signin, "close_profiles", None):
        app.on_shutdown.append(close_profiles)
    app.on_response_prepare.append(headers)
    app.add_routes(
        [
            web.get("/", home),
            web.get("/workspace", home),
            web.get("/health", health),
            web.get("/workspace.css", asset),
            web.get("/workspace/{file}", asset),
            web.get(r"/workspace/sather/{file:Sather(?:-128|-64|-48|-32|-16)?\.svg|clock\.mjs}", sather),
            web.get("/auth/start", login),
            web.get(CALLBACK, callback),
            web.post("/auth/logout", logout),
            web.get("/join/{token}", join),
            web.post("/join/{token}", join),
            web.get("/api/workspace", workspace),
            web.get("/api/admin/credentials", admin_credentials, allow_head=False),
            web.post("/api/admin/credentials/custom", admin_credentials),
            web.post("/api/admin/credentials/{kind:model|search}/{id}/{action:set|test|remove|allow|disconnect}", admin_credentials),
            web.post("/api/spaces", spaces),
            web.post("/api/invitations/preview", preview_invitation),
            web.post("/api/spaces/{space}/invite", invite),
            web.post("/api/spaces/{space}/chats/{chat}/invite", invite),
            web.post("/api/spaces/{space}/name", rename_space),
            web.post("/api/spaces/{space}/delete", remove_space),
            web.post("/api/spaces/{space}/chats/{chat}/delete", remove_chat),
            web.get("/viewer/", viewer),
            web.head("/viewer/api/task", viewer_upload),
            web.post("/viewer/api/task", viewer_upload),
            web.get("/viewer/{file}", viewer_asset),
            web.get(r"/viewer/sather/{file:Sather(?:-128|-64|-48|-32|-16)?\.svg|clock\.mjs}", sather),
            web.get("/w/{space}/{tail:.*}", proxy),
            web.post("/w/{space}/{tail:.*}", proxy),
        ]
    )
    return app


if __name__ == "__main__":
    os.umask(0o077)
    state = Path(os.environ["BT_HOST_STATE"]).resolve()
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    if (state / "host.json").exists():
        site = load_site(state)
        origin, owner, connection, port = (site[k] for k in ("origin", "owner", "connection", "port"))
        signin = Orcid(ORCID_SITES[site["environment"]], site["client_id"], site["client_secret"])
    elif "BT_AUTHORLINK_ISSUER" in os.environ:
        signin = AuthorLink(https_origin(os.environ["BT_AUTHORLINK_ISSUER"]))
        origin = https_origin(os.environ["BT_PUBLIC_ORIGIN"])
        owner = os.environ["BT_INITIAL_OWNER"]
        if not re.fullmatch(ORCID_ID, owner):
            raise ValueError("BT_INITIAL_OWNER must be an ORCID iD.")
        connection = os.environ.get("BT_CONNECTION", "local")
        port = int(os.environ.get("BT_PORT", "7401"))
    else:
        raise SystemExit("Run deploy/reference-host/bt-host setup to configure this installation.")
    os.environ.setdefault("BELLTOWER_ACCOUNT_DIR", str(state / "opensci"))
    os.environ["BELLTOWER_ACCOUNT_SUBJECT"] = owner
    image = os.environ.get("BT_WORKER_IMAGE", "belltower-workspace")
    server = Path(
        os.environ.get("BT_SERVER_BIN", REPO / "target/debug/bt-server")
    ).resolve()

    app = application(
        Store(state / "access.sqlite"),
        partial(worker_resources, state=state, server=server, image=image, connection=connection),
        origin=origin,
        signin=signin,
        initial_owner=owner,
        connection=connection,
        credential_command=partial(run_credential_command, server.with_name("belltower"), state),
    )
    web.run_app(
        app,
        host=os.environ.get("BT_GATEWAY_BIND", "127.0.0.1"),
        port=port,
        access_log=None,
    )
