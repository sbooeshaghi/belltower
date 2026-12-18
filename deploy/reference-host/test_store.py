import os
import sqlite3
import subprocess
import sys
import tempfile
from unittest.mock import mock_open, patch
import unittest
from pathlib import Path
from store import Store, _on_nfs, read_journal


class AccessTests(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("BT_NFS_TEST_DIR"), "requires a writable NFS mount")
    def test_nfs_access_journal(self):
        with tempfile.TemporaryDirectory(dir=os.environ["BT_NFS_TEST_DIR"]) as directory:
            path = Path(directory) / "access.sqlite"
            self.assertTrue(_on_nfs(directory), "BT_NFS_TEST_DIR must be on NFS")

            def reopen():
                store = Store(path)
                with store.connect() as db:
                    self.assertTrue(Path(str(path) + ".node").is_symlink())
                    self.assertEqual(db.execute("PRAGMA journal_mode").fetchone()[0], "delete")
                    self.assertEqual(db.execute("PRAGMA synchronous").fetchone()[0], 2)
                    self.assertEqual(db.execute("PRAGMA integrity_check").fetchone()[0], "ok")
                    self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])
                self.assertFalse(Path(str(path) + ".node").is_symlink())
                return store

            store = reopen()
            cookie = store.login("owner", "Owner")
            store.login("member", "Member")
            space = store.create("owner", "Study")
            store.redeem(store.invite(space, "owner"), "member")
            store.register_chat(space, "private", "owner", [])
            with store.connect() as db:
                self.assertEqual(db.execute("PRAGMA journal_mode=WAL").fetchone()[0], "wal")
                db.execute("UPDATE accounts SET name='Recorded in WAL' WHERE subject='owner'")

            store = reopen()
            store.register_chat(space, "shared", "owner", None)
            store = reopen()
            self.assertEqual(store.account(cookie)["name"], "Recorded in WAL")
            self.assertEqual(store.visible(space, "owner"), {"private", "shared"})
            self.assertEqual(store.visible(space, "member"), {"shared"})

    def test_nfs_transition_waits_for_exclusive_access_and_preserves_permissions(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "access study α.sqlite"
            store = Store(path)
            store.login("owner", "Owner")
            store.login("member", "Member")
            space = store.create("owner", "Study")
            store.redeem(store.invite(space, "owner"), "member")
            store.register_chat(space, "private", "owner", [])
            with patch("store._on_nfs", return_value=True), patch("store._boot_owner", return_value="bt-boot-a"):
                with self.assertRaisesRegex(OSError, "Start the controller"):
                    with read_journal(path):
                        self.fail("projection opened a dormant WAL")
                self.assertFalse(Path(str(path) + "-shm").exists())
                self.assertFalse(Path(str(path) + "-wal").exists())
                with store.connect() as active:
                    self.assertEqual(active.execute("PRAGMA journal_mode").fetchone()[0], "wal")
                    with self.assertRaisesRegex(sqlite3.OperationalError, "Close other database users"):
                        Store(path)
                    self.assertEqual(active.execute("PRAGMA journal_mode").fetchone()[0], "wal")
                shared = Store(path)
                for _ in range(2):
                    with shared.connect() as db:
                        self.assertEqual(db.execute("PRAGMA journal_mode").fetchone()[0], "delete")
                        self.assertEqual(db.execute("PRAGMA synchronous").fetchone()[0], 2)
                        self.assertEqual(db.execute("PRAGMA foreign_keys").fetchone()[0], 1)
                shared.register_chat(space, "all", "owner", None)
                reopened = Store(path)
                self.assertEqual(reopened.visible(space, "owner"), {"private", "all"})
                self.assertEqual(reopened.visible(space, "member"), {"all"})

    def test_access_busy_keeps_sqlite_error_code_for_gateway(self):
        with tempfile.TemporaryDirectory() as directory, patch("store._on_nfs", return_value=True), patch(
            "store._boot_owner", return_value="bt-boot-a"
        ):
            store = Store(Path(directory) / "access.sqlite")
            connect = sqlite3.connect
            with store.connect() as writer:
                writer.execute("BEGIN EXCLUSIVE")
                with patch("store.sqlite3.connect", side_effect=lambda path, timeout: connect(path, timeout=0)):
                    with self.assertRaises(sqlite3.OperationalError) as busy:
                        store.shared("anything")
                self.assertEqual(busy.exception.sqlite_errorcode, sqlite3.SQLITE_BUSY)

    def test_nfs_boot_claim_covers_readers_and_survives_a_crashed_writer(self):
        with tempfile.TemporaryDirectory() as directory, patch("store._on_nfs", return_value=True):
            path = Path(directory) / "access.sqlite"
            link = Path(str(path) + ".node")
            dev = path.parent.stat().st_dev
            device = f"{os.major(dev)}:{os.minor(dev)}"
            # A controller exit without unwinding leaves a claim and committed data.
            subprocess.run([sys.executable, "-B", "-c", """
import os, sys, store
store._on_nfs = lambda path: True
store._boot_owner = lambda: "bt-boot-a"
access = store.Store(sys.argv[1])
with access.connect() as db:
    db.execute("INSERT INTO accounts VALUES ('owner', 'Ada')")
    db.commit()
    os._exit(0)
""", str(path)], check=True, cwd=Path(__file__).parent)
            self.assertEqual(os.readlink(link), f"bt-boot-a-{device}")

            def reject_other_node():
                with patch("store._boot_owner", return_value="bt-boot-b"):
                    with self.assertRaisesRegex(OSError, "different node"):
                        Store(path)
                    with self.assertRaisesRegex(OSError, "different node"):
                        with read_journal(path):
                            self.fail("foreign reader reached SQLite")
                self.assertEqual(os.readlink(link), f"bt-boot-a-{device}")

            reject_other_node()
            with patch("store._boot_owner", return_value="bt-boot-a"):
                with read_journal(path) as reader:
                    Store(path).login("member", "Ben")
                    with patch("store.os.minor", return_value=os.minor(dev) + 1):
                        with self.assertRaisesRegex(OSError, "different node, boot or mount"):
                            Store(path)
                    reject_other_node()
                    self.assertEqual(reader.execute("SELECT count(*) FROM accounts").fetchone()[0], 2)
            self.assertFalse(link.is_symlink())
            with patch("store._boot_owner", return_value="bt-boot-b"):
                with Store(path).connect() as db:
                    self.assertEqual(os.readlink(link), f"bt-boot-b-{device}")
                    self.assertEqual(db.execute("PRAGMA integrity_check").fetchone()[0], "ok")
            self.assertFalse(link.is_symlink())

    def test_nfs_mount_with_local_locks_still_requires_a_node_claim(self):
        with tempfile.TemporaryDirectory() as directory, patch("store.sys.platform", "linux"):
            dev = os.stat(directory).st_dev
            device = f"{os.major(dev)}:{os.minor(dev)}".encode()
            mounts = (b"1 0 0:0 / / rw - ext4 local rw\n"
                      b"2 0 " + device + b" / /home\\040path rw shared:2 - nfs server:/home rw,hard,nolock,local_lock=all")
            with patch("builtins.open", mock_open(read_data=mounts)):
                self.assertTrue(_on_nfs(directory))

    def test_chat_invitation_cannot_broaden_or_outlive_its_target(self):
        with tempfile.TemporaryDirectory() as directory:
            store = Store(Path(directory) / "host.db")
            for actor in ["owner", "member", "guest"]:
                store.login(actor, actor)
            space = store.create("owner", "Study")
            store.redeem(store.invite(space, "owner"), "member")
            store.register_chat(space, "group", "owner", None)
            store.register_chat(space, "private", "owner", [])
            store.register_chat(space, "other", "member", [])
            for root in ("other", "missing"):
                with self.assertRaises(PermissionError):
                    store.invite(space, "owner", root=root)
            store.join(store.invite(space, "owner", root="group"), "guest")
            self.assertEqual({p["subject"] for p in store.audience(space, "group", "guest")},
                             {"owner", "member", "guest"})
            self.assertEqual(store.directory(space, "guest"), [])
            self.assertFalse(store.can_create("guest"))
            with self.assertRaises(PermissionError):
                store.register_chat(space, "extra", "guest", [])
            link = store.invite(space, "owner", root="private")
            self.assertEqual(store.join(link, "member"), (space, "private"))
            self.assertEqual(store.visible(space, "member"), {"private", "group", "other"})
            self.assertEqual(store.visible(space, "guest"), {"group"})
            for person in ("owner", "member", "guest", "unknown"):
                visible = store.visible(space, person)
                for chat in ("private", "group", "other", "unknown"):
                    self.assertEqual(store.can_view(space, person, chat), chat in visible)
                    self.assertFalse(store.can_view("another-space", person, chat))
            stale = store.invite(space, "owner", root="group")
            store.delete_chat(space, "group", "owner")
            self.assertFalse(store.can_view(space, "guest", "group"))
            with self.assertRaises(ValueError):
                store.join(stale, "guest")
            self.assertEqual(store.workspaces("guest"), [])
            store.stop_sharing(space, "owner")
            with self.assertRaises(ValueError):
                store.join(link, "member")


    def test_workspace_invitation_receipt_is_scoped_to_its_recipient(self):
        with tempfile.TemporaryDirectory() as directory:
            store = Store(Path(directory) / "host.db")
            for subject in ("owner", "member", "other"):
                store.login(subject, subject)
            space = store.create("owner", "Study")
            for subject in ("member", "other"):
                store.join(store.invite(space, "owner"), subject)
            with patch("store.time.time", return_value=1_000_000):
                link = store.invite(space, "owner")
                self.assertIsNone(store.invitation(link, "member")["recipient"])
                self.assertEqual(store.join(link, "member"), (space, None))
                self.assertEqual(Store(store.path).invitation(link, "member")["recipient"], "member")
                for subject in ("member", "other"):
                    with self.assertRaises(ValueError):
                        store.join(link, subject)
                with self.assertRaises(ValueError):
                    store.invitation(link, "other")
                self.assertCountEqual([person["subject"] for person in store.members(space, "member")],
                                      ["owner", "member", "other"])
            with patch("store.time.time", return_value=1_000_000 + 86_400):
                with self.assertRaises(ValueError):
                    store.invitation(link, "member")
            link = store.invite(space, "owner")
            store.join(link, "member")
            store.stop_sharing(space, "owner")
            with self.assertRaises(ValueError):
                store.invitation(link, "member")

    def test_workspace_membership_and_chat_readers(self):
        with tempfile.TemporaryDirectory() as directory:
            store = Store(Path(directory) / "host.db")
            for subject in ["a", "b", "c"]:
                token = store.login(subject, "Same name")
                self.assertEqual(store.account(token)["subject"], subject)
                store.logout(token)
                self.assertIsNone(store.account(token))
            workspace = store.create("a", "Study")
            second = store.create("b", "Other study")
            for subject in ["b", "c"]:
                invite = store.invite(workspace, "a")
                self.assertEqual(store.redeem(invite, subject), workspace)
                with self.assertRaises(ValueError):
                    store.redeem(invite, subject)
            store.register_chat(workspace, "group", "a", None)
            store.register_chat(workspace, "solo", "a", [])
            store.register_chat(workspace, "pair", "a", ["b"])
            store.register_chat(second, "other", "b", None)
            self.assertEqual(store.visible(workspace, "a"), {"group", "solo", "pair"})
            self.assertEqual(store.visible(workspace, "b"), {"group", "pair"})
            self.assertEqual(store.visible(workspace, "c"), {"group"})
            self.assertEqual(store.visible(second, "a"), set())
            with self.assertRaises(PermissionError):
                store.members(second, "c")
            with self.assertRaises(PermissionError):
                store.register_chat(second, "unpublished", "b", ["c"])
            with self.assertRaises(PermissionError):
                store.audience(workspace, "solo", "b")
            self.assertEqual(store.audience(workspace, "group", "b"), None)
            self.assertEqual(
                [r["subject"] for r in store.audience(workspace, "pair", "b")],
                ["a", "b"],
            )

    def test_direct_pair_survives_rename_and_reopen_and_is_separate_from_agent_chats(self):
        with tempfile.TemporaryDirectory() as directory:
            store = Store(Path(directory) / "access.sqlite")
            for who in ("owner", "a", "b"):
                store.login(who, "Same name")
            workspace = store.create("owner", "First")
            for who in ("a", "b"):
                store.redeem(store.invite(workspace, "owner"), who)
            store.register_chat(workspace, "agent-chat", "a", ["b"])
            private = store.reserve_direct("a", "b")
            saved = store.reserve_direct("a", "a")
            with self.assertRaises(PermissionError):
                store.direct_root(workspace, "b", "a", register=saved)
            store.direct_root(workspace, "b", "a", register=private)
            store.direct_root(workspace, "a", "a", register=saved)
            store.update_name("b", "New name")
            reopened = Store(store.path)
            self.assertEqual(reopened.direct_root(workspace, "a", "b", register="other-root"), private)
            self.assertEqual(reopened.direct_root(workspace, "a", "a"), saved)
            self.assertEqual(reopened.direct_readers(workspace, private, "a"),
                             [{"subject":"a","name":"Same name"}, {"subject":"b","name":"New name"}])
            self.assertEqual(reopened.direct_readers(workspace, private, "owner"), [])
            self.assertEqual(reopened.visible(workspace, "a"), {"agent-chat"})
            # Existing folder journals stay separate from the host conversation.
            with reopened.connect() as db:
                db.execute("INSERT INTO direct_chats VALUES (?,?,?,?)", (workspace, "a", "b", "old-root"))
            archive = [{"space":workspace, "name":"First", "session_id":"old-root"}]
            self.assertEqual(reopened.direct_archives("b", "a", shared_only=True), archive)
            self.assertEqual(reopened.direct_archives("owner", "a", shared_only=False), [])
            reopened.stop_sharing(workspace, "owner")
            self.assertEqual(reopened.direct_archives("a", "b", shared_only=True), [])
            self.assertEqual(reopened.direct_archives("a", "b", shared_only=False), archive)
            self.assertEqual(reopened.direct_root(workspace, "a", "b"), private)
            with self.assertRaises(PermissionError):
                reopened.direct_root(reopened.create("a", "Second"), "a", "b")
            reopened.delete_space(workspace, "owner")
            self.assertEqual(reopened.direct_readers(workspace, private, "a"), [])
            self.assertEqual(reopened.direct_archives("a", "b", shared_only=False), [])

    def test_only_the_verified_initial_owner_gets_the_first_workspace(self):
        from concurrent.futures import ThreadPoolExecutor

        with tempfile.TemporaryDirectory() as directory:
            store = Store(Path(directory) / "access.sqlite")
            guest = store.login("guest", "Owner", initial_owner="owner")
            self.assertIsNotNone(store.account(guest))
            self.assertEqual(store.workspaces("guest"), [])
            with ThreadPoolExecutor(max_workers=2) as pool:
                cookies = list(
                    pool.map(
                        lambda _: store.login("owner", "Ada", initial_owner="owner"),
                        range(2),
                    )
                )
            self.assertTrue(
                all(store.account(c)["subject"] == "owner" for c in cookies)
            )
            (first,) = store.workspaces("owner")
            self.assertEqual(
                store.members(first["id"], "owner"),
                [{"subject": "owner", "name": "Ada"}],
            )
            reopened = Store(store.path)
            reopened.login("guest", "Owner", initial_owner="guest")
            self.assertEqual(reopened.workspaces("guest"), [])
            self.assertEqual(reopened.workspaces("owner"), [first])
