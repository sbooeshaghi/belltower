"""Exercise first launch and tasks using the installed CLI."""
import argparse
from contextlib import contextmanager
import errno
from functools import partial
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile
import threading
import time
from urllib.request import Request, urlopen
from uuid import UUID


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, content_type, body):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply("application/json", b'{"data":[{"id":"gpt-5.4","object":"model"}]}')

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append(request)
        if self.path != "/v1/chat/completions":
            self.send_error(404)
            return
        response = {"id": "fixture", "object": "chat.completion.chunk", "created": 1, "model": "gpt-5.4",
                    "choices": [{"index": 0, "delta": {"role": "assistant", "content": "Fixture reply"},
                                 "finish_reason": "stop"}]}
        if getattr(self.server, "shell", None):
            call = {"index": 0, "id": "fixture-shell", "type": "function",
                    "function": {"name": "shell", "arguments": json.dumps({"command": self.server.shell})}}
            response["choices"] = [{"index": 0, "delta": {"role": "assistant", "tool_calls": [call]},
                                    "finish_reason": "tool_calls"}]
        self.reply("text/event-stream", ("data: " + json.dumps(response) + "\n\ndata: [DONE]\n\n").encode())


class Terminal:
    def __init__(self, executable, env, cwd, *args):
        self.pending = b""
        if os.name == "nt":
            from winpty import PtyProcess
            self.fd = PtyProcess.spawn([str(executable), *args], cwd=str(cwd), env=env, dimensions=(36, 120))
            return

        import fcntl
        import pty
        import struct
        import termios

        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(cwd)
            fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 120, 0, 0))
            os.execve(executable, [str(executable), *args], env)

    def send(self, data):
        if os.name == "nt":
            self.fd.write(data.decode())
        else:
            os.write(self.fd, data)

    def read(self, timeout):
        if timeout <= 0:
            raise TimeoutError
        if os.name == "nt":
            # PyWinpty 3.0.2 forwards ConPTY output through a socket. Receive
            # bytes with a deadline, including when a UTF-8 code point is split.
            stream = self.fd.fileobj
            stream.settimeout(timeout)
            return stream.recv(65536)
        import select
        if not select.select([self.fd], [], [], timeout)[0]:
            raise TimeoutError
        return os.read(self.fd, 65536)

    def expect(self, text, timeout=30):
        until = time.monotonic() + timeout
        while text not in self.pending:
            try:
                chunk = self.read(until - time.monotonic())
            except TimeoutError as exc:
                raise AssertionError(f"Terminal did not show {text!r}: {self.pending[-1800:]!r}") from exc
            except OSError as exc:
                if exc.errno != errno.EIO:
                    raise
                chunk = b""
            if not chunk:
                raise AssertionError(f"Terminal exited before {text!r}: {self.pending[-1500:]!r}")
            if b"\x1b[6n" in chunk:
                self.send(b"\x1b[1;1R")
            self.pending += chunk
        before, self.pending = self.pending.split(text, 1)
        return before

    def close(self):
        if os.name == "nt":
            if self.fd.isalive():
                subprocess.run(["taskkill", "/F", "/T", "/PID", str(self.fd.pid)], capture_output=True, timeout=10)
            self.fd.close()
            return
        try:
            os.killpg(self.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        os.close(self.fd)
        os.waitpid(self.pid, 0)


@contextmanager
def first_chat_fixture():
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
        provider.requests = []
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        root = Path(tmp)
        config = root / "config"
        config.mkdir()
        runtime = root / "run"
        runtime.mkdir(mode=0o700)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
            (config / "config.toml").write_text(
                f"[server]\nport = {port}\n[connections.openai]\n"
                f'base_url = "http://127.0.0.1:{provider.server_port}/v1"\ndefault_model = "gpt-5.4"\n'
                # Like the model, search uses a private test service. The packaged gateway
                # does not ship the router vault. Account grants have their own HTTPS tests.
                f'[web.backends.exa]\nbase_url = "http://127.0.0.1:{provider.server_port}/search"\n')
        env = dict(os.environ, HOME=tmp, BELLTOWER_CONFIG_DIR=str(config),
                   BT_HOST_STATE=str(root / "host"), TERM="xterm-256color",
                   BELLTOWER_AUTH_STORE="file", XDG_CONFIG_HOME=str(root / "xdg-config"),
                   XDG_RUNTIME_DIR=str(runtime),
                   DBUS_SESSION_BUS_ADDRESS=f"unix:path={root}/no-test-bus")
        if os.name == "nt":
            env.update(USERPROFILE=str(root), APPDATA=str(root / "appdata"),
                       LOCALAPPDATA=str(root / "local-appdata"), TEMP=str(root), TMP=str(root))
        env.pop("EXA_API_KEY", None)
        env.pop("OPENAI_API_KEY", None)
        for name in ("PYTHONHOME", "BELLTOWER_SERVICE_LAUNCHER"):
            env.pop(name, None)
        try:
            yield root, config, env, provider, port
        finally:
            provider.shutdown()


def private_api(config, port=None):
    if port is None:
        # A standalone --native controller chooses a free loopback port.
        token_file, = (config / "server-auth").glob("http_127_0_0_1_*.token")
        port = int(token_file.stem.split("_")[-1])
    else:
        token_file = config / "server-auth" / f"http_127_0_0_1_{port}.token"
    token = token_file.read_text().strip()

    def get(path):
        request = Request(f"http://127.0.0.1:{port}" + path, headers={"Authorization": "Bearer " + token})
        with urlopen(request, timeout=2) as response:
            return json.load(response)
    return get


def check(executable, *, published=False):
    import tomllib

    # Preserve the user's entry point. On macOS the installed command can be
    # a symlink and the launcher itself must find the bundled helpers.
    executable = Path(executable).absolute()
    hosted = (executable.parent / "belltower-host/gateway").is_file()
    if os.environ.get("BT_TEST_LINUX_BUNDLE"):
        assert hosted, "Packaged Linux releases must exercise the host setup path"
    with first_chat_fixture() as (root, config, env, provider, port):
        tmp = str(root)

        def service(command):
            return subprocess.check_output([executable, "service", command], env=env, text=True, cwd=tmp)
        try:
            if hosted:
                with socket.socket() as occupied:
                    occupied.bind(("127.0.0.1", port))
                    occupied.listen()
                    term = Terminal(executable, env, tmp)
                    try:
                        before = term.expect(f"Port {port} is already in use".encode())
                        assert b"Set up Belltower" not in before
                    finally:
                        term.close()
                service("start")
            project = root / "Private project Ω"
            project.mkdir()
            term = Terminal(executable, env, project)
            try:
                before = term.expect(b"Ask a question")
                assert b"Set up Belltower" not in before
                term.send(b"/setup\r")
                term.expect(b"Set up providers")
                # Adjacent words can be separated by terminal cursor movement.
                for word in (b"Model", b"provider", b"Web", b"search", b"provider"):
                    term.expect(word)
                term.expect(b"Back")
                term.send(b"\x1b")
                term.expect(b"\x1b[?2004h")
                if hosted:
                    term.send(b"/host\r")
                    term.expect(b"Check host status")
                    term.send(b"\r")
                    term.expect(b"Remote access: off")
                    term.expect(b"Press Return")
                    term.send(b"\r")
                    term.expect(b"\x1b[?2004h")
                draft = b"review the observations"
                term.send(b"\x1b[200~" + draft + b"\x1b[201~")
                term.expect(draft)
                term.send(b"\r")
                term.expect(b"Choose a model provider")
                term.send(b"\x1b")
                term.expect(b"\x1b[?2004h")
                term.expect(draft)
                term.send(b"\r")
                term.expect(b"Choose a model provider")
                def open_key_prompt():
                    import termios
                    term.send(b"openai\r")
                    term.expect(b"Connect your provider")
                    # A loopback provider cannot receive an OpenSci account key.
                    term.expect(b"Paste an API key")
                    term.send(b"\r")
                    before = term.expect(b"Enter API key for")
                    if published and b"\x1b[?2004h" not in before:
                        # The public 0.1.28 reader enables masking after printing
                        # the prompt and treats a pasted newline as submission.
                        print("::warning::Published CLI lacks bracketed key paste. "
                              "Testing masked entry only. Escape cannot undo a pasted newline.", flush=True)
                        until = time.monotonic() + 2
                        while termios.tcgetattr(term.fd)[3] & termios.ECHO and time.monotonic() < until:
                            time.sleep(.01)
                        assert not termios.tcgetattr(term.fd)[3] & termios.ECHO
                        return False
                    # A password manager can paste as soon as the prompt appears.
                    assert not termios.tcgetattr(term.fd)[3] & termios.ECHO
                    return True

                if open_key_prompt():
                    term.send(b"\x1b[200~cancelled-fixture-key\r\n\x1b[201~")
                    term.send(b"\x1b")
                    assert b"cancelled-fixture-key" not in term.expect(draft)
                    assert not provider.requests
                    term.send(b"\r")
                    term.expect(b"Choose a model provider")
                    open_key_prompt()
                term.send(b"fixture-model-key\r")
                assert b"fixture-model-key" not in term.expect(b"Choose a model")
                term.send(b"\r")
                term.expect(b"\x1b[?2004h")
                term.expect(draft)
                term.send(b"\r")
                get = private_api(config, port)
                chat = get("/chats")["sessions"][0]
                scope = get("/server/info").get("workspace_root")
                if scope:
                    assert scope in ("/no-files", "/workspace")
                    assert chat["project_root"].startswith(scope)
                else:
                    assert Path(chat["project_root"]).samefile(project), "the CLI lost the launch directory"
                session = chat["session_id"]
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    window = get(f"/sessions/{session}/chat/window")
                    if "Fixture reply" in json.dumps(window):
                        break
                    time.sleep(.1)
                else:
                    raise AssertionError(f"Missing reply ({len(provider.requests)} provider requests): {str(window)[-2500:]}")
                assert any(request.get("model") == "gpt-5.4" for request in provider.requests)
            finally:
                term.close()
            search = subprocess.run([executable, "setup", "search"], input="exa\ny\n", capture_output=True,
                                    text=True, env=dict(env, EXA_API_KEY="fixture-search-key"), cwd=tmp, timeout=15)
            assert search.returncode == 0, search.stderr
            if hosted:
                assert "Stored credentials for `web:exa`" in search.stdout, search.stdout
                assert "Private server: running" in service("status")
            assert "fixture-search-key" not in search.stdout
            assert tomllib.loads((config / "config.toml").read_text())["web"]["search_backend"] == "exa"
            term = Terminal(executable, env, tmp)
            try:
                term.expect(b"\x1b[?2004h")
                term.expect(b"Ask a question")
                term.send(b"\x1b[200~returning user draft\x1b[201~")
                term.expect(b"returning user draft")
            finally:
                term.close()
        finally:
            if hosted:
                service("stop")
    print("Direct chat, optional setup, retained draft, model reply, web setup and returning launch passed.")


def check_headless(executable):
    executable = Path(executable).resolve()
    with first_chat_fixture() as (root, _, env, provider, _):
        project = root / "Research project Ω"
        project.mkdir()
        env.update(OPENAI_API_KEY="fixture-model-key", NO_PROXY="127.0.0.1,localhost")
        prompt = "Compare the fixture observations"
        result = subprocess.run(
            [executable, "run", "--no-setup", "--connection", "openai", "--prompt", prompt, "--json"],
            cwd=project, env=env, capture_output=True, text=True, encoding="utf-8",
        )
        assert result.returncode == 0, (result.stdout, result.stderr)
        response = json.loads(result.stdout)
        assert UUID(response["session_id"]).int, response
        assert response["connection_id"] == "openai", response
        assert response["model_id"] == "gpt-5.4", response
        assert response["outcome"] == "dispatched" and response["turn_status"] == "completed", response
        assert response["assistant_text"] == "Fixture reply" and response["errors"] == [], response
        assert len(provider.requests) == 1, len(provider.requests)
        request, = provider.requests
        assert request["model"] == "gpt-5.4", request["model"]
        from test_router import PEOPLE
        users = [message["content"] for message in request["messages"] if message["role"] == "user"]
        assert users == [f"[{PEOPLE['first'][0]}] {prompt}"], users
    print("Headless task passed in a project path containing spaces and Unicode.")


def check_cancellation(executable):
    with first_chat_fixture() as (root, config, env, provider, _):
        project = root / "Research project Ω"
        project.mkdir()
        env.update(OPENAI_API_KEY="fixture-model-key", NO_PROXY="127.0.0.1,localhost")
        # The shell must start a real descendant in the selected folder.
        (project / "probe.py").write_text(
            'import time\nfrom pathlib import Path\nPath("started").touch()\n'
            'time.sleep(5)\nPath("lingered").touch()\n', encoding="utf-8")
        provider.shell = "python probe.py" if os.name == "nt" else "python3 probe.py"
        term = Terminal(Path(executable).resolve(), env, project, "chat", "--native", "--no-setup",
                        "--connection", "openai")
        try:
            term.expect(b"question")
            term.send(b"Run the probe\r")
            term.expect(b"approval:")
            term.expect(b"shell")
            get = private_api(config)
            chat, = get("/sessions")["sessions"]
            assert Path(chat["project_root"]).samefile(project)
            term.send(b"\x1b[B\r")  # Down, Enter selects Approve once.
            term.expect(b"interrupt", timeout=5)
            deadline = time.monotonic() + 15
            while not (project / "started").is_file():
                if time.monotonic() >= deadline:
                    raise AssertionError("Approved shell did not start its child in the selected folder")
                time.sleep(.05)
            term.send(b"\x1b")
            deadline = time.monotonic() + 5
            term.expect(b"cancel", timeout=5)
            while time.monotonic() < deadline:
                events = get(f"/sessions/{chat['session_id']}/events")["events"]
                if any(e["payload"].get("TurnFinished", {}).get("status") == "cancelled" for e in events):
                    break
                time.sleep(.1)
            else:
                raise AssertionError(f"Missing cancellation: {[list(e['payload']) for e in events]}")
            cancel, = [e for e in events if "SessionCancelled" in e["payload"]]
            assert cancel["payload"]["SessionCancelled"]["reason"] == "cancelled from bt-tui"
            tool, = [e for e in events if "ToolExecutionFinished" in e["payload"]]
            assert tool["turn_id"] == cancel["turn_id"]
            assert tool["payload"]["ToolExecutionFinished"]["result"]["output"]["cancelled"] is True
            # Keep the controller alive past the child's deadline. Exiting the
            # launcher first could mask a broken process-tree cancellation.
            time.sleep(max(0, deadline + 1 - time.monotonic()))
            assert not (project / "lingered").exists(), "Cancelled child kept running"
            term.send(b"/quit\r")
            if os.name == "nt":
                deadline = time.monotonic() + 10
                while term.fd.isalive() and time.monotonic() < deadline:
                    time.sleep(.1)
                assert term.fd.exitstatus == 0, "Packaged launcher failed on exit"
        finally:
            term.close()
    print("Interactive shell approval, Escape cancellation, descendant cleanup and journal passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--headless", action="store_const", const=check_headless, dest="check")
    mode.add_argument("--cancel", action="store_const", const=check_cancellation, dest="check")
    mode.add_argument("--published", action="store_const", const=partial(check, published=True), dest="check",
                      help="Test the installed public release's key prompt")
    parser.set_defaults(check=check)
    parser.add_argument("executable")
    args = parser.parse_args()
    args.check(args.executable)
