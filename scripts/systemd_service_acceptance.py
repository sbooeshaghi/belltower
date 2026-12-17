"""Check the installed Linux service across the last logout on a disposable Actions VM."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import subprocess
import sys
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "deploy/routed-host"))
from test_first_chat import first_chat_fixture
from test_native_account import approve_process, command, identity, run


async def check(user, bundle, published):
    home = Path("/home") / user
    cli = home / "bin/belltower"
    uid = subprocess.check_output(["id", "-u", user], text=True).strip()
    runtime = f"/run/user/{uid}"
    with first_chat_fixture() as (root, config, env, provider, port):
        async with identity(root, env) as authorize:
            subprocess.run(["sudo", "cp", "-a", bundle, cli.parent], check=True)
            subprocess.run(["sudo", "cp", "-a", config, root / "router.pem", home], check=True)
            subprocess.run(["sudo", "chown", "-R", user, home], check=True)
            subprocess.run(["sudo", "loginctl", "enable-linger", user], check=True)
            settings = [
                f"HOME={home}", f"XDG_RUNTIME_DIR={runtime}", f"XDG_CONFIG_HOME={home}/.config",
                f"BELLTOWER_CONFIG_DIR={home}/config", f"BT_HOST_STATE={home}/host",
                f"BELLTOWER_ACCOUNT_DIR={home}/account", f"BELLTOWER_ACCOUNT_CA_FILE={home}/router.pem",
                "BELLTOWER_ACCOUNT_ORIGIN=" + env["BELLTOWER_ACCOUNT_ORIGIN"], "BELLTOWER_AUTH_STORE=file",
            ]
            # Keep both the user manager and the detached fallback on local fixtures.
            fixture = ["OPENAI_API_KEY=fixture-key", f"DOCKER_HOST=unix://{home}/no-engine"]
            manager_env = fixture.copy()
            # Only the public v0.1.28 unit predates passing the test account origin
            # and CA through systemd. The candidate must supply these itself.
            if published and subprocess.check_output([bundle / "belltower", "--version"],
                                                      text=True).strip() == "belltower 0.1.28":
                manager_env.extend(v for v in settings if v.startswith((
                    "BELLTOWER_ACCOUNT_ORIGIN=", "BELLTOWER_ACCOUNT_CA_FILE=", "BELLTOWER_AUTH_STORE=")))
            base = ["-Hu", user, "env", "-C", str(home), *settings, *fixture]
            detached = [f"XDG_RUNTIME_DIR={home}/no-runtime", "DBUS_SESSION_BUS_ADDRESS=unix:path=/no-test-bus"]

            async def execute(*args):
                return (await run(await command("sudo", os.environ, "/tmp", *args))).decode().strip()

            async def service(action, mode=()):
                return await execute(*base, *mode, cli, "service", action)

            async def turn(mode=()):
                assert "Private server: running" in await service("status", mode)
                before = len(provider.requests)
                response = await execute(*base, *mode, cli, "run", "--server", f"http://127.0.0.1:{port}",
                                         "--connection", "openai", "--no-setup", "--prompt", "Check the service", "--json")
                assert json.loads(response)["assistant_text"] == "Fixture reply", response
                assert any(r.get("model") == "gpt-5.4" for r in provider.requests[before:])

            await approve_process(
                await command("sudo", os.environ, "/tmp", *base, cli, "login", "--device-auth"), authorize)
            try:
                # A real PAM login must exist while the service starts. The transient
                # login exits before any of the checks from the next client.
                pid = await execute(
                    "systemd-run", "--quiet", "--wait", "--pipe", "--uid", user, "-p", "PAMName=login",
                    "/usr/bin/env", *settings, "/bin/bash", "-ec",
                    f"""
                    loginctl show-session self -p Id --value >&2
                    systemctl --user set-environment {' '.join(manager_env)}
                    {cli} service start >&2 || {{
                        journalctl --user -u 'belltower-*.service' -n 20 --no-pager >&2
                        exit 1
                    }}
                    systemctl --user show 'belltower-*.service' -p MainPID --value
                    """)
                assert int(pid) > 0
                async with asyncio.timeout(20):
                    while await execute("loginctl", "show-user", user, "-p", "State", "--value") != "lingering":
                        await asyncio.sleep(.25)
                show_pid = [*base, "systemctl", "--user", "show", "belltower-*.service", "-p", "MainPID", "--value"]
                assert await execute(*show_pid) == pid
                await turn()
                print("The same user service answered after the last logout.")
                await service("stop")
                assert "Private server: stopped" in await service("status")
                await service("start")
                assert int(await execute(*show_pid)) > 0
                await turn()
                await service("stop")

                await service("start", detached)
                assert not await execute(*base, "systemctl", "--user", "list-units", "--no-legend",
                                         "--state=active", "belltower-*.service")
                await turn(detached)
                await service("stop", detached)
                print("The restarted unit and detached fallback answered with the configured provider.")
            finally:
                await execute(*base, cli, "logout")


if __name__ == "__main__":
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or sys.platform != "linux":
        sys.exit("Run only on a disposable GitHub-hosted Linux runner.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--published", action="store_true")
    args = parser.parse_args()
    user = "btcheck" + uuid4().hex[:10]
    subprocess.run(["sudo", "useradd", "--create-home", user], check=True)
    try:
        asyncio.run(check(user, args.bundle.resolve(), args.published))
    finally:
        subprocess.run(["sudo", "loginctl", "disable-linger", user])
        subprocess.run(["sudo", "loginctl", "terminate-user", user])
        uid = subprocess.check_output(["id", "-u", user], text=True).strip()
        subprocess.run(["sudo", "systemctl", "stop", f"user@{uid}.service"], check=True)
        subprocess.run(["sudo", "userdel", "-r", user], check=True)
