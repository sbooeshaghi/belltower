"""Isolated analysis controllers and one fileless message journal per host."""

import asyncio
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import uuid
from contextlib import contextmanager
from pathlib import Path

from store import read_journal
from workspace_network import start_worker

REPO = Path(__file__).resolve().parents[2]
MESSAGES = "messages"


@contextmanager
def removal_claim(folder):
    """Fence the controller and every NFS reader until the folder is retired."""
    import fcntl

    if folder.is_symlink():
        raise OSError("Invalid workspace folder.")
    if not folder.exists():
        yield
        return
    fd = os.open(folder / "journal.sqlite.controller.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "r+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        # Same atomic namespace as store._node_claim and bt-session. Never
        # replace a live or orphaned boot claim, even on local-only NFS locks.
        link = folder / "journal.sqlite.node"
        try:
            link.symlink_to("bt-removing")
        except FileExistsError:
            if os.readlink(link) != "bt-removing":
                raise OSError("The workspace journal is still claimed.") from None
        yield


def directory_ready(db, *, activity=False):
    """A stopped journal can predate the controller's first upgrade."""
    views = {row[0] for row in db.execute(
        "SELECT name FROM sqlite_master WHERE type='view' AND name IN ('host_chat_directory', 'host_message_activity')"
    )}
    if "host_chat_directory" in views and (not activity or "host_message_activity" in views):
        return True
    # A new journal may still be empty. Never migrate a journal on a directory read.
    if not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='sessions'").fetchone():
        return False
    definitions = (REPO / "crates/bt-session/src/store/host_views.sql").read_text()
    db.executescript(definitions.replace("CREATE VIEW", "CREATE TEMP VIEW"))
    return True


class WorkspaceStartError(RuntimeError):
    """The authenticated gateway could not start the workspace runtime."""


class Workers:
    def __init__(self, root, client, *, server, image, connection):
        self.root, self.client = Path(root), client
        self.server, self.image, self.connection = server, image, connection
        self.provider_dir = self.root / "provider"
        self.active = {}
        self.starting = {}
        self.lock = asyncio.Lock()
        self.message_lock = asyncio.Lock()

    def controller_connection_args(self):
        return ["--connection", self.connection]

    async def docker(self, *args):
        proc = await asyncio.create_subprocess_exec(
            "docker",
            *args,
            stdout=asyncio.subprocess.DEVNULL,
            stderr=asyncio.subprocess.DEVNULL,
        )
        try:
            return await asyncio.wait_for(proc.wait(), 45)
        except asyncio.TimeoutError:
            proc.kill()
            await proc.wait()
            raise

    def controller_config(self, space):
        config = self.root / space / "config"
        config.mkdir(parents=True, exist_ok=True, mode=0o700)
        for name in ("auth.json", "config.toml"):
            target = config / name
            # The operator can configure the installation after its first workspace starts.
            if not os.path.lexists(target):
                target.symlink_to(os.path.relpath(self.provider_dir / name, config))
        return config

    def conversation_rows(self, space):
        """Read a container workspace's session projection without starting its controller."""
        database = self.root / str(uuid.UUID(space)) / "journal.sqlite"
        if not database.is_file():
            return []
        with read_journal(database) as db:
            db.row_factory = sqlite3.Row
            if not directory_ready(db):
                return []
            return [dict(row) for row in db.execute(
                "SELECT session_id, display_name, updated_at, project_root, empty FROM host_chat_directory"
            )]

    def prepare(self, space):
        # Start only a newly authorized sandbox, while the client reconnects.
        # The first request joins this startup. Later requests can retry a failure.
        if str(uuid.UUID(space)) != space or space in self.starting:
            return

        def finished(task):
            self.starting.pop(space, None)
            if not task.cancelled():
                task.exception()  # No waiter if the user left during startup.

        task = self.starting[space] = asyncio.create_task(self._open(space))
        task.add_done_callback(finished)

    async def get(self, space):
        if str(uuid.UUID(space)) != space:
            raise ValueError("Invalid workspace.")
        try:
            startup = self.starting.get(space)
            if startup:
                return await asyncio.shield(startup)
            return await self._open(space)
        except (OSError, RuntimeError, subprocess.SubprocessError, ValueError) as error:
            raise WorkspaceStartError() from error

    def message_activity(self, roots, subject):
        """Project activity for authorized pairs only, even when the journal is stopped."""
        database = self.root / MESSAGES / "journal.sqlite"
        if not roots or not database.is_file():
            return []
        with read_journal(database) as db:
            # A new controller may still be initializing the journal.
            if not directory_ready(db, activity=True):
                return []
            return db.execute(
                """SELECT s.session_id,s.updated_at,
                   (SELECT m.seq_id FROM host_message_activity m
                    WHERE m.session_id=s.session_id AND m.participant <> ?
                    ORDER BY m.seq_id DESC LIMIT 1)
                   FROM host_chat_directory s WHERE NOT s.empty
                     AND s.session_id IN (SELECT value FROM json_each(?))""",
                (subject, json.dumps(list(roots))),
            ).fetchall()

    async def messages(self):
        # Never wait for image setup, an engine check or a project worker.
        try:
            return await self._open(MESSAGES)
        except (OSError, RuntimeError, ValueError) as error:
            raise WorkspaceStartError("The host could not open its message journal.") from error

    def managed_state(self, space):
        return None

    async def _container(self, space):
        container = "bt-space-" + space
        if await self.docker("container", "inspect", container):
            result = await self.docker(
                "create",
                "--name",
                container,
                "--label",
                "belltower.workspace=" + space,
                "--init",
                "--network",
                "none",
                "--read-only",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges:true",
                "--memory",
                "512m",
                "--memory-swap",
                "512m",
                "--cpus",
                "1",
                "--pids-limit",
                "128",
                "--tmpfs",
                "/tmp:rw,nosuid,nodev,size=128m",
                "--mount",
                "type=volume,src=" + container + "-files,dst=/workspace",
                "--log-opt",
                "max-size=5m",
                "--log-opt",
                "max-file=2",
                self.image,
            )
            if result:
                raise RuntimeError("Workspace container could not be created.")
        network = os.environ.get("BT_WORKSPACE_NETWORK", "controlled")
        await asyncio.to_thread(start_worker, container, "offline" if network == "controlled" else network)
        return container

    async def _open(self, space):
        async with self.message_lock if space == MESSAGES else self.lock:
            current = self.active.get(space)
            if current and current[0].returncode is None:
                return current[1:]
            folder = self.root / space
            folder.mkdir(parents=True, exist_ok=True, mode=0o700)
            state = None if space == MESSAGES else self.managed_state(space)
            if space == MESSAGES:
                config = folder / "config"
                config.mkdir(mode=0o700, exist_ok=True)
                args = ["--messages-only"]
            else:
                config = self.controller_config(space)
                args = ["--web", *self.controller_connection_args()]
                if state is None:
                    args.extend(["--workspace-container", await self._container(space)])
                else:
                    state.mkdir(mode=0o700, exist_ok=True)
                    args.extend(["--isolated-state", str(state)])
            # A native trace freezes uncompressed evidence before packing the ZIP.
            # Keep controller scratch on the site's private disk, outside /workspace.
            scratch = folder / "tmp"
            scratch.mkdir(mode=0o700, exist_ok=True)
            # Each controller starts with a fresh secret known only to this gateway.
            secret = str(uuid.uuid4())
            token_file = folder / "controller.token"
            token_file.write_text(secret)
            token_file.chmod(0o600)
            database = folder / "journal.sqlite"
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            url = "http://127.0.0.1:" + str(port)
            with (folder / "controller.log").open("ab") as log:
                proc = await asyncio.create_subprocess_exec(
                    str(self.server),
                    "--host",
                    "127.0.0.1",
                    "--port",
                    str(port),
                    *args,
                    "--database",
                    str(database),
                    "--join-token-file",
                    str(token_file),
                    env={
                        **os.environ,
                        "TMPDIR": str(scratch),
                        "BT_WORKSPACE_NETWORK": os.environ.get("BT_WORKSPACE_NETWORK", "controlled"),
                        "BT_CONTAINER_STATE": str(self.root.resolve()),
                        "BELLTOWER_CONFIG_DIR": str(config),
                        "BELLTOWER_DATA_DIR": str(REPO / "data"),
                        "BELLTOWER_AUTH_STORE": "file",
                    },
                    stdout=log,
                    stderr=log,
                )
            try:
                # The first managed launch can fetch and verify the site launcher.
                for _ in range(600 if state is not None else 100):
                    if proc.returncode is not None:
                        break
                    try:
                        async with self.client.get(
                            url + ("/health" if space == MESSAGES else "/connections"),
                            headers={"Authorization": "Bearer " + secret},
                        ) as response:
                            if response.status == 200:
                                self.active[space] = proc, url, secret
                                return url, secret
                    except OSError:
                        pass
                    await asyncio.sleep(0.1)
                raise RuntimeError("Workspace controller could not start.")
            except BaseException:
                if proc.returncode is None:
                    proc.terminate()
                await proc.wait()
                raise

    async def remove(self, space):
        if str(uuid.UUID(space)) != space:
            raise ValueError("Invalid workspace.")
        startup = self.starting.get(space)
        if startup:
            await asyncio.gather(asyncio.shield(startup), return_exceptions=True)
        async with self.lock:
            current = self.active.pop(space, None)
            if current and current[0].returncode is None:
                current[0].terminate()
                await current[0].wait()
            folder = self.root / space
            retired = self.root / (".removing-" + space)
            # Once renamed, controller shutdown and external resource removal
            # have succeeded. A partial rmtree may already have removed the pin.
            if not retired.exists():
                with removal_claim(folder):
                    if self.managed_state(space) is None:
                        await self._remove_container(space)
                    if not folder.exists():
                        return
                    folder.rename(retired)
            elif folder.exists():
                raise OSError("Workspace removal conflicts with an existing folder.")
            await asyncio.to_thread(shutil.rmtree, retired)

    async def _remove_container(self, space):
        name = "bt-space-" + space
        for kind, resource in (("container", name), ("volume", name + "-files")):
            # An empty, successful list also covers a workspace closed before first use.
            proc = await asyncio.create_subprocess_exec(
                "docker", kind, "ls", *(["-a"] if kind == "container" else []),
                "--format", "{{.Names}}" if kind == "container" else "{{.Name}}",
                stdout=asyncio.subprocess.PIPE,
            )
            output, _ = await proc.communicate()
            if proc.returncode:
                raise RuntimeError("Cannot list workspace resources.")
            if resource in output.decode().splitlines():
                args = ["-f"] if kind == "container" else []
                if await self.docker(kind, "rm", *args, resource):
                    raise RuntimeError("Workspace cleanup needs to be retried.")

    async def close(self):
        await asyncio.gather(*self.starting.values(), return_exceptions=True)
        for proc, _, _ in self.active.values():
            if proc.returncode is None:
                proc.terminate()
        await asyncio.gather(*(proc.wait() for proc, _, _ in self.active.values()))
