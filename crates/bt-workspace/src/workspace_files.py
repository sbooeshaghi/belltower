# Raw byte transfer inside the existing Python workspace image. File data travels
# on stdin/stdout; names are arguments, never commands.
import os
import stat
import sys
import tempfile

operation, path, limit, after = sys.argv[1:]
limit = int(limit)
try:
    parent = os.open(".", os.O_RDONLY | os.O_DIRECTORY)
    parts = path.split("/") if path else []
    listing = operation in ("list", "folders")
    for part in (parts if listing else parts[:-1]):
        child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
        os.close(parent)
        parent = child
    if listing:
        import heapq
        import json
        with os.scandir(parent) as entries:
            names = (e.name + ("/" if e.is_dir(follow_symlinks=False) else "") for e in entries
                     if not e.name.startswith(".bt-upload-") and
                     (e.is_dir(follow_symlinks=False) or (operation == "list" and e.is_file(follow_symlinks=False))))
            json.dump(heapq.nsmallest(limit, (n for n in names if n > after and n.isprintable())), sys.stdout)
    elif operation == "mkdir":
        try:
            os.mkdir(parts[-1], mode=0o700, dir_fd=parent)
        except FileExistsError:
            if not stat.S_ISDIR(os.stat(parts[-1], dir_fd=parent, follow_symlinks=False).st_mode):
                raise
    elif operation == "create":
        with tempfile.NamedTemporaryFile(dir=".", prefix=".bt-upload-") as staged:
            data = sys.stdin.buffer.read(limit + 1)
            if len(data) != limit:
                sys.exit(4)
            staged.write(data)
            staged.flush()
            os.link(staged.name, parts[-1], dst_dir_fd=parent)
    else:
        fd = os.open(parts[-1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
        with os.fdopen(fd, "rb") as source:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode):
                sys.exit(3)
            sys.stdout.buffer.write(info.st_size.to_bytes(8, "big"))
            etag = f'W/"{info.st_ino}-{info.st_size}-{info.st_mtime_ns}-{info.st_ctime_ns}"'
            sys.stdout.buffer.write(etag.encode("ascii") + b"\n")
            if etag != after:
                sys.stdout.buffer.write(source.read(limit))
except FileExistsError:
    sys.exit(2)
except (FileNotFoundError, NotADirectoryError, PermissionError, IsADirectoryError):
    sys.exit(3)
except OSError as error:
    import errno
    if error.errno == errno.ELOOP:
        sys.exit(3)
    raise
