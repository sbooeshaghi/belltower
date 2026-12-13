"""Pair one computer with an ORCID account and run the ordinary routed gateway."""

import asyncio
import base64
import hashlib
import json
import os
import re
import secrets
import subprocess
import tempfile
import time
from urllib.parse import urlencode

from aiohttp import ClientError, ClientTimeout

from enrollment import signed_request
from site_config import ORCID_ID


def save(path, value):
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as file:
        json.dump(value, file)
    os.replace(file.name, path)


def pairing(origin, state, pin, cert, secret):
    verifier = secrets.token_urlsafe(32)
    challenge = hashlib.sha256(verifier.encode()).hexdigest()
    credential = hashlib.sha256(secret.encode()).hexdigest()
    sig = subprocess.run(
        [os.environ.get("BELLTOWER_OPENSSL", "openssl"), "dgst", "-sha256", "-sign", str(state / "identity/key.pem")],
        input=signed_request(origin, pin, challenge, credential),
        stdout=subprocess.PIPE,
        check=True,
    )
    return (
        origin + "/connect/desktop#" + urlencode({"pin": pin, "challenge": challenge}),
        {
            "verifier": verifier,
            "credential": credential,
            "cert": base64.b64encode(cert).decode(),
            "signature": base64.b64encode(sig.stdout).decode(),
        },
    )


async def identity(http, origin, pin, secret):
    async with http.get(
        origin + "/connect/desktop/hosts/" + pin,
        headers={"Authorization": "Bearer " + secret},
        allow_redirects=False, timeout=ClientTimeout(total=12),
    ) as response:
        if response.status == 404:
            return None
        if response.status != 200:
            raise ValueError(
                "OpenSci could not verify this computer’s host credential."
            )
        return await response.json()


async def registered_owner(http, origin, state, pin, cert, secret, update, *, headless=False):
    known = await identity(http, origin, pin, secret)
    if known is None:
        if headless and (state / "access.sqlite").exists():
            raise ValueError("Restore this host's original router registration to reopen its workspaces.")
        owner = await pair(http, origin, state, pin, cert, secret, update, headless=headless)
    else:
        owner = known.get("owner")
    if not isinstance(owner, str) or not re.fullmatch(ORCID_ID, owner):
        raise ValueError("The router needs a verified owner ORCID for this registered host.")
    if os.environ.get("BELLTOWER_ACCOUNT_SUBJECT",owner) != owner:
        raise ValueError("Approve this host with the signed-in ORCID account.")
    save(state / "desktop-binding.json", {"origin": origin, "pin": pin, "owner": owner})
    return owner


async def pair(http, origin, state, pin, cert, secret, update, *, headless=False):
    async with http.get(origin + "/connect/desktop", allow_redirects=False, timeout=ClientTimeout(total=12)) as response:
        if response.status != 200:
            raise ValueError("This router has not enabled desktop host registration.")
    url, fields = pairing(origin, state, pin, cert, secret)
    update(
        "approval",
        approval=url + ("&client=headless" if headless else ""),
        code=hashlib.sha256(fields["verifier"].encode()).hexdigest()[:8].upper(),
    )
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        try:
            async with http.post(
                origin + "/connect/desktop/claim", data=fields, allow_redirects=False, timeout=ClientTimeout(total=12)
            ) as response:
                if response.status == 200:
                    return (await response.json())["owner"]
                if response.status != 202:
                    raise ValueError(
                        "Registration was declined. Start host setup again."
                    )
        except (ClientError, TimeoutError):
            # The router may have committed the registration before the reply was lost.
            try:
                known = await identity(http, origin, pin, secret)
                if known:
                    return known["owner"]
            except (ClientError, TimeoutError):
                pass
        await asyncio.sleep(2)
    raise ValueError("Host approval expired. Start host setup again.")
