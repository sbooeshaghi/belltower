"""Browser sign-in adapters. Each returns a verified ORCID iD and display name."""

import asyncio
import base64
import hashlib
import re
import time
from urllib.parse import urlencode

from aiohttp import ClientError, ClientTimeout, web

from site_config import CALLBACK, ORCID_ID


def clean_name(name):
    return re.sub(r"[\x00-\x1f\x7f]", " ", name).strip()[:100] if isinstance(name, str) else ""


async def exchange(http, endpoint, form):
    async with http.post(
        endpoint,
        data=form,
        headers={"Accept": "application/json"},
        allow_redirects=False,
        timeout=ClientTimeout(total=15),
    ) as response:
        if response.status >= 500:
            raise web.HTTPBadGateway(text="Sign-in service unavailable. Try again.")
        if response.status != 200:
            raise web.HTTPUnauthorized(
                text="Sign-in could not be confirmed. Try again."
            )
        try:
            payload = await response.json()
        except (ClientError, ValueError):
            raise web.HTTPBadGateway(text="Invalid sign-in response.") from None
        if not isinstance(payload, dict):
            raise web.HTTPBadGateway(text="Invalid sign-in response.")
        return payload


class Orcid:
    label = "Sign in with ORCID"

    def __init__(self, issuer, client_id, secret):
        self.issuer, self.client_id, self.secret = issuer, client_id, secret

    def authorize(self, origin, state, verifier):
        return (
            self.issuer
            + "/oauth/authorize?"
            + urlencode(
                {
                    "client_id": self.client_id,
                    "response_type": "code",
                    "scope": "/authenticate",
                    "redirect_uri": origin + CALLBACK,
                    "state": state,
                }
            )
        )

    async def identify(self, http, origin, query, verifier):
        if "iss" in query and query["iss"] != self.issuer:
            raise web.HTTPUnauthorized()
        code = query.get("code", "")
        if not code or len(code) > 1024:
            raise web.HTTPBadRequest(text="Missing or invalid sign-in code.")
        data = await exchange(
            http,
            self.issuer + "/oauth/token",
            {
                "grant_type": "authorization_code",
                "code": code,
                "redirect_uri": origin + CALLBACK,
                "client_id": self.client_id,
                "client_secret": self.secret,
            },
        )
        subject = data.get("orcid")
        return subject, await self.full_name(http, subject) or clean_name(data.get("name")) or subject

    async def full_name(self, http, subject):
        # A public name is for display only. A private or unavailable record
        # must never block login or change the verified identity.
        if not isinstance(subject, str) or not re.fullmatch(ORCID_ID, subject):
            return ""
        site = "pub.sandbox.orcid.org" if self.issuer == "https://sandbox.orcid.org" else "pub.orcid.org"
        try:
            async with http.get(
                f"https://{site}/v3.0/{subject}/personal-details",
                headers={"Accept": "application/json"}, allow_redirects=False,
                timeout=ClientTimeout(total=2),
            ) as response:
                if response.status == 200:
                    profile = await response.json()
                    fields = profile["name"]
                    if not isinstance(fields, dict):
                        return ""

                    def part(key):
                        field = fields.get(key)
                        return clean_name(field.get("value")) if isinstance(field, dict) else ""

                    given, family = part("given-names"), part("family-name")
                    if given and family:
                        return clean_name(f"{given} {family}")
                    return part("credit-name") or given or family
        except (ClientError, asyncio.TimeoutError, KeyError, TypeError, ValueError):
            pass
        return ""


class AuthorLink:
    """Compatibility adapter for installations using the original author.link handoff."""

    label = "Sign in with ORCID via author.link"

    def __init__(self, issuer):
        self.issuer = issuer
        self.profile_due = {}
        self.profile_tasks = set()

    async def close_profiles(self, app):
        pending = tuple(self.profile_tasks)
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)

    def refresh_names(self, http, store, members):
        now = time.monotonic()
        for member in members:
            subject = member["subject"]
            if not re.fullmatch(ORCID_ID, subject) or now < self.profile_due.get(subject, 0):
                continue
            self.profile_due[subject] = now + 60
            task = asyncio.create_task(self.sync_profile_name(http, store, subject))
            self.profile_tasks.add(task)
            task.add_done_callback(self.profile_tasks.discard)

    async def sync_profile_name(self, http, store, subject):
        name = clean_name(await self.profile_name(http, subject))
        if name:
            store.update_name(subject, name)

    def authorize(self, origin, state, verifier):
        digest = hashlib.sha256(verifier.encode()).digest()
        return (
            self.issuer
            + "/auth/belltower/authorize?"
            + urlencode(
                {
                    "state": state,
                    "code_challenge": base64.urlsafe_b64encode(digest)
                    .rstrip(b"=")
                    .decode(),
                    "code_challenge_method": "S256",
                    "redirect_uri": origin + CALLBACK,
                }
            )
        )

    async def identify(self, http, origin, query, verifier):
        if query.get("iss") != self.issuer:
            raise web.HTTPUnauthorized()
        code = query.get("code", "")
        if not re.fullmatch(r"[A-Za-z0-9_-]{43}", code):
            raise web.HTTPBadRequest()
        data = await exchange(
            http,
            self.issuer + "/auth/belltower/token",
            {
                "grant_type": "authorization_code",
                "code": code,
                "code_verifier": verifier,
                "redirect_uri": origin + CALLBACK,
            },
        )
        if data.get("iss") != self.issuer or data.get("aud") != origin:
            raise web.HTTPUnauthorized()
        return data.get("sub"), data.get("name")

    async def profile_name(self, http, subject):
        timeout = ClientTimeout(total=4)
        try:
            async with http.head(
                self.issuer + "/" + subject, allow_redirects=False, timeout=timeout
            ) as response:
                path = response.headers.get("Location", "")
                if response.status != 302 or not re.fullmatch(
                    r"/[A-Za-z0-9_.-]+", path
                ):
                    return
            async with http.get(
                self.issuer + "/api/getAuthor" + path,
                allow_redirects=False,
                timeout=timeout,
            ) as response:
                if response.status != 200:
                    return
                profile = await response.json()
            if (
                isinstance(profile, dict)
                and profile.get("orcid") == subject
                and profile.get("userName") == path[1:]
            ):
                credit = profile.get("creditName")
                return (credit.strip() if isinstance(credit, str) else "") or path[1:]
        except (ClientError, asyncio.TimeoutError, ValueError):
            # An unavailable public profile leaves the last verified name in place.
            return
