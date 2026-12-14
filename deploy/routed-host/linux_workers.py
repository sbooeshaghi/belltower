"""Expose the existing private server to its owner and isolate additional workspaces."""
import asyncio
import json
import os
import threading
import subprocess
import time
import tomllib
from pathlib import Path

from aiohttp import web

from workers import Workers


def check_containers(state):
    path = state / "container-socket"
    if not path.exists():
        raise web.HTTPConflict(text="Shared containers are prepared when you create one.")
    # All container subprocesses on this gateway must keep using the engine that owns the volumes.
    os.environ.pop("DOCKER_CONTEXT", None)
    os.environ["DOCKER_HOST"] = "unix://" + path.read_text()
    try:
        engine = subprocess.check_output(["docker", "info", "--format", "{{.ID}}"],
                                         stderr=subprocess.DEVNULL, timeout=8, text=True).strip()
    except (OSError, subprocess.SubprocessError):
        raise web.HTTPServiceUnavailable(text="This host is online. Check that its Docker engine is running and accessible to the Belltower service account.") from None
    if engine != (state / "desktop-engine").read_text():
        raise web.HTTPConflict(text="Select the Docker engine that owns these files.")


class LinuxWorkspaces(Workers):
    def __init__(self, *args, native_url, store, owner, resources=None, **kwargs):
        super().__init__(*args, **kwargs)
        self.config = Path(os.environ["BELLTOWER_CONFIG_DIR"])
        self.provider_dir = self.config
        self.native_url = native_url
        self.personal = store.personal_workspace(owner)
        self.host_folders = store.host_folders(owner) if resources else None
        self.resources = resources
        self.setup_lock = threading.Lock()
        self.prepared = False
        self.home = str(Path.home().resolve())
        self.project_base = str(self.root / "files")
        self.catalog_lock = asyncio.Lock()
        self.engine_lock = asyncio.Lock()
        self.last_engine_check = 0.

    async def bind_personal(self, client):
        url, token = await self.get(self.personal)
        async with client.get(url + "/server/info", headers={"Authorization":"Bearer " + token},
                              allow_redirects=False, timeout=10) as response:
            response.raise_for_status()
            root = (await response.json()).get("workspace_root")
        if root is not None:
            if root not in ("/workspace", "/no-files"):
                raise ValueError("Unknown execution scope on this host.")
            self.project_base = root

    def project(self, space):
        if space == self.host_folders:
            return self.home
        return self.project_base if space == self.personal else "/workspace"

    def controller_connection_args(self):
        # The Linux operator can select a different provider while the service runs.
        return []

    def configured_connection(self):
        try:
            with (self.config / "config.toml").open("rb") as settings:
                return tomllib.load(settings).get("defaults", {}).get("default_connection", self.connection)
        except FileNotFoundError:
            return self.connection

    def participant_folder(self, space):
        if space in (self.personal, self.host_folders):
            return self.config / "chat-participants"
        return super().participant_folder(space)

    def check_containers(self):
        # Only the first shared folder needs an image check. This runs off the
        # event loop, never as part of a presence poll or a private chat read.
        with self.setup_lock:
            if not self.prepared and self.resources:
                try:
                    output = subprocess.check_output(
                        [self.resources / "hostctl", "headless-containers", self.resources, self.root],
                        timeout=900, text=True,
                    )
                    endpoint = json.loads(output)
                    os.environ["PATH"] = str(Path(endpoint["bin"]).parent) + os.pathsep + os.environ["PATH"]
                except (OSError, subprocess.SubprocessError, ValueError, KeyError):
                    raise web.HTTPServiceUnavailable(
                        text="This host couldn’t prepare an isolated folder. Retry or use another host."
                    ) from None
            check_containers(self.root)
            self.prepared = True
            self.last_engine_check = time.monotonic()

    async def get(self, space):
        if space in (self.personal, self.host_folders):
            url = self.native_url + ("/native" if space == self.host_folders else "")
            return url, (self.root / "server.token").read_text().strip()
        async with self.engine_lock:
            if time.monotonic() - self.last_engine_check > 2:
                await asyncio.to_thread(self.check_containers)
        return await super().get(space)

    async def remove(self, space):
        if space in (self.personal, self.host_folders):
            raise web.HTTPForbidden(text="The default host cannot be removed.")
        await asyncio.to_thread(self.check_containers)
        await super().remove(space)
