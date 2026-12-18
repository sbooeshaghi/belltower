"""Measure allocated blocks across the worker volume, including hidden files.
This is an application guard against accidental exhaustion, not a disk quota.
"""
import os
import resource
import signal
import subprocess
import sys
import time

# Started at the verified volume root, before project_dir enters a chat.
ROOT = os.getcwd()


def free():
    info = os.statvfs(ROOT)
    return info.f_bavail * info.f_frsize


def usage():
    # A concurrent rename can race a traversal. Never accept partial totals.
    for _ in range(3):
        size = subprocess.run(["/usr/bin/du", "-sx", "-B1", ROOT],
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        if size.returncode == 0:
            return int(size.stdout.split()[0])
    raise OSError("Cannot measure folder usage")


def stop(pid):
    # Both processkit and the interactive PTY create separate process groups.
    try:
        os.kill(pid, signal.SIGSTOP)
        try:
            with open(f"/proc/{pid}/task/{pid}/children") as children:
                for child in children.read().split():
                    stop(int(child))
        finally:
            os.kill(pid, signal.SIGKILL)
    except (ProcessLookupError, FileNotFoundError):
        pass


if sys.argv[1] == "status":
    print(f"[{usage()},{free()}]")
    sys.exit()

limit, reserve, host_room, projected = map(int, sys.argv[1:5])
mode = sys.argv[5]
command = sys.argv[6:]


def full():
    print("Storage limit reached. Ask the host owner to free space or change the limits in Settings → Hosts.",
          file=sys.stdout if mode == "terminal" else sys.stderr)
    sys.exit(75)


initial = usage()
available = free()
limit = min(limit, initial + host_room)
room = min(limit - initial, available - reserve)
if room <= 0 or projected > room:
    full()
if mode == "once":
    os.execvp(command[0], command)

# Bound runaway single files immediately. Recheck aggregate growth while
# writers run, without repeatedly walking big trees in an idle terminal.
resource.setrlimit(resource.RLIMIT_FSIZE, (room, room))
proc = subprocess.Popen(command)
last_scan = time.monotonic()
try:
    while True:
        try:
            result = proc.wait(timeout=0.25)
        except subprocess.TimeoutExpired:
            result = None
        now = free()
        if now <= reserve:
            full()
        if available - now >= room or time.monotonic() - last_scan >= 5 or result is not None:
            used = usage()
            room = limit - used
            if room < 0 or (room == 0 and result is None):
                full()
            available = now
            last_scan = time.monotonic()
        if result is not None:
            sys.exit(result)
finally:
    if proc.poll() is None:
        stop(proc.pid)
        proc.wait()
