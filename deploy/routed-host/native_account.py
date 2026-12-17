"""OpenSci device authorization for the CLI and the Mac. ORCID stays in the browser."""

import base64
import hashlib
import re
import secrets
import time
from pathlib import Path

from aiohttp import web

from account_keys import checked_target

BASE = "/connect/device"
TOKEN = re.compile(r"[A-Za-z0-9_-]{43}")
ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
PENDING_SECONDS = 900
ACCESS_SECONDS = 900
SESSION_SECONDS = 30 * 86400


def hashed(value):
    if not isinstance(value, str) or not TOKEN.fullmatch(value):
        raise web.HTTPUnauthorized()
    return (
        base64.urlsafe_b64encode(hashlib.sha256(value.encode()).digest())
        .decode()
        .rstrip("=")
    )


class NativeAccounts:
    def __init__(self, registry, issuer, vault, end_browser_sessions):
        self.end_browser_sessions = end_browser_sessions
        self.db, self.issuer, self.vault = registry.db, issuer, vault
        self.requests = {}
        self.names = {}
        self.handoffs = {}
        self.attempts = {}
        if self.db is not None:
            with self.db:
                self.db.execute("""CREATE TABLE IF NOT EXISTS native_sessions (
                    id TEXT PRIMARY KEY, subject TEXT NOT NULL, issuer TEXT NOT NULL,
                    machine TEXT NOT NULL, access TEXT UNIQUE, refresh TEXT UNIQUE,
                    expires INTEGER, renew_until INTEGER)""")
                self.db.execute("""CREATE TABLE IF NOT EXISTS native_key_exclusions (
                    installation TEXT NOT NULL, target TEXT NOT NULL,
                    PRIMARY KEY (installation,target))""")

                self.db.execute("""CREATE TABLE IF NOT EXISTS native_controllers (
                    parent TEXT PRIMARY KEY, child TEXT UNIQUE NOT NULL)""")

    def revoke(self, installation):
        child = self.db.execute(
            "SELECT child FROM native_controllers WHERE parent=?", (installation,)
        ).fetchone()
        if child:
            self.revoke(child[0])
        with self.db:
            self.db.execute(
                "DELETE FROM native_controllers WHERE child=?", (installation,)
            )
            self.db.execute(
                "DELETE FROM native_key_exclusions WHERE installation=?", (installation,)
            )
            self.db.execute("DELETE FROM native_sessions WHERE id=?", (installation,))
        self.end_browser_sessions(installation)

    # A verified owner session includes all account targets by default.
    # An explicit CLI disconnect is local to one installation.
    def inventory(self, subject, installation):
        if self.vault is None:
            return []
        from account_keys import encoded

        excluded = {
            r[0]
            for r in self.db.execute(
                "SELECT target FROM native_key_exclusions WHERE installation=?", (installation,)
            )
        }
        models = self.vault.models(subject)
        rows = []
        for target in self.vault.targets(subject):
            name = encoded(target)
            row = dict(target=target, allowed=name not in excluded)
            if name in models:
                row["default_model"] = models[name]
            rows.append(row)
        return rows

    def session_keys(self, subject, installation):
        # Only model and search keys belong to the runtime provider schema.
        # Additional named APIs are metadata for the owner's settings.
        rows = self.inventory(subject, installation)
        return dict(keys=[r for r in rows if r["target"]["kind"] != "other"],
                    other_keys=[r for r in rows if r["target"]["kind"] == "other"])

    def issue(self, identity, machine, installation=None, parent=None):
        now = int(time.time())
        access, refresh = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
        expires = now + ACCESS_SECONDS
        with self.db:
            if installation is None:
                installation = secrets.token_urlsafe(24)
                self.db.execute(
                    "INSERT INTO native_sessions VALUES (?,?,?,?,?,?,?,?)",
                    (
                        installation,
                        identity,
                        self.issuer,
                        machine,
                        hashed(access),
                        hashed(refresh),
                        expires,
                        now + SESSION_SECONDS,
                    ),
                )
                if parent:
                    self.db.execute(
                        "INSERT INTO native_controllers VALUES (?,?)",
                        (parent, installation),
                    )
                    self.db.execute(
                        """UPDATE native_sessions SET renew_until=(
                        SELECT renew_until FROM native_sessions WHERE id=?) WHERE id=?""",
                        (parent, installation),
                    )
            else:
                self.db.execute(
                    "UPDATE native_sessions SET access=?,refresh=?,expires=? WHERE id=?",
                    (hashed(access), hashed(refresh), expires, installation),
                )
        return web.json_response(
            dict(
                subject=identity,
                name=self.names.get(identity, identity),
                issuer=self.issuer,
                installation=installation,
                **self.session_keys(identity, installation),
                access=access,
                refresh=refresh,
                expires=expires,
            )
        )

    def session(self, request):
        bearer = request.headers.get("Authorization", "")
        if not bearer.startswith("Bearer "):
            raise web.HTTPUnauthorized()
        row = self.db.execute(
            "SELECT id,subject,machine,expires FROM native_sessions WHERE access=? AND issuer=? AND MIN(expires,renew_until)>?",
            (hashed(bearer[7:]), self.issuer, time.time()),
        ).fetchone()
        if not row:
            raise web.HTTPUnauthorized()
        return row

    def limit(self, key, limit):
        minute = int(time.monotonic() // 60)
        if minute not in self.attempts:
            self.attempts = {minute: {}}
        hits = self.attempts[minute]
        hits[key] = hits.get(key, 0) + 1
        if hits[key] > limit:
            raise web.HTTPTooManyRequests(headers={"Retry-After": "60"})

    def routes(self, account, same_origin, web_session, full_name=None):
        async def page(request):
            return web.FileResponse(Path(__file__).with_name("device.html"))

        async def native(request):
            if self.db is None:
                raise web.HTTPServiceUnavailable(
                    text="OpenSci account storage is unavailable."
                )
            action = request.match_info["action"]
            browser = action in ("confirm", "devices", "forget")
            if browser:
                same_origin(request)
                user = account(request)
            elif "Origin" in request.headers:
                raise web.HTTPForbidden()
            if request.content_type != "application/json":
                raise web.HTTPUnsupportedMediaType()
            try:
                body = await request.json()
                if not isinstance(body, dict):
                    raise ValueError()
            except (ValueError, RecursionError):
                raise web.HTTPBadRequest() from None
            now = time.monotonic()
            if action == "start":
                self.limit(("start", request.remote), 60)
                machine = body.get("machine")
                proof = body.get("challenge")
                if (
                    not isinstance(machine, str)
                    or not re.fullmatch(r"[\w. -]{1,80}", machine)
                    or not isinstance(proof, str)
                    or not TOKEN.fullmatch(proof)
                ):
                    raise web.HTTPBadRequest()
                self.requests = {
                    k: v for k, v in self.requests.items() if v["end"] > now
                }
                if len(self.requests) >= 2048:
                    raise web.HTTPServiceUnavailable()
                while True:
                    code = "".join(secrets.choice(ALPHABET) for _ in range(8))
                    if code not in self.requests:
                        break
                self.requests[code] = dict(
                    challenge=proof,
                    machine=machine,
                    end=now + PENDING_SECONDS,
                    approved=None,
                    next_poll=now,
                )
                return web.json_response(
                    dict(code=code, expires_in=PENDING_SECONDS, interval=2)
                )
            if action in ("devices", "forget"):
                subject = user["sub"]
                rows = self.db.execute(
                    "SELECT id,machine FROM native_sessions WHERE subject=? AND issuer=? AND renew_until>?",
                    (subject, self.issuer, time.time()),
                ).fetchall()
                if action == "forget":
                    if body.get("id") not in {r[0] for r in rows}:
                        raise web.HTTPForbidden()
                    self.revoke(body["id"])
                    return web.json_response({"ok": True})
                return web.json_response(
                    dict(
                        subject=subject,
                        devices=[dict(id=i, machine=m) for i, m in rows],
                    )
                )
            if action in ("poll", "cancel", "confirm"):
                code = body.get("code")
                if action == "confirm":
                    self.limit(("code", user["sub"]), 12)
                if not isinstance(code, str) or len(code) != 8:
                    raise web.HTTPBadRequest()
                item = self.requests.get(code)
                if not item or item["end"] <= now:
                    self.requests.pop(code, None)
                    raise web.HTTPGone()
                if action == "confirm":
                    if item["approved"] or user["sub"] != body.get("subject"):
                        raise web.HTTPConflict()
                    if body.get("approve") is True:
                        item["approved"] = user
                    elif body.get("approve") is False:
                        del self.requests[code]
                    return web.json_response({"machine": item["machine"]})
                if not secrets.compare_digest(
                    hashed(body.get("verifier")), item["challenge"]
                ):
                    raise web.HTTPForbidden()
                if action == "cancel":
                    del self.requests[code]
                    return web.json_response({"ok": True})
                if item["approved"] is None:
                    if now < item["next_poll"]:
                        raise web.HTTPTooManyRequests()
                    item["next_poll"] = now + 1.5
                    return web.json_response({"pending": True}, status=202)
                del self.requests[code]
                user = item["approved"]
                if user["ended"].is_set() or user["until"] <= now:
                    raise web.HTTPUnauthorized()
                self.names[user['sub']] = user['name']
                return self.issue(user["sub"], item["machine"])
            if action == "claim":
                # A one-use startup handoff for the desktop's trusted controller.
                # The Mac's refresh token stays with the parent installation.
                ticket = self.handoffs.pop(hashed(body.get("ticket")), None)
                if not ticket or ticket[1] < now:
                    raise web.HTTPGone()
                parent = ticket[0]
                row = self.db.execute(
                    "SELECT subject FROM native_sessions WHERE id=? AND issuer=? AND renew_until>?",
                    (parent, self.issuer, time.time()),
                ).fetchone()
                if not row:
                    raise web.HTTPUnauthorized()
                old = self.db.execute(
                    "SELECT child FROM native_controllers WHERE parent=?", (parent,)
                ).fetchone()
                if old:
                    # Rotate the hosting session on restart. The same Mac installation
                    # retains any provider exclusions made on the controller.
                    return self.issue(row[0], "Mac hosting", installation=old[0])
                return self.issue(row[0], "Mac hosting", parent=parent)
            if action == "refresh":
                def renewing():
                    row = self.db.execute(
                        "SELECT id,subject,machine FROM native_sessions WHERE refresh=? AND issuer=? AND renew_until>?",
                        (hashed(body.get("refresh")), self.issuer, time.time()),
                    ).fetchone()
                    if not row:
                        raise web.HTTPUnauthorized()
                    return row

                row = renewing()
                if row[1] not in self.names and full_name:
                    name = await full_name(request.app["http"], row[1])
                    # The device could have been revoked while contacting ORCID.
                    row = renewing()
                    self.names.setdefault(row[1], name or row[1])
                return self.issue(row[1], row[2], row[0])
            if action == "logout" and body.get("refresh"):
                row = self.db.execute(
                    "SELECT id FROM native_sessions WHERE refresh=? AND issuer=?",
                    (hashed(body["refresh"]), self.issuer),
                ).fetchone()
                if row:
                    self.revoke(row[0])
                return web.json_response({"ok": True})
            installation, subject, machine, expires = self.session(request)
            if action in ("web", "status") and subject not in self.names and full_name:
                name = await full_name(request.app["http"], subject)
                installation, subject, machine, expires = self.session(request)
                self.names.setdefault(subject, name or subject)
            if action == "logout":
                self.revoke(installation)
                return web.json_response({"ok": True})
            if (
                action in ("handoff", "web")
                and self.db.execute(
                    "SELECT 1 FROM native_controllers WHERE child=?", (installation,)
                ).fetchone()
            ):
                raise web.HTTPForbidden()
            if action == "handoff":
                self.limit(("handoff", installation), 6)
                self.handoffs = {
                    k: v
                    for k, v in self.handoffs.items()
                    if v[1] > now and v[0] != installation
                }
                ticket = secrets.token_urlsafe(32)
                self.handoffs[hashed(ticket)] = (installation, now + 45)
                return web.json_response({"ticket": ticket})
            if action == "web":
                return web_session(subject, installation)
            if action == "status":
                return web.json_response(
                    dict(
                        issuer=self.issuer,
                        subject=subject,
                        installation=installation,
                        expires=expires,
                        name=self.names.get(subject, subject),
                        **self.session_keys(subject, installation),
                    )
                )
            if self.vault is None:
                raise web.HTTPServiceUnavailable()
            return self.keys(action, body, installation, subject)

        return [
            web.get(BASE, page),
            web.post(
                BASE
                + "/{action:start|poll|cancel|confirm|status|refresh|logout|devices|forget|web|handoff|claim|list|save|register|allow|disconnect|remove|key}",
                native,
            ),
        ]

    def keys(self, action, body, installation, subject):
        from account_keys import encoded

        excluded = {
            r[0]
            for r in self.db.execute(
                "SELECT target FROM native_key_exclusions WHERE installation=?", (installation,)
            )
        }
        if action == "list":
            return web.json_response({"keys": self.inventory(subject, installation)})
        target = checked_target(body.get("target"))
        name = encoded(target)
        if action == "key":
            if name in excluded:
                raise web.HTTPForbidden()
            revision = self.vault.revision(subject, target)
            return web.json_response(
                dict(
                    key=self.vault.open(subject, target, revision),
                    revision=revision,
                    account=self.issuer + "/" + subject,
                    target=target,
                )
            )
        if action == "remove":
            self.vault.remove(subject, target)
        else:
            if action == "register":
                self.vault.save(subject, target, body.get("key"), body.get("default_model") or "")
            elif action == "save":
                self.vault.save(subject, target, body.get("key"))
            else:
                self.vault.revision(subject, target)
            with self.db:
                self.db.execute(
                    "INSERT OR IGNORE INTO native_key_exclusions VALUES (?,?)"
                    if action == "disconnect" else
                    "DELETE FROM native_key_exclusions WHERE installation=? AND target=?",
                    (installation, name),
                )
        return web.json_response({"ok": True})
