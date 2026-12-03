"""Install the optional host firewall for Belltower's public-web Docker bridge."""

import argparse
import ipaddress
import json
import os
from pathlib import Path
import pwd
import re
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent
UNIT = "belltower-workspace-web.service"


def public_resolvers():
    found = []
    for path in ("/etc/resolv.conf", "/run/systemd/resolve/resolv.conf"):
        if Path(path).is_file():
            for line in Path(path).read_text().splitlines():
                words = line.split()
                if len(words) >= 2 and words[0] == "nameserver":
                    found.append(words[1])
    return found


def public_dns(resolvers):
    public = set()
    for name in resolvers:
        ip = ipaddress.ip_address(name)
        if ip.version == 4 and ip.is_global and not ip.is_multicast:
            public.add(str(ip))
    if not public:
        raise ValueError("Specify public IPv4 DNS resolvers with --dns")
    return sorted(public)


def render(interface, resolvers):
    if not re.fullmatch(r"[A-Za-z0-9_.:-]{1,15}", interface):
        raise ValueError("Expected a Linux network interface name")
    return (
        (HERE / "public-web.nft")
        .read_text()
        .replace("__PUBLIC_INTERFACE__", interface)
        .replace("__DNS_SERVERS__", ", ".join(public_dns(resolvers)))
    )


def install_rootless_host_guard(account):
    uid = pwd.getpwnam(account).pw_uid
    if uid == 0 or os.geteuid() != 0:
        raise SystemExit("Run with sudo and specify a dedicated non-root site account.")
    unit = f"belltower-web-host@{uid}.service"
    rules = (HERE / "rootless-host.nft").read_text().replace("__UID__", str(uid))
    with tempfile.NamedTemporaryFile(mode="w") as tmp:
        tmp.write(rules)
        tmp.flush()
        subprocess.run(["/usr/sbin/nft", "-c", "-f", tmp.name], check=True)
        subprocess.run(
            ["install", "-Dm0644", tmp.name, f"/etc/belltower/rootless-web-{uid}.nft"],
            check=True,
        )
    subprocess.run(
        [
            "install",
            "-Dm0644",
            HERE / "belltower-web-host@.service",
            "/etc/systemd/system/belltower-web-host@.service",
        ],
        check=True,
    )
    dependency = Path(f"/etc/systemd/system/user@{uid}.service.d/belltower-web.conf")
    dependency.parent.mkdir(parents=True, exist_ok=True)
    dependency.write_text(f"[Unit]\nRequires={unit}\nAfter={unit}\n")
    subprocess.run(["systemctl", "daemon-reload"], check=True)
    subprocess.run(["systemctl", "reload-or-restart", unit], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--interface", help="Internet-facing interface (default: IPv4 default route)"
    )
    parser.add_argument(
        "--dns", action="append", help="Public upstream DNS server, repeatable"
    )
    parser.add_argument(
        "--print", action="store_true", help="Print the rules without installing"
    )
    parser.add_argument(
        "--rootless-user",
        metavar="ACCOUNT",
        help="Install the physical-host guard for this dedicated rootless Docker account",
    )
    args = parser.parse_args()
    if args.rootless_user:
        if args.interface or args.dns or args.print:
            parser.error(
                "--rootless-user installs the host guard and takes no bridge options"
            )
        install_rootless_host_guard(args.rootless_user)
        return
    interface = (
        args.interface
        or json.loads(
            subprocess.check_output(["ip", "-j", "-4", "route", "get", "1.1.1.1"])
        )[0]["dev"]
    )
    policy = render(interface, args.dns or public_resolvers())
    if args.print:
        print(policy, end="")
        return
    if os.geteuid() != 0:
        parser.exit(1, "Run the installer with sudo to install the host firewall.\n")
    with tempfile.NamedTemporaryFile(mode="w") as tmp:
        tmp.write(policy)
        tmp.flush()
        subprocess.run(["/usr/sbin/nft", "-c", "-f", tmp.name], check=True)
        subprocess.run(
            [
                "install",
                "-D",
                "-m",
                "0644",
                tmp.name,
                "/etc/belltower/workspace-web.nft",
            ],
            check=True,
        )
    subprocess.run(
        ["install", "-m", "0644", HERE / UNIT, Path("/etc/systemd/system") / UNIT],
        check=True,
    )
    subprocess.run(["systemctl", "daemon-reload"], check=True)
    subprocess.run(["systemctl", "enable", UNIT], check=True)
    subprocess.run(["systemctl", "restart", UNIT], check=True)
    print("The Belltower workspace firewall is active.")


if __name__ == "__main__":
    main()
