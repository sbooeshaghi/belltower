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

from aiohttp import ClientError, ClientSession, ClientTimeout

from enrollment import signed_request
from site_config import ORCID_ID, https_origin


def save(path, value):
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as file:
        json.dump(value, file)
    os.replace(file.name, path)


def pairing(origin, state, pin, cert, secret):
    verifier = secrets.token_urlsafe(32)
    challenge = hashlib.sha256(verifier.encode()).hexdigest()
    credential = hashlib.sha256(secret.encode()).hexdigest()
    sig = subprocess.run(
        ["openssl", "dgst", "-sha256", "-sign", str(state / "identity/key.pem")],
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
        allow_redirects=False,
    ) as response:
        if response.status == 404:
            return None
        if response.status != 200:
            raise ValueError(
                "OpenSci could not verify this computer’s host credential."
            )
        return await response.json()


async def pair(http, origin, state, pin, cert, secret, update):
    async with http.get(origin + "/connect/desktop", allow_redirects=False) as response:
        if response.status != 200:
            raise ValueError("This router has not enabled desktop host registration.")
    url, fields = pairing(origin, state, pin, cert, secret)
    update(
        "approval",
        approval=url,
        code=hashlib.sha256(fields["verifier"].encode()).hexdigest()[:8].upper(),
    )
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        try:
            async with http.post(
                origin + "/connect/desktop/claim", data=fields, allow_redirects=False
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


async def desktop(args, state, pin, cert, secret, serve):
    origin = https_origin(args.origin)
    workspace = origin + "/connect/" + pin + "/workspace"

    def update(stage, **details):
        save(
            state / "desktop-status.json",
            dict(stage=stage, workspace=workspace, **details),
        )

    update("connecting")
    try:
        async with ClientSession(timeout=ClientTimeout(total=12)) as http:
            known = await identity(http, origin, pin, secret)
            if known and known.get("online"):
                update("external")
                return
            if known:
                owner = known["owner"]
            else:
                if (state / "access.sqlite").exists() or (
                    state / "desktop-binding.json"
                ).exists():
                    raise ValueError(
                        "This existing workspace must reconnect to its original registered host."
                    )
                owner = await pair(http, origin, state, pin, cert, secret, update)
        if not isinstance(owner, str) or not re.fullmatch(ORCID_ID, owner):
            raise ValueError(
                "The router operator must associate this previously enrolled host with its owner."
            )
        binding = {"origin": origin, "pin": pin, "owner": owner}
        path = state / "desktop-binding.json"
        if path.exists() and json.loads(path.read_text()) != binding:
            raise ValueError(
                "The host identity or owner differs from this installation."
            )
        if (
            (state / "access.sqlite").exists()
            and not path.exists()
            and not (known and known.get("operator_enrolled"))
        ):
            raise ValueError(
                "Existing workspace data requires its original owner binding."
            )
        save(path, binding)
        (state / "provider").mkdir(mode=0o700, exist_ok=True)
        args.owner = owner
        update("connecting")
        await serve(args, state, pin, cert, secret, update)
    except (
        ValueError,
        OSError,
        TimeoutError,
        ClientError,
        subprocess.SubprocessError,
    ) as exc:
        detail = (
            str(exc)
            if isinstance(exc, ValueError)
            else "Could not start the host. Check your connection and try again."
        )
        update("error", message=detail)
        raise
