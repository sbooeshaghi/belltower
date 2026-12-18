"""Exercise a fresh desktop runtime on an isolated Docker engine in CI."""

import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile


def main(helper, resources, binaries):
    version = json.loads((resources / "runtime.json").read_text())["version"][:16]
    worker = "belltower-desktop-workspace:" + version
    host = "belltower-desktop-host:" + version
    probe = subprocess.check_output(
        [
            "docker",
            "run",
            "--rm",
            "--network",
            "none",
            "-i",
            worker,
            "bt-workspace",
            "--project",
            ".",
        ],
        input=b'{"operation":"validate"}\n',
    )
    if not isinstance(json.loads(probe), list):
        raise RuntimeError("Workspace image did not respond")
    # Discard only this disposable runner's two release tags. First start must load the archive.
    subprocess.run(["docker", "image", "rm", host, worker], check=True)
    with tempfile.TemporaryDirectory() as d:
        # Use the packaged layout so bt-server must discover the helper and
        # verify the runtime archive. No image override, gateway or enrollment.
        bundle = Path(d)
        for name in ("belltower", "bt-server"):
            shutil.copy2(binaries / name, bundle / name)
        runtime = bundle / "belltower-host"
        runtime.mkdir()
        shutil.copy2(helper, runtime / "hostctl")
        for name in ("runtime.json", "runtime.tar.gz"):
            (runtime / name).symlink_to((resources / name).resolve())
        env = dict(
            os.environ,
            BT_SERVER_BIN=str(bundle / "bt-server"),
            BT_TEST_WORKER=worker,
            BT_TEST_BUNDLED_RUNTIME="1",
        )
        env.pop("BELLTOWER_WORKER_IMAGE", None)
        loaded = subprocess.check_output(
            [helper, "private-image", runtime, bundle / "setup"], text=True
        ).strip()
        if (
            loaded
            != subprocess.check_output(
                ["docker", "image", "inspect", "--format", "{{.Id}}", worker], text=True
            ).strip()
        ):
            raise RuntimeError("Unexpected installed worker image")
        checks = Path(__file__).resolve().parent.parent / "routed-host"
        subprocess.run([sys.executable, "-m", "unittest", "test_private_sandbox"],
                       cwd=checks, env=env, check=True)
        subprocess.run([sys.executable, "with_account.py", sys.executable, "check_isolation.py"],
                       cwd=checks, env=env, check=True)
    print(
        "Checked the runtime archive, signed-in worker, restart and missing-engine policy."
    )


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
