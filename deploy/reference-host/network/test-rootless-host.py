"""Exercise the physical-host rule in a fresh Linux user and network namespace."""

import os
from pathlib import Path
import socket
import subprocess


def main():
    mapping = Path("/proc/self/uid_map").read_text().splitlines()[0].split()
    if os.geteuid() != 0 or mapping[1] == "0":
        raise SystemExit(
            "Run unshare --map-root-user --net python3 test-rootless-host.py"
        )
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    first, second = "192.0.2.41", "192.0.2.42"
    subprocess.run(["ip", "addr", "add", first + "/32", "dev", "lo"], check=True)
    rule = (
        Path(__file__)
        .with_name("rootless-host.nft")
        .read_text()
        .replace("__UID__", "0")
    )
    with (
        socket.create_server(("", 443)) as web,
        socket.create_server(("", 0)) as control,
    ):
        with socket.create_connection((first, web.getsockname()[1]), 2):
            pass
        subprocess.run(["/usr/sbin/nft", "-f", "-"], input=rule, text=True, check=True)
        subprocess.run(["ip", "addr", "add", second + "/32", "dev", "lo"], check=True)
        for host in (first, second):
            with socket.create_connection((host, control.getsockname()[1]), 2):
                pass
            try:
                socket.create_connection((host, 443), 2).close()
            except OSError:
                continue
            raise RuntimeError("The site UID reached a listening host HTTPS port")
    print("Blocked host HTTPS on existing and newly added addresses.")


if __name__ == "__main__":
    main()
