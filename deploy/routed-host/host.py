"""Connect one team gateway to OpenSci. Every relay stream has one fixed destination."""

import argparse
import asyncio
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import ssl
import subprocess
import sys
import tempfile
from functools import partial
from urllib.parse import urlencode

from aiohttp import ClientError, ClientTimeout, WSMsgType, web

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "reference-host"))
import gateway
from identity import clean_name
from site_config import ORCID_ID, https_origin
from store import Store
from relay import FRAME, until_either


def initialize(state):
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    identity = state / "identity"
    if not identity.exists():
        with tempfile.TemporaryDirectory(dir=state) as tmp:
            directory = Path(tmp) / "identity"
            directory.mkdir(mode=0o700)
            subprocess.run([os.environ.get("BELLTOWER_OPENSSL", "openssl"), "req", "-x509", "-newkey", "ec",
                "-pkeyopt", "ec_paramgen_curve:prime256v1", "-sha256", "-nodes",
                "-days", "730", "-subj", "/CN=workspace.invalid",
                "-addext", "subjectAltName=DNS:workspace.invalid",
                "-addext", "basicConstraints=critical,CA:FALSE",
                "-addext", "extendedKeyUsage=serverAuth", "-keyout", "key.pem",
                "-out", "host.pem"], cwd=directory, check=True, stdout=subprocess.DEVNULL)
            (directory / "enrollment").write_text(secrets.token_urlsafe(32))
            directory.rename(identity)
    cert = ssl.PEM_cert_to_DER_cert((identity / "host.pem").read_text())
    return hashlib.sha256(cert).hexdigest(), cert, (identity / "enrollment").read_text().strip()


class RouterIdentity:
    label = "Sign in with ORCID"

    def __init__(self, origin, pin, enrollment):
        self.issuer, self.pin, self.enrollment = origin, pin, enrollment

    async def session(self, request):
        fields = await request.json()
        code, verifier = fields["code"], fields["verifier"]
        if not all(isinstance(k, str) and re.fullmatch(r"[A-Za-z0-9_-]{43}", k) for k in (code, verifier)):
            raise web.HTTPBadRequest()
        async with request.app["http"].post(
            self.issuer + "/connect/redeem/" + self.pin, data={"code": code, "verifier": verifier},
            headers={"Authorization": "Bearer " + self.enrollment},
            allow_redirects=False, timeout=ClientTimeout(total=12)
        ) as response:
            if response.status != 200:
                raise web.HTTPUnauthorized(text="Sign in again to connect to this host.")
            person = await response.json()
        subject = person.get("sub")
        if (not isinstance(subject, str) or not re.fullmatch(ORCID_ID, subject)
                or person.get("iss") != self.issuer or person.get("aud") != self.pin):
            raise web.HTTPUnauthorized()
        store = request.app["store"]
        name = clean_name(person.get("name")) or subject
        device = request.app.get("desktop")
        actor = device.subject if device and subject == device.owner else subject
        token = store.login(actor, name, initial_owner=None if device else request.app["initial_owner"])
        if device and actor == device.subject:
            device.account = {"subject": actor, "name": name}
        result = web.json_response({"subject": actor, "name": name})
        gateway.cookie(result, gateway.COOKIE, token, 43200)
        return result

    def authorize(self, origin, state, verifier):
        raise web.HTTPNotFound()

    async def identify(self, *args):
        raise web.HTTPNotFound()


async def attach(http, url, auth, local_port):
    try:
        async with http.ws_connect(url, headers=auth, heartbeat=30, max_msg_size=FRAME) as ws:
            reader, writer = await asyncio.open_connection("127.0.0.1", local_port)
            async def to_host():
                async for packet in ws:
                    if packet.type != WSMsgType.BINARY:
                        break
                    writer.write(packet.data)
                    await writer.drain()
            async def to_guest():
                while data := await reader.read(65536):
                    await ws.send_bytes(data)
            try:
                await until_either(to_host(), to_guest())
            finally:
                writer.close()
                await writer.wait_closed()
    except (ClientError, OSError, TimeoutError):
        return


async def connect(http, origin, pin, enrollment, cert, port, on_status=None):
    base = origin.replace("https://", "wss://") + "/connect/"
    auth = {"Authorization": "Bearer " + enrollment}
    control_auth = auth | ({"X-Belltower-Control": "ack-v1"} if on_status else {})
    name = os.environ.get("BELLTOWER_HOST_NAME", "")
    if re.fullmatch(r"[a-zA-Z0-9_. -]{1,80}", name):
        control_auth["X-Belltower-Host-Name"] = name
    delay = 1
    while True:
        streams = set()
        try:
            async with http.ws_connect(base + "control/" + pin, headers=control_auth, heartbeat=30) as ws:
                await ws.send_str(base64.b64encode(cert).decode())
                async for packet in ws:
                    if packet.type != WSMsgType.TEXT:
                        break
                    message = json.loads(packet.data)
                    if on_status and message.get("ready") is True:
                        on_status("online")
                        delay = 1
                        continue
                    ticket = message.get("connect")
                    if not isinstance(ticket, str) or not re.fullmatch(r"[A-Za-z0-9_-]{43}", ticket):
                        break
                    delay = 1
                    task = asyncio.create_task(attach(http, base + "attach/" + pin + "/" + ticket, auth, port))
                    streams.add(task)
                    task.add_done_callback(streams.discard)
        except (ClientError, OSError, ValueError, TimeoutError):
            pass
        finally:
            if on_status:
                on_status("connecting")
            for task in streams:
                task.cancel()
            await asyncio.gather(*streams, return_exceptions=True)
        await asyncio.sleep(delay)
        delay = min(delay * 2, 30)


async def serve(args, state, pin, cert, secret):
    import fcntl
    with (state / "gateway.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise ValueError("Another gateway already runs this host.") from exc
        report = None
        if getattr(args, "action", None) == "headless":
            from headless import prepare, reporter
            report = getattr(args, "report", None) or reporter(state)
            report("starting")
        try:
            if report:
                args.owner = await prepare(state, https_origin(args.origin), pin, cert, secret,
                                           None if getattr(args, "native_url", None) else args.image, report)
            if subject := os.environ.get("BELLTOWER_ACCOUNT_SUBJECT"):
                if args.owner and args.owner != subject:
                    raise ValueError("This host belongs to a different ORCID account.")
                args.owner = subject
            await run_gateway(args, state, pin, cert, secret, report)
        except (ClientError, TimeoutError, OSError, ValueError) as exc:
            if report:
                report("error", message=str(exc) if isinstance(exc, (ValueError, OSError))
                       else "Could not reach OpenSci to register the host. Run belltower host again.")
            raise


def invitation_url(path, space, token):
    return path + "#" + urlencode({"invite": token, "space": space})


async def run_gateway(args, state, pin, cert, secret, report=None):
    origin = https_origin(args.origin)
    device = None
    if getattr(args, "device_port", None) is not None:
        from device import Device
        device = Device(state, origin, pin, cert, secret, owner=args.owner)
    elif not re.fullmatch(ORCID_ID, args.owner or ""):
        raise ValueError("Set --owner to the host owner's ORCID iD.")
    server = Path(args.server).resolve(strict=True)
    signin = RouterIdentity(origin, pin, secret)
    path = origin + "/connect/" + pin + "/workspace"
    store = Store(state / "access.sqlite")
    worker_factory = gateway.Workers
    if getattr(args, "native_url", None):
        from linux_workers import LinuxWorkspaces
        worker_factory = partial(LinuxWorkspaces, native_url=args.native_url, store=store, owner=args.owner, resources=getattr(args, "resources", None))
    app = gateway.application(store,
        partial(gateway.worker_resources, state=state, server=server, image=args.image,
                connection=args.connection, worker_factory=worker_factory),
        origin=origin, signin=signin, initial_owner=device.subject if device else args.owner,
        connection=args.connection, desktop=device,
        credential_command=partial(gateway.run_credential_command, server.with_name("belltower"), state),
        invite_url=partial(invitation_url, path))
    app.router.add_post("/routed/session", signin.session)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    context.load_cert_chain(state / "identity/host.pem", state / "identity/key.pem")
    runner = web.AppRunner(app, access_log=None)
    await runner.setup()
    site = web.TCPSite(runner, "127.0.0.1", 0, ssl_context=context)
    try:
        await site.start()
        if not report:
            print(path, flush=True)
        relay_port = runner.addresses[0][1]
        if device:
            container = getattr(args, "device_container", False)
            local = web.TCPSite(runner, "0.0.0.0" if container else "127.0.0.1",
                                args.device_port, ssl_context=context)
            await local.start()
            local_port = next(port for _, port in runner.addresses if port != relay_port)
            await device.start(app, local_port, relay_port, container=container)
            await asyncio.Future()
        else:
            if report:
                report("connecting")
            await connect(app["http"], origin, pin, secret, cert, relay_port, report)
    finally:
        if device:
            await device.close()
        await runner.cleanup()


async def signed_gateway(args, state, pin, cert, secret):
    # The login helper renews its own installation and terminates on revocation.
    # Keep its credential store separate from all per-workspace profiles.
    os.environ["BELLTOWER_ACCOUNT_ORIGIN"] = https_origin(args.origin)
    os.environ.setdefault("BELLTOWER_ACCOUNT_DIR", str(state / "opensci"))
    ticket = ""
    if args.device_container:
        path = state / "controller.ticket"
        ticket = path.read_text().strip()
        path.unlink()
        if not re.fullmatch(r"[A-Za-z0-9_-]{43}", ticket):
            raise ValueError("Start hosting again from the signed-in Mac.")
    watcher = await asyncio.create_subprocess_exec(
        args.server, "--desktop-account", "controller",
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)
    try:
        watcher.stdin.write((ticket+"\n").encode())
        watcher.stdin.close()
        subject = (await asyncio.wait_for(watcher.stdout.readline(),20)).decode().strip()
        if not re.fullmatch(ORCID_ID,subject) or (args.owner and args.owner != subject):
            raise ValueError("Sign in with the ORCID account that owns this host.")
        os.environ["BELLTOWER_ACCOUNT_SUBJECT"] = subject
        gateway_task = asyncio.create_task(serve(args,state,pin,cert,secret))
        monitor = asyncio.create_task(watcher.wait())
        try:
            done,_ = await asyncio.wait((gateway_task,monitor),return_when=asyncio.FIRST_COMPLETED)
            if monitor in done:
                raise ValueError("The host account has signed out. Sign in to resume hosting.")
            await gateway_task
        finally:
            gateway_task.cancel()
            monitor.cancel()
            await asyncio.gather(gateway_task,monitor,return_exceptions=True)
    finally:
        if watcher.returncode is None:
            watcher.terminate()
        await watcher.wait()


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["enroll", "serve", "desktop", "headless"])
    parser.add_argument("--state", required=True, type=Path)
    parser.add_argument("--origin", default="https://opensci.chat")
    parser.add_argument("--owner")
    parser.add_argument("--device-port", type=int, help="Enable direct access for the desktop app.")
    parser.add_argument("--device-container", action="store_true",
                        help="Use the desktop controller's loopback-only published port.")
    parser.add_argument("--image", default="belltower-workspace")
    parser.add_argument("--connection", default="local")
    parser.add_argument("--server", default=str(gateway.REPO / "target/debug/bt-server"))
    args = parser.parse_args()
    state = args.state.resolve()
    pin, cert, secret = initialize(state)
    if args.action == "enroll":
        print(json.dumps({pin: hashlib.sha256(secret.encode()).hexdigest()}))
    else:
        if args.action == "desktop" and args.device_port is None:
            args.device_port = 0
        asyncio.run(signed_gateway(args, state, pin, cert, secret))
