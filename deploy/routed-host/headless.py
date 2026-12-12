"""Prepare the existing routed gateway for an unattended host."""

import asyncio
import json
import re

from aiohttp import ClientSession

from desktop_host import registered_owner, save
from site_config import ORCID_ID
from store import Store


def reporter(state, *, request_id=None):
    path = state / "headless-status.json"
    previous = None

    def update(stage, **details):
        nonlocal previous
        status = {"stage": stage, **details}
        if request_id:
            status["request_id"] = request_id
        if status != previous:
            save(path, status)
            previous = status

    return update


async def check_worker(image):
    # Exercise the gateway's own socket permissions and the exact worker image.
    probe = await asyncio.create_subprocess_exec(
        "docker", "run", "--rm", "--pull", "never", "-i", "--network", "none", "--read-only",
        "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
        "--entrypoint", "bt-workspace", image, "--project", ".", stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
    try:
        reply, errors = await asyncio.wait_for(probe.communicate(b'{"operation":"validate"}\n'), 45)
    except TimeoutError:
        probe.kill()
        await probe.wait()
        raise ValueError("Docker timed out starting the container runtime.") from None
    if probe.returncode:
        detail = errors.decode(errors="replace").strip()
        raise ValueError("The gateway could not start the container runtime. " + detail[:500])
    try:
        surfaces = json.loads(reply)
    except ValueError:
        surfaces = None
    if not isinstance(surfaces, list):
        raise ValueError("The worker returned an invalid container validation response.")


async def prepare(state, origin, pin, cert, secret, image, update):
    if (state / "desktop-principal.json").exists():
        raise ValueError("This data directory belongs to a local desktop host. Use its Sharing settings.")
    if (state / "access.sqlite").exists():
        Store(state / "access.sqlite").bind_issuer(origin)
    if image is not None:
        await check_worker(image)
    binding = state / "desktop-binding.json"
    if binding.exists():
        known = json.loads(binding.read_text())
        if not isinstance(known, dict):
            raise ValueError("Restore the original host's owner binding.")
        owner = known.get("owner")
        if (known.get("origin") != origin or known.get("pin") != pin
                or not isinstance(owner, str) or not re.fullmatch(ORCID_ID, owner)):
            raise ValueError("Use this host's original router, identity and owner.")
        return owner
    async with ClientSession() as http:
        return await registered_owner(http, origin, state, pin, cert, secret, update, headless=True)
