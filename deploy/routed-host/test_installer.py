"""Exercise the piped installer on Linux, optionally against a real release archive."""
import errno
import hashlib
import io
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("install.sh").resolve()
ARCH = {"arm64": "aarch64", "amd64": "x86_64"}.get(platform.machine(), platform.machine())


def checksum(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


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
        # Restrict PATH to Ubuntu base utilities. No compiler, Docker, or Python.
        for tool in ("uname", "tar", "gzip", "sha256sum", "awk", "mktemp", "flock",
                     "mkdir", "rm", "mv", "ln", "readlink", "cp", "cmp"):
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
        self.env = dict(os.environ, PATH=str(tools), BELLTOWER_INSTALL_PREFIX=str(self.prefix),
                        BT_TEST_ASSETS=str(self.assets), BT_TEST_LOG=str(self.root / "launches"))

    def fixture(self, version="v0.1.0"):
        folder = f"belltower-{version}-{ARCH}-unknown-linux-gnu"
        archive = self.assets / f"{folder}.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            for name in ("belltower", "bt-server", "bt-tui", "bt-record",
                         "belltower-host/hostctl", "belltower-host/runtime.json", "belltower-host/runtime.tar.gz"):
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

    def choose(self, key):
        import pty
        pid, fd = pty.fork()
        if pid == 0:
            os.umask(0o027)
            os.execve("/bin/sh", ["sh", str(SCRIPT)], self.env)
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
        assert os.waitpid(pid, 0)[1] == 0, b"".join(chunks)
        return b"".join(chunks)


@unittest.skipUnless(sys.platform == "linux", "Linux release installer")
class InstallerTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.fixture = Installation(tmp.name)
        self.fixture.fixture()

    def test_local_and_host_choices(self):
        for key, command in [(b"l", "[]"), (b"h", "[host]")]:
            self.assertIn(b"Local chat", self.fixture.choose(key))
            self.assertEqual((self.fixture.root / "launches").read_text().splitlines()[-1], command)
            self.assertEqual(int((self.fixture.root / "launches.umask").read_text(), 8), 0o027)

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
        runtime = Path("belltower-host/runtime.tar.gz")
        expected = (second / runtime).read_bytes()
        (second / runtime).write_bytes(b"different runtime bytes")
        self.assertEqual(install.install().returncode, 0)
        repaired = binary.resolve().parent
        self.assertEqual((repaired / runtime).read_bytes(), expected)
        archive.unlink()
        self.assertEqual(install.install().returncode, 0)
        self.assertEqual(binary.resolve().parent, repaired)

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
            cli = install.prefix / "bin/belltower"
            subprocess.run([cli, "--version"], cwd=tmp, check=True)
            subprocess.run([cli, "host", "status", "--state", Path(tmp) / "unused"], cwd=tmp, check=True)
    else:
        unittest.main()
