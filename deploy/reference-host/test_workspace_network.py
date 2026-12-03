"""Optional live checks use two disposable workers on the installed public-web bridge."""

import json
import os
import subprocess
import unittest
import uuid
from unittest.mock import call, patch

import workspace_network as network


class PolicyTests(unittest.TestCase):
    def test_missing_firewall_cannot_start_an_online_worker(self):
        info = {
            "State": {"Running": False},
            "NetworkSettings": {"Networks": {"none": {}}},
        }
        with patch.object(network, "docker", return_value=json.dumps([info])) as docker:
            with patch.object(network.Path, "is_file", return_value=False):
                with self.assertRaisesRegex(RuntimeError, "firewall"):
                    network.start_worker("worker", "public-web")
        docker.assert_called_once_with("container", "inspect", "worker")

    def test_unexpected_existing_network_is_left_alone(self):
        info = {"NetworkSettings": {"Networks": {"another-project": {}}}}
        with patch.object(network, "docker", return_value=json.dumps([info])) as docker:
            with self.assertRaisesRegex(RuntimeError, "Unexpected network"):
                network.start_worker("worker", "public-web")
        self.assertEqual(docker.call_count, 1)

    def test_failed_attachment_restores_offline_network(self):
        info = {
            "State": {"Running": True},
            "NetworkSettings": {"Networks": {"none": {}}},
            "HostConfig": {"RestartPolicy": {"Name": "no"}},
        }
        with patch.object(network, "check_bridge"):
            with patch.object(
                network,
                "docker",
                side_effect=[
                    json.dumps([info]),
                    "",
                    subprocess.CalledProcessError(1, "docker network connect"),
                    "",
                ],
            ) as docker:
                with self.assertRaises(subprocess.CalledProcessError):
                    network.start_worker("worker", "public-web")
        self.assertEqual(
            docker.call_args_list,
            [
                call("container", "inspect", "worker"),
                call("network", "disconnect", "none", "worker"),
                call("network", "connect", network.WEB, "worker"),
                call("network", "connect", "none", "worker"),
            ],
        )

    def test_rejects_a_bridge_with_peer_access_enabled(self):
        net = {
            "Driver": "bridge",
            "Internal": False,
            "EnableIPv6": False,
            "Options": {"com.docker.network.bridge.name": network.BRIDGE},
        }
        with patch.object(network.Path, "is_file", return_value=True):
            with patch.object(network, "docker", return_value=json.dumps([net])):
                with self.assertRaisesRegex(
                    RuntimeError, "expected filtered Docker bridge"
                ):
                    network.check_bridge()


@unittest.skipUnless(
    os.environ.get("BT_TEST_WEB_NETWORK") == "1",
    "requires the installed workspace firewall and Docker",
)
class LiveNetworkTests(unittest.TestCase):
    def test_public_web_peer_isolation_restart_and_offline(self):
        network.check_bridge()
        image = os.environ.get("BT_WORKER_IMAGE", "belltower-workspace")

        def create(*command):
            name = "bt-web-test-" + uuid.uuid4().hex
            ident = network.docker(
                "create",
                "--network",
                "none",
                "--name",
                name,
                "--cap-drop",
                "ALL",
                "--read-only",
                "--security-opt",
                "no-new-privileges",
                image,
                *command,
            )
            self.addCleanup(network.docker, "container", "rm", "-f", ident)
            network.start_worker(name, "public-web")
            return ident

        def python(worker, script, *args):
            return network.docker("exec", worker, "python3", "-c", script, *args)

        worker = create("sleep", "infinity")
        peer = create("python3", "-m", "http.server", "80")
        peer_ip = json.loads(network.docker("inspect", peer))[0]["NetworkSettings"][
            "Networks"
        ][network.WEB]["IPAddress"]
        gateway = json.loads(network.docker("network", "inspect", network.WEB))[0][
            "IPAM"
        ]["Config"][0]["Gateway"]
        self.assertEqual(
            python(
                peer,
                "import urllib.request as u; print(u.urlopen('http://127.0.0.1', timeout=3).status)",
            ),
            "200",
        )
        # The peer is actually listening on an allowed web port. No services or
        # data belonging to another user are used for this isolation check.
        denied = """import socket, sys
try:
    s = socket.create_connection((sys.argv[1], int(sys.argv[2]) if len(sys.argv)>2 else 80), timeout=2)
except OSError:
    print('blocked')
else:
    s.close()
    raise SystemExit('unexpected connection')
"""
        lookup = """import json, urllib.request
url = 'https://api.crossref.org/works/10.1093/bioinformatics/btp352'
with urllib.request.urlopen(url, timeout=15) as r:
    print(json.load(r)['message']['DOI'])
"""
        for restart in (False, True):
            if restart:
                network.docker("restart", worker)
            self.assertEqual(
                python(worker, lookup).lower(), "10.1093/bioinformatics/btp352"
            )
            self.assertEqual(python(worker, denied, peer_ip), "blocked")
            self.assertEqual(python(worker, denied, gateway), "blocked")
            # Use a known listening public HTTPS address of this physical host.
            # In a rootless engine it is outside the bridge's network namespace.
            if host := os.environ.get("BT_TEST_WEB_HOST"):
                self.assertEqual(python(worker, denied, host, "443"), "blocked")
        network.start_worker(worker, "offline")
        self.assertEqual(python(worker, denied, "1.1.1.1"), "blocked")
        self.assertEqual(
            set(
                json.loads(network.docker("inspect", worker))[0]["NetworkSettings"][
                    "Networks"
                ]
            ),
            {"none"},
        )


if __name__ == "__main__":
    unittest.main()
