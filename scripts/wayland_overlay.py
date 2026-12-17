#!/usr/bin/python3
"""Show a timed, input-transparent item summary on a Wayland output."""

import argparse
import json
import signal
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk

CSS = """
window.overlay { background-color: transparent; }
.overlay .card {
    background-color: rgba(28, 23, 18, 0.92);
    border: 1px solid #a98956;
    border-radius: 8px;
    padding: 14px;
}
.overlay label { color: #eee5d6; }
.overlay .title { color: #f5cd88; font-family: serif; font-size: 21px; }
.overlay .meta { color: #c8b59a; }
.overlay .price { color: #f5cd88; font-weight: bold; }
"""

DEMO = {
    "name": "Spirit",
    "base_item": "Crystal Sword",
    "rarity": "Runeword",
    "stats": ["+2 to All Skills", "+35% Faster Cast Rate", "+107 to Mana"],
}


def item_from_input():
    message = json.load(sys.stdin)
    analysis = message.get("analysis", message)
    if analysis["outcome"] != "item":
        return None
    return analysis["item"]


def text_row(text, css_class=None):
    row = Gtk.Label(label=text, xalign=0)
    row.set_line_wrap(True)
    row.set_max_width_chars(36)
    if css_class:
        row.get_style_context().add_class(css_class)
    return row


def make_panel(layer, monitor, corner, item, input_region):
    window = Gtk.Window()
    window.get_style_context().add_class("overlay")
    window.set_decorated(False)
    window.set_accept_focus(False)
    window.set_focus_on_map(False)
    window.set_resizable(False)
    window.set_app_paintable(True)
    visual = window.get_screen().get_rgba_visual()
    if visual is not None:
        window.set_visual(visual)

    layer.init_for_window(window)
    layer.set_namespace(window, "gg.stata.overlay")
    layer.set_layer(window, layer.Layer.OVERLAY)
    layer.set_monitor(window, monitor)
    layer.set_keyboard_mode(window, layer.KeyboardMode.NONE)
    layer.set_exclusive_zone(window, 0)
    vertical, horizontal = corner.split("-")
    for edge in (getattr(layer.Edge, vertical.upper()), getattr(layer.Edge, horizontal.upper())):
        layer.set_anchor(window, edge, True)
        layer.set_margin(window, edge, 18)

    def set_input_region(widget):
        widget.get_window().input_shape_combine_region(input_region, 0, 0)

    window.connect_after("map", set_input_region)
    card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5)
    card.get_style_context().add_class("card")
    card.add(text_row(item["name"][:100], "title"))
    metadata = " · ".join(item[key] for key in ("rarity", "base_item") if item.get(key))
    if metadata:
        card.add(text_row(metadata[:120], "meta"))
    price = text_row("", "price")
    price.set_no_show_all(True)
    card.add(price)
    for modifier in item.get("stats", [])[:4]:
        card.add(text_row(modifier[:160]))
    window.add(card)
    return window, price


class Overlay:
    """One optional layer surface, with explicit lifetime and output."""

    def __init__(self):
        try:
            gi.require_version("GtkLayerShell", "0.1")
            gi.require_foreign("cairo")
            import cairo
            from gi.repository import GtkLayerShell
        except (ValueError, ImportError) as error:
            raise RuntimeError(
                "Install gir1.2-gtklayershell-0.1 and python3-gi-cairo to enable the overlay."
            ) from error
        if not GtkLayerShell.is_supported():
            raise RuntimeError("This desktop does not support layer-shell.")
        self.layer = GtkLayerShell
        self.region = cairo.Region()
        self.display = Gdk.Display.get_default()
        self.window = None
        self.price = None
        self.monitor = None
        self.timer = None
        self.provider = Gtk.CssProvider()
        self.provider.load_from_data(CSS.encode())
        Gtk.StyleContext.add_provider_for_screen(
            Gdk.Screen.get_default(), self.provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )

    def monitors(self):
        return [self.display.get_monitor(i) for i in range(self.display.get_n_monitors())]

    def show(self, monitor, corner, item, duration, on_closed=None):
        self.dismiss()
        if monitor not in self.monitors():
            raise RuntimeError("The selected overlay display is unavailable.")
        window, self.price = make_panel(self.layer, monitor, corner, item, self.region)
        self.window = window
        self.monitor = monitor
        window.connect("destroy", self._closed, on_closed)
        window.show_all()
        self.duration_ms = duration * 1000
        self.timer = GLib.timeout_add(self.duration_ms, self._timeout)

    def set_price(self, text, *, keep_visible=False):
        if self.price is None:
            return
        self.price.set_text(text[:160])
        self.price.set_visible(bool(text))
        if keep_visible and self.timer is not None:
            GLib.source_remove(self.timer)
            self.timer = GLib.timeout_add(self.duration_ms, self._timeout)

    def _timeout(self):
        self.timer = None
        self.dismiss()
        return GLib.SOURCE_REMOVE

    def _closed(self, _window, on_closed):
        if self.timer is not None:
            GLib.source_remove(self.timer)
            self.timer = None
        self.window = None
        self.price = None
        self.monitor = None
        if on_closed:
            on_closed()

    def dismiss(self):
        if self.window is None:
            return False
        self.window.destroy()
        # Wait for the compositor to process the unmap before capture can proceed.
        self.display.sync()
        return True


def monitor_label(monitor):
    geometry = monitor.get_geometry()
    return f"{monitor.get_model() or 'Display'} {geometry.width}x{geometry.height} at {geometry.x},{geometry.y}"


def run(args):
    if not Gtk.init_check()[0]:
        raise RuntimeError("Open the diagnostic from a Wayland desktop session.")
    overlay = Overlay()
    monitors = overlay.monitors()
    if args.list_outputs:
        for index, monitor in enumerate(monitors):
            print(f"{index}: {monitor_label(monitor)}")
        return
    if not 0 <= args.monitor < len(monitors):
        raise RuntimeError("Select a valid monitor index from --list-outputs.")
    monitor = monitors[args.monitor]
    item = DEMO if args.demo else item_from_input()
    if item is None:
        return

    def dismiss():
        if not overlay.dismiss():
            Gtk.main_quit()
        return GLib.SOURCE_REMOVE

    def on_monitor_removed(_display, removed):
        if removed == monitor:
            dismiss()

    def show():
        overlay.show(monitor, args.corner, item, args.duration, Gtk.main_quit)
        return GLib.SOURCE_REMOVE

    overlay.display.connect("monitor-removed", on_monitor_removed)
    for interrupt in (signal.SIGINT, signal.SIGTERM):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, interrupt, dismiss)
    GLib.timeout_add(args.delay * 1000, show)
    Gtk.main()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--demo", action="store_true", help="show a sample item without reading stdin")
    mode.add_argument("--list-outputs", action="store_true")
    parser.add_argument("--monitor", type=int, default=0)
    parser.add_argument("--corner", choices=("top-left", "top-right", "bottom-left", "bottom-right"), default="top-right")
    parser.add_argument("--duration", type=int, default=6)
    parser.add_argument("--delay", type=int, default=0, help="seconds before showing the panel")
    args = parser.parse_args()
    if not 1 <= args.duration <= 60 or not 0 <= args.delay <= 30:
        parser.error("duration must be 1–60 seconds and delay must be 0–30 seconds")
    if not (args.demo or args.list_outputs) and sys.stdin.isatty():
        parser.error("pipe analyzer JSON or choose --demo")
    try:
        run(args)
    except (GLib.Error, RuntimeError, ValueError, KeyError, TypeError, AttributeError) as error:
        parser.exit(1, f"wayland-overlay: {error}\n")


if __name__ == "__main__":
    main()
