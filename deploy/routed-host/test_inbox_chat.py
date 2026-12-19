"""Run through with_account.py --desktop with a test server, built router and Chrome."""
import asyncio
from contextlib import closing, suppress
import json
import os
from pathlib import Path
import sqlite3
import threading
from types import SimpleNamespace
import unittest
import uuid
import zipfile
from unittest.mock import patch

from aiohttp import web

import host
from linux_service import healthy
import router
from routed_test_client import router_fixture
from test_first_chat import first_chat_fixture
from test_router import PEOPLE

BUILD = router.HERE / "build"


@unittest.skipUnless(
    all(os.environ.get(key) for key in ("PLAYWRIGHT_MODULE", "CHROME_EXECUTABLE", "BT_SERVER_BIN"))
    and os.environ.get("BELLTOWER_ACCOUNT_ORIGIN", "").startswith("https://127.0.0.1:")
    and all((BUILD / name).is_file() for name in ("bt_inbox.so", "workspace-tls_bg.wasm", "workspace-tls.js")),
    "build the inbox and browser and use with_account.py --desktop with Chrome and bt-server",
)
class InboxChatTests(unittest.IsolatedAsyncioTestCase):
    async def test_agent_and_people_share_one_transcript(self):
        await self.exercise(consistency=False)

    async def test_destination_presence_and_private_return(self):
        await self.exercise(consistency=True)

    async def exercise(self, *, consistency):
        root, config, env, provider, port = self.enterContext(first_chat_fixture())
        state = root / "host"
        pin, cert, secret = host.initialize(state)
        self.enterContext(patch.dict(PEOPLE, third=("0000-0000-0000-0003","Sam")))
        owner = PEOPLE["first"][0]

        # Check both human and agent sends from the shared composer.
        writes = []
        store = host.Store(state / "access.sqlite")
        space = store.personal_workspace(owner)
        # Keep the provider waiting until a second account's ordinary message
        # reaches the requester. No model timing assumptions or sleeps.
        allow_reply = threading.Event()

        def tool(request):
            # The group request needs a choice, then one approved local command.
            messages = request["messages"]
            if "short chat title" in messages[0]["content"] or "Separate group task" not in json.dumps(messages):
                return None
            if messages[-1]["role"] == "user" and "Separate group task" in messages[-1]["content"]:
                return "sample-question", "ask", {"question": "Which sample?", "choices": ["A", "B"]}
            if messages[-1].get("tool_call_id") == "sample-question":
                return "sample-command", "shell", {"command": "echo sample"}
            return None

        provider.tool = tool
        handler = provider.RequestHandlerClass
        original_reply = handler.reply

        def wait_for_conversation(request, content_type, body):
            if content_type == "text/event-stream":
                allow_reply.wait(timeout=25)
                if consistency:
                    body = body.replace(b'"finish_reason": "stop"', b'"finish_reason": "length"')
                    body = body.replace(b'"model": "gpt-5.4"', b'"model": "fixture-reported"')
            original_reply(request, content_type, body)

        self.enterContext(patch.object(handler, "reply", wait_for_conversation))
        self.addCleanup(allow_reply.set)

        def completions():
            # The first message also schedules an independent chat title.
            return [r for r in provider.requests if "short chat title" not in r["messages"][0]["content"]]

        async def checkpoint(request):
            count = monitor.execute("SELECT COUNT(*) FROM messages").fetchone()[0]
            return web.json_response(dict(messages=count, completions=len(completions()),
                tasks=len(store.visible(space, owner)), writes=len(writes), contacted=bool(provider.requests)))

        async def change_model(request):
            # A second authorized client changes the private host task.
            task, = store.visible(space, owner)
            endpoint = f"{url}/sessions/{task}"
            async with client(headers={"Authorization": "Bearer " + token.read_text()}) as other:
                location = await other.get(endpoint + "/location")
                location.raise_for_status()
                branch = (await location.json())["active_branch_id"]
                changed = await other.post(endpoint, json={"branch_id": branch, "model_id": "fixture-other",
                                                           "reset_model_to_default": False})
                changed.raise_for_status()
            return web.Response(status=204)

        async def share(request):
            task, = store.visible(space, owner)
            guest, name = PEOPLE["third"]
            store.login(guest, name)
            invitation = store.invite(space, owner, root=task, enable_sharing=True)
            store.join(invitation, guest)
            allow_reply.set()
            return web.Response(status=204)

        async def finish(request):
            allow_reply.set()
            return web.Response(status=204)

        expire_stream = asyncio.Event()
        interrupt_usage = asyncio.Event()

        async def expire(request):
            expire_stream.set()
            return web.Response(status=204)

        async def hold(request):
            allow_reply.clear()
            return web.Response(status=204)

        async def interrupt(request):
            interrupt_usage.set()
            return web.Response(status=204)

        origin, client, runner, site = await router_fixture(root, build=BUILD,
            routes=[web.get("/test/checkpoint", checkpoint), web.post("/test/finish", finish),
                    web.post("/test/share", share), web.post("/test/hold", hold),
                    web.post("/test/change-model", change_model), web.post("/test/expire-stream", expire),
                    web.post("/test/interrupt-usage", interrupt)])
        self.addAsyncCleanup(runner.cleanup)
        # Keep one observer open across WAL checkpoints. It never writes rows.
        monitor = self.enterContext(closing(sqlite3.connect(root / "registry.sqlite.inbox")))
        monitor.execute("PRAGMA query_only=ON")
        registry = router.Registry({}, {}, root / "registry.sqlite")
        with closing(registry.db):
            registry.register(pin, router.digest(secret), owner)
        await site.start()

        # Use the native workspace controller in a disposable project, without Docker.
        server = Path(os.environ["BT_SERVER_BIN"]).resolve()
        project = state / "files"
        project.mkdir()
        (project / "ProjectTwo").mkdir()
        self.enterContext(patch.dict(os.environ, BELLTOWER_CONFIG_DIR=str(config),
            BELLTOWER_HOST_NAME="Fixture host"))
        env.update(BELLTOWER_PROJECT_BASE=str(project), BELLTOWER_TRUSTED_NATIVE="1",
                   BELLTOWER_SERVICE_CONFIG=str(config), OPENAI_API_KEY="fixture-model-key",
                   NO_PROXY="127.0.0.1,localhost")
        token = state / "server.token"
        token.write_text(str(uuid.uuid4()))
        url = f"http://127.0.0.1:{port}"
        controller = await asyncio.create_subprocess_exec(server, "--host", "127.0.0.1", "--port", str(port),
            "--connection", "openai", "--join-token-file", token, env=env, cwd=project, stdout=asyncio.subprocess.DEVNULL)

        async def stop():
            if controller.returncode is None:
                controller.terminate()
            await controller.wait()
        self.addAsyncCleanup(stop)
        async with asyncio.timeout(15):
            while not await healthy(url, token):
                self.assertIsNone(controller.returncode)
                await asyncio.sleep(.05)

        # Observe the real gateway after inner TLS termination.
        proxy = host.gateway.proxy_workspace

        async def watch(request):
            if interrupt_usage.is_set() and request.path.endswith("/task-usage"):
                interrupt_usage.clear()
                return web.Response(status=503)
            if expire_stream.is_set() and request.path.endswith("/events/stream"):
                expire_stream.clear()
                return web.Response(status=403)
            if request.method != "GET":
                writes.append((request.method, request.path))
            return await proxy(request)

        self.enterContext(patch.object(host.gateway, "proxy_workspace", watch))
        self.enterContext(patch.object(host.gateway, "ClientSession", client))
        args = SimpleNamespace(origin=origin, server=server, owner=owner, native_url=url,
                               image="unused", connection="openai")
        ready = asyncio.Event()
        gateway = asyncio.create_task(host.run_gateway(args, state, pin, cert, secret,
            lambda stage: ready.set() if stage == "online" else None))

        async def disconnect():
            gateway.cancel()
            with suppress(asyncio.CancelledError):
                await gateway
        self.addAsyncCleanup(disconnect)
        await asyncio.wait_for(ready.wait(), timeout=15)

        script = Path(__file__).with_name("tests") / "inbox-chat.mjs"
        ca = str(root / "router.pem")
        browser = await asyncio.create_subprocess_exec("node", script, stdin=asyncio.subprocess.PIPE,
            env=dict(os.environ, NODE_EXTRA_CA_CERTS=ca))
        try:
            data = json.dumps(dict(origin=origin, pin=pin, cert=ca, people=PEOPLE,
                                   consistency=consistency, traceDir=str(root))).encode()
            await asyncio.wait_for(browser.communicate(data), timeout=175)
        finally:
            if browser.returncode is None:
                browser.kill()
                await browser.wait()
        self.assertEqual(browser.returncode, 0)
        if consistency:
            self.assertEqual(len(completions()), 2)
            self.assertFalse(store.account_tasks(space))
            self.assertNotIn("wrong destination", json.dumps(provider.requests))
            self.assertNotIn("stale model", json.dumps(provider.requests))
            return
        archive, = root.glob("*.bttrace")
        branch, event = archive.stem.split("_")
        with zipfile.ZipFile(archive) as trace:
            events = [json.loads(line)["event"]
                      for path in trace.namelist() if path.endswith("/events.jsonl")
                      for line in trace.read(path).splitlines()]
        source, = [e for e in events if e["event_id"] == event]
        self.assertEqual(source["branch_id"], branch)
        self.assertIn(source["session_id"], store.account_tasks(space))
        answer = source["payload"]["MessageAppended"]["message"]
        self.assertEqual(answer["role"], "Assistant")
        self.assertIn("Fixture reply", json.dumps(answer["parts"]))
        self.assertNotIn("Unrelated private note", json.dumps(events))
        self.assertEqual(store.visible(space, owner), store.account_tasks(space))
        self.assertEqual(len(store.visible(space, owner)), 2)
        for task in store.visible(space, owner):
            self.assertEqual([person["subject"] for person in store.audience(space, task, owner)], [owner])
        completion, followup, group, choice, command, disconnected = completions()
        self.assertIn("B", choice["messages"][-1]["content"])
        self.assertIn("sample", command["messages"][-1]["content"])
        self.assertIn("Same task please",json.dumps(followup))
        self.assertNotIn("Same task please",json.dumps(group))
        self.assertNotIn("Sample A",json.dumps(group))
        self.assertNotIn("I will check the data.", json.dumps(provider.requests))
        self.assertNotIn("Human chat still works", json.dumps(provider.requests))
        self.assertNotIn("Unrelated private note", json.dumps(provider.requests))
        self.assertNotIn("Can we compare the controls next?", json.dumps(provider.requests))
        user, = [m["content"] for m in completion["messages"] if m["role"] == "user"]
        # The hosted harness appends its own participant directory after the prompt.
        self.assertEqual(user.split("\n\n[Chat directory:", 1)[0],
                         f"[{owner}] Describe this sample.\n\n> You\n> Sample A, 42 records")
