"""Exercise a fresh desktop runtime on an isolated Docker engine in CI."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def run(helper, resources, state, command):
    output = subprocess.check_output([helper, command, resources, state], text=True)
    return json.loads(output)


def wait_for(helper, resources, state, stage):
    for _ in range(45):
        info = run(helper, resources, state, "status")
        if info["stage"] == stage:
            return info
        if info["stage"] == "error":
            raise RuntimeError(info.get("message"))
        time.sleep(1)
    raise RuntimeError(f"Gateway did not reach {stage}")


def main(helper, resources):
    version = json.loads((resources / "runtime.json").read_text())["version"][:16]
    worker = "belltower-desktop-workspace:" + version
    host = "belltower-desktop-host:" + version
    probe = subprocess.check_output(
        ["docker", "run", "--rm", "--network", "none", "-i", worker, "bt-workspace", "--project", "."],
        input=b'{"operation":"validate"}\n',
    )
    if not isinstance(json.loads(probe), list):
        raise RuntimeError("Workspace image did not respond")
    # Discard only this disposable runner's two release tags. First start must load the archive.
    subprocess.run(["docker", "image", "rm", host, worker], check=True)
    with tempfile.TemporaryDirectory() as d:
        state = Path(d) / "Desktop Host"

        def action(cmd):
            return run(helper, resources, state, cmd)

        assert action("status")["stage"] == "new"
        assert action("start")["managed"]
        try:
            local = wait_for(helper, resources, state, "local")
            assert local["local"].startswith("https://127.0.0.1:")
            assert not (state / "desktop-binding.json").exists()
            public = (state / "identity/host.pem").read_bytes()
            assert "https://opensci.chat/connect/" in local["workspace"]
            assert action("stop")["stage"] == "stopped"
            assert action("start")["managed"]
            resumed = wait_for(helper, resources, state, "local")
            assert resumed["workspace"] == local["workspace"]
            assert public == (state / "identity/host.pem").read_bytes()
        finally:
            action("stop")
    print(
        "Checked archive installation, isolated worker, account-free local opening, stop and restart."
    )


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
