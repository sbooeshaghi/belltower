"""Build the native test clients before starting the server or a timed terminal interaction."""

import json
from pathlib import Path
import subprocess
import sys

output = Path(sys.argv[1])
names = {"belltower", "bt-server", "bt-tui"}
build = subprocess.check_output(
    [
        "cargo",
        "build",
        "--locked",
        "-p",
        "belltower",
        "-p",
        "bt-server",
        "-p",
        "bt-tui",
        "--bins",
        "--message-format=json-render-diagnostics",
    ],
    text=True,
)
for line in build.splitlines():
    artifact = json.loads(line)
    if (
        artifact["reason"] == "compiler-artifact"
        and artifact["target"]["name"] in names
        and artifact["executable"]
    ):
        name = artifact["target"]["name"]
        (output / name).symlink_to(artifact["executable"])
        names.remove(name)
if names:
    sys.exit(f"Cargo did not produce {', '.join(sorted(names))}")
