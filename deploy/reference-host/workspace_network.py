"""Start an existing worker offline or on the host's filtered public-web bridge."""

import argparse
import json
from pathlib import Path
import subprocess


WEB = "belltower-web"
BRIDGE = "bt-web0"
READY = Path("/run/belltower-workspace-web/ready")
OPTIONS = {
    "com.docker.network.bridge.name": BRIDGE,
    "com.docker.network.bridge.enable_icc": "false",
}


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True, timeout=45).strip()


def check_bridge(*, create=False):
    if not READY.is_file():
        raise RuntimeError("The Belltower workspace firewall is not active.")
    if (
        create
        and WEB not in docker("network", "ls", "--format", "{{.Name}}").splitlines()
    ):
        docker(
            "network",
            "create",
            "--driver",
            "bridge",
            "--ipv6=false",
            "--opt",
            f"com.docker.network.bridge.name={BRIDGE}",
            "--opt",
            "com.docker.network.bridge.enable_icc=false",
            WEB,
        )
    (net,) = json.loads(docker("network", "inspect", WEB))
    if (
        net["Driver"] != "bridge"
        or net["Internal"]
        or net["EnableIPv6"]
        or any(net["Options"].get(k) != v for k, v in OPTIONS.items())
    ):
        raise RuntimeError(f"{WEB} is not the expected filtered Docker bridge.")


def start_worker(container, mode):
    if mode not in ("offline", "public-web"):
        raise ValueError("BT_WORKSPACE_NETWORK must be offline or public-web")
    target = WEB if mode == "public-web" else "none"
    (info,) = json.loads(docker("container", "inspect", container))
    networks = set(info["NetworkSettings"]["Networks"])
    if networks - {"none", WEB} or len(networks) > 1:
        raise RuntimeError(f"Unexpected network on {container}; refusing to change it.")
    running = info["State"]["Running"]
    if target == WEB or (not running and WEB in networks):
        check_bridge()
    if target == WEB and info["HostConfig"]["RestartPolicy"]["Name"] not in ("", "no"):
        # On reboot the gateway must check the firewall before this worker runs.
        docker("update", "--restart=no", container)
    if not running:
        docker("start", container)
    if networks == {target}:
        return
    for old in networks:
        docker("network", "disconnect", old, container)
    try:
        docker("network", "connect", target, container)
    except subprocess.SubprocessError:
        if target != "none":
            docker("network", "connect", "none", container)
        raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    actions.add_parser("provision", help="Create or check the public-web Docker bridge")
    start = actions.add_parser(
        "start", help="Apply the network mode to existing workers"
    )
    start.add_argument("mode", choices=("offline", "public-web"))
    start.add_argument("containers", nargs="+")
    args = parser.parse_args()
    if args.action == "provision":
        check_bridge(create=True)
    else:
        for container in args.containers:
            start_worker(container, args.mode)
