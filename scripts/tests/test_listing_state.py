import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import listing_state

SITE = "https://stata.gg"
ITEM = {
    "economy": {"mode": "softcore", "ladder": False, "game": "rotw"},
    "parse": {"name": "Fixture", "rarity": "Unique", "stats": ["+1 Faster Cast Rate"]},
    "lines": [],
    "crop_webp": "fixture",
}


class ListingStateTests(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(patch.dict(os.environ, {"XDG_STATE_HOME": directory}))

    def test_reopening_journal_after_interruption_blocks_repeat(self):
        with patch.object(listing_state, "send_once", side_effect=KeyboardInterrupt):
            with self.assertRaises(KeyboardInterrupt):
                listing_state.submit("mock", SITE, "first", ITEM)

        with patch.object(listing_state, "send_once") as send:
            recaptured = {**ITEM, "crop_webp": "new crop"}
            self.assertEqual(
                listing_state.submit("mock", SITE, "first", recaptured),
                {"status": "already_uncertain"},
            )
            send.assert_not_called()

    def test_confirmed_retry_uses_original_key_after_rate_limit(self):
        replies = [{"status": "throttled", "retry_after": 20}, {"status": "accepted", "id": "draft"}]
        with patch.object(listing_state, "send_once", side_effect=replies) as send:
            with patch.object(listing_state.time, "time", return_value=100):
                self.assertEqual(listing_state.submit("mock", SITE, "first", ITEM)["status"], "throttled")
            with patch.object(listing_state.time, "time", return_value=113):
                self.assertEqual(
                    listing_state.submit("mock", SITE, "first", ITEM),
                    {"status": "throttled", "retry_after": 7},
                )
            with patch.object(listing_state.time, "time", return_value=121):
                self.assertEqual(listing_state.submit("mock", SITE, "first", ITEM)["status"], "accepted")
        self.assertEqual(send.call_count, 2)
        self.assertEqual(send.call_args_list[0].args[3]["key"], send.call_args_list[1].args[3]["key"])

    def test_resolution_is_scoped_to_the_active_pairing(self):
        with patch.object(listing_state, "send_once", return_value={"status": "accepted", "id": "draft"}) as send:
            listing_state.submit("mock", SITE, "first", ITEM)
            listing_state.submit("mock", SITE, "second", ITEM)
            listing_state.resolve(SITE, "second", ITEM)
            self.assertEqual(listing_state.submit("mock", SITE, "first", ITEM)["status"], "already_accepted")
            self.assertEqual(listing_state.submit("mock", SITE, "second", ITEM)["status"], "accepted")
        self.assertEqual(send.call_count, 3)
        self.assertEqual(len({call.args[3]["key"] for call in send.call_args_list}), 3)


if __name__ == "__main__":
    unittest.main()
