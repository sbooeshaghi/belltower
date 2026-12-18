"""User service for a private bt-server and its optional OpenSci connector."""
import argparse
import asyncio
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import sys
import time
import uuid

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "reference-host")]
from aiohttp import ClientError, ClientSession, ClientTimeout, web
from desktop_host import save
from headless import prepare, reporter
from host import initialize, invitation_url, serve
from linux_workers import check_containers, managed_isolation
from store import Store


def read(path, default=None):
    try:
        return json.loads(path.read_text())
    except FileNotFoundError:
        return default


def locked(path, *, block=False):
    handle = path.open("a")
    try:
        fcntl.flock(handle, fcntl.LOCK_EX | (0 if block else fcntl.LOCK_NB))
        return handle
    except BaseException:
        handle.close()
        raise


def running(state):
    try:
        locked(state / "service.lock").close()
        return False
    except BlockingIOError:
        return True


def preparing_sandbox(config):
    # Only a live controller may extend the normal startup timeout.
    try:
        with (config / "sandbox/provision.lock").open("rb") as handle:
            fcntl.flock(handle, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    except FileNotFoundError:
        pass
    return False


@contextmanager
def report_service_failure(state):
    error = state / "service-error.json"
    error.unlink(missing_ok=True)
    try:
        yield
    except (OSError, ValueError) as exc:
        save(error, str(exc))
        raise


async def healthy(url, token):
    if not token.is_file():
        return False
    async with ClientSession(timeout=ClientTimeout(total=2), trust_env=False) as http:
        try:
            async with http.get(url + "/connections", allow_redirects=False,
                                headers={"Authorization": "Bearer " + token.read_text().strip()}) as response:
                return response.status == 200
        except (ClientError, OSError, TimeoutError):
            return False


async def routed(args, request_id):
    report = reporter(args.state, request_id=request_id)
    try:
        report("starting")
        # A saved connection may exist before the freshly launched controller
        # has mounted its private volume. Bind to its authenticated API only
        # when it's ready. supervise cancels this task on stop or server exit.
        while not await healthy(args.url, args.token):
            await asyncio.sleep(.25)
        pin, cert, secret = initialize(args.state)
        args.action = "headless"
        args.report = report
        args.native_url = args.url
        os.environ["BELLTOWER_SERVICE_CONFIG"] = str(args.config)
        args.origin = args.manifest["origin"]
        args.image = "belltower-desktop-workspace:" + args.manifest["version"][:16]
        args.server = args.resources.parent / "bt-server"
        os.environ.setdefault("BELLTOWER_HOST_NAME", socket.gethostname())
        await serve(args, args.state, pin, cert, secret)
    except Exception as exc:
        report("error", message=str(exc))


async def supervise(args):
    with locked(args.state / "service.lock"), report_service_failure(args.state):
        (args.state / "headless-status.json").unlink(missing_ok=True)
        with socket.socket() as probe:
            if probe.connect_ex(("127.0.0.1", args.port)) == 0:
                raise ValueError(f"Port {args.port} is already in use. Choose another Belltower server port or stop the process using it.")
        args.token.write_text(str(uuid.uuid4()))
        args.token.chmod(0o600)
        # A native draft may browse this account's home only via the owner route.
        folder = Path.home().resolve()
        env = dict(os.environ, BELLTOWER_SERVICE_CONFIG=str(args.config), BELLTOWER_PROJECT_BASE=str(folder), BELLTOWER_DATA_DIR=str(HERE.parents[1] / "data"),
                   BT_CONTAINER_STATE=str(args.state))
        server = await asyncio.create_subprocess_exec(str(args.resources.parent / "bt-server"),
            "--host", "127.0.0.1", "--port", str(args.port), "--web", "--manage-keys", "--owner-folders",
            "--join-token-file", str(args.token), env=env)
        stop = asyncio.Event()
        for sig in (signal.SIGINT, signal.SIGTERM):
            asyncio.get_running_loop().add_signal_handler(sig, stop.set)
        task, active = None, None
        probe = args.state / "container-check.json"
        try:
            while not stop.is_set() and server.returncode is None and not (args.state / "stop").exists():
                desired = read(args.state / "remote.json")
                if active != desired:
                    if task:
                        task.cancel()
                        await asyncio.gather(task, return_exceptions=True)
                    task = asyncio.create_task(routed(args, desired)) if desired else None
                    active = desired
                    if not desired:
                        (args.state / "headless-status.json").unlink(missing_ok=True)
                check = read(probe)
                if check:
                    try:
                        await asyncio.to_thread(check_containers, args.state)
                        result = ""
                    except (web.HTTPException, OSError) as exc:
                        result = exc.text if isinstance(exc, web.HTTPException) else str(exc)
                    save(args.state / "container-result.json", [check, result])
                    probe.unlink(missing_ok=True)
                try:
                    await asyncio.wait_for(stop.wait(), 0.35)
                except TimeoutError:
                    pass
            if server.returncode is not None and not stop.is_set():
                code = server.returncode
                if code == -signal.SIGILL:
                    raise ValueError("bt-server stopped on SIGILL (illegal instruction). This build may require a newer CPU.")
                reason = signal.Signals(-code).name if code < 0 else f"status {code}"
                raise ValueError(f"bt-server exited with {reason}.")
        finally:
            if task:
                task.cancel()
                await asyncio.gather(task, return_exceptions=True)
            if server.returncode is None:
                server.terminate()
                await server.wait()


def systemd_quote(value, *, expand_env=False):
    value = str(value).replace('\\', '\\\\').replace('"', '\\"').replace('%', '%%')
    value = value.replace('\n', r'\n').replace('\r', r'\r').replace('\t', r'\t')
    if expand_env:
        value = value.replace('$', '$$')
    return '"' + value + '"'


def service_unit(command, env):
    # The account and TLS settings are needed before the launcher can run
    # the controller. Provider credentials stay in their configured sources.
    lines = [
        "[Unit]", "Description=Belltower user server",
        "StartLimitIntervalSec=60", "StartLimitBurst=3",
        "[Service]", "UMask=0077",
    ]
    for name in ("BELLTOWER_CONFIG_DIR", "BELLTOWER_ACCOUNT_DIR", "BELLTOWER_ACCOUNT_ORIGIN",
                 "BELLTOWER_ACCOUNT_CA_FILE", "BELLTOWER_PROVIDER_CA_FILE", "BELLTOWER_AUTH_STORE"):
        if name in env:
            lines.append("Environment=" + systemd_quote(f"{name}={env[name]}"))
    lines.extend([
        "ExecStart=" + " ".join(systemd_quote(arg, expand_env=True) for arg in command),
        "Restart=on-failure", "RestartSec=3",
        "[Install]", "WantedBy=default.target",
    ])
    return "\n".join(lines) + "\n"


def unit_name(state):
    return "belltower-" + hashlib.sha256(os.fsencode(state)).hexdigest()[:12] + ".service"


def start(args):
    with locked(args.state / "start.lock", block=True):
        if running(args.state) and asyncio.run(healthy(args.url, args.token)):
            return
        launcher = Path(os.environ.get("BELLTOWER_SERVICE_LAUNCHER", args.resources.parent / "belltower"))
        failure = args.state / "service-error.json"
        if not running(args.state):
            (args.state / "stop").unlink(missing_ok=True)
            failure.unlink(missing_ok=True)
            # User units survive the terminal. A detached process also works on servers without systemd.
            ctl = ["systemctl", "--user"]
            # Keep scheduled work inside its allocation, including its job environment.
            scheduled = os.environ.get("LSB_JOBID") or os.environ.get("LSF_ENVDIR")
            managed = not scheduled and shutil.which("systemctl") and subprocess.run(
                [*ctl, "show-environment"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
            command = (launcher.absolute(), "service", "run", "--state", args.state)
            env = os.environ.copy()
            for name in ("BELLTOWER_CONFIG_DIR", "BELLTOWER_ACCOUNT_DIR",
                         "BELLTOWER_ACCOUNT_CA_FILE", "BELLTOWER_PROVIDER_CA_FILE"):
                if env.get(name):
                    env[name] = str(Path(env[name]).absolute())
            if managed:
                name = unit_name(args.state)
                units = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "systemd/user"
                units.mkdir(parents=True, exist_ok=True)
                unit = service_unit(command, env)
                path = units / name
                if not path.exists() or path.read_text() != unit:
                    path.write_text(unit)
                    subprocess.run([*ctl, "daemon-reload"], check=True)
                if subprocess.run([*ctl, "is-failed", "--quiet", name]).returncode == 0:
                    subprocess.run([*ctl, "reset-failed", name], check=True)
                subprocess.run([*ctl, "enable", "--now", name], check=True)
            else:
                with (args.state / "service.log").open("ab") as log:
                    subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL,
                                     stdout=log, stderr=log, start_new_session=True)
        started = time.monotonic()
        deadline = started + 10
        announced = False
        while True:
            if running(args.state) and asyncio.run(healthy(args.url, args.token)):
                return
            if reason := read(failure):
                raise ValueError(f"Could not start the private server on {args.url}. {reason}")
            now = time.monotonic()
            if now >= deadline:
                if now - started >= 25 * 60 or not preparing_sandbox(args.config):
                    break
                if not announced:
                    print("Preparing private folders. The first setup may take a few minutes.", file=sys.stderr, flush=True)
                    announced = True
                deadline = now + 10
            time.sleep(.1)
        raise ValueError(f"The private server did not start on {args.url}. "
                         f"Check journalctl --user -u {unit_name(args.state)} or {args.state}/service.log.")


def approval(stage, **details):
    if stage == "approval":
        print(f"Open {details['approval']} on any device.\nMatch code {details['code']} and approve this host.", flush=True)


async def linked_owner(args):
    os.environ.setdefault("BELLTOWER_HOST_NAME", socket.gethostname())
    owner = await prepare(args.state, args.manifest["origin"], *initialize(args.state), None, approval)
    if owner != os.environ.get("BELLTOWER_ACCOUNT_SUBJECT"):
        raise ValueError("Sign in with the ORCID account that owns this host.")
    return owner


async def terminal_chat(args, store, space, owner, root):
    # Resolve only the signed-in owner's root on the private service. A native
    # folder, child agent or foreign ID must never fall back to a host invite.
    async with ClientSession(timeout=ClientTimeout(total=5), trust_env=False) as http:
        async with http.get(args.url + "/chats", allow_redirects=False,
                            headers={"Authorization":"Bearer " + args.token.read_text().strip()}) as reply:
            if reply.status != 200:
                raise ValueError("Could not verify the chat. Check belltower service status.")
            sessions = (await reply.json())["sessions"]
    record = next((s for s in sessions if s["session_id"] == root), None)
    if record is None:
        raise ValueError("Open a chat in an isolated folder and send its first message before inviting.")
    store.import_personal_chats(space, owner, [record])
    if root not in store.visible(space, owner):
        raise ValueError("Only your regular chats can be shared.")
    return record.get("display_name") or root


def invite(args):
    def online():
        request = read(args.state / "remote.json")
        status = read(args.state / "headless-status.json", {})
        if not (request and running(args.state) and status.get("stage") == "online"
                and status.get("request_id") == request and (args.state / "desktop-binding.json").is_file()):
            raise ValueError("Start remote access with belltower host before inviting someone.")
        return request

    request = online()
    owner = asyncio.run(linked_owner(args))
    store = Store(args.state / "access.sqlite")
    native = store.personal_workspace(owner)
    root = os.environ.get("BELLTOWER_INVITE_CHAT")
    if root is not None:
        name = asyncio.run(terminal_chat(args, store, native, owner, root))
        print("Invite to chat · " + "".join(c for c in name if c.isprintable())[:80])
        print("One guest can read and send messages in this chat.")
        print("They can browse and download files in this chat’s isolated folder, if available.")
        if root not in store.human_chats(native):
            print("In an isolated folder, they can also ask @agent to run tools.")
        try:
            if input("Create link? [y/N] ").strip().lower() not in ("y", "yes"):
                return
        except EOFError:
            return
        space = native
    else:
        space = choose_host_access(store, owner, native)
        if not space:
            return
    with locked(args.state / "start.lock", block=True):
        if online() != request:
            raise ValueError("The host connection changed. Try again.")
        binding = read(args.state / "desktop-binding.json")
        path = binding["origin"] + "/connect/" + binding["pin"] + "/workspace"
        print("Share this link privately. It expires in 24 hours.")
        print(invitation_url(path, space, store.invite(space, owner, root=root)))


def choose_host_access(store, owner, native):
    print("Host access allows creating chats. Use /invite inside a chat to share only that conversation.")
    choices = [s for s in store.workspaces(owner, shared_only=True) if s["owner"] == owner and not store.is_host_folder(s["id"])]
    for i, space in enumerate(choices, 1):
        label = ("Shared messages only · no tools or files on this host" if space["id"] == native
                 else f"{space['name']} · includes tools and all files in this isolated folder")
        print(f"{i}. {label}")
    try:
        choice = input("Choose access for a one-time invitation (Enter to cancel) ").strip()
    except EOFError:
        return
    if not choice:
        return
    if choice not in {str(i + 1) for i in range(len(choices))}:
        raise ValueError("No invitation created. Choose a listed number.")
    return choices[int(choice) - 1]["id"]


def remote(args):
    start(args)
    path = args.state / "remote.json"
    with locked(args.state / "start.lock", block=True):
        key = read(path)
        status = read(args.state / "headless-status.json", {})
        if not key or status.get("stage") == "error":
            key = str(uuid.uuid4())
            save(path, key)
    last = None
    deadline = time.monotonic() + 670
    while time.monotonic() < deadline and running(args.state) and read(path) == key:
        status = read(args.state / "headless-status.json", {})
        if status.get("request_id") == key and status != last:
            stage = status["stage"]
            if stage == "approval":
                approval(**status)
            elif stage == "online":
                print("Host online. Sign in to Belltower and choose this host in New chat.")
                binding = read(args.state / "desktop-binding.json")
                if binding:
                    print(binding["origin"] + "/connect/" + binding["pin"] + "/workspace")
                if shutil.which("loginctl"):
                    linger = subprocess.run(["loginctl", "show-user", str(os.getuid()), "-p", "Linger", "--value"],
                                            capture_output=True, text=True)
                    if linger.returncode == 0 and linger.stdout.strip() == "no":
                        print("For access after your last logout, ask an administrator to enable lingering for your account.")
                return
            elif stage == "error":
                raise ValueError(status["message"])
            last = status
        time.sleep(.3)
    raise ValueError("Remote access has not connected. Run belltower host to try again.")


def container_status(args):
    with locked(args.state / "start.lock", block=True):
        key = str(uuid.uuid4())
        save(args.state / "container-check.json", key)
        for _ in range(120):
            result = read(args.state / "container-result.json", [])
            if result and result[0] == key:
                return result[1]
            time.sleep(.1)
    return "The host did not confirm access to isolated folders."


def main():
    os.umask(0o077)
    # The interpreter has initialized. User tools must use their own Python installation.
    os.environ.pop("PYTHONHOME", None)
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=("start", "ensure", "run", "stop", "status", "connect", "disconnect", "containers", "invite"))
    parser.add_argument("resources", type=Path)
    parser.add_argument("state", type=Path)
    parser.add_argument("config", type=Path)
    parser.add_argument("port", type=int)
    parser.add_argument("connection")
    args = parser.parse_args()
    args.state.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.environ["BELLTOWER_CONFIG_DIR"] = str(args.config)
    args.token = args.state / "server.token"
    args.url = f"http://127.0.0.1:{args.port}"
    args.manifest = read(args.resources / "runtime.json")
    if args.action == "run":
        asyncio.run(supervise(args))
    elif args.action in ("start", "ensure"):
        start(args)
        if args.action == "start":
            print("Private Belltower server ready on " + args.url)
    elif args.action == "stop":
        with locked(args.state / "start.lock", block=True):
            (args.state / "stop").touch()
            if shutil.which("systemctl"):
                subprocess.run(["systemctl", "--user", "disable", "--now", unit_name(args.state)],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            for _ in range(100):
                if not running(args.state):
                    break
                time.sleep(.1)
            else:
                raise ValueError("The private server is still stopping.")
        print("Private server stopped.")
    elif args.action == "invite":
        invite(args)
    elif args.action == "connect":
        remote(args)
    elif args.action == "disconnect":
        with locked(args.state / "start.lock", block=True):
            (args.state / "remote.json").unlink(missing_ok=True)
            for _ in range(100):
                if not running(args.state) or not (args.state / "headless-status.json").exists():
                    break
                time.sleep(.1)
            else:
                raise ValueError("The service is still disconnecting from OpenSci.")
        print("Remote access turned off.")
    elif args.action == "containers":
        if managed_isolation(args.resources.parent / "bt-server", args.state):
            print("Isolated folders are prepared when you open them.")
            return
        subprocess.run([args.resources / "hostctl", "headless-containers", args.resources, args.state],
                       check=True, stdout=subprocess.DEVNULL)
        failure = container_status(args) if running(args.state) else None
        if failure:
            raise ValueError(failure)
        print("Shared isolated folders are ready.")
    else:
        ready = running(args.state) and asyncio.run(healthy(args.url, args.token))
        key = read(args.state / "remote.json")
        status = read(args.state / "headless-status.json", {})
        stage = status.get("stage") if key and status.get("request_id") == key else None
        print("Private server:", "running" if ready else "stopped")
        print("Remote access:", (stage or "connecting") if ready and key else "off")
        containers = "automatic"
        if (args.state / "container-socket").is_file():
            containers = (container_status(args) or "enabled") if ready else "configured (server stopped)"
        print("Shared isolated folders:", containers)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        # hostctl and systemctl already wrote their diagnostic to inherited stderr.
        sys.exit(error.returncode if error.returncode > 0 else 1)
    except (OSError, ValueError) as error:
        sys.exit("Belltower: " + str(error))
