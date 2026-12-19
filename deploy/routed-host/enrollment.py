"""ORCID-approved host registration. Only public identity and a credential hash persist."""

import asyncio
import base64
import hashlib
import hmac
import re
import sqlite3
import subprocess
import tempfile
from pathlib import Path

from aiohttp import web

from relay import PIN


def signed_request(origin, pin, challenge, credential_hash):
    return "\n".join(
        ("belltower-host-enrollment-v1", origin, pin, challenge, credential_hash)
    ).encode()


class Registry:
    def __init__(self, static, owners, path):
        self.static, self.owners = dict(static), owners
        self.db = sqlite3.connect(path) if path else None
        if self.db is not None:
            with self.db:
                self.db.execute(
                    "CREATE TABLE IF NOT EXISTS hosts (pin TEXT PRIMARY KEY, credential TEXT NOT NULL, owner TEXT NOT NULL)"
                )
                self.db.execute("CREATE INDEX IF NOT EXISTS hosts_by_owner ON hosts(owner)")
                self.db.execute("CREATE TABLE IF NOT EXISTS host_names (pin TEXT PRIMARY KEY, name TEXT NOT NULL)")

    def remember_name(self, pin, name):
        if self.db is not None and isinstance(name, str) and re.fullmatch(r"[\w. -]{1,80}", name):
            with self.db:
                self.db.execute("INSERT INTO host_names VALUES (?,?) ON CONFLICT(pin) DO UPDATE SET name=excluded.name WHERE name<>excluded.name", (pin, name.strip()))

    def owned(self, subject, online):
        pins = {pin for pin, owner in self.owners.items() if owner == subject}
        if self.db is not None:
            pins.update(pin for pin, in self.db.execute("SELECT pin FROM hosts WHERE owner=?", (subject,)) if pin not in self.static)
        rows = []
        for pin in sorted(pins):
            row = self.db.execute("SELECT name FROM host_names WHERE pin=?", (pin,)).fetchone() if self.db is not None else None
            rows.append({"pin": pin, "name": row[0] if row and row[0] else "Host " + pin[:8], "online": pin in online})
        return rows

    def identity(self, pin):
        if pin in self.static:
            return self.static[pin], self.owners.get(pin)
        if self.db is not None:
            return self.db.execute(
                "SELECT credential, owner FROM hosts WHERE pin=?", (pin,)
            ).fetchone()

    def get(self, pin):
        row = self.identity(pin)
        return row[0] if row else None

    def __contains__(self, pin):
        return self.get(pin) is not None

    def register(self, pin, credential, owner):
        if pin not in self.static:
            with self.db:
                self.db.execute(
                    "INSERT OR IGNORE INTO hosts VALUES (?,?,?)",
                    (pin, credential, owner),
                )
        if self.identity(pin) != (credential, owner):
            raise web.HTTPConflict(text="This host is already registered.")


def verify_signature(cert, signature, message):
    def openssl(args, data):
        return subprocess.run(
            ["openssl", *args], input=data, capture_output=True, timeout=5
        )

    key = openssl(["x509", "-inform", "DER", "-pubkey", "-noout"], cert)
    if key.returncode:
        return False
    with tempfile.TemporaryDirectory() as folder:
        pub, sig = Path(folder) / "public.pem", Path(folder) / "signature"
        pub.write_bytes(key.stdout)
        sig.write_bytes(signature)
        return (
            openssl(
                ["dgst", "-sha256", "-verify", str(pub), "-signature", str(sig)],
                message,
            ).returncode
            == 0
        )


def enroll_routes(origin, registry, relay, account, same_origin, approvals, *, messaging=False):
    here = Path(__file__).resolve().parent

    def enabled():
        if registry.db is None:
            raise web.HTTPServiceUnavailable(
                text="Self-service hosting is not enabled on this router."
            )

    async def page(request):
        enabled()
        return web.FileResponse(here / "enroll.html")

    async def script(request):
        return web.FileResponse(here / "enroll.mjs")

    async def who(request):
        user = account(request)
        # Only report reachability for exact, already-known certificate pins.
        known = request.query.get("known", "").split(",")[:64]
        online = {pin: pin in relay.hosts for pin in known if re.fullmatch(PIN, pin)}
        return web.json_response({"subject": user["sub"], "name": user["name"],
                                  **({"messaging": True} if messaging else {}),
                                  "connection": user["connection"],
                                  **({"online": online} if online else {}),
                                  "hosts": registry.owned(user["sub"], relay.hosts)},
                                 headers={"Cache-Control": "no-store"})

    async def approve(request):
        enabled()
        same_origin(request)
        fields = await request.post()
        user = account(request)
        pin, challenge = fields.get("pin"), fields.get("challenge")
        if not all(
            isinstance(s, str) and re.fullmatch(PIN, s) for s in (pin, challenge)
        ):
            raise web.HTTPBadRequest()
        if fields.get("subject") != user["sub"]:
            raise web.HTTPConflict(text="The signed-in account changed. Review the approval again.")
        approvals.put({"pin": pin, "sub": user["sub"]}, 600, token=challenge)
        return web.json_response({"approved": True})

    async def claim(request):
        enabled()
        if request.headers.get("Origin"):
            raise web.HTTPForbidden()
        fields = await request.post()
        verifier, credential = fields.get("verifier"), fields.get("credential")
        if (
            not isinstance(verifier, str)
            or not re.fullmatch(r"[A-Za-z0-9_-]{43}", verifier)
            or not isinstance(credential, str)
            or not re.fullmatch(PIN, credential)
        ):
            raise web.HTTPBadRequest()
        challenge = hashlib.sha256(verifier.encode()).hexdigest()
        try:
            pending = approvals.get(challenge)
        except web.HTTPUnauthorized:
            return web.json_response({"pending": True}, status=202)
        try:
            cert = base64.b64decode(fields["cert"], validate=True)
            signature = base64.b64decode(fields["signature"], validate=True)
        except (ValueError, TypeError, KeyError):
            raise web.HTTPBadRequest()
        pin = hashlib.sha256(cert).hexdigest()
        if not hmac.compare_digest(pin, pending["pin"]) or not (
            0 < len(cert) <= 8192 and 0 < len(signature) <= 512
        ):
            raise web.HTTPForbidden()
        if not await asyncio.to_thread(
            verify_signature,
            cert,
            signature,
            signed_request(origin, pin, challenge, credential),
        ):
            raise web.HTTPForbidden()
        if approvals.get(challenge) is not pending:
            raise web.HTTPConflict()
        registry.register(pin, credential, pending["sub"])
        approvals.discard(challenge)
        return web.json_response({"owner": pending["sub"]})

    async def status(request):
        pin = request.match_info["pin"]
        if pin not in registry:
            raise web.HTTPNotFound()
        relay.authorized_host(request, pin)
        return web.json_response(
            {
                "owner": registry.identity(pin)[1],
                "online": pin in relay.hosts,
                "operator_enrolled": pin in registry.static,
            }
        )

    return [
        web.get("/connect/desktop", page),
        web.get("/connect/enroll.mjs", script),
        web.get("/connect/desktop/account", who),
        web.post("/connect/desktop/approve", approve),
        web.post("/connect/desktop/claim", claim),
        web.get("/connect/desktop/hosts/{pin:" + PIN + "}", status),
    ]
