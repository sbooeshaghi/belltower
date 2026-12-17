"""Configuration tests and an opt-in test of the documented clone-to-install path."""

from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

from site_config import configure_site, load_site
from store import Store

HOST = Path(__file__).with_name("bt-host").resolve()


class InstallationTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.state = self.base / "lab"
        self.state.mkdir(mode=0o700)
        secret = self.base / "registration"
        secret.write_text("standalone-fixture-secret")
        self.settings = dict(
            BT_HOST_STATE=str(self.state),
            BT_PUBLIC_ORIGIN="https://lab.example.org",
            BT_ORCID_ENVIRONMENT="sandbox",
            BT_ORCID_CLIENT_ID="APP-TEST",
            BT_ORCID_CLIENT_SECRET_FILE=str(secret),
            BT_INITIAL_OWNER="0000-0002-1825-0097",
            BT_CONNECTION="local",
            BT_PORT="7401",
        )

    def test_repeat_setup_keeps_private_settings_and_existing_state(self):
        with patch.dict(os.environ, self.settings, clear=True):
            site = configure_site(self.state)
        self.assertEqual((self.state / "host.json").stat().st_mode & 0o777, 0o600)
        store = Store(self.state / "access.sqlite")
        store.bind_issuer("https://sandbox.orcid.org")
        token = store.login(site["owner"], "Owner", initial_owner=site["owner"])
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(configure_site(self.state), site)
        self.assertEqual(store.account(token)["name"], "Owner")
        with self.assertRaisesRegex(ValueError, "another sign-in issuer"):
            store.bind_issuer("https://orcid.org")
        (self.state / "host.json").chmod(0o644)
        with self.assertRaisesRegex(ValueError, "chmod 600"):
            load_site(self.state)

    def test_existing_host_cannot_be_adopted_as_a_fresh_site(self):
        Store(self.state / "access.sqlite")
        with self.assertRaisesRegex(ValueError, "fresh BT_HOST_STATE"):
            configure_site(self.state)
        self.assertFalse((self.state / "host.json").exists())

    @unittest.skipUnless(
        os.environ.get("BT_TEST_INSTALL") == "1",
        "set BT_TEST_INSTALL=1 for a clean build",
    )
    def test_installed_commands_and_gateway(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = dict(os.environ, **self.settings)
        env.update(
            BT_INITIAL_OWNER="0000-0000-0000-0001",
            BT_PORT=str(port),
            BELLTOWER_CONFIG_DIR=str(self.base / "personal"),
            LAB_MODEL_TOKEN="fixture-model",
            LAB_SEARCH_TOKEN="fixture-search",
        )
        subprocess.run([HOST, "setup"], check=True, env=env)
        config = (self.state / "host.json").read_bytes()
        # The just-built CLI can sign in before provisioning the first key.
        fixture = subprocess.Popen(
            [sys.executable, HOST.parent.parent / "routed-host/with_account.py", "--fixture",
             HOST.parents[2] / "target/release/belltower"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        )
        self.addCleanup(fixture.communicate, timeout=30)
        env.update(json.loads(fixture.stdout.readline()))
        del env["BT_ORCID_CLIENT_SECRET_FILE"]
        # Exercise authenticated verification without contacting a public provider.
        class Catalog(BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path != "/v1/models" or self.headers.get("Authorization") != "Bearer fixture-model":
                    self.send_error(401)
                    return
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"data":[{"id":"test-model"}]}')

        catalog = ThreadingHTTPServer(("127.0.0.1", 0), Catalog)
        self.addCleanup(catalog.server_close)
        self.addCleanup(catalog.shutdown)
        threading.Thread(target=catalog.serve_forever, daemon=True).start()
        settings = self.state / "provider/config.toml"
        settings.parent.mkdir(mode=0o700, exist_ok=True)
        settings.write_text(f"""
[connections.lab]
provider = "openai-compatible"
base_url = "http://127.0.0.1:{catalog.server_port}/v1"
default_model = "test-model"
auth_sources = ["env:LAB_SETUP_FIXTURE"]
""")
        for args in [
            ["provider", "connect", "lab", "--api-key-env", "LAB_MODEL_TOKEN"],
            ["web", "configure", "exa", "--api-key-env", "LAB_SEARCH_TOKEN"],
        ]:
            subprocess.run([HOST, "cli", *args], check=True, env=env)
        vault = self.state / "provider/auth.json"
        credentials = vault.read_bytes()
        for key in ("LAB_MODEL_TOKEN", "LAB_SEARCH_TOKEN"):
            self.assertIn(key.encode(), credentials)
        self.assertNotIn(b"standalone-fixture-secret", credentials)
        self.assertNotIn(b"fixture-search", credentials)
        status = subprocess.check_output(
            [HOST, "cli", "web", "status"], env=env, text=True
        )
        self.assertIn("Search backend: exa", status)
        self.assertIn("Fetch backend: direct_http", status)
        self.assertFalse((self.base / "personal").exists())
        subprocess.run([HOST, "setup"], check=True, env=env)
        self.assertEqual((self.state / "host.json").read_bytes(), config)
        self.assertEqual(vault.read_bytes(), credentials)

        proc = subprocess.Popen([HOST, "serve"], env=env)
        try:
            for _ in range(100):
                http = HTTPConnection("127.0.0.1", port, timeout=2)
                try:
                    http.request("GET", "/health")
                    self.assertEqual(json.load(http.getresponse())["status"], "ok")
                    break
                except ConnectionRefusedError:
                    self.assertIsNone(proc.poll())
                    time.sleep(0.1)
                finally:
                    http.close()
            else:
                self.fail("Installed gateway did not start")
            http.request("GET", "/auth/start")
            response = http.getresponse()
            self.assertEqual(response.status, 302)
            redirect = urlsplit(response.headers["Location"])
            self.assertEqual(
                (redirect.netloc, redirect.path),
                ("sandbox.orcid.org", "/oauth/authorize"),
            )
            params = parse_qs(redirect.query)
            self.assertEqual(
                params["redirect_uri"], ["https://lab.example.org/auth/callback"]
            )
            self.assertEqual(params["client_id"], ["APP-TEST"])
            self.assertNotIn("client_secret", params)
            http.close()
        finally:
            proc.terminate()
            proc.wait(timeout=10)
