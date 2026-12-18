"""Run under with_account.py with BT_SERVER_BIN and, for Docker, BT_TEST_WORKER.

Reuse a chat UUID so private and shared controllers see identical logical paths.
"""
import base64
from contextlib import contextmanager, ExitStack
from http.client import HTTPConnection, HTTPException
import json
import os
from pathlib import Path
import shlex
import socket
import subprocess
import tempfile
import time
from urllib.parse import quote, urlsplit
import uuid


def docker(*args):
    return subprocess.check_output(["docker", *args], timeout=45, text=True).strip()


def cleanup_private(config):
    scope = config / "sandbox" / "scope.json"
    if scope.exists():
        volume = json.loads(scope.read_text())["volume"]
        assert volume.startswith("bt-private-")
        uuid.UUID(volume[len("bt-private-"):])
        docker("rm", "-f", volume)
        docker("volume", "rm", volume)


@contextmanager
def controller(server, folder, env, options):
    token = str(uuid.uuid4())
    secret = folder / "controller.token"
    secret.write_text(token)
    secret.chmod(0o600)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]

    def api(method, path, body=None, expect=(200,), stream=False):
        headers = {"Authorization": "Bearer " + token, "X-Belltower-Actor": "0000-0000-0000-0001"}
        if isinstance(body, dict):
            headers["Content-Type"] = "application/json"
            body = json.dumps(body).encode()
        http = HTTPConnection("127.0.0.1", port, timeout=30)
        try:
            http.request(method, path, body, headers)
            response = http.getresponse()
            if stream and response.status in expect:
                return response
            data = response.read()
            if response.status not in expect:
                raise AssertionError((method, path, response.status, data[:500]))
            return data
        finally:
            if not stream:
                http.close()

    cmd = [server, "--host", "127.0.0.1", "--port", str(port), "--web", "--join-token-file",
           secret, "--connection", "openai", *options]
    log = folder / "controller.log"
    with log.open("wb") as output:
        proc = subprocess.Popen(cmd, cwd=folder, env=env, stdout=output, stderr=output)
        try:
            deadline = time.monotonic() + 100
            while True:
                if proc.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(log.read_text(errors="replace")[-4000:])
                try:
                    info = json.loads(api("GET", "/server/info"))
                    break
                except (OSError, HTTPException):
                    time.sleep(.1)
            assert info.get("workspace_root") == "/workspace", (info.get("workspace_root"), log.read_text(errors="replace")[-2000:])
            yield api
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=12)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
                    raise


def exercise(api, chat, label, sentinel):
    path = "/sessions/" + chat
    request = {"connection_id": "openai", "approval_mode": "prompt", "project_root": ""}
    api("PUT", "/sessions/" + str(uuid.uuid4()), dict(request, project_root=str(sentinel.parent)),
        expect=(400,))
    created = json.loads(api("PUT", path, request))
    assert created["session"]["project_root"] == "/workspace/Chat-" + chat
    assert created["session"]["session_id"] == chat
    file = path + "/file?path="
    api("GET", file + quote("../outside"), expect=(400, 404))
    api("GET", file + quote(str(sentinel)), expect=(400, 404))
    name = "sample α.csv"
    data = (label + ",17\n").encode()
    api("POST", file + quote(name), data, expect=(201,))
    assert api("GET", file + quote(name)) == data
    command = (
        "set -eu; test ! -e " + shlex.quote(str(sentinel)) +
        "; test -z \"${BT_HOST_ONLY:-}\"; mkdir 'nested folder'; "
        "cat 'sample α.csv' > 'nested folder/result.csv'; "
        "ln -s " + shlex.quote(str(sentinel)) + " outside-link; cat 'nested folder/result.csv'"
    )
    api("POST", path + "/commands/shell",
        {"branch_id": created["branch"]["branch_id"], "raw_input": "!" + command, "command": command},
        expect=(202,))
    # Use the actual terminal stream and ensure the shell sees the same directory.
    branch = {"branch_id": created["branch"]["branch_id"], "participant": "0000-0000-0000-0001"}
    terminal = path + "/terminal"
    with api("POST", terminal, dict(branch, cols=80, rows=24), stream=True) as response:
        hello = json.loads(response.readline())
        assert hello["offline"] and not hello["proxy"]
        handle = terminal + "/" + hello["id"]
        api("POST", handle, dict(branch, action="input", text="cat 'nested folder/result.csv'; exit\n"), expect=(202,))
        output = bytearray()
        deadline = time.monotonic() + 25
        while time.monotonic() < deadline:
            line = response.readline()
            if not line:
                break
            if not line.strip():
                continue
            frame = json.loads(line)
            if "closed" in frame:
                break
            output.extend(base64.b64decode(frame["output"]))
        assert data.strip() in output, output
    status = json.loads(api("GET", "/storage"))
    assert status["used_bytes"] > 0 and status["free_bytes"] > 0
    limits = dict(status["limits"], folder_mib=12 if label == "shared" else 16)
    assert json.loads(api("POST", "/storage", limits))["limits"] == limits
    history = evidence(api, path, data)
    api("GET", file + "outside-link", expect=(400, 404))
    assert api("GET", file + quote("nested folder/result.csv")) == data
    return history


def evidence(api, path, data):
    events = json.loads(api("GET", path + "/events"))["events"]
    started, = [event for event in events if "SessionStarted" in event["payload"]]
    target = started["attributes"]["belltower.workspace"]
    if target["backend"] == "bubblewrap":
        assert target["job_id"] == os.environ["LSB_JOBID"] and target["network"] == "offline"
        assert len(target["worker_sha256"]) == len(target["launcher_sha256"]) == 64
    else:
        assert target["backend"] == "docker" and target["container_id"]
    results = [event["payload"]["ToolExecutionFinished"] for event in events
               if "ToolExecutionFinished" in event["payload"]]
    assert [result["tool_name"] for result in results] == ["upload_file", "shell"], results
    assert not any(r["result"]["is_error"] for r in results), results
    output = results[1]["result"]["output"]
    assert output["status"] == 0 and output["stdout"].encode() == data.rstrip(b"\n"), results
    return target, [r["result"]["call_id"] for r in results]


def main():
    if not __debug__:
        raise RuntimeError("Run without Python optimization to check assertions.")
    if urlsplit(os.environ.get("BELLTOWER_ACCOUNT_ORIGIN", "")).hostname != "127.0.0.1":
        raise RuntimeError("Run under deploy/routed-host/with_account.py with a local test account.")
    server = Path(os.environ["BT_SERVER_BIN"]).resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=os.getenv("BT_TEST_DIR")) as temp, ExitStack() as stack:
        root = Path(temp).resolve()
        sentinel = root / "outside"
        sentinel.write_text(uuid.uuid4().hex)
        env = dict(os.environ, BELLTOWER_AUTH_STORE="file", BT_WORKSPACE_NETWORK="offline",
                   BT_HOST_ONLY="fixture", BT_CONTAINER_STATE=str(root))
        env.pop("BELLTOWER_WORKER_IMAGE", None)
        env.pop("BELLTOWER_TRUSTED_NATIVE", None)
        if "BELLTOWER_DATA_DIR" in env:
            env["BELLTOWER_DATA_DIR"] = str(Path(env["BELLTOWER_DATA_DIR"]).resolve(strict=True))
        private, shared = root / "private", root / "shared"
        for folder in (private, shared):
            folder.mkdir(mode=0o700)
            (folder / "config").mkdir(mode=0o700)
        env["BELLTOWER_CONFIG_DIR"] = str(private / "config")
        backend = subprocess.check_output([server, "--isolation-probe"], cwd=private, env=env,
                                          timeout=90, text=True).strip()
        print("Isolation probe:", backend, flush=True)
        if backend == "engine":
            image = docker("image", "inspect", "--format", "{{.Id}}", os.environ["BT_TEST_WORKER"])
            env["BELLTOWER_WORKER_IMAGE"] = image
            stack.callback(cleanup_private, private / "config")
            worker = docker("run", "-d", "--network", "none", "--read-only", "--cap-drop", "ALL",
                            "--security-opt", "no-new-privileges:true", "--tmpfs", "/tmp",
                            "--volume", "/workspace", image)
            stack.callback(docker, "rm", "-fv", worker)
            options = ["--workspace-container", worker]
        elif backend == "managed":
            # Direct launches must find the installed assets without a checkout.
            env.pop("BELLTOWER_DATA_DIR", None)
            state = shared / "isolation"
            state.mkdir(mode=0o700)
            options = ["--isolated-state", state]
        else:
            raise AssertionError(backend)
        options += ["--database", shared / "journal.sqlite"]
        chat = str(uuid.uuid4())
        history = {}
        for reopening in (False, True):
            for folder in (private, shared):
                label = folder.name
                print(label, "reopen" if reopening else "create", flush=True)
                settings = dict(env, BELLTOWER_CONFIG_DIR=str(folder / "config"))
                with controller(server, folder, settings, options if folder == shared else []) as api:
                    if not reopening:
                        history[label] = exercise(api, chat, label, sentinel)
                    else:
                        path = "/sessions/" + chat
                        data = (label + ",17\n").encode()
                        assert api("GET", path + "/file?path=nested%20folder/result.csv") == data
                        assert evidence(api, path, data) == history[label]
                        assert json.loads(api("GET", "/storage"))["limits"]["folder_mib"] == (12 if label == "shared" else 16)
                assert not list(folder.rglob("*.sqlite.node")), "unreleased node claim after SIGTERM"
        print("PASS: private and shared files, shell, terminal, storage, isolation and restart", flush=True)
        if backend == "managed":
            # Never edit the linked release inode. Replace the private test link.
            payload, = state.glob("worker-*/bt-workspace")
            saved = state / "saved-worker"
            payload.rename(saved)
            payload.write_bytes(b"substituted")
            try:
                with controller(server, shared, dict(env, BELLTOWER_CONFIG_DIR=str(shared / "config")), options):
                    raise AssertionError("Controller accepted a substituted worker")
            except RuntimeError as error:
                assert "Restore the original isolated folder runtime" in str(error), str(error)
            saved.replace(payload)
            # Never reconnect a journal to an empty replacement at the same path.
            original, = state.glob("files-*")
            original.rename(state / "saved")
            original.mkdir(mode=0o700)
            try:
                with controller(server, shared, dict(env, BELLTOWER_CONFIG_DIR=str(shared / "config")), options):
                    raise AssertionError("Controller accepted a substituted folder")
            except RuntimeError as error:
                assert "original isolated folder has changed" in str(error), str(error)
            assert not list(original.iterdir())
            pin = private / "config/sandbox/managed.json"
            pin.rename(pin.with_suffix(".saved"))
            try:
                with controller(server, private, env, []):
                    raise AssertionError("Controller ignored retained files with a missing binding")
            except RuntimeError as error:
                assert "Restore the original isolated folder binding" in str(error), str(error)
            print("PASS: rejected a substituted worker, replaced folder and lost private binding", flush=True)


if __name__ == "__main__":
    main()
