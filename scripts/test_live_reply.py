import unittest

from check_live_reply import check_reply


def event(kind, payload, *, turn="t", branch="b"):
    return {"branch_id": branch, "turn_id": turn, "payload": {kind: payload}}


def reply(role, text, **fields):
    return event(
        "MessageAppended",
        {"message": {"role": role, "parts": [{"Text": {"text": text}}]}},
        **fields,
    )


class LiveReplyTests(unittest.TestCase):
    start = event("TurnStarted", {"turn_id": "t"})
    prompt = reply("User", "Please reply with sample")
    end = event("TurnFinished", {"turn_id": "t", "status": "completed"})

    def test_waits_for_completion_even_with_an_answer(self):
        self.assertEqual(
            check_reply(
                [self.start, self.prompt, reply("Assistant", "sample")], "b", "sample"
            ),
            75,
        )

    def test_requires_the_final_answer_from_this_branch_and_turn(self):
        for wrong in (
            reply("User", "sample"),
            reply("Assistant", "sample", turn="other"),
            reply("Assistant", "sample", branch="other"),
            reply("Assistant", "sample plus more"),
        ):
            with self.subTest(wrong=wrong), self.assertRaises(ValueError):
                check_reply([self.start, self.prompt, wrong, self.end], "b", "sample")
        with self.assertRaises(ValueError):
            check_reply(
                [
                    self.start,
                    reply("Assistant", "sample"),
                    reply("Assistant", "different"),
                    self.end,
                ],
                "b",
                "sample",
            )
        self.assertEqual(
            check_reply(
                [self.start, self.prompt, reply("Assistant", "sample\n"), self.end],
                "b",
                "sample",
            ),
            0,
        )

    def test_failed_turn_does_not_pass_on_partial_text(self):
        failed = event("TurnFinished", {"turn_id": "t", "status": "failed"})
        with self.assertRaises(ValueError):
            check_reply(
                [self.start, reply("Assistant", "sample"), failed], "b", "sample"
            )
