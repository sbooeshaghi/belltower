"""Check the actual mount and offline policy inside the job before starting any operation."""
import os
import socket
import sys

root, inode = sys.argv[1:3]
if os.getcwd() != root or os.stat(".").st_ino != int(inode):
    sys.exit("The isolated folder is unavailable.")
if any(name != "lo" for _, name in socket.if_nameindex()):
    sys.exit("The host could not isolate this folder's network.")
# The site launcher may supply a Git identity. A shared project should
# inherit neither those variables nor the scheduler environment.
os.environ.clear()
os.environ.update(HOME=root, PATH="/usr/bin:/bin", LANG="C.UTF-8")
os.execv(sys.argv[3], sys.argv[3:])
