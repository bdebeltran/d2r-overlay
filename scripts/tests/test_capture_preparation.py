import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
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

    def test_revocation_while_waiting_for_frame_closes_gate_without_reading_pixels(self):
        session = Mock(closed=False, lock_directory=None)
        sample = Mock()
        sink = Mock()
        gate = Mock()
        pipeline = Mock()
        pipeline.get_by_name.side_effect = {"frames": sink, "gate": gate}.__getitem__

        def pull_sample(_signal, timeout):
            if timeout:
                session.closed = True
                return sample
            return None

        sink.emit.side_effect = pull_sample
        with patch.object(portal, "dispatch"):
            with self.assertRaisesRegex(RuntimeError, "Screen sharing ended"):
                portal.capture_png(pipeline, lambda: portal.Portal.check_open(session), 1)

        sample.get_buffer.assert_not_called()
        self.assertEqual(gate.set_property.call_args_list, [call("drop", False), call("drop", True)])

    def test_missing_acknowledgement_times_out(self):
        with self.assertRaises(TimeoutError):
            self.wait_for_reply(b"")


class PortalLifecycleTests(unittest.TestCase):
    def test_real_dbus_session_closed_stops_a_running_capture(self):
        gio, glib, gst = portal.Gio, portal.GLib, portal.Gst
        daemon = subprocess.Popen(
            ["dbus-daemon", "--session", "--nofork", "--print-address=1"],
            stdout=subprocess.PIPE, text=True,
        )
        self.addCleanup(daemon.stdout.close)
        self.addCleanup(daemon.wait, 3)
        self.addCleanup(daemon.terminate)
        address = daemon.stdout.readline().strip()
        self.assertTrue(address)
        connections = gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION

        def connect():
            bus = gio.DBusConnection.new_for_address_sync(address, connections, None, None)
            self.addCleanup(bus.close_sync, None)
            return bus

        owner, client = connect(), connect()
        name_reply = owner.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
            glib.Variant("(su)", (portal.DEST, 0)), glib.VariantType("(u)"), gio.DBusCallFlags.NONE, 2000, None,
        )
        self.assertEqual(name_reply.unpack(), (1,))

        handle = f"{portal.DESKTOP}/session/test/active"
        args = SimpleNamespace(events=True, source="monitor", count=None, prepare_capture=False)
        frames = []
        gst.init(None)
        description = f"videotestsrc is-live=true pattern=black ! video/x-raw,width=64,height=64 ! {portal.PIPELINE_TAIL}"

        def emit(_args, event, **_fields):
            if event == "armed":
                self.assertEqual(portal.send_trigger(), "accepted")

        def analyze(pipeline, check, _args, _sequence, _discard_first, _trial):
            frames.append(portal.capture_png(pipeline, check, 2))
            owner.emit_signal(client.get_unique_name(), handle, portal.SESSION, "Closed", glib.Variant("(a{sv})", ({},)))
            owner.flush_sync(None)

        with (
            tempfile.TemporaryDirectory() as runtime,
            patch.dict(os.environ, {"XDG_RUNTIME_DIR": runtime}),
            patch.object(gio, "bus_get_sync", return_value=client),
            patch.object(portal, "emit_event", side_effect=emit),
            patch.object(portal, "analyze", side_effect=analyze),
        ):
            deadline = time.monotonic() + 5
            with self.assertRaisesRegex(RuntimeError, "Screen sharing ended"):
                with portal.Receiver().listen() as receiver, portal.Portal() as session:
                    session.watch_session(handle)
                    with portal.active_pipeline(description) as pipeline:
                        def check():
                            self.assertLess(time.monotonic(), deadline, "Timed out waiting for portal closure")
                            session.check_open()
                            portal.check_pipeline(pipeline)

                        portal.capture_loop(pipeline, check, args, receiver)

            self.assertEqual(pipeline.get_state(0).state, gst.State.NULL)
            self.assertEqual(len(frames), 1)
            self.assertTrue(frames[0].startswith(b"\x89PNG\r\n\x1a\n"))
            with self.assertRaisesRegex(RuntimeError, "unavailable"):
                portal.send_trigger()

    def test_cosmic_lock_rejects_current_session_and_detects_lock_without_session_id(self):
        with (
            tempfile.TemporaryDirectory() as runtime,
            patch.dict(os.environ, {"XDG_CURRENT_DESKTOP": "COSMIC", "XDG_RUNTIME_DIR": runtime,
                                    "XDG_SESSION_ID": "3"}),
            patch.object(portal.Gio, "bus_get_sync", return_value=Mock()),
            patch.object(portal, "dispatch"),
        ):
            marker = Path(runtime) / "cosmic-greeter-3.lock"
            (Path(runtime) / "cosmic-greeter-4.lock").touch()
            with portal.Portal() as session:
                session.check_open()
                marker.touch()
                with self.assertRaisesRegex(RuntimeError, "COSMIC session locked"):
                    session.check_open()
            marker.unlink()
            with patch.dict(os.environ, {"XDG_SESSION_ID": ""}), portal.Portal() as session:
                with self.assertRaisesRegex(RuntimeError, "COSMIC session locked"):
                    session.check_open()

    def test_portal_revocation_while_analyzing_reaps_worker_and_suppresses_result(self):
        args = SimpleNamespace(cli="stata-cli", frame_timeout=1, listing_preview=False)
        bus = Mock()
        children = []
        checks = iter((False, True))
        popen = subprocess.Popen

        def slow_analyzer(_command, **kwargs):
            process = popen([sys.executable, "-c", "import time; time.sleep(10)"], **kwargs)
            children.append(process)
            return process

        def deliver_revocation():
            if children:
                session.closed = next(checks)

        with (
            patch.object(portal.Gio, "bus_get_sync", return_value=bus),
            patch.object(portal, "dispatch", side_effect=deliver_revocation),
            patch.object(portal, "capture_png", return_value=b"frame"),
            patch.object(portal.subprocess, "Popen", side_effect=slow_analyzer),
            patch("builtins.print") as output,
            portal.Portal() as session,
        ):
            with self.assertRaisesRegex(RuntimeError, "Screen sharing ended"):
                portal.analyze(Mock(), session.check_open, args, sequence=1)

        self.assertIsNotNone(children[0].returncode)
        output.assert_not_called()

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


class RecognitionTrialTests(unittest.TestCase):
    def run_trial(self, *captures, count=None):
        argv = ["capture-portal.py", "listen", "--expect-item", "Goldwrap", "--expect-item", "Ral Rune"]
        if count is not None:
            argv.extend(("--count", str(count)))
        output = io.StringIO()

        def fake_run(args, trial):
            self.assertEqual(args.count, 20 if count is None else count)

            def analyze(_pipeline, _check, _args, sequence, _discard_first, result):
                name = captures[sequence - 1]
                if isinstance(name, Exception):
                    raise name
                outcome = "item" if name is not None else "no_tooltip"
                result.record(sequence, outcome, name, sequence * 10)

            receiver = Mock()
            with patch.object(portal, "analyze", side_effect=analyze):
                portal.capture_loop(Mock(), lambda: None, args, receiver, trial=trial)
            self.assertEqual(receiver.complete.call_count, args.count)

        with (
            patch.object(sys, "argv", argv),
            patch.object(sys, "stdout", output),
            patch.object(sys, "stderr", io.StringIO()) as stderr,
            patch.object(portal, "run", side_effect=fake_run),
        ):
            status = portal.main()
        self.assertIn("Capture 1/", stderr.getvalue())
        return status, [json.loads(line) for line in output.getvalue().splitlines()]

    def test_twenty_alternating_items_pass_with_nearest_rank_p95(self):
        status, records = self.run_trial(*(["Goldwrap", "ral rune"] * 10))
        self.assertEqual(status, 0)
        self.assertTrue(all(record["matched"] for record in records[:-1]))
        self.assertEqual(records[-1], {
            "event": "recognition_summary", "expected_captures": 20, "attempts": 20,
            "matches": 20, "timed_samples": 20, "median_ms": 105.0, "p95_ms": 190, "passed": True,
        })

    def test_wrong_item_missing_tooltip_and_timeout_fail(self):
        status, records = self.run_trial("Ral Rune", None, TimeoutError("No frame"), "Ral Rune", count=4)
        self.assertEqual(status, 1)
        self.assertEqual([record["expected"] for record in records[:-1]], ["Goldwrap", "Ral Rune"] * 2)
        self.assertEqual([record["outcome"] for record in records[:-1]], ["item", "no_tooltip", "capture_timeout", "item"])
        self.assertEqual(records[-1]["matches"], 1)
        self.assertEqual(records[-1]["timed_samples"], 3)
        self.assertFalse(records[-1]["passed"])

    def test_single_item_defaults_to_one_and_canceled_session_reports_incomplete(self):
        argv = ["capture-portal.py", "listen", "--expect-item", "Goldwrap"]
        output = io.StringIO()
        with (
            patch.object(sys, "argv", argv),
            patch.object(sys, "stdout", output),
            patch.object(portal, "run", side_effect=KeyboardInterrupt),
        ):
            self.assertEqual(portal.main(), 130)

        summary = json.loads(output.getvalue())
        self.assertEqual(summary["expected_captures"], 1)
        self.assertEqual(summary["attempts"], 0)
        self.assertIsNone(summary["p95_ms"])
        self.assertFalse(summary["passed"])


if __name__ == "__main__":
    unittest.main()
