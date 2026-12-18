#!/usr/bin/env python3
"""Package the shared workspace runtime with the Mac app or Linux host launcher."""

import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
ORIGIN = "https://opensci.chat"


def inputs():
    tracked = subprocess.check_output(
        [
            "git",
            "ls-files",
            "-z",
            "--",
            "Cargo.toml",
            "Cargo.lock",
            "crates",
            "data",
            "containers/workspace",
            "deploy/reference-host",
        ],
        cwd=ROOT,
    )
    # Package the working tree, including source additions and deletions in a development build.
    paths = {name for name in os.fsdecode(tracked).split("\0") if name and os.path.lexists(ROOT / name)}
    extra = subprocess.check_output(["git", "ls-files", "-z", "--others", "--exclude-standard", "--",
                                     ":(glob)crates/*/src/**/*.rs", ":(glob)crates/*/src/**/*.py",
                                     ":(glob)crates/*/src/**/*.sql",
                                     "crates/bt-web/src/workspace/*.mjs",
                                     "crates/bt-web/src/workspace/sather/*"], cwd=ROOT)
    paths.update(os.fsdecode(n) for n in extra.split(b"\0") if n)
    for name in ("host.py", "relay.py", "enrollment.py", "desktop_host.py", "device.py", "headless.py"):
        paths.add("deploy/routed-host/" + name)
    return sorted(paths)


def context(output):
    output.mkdir(parents=True, exist_ok=True)
    target = output / "source.tar.gz"
    with (
        target.open("wb") as sink,
        gzip.GzipFile(filename="", mode="wb", fileobj=sink, mtime=0) as zipped,
        tarfile.open(fileobj=zipped, mode="w|") as tar,
    ):
        for name in inputs():
            path = ROOT / name
            if path.is_symlink():
                raise ValueError("Unexpected symlink in desktop build inputs: " + name)
            data = path.read_bytes()
            item = tarfile.TarInfo(name)
            item.mode = 0o755 if os.access(path, os.X_OK) else 0o644
            item.size = len(data)
            tar.addfile(item, io.BytesIO(data))
    version = digest(target, decompress=True)
    (output / "runtime.json").write_text(
        json.dumps({"origin": ORIGIN, "version": version}) + "\n"
    )
    return version


def digest(path, decompress=False):
    h = hashlib.sha256()
    with gzip.open(path, "rb") if decompress else path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def run(*args, **opts):
    subprocess.run(args, check=True, **opts)


def bundle_runtime(resources, arch, runtime):
    version = context(resources)
    if runtime is None:
        return
    manifest = json.loads((runtime / "runtime.json").read_text())
    archive = runtime / "runtime.tar.gz"
    if (manifest["version"] != version or manifest["arch"] != arch
            or manifest["archive_sha256"] != digest(archive)):
        raise ValueError("Runtime architecture, revision or checksum differs from the selected source.")
    shutil.copyfile(archive, resources / archive.name)
    (resources / "source.tar.gz").unlink()
    (resources / "runtime.json").write_text(json.dumps(dict(manifest, origin=ORIGIN)) + "\n")


def build_binaries(arch, platform_target, packages):
    machine = {"amd64": "x86_64", "arm64": "aarch64"}[arch]
    target = f"{machine}-{platform_target}"
    # Build the shared dependency graph once per target. Cargo reports the
    # actual executable names (e.g. bt-recorder builds bt-record) and paths.
    result = subprocess.run(
        ["cargo", "build", "--locked", "--release", "--bins",
         *(arg for package in packages for arg in ("-p", package)),
         "--target", target, "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True,
    )
    return {artifact["target"]["name"]: artifact["executable"]
            for artifact in map(json.loads, result.stdout.splitlines()) if artifact.get("executable")}


def linux(out, arch, runtime=None, libc="gnu"):
    if arch not in ("arm64", "amd64"):
        raise ValueError("Choose arm64 or amd64 for a Linux host.")
    bundle_runtime(out, arch, runtime)
    binaries = build_binaries(arch, f"unknown-linux-{libc}", ["bt-hostctl", "bt-workspace"])
    shutil.copy2(binaries["bt-hostctl"], out / "hostctl")
    # The isolation runtime mounts this directory into project processes.
    worker = out / "worker"
    worker.mkdir(exist_ok=True)
    shutil.copy2(binaries["bt-workspace"], worker / "bt-workspace")
    with tempfile.TemporaryDirectory() as temp:
        image_id = Path(temp) / "image"
        run("docker", "build", "--platform", f"linux/{arch}", "--iidfile", str(image_id),
            "-f", str(ROOT / "deploy/routed-host/Gateway.Dockerfile"), str(ROOT))
        container = subprocess.check_output(["docker", "create", image_id.read_text().strip(), "/gateway"], text=True).strip()
        try:
            for name in ("gateway", "gateway-lib"):
                run("docker", "cp", f"{container}:/{name}", str(out / name))
        finally:
            run("docker", "rm", container)
    return out


def app(out, arch, runtime, identity):
    # A fresh staging directory prevents old images or signatures entering a new app.
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        stage = Path(tmp)
        bundle = stage / "Belltower.app"
        contents = bundle / "Contents"
        resources = contents / "Resources"
        macos = contents / "MacOS"
        # The GUI "Belltower" and the CLI "belltower" collide on default Mac volumes.
        helpers = contents / "Helpers"
        macos.mkdir(parents=True)
        helpers.mkdir()
        resources.mkdir()
        bundle_runtime(resources, arch, runtime)
        for directory in ("prompts", "skills"):
            shutil.copytree(ROOT / "data" / directory, resources / "data" / directory)
        shutil.copytree(HERE / "home", resources / "home")
        shutil.copy2(HERE / "macos/navigation.js", resources / "navigation.js")
        shutil.copy2(HERE / "macos/command-line.js", resources / "command-line.js")
        shutil.copy2(HERE / "macos/message-notifications.js", resources / "message-notifications.js")
        shutil.copy2(ROOT / "crates/bt-web/src/workspace/chat-directory.mjs", resources / "chat-directory.mjs")
        shutil.copy2(HERE / "macos/workspace.js", resources / "workspace.js")
        shutil.copy2(ROOT / "LICENSE", resources / "LICENSE")
        sdk = subprocess.check_output(
            ["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True
        ).strip()
        arches = ["arm64", "amd64"] if arch == "universal" else [arch]
        clang = []
        builds = []
        for a in arches:
            clang += ["-arch", "x86_64" if a == "amd64" else "arm64"]
            builds.append(build_binaries(a, "apple-darwin",
                          ["bt-hostctl", "bt-server", "belltower", "bt-tui", "bt-recorder"]))
        run(
            "xcrun",
            "clang",
            *clang,
            "-isysroot",
            sdk,
            "-mmacosx-version-min=13.0",
            "-Os",
            "-fobjc-arc",
            "-framework",
            "Cocoa",
            "-framework",
            "WebKit",
            "-framework",
            "UserNotifications",
            "-framework",
            "Security",
            str(HERE / "macos/main.m"),
            str(HERE / "macos/SatherDock.m"),
            str(HERE / "macos/CommandLineTools.m"),
            str(HERE / "macos/WorkspaceDirectory.m"),
            "-o",
            str(macos / "Belltower"),
        )
        cli = ("belltower", "bt-tui", "bt-record")
        binaries = {"bt-hostctl": resources / "desktop-host", "bt-server": macos / "bt-server",
                    **{name: helpers / name for name in cli}}
        for name, dest in binaries.items():
            run("lipo", "-create", *(build[name] for build in builds), "-output", str(dest))
        # The launcher finds its server beside it. Both clients use the same
        # signed server and the runtime it discovers in ../Resources.
        (helpers / "bt-server").symlink_to("../MacOS/bt-server")
        icon = HERE / "macos/AppIcon.icns"
        shutil.copy2(icon, resources / "AppIcon.icns")
        # Notification Center resolves custom sounds at the bundle resource root.
        audio = HERE / "macos/Sather"
        shutil.copy2(audio / "Sather-Light.wav", resources)
        art = resources / "Sather"
        art.mkdir()
        for name in ("NOTICE.md", "Original-readme.txt"):
            shutil.copy2(audio / name, art)
        for suffix in ("", "-128", "-64", "-48", "-32", "-16"):
            shutil.copy2(ROOT / f"crates/bt-web/src/workspace/sather/Sather{suffix}.svg", art)
        plist = {
            "CFBundleIdentifier": "org.belltower.desktop",
            "CFBundleName": "Belltower",
            "CFBundleDisplayName": "Belltower",
            "CFBundleExecutable": "Belltower",
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"],
            "CFBundleVersion": "1",
            "LSMinimumSystemVersion": "13.0",
            "LSMultipleInstancesProhibited": True,
            "LSApplicationCategoryType": "public.app-category.productivity",
            "NSHighResolutionCapable": True,
            "CFBundleURLTypes": [
                {
                    "CFBundleURLName": "Belltower workspace",
                    "CFBundleURLSchemes": ["belltower"],
                }
            ],
            "CFBundleIconFile": "AppIcon",
        }
        (contents / "Info.plist").write_bytes(plistlib.dumps(plist))
        sign = ["codesign", "--force", "--sign", identity, "--options", "runtime"]
        sign += ["--timestamp"] if identity != "-" else []
        run(*sign, str(resources / "desktop-host"))
        # Keep the helper's designated requirement stable across Developer ID builds.
        run(*sign, "--identifier", "org.belltower.desktop.server", str(macos / "bt-server"))
        for name in cli:
            run(*sign, "--identifier", "org.belltower.desktop." + name, str(helpers / name))
        run(*sign, str(bundle))
        run("codesign", "--verify", "--deep", "--strict", str(bundle))
        dest = out / "Belltower.app"
        if dest.exists():
            raise ValueError("Choose a fresh output directory for this build.")
        bundle.rename(dest)
        return dest


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("action", choices=["context", "mac", "linux"])
    p.add_argument("--out", type=Path, required=True)
    p.add_argument(
        "--arch", choices=["arm64", "amd64", "universal"]
    )
    p.add_argument("--runtime", type=Path)
    p.add_argument("--linux-libc", choices=["gnu", "musl"], default="gnu")
    p.add_argument("--sign", default="-")
    a = p.parse_args()
    out = a.out.resolve()
    if a.action == "context":
        print(context(out))
    elif a.action == "linux":
        arch = {"aarch64": "arm64", "x86_64": "amd64"}.get(platform.machine(), platform.machine())
        print(linux(out, a.arch or arch, a.runtime, a.linux_libc))
    else:
        print(app(out, a.arch or "universal", a.runtime, a.sign))
