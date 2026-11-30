import tempfile
import unittest
from pathlib import Path
from store import Store


class AccessTests(unittest.TestCase):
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
