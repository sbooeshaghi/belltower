"""Settings for one standalone installation. Only the gateway reads host.json."""

import getpass
import json
import os
import re
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlsplit

CALLBACK = "/auth/callback"
ORCID_ID = r"[0-9]{4}-[0-9]{4}-[0-9]{4}-[0-9]{3}[0-9X]"
ORCID_SITES = {
    "production": "https://orcid.org",
    "sandbox": "https://sandbox.orcid.org",
}


def provider_environment(state):
    """Run every credential CLI against the same standalone installation."""
    return dict(
        os.environ, BT_HOST_STATE=str(state),
        BELLTOWER_ACCOUNT_DIR=os.environ.get("BELLTOWER_ACCOUNT_DIR", str(state / "opensci")),
        BELLTOWER_CONFIG_DIR=os.environ.get("BELLTOWER_SERVICE_CONFIG", str(state / "provider")), BELLTOWER_AUTH_STORE="file",
    )


def https_origin(value):
    url = urlsplit(value)
    if (
        url.scheme != "https"
        or not url.hostname
        or url.username is not None
        or url.password is not None
        or url.path not in ("", "/")
        or url.query
        or url.fragment
        or any(c.isspace() or c == "\\" for c in value)
        or url.port == 0
    ):
        raise ValueError(
            "Enter the public HTTPS origin, for example https://lab.example.org."
        )
    return "https://" + url.netloc


def validate(site):
    site["origin"] = https_origin(site["origin"])
    if not re.fullmatch(ORCID_ID, site["owner"]):
        raise ValueError("Enter the initial owner's ORCID iD, including hyphens.")
    if site["environment"] not in ORCID_SITES:
        raise ValueError("Choose the ORCID environment production or sandbox.")
    if not site["client_id"].strip() or not site["client_secret"].strip():
        raise ValueError("Both ORCID client credentials are required.")
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", site["connection"]):
        raise ValueError("Enter a Belltower model connection name.")
    site["port"] = int(site["port"])
    if not 1 <= site["port"] <= 65535:
        raise ValueError("Enter a port between 1 and 65535.")
    return site


def load_site(state):
    path = state / "host.json"
    if path.stat().st_mode & 0o077:
        raise ValueError(
            f"Restrict access to site credentials with chmod 600 '{path}'."
        )
    return validate(json.loads(path.read_text()))


def setting(variable, label, default=None):
    if value := os.environ.get(variable):
        return value.strip()
    if sys.stdin.isatty():
        answer = input(label + (f" [{default}]" if default else "") + ": ").strip()
        if answer:
            return answer
    if default is not None:
        return default
    raise ValueError(f"{label} is required. Set {variable} for unattended setup.")


def configure_site(state):
    if (state / "host.json").exists():
        return load_site(state)
    if (state / "access.sqlite").exists():
        raise ValueError(
            "This directory already contains a team host. Choose fresh BT_HOST_STATE for the new site."
        )
    origin = https_origin(setting("BT_PUBLIC_ORIGIN", "Public HTTPS origin"))
    environment = setting("BT_ORCID_ENVIRONMENT", "ORCID environment", "production")
    if environment not in ORCID_SITES:
        raise ValueError("Choose the ORCID environment production or sandbox.")
    print(
        f"Register {origin}{CALLBACK} at {ORCID_SITES[environment]}/developer-tools",
        flush=True,
    )
    client_id = setting("BT_ORCID_CLIENT_ID", "ORCID client ID")
    if path := os.environ.get("BT_ORCID_CLIENT_SECRET_FILE"):
        secret = Path(path).read_text().strip()
    elif sys.stdin.isatty():
        secret = getpass.getpass("ORCID client secret: ").strip()
    else:
        raise ValueError("Supply BT_ORCID_CLIENT_SECRET_FILE for unattended setup.")
    site = validate(
        dict(
            origin=origin,
            environment=environment,
            client_id=client_id,
            client_secret=secret,
            owner=setting("BT_INITIAL_OWNER", "Initial owner's ORCID iD"),
            connection=setting("BT_CONNECTION", "Model connection", "openrouter"),
            port=int(setting("BT_PORT", "Loopback port", "7401")),
        )
    )
    # Publish a complete 0600 file once, even if two setup processes race.
    with tempfile.NamedTemporaryFile("w", dir=state) as config:
        json.dump(site, config, indent=2)
        config.write("\n")
        config.flush()
        try:
            os.link(config.name, state / "host.json")
        except FileExistsError:
            return load_site(state)
    return site
