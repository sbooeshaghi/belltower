"""Run a real acceptance command with a disposable signed-in HTTPS test account."""

import asyncio
import json
import os
from pathlib import Path
import sys
import tempfile

from test_native_account import approve_process, command, identity, run


async def main():
    # UI tests exercise the selected helper even when an older CLI sits beside it.
    desktop = sys.argv[1] == "--desktop"
    if desktop:
        sys.argv.pop(1)
    fixture = sys.argv[1] == "--fixture"
    cli = (
        Path(sys.argv[2])
        if fixture
        else Path(os.environ["BT_SERVER_BIN"])
        .absolute()
        .with_name("belltower.exe" if os.name == "nt" else "belltower")
    )
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=str(root / "config"), BELLTOWER_AUTH_STORE="file")
        env.pop("BELLTOWER_CONFIG_DIR", None)
        if fixture:
            env["TMPDIR"] = temp
        async with identity(root, env) as authorize:
            # On a case-insensitive Mac, "belltower" also resolves to the app's
            # GUI executable "Belltower". Only launch the exact CLI filename.
            if not desktop and cli.name in os.listdir(cli.parent) and cli.is_file():
                await approve_process(
                    await command(cli, env, root, "login", "--device-auth"), authorize
                )
                logout = (cli, "logout")
            else:
                # The Mac GUI always signs in via its own server helper.
                server = Path(os.environ["BT_SERVER_BIN"]).resolve()
                process = await asyncio.create_subprocess_exec(
                    server,
                    "--desktop-account",
                    "login",
                    cwd=root,
                    env=env,
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                )
                prompt = json.loads(
                    await asyncio.wait_for(process.stdout.readline(), 10)
                )
                await authorize(prompt["code"])
                result = json.loads(
                    await asyncio.wait_for(process.stdout.readline(), 15)
                )
                assert await process.wait() == 0 and result["subject"]
                logout = (server, "--desktop-account", "logout")
            try:
                if fixture:
                    print(
                        json.dumps(
                            {
                                k: v
                                for k, v in env.items()
                                if k.startswith("BELLTOWER_ACCOUNT_") or k == "TMPDIR"
                            }
                        ),
                        flush=True,
                    )
                    await asyncio.to_thread(sys.stdin.readline)
                    return 0
                process = await asyncio.create_subprocess_exec(*sys.argv[1:], env=env)
                return await process.wait()
            finally:
                await run(await command(logout[0], env, root, *logout[1:]))


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
