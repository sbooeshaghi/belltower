"""Run with the router's Python environment after building bt_inbox.so."""

import asyncio
import base64
import hashlib
import json
import os
from pathlib import Path
import plistlib
import secrets
import shutil
import ssl
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROUTER = HERE.parents[1] / "routed-host"
sys.path.append(str(ROUTER))
import router
from routed_test_client import login, router_fixture
from test_router import PEOPLE


async def run(root):
    # WebKit protects non-exportable CryptoKeys under an app-scoped Keychain
    # item. Ad hoc signatures change on rebuild. Keep this fixture separate
    # from installed apps and previous fixture builds, across two launches.
    name = "MessagesTest" + secrets.token_hex(8)
    app = root / (name + ".app")
    binary = app / "Contents/MacOS" / name
    binary.parent.mkdir(parents=True)
    resources = app / "Contents/Resources"
    resources.mkdir()
    directory = router.HERE.parents[1] / "crates/bt-web/src/workspace/chat-directory.mjs"
    shutil.copyfile(directory, resources / directory.name)
    for script in ("command-line.js", "message-notifications.js"):
        shutil.copyfile(HERE / script, resources / script)
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": "org.belltower.fixture." + name,
        "CFBundleExecutable": name, "CFBundleName": name, "CFBundlePackageType": "APPL",
    }))
    subprocess.run([
        "xcrun", "clang", "-fobjc-arc", "-mmacosx-version-min=13.0",
        "-framework", "Cocoa", "-framework", "WebKit", "-framework", "Security",
        "-framework", "UserNotifications", "messages_test.m", "SatherDock.m",
        "CommandLineTools.m", "WorkspaceDirectory.m", "-o", binary,
    ], cwd=HERE, check=True)
    subprocess.run(["codesign", "--sign", "-", "--options", "runtime", app], check=True)
    build = Path(os.environ.get("BT_ROUTE_BUILD", router.HERE / "build")).resolve()
    assert (build / "bt_inbox.so").is_file(), "Run build-inbox first"
    origin, client, runner, site = await router_fixture(root, build=build)
    await site.start()
    try:
        subject = PEOPLE["first"][0]
        profile = hashlib.sha256((origin + "\n" + subject).encode()).hexdigest()
        cert = ssl.PEM_cert_to_DER_cert((root / "router.pem").read_text())
        async with client() as http:
            for resume in (False, True):
                print("Reopening saved messages" if resume else "Sending a saved message", flush=True)
                auth = await login(http, origin, "first")
                cookie = auth["Cookie"] + "; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=3600"
                payload = dict(origin=origin, profile=profile, subject=subject, cookie=cookie,
                               leaf=base64.b64encode(cert).decode(), resume=resume)
                process = await asyncio.create_subprocess_exec(
                    binary, stdin=asyncio.subprocess.PIPE,
                    env=dict(PATH=os.environ["PATH"], TMPDIR=str(root) + "/"),
                )
                try:
                    await asyncio.wait_for(process.communicate(json.dumps(payload).encode()), 60)
                finally:
                    if process.returncode is None:
                        process.kill()
                        await process.wait()
                    # Wake any outstanding poll on the test router before shutdown.
                    await http.post(origin + "/connect/logout", headers=auth)
                assert process.returncode == 0
    finally:
        await runner.cleanup()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        asyncio.run(run(Path(temp)))
