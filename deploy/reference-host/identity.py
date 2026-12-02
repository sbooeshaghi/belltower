"""Browser sign-in adapters. Each returns a verified ORCID iD and display name."""

import asyncio
import base64
import hashlib
import re
from urllib.parse import urlencode

from aiohttp import ClientError, ClientTimeout, web

from site_config import CALLBACK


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
        return data.get("orcid"), data.get("name")


class AuthorLink:
    label = "Sign in with ORCID via author.link"

    def __init__(self, issuer):
        self.issuer = issuer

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
