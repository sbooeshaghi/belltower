"""Enter a real directory under the mounted workspace before starting a project operation."""
import os
import sys

flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
directory = os.open(".", flags)
try:
    for part in sys.argv[1].split("/"):
        if part in ("", ".", ".."):
            sys.exit(3)
        child = os.open(part, flags, dir_fd=directory)
        os.close(directory)
        directory = child
    os.fchdir(directory)
except OSError:
    sys.exit(3)
finally:
    os.close(directory)
os.execvp(sys.argv[2], sys.argv[2:])
