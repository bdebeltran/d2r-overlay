#!/usr/bin/python3
"""Exercise one user-selected COSMIC ScreenCast source without saving frames."""

import argparse
from contextlib import contextmanager, nullcontext
import json
import os
import select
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

    def open(self, source):
        source_type = {"monitor": 1, "window": 2}[source]
        if not self.property("AvailableSourceTypes") & source_type:
            raise RuntimeError(f"The portal does not advertise {source} capture")
        self.session = self.request(
            "CreateSession", "(a{sv})", session_handle_token=GLib.Variant("s", token())
        )["session_handle"]
        self.subscription = self.bus.signal_subscribe(
            DEST, SESSION, "Closed", self.session, None, Gio.DBusSignalFlags.NONE,
            lambda *_: setattr(self, "closed", True),
        )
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
    gate.set_property("drop", False)
    deadline = time.monotonic() + timeout
    try:
        while time.monotonic() < deadline:
            check()
            sample = sink.emit("try-pull-sample", 100 * Gst.MSECOND)
            if sample is not None:
                if discard_first:
                    discard_first = False
                    continue
                buffer = sample.get_buffer()
                return buffer.extract_dup(0, buffer.get_size())
        raise TimeoutError("No new PipeWire frame arrived after the trigger")
    finally:
        gate.set_property("drop", True)


def analyze(pipeline, check, args, sequence, discard_first=False):
    png = capture_png(pipeline, check, args.frame_timeout, discard_first)
    command = [str(args.cli), "analyze", "-"]
    if args.listing_preview:
        command.append("--listing-preview")
    result = subprocess.run(
        command, input=png,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30,
    )
    check()
    if result.returncode:
        raise RuntimeError(result.stderr.decode(errors="replace").strip())
    print(json.dumps({"capture": sequence, "analysis": json.loads(result.stdout)}), flush=True)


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


def capture_loop(pipeline, check, args, receiver, geometry=None):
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

    receiver.arm()
    emit_event(args, "armed", source=args.source, **(geometry or {}))
    print("Capture armed. Trigger a frame from your shortcut. Ctrl+C stops sharing.",
          file=sys.stderr, flush=True)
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
            analyze(pipeline, check, args, sequence, discard_first)
        except TimeoutError as error:
            emit_event(args, "capture_error", capture=sequence, message=str(error))
            print(f"Capture {sequence}: {error}", file=sys.stderr, flush=True)
        finally:
            receiver.complete()


def run(args):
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

                capture_loop(pipeline, check, args, receiver, geometry)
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
    args = parser.parse_args()
    args.cli = args.cli.resolve()
    if args.prepare_capture and (args.mode != "listen" or not args.events):
        parser.error("--prepare-capture requires listen --events")
    if args.count is None and args.mode == "timed":
        args.count = 1
    if (args.count is not None and not 1 <= args.count <= 20) or not all(
        0 < value <= 60 for value in (args.delay, args.interval, args.frame_timeout)
    ):
        parser.error("count must be 1–20 and delay, interval and frame timeout must be in (0, 60]")
    try:
        if args.mode == "trigger":
            status = send_trigger()
            print(status, file=sys.stderr)
            return 0 if status == "accepted" else 1
        run(args)
    except KeyboardInterrupt:
        return 130
    except (GLib.Error, RuntimeError, OSError, KeyError, subprocess.TimeoutExpired, ValueError) as error:
        print(f"capture-portal: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
