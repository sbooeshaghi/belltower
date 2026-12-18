"""Expose the existing private server to its owner and isolate additional workspaces."""
import asyncio
import json
import logging
import os
import subprocess
import sys
import threading
import time
import tomllib
from pathlib import Path

from aiohttp import web

from workers import Workers


def engine_bound(state):
    return (state / "desktop-engine").exists() or (state / "container-socket").exists()


def managed_isolation(server, state):
    # Existing volumes must stay on their original engine, even after a site change.
    if sys.platform != "linux":
        return False
    if engine_bound(state):
        if "LSB_JOBID" in os.environ or "LSF_ENVDIR" in os.environ:
            raise ValueError("Reopen isolated folders on their original host.")
    else:
        try:
            result = subprocess.check_output([server, "--isolation-probe"], timeout=60, text=True).strip()
        except subprocess.TimeoutExpired:
            raise ValueError("This host timed out checking isolated folders.") from None
        if result == "managed":
            return True
        if result != "engine":
            raise ValueError("Unexpected isolation probe response.")
    if any(state.glob("????????-????-????-????-????????????/isolation")):
        raise ValueError("This host cannot open its existing isolated folders.")
    return False


def check_containers(state):
    path = state / "container-socket"
    if not path.exists():
        raise web.HTTPConflict(text="Isolated folders are prepared when you create one.")
    # All container subprocesses on this gateway must keep using the engine that owns the volumes.
    os.environ.pop("DOCKER_CONTEXT", None)
    os.environ["DOCKER_HOST"] = "unix://" + path.read_text()
    try:
        engine = subprocess.check_output(["docker", "info", "--format", "{{.ID}}"],
                                         stderr=subprocess.DEVNULL, timeout=8, text=True).strip()
    except (OSError, subprocess.SubprocessError):
        raise web.HTTPServiceUnavailable(text="This host is online but cannot open isolated folders. Check the host service and retry.") from None
    if engine != (state / "desktop-engine").read_text():
        raise web.HTTPConflict(text="Restore the original storage for these isolated folders.")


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
        self.managed = None
        self.home = str(Path.home().resolve())
        self.project_base = str(self.root / "files")
        self.model_only_chats = set()
        self.catalog_lock = asyncio.Lock()
        self.engine_lock = asyncio.Lock()
        self.last_engine_check = 0.

    async def bind_personal(self, client):
        url, token = await self.get(self.personal)
        headers = {"Authorization": "Bearer " + token}
        async with client.get(url + "/server/info", headers=headers, allow_redirects=False, timeout=10) as response:
            response.raise_for_status()
            root = (await response.json()).get("workspace_root")
        if root is None:
            return
        if root not in ("/workspace", "/no-files"):
            raise ValueError("Unknown execution scope on this host.")
        if root == "/workspace":
            # New roots use the isolated workspace. The attached chat-only
            # journal has a fixed set of roots for this controller's lifetime.
            async with client.get(url + "/sessions", headers=headers, allow_redirects=False, timeout=10) as response:
                if response.status != 200:
                    raise ValueError("Cannot verify personal chat access.")
                sessions = (await response.json())["sessions"]
            if not isinstance(sessions, list):
                raise ValueError("Cannot verify personal chat access.")
            for session in sessions:
                folder = session["project_root"]
                if folder == "/no-files":
                    self.model_only_chats.add(session["session_id"])
                elif folder != "/workspace" and not folder.startswith("/workspace/"):
                    raise ValueError("Unknown personal chat folder.")
        self.project_base = root

    def project(self, space, root=None):
        if space == self.host_folders:
            return self.home
        if space == self.personal:
            return "/no-files" if root in self.model_only_chats else self.project_base
        return "/workspace"

    def controller_connection_args(self):
        # The Linux operator can select a different provider while the service runs.
        return []

    def configured_connection(self):
        try:
            with (self.config / "config.toml").open("rb") as settings:
                return tomllib.load(settings).get("defaults", {}).get("default_connection", self.connection)
        except FileNotFoundError:
            return self.connection

    def check_containers(self):
        # Only the first shared folder needs an image check. This runs off the
        # event loop, never as part of a presence poll or a private chat read.
        with self.setup_lock:
            if self.managed:
                return
            try:
                if self.managed is None and self.resources:
                    if managed_isolation(self.server, self.root):
                        self.managed = True
                        return
                    output = subprocess.check_output(
                        [self.resources / "hostctl", "headless-containers", self.resources, self.root],
                        timeout=900, text=True,
                    )
                    endpoint = json.loads(output)
                    os.environ["PATH"] = str(Path(endpoint["bin"]).parent) + os.pathsep + os.environ["PATH"]
                check_containers(self.root)
            except (OSError, subprocess.SubprocessError, ValueError, KeyError, web.HTTPException) as error:
                if not self.resources and isinstance(error, web.HTTPConflict):
                    raise
                logging.exception("Shared folder setup failed")
                raise web.HTTPServiceUnavailable(
                    text="This host couldn’t prepare an isolated folder. Retry or use another host."
                ) from None
            self.managed = False
            self.last_engine_check = time.monotonic()

    def managed_state(self, space):
        folder = self.root / space
        state = folder / "isolation"
        if self.managed is None or state.is_symlink() or folder.is_symlink():
            raise RuntimeError("Invalid isolated folder.")
        if self.managed:
            missing_pin = (folder / "journal.sqlite").exists() and not (state / "managed.json").is_file()
            if engine_bound(self.root) or missing_pin:
                raise RuntimeError("This host cannot open the original folder.")
            return state.absolute()
        if state.exists():
            raise RuntimeError("This host cannot open the original folder.")
        return None

    async def get(self, space):
        if space in (self.personal, self.host_folders):
            url = self.native_url + ("/native" if space == self.host_folders else "")
            return url, (self.root / "server.token").read_text().strip()
        async with self.engine_lock:
            if self.managed is None or (not self.managed and time.monotonic() - self.last_engine_check > 2):
                await asyncio.to_thread(self.check_containers)
        return await super().get(space)

    async def remove(self, space):
        if space in (self.personal, self.host_folders):
            raise web.HTTPForbidden(text="The default host cannot be removed.")
        await asyncio.to_thread(self.check_containers)
        await super().remove(space)
