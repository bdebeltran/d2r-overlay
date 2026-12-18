import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
from capture_control import Receiver, send_trigger, socket_path


class CaptureControlTests(unittest.TestCase):
    def setUp(self):
        runtime = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(patch.dict(os.environ, {"XDG_RUNTIME_DIR": runtime}))

    def test_ten_presses_held_key_and_shutdown(self):
        now = 0.0
        with patch("capture_control.time.monotonic", side_effect=lambda: now):
            with Receiver().listen() as receiver:
                self.assertEqual(send_trigger(), "unarmed")
                receiver.arm()
                for _ in range(10):
                    self.assertEqual(send_trigger(), "accepted")
                    self.assertTrue(receiver.take())
                    self.assertEqual(send_trigger(), "busy")
                    receiver.complete()
                    self.assertFalse(receiver.take())
                    now += 1.0

                self.assertEqual(send_trigger(), "accepted")
                self.assertTrue(receiver.take())
                receiver.complete()
                for _ in range(30):
                    now += 0.1
                    self.assertEqual(send_trigger(), "repeat")
                    self.assertFalse(receiver.take())

            self.assertFalse(socket_path().exists())
            with self.assertRaisesRegex(RuntimeError, "unavailable"):
                send_trigger()
            with Receiver().listen() as replacement:
                self.assertEqual(send_trigger(), "unarmed")
                replacement.arm()
                self.assertEqual(send_trigger(), "accepted")
