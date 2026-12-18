"""Exercise the piped installer on Linux, optionally against a real release archive."""
import errno
import hashlib
import io
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("install.sh").resolve()
WORKER_DIR = Path("belltower-host/worker")
ARCH = {"arm64": "aarch64", "amd64": "x86_64"}.get(platform.machine(), platform.machine())


def checksum(path):
    with path.open("rb") as file:
        digest = hashlib.sha256()
        for block in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(block)
        return digest.hexdigest()


def executable(path, content):
    path.write_text(content)
    path.chmod(0o755)


class Installation:
    def __init__(self, tmp):
        self.root = Path(tmp)
        self.prefix = self.root / "install space"
        self.assets = self.root / "assets"
        self.assets.mkdir()
        tools = self.root / "tools"
        tools.mkdir()
        self.tools = tools
        # Restrict PATH to base Linux utilities. No compiler, Docker, or Python.
        for tool in ("uname", "tar", "gzip", "sha256sum", "awk", "mktemp", "flock",
                     "mkdir", "rm", "mv", "ln", "readlink", "cp", "cmp", "find", "xargs", "sort", "dirname", "sed"):
            (tools / tool).symlink_to(shutil.which(tool))
        executable(tools / "curl", """#!/bin/sh
set -eu
while [ "$1" != --output ]; do shift; done
case "$3" in
    https://github.com/sbooeshaghi/belltower/releases/latest/download/SHA256SUMS) name=SHA256SUMS ;;
    https://github.com/sbooeshaghi/belltower/releases/download/v*/SHA256SUMS)
        tag=${3%/*}; name=${tag##*/}/SHA256SUMS ;;
    https://github.com/sbooeshaghi/belltower/releases/download/v*/belltower-v*.tar.gz)
        name=${3##*/}; tag=${3%/*}; tag=${tag##*/}
        case "$name" in belltower-"$tag"-*) ;; *) exit 1 ;; esac ;;
    *) exit 1 ;;
esac
cp "$BT_TEST_ASSETS/$name" "$2"
""")
        self.env = dict(os.environ, PATH=str(tools), BELLTOWER_INSTALL_PREFIX=str(self.prefix), HOME=str(self.root),
                        BELLTOWER_CONFIG_DIR=str(self.root / "config"), BELLTOWER_ACCOUNT_DIR=str(self.root / "account"),
                        BELLTOWER_AUTH_STORE="file", BT_HOST_STATE=str(self.root / "host"),
                        XDG_RUNTIME_DIR=str(self.root), BT_TEST_ASSETS=str(self.assets),
                        BT_TEST_LOG=str(self.root / "launches"))
        for key in ("DOCKER_CONTEXT", "DOCKER_HOST"):
            self.env.pop(key, None)

    def forbid_admin_changes(self):
        for name in ("sudo", "apt-get", "dnf", "usermod", "systemctl"):
            executable(self.tools / name, '#!/bin/sh\necho "$0" >> "$BT_TEST_LOG.admin"\nexit 1\n')

    def fixture(self, version="v0.1.0", worker_files=("bt-workspace",)):
        folder = f"belltower-{version}-{ARCH}-unknown-linux-musl"
        archive = self.assets / f"{folder}.tar.gz"
        files = (
            "belltower", "bt-server", "bt-tui", "bt-record",
            "belltower-host/hostctl", "belltower-host/gateway", "belltower-host/runtime.json",
            "belltower-host/gateway-lib/bin/python",
            "belltower-host/gateway-lib/app/deploy/routed-host/linux_service.py",
        )
        with tarfile.open(archive, "w:gz") as tar:
            for name in (*files, *(WORKER_DIR / part for part in worker_files)):
                data = (b'#!/bin/sh\nprintf "[%s]\\n" "$*" >> "$BT_TEST_LOG"\n'
                        b'umask > "$BT_TEST_LOG.umask"\n'
                        + f'if [ "$1" = --version ]; then echo "belltower {version[1:]}"; fi\n'.encode())
                item = tarfile.TarInfo(f"{folder}/{name}")
                item.size = len(data)
                item.mode = 0o755
                tar.addfile(item, io.BytesIO(data))
        sums = f"{checksum(archive)}  ./{archive.name}\n"
        (self.assets / version).mkdir(exist_ok=True)
        (self.assets / version / "SHA256SUMS").write_text(sums)
        (self.assets / "SHA256SUMS").write_text(sums)
        return archive

    def install(self, script=SCRIPT):
        with script.open("rb") as stream:
            return subprocess.run(["/bin/sh", "-s", "--", "--no-prompt"], stdin=stream, cwd=self.root,
                                  env=self.env, capture_output=True, text=True, timeout=120)

    def choose(self, key, *args, status=0):
        import pty
        pid, fd = pty.fork()
        if pid == 0:
            os.umask(0o027)
            signal.alarm(30)
            with SCRIPT.open("rb") as stream:
                os.dup2(stream.fileno(), 0)
            os.execve("/bin/sh", ["sh", "-s", "--", *args], self.env)
        try:
            os.write(fd, key + b"\n")
            chunks = []
            while True:
                try:
                    data = os.read(fd, 8192)
                except OSError as e:
                    if e.errno == errno.EIO:
                        break
                    raise
                if not data:
                    break
                chunks.append(data)
        finally:
            os.close(fd)
        assert os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) == status, b"".join(chunks)
        return b"".join(chunks)


@unittest.skipUnless(sys.platform == "linux", "Linux release installer")
class InstallerTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.fixture = Installation(tmp.name)
        self.fixture.fixture()

    def test_interactive_install_never_modifies_the_system(self):
        self.fixture.forbid_admin_changes()
        for endpoint in ("", "unix:///run/user/1000/docker.sock"):
            self.fixture.env["DOCKER_HOST"] = endpoint
            output = self.fixture.choose(b"")
            self.assertIn(b"belltower --native", output)
            self.assertNotIn(b"sudo", output)
            self.assertFalse((self.fixture.root / "launches.admin").exists())
            self.assertEqual(set((self.fixture.root / "launches").read_text().splitlines()), {"[--version]"})
            self.assertEqual(int((self.fixture.root / "launches.umask").read_text(), 8), 0o027)

    def test_unattended_install_defers_server_until_signed_in(self):
        self.fixture.forbid_admin_changes()
        prefix = self.fixture.root / "operator's install"
        self.fixture.env["BELLTOWER_INSTALL_PREFIX"] = str(prefix)
        output = self.fixture.choose(b"", "--no-prompt")
        export = next(line.strip() for line in output.decode().splitlines() if "export PATH=" in line)
        resolved = subprocess.check_output(["sh", "-c", export + "\ncommand -v belltower"], text=True)
        self.assertEqual(resolved.strip(), str(prefix / "bin/belltower"))
        self.assertNotIn(b"Enable shared tools", output)
        self.assertFalse((self.fixture.root / "launches.admin").exists())
        self.assertNotIn("[service start]", (self.fixture.root / "launches").read_text())

    def test_only_portable_linux_archive_is_selected(self):
        manifest = self.fixture.assets / "SHA256SUMS"
        portable = manifest.read_text()
        manifest.write_text(portable.replace("-musl", "-gnu") + portable.replace(".tar.gz", "-runtime.tar.gz") + portable)
        result = self.fixture.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("-linux-musl-", str((self.fixture.prefix / "bin/belltower").resolve()))

    def test_same_version_repairs_missing_and_corrupt_files(self):
        install = self.fixture
        self.assertEqual(install.install().returncode, 0)
        binary = install.prefix / "bin/belltower"
        first = binary.resolve().parent
        (first / "bt-server").unlink()
        archive, = install.assets.glob("*.tar.gz")
        verified = archive.read_bytes()
        archive.write_bytes(b"partial download")
        self.assertNotEqual(install.install().returncode, 0)
        self.assertEqual(binary.resolve().parent, first)
        archive.write_bytes(verified)
        self.assertEqual(install.install().returncode, 0)
        second = binary.resolve().parent
        self.assertNotEqual(first, second)
        self.assertTrue((second / "bt-server").is_file())
        self.assertFalse((second / "belltower-host/runtime.tar.gz").exists())
        runtime = Path("belltower-host/runtime.json")
        expected = (second / runtime).read_bytes()
        (second / runtime).write_bytes(b"different runtime bytes")
        self.assertEqual(install.install().returncode, 0)
        repaired = binary.resolve().parent
        self.assertEqual((repaired / runtime).read_bytes(), expected)
        archive.unlink()
        self.assertEqual(install.install().returncode, 0)
        self.assertEqual(binary.resolve().parent, repaired)

    def test_worker_is_private_to_release_and_covered_by_integrity_check(self):
        install = self.fixture
        result = install.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        binary = install.prefix / "bin/belltower"
        release = binary.resolve().parent
        worker = release / WORKER_DIR / "bt-workspace"
        self.assertEqual(list(worker.parent.iterdir()), [worker])
        self.assertTrue(os.access(worker, os.X_OK))
        self.assertFalse((install.prefix / "bin/bt-workspace").exists())
        self.assertIn(f"{checksum(worker)}  {WORKER_DIR}/bt-workspace",
                      (release / ".payload.sha256").read_text().splitlines())
        worker.write_bytes(b"unexpected worker bytes")
        result = install.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotEqual(binary.resolve().parent, release)
        self.assertNotEqual((binary.resolve().parent / WORKER_DIR / "bt-workspace").read_bytes(),
                            worker.read_bytes())

    def test_incomplete_or_overbroad_worker_bundle_is_rejected(self):
        install = self.fixture
        for files in ((), ("bt-workspace", "bt-server")):
            with self.subTest(files=files):
                install.fixture(worker_files=files)
                result = install.install()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("release payload is incomplete", result.stderr)
                self.assertFalse((install.prefix / "bin/belltower").exists())

    def test_tagged_installer_uses_its_release_when_latest_changes(self):
        install = self.fixture
        pinned = install.root / "pinned.sh"
        pinned.write_text(SCRIPT.read_text().replace("release_tag=''", "release_tag='v0.1.0'"))
        install.fixture("v0.1.1")
        result = install.install(pinned)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("belltower-v0.1.0-", str((install.prefix / "bin/belltower").resolve()))
        (install.assets / "v0.1.0/SHA256SUMS").write_bytes((install.assets / "SHA256SUMS").read_bytes())
        self.assertIn("does not match v0.1.0", install.install(pinned).stderr)

    def test_noninteractive_rerun_upgrade_and_bad_checksum(self):
        first = self.fixture.install()
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertNotIn("Start now?", first.stdout)
        binary = self.fixture.prefix / "bin/belltower"
        older = binary.resolve()
        self.assertEqual(self.fixture.install().returncode, 0)
        archive = self.fixture.fixture("v0.1.1")
        contents = archive.read_bytes()
        archive.write_bytes(b"incomplete")
        failed = self.fixture.install()
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("checksum", failed.stderr)
        self.assertEqual(binary.resolve(), older)
        archive.write_bytes(contents)
        self.assertEqual(self.fixture.install().returncode, 0)
        self.assertNotEqual(binary.resolve(), older)

    def test_unrelated_binary_and_ambiguous_manifest(self):
        path = self.fixture.prefix / "bin/belltower"
        path.parent.mkdir(parents=True)
        path.write_text("previous installation")
        self.assertNotEqual(self.fixture.install().returncode, 0)
        self.assertEqual(path.read_text(), "previous installation")
        sums = self.fixture.assets / "SHA256SUMS"
        sums.write_text(sums.read_text() * 2)
        self.assertIn("No unique Linux archive", self.fixture.install().stderr)


if __name__ == "__main__":
    if len(sys.argv) == 2 and sys.argv[1].endswith(".tar.gz"):
        archive = Path(sys.argv[1]).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            install = Installation(tmp)
            (install.assets / archive.name).symlink_to(archive)
            (install.assets / "SHA256SUMS").write_text(f"{checksum(archive)}  ./{archive.name}\n")
            outcome = install.install()
            if outcome.returncode:
                sys.exit(outcome.stderr)
            print(outcome.stdout)
            subprocess.run([install.prefix / "bin/belltower", "service", "stop"], env=install.env, check=True)
            cli = install.prefix / "bin/belltower"
            subprocess.run([cli, "--version"], cwd=tmp, env=install.env, check=True)
            subprocess.run([cli, "host", "status", "--state", Path(tmp) / "unused"],
                           cwd=tmp, env=install.env, check=True)
    else:
        unittest.main()
