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
                        BELLTOWER_CONFIG_DIR=str(self.root / "config"), BT_HOST_STATE=str(self.root / "host"),
                        XDG_RUNTIME_DIR=str(self.root), BT_TEST_ASSETS=str(self.assets),
                        BT_TEST_LOG=str(self.root / "launches"))
        for key in ("DOCKER_CONTEXT", "DOCKER_HOST"):
            self.env.pop(key, None)

    def docker_packages(self, docker_error=""):
        """Model package and access changes without touching the runner."""
        self.env["BT_DOCKER_ERROR"] = docker_error
        executable(self.tools / "id", """#!/bin/sh
case "$1" in -u) echo 1000 ;; -un) echo researcher ;; -Gn) echo users ;; *) exit 2 ;; esac
""")
        executable(self.tools / "sudo", """#!/bin/sh
[ "$1" = -- ] || exit 2
shift
printf '%s\n' "$*" >> "$BT_TEST_LOG.admin"
exec "$@"
""")
        executable(self.tools / "systemctl", """#!/bin/sh
case "$1" in
    cat) exit 1 ;;
    show|enable) exit 0 ;;
    is-active) [ -z "${BT_DOCKER_INACTIVE:-}" ] ;;
    *) exit 2 ;;
esac
""")
        executable(self.tools / "apt-get", """#!/bin/sh
case "$1" in
    update) exit 0 ;;
    install) [ -z "${BT_APT_FAIL:-}" ] && cp "$BT_TEST_ASSETS/docker" "$PATH/docker" ;;
    *) exit 2 ;;
esac
""")
        executable(self.tools / "dnf", """#!/bin/sh
case "$1" in
    -q) echo "${BT_TEST_REPO:-}" ;;
    -y|config-manager) exit 0 ;;
    install) [ -t 0 ] && [ -z "${BT_DNF_FAIL:-}" ] && cp "$BT_TEST_ASSETS/docker" "$PATH/docker" ;;
    *) exit 2 ;;
esac
""")
        executable(self.tools / "usermod", '#!/bin/sh\n[ "$*" = "-aG docker researcher" ]\n')
        executable(self.assets / "docker", """#!/bin/sh
[ "$1" = info ] || exit 2
if [ -n "$BT_DOCKER_ERROR" ]; then printf '%s\n' "$BT_DOCKER_ERROR" >&2; exit 1; fi
echo 29.0
""")

    def fixture(self, version="v0.1.0"):
        folder = f"belltower-{version}-{ARCH}-unknown-linux-musl"
        archive = self.assets / f"{folder}.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            for name in ("belltower", "bt-server", "bt-tui", "bt-record",
                         "belltower-host/hostctl", "belltower-host/gateway", "belltower-host/gateway-lib/bin/python", "belltower-host/gateway-lib/app/deploy/routed-host/linux_service.py", "belltower-host/runtime.json"):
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

    def test_private_service_and_optional_containers(self):
        executable(self.fixture.tools / "docker", "#!/bin/sh\nexit 0\n")
        for key, command in [(b"n", "[--version]"), (b"y", "[service containers]")]:
            output = self.fixture.choose(key)
            self.assertIn(b"Enable shared tools and files with Docker?", output)
            self.assertNotIn(b"Start now?", output)
            self.assertEqual((self.fixture.root / "launches").read_text().splitlines()[-1], command)
            self.assertEqual(int((self.fixture.root / "launches.umask").read_text(), 8), 0o027)

    def test_unattended_install_defers_server_until_signed_in(self):
        self.fixture.docker_packages()
        prefix = self.fixture.root / "operator's install"
        self.fixture.env["BELLTOWER_INSTALL_PREFIX"] = str(prefix)
        output = self.fixture.choose(b"", "--no-prompt")
        export = next(line.strip() for line in output.decode().splitlines() if "export PATH=" in line)
        resolved = subprocess.check_output(["sh", "-c", export + "\ncommand -v belltower"], text=True)
        self.assertEqual(resolved.strip(), str(prefix / "bin/belltower"))
        self.assertNotIn(b"Enable shared tools", output)
        self.assertFalse((self.fixture.root / "launches.admin").exists())
        self.assertNotIn("[service start]", (self.fixture.root / "launches").read_text())

    def test_configured_engine_without_cli_is_preserved(self):
        self.fixture.docker_packages()
        self.fixture.env["DOCKER_HOST"] = "unix:///run/user/1000/docker.sock"
        self.assertIn(b"matching Docker CLI", self.fixture.choose(b"y"))
        self.assertFalse((self.fixture.root / "launches.admin").exists())

    def require_distro(self, distro):
        release = subprocess.check_output(
            ["/bin/sh", "-c", '. /etc/os-release; printf "%s:%s" "$ID" "${VERSION_ID%%.*}"'], text=True)
        if distro not in (release, release.split(":")[0]):
            self.skipTest(f"Docker package installation on {distro}")

    def test_decline_then_install_docker_and_start_host(self):
        self.require_distro("ubuntu")
        self.fixture.docker_packages()
        self.assertIn(b"sign in with ORCID", self.fixture.choose(b"n"))
        self.assertFalse((self.fixture.root / "launches.admin").exists())
        self.assertNotIn("[service containers]", (self.fixture.root / "launches").read_text())
        self.fixture.choose(b"y")
        self.assertEqual((self.fixture.root / "launches.admin").read_text().splitlines(),
                         ["apt-get update", "apt-get install -y --no-remove docker.io",
                          "systemctl enable --now docker.service"])
        self.assertEqual((self.fixture.root / "launches").read_text().splitlines()[-1], "[service containers]")
        self.assertNotIn(b"Install Ubuntu's Docker", self.fixture.choose(b"y"))

    def test_oracle_repo_and_packages_require_consent(self):
        self.require_distro("ol:9")
        self.fixture.docker_packages()
        self.assertIn(b"sign in with ORCID", self.fixture.choose(b"n"))
        admin = self.fixture.root / "launches.admin"
        self.assertFalse(admin.exists())
        self.assertIn(b"060A 61C5", self.fixture.choose(b"y"))
        self.assertEqual(admin.read_text().splitlines(), [
            "dnf -y install dnf-plugins-core",
            "dnf config-manager --add-repo https://download.docker.com/linux/oracle/docker-ce.repo",
            "dnf install docker-ce docker-ce-cli containerd.io docker-buildx-plugin",
            "systemctl enable --now docker.service",
        ])
        self.assertEqual((self.fixture.root / "launches").read_text().splitlines()[-1], "[service containers]")

    def test_oracle_existing_repo_and_failed_transaction_preserve_cli(self):
        self.require_distro("ol:9")
        self.fixture.docker_packages()
        self.fixture.env.update(BT_TEST_REPO="docker-ce-stable   Docker CE Stable", BT_DNF_FAIL="1")
        self.assertIn(b"Docker setup did not finish", self.fixture.choose(b"y"))
        self.assertEqual((self.fixture.root / "launches.admin").read_text().splitlines(),
                         ["dnf install docker-ce docker-ce-cli containerd.io docker-buildx-plugin"])
        self.assertTrue((self.fixture.prefix / "bin/belltower").is_file())
        self.assertNotIn("[service containers]", (self.fixture.root / "launches").read_text())

    def test_only_portable_linux_archive_is_selected(self):
        manifest = self.fixture.assets / "SHA256SUMS"
        portable = manifest.read_text()
        manifest.write_text(portable.replace("-musl", "-gnu") + portable.replace(".tar.gz", "-runtime.tar.gz") + portable)
        result = self.fixture.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("-linux-musl-", str((self.fixture.prefix / "bin/belltower").resolve()))

    def test_system_docker_access_requires_its_own_consent(self):
        self.require_distro("ubuntu")
        self.fixture.docker_packages("permission denied connecting to unix:///var/run/docker.sock")
        for answer in (b"n", b"y"):
            output = self.fixture.choose(b"y\n" + answer)
            self.assertIn(b"root-level control", output)
            self.assertEqual("usermod" in (self.fixture.root / "launches.admin").read_text(), answer == b"y")
            self.assertNotIn("[service containers]", (self.fixture.root / "launches").read_text())
            if answer == b"y":
                self.assertIn(b"Reconnect over SSH as researcher", output)
            (self.fixture.tools / "docker").unlink()

    def test_new_group_can_start_host_in_same_terminal(self):
        self.require_distro("ubuntu")
        self.fixture.docker_packages("permission denied connecting to unix:///var/run/docker.sock")
        executable(self.fixture.tools / "sg", """#!/bin/sh
[ "$1 $2" = "docker -c" ] || exit 2
BT_DOCKER_ERROR= exec /bin/sh -c "$3"
""")
        output = self.fixture.choose(b"y\ny")
        self.assertNotIn(b"Reconnect over SSH", output)
        self.assertEqual((self.fixture.root / "launches").read_text().splitlines()[-1], "[service containers]")

    def test_other_docker_failures_do_not_grant_system_access(self):
        self.require_distro("ubuntu")
        for message in ("daemon unavailable", "permission denied at unix:///home/me/run/docker.sock"):
            self.fixture.docker_packages(message)
            output = self.fixture.choose(b"y")
            self.assertIn(message.encode(), output)
            self.assertNotIn(b"root-level control", output)
            self.assertNotIn("usermod", (self.fixture.root / "launches.admin").read_text())
            (self.fixture.tools / "docker").unlink()

    def test_package_failure_preserves_the_cli(self):
        self.require_distro("ubuntu")
        self.fixture.docker_packages()
        self.fixture.env["BT_APT_FAIL"] = "1"
        self.assertIn(b"Docker setup did not finish", self.fixture.choose(b"y"))
        self.assertTrue((self.fixture.prefix / "bin/belltower").is_file())
        self.assertNotIn("systemctl enable", (self.fixture.root / "launches.admin").read_text())
        self.assertNotIn("[service containers]", (self.fixture.root / "launches").read_text())

    def test_inactive_service_never_asks_for_group_access(self):
        self.require_distro("ubuntu")
        self.fixture.docker_packages("permission denied connecting to unix:///var/run/docker.sock")
        self.fixture.env["BT_DOCKER_INACTIVE"] = "1"
        self.assertIn(b"Docker setup did not finish", self.fixture.choose(b"y"))
        self.assertNotIn("usermod", (self.fixture.root / "launches.admin").read_text())
        self.assertNotIn("[service containers]", (self.fixture.root / "launches").read_text())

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
            subprocess.run([cli, "--version"], cwd=tmp, check=True)
            subprocess.run([cli, "host", "status", "--state", Path(tmp) / "unused"], cwd=tmp, check=True)
    else:
        unittest.main()
