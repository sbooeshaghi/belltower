"""Encrypted personal API keys. Controllers resolve revisions for the signed-in owner."""

import base64
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import tempfile
import time
from urllib.parse import urlsplit

from aiohttp import web

from relay import PIN

TOKEN = r"[A-Za-z0-9_-]{43}"
BASE = "/connect/keys"


def checked_target(value):
    if not isinstance(value, dict) or set(value) != {"kind", "id", "provider", "endpoint"}:
        raise web.HTTPBadRequest(text="Invalid provider.")
    if value["kind"] not in ("model", "search", "other") or not all(
        isinstance(value[k], str) and re.fullmatch(r"[\w.-]{1,128}", value[k], re.ASCII)
        for k in ("id", "provider")
    ):
        raise web.HTTPBadRequest(text="Invalid provider.")
    endpoint = value["endpoint"]
    try:
        url = urlsplit(endpoint) if isinstance(endpoint, str) else None
        if (not url or len(endpoint) > 2048 or url.scheme != "https" or not url.hostname
                or url.username is not None or url.password is not None or url.port == 0
                or any(c in "?#\\" or c.isspace() or not c.isprintable() for c in endpoint)):
            raise ValueError()
    except ValueError:
        raise web.HTTPBadRequest(text="A provider needs an HTTPS endpoint.") from None
    return {**value, "endpoint": endpoint.rstrip("/")}


def encoded(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


class AccountKeys:
    def __init__(self, db, key_file, issuer):
        self.db, self.key_file, self.issuer = db, Path(key_file), issuer
        with db:
            db.execute("""CREATE TABLE IF NOT EXISTS account_keys (
                issuer TEXT, subject TEXT, target TEXT, revision TEXT NOT NULL, sealed BLOB NOT NULL,
                PRIMARY KEY (issuer, subject, target))""")
            db.execute("""CREATE TABLE IF NOT EXISTS account_model_connections (
                issuer TEXT, subject TEXT, name TEXT COLLATE NOCASE, target TEXT NOT NULL,
                default_model TEXT NOT NULL, PRIMARY KEY (issuer, subject, name))""")

    def cipher(self, *, create=False):
        # The host-only bundle also runs a fixture router without the optional vault.
        # Only the OpenSci service handling personal keys needs its encryption library.
        try:
            from cryptography.hazmat.primitives.ciphers.aead import AESGCM
        except ImportError:
            raise web.HTTPServiceUnavailable(text="Account key encryption is unavailable.") from None
        path = self.key_file
        try:
            if create and not path.exists():
                if self.db.execute("SELECT 1 FROM account_keys LIMIT 1").fetchone():
                    raise ValueError()
                # Publish a complete private key, including during concurrent first saves.
                with tempfile.NamedTemporaryFile(dir=path.parent) as tmp:
                    tmp.write(AESGCM.generate_key(bit_length=256))
                    tmp.flush()
                    os.fsync(tmp.fileno())
                    try:
                        os.link(tmp.name, path)
                    except FileExistsError:
                        pass
            with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as source:
                info = os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.geteuid():
                    raise ValueError()
                key = source.read(33)
                if len(key) != 32:
                    raise ValueError()
                return AESGCM(key)
        except (OSError, ValueError):
            raise web.HTTPServiceUnavailable(text="The account encryption key is unavailable.") from None

    def targets(self, subject):
        return [json.loads(row[0]) for row in self.db.execute(
            "SELECT target FROM account_keys WHERE issuer=? AND subject=? ORDER BY target",
            (self.issuer, subject))]

    def models(self, subject):
        return dict(self.db.execute(
            "SELECT target, default_model FROM account_model_connections WHERE issuer=? AND subject=?",
            (self.issuer, subject)))

    def save(self, subject, target, key, default_model=None):
        if (not isinstance(key, str) or not key or key.strip() != key or not key.isprintable()
                or len(key.encode()) > 8192):
            raise web.HTTPBadRequest(text="Enter a single-line API key.")
        identity = (self.issuer, subject, encoded(target))
        revision, nonce = secrets.token_urlsafe(32), secrets.token_bytes(12)
        with self.db:
            targets = self.targets(subject)
            if len(targets) >= 128 and target not in targets:
                raise web.HTTPConflict(text="Remove an unused account key first.")
            if default_model is not None:
                if (target["kind"] != "model" or target["provider"] not in ("openai-compatible", "anthropic")
                        or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}", target["id"])
                        or not isinstance(default_model, str) or not default_model.isprintable()
                        or not default_model.strip() or default_model.strip() != default_model
                        or len(default_model.encode()) > 512):
                    raise web.HTTPBadRequest(text="Invalid model connection.")
                # A replacement key keeps the same connection. Never redirect a
                # connection to a different endpoint as a side effect of saving.
                changed = self.db.execute("""INSERT INTO account_model_connections VALUES (?,?,?,?,?)
                    ON CONFLICT(issuer,subject,name) DO UPDATE SET default_model=excluded.default_model
                    WHERE target=excluded.target""",
                    (self.issuer, subject, target["id"], encoded(target), default_model))
                if not changed.rowcount:
                    raise web.HTTPConflict(text="Choose a different provider name.")
            ciphertext = self.cipher(create=True).encrypt(nonce, key.encode(), encoded((*identity, revision)).encode())
            self.db.execute("INSERT OR REPLACE INTO account_keys VALUES (?,?,?,?,?)",
                            (*identity, revision, nonce + ciphertext))

    def remove(self, subject, target):
        with self.db:
            self.db.execute("DELETE FROM account_model_connections WHERE issuer=? AND subject=? AND target=?",
                            (self.issuer, subject, encoded(target)))
            self.db.execute("""DELETE FROM native_key_exclusions WHERE target=? AND installation IN
                             (SELECT id FROM native_sessions WHERE issuer=? AND subject=?)""",
                            (encoded(target),self.issuer,subject))
            self.db.execute("DELETE FROM account_keys WHERE issuer=? AND subject=? AND target=?",
                            (self.issuer, subject, encoded(target)))

    def revision(self, subject, target):
        row = self.db.execute("SELECT revision FROM account_keys WHERE issuer=? AND subject=? AND target=?",
                              (self.issuer, subject, encoded(target))).fetchone()
        if not row:
            raise web.HTTPNotFound(text="Save this account key first.")
        return row[0]

    def open(self, subject, target, revision):
        identity = (self.issuer, subject, encoded(target), revision)
        row = self.db.execute("SELECT sealed FROM account_keys WHERE issuer=? AND subject=? AND target=? AND revision=?",
                              identity).fetchone()
        if not row:
            raise web.HTTPConflict(text="The account key changed. Review API Keys.")
        sealed = row[0]
        cipher = self.cipher()
        from cryptography.exceptions import InvalidTag
        try:
            return cipher.decrypt(sealed[:12], sealed[12:], encoded(identity).encode()).decode()
        except (InvalidTag, ValueError):
            raise web.HTTPServiceUnavailable(text="The account key could not be opened.") from None


def routes(vault, account, same_origin):

    def enabled():
        if vault is None:
            raise web.HTTPServiceUnavailable(text="Account keys require a persistent OpenSci account registry.")

    async def payload(request):
        if request.content_type != "application/json":
            raise web.HTTPUnsupportedMediaType()
        try:
            body = await request.json()
            if not isinstance(body, dict):
                raise ValueError()
            return body
        except (ValueError, RecursionError):
            raise web.HTTPBadRequest(text="Invalid request.") from None

    async def inventory(request):
        person = account(request)
        enabled()
        return web.json_response({"subject": person["sub"], "name": person["name"],
                                  "keys": vault.targets(person["sub"])})

    async def change(request):
        same_origin(request)
        body = await payload(request)
        person = account(request)
        subject = person["sub"]
        if subject != body.get("subject"):
            raise web.HTTPConflict(text="Your signed-in account changed. Reload this page.")
        enabled()
        target = checked_target(body.get("target"))
        action = request.match_info["action"]
        if action == "save":
            vault.save(subject, target, body.get("key"))
        elif action == "remove":
            vault.remove(subject, target)
        return web.json_response({"ok":True})

    return [web.get(BASE + "/list", inventory),
            web.post(BASE + "/{action:save|remove}", change)]
