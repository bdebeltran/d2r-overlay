#!/usr/bin/python3
"""Local GTK companion for the D2R capture diagnostic."""

import argparse
import base64
import json
from pathlib import Path
import signal
import sys
import time
from urllib.parse import urlsplit

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk

from runtime_paths import SCRIPTS, pairing_command, runtime_binary
from wayland_overlay import Overlay, monitor_label

DEFAULT_CLI = runtime_binary("stata-cli")
ECONOMIES = {
    "sc-ladder": ("SC Ladder", "softcore", True),
    "sc-nonladder": ("SC Non-Ladder", "softcore", False),
    "hc-ladder": ("HC Ladder", "hardcore", True),
    "hc-nonladder": ("HC Non-Ladder", "hardcore", False),
}
STYLE = """
window { background-color: #171211; color: #f3ede2; }
headerbar { background-image: none; background-color: #251b17; color: #f3ede2; }
label { color: #f3ede2; }
button { background-image: none; background-color: #382923; color: #f3ede2; }
button.suggested-action { background-color: #6a2920; border-color: #a57e49; color: #f1dfc2; }
button:disabled { background-color: #292622; color: #9d9385; }
.status { color: #c6b9a5; }
.heading { font-family: serif; font-size: 26px; color: #f4cd89; }
.modifier { color: #b9c0ff; }
.roll { color: #b9aa91; }
separator { background-color: #4b4134; }
"""


class Child:
    """Drain both pipes asynchronously and finish once the child has exited."""

    def __init__(self, argv, on_line, on_finished, *, control=False):
        flags = Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE
        if control:
            flags |= Gio.SubprocessFlags.STDIN_PIPE
        self.process = Gio.Subprocess.new(argv, flags)
        self.on_line = on_line
        self.on_finished = on_finished
        self.error = ""
        self.finished = False
        self.exited = False
        self.pending = 2
        self.watchdog = None
        self.read(self.process.get_stdout_pipe(), True, bytearray())
        self.read(self.process.get_stderr_pipe(), False, bytearray())
        self.process.wait_async(None, self.waited)

    def capture_ready(self, sequence, cleared):
        status = "cleared" if cleared else "ready"
        # There is one in-flight capture and one short reply on this pipe.
        self.process.get_stdin_pipe().write_all(f"{status} {sequence}\n".encode(), None)

    def read(self, stream, stdout, pending):
        stream.read_bytes_async(8192, GLib.PRIORITY_DEFAULT, None, self.read_chunk, (stdout, pending))

    def read_chunk(self, stream, result, context):
        stdout, pending = context
        try:
            data = stream.read_bytes_finish(result).get_data()
        except GLib.Error as error:
            self.error = error.message
            data = b""
        if data:
            pending.extend(data)
            lines = pending.split(b"\n")
            pending[:] = lines.pop()
            for line in lines:
                self.report(line, stdout)
            self.read(stream, stdout, pending)
            return
        if pending:
            self.report(pending, stdout)
        self.pending -= 1
        self.finish()

    def report(self, data, stdout):
        line = data.decode("utf-8", errors="replace").strip()
        if not line:
            return
        if stdout:
            self.on_line(line)
        else:
            self.error = line

    def waited(self, process, result):
        process.wait_finish(result)
        self.exited = True
        self.finish()

    def finish(self):
        if not self.exited or self.pending or self.finished:
            return
        self.finished = True
        if self.watchdog is not None:
            GLib.source_remove(self.watchdog)
            self.watchdog = None
        self.on_finished(self.process.get_successful(), self.error)

    def stop(self):
        if self.finished or self.exited or self.watchdog is not None:
            return
        self.process.send_signal(signal.SIGINT)
        self.watchdog = GLib.timeout_add_seconds(7, self.force_stop)

    def force_stop(self):
        self.watchdog = None
        if not self.exited:
            self.process.force_exit()
        return GLib.SOURCE_REMOVE


def label(text="", css=""):
    widget = Gtk.Label(label=text, xalign=0, yalign=0.5)
    widget.set_line_wrap(True)
    widget.set_selectable(True)
    if css:
        widget.get_style_context().add_class(css)
    return widget


def button(text, action):
    widget = Gtk.Button.new_with_mnemonic(text)
    widget.connect("clicked", action)
    return widget


def currency_name(identifier):
    return identifier.rsplit(":", 1)[-1].removeprefix("rune-").removeprefix("gem-").replace("-", " ").title()


def currency_parts(parts):
    return " + ".join(f"{part['qty']:g} {currency_name(part['currency'])}" for part in parts)


def market_row(row, sold):
    paid = row.get("paid") if sold else None
    listed = " or ".join(currency_parts(parts) for parts in row["prices"])
    if paid:
        value = f"Paid {currency_parts(paid)}"
    elif listed:
        value = f"Listed at {listed} · paid price unavailable" if sold else listed
    else:
        value = "Paid price unavailable" if sold else "Make an offer"
    if row["quantity"] > 1:
        if row["price_unit"] == "each" and listed and not paid:
            value += f" each · {row['quantity']} items"
        else:
            value += f" · {row['quantity']} items"
    date = row.get("sold_at" if sold else "listed_at")
    if date:
        value += f" · {date.split('T', 1)[0]}"
    modifiers = row.get("lines", []) + row.get("others", [])
    return value + ("\n" + " · ".join(modifiers) if modifiers else "")


def market_price(market):
    if market["nearest"]:
        return "Stata.gg found only nearby comparables. See the companion."
    summary, unit = market.get("summary"), market.get("unit")
    if summary and unit:
        return f"Median sale {summary['median']:g} {currency_name(unit)} · {summary['n']} sales"
    for row in market["sales"]:
        if row.get("paid"):
            value = currency_parts(row["paid"])
            if row["quantity"] > 1:
                value += f" for {row['quantity']} items"
            return f"Recent sale {value}"
    for row in market["asks"]:
        if row["prices"]:
            value = currency_parts(row["prices"][0])
            if row["quantity"] > 1:
                value += " each" if row["price_unit"] == "each" else f" for {row['quantity']} items"
            return f"Asking price {value}"
    return "No firm Stata.gg price for this item."


class Companion:
    def __init__(self, cli, overlay_seconds=6):
        self.cli = cli
        self.overlay_seconds = overlay_seconds
        self.child = None
        self.mode = None
        self.stopping = None
        self.closing = False
        self.got_result = False
        self.price_item = None
        self.market_item = None
        self.currency_id = None
        self.market_results = None
        self.listing_preview = None
        self.draft_process = None
        self.draft_review = None
        self.draft_url = None
        self.lookup_generation = 0
        self.lookup_process = None
        self.auto_price_generation = None
        self.lookup_blocked_until = {}
        self.display = Gdk.Display.get_default()
        self.capture_monitor = None
        self.overlay = None
        self.overlay_outputs = []
        self.overlay_closed_at = float("-inf")
        try:
            self.overlay = Overlay()
        except RuntimeError as error:
            self.overlay_unavailable = str(error)

        self.window = Gtk.Window(title="Stata.gg Companion")
        self.window.set_default_size(540, 630)
        self.window.set_size_request(360, 320)
        self.window.connect("delete-event", self.close)
        self.window.connect("destroy", lambda *_: Gtk.main_quit())
        header = Gtk.HeaderBar(title="Stata.gg Companion", show_close_button=True)
        self.window.set_titlebar(header)

        body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16, margin=20)
        self.window.add(body)
        toolbar = Gtk.Box(spacing=8)
        body.pack_start(toolbar, False, False, 0)
        self.source = Gtk.ComboBoxText()
        self.source.append("monitor", "Monitor")
        self.source.append("window", "Game window")
        self.source.set_active_id("monitor")
        self.source.get_accessible().set_name("Capture source")
        toolbar.pack_start(self.source, False, False, 0)
        self.start_button = button("_Start sharing", self.start)
        self.start_button.get_style_context().add_class("suggested-action")
        if self.overlay is None:
            self.start_button.set_tooltip_text(self.overlay_unavailable)
        toolbar.pack_start(self.start_button, False, False, 0)
        self.stop_button = button("S_top", self.stop)
        toolbar.pack_start(self.stop_button, False, False, 0)
        self.file_button = button("_Open PNG", self.open_file)
        header.pack_start(self.file_button)

        self.status = label("Open a Diablo screenshot or start sharing to use your COSMIC shortcut.", "status")
        body.pack_start(self.status, False, False, 0)
        body.pack_start(Gtk.Separator(), False, False, 0)
        if self.overlay is not None:
            overlay_controls = Gtk.Box(spacing=8)
            self.overlay_output = Gtk.ComboBoxText()
            self.overlay_output.get_accessible().set_name("Overlay display")
            self.refresh_overlay_outputs()
            self.overlay_output.connect("changed", lambda *_: self.dismiss_overlay())
            overlay_controls.pack_start(self.overlay_output, True, True, 0)
            self.overlay_corner = Gtk.ComboBoxText()
            for key, title in (
                ("top-right", "Top right"), ("top-left", "Top left"),
                ("bottom-right", "Bottom right"), ("bottom-left", "Bottom left"),
            ):
                self.overlay_corner.append(key, title)
            self.overlay_corner.set_active_id("top-right")
            self.overlay_corner.get_accessible().set_name("Overlay corner")
            self.overlay_corner.connect("changed", lambda *_: self.dismiss_overlay())
            overlay_controls.pack_start(self.overlay_corner, False, False, 0)
            self.hide_overlay_button = button("_Hide overlay", lambda *_: self.dismiss_overlay())
            self.hide_overlay_button.set_sensitive(False)
            overlay_controls.pack_start(self.hide_overlay_button, False, False, 0)
            body.pack_start(overlay_controls, False, False, 0)
            self.display.connect("monitor-added", self.outputs_changed)
        self.display.connect("monitor-removed", self.monitor_removed)

        self.price_controls = Gtk.Box(spacing=8)
        self.economy = Gtk.ComboBoxText()
        self.economy.append("none", "Select RotW realm")
        for key, (name, _, _) in ECONOMIES.items():
            self.economy.append(key, name)
        self.economy.set_active_id("none")
        self.economy.get_accessible().set_name("Pricing realm")
        self.economy.connect("changed", self.realm_changed)
        self.price_controls.pack_start(self.economy, False, False, 0)
        self.lookup_button = button("_Check price", self.lookup)
        self.price_controls.pack_start(self.lookup_button, False, False, 0)
        self.listing_button = button("_Preview listing", self.preview_listing)
        self.price_controls.pack_end(self.listing_button, False, False, 0)
        body.pack_start(self.price_controls, False, False, 0)
        self.price_status = label("", "status")
        if self.overlay is not None:
            self.auto_price = Gtk.CheckButton(label="Auto-check overlay price")
            self.auto_price.set_tooltip_text(
                "Send recognized pricing details to Stata.gg when you capture a supported item "
                "with the overlay enabled. Choose a realm first."
            )
            self.auto_price.connect("toggled", self.auto_price_changed)
            body.pack_start(self.auto_price, False, False, 0)
        body.pack_start(self.price_status, False, False, 0)
        self.draft_status = label("", "status")
        self.draft_status.set_no_show_all(True)
        body.pack_start(self.draft_status, False, False, 0)
        draft_actions = Gtk.Box(spacing=8)
        self.open_draft_button = button("_Open on Stata.gg", self.open_draft)
        self.resolve_button = button("_Clear draft status…", self.resolve_draft)
        for action in (self.open_draft_button, self.resolve_button):
            action.set_no_show_all(True)
            draft_actions.pack_start(action, False, False, 0)
        body.pack_start(draft_actions, False, False, 0)

        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        body.pack_start(scroll, True, True, 0)
        self.result = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin_bottom=12)
        scroll.add(self.result)
        self.message("No item captured")
        self.controls()

    def controls(self):
        idle = self.child is None and not self.closing
        for widget in (self.start_button, self.file_button, self.source):
            widget.set_sensitive(idle)
        self.stop_button.set_sensitive(not idle and self.mode == "live" and not self.stopping)

    def clear(self):
        for child in self.result.get_children():
            child.destroy()

    def message(self, title):
        self.listing_preview = None
        self.price_item = None
        self.market_item = None
        self.currency_id = None
        self.realm_changed()
        self.clear()
        self.result.pack_start(label(title, "heading"), False, False, 0)
        self.result.show_all()

    def start(self, *_):
        self.launch(
            "live",
            [
                sys.executable, "-B", str(SCRIPTS / "capture-portal.py"), "listen",
                "--events", "--prepare-capture", "--listing-preview",
                "--source", self.source.get_active_id(),
                "--cli", str(self.cli),
            ],
            "Select the game display in the desktop source picker.",
        )

    def open_file(self, *_):
        picker = Gtk.FileChooserNative.new(
            "Open a Diablo screenshot", self.window, Gtk.FileChooserAction.OPEN, "Open", "Cancel"
        )
        png = Gtk.FileFilter()
        png.set_name("PNG screenshots")
        png.add_mime_type("image/png")
        picker.add_filter(png)
        if picker.run() == Gtk.ResponseType.ACCEPT:
            self.analyze_file(Path(picker.get_filename()))
        picker.destroy()

    def analyze_file(self, path):
        self.launch(
            "file", [str(self.cli), "analyze", str(path), "--listing-preview"],
            "Reading screenshot…",
        )

    def launch(self, mode, argv, status):
        if self.child is not None or self.closing:
            return
        self.message("Waiting for an item" if mode == "live" else "Reading screenshot")
        if not self.cli.is_file():
            self.status.set_text("Build the analyzer with cargo build --locked -p stata-cli, then try again.")
            return
        self.mode = mode
        self.got_result = False
        self.stopping = None
        self.status.set_text(status)
        try:
            self.child = Child(argv, self.receive, self.finished, control=mode == "live")
        except GLib.Error as error:
            self.mode = None
            self.status.set_text(error.message)
        self.controls()

    def receive(self, line):
        if self.stopping or self.closing:
            return
        try:
            result = json.loads(line)
            event = result.get("event")
            if event == "armed":
                self.capture_monitor = self.find_capture_monitor(result.get("position"))
                self.status.set_text("Sharing is active. Hover over an item and press your COSMIC shortcut.")
            elif event == "capturing":
                self.dismiss_overlay()
                cleared = time.monotonic() - self.overlay_closed_at < 0.25
                self.child.capture_ready(result["capture"], cleared)
                self.status.set_text("Reading the current frame…")
                self.message("Reading item")
            elif event == "capture_error":
                self.status.set_text(result["message"])
                self.message("Capture failed")
            else:
                self.render(result.get("analysis", result))
        except (GLib.Error, ValueError, KeyError, TypeError, AttributeError):
            self.status.set_text("The analyzer returned an invalid response.")
            self.message("Capture failed")

    def render(self, analysis):
        item = analysis["item"]
        if item is None:
            outcomes = {
                "no_tooltip": "No tooltip found",
                "non_item_label": "This tooltip is not an item",
                "unreadable_text": "Tooltip text could not be read",
            }
            self.message(outcomes[analysis["outcome"]])
            if analysis["lines"]:
                self.result.pack_start(label("\n".join(analysis["lines"]), "modifier"), False, False, 0)
        else:
            self.message(item["name"])
            metadata = [item["rarity"], item["base_item"], item["base_tier"]]
            self.result.pack_start(label(" · ".join(part for part in metadata if part), "status"), False, False, 0)
            facts = (
                ("Required level", item["required_level"]),
                ("Defense", item["defense"]),
                ("Damage", item["damage"]),
            )
            for name, value in facts:
                if value is not None:
                    self.result.pack_start(label(f"{name} {value}"), False, False, 0)
            for key, name in (("defense_roll", "Defense roll"), ("base_defense", "Base defense roll")):
                if (roll := item.get(key)) is not None:
                    self.result.pack_start(
                        label(f"{name} {roll['value']} · {roll['min']}–{roll['max']}", "roll"),
                        False, False, 0,
                    )

            modifiers = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin_top=10)
            self.result.pack_start(modifiers, False, False, 0)
            rolls = item["rolls"]
            for index, stat in enumerate(item["stats"]):
                row = Gtk.Box(spacing=12)
                row.pack_start(label(stat, "modifier"), True, True, 0)
                if index < len(rolls) and (roll := rolls[index]) is not None:
                    row.pack_end(label(f"{roll['min']}–{roll['max']}", "roll"), False, False, 0)
                modifiers.pack_start(row, False, False, 0)

        self.price_item = analysis.get("price_item")
        self.market_item = analysis.get("market_item")
        self.currency_id = analysis.get("currency_id")
        self.listing_preview = analysis.get("listing_preview") or analysis.get("listing_preview_error")
        self.realm_changed()
        self.got_result = True
        status = "Sharing is active. Press your shortcut to capture again." if self.mode == "live" else "Screenshot analyzed locally."
        self.status.set_text(status)
        self.result.show_all()
        self.show_overlay(item)

    def refresh_overlay_outputs(self):
        self.overlay_outputs = self.overlay.monitors()
        self.overlay_output.remove_all()
        self.overlay_output.append("off", "Overlay off")
        for index, monitor in enumerate(self.overlay_outputs):
            self.overlay_output.append(str(index), monitor_label(monitor))
        self.overlay_output.set_active_id("off")

    def outputs_changed(self, *_):
        self.dismiss_overlay()
        self.refresh_overlay_outputs()

    def find_capture_monitor(self, position):
        if position is None or self.source.get_active_id() != "monitor":
            return None
        matches = []
        for index in range(self.display.get_n_monitors()):
            monitor = self.display.get_monitor(index)
            geometry = monitor.get_geometry()
            if position == [geometry.x, geometry.y]:
                matches.append(monitor)
        return matches[0] if len(matches) == 1 else None

    def monitor_removed(self, display, monitor):
        if self.overlay is not None:
            self.outputs_changed(display, monitor)
        if (
            self.mode == "live"
            and self.source.get_active_id() == "monitor"
            and (self.capture_monitor is None or self.capture_monitor == monitor)
        ):
            # If the portal omitted the origin or mirrored outputs share it, the
            # companion cannot tell whether the removed monitor was the source.
            self.stop(status="Display disconnected. Start sharing to pick a display again.")

    def overlay_closed(self):
        self.auto_price_generation = None
        self.overlay_closed_at = time.monotonic()
        self.hide_overlay_button.set_sensitive(False)

    def dismiss_overlay(self):
        if self.overlay is not None:
            self.overlay.dismiss()

    def show_overlay(self, item):
        if self.overlay is None or self.mode != "live" or item is None:
            return
        output = self.overlay_output.get_active_id()
        if output in (None, "off"):
            return
        try:
            self.overlay.show(
                self.overlay_outputs[int(output)], self.overlay_corner.get_active_id(),
                item, self.overlay_seconds, self.overlay_closed,
                check_price=self.lookup, publish=self.preview_listing,
            )
            self.hide_overlay_button.set_sensitive(True)
            self.update_actions()
            self.prepare_overlay_price()
        except (IndexError, GLib.Error, RuntimeError):
            self.overlay_output.set_active_id("off")
            self.status.set_text("Overlay unavailable. The item is shown in the companion.")

    def realm_changed(self, *_):
        self.clear_market()
        self.auto_price_generation = None
        self.lookup_generation += 1
        self.price_status.set_text("")
        self.update_actions()
        self.prepare_overlay_price()

    def preview_listing(self, source=None):
        draft = self.listing_preview
        if draft is None or self.draft_process is not None or self.closing:
            return
        if isinstance(draft, str):
            self.price_status.set_text(f"Listing preview unavailable. {draft}")
            return
        try:
            loader = GdkPixbuf.PixbufLoader.new_with_type("png")
            loader.write(base64.b64decode(draft["preview_png"], validate=True))
            loader.close()
            pixbuf = loader.get_pixbuf()
            scale = min(1, 480 / pixbuf.get_width(), 440 / pixbuf.get_height())
            if scale < 1:
                pixbuf = pixbuf.scale_simple(
                    max(1, int(scale * pixbuf.get_width())),
                    max(1, int(scale * pixbuf.get_height())),
                    GdkPixbuf.InterpType.BILINEAR,
                )

            if source is not None and self.overlay is not None and source is self.overlay.listing_button:
                self.dismiss_overlay()
                self.window.present()
            dialog = Gtk.Dialog(title="Publish on Stata.gg", transient_for=self.window, modal=True)
            dialog.add_button("_Close", Gtk.ResponseType.CLOSE)
            send = dialog.add_button("_Send draft", Gtk.ResponseType.ACCEPT)
            send.get_style_context().add_class("suggested-action")
            dialog.set_default_response(Gtk.ResponseType.CLOSE)
            selected_realm = self.economy.get_active_id()
            send.set_sensitive(selected_realm in ECONOMIES and self.draft_process is None)
            body = dialog.get_content_area()
            body.set_spacing(12)
            body.set_border_width(16)
            body.add(label(draft["parse"]["name"], "heading"))
            realm = ECONOMIES.get(selected_realm)
            body.add(label(realm[0] if realm else "Select a realm in the companion before sending.", "status"))
            body.add(Gtk.Image.new_from_pixbuf(pixbuf))
            body.add(label(f"Tooltip crop · {draft['width']} × {draft['height']} px", "status"))
            body.add(label(
                "Send draft uploads this crop and the recognized item to Stata.gg. "
                "Confirm the listing separately on the site.", "status"
            ))
            dialog.show_all()
            response = dialog.run()
            dialog.destroy()
            if response == Gtk.ResponseType.ACCEPT:
                if draft is not self.listing_preview or selected_realm != self.economy.get_active_id():
                    self.show_draft_status("The selected item or realm changed. Open the preview again.")
                else:
                    self.send_draft(draft, selected_realm)
        except (GLib.Error, ValueError, KeyError, TypeError):
            self.price_status.set_text("Listing preview could not be opened.")

    def show_draft_status(self, message, *, review=None, url=None):
        self.draft_status.set_text(message)
        self.draft_status.show()
        self.draft_review = review
        self.draft_url = url
        self.open_draft_button.set_visible(url is not None)
        self.resolve_button.set_visible(review is not None)

    def send_draft(self, draft, realm):
        if realm not in ECONOMIES or self.draft_process is not None or self.closing:
            return
        _, mode, ladder = ECONOMIES[realm]
        identity = {
            "parse": draft["parse"],
            "economy": {"mode": mode, "ladder": ladder, "game": "rotw"},
        }
        payload = {**identity, "lines": draft["lines"], "crop_webp": draft["crop_webp"]}
        self.run_draft_command("draft", payload, identity)

    def run_draft_command(self, command, payload, identity):
        if self.draft_process is not None or self.closing:
            return
        try:
            self.draft_process = Gio.Subprocess.new(
                [sys.executable, "-B", str(SCRIPTS / "stata-account.py"), command],
                Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE,
            )
        except GLib.Error as error:
            self.show_draft_status(error.message, review=identity if command == "resolve-draft" else None)
            return
        self.update_actions()
        self.show_draft_status("Sending draft…" if command == "draft" else "Clearing draft status…")
        self.draft_process.communicate_utf8_async(
            json.dumps(payload), None, self.draft_finished, (command, identity)
        )

    def draft_finished(self, process, result, context):
        self.draft_process = None
        if self.closing:
            return
        self.update_actions()
        command, identity = context
        try:
            _, output, errors = process.communicate_utf8_finish(result)
            if not process.get_successful():
                detail = errors.strip()
                if command == "draft":
                    detail = detail or "Draft delivery could not be confirmed. Check Stata.gg before sending again."
                self.show_draft_status(detail or "Draft status could not be cleared.", review=identity)
                return
            reply = json.loads(output)
            status = reply["status"]
            if status == "accepted":
                target = urlsplit(reply.get("confirm_url") or "")
                url = reply["confirm_url"] if target.scheme == "https" and target.netloc == "stata.gg" else "https://stata.gg"
                self.show_draft_status(
                    "Draft received. Open Stata.gg to review and confirm the listing.",
                    review=identity, url=url,
                )
            elif status in {"uncertain", "already_uncertain", "already_accepted"}:
                text = (
                    "This item already has a sent draft. Review it on Stata.gg."
                    if status == "already_accepted"
                    else "Draft delivery is uncertain. Check Stata.gg before sending again."
                )
                self.show_draft_status(text, review=identity, url="https://stata.gg")
            elif status == "throttled":
                self.show_draft_status(
                    f"Stata.gg rate limited draft submission. Try again in {reply['retry_after']} seconds."
                )
            elif status == "rejected":
                code = reply["http_status"]
                self.show_draft_status(f"Stata.gg refused the draft (HTTP {code}).")
            elif status == "signed_out":
                self.show_draft_status(f"Pair first with {pairing_command()}.")
            elif status == "resolved":
                self.show_draft_status("Draft status cleared. Open the preview if you want to send a new draft.")
            else:
                raise ValueError("unexpected draft status")
        except (GLib.Error, ValueError, KeyError, TypeError):
            self.show_draft_status(
                "Draft status could not be confirmed. Check Stata.gg before sending again.",
                review=identity, url="https://stata.gg",
            )

    def open_draft(self, *_):
        if self.draft_url:
            try:
                Gtk.show_uri_on_window(self.window, self.draft_url, Gdk.CURRENT_TIME)
            except GLib.Error:
                self.draft_status.set_text("The browser did not open. Visit stata.gg to review drafts.")

    def resolve_draft(self, *_):
        identity = self.draft_review
        if identity is None or self.draft_process is not None:
            return
        dialog = Gtk.MessageDialog(
            transient_for=self.window, modal=True, message_type=Gtk.MessageType.QUESTION,
            buttons=Gtk.ButtonsType.CANCEL, text="Clear this item’s draft status?"
        )
        dialog.format_secondary_text(
            "Check your drafts and listings on Stata.gg first. Clearing local status lets you "
            "send a new draft and could create a duplicate if an earlier draft exists."
        )
        dialog.add_button("I checked · _Clear status", Gtk.ResponseType.ACCEPT)
        dialog.set_default_response(Gtk.ResponseType.CANCEL)
        response = dialog.run()
        dialog.destroy()
        if response == Gtk.ResponseType.ACCEPT and identity is self.draft_review:
            self.run_draft_command("resolve-draft", identity, identity)

    def lookup_command(self):
        if self.price_item is not None:
            return "quote"
        if self.currency_id:
            return "currency"
        if self.market_item is not None:
            return "market"
        return None

    def update_actions(self):
        command = self.lookup_command()
        self.lookup_button.set_label({
            "market": "Search _market",
            "currency": "Check currency _value",
        }.get(command, "_Check price"))
        realm_selected = self.economy.get_active_id() in ECONOMIES
        can_price = command is not None and realm_selected and self.lookup_process is None and not self.closing
        can_preview = self.listing_preview is not None and self.draft_process is None and not self.closing
        self.lookup_button.set_sensitive(can_price)
        self.listing_button.set_sensitive(can_preview)
        if self.overlay is not None:
            self.overlay.set_actions(
                price=can_price,
                publish=can_preview and isinstance(self.listing_preview, dict) and realm_selected,
            )

    def set_overlay_price(self, text, *, timeout=None):
        if self.overlay is not None:
            self.overlay.set_price(text, timeout=timeout)

    def auto_price_changed(self, _button):
        self.auto_price_generation = None
        self.prepare_overlay_price()

    def prepare_overlay_price(self):
        if self.overlay is None or self.overlay.window is None:
            return
        if self.economy.get_active_id() not in ECONOMIES:
            self.set_overlay_price("Choose a realm in the companion to price or publish.")
        elif self.lookup_command() is None:
            self.set_overlay_price("Stata.gg pricing unavailable for this item.")
        elif self.auto_price.get_active():
            self.auto_price_generation = self.lookup_generation
            self.try_auto_price()
        else:
            realm, _, _ = ECONOMIES[self.economy.get_active_id()]
            self.set_overlay_price(f"Stata.gg · RotW {realm}")

    def try_auto_price(self):
        if self.auto_price_generation != self.lookup_generation or self.closing:
            return
        if self.lookup_process is not None:
            self.set_overlay_price("Waiting to check price…", timeout=max(self.overlay_seconds, 12))
            return
        self.auto_price_generation = None
        self.lookup(automatic=True)

    def lookup(self, *_, automatic=False, command=None):
        realm = self.economy.get_active_id()
        command = command or self.lookup_command()
        if command is None or realm not in ECONOMIES or self.lookup_process is not None:
            return
        remaining = self.lookup_blocked_until.get(command, 0) - time.monotonic()
        if remaining > 0:
            text = f"Rate limited. Try again in {int(remaining) + 1} seconds."
            self.price_status.set_text(text)
            self.set_overlay_price(text)
            return
        _, mode, ladder = ECONOMIES[realm]
        request = {"economy": {"mode": mode, "ladder": ladder, "game": "rotw"}}
        if command == "currency":
            request["currency_id"] = self.currency_id
        else:
            request["item"] = self.price_item if command == "quote" else self.market_item
        self.clear_market()
        try:
            self.lookup_process = Gio.Subprocess.new(
                [sys.executable, "-B", str(SCRIPTS / "stata-account.py"), command],
                Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE,
            )
        except GLib.Error as error:
            self.price_status.set_text(error.message)
            self.set_overlay_price("Price lookup failed")
            return
        self.price_status.set_text({
            "quote": "Checking price with Stata.gg…",
            "market": "Searching the Stata.gg market…",
            "currency": "Checking currency value with Stata.gg…",
        }[command])
        self.set_overlay_price(
            "Searching the Stata.gg market…" if command == "market" else "Checking Stata.gg price…",
            timeout=max(self.overlay_seconds, 12),
        )
        self.update_actions()
        self.lookup_process.communicate_utf8_async(
            json.dumps(request), None, self.lookup_finished, (self.lookup_generation, command, automatic)
        )

    def lookup_finished(self, process, result, context):
        generation, command, automatic = context
        self.lookup_process = None
        if self.auto_price_generation == generation:
            self.auto_price_generation = None
        if self.closing:
            return
        self.update_actions()
        show_price = not automatic or self.auto_price.get_active()
        try:
            _, output, errors = process.communicate_utf8_finish(result)
            if not process.get_successful():
                if generation == self.lookup_generation:
                    self.price_status.set_text(errors.strip() or "Stata.gg lookup failed.")
                    if show_price:
                        self.set_overlay_price("Price lookup failed", timeout=self.overlay_seconds)
                return
            quote = json.loads(output)
            status = quote["status"]
            if status == "throttled":
                delay = max(1, quote["retry_after"])
                self.lookup_blocked_until[command] = time.monotonic() + delay
            if generation != self.lookup_generation:
                return
            if status in {"priced", "currency"}:
                basis = quote.get("basis")
                detail = f" · {basis}" if basis and basis != "current" else ""
                as_of = quote.get("as_of")
                if as_of:
                    detail += f" · {as_of}"
                if status == "currency":
                    text = f"Currency value {quote['ber']:g} Ber{detail}"
                else:
                    text = f"Stata.gg estimate {quote['count']:g} {quote['rune']}{detail}"
            elif status == "market":
                text = self.render_market(quote["market"])
            elif status == "no_estimate" and self.market_item is not None and show_price:
                self.lookup(automatic=automatic, command="market")
                return
            elif status == "throttled":
                text = f"Rate limited. Try again in {delay} seconds."
            else:
                text = {
                    "signed_out": f"Pair first with {pairing_command()}.",
                    "unauthorized": "Pairing expired or was revoked. Sign out, then pair again.",
                    "no_currency_value": "Stata.gg has no currency value for this item and realm.",
                    "no_estimate": "Stata.gg has no rune estimate for this item.",
                    "refused": "Stata.gg declined this price request.",
                    "no_matches": "Stata.gg returned no market matches for this item and realm.",
                    "unavailable": "Stata.gg is unavailable. Local recognition is active.",
                }.get(status, "Stata.gg lookup failed.")
            self.price_status.set_text(text)
            if show_price:
                short = {
                    "signed_out": "Pair Stata.gg in the companion",
                    "unauthorized": "Stata.gg pairing expired",
                    "no_estimate": "No rune estimate",
                    "no_currency_value": "No currency value",
                    "no_matches": "No matching listings or sales on Stata.gg",
                    "unavailable": "Stata.gg unavailable",
                }.get(status, text)
                if status == "market":
                    short = market_price(quote["market"])
                self.set_overlay_price(short, timeout=self.overlay_seconds)
        except (GLib.Error, ValueError, KeyError, TypeError):
            if generation == self.lookup_generation:
                self.price_status.set_text("Stata.gg lookup returned an invalid response.")
                if show_price:
                    self.set_overlay_price("Price lookup failed", timeout=self.overlay_seconds)
        finally:
            self.try_auto_price()

    def clear_market(self):
        if self.market_results is not None:
            self.market_results.destroy()
            self.market_results = None

    def render_market(self, market):
        self.clear_market()
        asks, sales = market["asks"], market["sales"]
        kind = "Nearest comparable items" if market["nearest"] else "Market matches"
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=9, margin_bottom=10)
        matched = (market.get("matched") or {}).get("text")
        if matched:
            content.pack_start(label(matched, "status"), False, False, 0)
        for title, rows, sold in (("Asking prices", asks, False), ("Recent sales", sales, True)):
            if not rows:
                continue
            heading = label(title, "status")
            content.pack_start(heading, False, False, 0)
            for row in rows:
                text = market_row(row, sold)
                content.pack_start(label(text, "modifier"), False, False, 0)
        summary = market.get("summary")
        if summary and market.get("unit") and not market["nearest"]:
            median = f"Median {summary['median']:g} {currency_name(market['unit'])} · {summary['n']} sales"
            content.pack_start(label(median, "status"), False, False, 0)
        self.result.pack_start(content, False, False, 0)
        self.result.reorder_child(content, 2)
        self.market_results = content
        content.show_all()
        return f"{kind} · {len(asks)} asking · {len(sales)} sold"

    def stop(self, *_, status="Sharing stopped."):
        self.dismiss_overlay()
        if self.child is not None and not self.stopping:
            self.stopping = status
            self.status.set_text("Stopping capture…")
            self.controls()
            self.child.stop()

    def finished(self, success, error):
        self.dismiss_overlay()
        mode = self.mode
        self.child = None
        self.mode = None
        self.capture_monitor = None
        if self.closing:
            self.window.destroy()
            return
        if self.stopping:
            self.status.set_text(self.stopping)
            self.message("No item captured")
        elif not success or (mode == "file" and not self.got_result):
            self.status.set_text(error or "The analyzer exited without a result.")
            self.message("Analysis unavailable" if mode == "file" else "Screen sharing ended")
        elif mode == "live":
            self.status.set_text("Sharing stopped.")
        self.stopping = None
        self.controls()

    def close(self, *_):
        self.closing = True
        self.dismiss_overlay()
        if self.lookup_process is not None:
            self.lookup_process.send_signal(signal.SIGINT)
        if self.draft_process is not None:
            self.draft_process.send_signal(signal.SIGINT)
        if self.child is None:
            self.window.destroy()
        else:
            self.stop()
        return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("png", nargs="?", type=Path)
    parser.add_argument("--cli", type=Path, default=DEFAULT_CLI)
    parser.add_argument("--overlay-seconds", type=int, default=6)
    options = parser.parse_args()
    if not 1 <= options.overlay_seconds <= 60:
        parser.error("--overlay-seconds must be 1–60")
    started, _ = Gtk.init_check()
    if not started:
        parser.exit(1, "companion: open this command in your graphical desktop session\n")
    provider = Gtk.CssProvider()
    provider.load_from_data(STYLE.encode())
    Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    companion = Companion(options.cli.resolve(), options.overlay_seconds)
    companion.window.show_all()
    if options.png is not None:
        companion.analyze_file(options.png.resolve())
    for interrupt in (signal.SIGINT, signal.SIGTERM):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, interrupt, companion.close)
    Gtk.main()


if __name__ == "__main__":
    main()
