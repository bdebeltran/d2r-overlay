#!/usr/bin/python3
"""Exercise one user-selected COSMIC ScreenCast source without saving frames."""

import argparse
from contextlib import contextmanager, nullcontext
import json
import math
import os
import select
from statistics import median
from pathlib import Path
import subprocess
import sys
import time
import uuid

from capture_control import Receiver, send_trigger
from runtime_paths import runtime_binary

import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gio, GLib, Gst

DEST = "org.freedesktop.portal.Desktop"
DESKTOP = "/org/freedesktop/portal/desktop"
SCREENCAST = "org.freedesktop.portal.ScreenCast"
REQUEST = "org.freedesktop.portal.Request"
SESSION = "org.freedesktop.portal.Session"
CONTEXT = GLib.MainContext.default()
PIPELINE_TAIL = (
    "valve name=gate drop=true drop-mode=forward-sticky-events "
    "! videoconvert ! video/x-raw,format=RGB ! pngenc "
    "! appsink name=frames sync=false async=false max-buffers=1 drop=true wait-on-eos=false"
)


def token():
    return "d2r_" + uuid.uuid4().hex


def dispatch():
    while CONTEXT.pending():
        CONTEXT.iteration(False)


class Portal:
    def __init__(self):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        self.session = None
        self.closed = False
        self.subscription = None
        self.lock_directory = None
        self.lock_pattern = None
        desktop = os.environ.get("XDG_CURRENT_DESKTOP", "").upper().split(":")
        runtime = Path(os.environ.get("XDG_RUNTIME_DIR", ""))
        if "COSMIC" in desktop and runtime.is_absolute():
            session_id = os.environ.get("XDG_SESSION_ID", "")
            # COSMIC Greeter creates this marker before requesting the lock.
            # User services may lack XDG_SESSION_ID. In that case, stop for any
            # COSMIC lock marker in the current user's runtime directory.
            self.lock_directory = runtime
            self.lock_pattern = f"cosmic-greeter-{session_id if session_id.isalnum() else '*'}.lock"

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.subscription is not None:
            self.bus.signal_unsubscribe(self.subscription)
        if self.session and not self.closed:
            self.close(SESSION, self.session)

    def close(self, interface, path):
        try:
            self.bus.call_sync(
                DEST, path, interface, "Close", None, None,
                Gio.DBusCallFlags.NONE, 2000, None,
            )
        except GLib.Error as error:
            print(f"Close {path}: {error.message}", file=sys.stderr)

    def property(self, name):
        result = self.bus.call_sync(
            DEST, DESKTOP, "org.freedesktop.DBus.Properties", "Get",
            GLib.Variant("(ss)", (SCREENCAST, name)), GLib.VariantType("(v)"),
            Gio.DBusCallFlags.NONE, 5000, None,
        )
        return result.unpack()[0]

    def request(self, method, signature, *args, **options):
        request_token = token()
        sender = self.bus.get_unique_name()[1:].replace(".", "_")
        path = f"{DESKTOP}/request/{sender}/{request_token}"
        options["handle_token"] = GLib.Variant("s", request_token)
        responses = []
        subscription = self.bus.signal_subscribe(
            DEST, REQUEST, "Response", path, None, Gio.DBusSignalFlags.NONE,
            lambda _bus, _sender, _path, _iface, _signal, params: responses.append(params.unpack()),
        )
        handle = None
        try:
            reply = self.bus.call_sync(
                DEST, DESKTOP, SCREENCAST, method,
                GLib.Variant(signature, (*args, options)), GLib.VariantType("(o)"),
                Gio.DBusCallFlags.NONE, 5000, None,
            )
            handle = reply.unpack()[0]
            if handle != path:
                raise RuntimeError(f"{method} returned an unexpected portal request path")
            deadline = time.monotonic() + 120
            while not responses:
                self.check_open()
                if time.monotonic() >= deadline:
                    raise TimeoutError(f"{method} did not receive a portal response")
                time.sleep(0.05)
            status, results = responses[0]
            if status == 1:
                raise RuntimeError(f"{method} was canceled in the source picker")
            if status != 0:
                raise RuntimeError(f"{method} failed with portal response {status}")
            return results
        finally:
            self.bus.signal_unsubscribe(subscription)
            if handle and not responses:
                self.close(REQUEST, handle)

    def check_open(self):
        dispatch()
        if self.closed:
            raise RuntimeError("Screen sharing ended")
        if self.lock_directory is not None and next(self.lock_directory.glob(self.lock_pattern), None):
            raise RuntimeError("Screen sharing stopped because the COSMIC session locked.")

    def watch_session(self, handle):
        self.session = handle
        self.subscription = self.bus.signal_subscribe(
            DEST, SESSION, "Closed", handle, None, Gio.DBusSignalFlags.NONE,
            lambda *_: setattr(self, "closed", True),
        )

    def open(self, source):
        self.check_open()
        source_type = {"monitor": 1, "window": 2}[source]
        if not self.property("AvailableSourceTypes") & source_type:
            raise RuntimeError(f"The portal does not advertise {source} capture")
        session = self.request(
            "CreateSession", "(a{sv})", session_handle_token=GLib.Variant("s", token())
        )["session_handle"]
        self.watch_session(session)
        options = {"types": GLib.Variant("u", source_type), "multiple": GLib.Variant("b", False)}
        if self.property("AvailableCursorModes") & 1:
            options["cursor_mode"] = GLib.Variant("u", 1)
        self.request("SelectSources", "(oa{sv})", self.session, **options)
        streams = self.request("Start", "(osa{sv})", self.session, "")["streams"]
        if len(streams) != 1:
            raise RuntimeError(f"Expected one selected source, got {len(streams)}")
        node, metadata = streams[0]
        reply, fd_list = self.bus.call_with_unix_fd_list_sync(
            DEST, DESKTOP, SCREENCAST, "OpenPipeWireRemote",
            GLib.Variant("(oa{sv})", (self.session, {})), GLib.VariantType("(h)"),
            Gio.DBusCallFlags.NONE, 5000, None, None,
        )
        return node, fd_list.get(reply.unpack()[0]), {
            key: metadata[key] for key in ("position", "size") if key in metadata
        }


@contextmanager
def active_pipeline(description):
    pipeline = Gst.parse_launch(description)
    try:
        if pipeline.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
            check_pipeline(pipeline)
            raise RuntimeError("GStreamer could not start capture")
        yield pipeline
    finally:
        pipeline.set_state(Gst.State.NULL)


def check_pipeline(pipeline):
    message = pipeline.get_bus().pop_filtered(Gst.MessageType.ERROR | Gst.MessageType.EOS)
    if message is None:
        return
    if message.type == Gst.MessageType.ERROR:
        error, debug = message.parse_error()
        raise RuntimeError(f"GStreamer: {error.message} ({debug})")
    raise RuntimeError("Capture stream reached end of stream")


def wait_until(deadline, check):
    while True:
        check()
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return
        time.sleep(min(0.05, remaining))


def capture_png(pipeline, check, timeout, discard_first=False):
    sink = pipeline.get_by_name("frames")
    gate = pipeline.get_by_name("gate")
    while sink.emit("try-pull-sample", 0) is not None:
        pass
    check()
    gate.set_property("drop", False)
    deadline = time.monotonic() + timeout
    try:
        while time.monotonic() < deadline:
            check()
            sample = sink.emit("try-pull-sample", 100 * Gst.MSECOND)
            if sample is not None:
                check()
                if discard_first:
                    discard_first = False
                    continue
                buffer = sample.get_buffer()
                return buffer.extract_dup(0, buffer.get_size())
        raise TimeoutError("No new PipeWire frame arrived after the trigger")
    finally:
        gate.set_property("drop", True)


class RecognitionTrial:
    def __init__(self, names, count):
        self.names = names
        self.count = count
        self.attempts = 0
        self.matches = 0
        self.durations = []

    def expected(self, sequence):
        return self.names[(sequence - 1) % len(self.names)]

    def prompt(self, sequence):
        if sequence <= self.count:
            print(f"Capture {sequence}/{self.count}: hover over {self.expected(sequence)} and press the shortcut.",
                  file=sys.stderr, flush=True)

    def record(self, sequence, outcome, observed=None, elapsed_ms=None):
        expected = self.expected(sequence)
        matched = observed is not None and observed.casefold() == expected.casefold()
        self.attempts += 1
        self.matches += matched
        if elapsed_ms is not None:
            self.durations.append(elapsed_ms)
        print(json.dumps({
            "event": "recognition_check", "capture": sequence, "expected": expected,
            "observed": observed, "outcome": outcome, "matched": matched, "elapsed_ms": elapsed_ms,
        }), flush=True)

    def finish(self, completed):
        durations = sorted(self.durations)
        passed = completed and self.matches == self.count
        print(json.dumps({
            "event": "recognition_summary", "expected_captures": self.count,
            "attempts": self.attempts, "matches": self.matches, "timed_samples": len(durations),
            "median_ms": round(median(durations), 1) if durations else None,
            "p95_ms": durations[math.ceil(0.95 * len(durations)) - 1] if durations else None,
            "passed": passed,
        }), flush=True)
        return passed


def analyze(pipeline, check, args, sequence, discard_first=False, trial=None):
    started = time.monotonic()
    png = capture_png(pipeline, check, args.frame_timeout, discard_first)
    command = [str(args.cli), "analyze", "-"]
    if args.listing_preview:
        command.append("--listing-preview")
    with subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        deadline = time.monotonic() + 30
        try:
            while True:
                check()
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise subprocess.TimeoutExpired(command, 30)
                try:
                    stdout, stderr = process.communicate(input=png, timeout=min(0.05, remaining))
                    break
                except subprocess.TimeoutExpired:
                    # communicate retains its buffers and resumes on the next call.
                    png = None
        finally:
            if process.poll() is None:
                process.kill()
    check()
    if process.returncode:
        raise RuntimeError(stderr.decode(errors="replace").strip())
    analysis = json.loads(stdout)
    if trial is not None:
        item = analysis["item"]
        observed = item["name"] if item is not None else None
        elapsed_ms = round((time.monotonic() - started) * 1000, 1)
        check()
        trial.record(sequence, analysis["outcome"], observed, elapsed_ms)
        return
    payload = json.dumps({"capture": sequence, "analysis": analysis})
    check()
    print(payload, flush=True)


def emit_event(args, event, **fields):
    if args.events:
        print(json.dumps({"event": event, **fields}), flush=True)


def wait_for_preparation(sequence, check, control=None, timeout=3):
    """Wait for the companion to acknowledge this exact capture before opening the gate."""
    if control is None:
        control = sys.stdin.fileno()
    ready = f"ready {sequence}\n".encode()
    cleared = f"cleared {sequence}\n".encode()
    deadline = time.monotonic() + timeout
    reply = bytearray()
    while time.monotonic() < deadline:
        check()
        readable, _, _ = select.select([control], [], [], 0.05)
        if not readable:
            continue
        data = os.read(control, 64 - len(reply))
        if not data:
            raise RuntimeError("Companion closed the capture control pipe.")
        reply.extend(data)
        if reply == ready:
            return False
        if reply == cleared:
            # Drain compositor transition frames while the gate remains closed.
            wait_until(time.monotonic() + 0.12, check)
            return True
        if not ready.startswith(reply) and not cleared.startswith(reply):
            raise RuntimeError("Invalid companion acknowledgement for capture.")
    raise TimeoutError("Companion did not confirm the overlay was hidden. Capture skipped.")


def capture_loop(pipeline, check, args, receiver, geometry=None, trial=None):
    if receiver is None:
        print(
            f"Sharing started. Hover over an item. First capture in {args.delay:g}s.",
            file=sys.stderr, flush=True,
        )
        next_capture = time.monotonic() + args.delay
        for sequence in range(1, args.count + 1):
            wait_until(next_capture, check)
            analyze(pipeline, check, args, sequence)
            if sequence < args.count:
                print(f"Next capture in {args.interval:g}s.", file=sys.stderr, flush=True)
            next_capture = time.monotonic() + args.interval
        return

    check()
    receiver.arm()
    emit_event(args, "armed", source=args.source, **(geometry or {}))
    print("Capture armed. Trigger a frame from your shortcut. Ctrl+C stops sharing.",
          file=sys.stderr, flush=True)
    if trial is not None:
        trial.prompt(1)
    sequence = 0
    while args.count is None or sequence < args.count:
        check()
        if not receiver.take():
            time.sleep(0.025)
            continue
        sequence += 1
        emit_event(args, "capturing", capture=sequence)
        try:
            discard_first = args.prepare_capture and wait_for_preparation(sequence, check)
            analyze(pipeline, check, args, sequence, discard_first, trial)
        except TimeoutError as error:
            if trial is not None:
                trial.record(sequence, "capture_timeout")
            emit_event(args, "capture_error", capture=sequence, message=str(error))
            print(f"Capture {sequence}: {error}", file=sys.stderr, flush=True)
        finally:
            receiver.complete()
        if trial is not None:
            trial.prompt(sequence + 1)


def run(args, trial=None):
    if not args.cli.is_file():
        raise RuntimeError(f"{args.cli} is missing. Build it with cargo build --locked -p stata-cli")
    Gst.init(None)
    control = Receiver().listen() if args.mode == "listen" else nullcontext()
    with control as receiver, Portal() as portal:
        print(f"Choose the D2R {args.source} in the COSMIC source picker.", file=sys.stderr, flush=True)
        node, fd, geometry = portal.open(args.source)
        try:
            description = f"pipewiresrc fd={fd} path={node} always-copy=true ! {PIPELINE_TAIL}"
            with active_pipeline(description) as pipeline:
                def check():
                    portal.check_open()
                    check_pipeline(pipeline)

                capture_loop(pipeline, check, args, receiver, geometry, trial)
        finally:
            os.close(fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", nargs="?", choices=("timed", "listen", "trigger"), default="timed")
    parser.add_argument("--events", action="store_true", help="emit listen-mode state as JSON")
    parser.add_argument("--prepare-capture", action="store_true", help="wait for a companion acknowledgement before capture")
    parser.add_argument("--listing-preview", action="store_true", help="include a local tooltip draft")
    parser.add_argument("--source", choices=("monitor", "window"), default="monitor")
    parser.add_argument("--delay", type=float, default=8)
    parser.add_argument("--count", type=int, help="maximum capture attempts (default: one in timed mode)")
    parser.add_argument("--interval", type=float, default=5)
    parser.add_argument("--frame-timeout", type=float, default=5)
    parser.add_argument("--cli", type=Path, default=runtime_binary("stata-cli"))
    parser.add_argument("--expect-item", action="append", metavar="NAME",
                        help="score shortcut captures against one item or two alternating items")
    args = parser.parse_args()
    args.cli = args.cli.resolve()
    if args.prepare_capture and (args.mode != "listen" or not args.events):
        parser.error("--prepare-capture requires listen --events")
    trial = None
    if args.expect_item is not None:
        if args.mode != "listen" or args.prepare_capture or args.listing_preview:
            parser.error("--expect-item requires standalone listen mode without listing previews")
        names = [name.strip() for name in args.expect_item]
        if not 1 <= len(names) <= 2 or not all(names) or len({name.casefold() for name in names}) != len(names):
            parser.error("provide one or two distinct non-empty item names")
        if args.count is None:
            args.count = 20 if len(names) == 2 else 1
        if args.count < len(names):
            parser.error("--count must cover every expected item")
        trial = RecognitionTrial(names, args.count)
    if args.count is None and args.mode == "timed":
        args.count = 1
    if (args.count is not None and not 1 <= args.count <= 20) or not all(
        0 < value <= 60 for value in (args.delay, args.interval, args.frame_timeout)
    ):
        parser.error("count must be 1–20 and delay, interval and frame timeout must be in (0, 60]")
    status = 0
    try:
        if args.mode == "trigger":
            status = send_trigger()
            print(status, file=sys.stderr)
            return 0 if status == "accepted" else 1
        run(args, trial)
    except KeyboardInterrupt:
        status = 130
    except (GLib.Error, RuntimeError, OSError, KeyError, subprocess.TimeoutExpired, ValueError) as error:
        print(f"capture-portal: {error}", file=sys.stderr)
        status = 1
    if trial is not None:
        passed = trial.finish(completed=status == 0)
        if status == 0 and not passed:
            return 1
    return status


if __name__ == "__main__":
    sys.exit(main())
