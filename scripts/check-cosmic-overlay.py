#!/usr/bin/python3
"""Qualify overlay pixels through the packaged capture and shortcut on COSMIC."""

import argparse
import json
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

import gi

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf

MARKER = (241, 0, 202)
CSS = ".overlay.pixel-probe .card { background-color: rgb(241, 0, 202); }"


def marker_pixels(png):
    loader = GdkPixbuf.PixbufLoader.new_with_type("png")
    loader.write(png)
    loader.close()
    pixbuf = loader.get_pixbuf()
    width, height = pixbuf.get_width(), pixbuf.get_height()
    stride, channels = pixbuf.get_rowstride(), pixbuf.get_n_channels()
    rgb = memoryview(pixbuf.get_pixels())
    # Count the full frame so scaling or a different compositor placement
    # cannot hide a successful positive control from the detector.
    count = 0
    for y in range(height):
        row = rgb[y * stride : y * stride + width * channels]
        for red, green, blue in zip(row[0::channels], row[1::channels], row[2::channels]):
            if 233 <= red <= 249 and green <= 8 and 194 <= blue <= 210:
                count += 1
    return count, (width, height)


def analyze_frame(executable, args):
    # The helper is only used by the disposable diagnostic. It forwards PNG
    # to the installed analyzer and reports a count rather than saving pixels.
    data = sys.stdin.buffer.read(64 * 1024 * 1024 + 1)
    if len(data) > 64 * 1024 * 1024:
        raise ValueError("diagnostic image exceeds input limit")
    result = subprocess.run(
        [executable, *args], input=data, capture_output=True, check=True, timeout=25
    )
    analysis = json.loads(result.stdout)
    count, size = marker_pixels(data)
    analysis["overlay_marker_pixels"] = count
    analysis["overlay_frame_size"] = size
    print(json.dumps(analysis))


def select_monitor(outputs, selector):
    if selector.isdecimal():
        index = int(selector)
        if index < len(outputs):
            return index
    else:
        matches = [i for i, output in enumerate(outputs) if output.get_model() == selector]
        if len(matches) == 1:
            return matches[0]
    available = ", ".join(f"{i}: {output.get_model() or 'unnamed'}" for i, output in enumerate(outputs))
    raise RuntimeError(f"Select a unique monitor by index or model. Available displays: {available}")


def qualify(bundle, monitor_selector, delay):
    scripts = bundle / "scripts"
    analyzer = bundle / "bin/stata-cli"
    trigger = bundle.parents[1] / "bin/stata-capture"
    for path in (scripts / "companion.py", analyzer, trigger):
        if not path.is_file():
            raise RuntimeError(f"Missing packaged entry point at {path}")

    sys.path.insert(0, str(scripts))
    import companion as app
    from wayland_overlay import DEMO

    Gio, GLib, Gtk = app.Gio, app.GLib, app.Gtk
    if not Gtk.init_check()[0]:
        raise RuntimeError("Open the qualification in the COSMIC session.")

    class Check(app.Companion):
        def __init__(self, cli):
            self.counts = []
            self.failure = None
            self.clean_started_with_overlay = False
            super().__init__(cli, overlay_seconds=25)

        def receive(self, line):
            record = json.loads(line)
            event = record.get("event")
            if event == "armed":
                position = record.get("position")
                size = record.get("size")
                geometry = output.get_geometry()
                expected = [geometry.x, geometry.y]
                print(
                    f"Portal geometry: origin={position}, size={size}; "
                    f"expected monitor origin={expected}.",
                    flush=True,
                )
                if position is not None and position != expected:
                    self.stop_test("The shared monitor does not match the overlay display.")
                    return
                super().receive(line)
                print(f"Source armed. Return to Diablo and hold an item tooltip for {delay + 5} seconds.", flush=True)
                GLib.timeout_add_seconds(delay, self.trigger_capture)
            elif event == "capture_error":
                self.stop_test(record.get("message", "capture failed"))
            elif event == "capturing" and record["capture"] == 2:
                if self.overlay.window is None:
                    self.stop_test("the positive-control panel disappeared before its capture")
                    return
                # Intentionally leave the marker visible in this control frame.
                self.child.capture_ready(record["capture"], False)
            elif event == "capturing" and record["capture"] == 3:
                self.clean_started_with_overlay = self.overlay.window is not None
                super().receive(line)
            elif "analysis" in record:
                self.measure(record)
            else:
                super().receive(line)

        def measure(self, record):
            number = record["capture"]
            analysis = record["analysis"]
            count = analysis.pop("overlay_marker_pixels")
            width, height = analysis.pop("overlay_frame_size")
            item = analysis.get("item")
            recognition = item["name"] if item and item.get("catalog_id") else analysis["outcome"]
            self.counts.append(count)
            print(f"Frame {number}: {width}x{height}, marker pixels={count}, recognition={recognition}", flush=True)
            if number == 1:
                super().receive(json.dumps(record))
                if self.overlay.window is None:
                    self.show_overlay(DEMO)
                if self.overlay.window is None:
                    self.stop_test("the overlay could not be mapped on the selected display")
                    return
                self.overlay.window.get_style_context().add_class("pixel-probe")
                self.overlay.window.queue_draw()
            elif number == 3:
                super().receive(json.dumps(record))
                self.close()
                return
            GLib.timeout_add_seconds(2, self.trigger_capture)

        def trigger_capture(self):
            try:
                process = Gio.Subprocess.new([str(trigger), "trigger"], Gio.SubprocessFlags.NONE)
                process.wait_check_async(None, self.trigger_finished)
            except GLib.Error as error:
                self.stop_test(error.message)
            return GLib.SOURCE_REMOVE

        def trigger_finished(self, process, result):
            try:
                process.wait_check_finish(result)
            except GLib.Error as error:
                self.stop_test(f"the packaged shortcut failed: {error.message}")

        def stop_test(self, message):
            self.failure = message
            self.close()
            return GLib.SOURCE_REMOVE

        def finished(self, success, error):
            if not self.closing:
                self.failure = error or "the capture ended before the test finished"
                self.closing = True
            super().finished(success, error)

    with tempfile.TemporaryDirectory(prefix="stata-overlay-pixel-") as temporary:
        wrapper = Path(temporary) / "probe"
        script = shlex.quote(str(Path(__file__).resolve()))
        wrapper.write_text(
            f"#!/bin/sh\nexec /usr/bin/python3 -B {script} --probe-frame "
            f'{shlex.quote(str(analyzer))} "$@"\n'
        )
        wrapper.chmod(0o700)
        test = Check(wrapper)
        if test.overlay is None:
            raise RuntimeError("The overlay requires a layer-shell Wayland session.")
        monitor_index = select_monitor(test.overlay_outputs, monitor_selector)
        output = test.overlay_outputs[monitor_index]
        provider = Gtk.CssProvider()
        provider.load_from_data(CSS.encode())
        Gtk.StyleContext.add_provider_for_screen(
            app.Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1
        )
        print(f"In the picker, select the {output.get_model() or 'game'} monitor.", flush=True)
        test.overlay_output.set_active_id(str(monitor_index))
        test.window.show_all()
        GLib.idle_add(lambda: (test.start(), False)[1])
        GLib.timeout_add_seconds(145, test.stop_test, "screen sharing test timed out")
        Gtk.main()

    if test.failure:
        raise RuntimeError(test.failure)
    if len(test.counts) != 3 or not test.clean_started_with_overlay:
        raise RuntimeError("The test did not complete a recapture with the marker visible.")
    before, visible, after = test.counts
    if not (before == after == 0 and visible >= 500):
        raise RuntimeError(
            f"Marker comparison was inconclusive or failed ({before}, {visible}, {after})."
        )
    print("Packaged shortcut and Wayland overlay passed. No marker pixels survived recapture.")


def main():
    if len(sys.argv) >= 3 and sys.argv[1] == "--probe-frame":
        analyze_frame(sys.argv[2], sys.argv[3:])
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, default=Path("/usr/lib/stata-companion"))
    parser.add_argument("--monitor", default="0", help="zero-based output index or exact monitor model")
    parser.add_argument("--delay", type=int, default=8)
    args = parser.parse_args()
    if not 1 <= args.delay <= 30:
        parser.error("--delay must be 1–30 seconds")
    try:
        qualify(args.bundle.resolve(), args.monitor, args.delay)
    except RuntimeError as error:
        parser.exit(1, f"check-cosmic-overlay: {error}\n")


if __name__ == "__main__":
    main()
