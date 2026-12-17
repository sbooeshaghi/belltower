"""Pair a Mac CLI archive with its CPU's Linux worker before checksumming the release."""

import argparse
import hashlib
import json
from pathlib import Path
import tarfile
import tempfile

from package import digest


def pair(prefix, cpu):
    linux = f"{prefix}-{cpu}-unknown-linux-musl"
    mac = Path(f"{prefix}-{cpu}-apple-darwin.tar.gz")
    manifest = Path(linux).name + "/belltower-host/runtime.json"
    with tarfile.open(linux + ".tar.gz") as source:
        data = source.extractfile(manifest).read()
    runtime = json.loads(data)
    arch = {"x86_64": "amd64", "aarch64": "arm64"}[cpu]
    if runtime["arch"] != arch or runtime["archive_sha256"] != digest(
        Path(linux + "-runtime.tar.gz")
    ):
        raise ValueError("Wrong worker architecture or archive checksum")
    with tempfile.TemporaryDirectory(dir=mac.parent) as temp:
        stage = Path(temp)
        with tarfile.open(mac) as source:
            source.extractall(stage, filter="data")
        root = stage / mac.name.removesuffix(".tar.gz")
        host = root / "belltower-host"
        (host / "runtime.json").write_bytes(data)
        final = stage / mac.name
        with tarfile.open(final, "w:gz") as target:
            target.add(root, arcname=root.name)
        # The executables passed the native smoke before pairing. Confirm the
        # exact published archive still carries those bytes and permissions.
        with tarfile.open(final) as packaged:
            for name in ("belltower", "bt-server", "bt-tui", "bt-record", "belltower-host/hostctl"):
                member = packaged.getmember(f"{root.name}/{name}")
                if not member.isfile() or not member.mode & 0o111:
                    raise ValueError(f"The paired Mac CLI is missing executable {name}")
                with packaged.extractfile(member) as executable:
                    if hashlib.file_digest(executable, "sha256").hexdigest() != digest(root / name):
                        raise ValueError(f"The paired Mac CLI changed {name}")
            with packaged.extractfile(f"{root.name}/belltower-host/runtime.json") as runtime_manifest:
                if runtime_manifest.read() != data:
                    raise ValueError("The paired Mac CLI manifest differs from the Linux runtime")
        final.replace(mac)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prefix", type=Path)
    parser.add_argument("cpu", choices=("x86_64", "aarch64"))
    args = parser.parse_args()
    pair(args.prefix, args.cpu)
