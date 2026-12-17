import importlib.util
import os
from pathlib import Path
import sys
import time
import unittest
from unittest.mock import Mock, call

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
SPEC = importlib.util.spec_from_file_location("portal_capture", SCRIPTS / "capture-portal.py")
portal = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(portal)


class CapturePreparationTests(unittest.TestCase):
    def wait_for_reply(self, data):
        reader, writer = os.pipe()
        try:
            if data:
                os.write(writer, data)
            return portal.wait_for_preparation(2, lambda: None, reader, timeout=0.06)
        finally:
            os.close(reader)
            os.close(writer)

    def test_matching_reply_releases_capture(self):
        self.assertFalse(self.wait_for_reply(b"ready 2\n"))

    def test_dismissed_overlay_requires_transition_delay(self):
        started = time.monotonic()
        self.assertTrue(self.wait_for_reply(b"cleared 2\n"))
        self.assertGreaterEqual(time.monotonic() - started, 0.12)

    def test_wrong_sequence_cannot_release_capture(self):
        with self.assertRaises(RuntimeError):
            self.wait_for_reply(b"ready 1\n")

    def test_recapture_skips_the_transitional_frame(self):
        transitional = Mock()
        clean = Mock()
        clean.get_buffer.return_value.extract_dup.return_value = b"new frame"
        sink = Mock()
        sink.emit.side_effect = [None, transitional, clean]
        gate = Mock()
        pipeline = Mock()
        pipeline.get_by_name.side_effect = {"frames": sink, "gate": gate}.__getitem__
        self.assertEqual(
            portal.capture_png(pipeline, lambda: None, 1, discard_first=True),
            b"new frame",
        )
        transitional.get_buffer.assert_not_called()
        self.assertEqual(gate.set_property.call_args_list, [call("drop", False), call("drop", True)])

    def test_missing_acknowledgement_times_out(self):
        with self.assertRaises(TimeoutError):
            self.wait_for_reply(b"")


if __name__ == "__main__":
    unittest.main()
