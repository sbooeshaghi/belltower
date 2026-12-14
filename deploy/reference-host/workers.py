"""One native Belltower server, journal and analysis container per workspace."""

import asyncio
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from workspace_network import start_worker

REPO = Path(__file__).resolve().parents[2]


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

    def controller_connection_args(self):
        return ["--connection", self.connection]

    def participant_folder(self, space):
        return self.root / space / "config" / "chat-participants"

    def set_participants(self, space, chat, members):
        folder = self.participant_folder(space)
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        path = folder / (str(uuid.UUID(chat)) + ".json")
        names = {member["subject"]: member["name"] for member in members}
        content = json.dumps(names, ensure_ascii=False, sort_keys=True)
        if path.exists() and path.read_text() == content:
            return
        with tempfile.NamedTemporaryFile("w", dir=folder, delete=False) as tmp:
            tmp.write(content)
        os.replace(tmp.name, path)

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
        with closing(sqlite3.connect(database.resolve().as_uri() + "?mode=ro", uri=True)) as db:
            db.row_factory = sqlite3.Row
            # A stopped controller may not have created the listing table yet.
            titles = db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='chat_titles'").fetchone()
            title = "COALESCE((SELECT title FROM chat_titles WHERE session_id=sessions.session_id),display_name)" if titles else "display_name"
            return [dict(row) for row in db.execute(
                f"""SELECT session_id, {title} AS display_name, updated_at, project_root FROM sessions
                   WHERE parent_session_id IS NULL AND (display_name IS NOT NULL OR EXISTS
                     (SELECT 1 FROM events WHERE events.session_id = sessions.session_id))"""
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

    async def _open(self, space):
        async with self.lock:
            current = self.active.get(space)
            if current and current[0].returncode is None:
                return current[1:]
            folder = self.root / space
            folder.mkdir(parents=True, exist_ok=True, mode=0o700)
            config = self.controller_config(space)
            # A native trace freezes uncompressed evidence before packing the ZIP.
            # Keep controller scratch on the site's private disk, outside /workspace.
            scratch = folder / "tmp"
            scratch.mkdir(mode=0o700, exist_ok=True)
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
            await asyncio.to_thread(
                start_worker, container, os.environ.get("BT_WORKSPACE_NETWORK", "offline")
            )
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
                    "--web",
                    *self.controller_connection_args(),
                    "--database",
                    str(database),
                    "--workspace-container",
                    container,
                    "--join-token-file",
                    str(token_file),
                    env={
                        **os.environ,
                        "TMPDIR": str(scratch),
                        "BELLTOWER_CONFIG_DIR": str(config),
                        "BELLTOWER_PARTICIPANT_DIR": str(config / "chat-participants"),
                        "BELLTOWER_DATA_DIR": str(REPO / "data"),
                        "BELLTOWER_AUTH_STORE": "file",
                    },
                    stdout=log,
                    stderr=log,
                )
            try:
                for _ in range(100):
                    if proc.returncode is not None:
                        break
                    try:
                        async with self.client.get(
                            url + "/connections",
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
            folder = self.root / space
            if folder.exists():
                await asyncio.to_thread(shutil.rmtree, folder)

    async def close(self):
        await asyncio.gather(*self.starting.values(), return_exceptions=True)
        for proc, _, _ in self.active.values():
            if proc.returncode is None:
                proc.terminate()
        await asyncio.gather(*(proc.wait() for proc, _, _ in self.active.values()))
