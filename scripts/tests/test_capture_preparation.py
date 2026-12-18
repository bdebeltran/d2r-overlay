import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, call, patch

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


class PortalLifecycleTests(unittest.TestCase):
    def test_canceled_picker_closes_session(self):
        bus = Mock()
        reply = Mock()
        reply.unpack.return_value = ("/org/freedesktop/portal/desktop/request/1_1/d2r_test",)
        bus.get_unique_name.return_value = ":1.1"
        bus.call_sync.return_value = reply
        params = portal.GLib.Variant("(ua{sv})", (1, {}))

        def cancel_picker():
            callback = bus.signal_subscribe.call_args.args[-1]
            callback(None, None, None, None, None, params)

        with (
            patch.object(portal.Gio, "bus_get_sync", return_value=bus),
            patch.object(portal, "token", return_value="d2r_test"),
            patch.object(portal, "dispatch", side_effect=cancel_picker),
            patch.object(portal.time, "sleep"),
        ):
            with self.assertRaisesRegex(RuntimeError, "canceled in the source picker"):
                with portal.Portal() as session:
                    session.session = "/org/freedesktop/portal/desktop/session/1_1/test"
                    session.request("Start", "(osa{sv})", session.session, "")

        bus.signal_unsubscribe.assert_called_once()
        self.assertEqual(bus.call_sync.call_args.args[1:4], (session.session, portal.SESSION, "Close"))

    def test_portal_revocation_discards_pending_capture_and_releases_socket(self):
        args = SimpleNamespace(events=True, source="monitor", count=1)
        pipeline = Mock()
        bus = Mock()
        with (
            tempfile.TemporaryDirectory() as runtime,
            patch.dict(os.environ, {"XDG_RUNTIME_DIR": runtime}),
            patch.object(portal.Gio, "bus_get_sync", return_value=bus),
            patch.object(portal, "dispatch"),
            patch.object(portal, "emit_event") as emit,
            patch.object(portal, "analyze") as analyze,
        ):
            def revoke_after_trigger(_args, _event, **_fields):
                self.assertEqual(portal.send_trigger(), "accepted")
                session.closed = True

            emit.side_effect = revoke_after_trigger
            with self.assertRaisesRegex(RuntimeError, "Screen sharing ended"):
                with portal.Receiver().listen() as receiver, portal.Portal() as session:
                    session.session = "/org/freedesktop/portal/desktop/session/1_1/test"
                    portal.capture_loop(
                        pipeline, session.check_open, args, receiver,
                        geometry={"position": (-1920, 0), "size": (1920, 1080)},
                    )

            emit.assert_called_once_with(
                args, "armed", source="monitor", position=(-1920, 0), size=(1920, 1080),
            )
            analyze.assert_not_called()
            bus.call_sync.assert_not_called()
            with self.assertRaisesRegex(RuntimeError, "unavailable"):
                portal.send_trigger()


if __name__ == "__main__":
    unittest.main()
