"""Hosting metadata only. Belltower owns messages, traces and workspace files."""

import hashlib
import os
import secrets
import sqlite3
import subprocess
import sys
import time
import uuid
from contextlib import closing, contextmanager, nullcontext
from pathlib import Path

SCHEMA = """
CREATE TABLE IF NOT EXISTS signin_issuer (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), issuer TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS accounts (
    subject TEXT PRIMARY KEY, name TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    digest TEXT PRIMARY KEY, subject TEXT NOT NULL REFERENCES accounts, expires INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, owner TEXT NOT NULL REFERENCES accounts
);
CREATE TABLE IF NOT EXISTS host_folders (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), workspace TEXT NOT NULL REFERENCES workspaces
);
CREATE TABLE IF NOT EXISTS personal_workspace (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), workspace TEXT NOT NULL REFERENCES workspaces
);
CREATE TABLE IF NOT EXISTS hidden_native_chats (root TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS local_workspaces (
    workspace TEXT PRIMARY KEY REFERENCES workspaces ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS deleted_workspaces (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL REFERENCES accounts, purged INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS members (
    workspace TEXT NOT NULL REFERENCES workspaces, subject TEXT NOT NULL REFERENCES accounts,
    PRIMARY KEY(workspace, subject)
);
CREATE TABLE IF NOT EXISTS invites (
    digest TEXT PRIMARY KEY, workspace TEXT NOT NULL REFERENCES workspaces, expires INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS workspace_invite_receipts (
    digest TEXT PRIMARY KEY, workspace TEXT NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    expires INTEGER NOT NULL, recipient TEXT NOT NULL REFERENCES accounts
);
CREATE TABLE IF NOT EXISTS chats (
    root TEXT PRIMARY KEY, workspace TEXT NOT NULL REFERENCES workspaces,
    creator TEXT NOT NULL REFERENCES accounts, shared INTEGER NOT NULL CHECK(shared IN (0,1))
);
CREATE TABLE IF NOT EXISTS readers (
    root TEXT NOT NULL REFERENCES chats, subject TEXT NOT NULL REFERENCES accounts,
    PRIMARY KEY(root, subject)
);
CREATE TABLE IF NOT EXISTS account_tasks (
    root TEXT PRIMARY KEY REFERENCES chats ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS human_chats (
    root TEXT PRIMARY KEY REFERENCES chats ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS chat_invites (
    digest TEXT PRIMARY KEY, root TEXT NOT NULL REFERENCES chats ON DELETE CASCADE,
    expires INTEGER NOT NULL, recipient TEXT REFERENCES accounts
);
CREATE TABLE IF NOT EXISTS chat_guests (
    root TEXT NOT NULL REFERENCES chats ON DELETE CASCADE, subject TEXT NOT NULL REFERENCES accounts,
    PRIMARY KEY(root, subject)
);
CREATE INDEX IF NOT EXISTS guest_chats ON chat_guests(subject,root);
CREATE TABLE IF NOT EXISTS chat_creation_receipts (
    workspace TEXT NOT NULL, creator TEXT NOT NULL, request_id TEXT NOT NULL,
    root TEXT NOT NULL REFERENCES chats ON DELETE CASCADE, fingerprint TEXT NOT NULL, response TEXT NOT NULL,
    PRIMARY KEY(workspace,creator,request_id)
);
-- An empty workspace is reserved for the host-wide unordered DM pair.
-- Pending and deleted roots confer no access. Deletion clears the
-- fingerprint and response but still consumes the original request ID.
CREATE TABLE IF NOT EXISTS chat_reservations (
    workspace TEXT NOT NULL, creator TEXT NOT NULL, request_id TEXT NOT NULL,
    root TEXT NOT NULL UNIQUE, fingerprint TEXT,
    PRIMARY KEY(workspace,creator,request_id)
);
CREATE TABLE IF NOT EXISTS direct_chats (
    workspace TEXT NOT NULL, first TEXT NOT NULL, second TEXT NOT NULL,
    root TEXT NOT NULL UNIQUE,
    PRIMARY KEY(workspace, first, second), CHECK(first<=second),
    FOREIGN KEY(workspace,first) REFERENCES members(workspace,subject) ON DELETE CASCADE,
    FOREIGN KEY(workspace,second) REFERENCES members(workspace,subject) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS host_direct_chats (
    first TEXT NOT NULL REFERENCES accounts, second TEXT NOT NULL REFERENCES accounts,
    root TEXT NOT NULL UNIQUE, PRIMARY KEY(first,second), CHECK(first<=second)
);
-- A folder proves both people are members. It never selects their journal.
CREATE VIEW IF NOT EXISTS accessible_direct_chats AS
    SELECT a.workspace, d.first, d.second, d.root FROM host_direct_chats d
    JOIN members a ON a.subject=d.first
    JOIN members b ON b.subject=d.second AND b.workspace=a.workspace
    UNION ALL SELECT workspace, first, second, root FROM direct_chats;
"""


def digest(secret):
    return hashlib.sha256(secret.encode()).hexdigest()


def _on_nfs(path):
    """Inspect the database or, before creation, its resolved parent."""
    if sys.platform == "darwin":
        # macOS df returns 1 without a diagnostic for a nonmatching type.
        result = subprocess.run(
            ["/bin/df", "-T", "nfs", os.path.realpath(path)], capture_output=True
        )
        if result.returncode not in (0, 1) or result.stderr:
            raise OSError(f"cannot verify the filesystem for {path}")
        return result.returncode == 0
    if sys.platform != "linux":
        return False

    # Device numbers follow links and bind mounts without parsing escaped paths.
    dev = os.stat(path).st_dev
    device = f"{os.major(dev)}:{os.minor(dev)}".encode()
    with open("/proc/self/mountinfo", "rb") as mounts:
        for line in mounts:
            mount, _, fs = line.partition(b" - ")
            if mount.split()[2] != device:
                continue
            return fs.split()[0] in (b"nfs", b"nfs4")
    # Some filesystems (e.g. Btrfs subvolumes) have synthetic device IDs.
    # Never assume such a mismatch means that WAL is safe.
    stat = "/usr/bin/stat" if os.path.exists("/usr/bin/stat") else "/bin/stat"
    magic = subprocess.check_output([stat, "-f", "-c", "%t", os.path.realpath(path)])
    return int(magic, 16) == 0x6969


def _boot_owner():
    if sys.platform == "linux":
        value = Path("/proc/sys/kernel/random/boot_id").read_text()
    else:
        value = subprocess.check_output(["/usr/sbin/sysctl", "-n", "kern.bootsessionuuid"], text=True)
    return "bt-boot-" + str(uuid.UUID(value.strip()))


@contextmanager
def _node_claim(path):
    """Match bt-session's NFS claim, including on mounts with local-only locks."""
    import fcntl

    # Local-only locks can be independent across mounts on the same boot.
    dev = os.stat(path if path.exists() else path.parent).st_dev
    owner = f"{_boot_owner()}-{os.major(dev)}:{os.minor(dev)}"
    link = Path(str(path) + ".node")

    def lock_file(suffix):
        fd = os.open(str(link) + suffix, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        return os.fdopen(fd, "r+b")

    with lock_file(".gate") as gate, lock_file(".users") as users:
        fcntl.flock(gate, fcntl.LOCK_EX)
        fcntl.flock(users, fcntl.LOCK_SH | fcntl.LOCK_NB)
        try:
            link.symlink_to(owner)
        except FileExistsError:
            if os.readlink(link) != owner:
                raise OSError(
                    f"{link} belongs to a different node, boot or mount. Stop all database users "
                    "there before manually clearing this claim."
                ) from None
        fcntl.flock(gate, fcntl.LOCK_UN)
        try:
            yield
        finally:
            # Only the last local user may release the node's claim.
            fcntl.flock(gate, fcntl.LOCK_EX)
            fcntl.flock(users, fcntl.LOCK_UN)
            try:
                fcntl.flock(users, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                pass
            else:
                if os.readlink(link) == owner:
                    link.unlink()


class JournalNeedsRecovery(OSError):
    """Only the controller can convert a stopped WAL journal on NFS."""


@contextmanager
def read_journal(path):
    path = path.resolve()
    nfs = _on_nfs(path)
    with _node_claim(path) if nfs else nullcontext():
        if nfs:
            # Even PRAGMA journal_mode can create WAL sidecars on a read-only
            # connection. Inspect SQLite's two format bytes in another process:
            # closing a raw descriptor here would release our other SQLite locks.
            head = "/usr/bin/head" if os.path.exists("/usr/bin/head") else "/bin/head"
            result = subprocess.run([head, "-c", "20", path], capture_output=True)
            if result.returncode:
                raise OSError("Cannot inspect the NFS journal header.")
            if result.stdout[18:20] == b"\x02\x02":
                raise JournalNeedsRecovery("Start the controller to recover this NFS journal before reading it.")
            if result.stdout and result.stdout[18:20] != b"\x01\x01":
                raise OSError("Cannot read the NFS journal format.")
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            yield db


class Store:
    def __init__(self, path):
        self.path = Path(path).resolve()
        nfs = _on_nfs(self.path if self.path.exists() else self.path.parent)
        self._mode = "delete" if nfs else "wal"
        with self.connect(initialize=True) as db:
            # Require a writer lock even when the schema is already current.
            db.executescript("BEGIN IMMEDIATE;\n" + SCHEMA + "\nCOMMIT;")

    @contextmanager
    def connect(self, *, initialize=False):
        claim = _node_claim(self.path) if self._mode == "delete" else nullcontext()
        with claim, closing(sqlite3.connect(self.path, timeout=10)) as db, db:
            db.row_factory = sqlite3.Row
            pragma = "PRAGMA journal_mode"
            if initialize:
                pragma += "=" + self._mode
            try:
                # SQLite can return the old mode without raising an exception.
                actual = db.execute(pragma).fetchone()[0]
                if actual != self._mode:
                    raise OSError(f"SQLite kept journal mode {actual} instead of {self._mode}. "
                                  "Close other database users and restart the host.")
                if self._mode == "delete":
                    db.execute("PRAGMA synchronous=FULL")
                db.execute("PRAGMA foreign_keys=ON")
            except sqlite3.OperationalError as exc:
                if not initialize:
                    raise  # The gateway uses sqlite_errorcode to report temporary failures.
                raise sqlite3.OperationalError(
                    f"Cannot open the access database in {self._mode} mode: {exc}. "
                    "Close other database users and verify filesystem locking and write access."
                ) from exc
            yield db

    def bind_issuer(self, issuer):
        """Separate sandbox and production identities even when their iDs match."""
        with self.connect() as db:
            db.execute("INSERT OR IGNORE INTO signin_issuer VALUES (1, ?)", (issuer,))
            stored = db.execute("SELECT issuer FROM signin_issuer WHERE singleton=1").fetchone()[0]
            if stored != issuer:
                raise ValueError("This state belongs to another sign-in issuer. Use a separate BT_HOST_STATE.")

    def storage_ready(self):
        disk = os.statvfs(self.path)
        if disk.f_bavail == 0 or (disk.f_files and disk.f_favail == 0):
            return False
        with self.connect() as db:
            return db.execute("SELECT 1 FROM signin_issuer WHERE singleton=1").fetchone() is not None

    def login(self, subject, name, *, initial_owner=None):
        """Called only after the identity provider verifies this subject."""
        cookie = secrets.token_urlsafe(32)
        now = int(time.time())
        with self.connect() as db:
            db.execute(
                "INSERT INTO accounts VALUES (?,?) ON CONFLICT(subject) DO UPDATE SET name=excluded.name",
                (subject, name),
            )
            if (
                subject == initial_owner
                and not db.execute("SELECT id FROM workspaces UNION ALL SELECT id FROM deleted_workspaces LIMIT 1").fetchone()
            ):
                self._create(db, subject, "Workspace")
            db.execute("DELETE FROM sessions WHERE expires<=?", (now,))
            db.execute(
                "INSERT INTO sessions VALUES (?,?,?)",
                (digest(cookie), subject, now + 12 * 3600),
            )
        return cookie

    def is_host_folder(self, workspace):
        with self.connect() as db:
            return bool(db.execute("SELECT 1 FROM host_folders WHERE workspace=?", (workspace,)).fetchone())

    def host_folders(self, owner):
        return self._owner_space(owner, "host_folders", "Host folders")

    def personal_workspace(self, owner):
        return self._owner_space(owner, "personal_workspace", "Personal")

    def _owner_space(self, owner, table, name):
        with self.connect() as db:
            db.execute("BEGIN IMMEDIATE")
            existing = db.execute(f"SELECT workspace,owner FROM {table} JOIN workspaces ON workspace=id").fetchone()
            if existing:
                if existing["owner"] != owner:
                    raise PermissionError()
                return existing["workspace"]
            db.execute("INSERT OR IGNORE INTO accounts VALUES (?,?)", (owner, owner))
            workspace = self._create(db, owner, name)
            db.execute(f"INSERT INTO {table} VALUES (1,?)", (workspace,))
            return workspace

    def import_personal_chats(self, space, owner, sessions):
        with self.connect() as db:
            if not db.execute("SELECT 1 FROM workspaces WHERE id=? AND owner=? AND id IN (SELECT workspace FROM personal_workspace UNION SELECT workspace FROM host_folders)",
                              (space, owner)).fetchone():
                raise PermissionError()
            for session in sessions:
                root = session["session_id"]
                added = db.execute("""INSERT OR IGNORE INTO chats SELECT ?,?,?,0
                    WHERE NOT EXISTS (SELECT 1 FROM direct_chats WHERE root=?)
                      AND NOT EXISTS (SELECT 1 FROM hidden_native_chats WHERE root=?)
                      AND NOT EXISTS (SELECT 1 FROM chat_reservations WHERE root=?)""",
                    (root, space, owner, root, root, root))
                if added.rowcount:
                    db.execute("INSERT INTO readers VALUES (?,?)", (root, owner))

    def host_owner(self, subject):
        # The person who runs this host may differ from the folder creator.
        with self.connect() as db:
            account = db.execute("SELECT subject,name FROM accounts WHERE subject=?", (subject,)).fetchone()
            return dict(account) if account else None

    def update_name(self, subject, name):
        with self.connect() as db:
            db.execute(
                "UPDATE accounts SET name=? WHERE subject=? AND name<>?",
                (name, subject, name),
            )

    def device_account(self, subject, name):
        with self.connect() as db:
            db.execute("INSERT OR IGNORE INTO accounts VALUES (?,?)", (subject, name))
            return dict(db.execute("SELECT * FROM accounts WHERE subject=?", (subject,)).fetchone())

    def account(self, cookie):
        with self.connect() as db:
            return db.execute(
                """SELECT a.* FROM sessions s JOIN accounts a USING(subject)
                WHERE s.digest=? AND s.expires>?""",
                (digest(cookie), int(time.time())),
            ).fetchone()

    def logout(self, cookie):
        with self.connect() as db:
            db.execute("DELETE FROM sessions WHERE digest=?", (digest(cookie),))

    def login_expiry(self, cookie):
        with self.connect() as db:
            row = db.execute("SELECT expires FROM sessions WHERE digest=?", (digest(cookie),)).fetchone()
            return row[0] if row else None

    @staticmethod
    def _create(db, subject, name):
        workspace = str(uuid.uuid4())
        db.execute("INSERT INTO workspaces VALUES (?,?,?)", (workspace, name, subject))
        db.execute("INSERT INTO members VALUES (?,?)", (workspace, subject))
        return workspace

    @staticmethod
    def workspace_name(name):
        if not isinstance(name, str) or not name.strip() or len(name) > 80:
            raise ValueError("Enter a container name of up to 80 characters.")
        return name.strip()

    def create(self, subject, name, *, local=False):
        with self.connect() as db:
            space = self._create(db, subject, self.workspace_name(name))
            if local:
                db.execute("INSERT INTO local_workspaces VALUES (?)", (space,))
            return space

    def rename(self, workspace, subject, name):
        with self.connect() as db:
            if db.execute("SELECT 1 FROM host_folders WHERE workspace=?", (workspace,)).fetchone():
                raise PermissionError()
            updated = db.execute("UPDATE workspaces SET name=? WHERE id=? AND owner=?",
                                 (self.workspace_name(name), workspace, subject))
            if updated.rowcount != 1:
                raise PermissionError()

    def can_create(self, subject):
        with self.connect() as db:
            return bool(db.execute(
                "SELECT 1 FROM members WHERE subject=? UNION ALL SELECT 1 FROM deleted_workspaces WHERE owner=? LIMIT 1",
                (subject, subject),
            ).fetchone())

    def can_delete_chat(self, workspace, root, subject):
        with self.connect() as db:
            return bool(db.execute(
                """SELECT 1 FROM chats c JOIN workspaces w ON c.workspace=w.id
                WHERE w.id=? AND c.root=? AND (c.creator=? OR
                (w.owner=? AND (c.shared=1 OR EXISTS(SELECT 1 FROM readers r WHERE r.root=c.root AND r.subject=?))))""",
                (workspace, root, subject, subject, subject),
            ).fetchone())

    def delete_chat(self, workspace, root, subject):
        if not self.can_delete_chat(workspace, root, subject):
            raise PermissionError()
        with self.connect() as db:
            db.execute("INSERT OR IGNORE INTO hidden_native_chats SELECT ? WHERE ? IN (SELECT workspace FROM personal_workspace UNION SELECT workspace FROM host_folders)", (root, workspace))
            db.execute("""INSERT INTO chat_reservations
                          SELECT workspace,creator,request_id,root,NULL FROM chat_creation_receipts
                          WHERE workspace=? AND root=?""", (workspace, root))
            db.execute("DELETE FROM readers WHERE root=?", (root,))
            db.execute("DELETE FROM chats WHERE workspace=? AND root=?", (workspace, root))

    def delete_space(self, workspace, subject):
        with self.connect() as db:
            if db.execute("SELECT 1 FROM host_folders WHERE workspace=?", (workspace,)).fetchone():
                raise PermissionError()
            if db.execute("SELECT 1 FROM deleted_workspaces WHERE id=? AND owner=?", (workspace, subject)).fetchone():
                return
            if not db.execute("SELECT 1 FROM workspaces WHERE id=? AND owner=?", (workspace, subject)).fetchone():
                raise PermissionError()
            db.execute("INSERT INTO deleted_workspaces(id,owner) VALUES (?,?)", (workspace, subject))
            db.execute("DELETE FROM readers WHERE root IN (SELECT root FROM chats WHERE workspace=?)", (workspace,))
            for table in ("chats", "invites", "members", "chat_reservations"):
                db.execute(f"DELETE FROM {table} WHERE workspace=?", (workspace,))
            db.execute("DELETE FROM workspaces WHERE id=?", (workspace,))

    def pending_removals(self):
        with self.connect() as db:
            return [r[0] for r in db.execute("SELECT id FROM deleted_workspaces WHERE purged=0")]

    def finish_removal(self, workspace):
        with self.connect() as db:
            db.execute("UPDATE deleted_workspaces SET purged=1 WHERE id=?", (workspace,))

    def workspaces(self, subject, *, shared_only=False):
        with self.connect() as db:
            return [
                dict(row)
                for row in db.execute(
                    """SELECT w.id,w.name,w.owner,a.name AS owner_name,l.workspace IS NULL AS sharing,
                       m.subject IS NULL AS chat_only FROM workspaces w
                JOIN accounts a ON a.subject=w.owner
                LEFT JOIN members m ON m.workspace=w.id AND m.subject=?
                LEFT JOIN local_workspaces l ON l.workspace=w.id
                WHERE (m.subject IS NOT NULL OR EXISTS (
                    SELECT 1 FROM chat_guests g JOIN chats c USING(root)
                    WHERE g.subject=? AND c.workspace=w.id
                )) AND (NOT ? OR l.workspace IS NULL) ORDER BY w.rowid""",
                    (subject, subject, shared_only),
                )
            ]

    def shared(self, space=None):
        with self.connect() as db:
            return bool(db.execute("""SELECT 1 FROM workspaces w
                LEFT JOIN local_workspaces l ON l.workspace=w.id
                WHERE l.workspace IS NULL AND (? IS NULL OR w.id=?) LIMIT 1""", (space, space)).fetchone())

    def stop_sharing(self, space, owner):
        with self.connect() as db:
            if not db.execute("SELECT 1 FROM workspaces WHERE id=? AND owner=?", (space, owner)).fetchone():
                raise PermissionError()
            db.execute("INSERT OR IGNORE INTO local_workspaces VALUES (?)", (space,))
            db.execute("DELETE FROM invites WHERE workspace=?", (space,))
            db.execute("DELETE FROM workspace_invite_receipts WHERE workspace=?", (space,))
            db.execute("DELETE FROM chat_invites WHERE root IN (SELECT root FROM chats WHERE workspace=?)", (space,))

    def members(self, workspace, subject):
        with self.connect() as db:
            if not db.execute(
                "SELECT 1 FROM members WHERE workspace=? AND subject=?",
                (workspace, subject),
            ).fetchone():
                raise PermissionError()
            return [
                dict(row)
                for row in db.execute(
                    """SELECT a.subject,a.name FROM accounts a
                JOIN members m USING(subject) WHERE workspace=? ORDER BY a.name,a.subject""",
                    (workspace,),
                )
            ]

    def directory(self, workspace, subject):
        """A chat guest can see that conversation's audience, never the project roster."""
        try:
            return self.members(workspace, subject)
        except PermissionError:
            with self.connect() as db:
                if not db.execute(self._visible + " LIMIT 1", (subject, workspace, workspace, subject)).fetchone():
                    raise
            return []

    def invite(self, workspace, subject, *, enable_sharing=False, root=None):
        token = secrets.token_urlsafe(32)
        now = int(time.time())
        with self.connect() as db:
            if db.execute("SELECT 1 FROM host_folders WHERE workspace=?", (workspace,)).fetchone():
                raise PermissionError()
            if not db.execute(
                "SELECT 1 FROM workspaces WHERE id=? AND owner=?", (workspace, subject)
            ).fetchone():
                raise PermissionError()
            if root is not None and not db.execute(
                """SELECT 1 FROM chats WHERE workspace=? AND root=? AND
                   (shared OR EXISTS (SELECT 1 FROM readers WHERE root=? AND subject=?))""",
                (workspace, root, root, subject),
            ).fetchone():
                raise PermissionError()
            if enable_sharing:
                db.execute("DELETE FROM local_workspaces WHERE workspace=?", (workspace,))
            elif db.execute("SELECT 1 FROM local_workspaces WHERE workspace=?", (workspace,)).fetchone():
                raise PermissionError()
            db.execute("DELETE FROM chat_invites WHERE expires<=?", (now,))
            if root is not None:
                db.execute("INSERT INTO chat_invites VALUES (?,?,?,NULL)", (digest(token), root, now + 86400))
                return token
            db.execute("DELETE FROM invites WHERE expires<=?", (now,))
            db.execute("DELETE FROM workspace_invite_receipts WHERE expires<=?", (now,))
            db.execute(
                "INSERT INTO invites VALUES (?,?,?)",
                (digest(token), workspace, now + 86400),
            )
        return token

    def invitation(self, token, subject):
        with self.connect() as db:
            row = db.execute(
                """SELECT w.id AS space,w.name,a.name AS owner,i.root AS task,i.recipient
                FROM (SELECT digest,expires,workspace,root,recipient FROM chat_invites JOIN chats USING(root)
                      UNION ALL SELECT digest,expires,workspace,NULL,NULL FROM invites
                      UNION ALL SELECT digest,expires,workspace,NULL,recipient FROM workspace_invite_receipts) i
                JOIN workspaces w ON w.id=i.workspace JOIN accounts a ON a.subject=w.owner
                WHERE i.digest=? AND i.expires>? AND (i.recipient IS NULL OR i.recipient=?)""",
                (digest(token), int(time.time()), subject),
            ).fetchone()
            if not row:
                raise ValueError("Invitation expired or already used.")
            return dict(row)

    def redeem(self, token, subject):
        return self.join(token, subject)[0]

    def join(self, token, subject):
        with self.connect() as db:
            retained = digest(token)
            now = int(time.time())
            # A chat acceptance can be repeated by its original recipient.
            chat = db.execute(
                """UPDATE chat_invites SET recipient=? WHERE digest=? AND expires>?
                   AND (recipient IS NULL OR recipient=?) RETURNING root""",
                (subject, retained, now, subject),
            ).fetchone()
            if chat:
                root = chat[0]
                db.execute("INSERT OR IGNORE INTO chat_guests VALUES (?,?)", (root, subject))
                # Sharing ends private return permanently, even if a guest leaves.
                db.execute("""DELETE FROM account_tasks WHERE root=? AND EXISTS (
                              SELECT 1 FROM chats WHERE root=? AND creator<>?)""", (root, root, subject))
                return db.execute("SELECT workspace FROM chats WHERE root=?", (root,)).fetchone()[0], root
            row = db.execute(
                "DELETE FROM invites WHERE digest=? AND expires>? RETURNING workspace,expires",
                (retained, now),
            ).fetchone()
            if not row:
                raise ValueError("Invitation expired or already used.")
            space, expires = row
            db.execute("INSERT OR IGNORE INTO members VALUES (?,?)", (space, subject))
            db.execute("INSERT INTO workspace_invite_receipts VALUES (?,?,?,?)", (retained, space, expires, subject))
            return space, None

    def creation_receipt(self, workspace, subject, request_id):
        with self.connect() as db:
            return db.execute(
                "SELECT root,fingerprint,response FROM chat_creation_receipts WHERE workspace=? AND creator=? AND request_id=?",
                (workspace, subject, request_id),
            ).fetchone()

    def reserve_root(self, workspace, subject, request_id, fingerprint):
        """The host chooses a root once, even across restarts and lost replies."""
        with self.connect() as db:
            db.execute("""INSERT INTO chat_reservations VALUES (?,?,?,?,?)
                          ON CONFLICT(workspace,creator,request_id) DO NOTHING""",
                       (workspace, subject, request_id, str(uuid.uuid4()), fingerprint))
            return db.execute(
                "SELECT root,fingerprint FROM chat_reservations WHERE workspace=? AND creator=? AND request_id=?",
                (workspace, subject, request_id),
            ).fetchone()

    def chat_sizes(self, workspace):
        """Count each person once, even if an invitee is also a member."""
        with self.connect() as db:
            return dict(db.execute("""
                SELECT root, count(*) FROM (
                    SELECT c.root,m.subject FROM chats c JOIN members m USING(workspace)
                      WHERE workspace=? AND c.shared
                    UNION SELECT root,subject FROM readers JOIN chats USING(root) WHERE workspace=?
                    UNION SELECT root,subject FROM chat_guests JOIN chats USING(root) WHERE workspace=?
                ) GROUP BY root
            """, (workspace,) * 3))

    def invited_chats(self, workspace, subject, root=None):
        with self.connect() as db:
            return {row[0] for row in db.execute(
                """SELECT g.root FROM chat_guests g JOIN chats c USING(root)
                   WHERE c.workspace=? AND g.subject=? AND (? IS NULL OR g.root=?)""",
                (workspace, subject, root, root),
            )}

    def people_only(self, workspace, root):
        with self.connect() as db:
            return db.execute(
                "SELECT 1 FROM human_chats JOIN chats USING(root) WHERE workspace=? AND root=?",
                (workspace, root),
            ).fetchone() is not None

    def human_chats(self, workspace):
        with self.connect() as db:
            return {row[0] for row in db.execute(
                "SELECT root FROM human_chats JOIN chats USING(root) WHERE workspace=?", (workspace,)
            )}

    def account_tasks(self, workspace):
        with self.connect() as db:
            return {row[0] for row in db.execute(
                "SELECT root FROM account_tasks JOIN chats USING(root) WHERE workspace=?", (workspace,)
            )}

    @staticmethod
    def private_task(db, workspace, root, subject):
        # Read the grant and actual audience in one snapshot. A private task
        # is a particular owner-created chat, not any chat with one reader.
        return db.execute(
            """SELECT 1 FROM account_tasks JOIN chats USING(root)
               JOIN workspaces ON workspaces.id=chats.workspace
               JOIN members USING(workspace) JOIN readers USING(root,subject)
               WHERE workspace=? AND root=? AND shared=0 AND creator=owner AND owner=subject AND subject=?
               AND NOT EXISTS (SELECT 1 FROM readers WHERE root=? AND subject<>?)
               AND NOT EXISTS (SELECT 1 FROM chat_guests WHERE root=? AND subject<>?)""",
            (workspace, root, subject, root, subject, root, subject),
        ).fetchone() is not None

    def register_chat(self, workspace, root, subject, audience, *, receipt=None, people_only=False, account_task=False):
        # None is workspace-wide; an empty list is creator-only.
        if audience is not None and (
            not isinstance(audience, list)
            or not all(isinstance(s, str) for s in audience)
        ):
            raise ValueError("Invalid chat audience.")
        readers = {subject, *(audience or [])}
        with self.connect() as db:
            db.execute("BEGIN IMMEDIATE")
            members = {
                row[0]
                for row in db.execute(
                    "SELECT subject FROM members WHERE workspace=?", (workspace,)
                )
            }
            if not readers <= members:
                raise PermissionError()
            db.execute(
                "INSERT INTO chats VALUES (?,?,?,?)",
                (root, workspace, subject, int(audience is None)),
            )
            if account_task:
                db.execute("INSERT INTO account_tasks VALUES (?)", (root,))
            if people_only:
                db.execute("INSERT INTO human_chats VALUES (?)", (root,))
            if audience is not None:
                db.executemany(
                    "INSERT INTO readers VALUES (?,?)", ((root, s) for s in readers)
                )
            if receipt is not None:
                request_id, fingerprint, response = receipt
                if not db.execute("""DELETE FROM chat_reservations WHERE workspace=? AND creator=?
                                     AND request_id=? AND root=? AND fingerprint=?""",
                                  (workspace, subject, request_id, root, fingerprint)).rowcount:
                    raise PermissionError()
                db.execute("INSERT INTO chat_creation_receipts VALUES (?,?,?,?,?,?)",
                           (workspace, subject, request_id, root, fingerprint, response))

    def reserve_direct(self, subject, peer):
        return self.reserve_root("", *sorted((subject, peer)), "")["root"]

    def direct_root(self, workspace, subject, peer, *, register=None):
        if not isinstance(peer, str):
            raise ValueError("Choose a person.")
        first, second = sorted((subject, peer))
        with self.connect() as db:
            if register is not None:
                db.execute("BEGIN IMMEDIATE")
            members = db.execute(
                "SELECT count(*) FROM members WHERE workspace=? AND subject IN (?,?)",
                (workspace, first, second),
            ).fetchone()[0]
            if members != len({first, second}):
                raise PermissionError()
            row = db.execute(
                "SELECT root FROM host_direct_chats WHERE first=? AND second=?",
                (first, second),
            ).fetchone()
            if row or register is None:
                return row[0] if row else None
            if not db.execute("""DELETE FROM chat_reservations
                                WHERE workspace='' AND creator=? AND request_id=? AND root=?""",
                              (first, second, register)).rowcount:
                raise PermissionError()
            db.execute("INSERT INTO host_direct_chats VALUES (?,?,?)", (first, second, register))
            return register

    def direct_readers(self, workspace, root, subject):
        with self.connect() as db:
            return [dict(row) for row in db.execute(
                """SELECT a.subject,a.name FROM accessible_direct_chats d
                JOIN accounts a ON a.subject IN (d.first,d.second)
                WHERE d.workspace=? AND d.root=? AND ? IN (d.first,d.second)
                ORDER BY a.subject""", (workspace, root, subject),
            )]

    def direct_peers(self, workspace, subject):
        with self.connect() as db:
            return dict(db.execute(
                """SELECT root, CASE WHEN first=? THEN second ELSE first END FROM accessible_direct_chats
                   WHERE workspace=? AND ? IN (first,second)""",
                (subject, workspace, subject),
            ))

    def host_direct(self, root):
        with self.connect() as db:
            return db.execute("SELECT 1 FROM host_direct_chats WHERE root=?", (root,)).fetchone() is not None

    def direct_archives(self, subject, peer, *, shared_only):
        # Old roots remain in their original journals. The FK to both memberships
        # also removes the entry if either person leaves the original folder.
        with self.connect() as db:
            return [dict(row) for row in db.execute(
                """SELECT d.workspace AS space, w.name, d.root AS session_id
                FROM direct_chats d JOIN workspaces w ON w.id=d.workspace
                LEFT JOIN local_workspaces l ON l.workspace=d.workspace
                WHERE d.first=? AND d.second=? AND (NOT ? OR l.workspace IS NULL)
                ORDER BY w.name,d.workspace""", (*sorted((subject, peer)), shared_only)
            )]

    # Use the same authorization predicate for a full list and a single
    # destination. The latter can use the root indexes on both sides.
    _visible = """SELECT c.root FROM chats c
                JOIN members m ON m.workspace=c.workspace AND m.subject=?
                WHERE c.workspace=? AND (c.shared=1 OR EXISTS(
                  SELECT 1 FROM readers r WHERE r.root=c.root AND r.subject=m.subject))
                UNION ALL SELECT g.root FROM chat_guests g JOIN chats c USING(root)
                WHERE c.workspace=? AND g.subject=?"""

    def visible(self, workspace, subject):
        with self.connect() as db:
            return {row[0] for row in db.execute(self._visible, (subject, workspace, workspace, subject))}

    def can_view(self, workspace, subject, root):
        with self.connect() as db:
            return db.execute("SELECT 1 FROM (" + self._visible + ") WHERE root=?",
                              (subject, workspace, workspace, subject, root)).fetchone() is not None

    def audience(self, workspace, root, subject):
        if not self.can_view(workspace, subject, root):
            raise PermissionError()
        with self.connect() as db:
            shared = db.execute("SELECT shared FROM chats WHERE root=?", (root,)).fetchone()[0]
            if shared and not db.execute("SELECT 1 FROM chat_guests WHERE root=?", (root,)).fetchone():
                return None
            return [dict(row) for row in db.execute(
                """SELECT subject,name FROM accounts WHERE subject IN (
                    SELECT subject FROM members WHERE workspace=? AND ?
                    UNION SELECT subject FROM readers WHERE root=?
                    UNION SELECT subject FROM chat_guests WHERE root=?
                ) ORDER BY name,subject""", (workspace, shared, root, root)
            )]
