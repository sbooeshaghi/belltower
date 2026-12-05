"""Bridge one POSIX PTY to the controller's pipes, inside the selected workspace."""
import errno
import fcntl
import json
import os
import pty
import select
import signal
import struct
import sys
import termios
import time


def size(fd, cols, rows):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


cols, rows = map(int, sys.argv[1:])
pid, master = pty.fork()
if pid == 0:
    os.environ.update(TERM="xterm-256color", HISTFILE="/dev/null", PS1=r"\w \$ ")
    if os.access("/bin/bash", os.X_OK):
        os.execv("/bin/bash", ["bash", "--noprofile", "--norc", "-i"])
    os.execv("/bin/sh", ["sh", "-i"])

# Apply every size on the same side of the PTY, in the order it was requested.
size(master, cols, rows)
os.set_blocking(master, False)
pending = b""
keyboard = bytearray()
last_input = time.monotonic()
try:
    while time.monotonic() - last_input < 900:
        inputs = [master, 0] if len(keyboard) < 65536 else [master]
        ready, writable, _ = select.select(inputs, [master] if keyboard else [], [], 15)
        if 0 in ready:
            packet = os.read(0, 65536)
            if not packet:
                break
            last_input = time.monotonic()
            pending += packet
            while b"\n" in pending:
                line, pending = pending.split(b"\n", 1)
                action = json.loads(line)
                if action["action"] == "resize":
                    size(master, action["cols"], action["rows"])
                elif action["action"] == "input":
                    keyboard.extend(action["text"].encode())
        if master in writable:
            try:
                del keyboard[:os.write(master, keyboard)]
            except BlockingIOError:
                pass
        if master in ready:
            try:
                data = os.read(master, 16384)
            except OSError as exc:
                if exc.errno == errno.EIO:
                    break
                raise
            if not data:
                break
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
finally:
    # Terminate both an interactive foreground job and the shell when the tab closes.
    try:
        foreground = os.tcgetpgrp(master)
    except OSError:
        foreground = pid
    for group in {foreground, pid}:
        if group > 0:
            try:
                if os.getsid(group) == pid:
                    os.killpg(group, signal.SIGHUP)
            except (ProcessLookupError, PermissionError):
                pass
    os.close(master)
