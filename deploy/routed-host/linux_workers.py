"""Expose the existing private server to its owner and isolate additional workspaces."""
import asyncio
import os
import subprocess
import time
import tomllib
from pathlib import Path

from aiohttp import web

from workers import Workers


def check_containers(state):
    path = state / "container-socket"
    if not path.exists():
        raise web.HTTPConflict(text="Enable shared containers on this host with belltower service containers.")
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
    def __init__(self, *args, native_url, store, owner, **kwargs):
        super().__init__(*args, **kwargs)
        self.config = Path(os.environ["BELLTOWER_CONFIG_DIR"])
        self.provider_dir = self.config
        self.native_url = native_url
        self.personal = store.personal_workspace(owner)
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
        if space == self.personal:
            return self.config / "chat-participants"
        return super().participant_folder(space)

    def check_containers(self):
        check_containers(self.root)

    async def get(self, space):
        if space == self.personal:
            return self.native_url, (self.root / "server.token").read_text().strip()
        async with self.engine_lock:
            if time.monotonic() - self.last_engine_check > 2:
                await asyncio.to_thread(self.check_containers)
                self.last_engine_check = time.monotonic()
        return await super().get(space)

    async def remove(self, space):
        if space == self.personal:
            raise web.HTTPForbidden(text="The default host cannot be removed.")
        await asyncio.to_thread(self.check_containers)
        await super().remove(space)
