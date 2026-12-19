"""OpenSci sign-in, trusted browser assets and an outbound workspace relay."""

import asyncio
import base64
import gzip
import hashlib
import hmac
import json
import os
import re
import secrets
import sys
import time
from pathlib import Path

from aiohttp import ClientSession, DummyCookieJar, web

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "reference-host"))
from identity import Orcid
from site_config import ORCID_ID, ORCID_SITES, https_origin
from relay import PIN, Relay
from enrollment import Registry, enroll_routes
import account_keys
import inbox
from native_account import NativeAccounts

SESSION = "__Host-opensci-route"
VIEW = "__Host-opensci-view"
FLOW = "__Host-opensci-route-login"
TOKEN = r"[A-Za-z0-9_-]{43}"


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def chat_client(assets, build):
    """Freeze the public module graph together so relative imports share one revision."""
    files = {"assets/" + p.name: p for p in assets.iterdir()
             if re.fullmatch(r"[A-Za-z0-9-]+\.(?:mjs|css|woff2)", p.name) and p.is_file()}
    for name in ("bootstrap.mjs", "home.mjs", "invitation.mjs", "transport.mjs", "account-keys.mjs"):
        files[name] = HERE / name
    for path in HERE.glob("inbox*.mjs"):
        if re.fullmatch(r"inbox[-a-z]*\.mjs", path.name):
            files[path.name] = path
    files["inbox.css"] = HERE / "inbox.css"
    for name in ("workspace-tls.js", "workspace-tls_bg.wasm"):
        if (build / name).is_file():
            files[name] = build / name
    bodies = {name: path.read_bytes() for name, path in files.items()}
    version = digest(json.dumps({k: hashlib.sha256(v).hexdigest() for k, v in bodies.items()}, sort_keys=True))
    base = "/connect/ui/" + version + "/"
    compressed = {k: gzip.compress(v, compresslevel=5, mtime=0) for k, v in bodies.items() if not k.endswith(".woff2")}
    types = {".mjs": "text/javascript", ".js": "text/javascript", ".wasm": "application/wasm",
             ".css": "text/css", ".woff2": "font/woff2"}

    async def serve(request):
        name = request.match_info["file"]
        if name not in bodies:
            raise web.HTTPNotFound()
        headers = {"Cache-Control": "private, max-age=31536000, immutable", "Vary": "Accept-Encoding"}
        body = bodies[name]
        if name in compressed and "gzip" in request.headers.get("Accept-Encoding", "").lower().replace(" ", "").split(","):
            body = compressed[name]
            headers["Content-Encoding"] = "gzip"
        return web.Response(body=body, content_type=types[files[name].suffix], headers=headers)

    # Limit preloads to the bootstrap and entry points. Queuing every module
    # here pushes the host lookup behind several rounds of downloads in WebKit.
    early = ("home.mjs", "invitation.mjs", "assets/live.mjs", "assets/thread.mjs",
             "transport.mjs", "workspace-tls.js")
    links = ''.join(f'<link rel="modulepreload" href="{base}{name}">' for name in early)
    index = (assets / "index.html").read_text(encoding="utf-8").replace(
        'href="/workspace.css"', f'href="{base}assets/style.css"').replace(
        'href="/workspace/sather/', 'href="/connect/sather/').replace(
        'href="/workspace/', f'href="{base}assets/').replace(
        'action="/auth/logout"', 'action="/connect/logout"')

    def page(module, head, controls=""):
        return (index.replace('src="/workspace/app.mjs"', f'src="{base}{module}"')
                .replace('<!-- routed-head -->', head)
                .replace('<!-- routed-controls -->', controls))

    hosted = page("bootstrap.mjs", links)
    conversations = page("inbox.mjs", f'<link rel="stylesheet" href="{base}inbox.css">',
                         (HERE / 'inbox.html').read_text(encoding='utf-8'))
    return base, hosted, conversations, serve


def set_cookie(response, name, value, age):
    response.set_cookie(name, value, secure=True, httponly=True, samesite="Lax",
                        path="/", max_age=age)


class Expiring:
    def __init__(self, capacity):
        self.items, self.capacity = {}, capacity

    def put(self, value, lifetime, *, token=None):
        now = time.monotonic()
        if token is not None:
            existing = self.items.get(digest(token))
            if existing and existing["until"] > now:
                if any(existing.get(k) != v for k, v in value.items()):
                    raise web.HTTPConflict()
                return token
        if len(self.items) >= self.capacity:
            self.items = {key: row for key, row in self.items.items() if row["until"] > now}
        if len(self.items) >= self.capacity:
            raise web.HTTPServiceUnavailable(text="Please try signing in again shortly.")
        token = token or secrets.token_urlsafe(32)
        self.items[digest(token)] = dict(value, until=now + lifetime)
        return token

    def get(self, token):
        return self.get_by_digest(digest(token))

    def get_by_digest(self, key):
        result = self.items.get(key)
        if not result or result["until"] <= time.monotonic():
            raise web.HTTPUnauthorized(text="Sign in to continue.")
        return result

    def discard(self, token):
        self.items.pop(digest(token), None)


def application(config, assets, build, *, signin=None):
    origin = https_origin(config["origin"])
    keys = config["hosts"]
    if any(not re.fullmatch(PIN, k) or not re.fullmatch(PIN, v) for k, v in keys.items()):
        raise ValueError("Expected certificate and enrollment SHA-256 hashes.")
    owners = config.get("host_owners", {})
    if any(k not in keys or not re.fullmatch(ORCID_ID, v) for k, v in owners.items()):
        raise ValueError("Expected an enrolled host and an ORCID owner.")
    if signin is None:
        signin = Orcid(ORCID_SITES[config.get("environment", "production")],
                       config["client_id"], config["client_secret"])
    flows, sessions, grants = Expiring(2048), Expiring(8192), Expiring(4096)

    def account(request):
        person = sessions.get(request.cookies.get(SESSION, ""))
        if "installation" in person and not registry.db.execute(
                "SELECT 1 FROM native_sessions WHERE id=? AND subject=? AND renew_until>?",
                (person["installation"], person["sub"], time.time())).fetchone():
            person["ended"].set()
            raise web.HTTPUnauthorized()
        return person

    def end_browser_sessions(installation):
        # Signal open relays and invalidate even a host grant that is already in flight.
        for key, person in list(sessions.items.items()):
            if person.get("installation") == installation:
                person["ended"].set()
                del sessions.items[key]

    def web_session(subject, installation):
        until, = registry.db.execute(
            "SELECT renew_until FROM native_sessions WHERE id=?", (installation,)).fetchone()
        lifetime = min(43200, int(until - time.time()))
        if lifetime < 1:
            raise web.HTTPUnauthorized()
        token = sessions.put({"sub":subject,"name":native.names.get(subject, subject),"installation":installation,
                              "connection":secrets.token_urlsafe(16),"ended":asyncio.Event()},lifetime)
        response = web.json_response({"subject":subject})
        set_cookie(response, SESSION, token, lifetime)
        return response

    def same_origin(request):
        if request.headers.get("Origin") != origin:
            raise web.HTTPForbidden()

    def host_id(request):
        pin = request.match_info["pin"]
        if pin not in registry:
            raise web.HTTPNotFound(text="This host is not enrolled.")
        return pin

    async def login(request):
        target = request.path.rsplit("/", 1)[1]
        pin = target if target in ("desktop", "account", "keys", "device", "messages") else host_id(request)
        binding = secrets.token_urlsafe(32)
        # A room is a destination only. The journal checks membership after login.
        room = request.query.get("room") if pin == "messages" else None
        if room is not None and not re.fullmatch(r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}", room):
            room = "unavailable"
        flow = flows.put({"binding": digest(binding), "pin": pin, "room": room}, 600)
        redirect = web.HTTPFound(signin.authorize(origin, "route." + flow, ""))
        set_cookie(redirect, FLOW, binding, 600)
        raise redirect

    async def callback(request):
        state = request.query.get("state", "")
        if not re.fullmatch(r"route\." + TOKEN, state):
            raise web.HTTPBadRequest()
        flow = flows.get(state[6:])
        if not hmac.compare_digest(flow["binding"], digest(request.cookies.get(FLOW, ""))):
            raise web.HTTPUnauthorized()
        flows.discard(state[6:])
        if "error" in request.query:
            # Retry must be explicit. A pending invitation may otherwise start login again.
            target = flow["pin"]  # validated route name or a registered host fingerprint
            if flow["room"]:
                target += "?room=" + flow["room"]
            response = web.HTTPUnauthorized(content_type="text/html", text=(
                '<!doctype html><html lang="en"><meta charset="utf-8"><title>Sign-in cancelled · OpenSci</title>'
                '<meta name="viewport" content="width=device-width, initial-scale=1">'
                '<link rel="stylesheet" href="/download/style.css">'
                '<header><a class="brand" href="/">OpenSci</a></header>'
                '<main class="narrow"><h1>Sign-in cancelled</h1><div class="actions">'
                f'<a class="button primary" href="/connect/login/{target}">Try again with ORCID</a>'
                '<a href="/connect/account">Hosts</a></div></main></html>'))
            set_cookie(response, FLOW, "", 0)
            raise response
        subject, name = await signin.identify(request.app["http"], origin, request.query, "")
        if not isinstance(subject, str) or not re.fullmatch(ORCID_ID, subject):
            raise web.HTTPUnauthorized()
        old = request.cookies.get(SESSION, "")
        if old:
            previous = sessions.items.get(digest(old))
            if previous:
                previous["ended"].set()
            sessions.discard(old)
        native.names[subject] = name if isinstance(name, str) and name else subject
        connection = secrets.token_urlsafe(16)
        token = sessions.put({"sub": subject, "name": native.names[subject],
                              "connection": connection, "ended": asyncio.Event()}, 43200)
        path = "/connect/" + flow["pin"]
        if flow["pin"] not in ("account", "desktop", "keys", "device", "messages"):
            path += "/workspace"
        if flow["room"]:
            path += "#" + flow["room"]
        redirect = web.HTTPSeeOther(path)
        set_cookie(redirect, FLOW, "", 0)
        set_cookie(redirect, SESSION, token, 43200)
        # Public generation already returned by peer(). It never authorizes a request.
        redirect.set_cookie(VIEW, connection, secure=True, samesite="Lax", path="/", max_age=43200)
        raise redirect

    async def logout(request):
        same_origin(request)
        account(request)["ended"].set()
        sessions.discard(request.cookies[SESSION])
        response = web.Response(text="Signed out of OpenSci.")
        set_cookie(response, SESSION, "", 0)
        response.set_cookie(VIEW, "", secure=True, samesite="Lax", path="/", max_age=0)
        return response

    async def grant(request):
        same_origin(request)
        account(request)
        pin = host_id(request)
        challenge = (await request.post()).get("challenge", "")
        if not isinstance(challenge, str) or not re.fullmatch(TOKEN, challenge):
            raise web.HTTPBadRequest()
        return web.json_response({"code": grants.put({"pin": pin, "challenge": challenge,
            "session": digest(request.cookies[SESSION])}, 90)})

    async def redeem(request):
        pin = host_id(request)
        relay.authorized_host(request, pin)
        fields = await request.post()
        code, verifier = fields.get("code", ""), fields.get("verifier", "")
        if not all(isinstance(s, str) and re.fullmatch(TOKEN, s) for s in (code, verifier)):
            raise web.HTTPBadRequest()
        item = grants.get(code)
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
        if item["pin"] != pin or not hmac.compare_digest(item["challenge"], challenge):
            raise web.HTTPUnauthorized()
        grants.discard(code)
        # Resolve the identity only while the issuing browser session is active.
        user = sessions.get_by_digest(item["session"])
        return web.json_response({"iss": origin, "aud": pin, "sub": user["sub"], "name": user["name"]})

    # Only installation-owned code reaches the guest's browser. Workspace documents
    # and tool output stay data consumed by that code.
    base, index, conversations, public_asset = chat_client(assets, build)

    async def workspace(request):
        host_id(request)
        return web.Response(text=index, content_type="text/html")

    async def home(request):
        return web.FileResponse(HERE / "home.html")

    async def health(request):
        if request.query.get("require") == "messages" and journal is None:
            raise web.HTTPServiceUnavailable(text="Account messaging is unavailable.")
        return web.json_response({"status": "ok", "service": "belltower-router"})

    async def installer(request):
        raise web.HTTPFound("https://github.com/sbooeshaghi/belltower/releases/latest/download/install.sh")

    # Apache serves /download/ in production. Standalone routers also need the
    # public pages and their shared stylesheet, never a directory listing.
    async def download_page(request):
        return web.FileResponse(HERE / "download" / request.match_info.get("name", "index.html"))

    async def sather(request):
        name = request.match_info["name"]
        response = web.FileResponse(assets / "sather" / name)
        response.content_type = "image/svg+xml" if name.endswith(".svg") else "text/javascript"
        return response

    async def asset(request):
        name = request.match_info["name"]
        if name == "live.mjs":
            # The installed Mac bridge imports this stable URL in the page.
            # Re-export the exact module configured by the routed bootstrap.
            return web.Response(text=f'export * from "{base}assets/live.mjs";', content_type="text/javascript")
        if not re.fullmatch(r"[A-Za-z0-9-]+\.(?:mjs|css|woff2)", name):
            raise web.HTTPNotFound()
        item = assets / name
        if not item.is_file():
            raise web.HTTPNotFound()
        return web.FileResponse(item)

    async def client_asset(request):
        name = request.match_info["name"]
        return web.FileResponse((HERE if name.endswith(".mjs") else build) / name)

    async def resources(app):
        try:
            async with ClientSession(cookie_jar=DummyCookieJar()) as http:
                app["http"] = http
                yield
        finally:
            if registry.db is not None:
                registry.db.close()

    async def headers(request, response):
        cache = "no-cache" if isinstance(response, web.FileResponse) else "no-store"
        if request.match_info.handler is public_asset and response.status == 200:
            cache = response.headers["Cache-Control"]
        response.headers.update({"Referrer-Policy": "no-referrer", "Cache-Control": cache,
            "X-Content-Type-Options": "nosniff",
            "Content-Security-Policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; "
                "connect-src 'self' " + origin.replace("https://", "wss://") + "; frame-ancestors 'none'; "
                "object-src 'none'; base-uri 'none'; form-action 'self'; style-src 'self' 'unsafe-inline'; "
                "img-src 'self' blob: data:; frame-src blob:; media-src blob:"})

    app = web.Application(client_max_size=16384)
    registry = Registry(keys, owners, config.get("host_registry"))
    relay = Relay(registry, account, origin)
    issuer = ORCID_SITES[config.get("environment", "production")]
    path = config.get("host_registry")
    journal = inbox.load(build, path, origin, issuer)
    app.add_routes(inbox.routes(journal, account, same_origin, conversations))
    vault = account_keys.AccountKeys(registry.db, config.get("account_key_file", str(path) + ".keys"), issuer) if path else None
    native = NativeAccounts(registry, issuer, vault, end_browser_sessions)
    app.add_routes(native.routes(account, same_origin, web_session, getattr(signin, "full_name", None)))
    app.add_routes(account_keys.routes(vault, account, same_origin))
    app.cleanup_ctx.append(resources)
    app.on_response_prepare.append(headers)
    app.add_routes(relay.routes() + enroll_routes(origin, registry, relay, account, same_origin, Expiring(2048),
                                                 messaging=journal is not None) + [
        web.get("/", home), web.get("/health", health), web.get("/install.sh", installer),
        web.get("/download/", download_page),
        web.get(r"/download/{name:style\.css|download\.mjs}", download_page),
        web.get("/connect/{pin:" + PIN + "}/workspace", workspace),
        web.get(base + "{file:.+}", public_asset),
        web.get("/connect/assets/{name}", asset),
        web.get(r"/connect/sather/{name:Sather(?:-128|-64|-48|-32|-16)?\.svg|clock\.mjs}", sather),
        web.get(r"/connect/{name:bootstrap\.mjs|invitation\.mjs|home\.mjs|device\.mjs|transport\.mjs|account-keys\.mjs}", client_asset),
        web.get(r"/connect/{name:workspace-tls\.js|workspace-tls_bg\.wasm}", client_asset),
        web.get("/connect/login/{pin:" + PIN + "}", login),
        web.get("/connect/login/desktop", login),
        web.get("/connect/login/device", login),
        web.get("/connect/login/account", login),
        web.get("/connect/login/keys", login),
        web.get("/connect/login/messages", login),
        web.get("/connect/account", home), web.get("/connect/keys", home),
        web.get("/auth/callback", callback), web.post("/connect/logout", logout),
        web.post("/connect/grant/{pin:" + PIN + "}", grant),
        web.post("/connect/redeem/{pin:" + PIN + "}", redeem),
    ])
    return app


if __name__ == "__main__":
    os.umask(0o077)
    config = json.loads(Path(os.environ["BT_ROUTE_CONFIG"]).read_text(encoding="utf-8"))
    assets = Path(os.environ.get("BT_ROUTE_ASSETS", HERE.parents[1] / "crates/bt-web/src/workspace"))
    build = Path(os.environ.get("BT_ROUTE_BUILD", HERE / "build"))
    web.run_app(application(config, assets, build), host=os.environ.get("BT_ROUTE_BIND", "127.0.0.1"),
                port=int(os.environ.get("BT_ROUTE_PORT", "7426")), access_log=None)
