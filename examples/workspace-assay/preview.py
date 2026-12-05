"""Open the checked-in multiplayer recording in the workspace UI."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from zipfile import ZipFile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--recorder", default="bt-record")
    args = parser.parse_args()
    here = Path(__file__).resolve().parent
    archive = here.parent / "recording/multiplayer-plate-reader.bttrace"
    with tempfile.TemporaryDirectory(prefix="belltower-assay-") as directory:
        output = Path(directory)
        recorder = [args.recorder, "--db", str(output / "example.sqlite")]
        subprocess.run([*recorder, "import", archive], check=True, stdout=subprocess.DEVNULL)
        with ZipFile(archive) as package:
            members = json.loads(package.read("task.json"))["task"]["members"]
        bundles = []
        for member in members:
            bundle = f"session-{len(bundles)}"
            subprocess.run([*recorder, "export", member["session_id"], "--out", output / bundle],
                           check=True, stdout=subprocess.DEVNULL)
            bundles.append(bundle)
        shutil.copyfile(here / "plate.csv", output / "plate.csv")
        manifest = output / "workspace.json"
        manifest.write_text(json.dumps({"bundles": bundles, "files": ["plate.csv"]}))
        try:
            subprocess.run([*recorder, "serve", "--port", str(args.port), "--workspace", manifest], check=True)
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
