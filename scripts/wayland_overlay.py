#!/usr/bin/python3
"""Show a timed item tooltip on a Wayland output."""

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
    background-color: rgba(15, 12, 12, 0.98);
    border: 1px solid #8e6d3e;
    box-shadow: inset 0 0 0 3px #2e221c;
    padding: 14px;
}
.overlay label { color: #e8dcc7; }
.overlay .title { color: #f1cf8b; font-family: serif; font-size: 22px; font-weight: bold; }
.overlay .title.set { color: #abdc82; }
.overlay .title.magic { color: #a5affb; }
.overlay .title.rare { color: #f2e475; }
.overlay .title.crafted { color: #f2a063; }
.overlay .meta { color: #cabb9e; }
.overlay .modifier { color: #aebaff; }
.overlay .roll { color: #cabb9e; font-size: 0.9em; }
.overlay .market { border-top: 1px solid #53402a; padding-top: 8px; }
.overlay .price { color: #f1cf8b; }
.overlay button {
    background-image: none;
    background-color: #27211e;
    border: 1px solid #705637;
    border-radius: 2px;
    color: #f0dfc4;
    text-shadow: none;
}
.overlay button.publish {
    background-image: linear-gradient(to bottom, #752b23, #431915);
    border-color: #a67c44;
}
.overlay button:hover { background-color: #453421; }
.overlay button.publish:hover { background-image: linear-gradient(to bottom, #923c30, #60231c); }
.overlay button:disabled { background-image: none; background-color: #211c1a; color: #978a76; }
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


def item_rows(item):
    metadata = " · ".join(item[key] for key in ("rarity", "base_item", "base_tier") if item.get(key))
    if metadata:
        yield metadata, "meta"
    for key, title in (
        ("required_level", "Required level"), ("defense", "Defense"), ("damage", "Damage"),
        ("speed", "Weapon speed"), ("max_sockets", "Maximum sockets"),
    ):
        if (value := item.get(key)) is not None:
            yield f"{title} {value}", None
    for key, title in (("defense_roll", "Defense roll"), ("base_defense", "Base defense roll")):
        if (roll := item.get(key)) is not None:
            yield f"{title} {roll['value']} ({roll['min']}–{roll['max']})", "roll"
    rolls = item.get("rolls", [])
    for index, stat in enumerate(item.get("stats", [])):
        yield stat, "modifier"
        if index < len(rolls) and (roll := rolls[index]) is not None:
            yield f"Roll range {roll['min']}–{roll['max']}", "roll"


def make_panel(layer, monitor, corner, item, cairo, *, check_price=None, publish=None):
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

    card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
    card.get_style_context().add_class("card")
    title = text_row(item["name"], "title")
    rarity = (item.get("rarity") or "").lower()
    if rarity in {"set", "magic", "rare", "crafted"}:
        title.get_style_context().add_class(rarity)
    card.add(title)

    details = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
    for value, css_class in item_rows(item):
        details.add(text_row(value, css_class))
    geometry = monitor.get_geometry()
    scroll = Gtk.ScrolledWindow()
    scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    scroll.set_min_content_width(min(340, max(180, geometry.width - 80)))
    scroll.set_max_content_height(min(350, max(80, geometry.height - 240)))
    scroll.set_propagate_natural_height(True)
    scroll.set_overlay_scrolling(False)
    scroll.add(details)
    card.add(scroll)

    market = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
    market.get_style_context().add_class("market")
    price = text_row("", "price")
    price.set_no_show_all(True)
    market.add(price)
    actions = Gtk.Box(spacing=8)
    price_button = listing_button = None
    if check_price is not None:
        price_button = Gtk.Button(label="Check price")
        price_button.connect("clicked", check_price)
        actions.pack_start(price_button, True, True, 0)
    if publish is not None:
        listing_button = Gtk.Button(label="Publish on Stata.gg")
        listing_button.get_style_context().add_class("publish")
        listing_button.set_tooltip_text("Review the captured item before sending a draft to your paired account.")
        listing_button.connect("clicked", publish)
        actions.pack_start(listing_button, True, True, 0)
    if actions.get_children():
        market.add(actions)
    card.add(market)
    window.add(card)

    def set_input_region(*_):
        if not window.get_mapped():
            return
        region = cairo.Region()
        if actions.get_children():
            for control in (price_button, listing_button, scroll.get_vscrollbar()):
                if control is None or not control.get_mapped() or not control.is_sensitive():
                    continue
                position = control.translate_coordinates(window, 0, 0)
                if position is not None:
                    region.union(cairo.RectangleInt(
                        *position, control.get_allocated_width(), control.get_allocated_height()
                    ))
        window.get_window().input_shape_combine_region(region, 0, 0)

    for control in (price_button, listing_button, scroll.get_vscrollbar()):
        if control is not None:
            control.connect("notify::sensitive", set_input_region)
            control.connect("map", set_input_region)
            control.connect("unmap", set_input_region)
    window.connect_after("map", set_input_region)
    window.connect_after("size-allocate", set_input_region)
    return window, price, price_button, listing_button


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
        self.cairo = cairo
        self.display = Gdk.Display.get_default()
        self.window = None
        self.price = None
        self.price_button = None
        self.listing_button = None
        self.monitor = None
        self.timer = None
        self.provider = Gtk.CssProvider()
        self.provider.load_from_data(CSS.encode())
        Gtk.StyleContext.add_provider_for_screen(
            Gdk.Screen.get_default(), self.provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )

    def monitors(self):
        return [self.display.get_monitor(i) for i in range(self.display.get_n_monitors())]

    def show(self, monitor, corner, item, duration, on_closed=None, *, check_price=None, publish=None):
        self.dismiss()
        if monitor not in self.monitors():
            raise RuntimeError("The selected overlay display is unavailable.")
        window, self.price, self.price_button, self.listing_button = make_panel(
            self.layer, monitor, corner, item, self.cairo, check_price=check_price, publish=publish
        )
        self.window = window
        self.monitor = monitor
        window.connect("destroy", self._closed, on_closed)
        window.show_all()
        self.timer = GLib.timeout_add(duration * 1000, self._timeout)

    def set_price(self, text, *, timeout=None):
        if self.price is None:
            return
        self.price.set_text(text)
        self.price.set_visible(bool(text))
        if timeout is not None and self.timer is not None:
            GLib.source_remove(self.timer)
            self.timer = GLib.timeout_add(timeout * 1000, self._timeout)

    def set_actions(self, *, price, publish):
        if self.price_button is not None:
            self.price_button.set_sensitive(price)
        if self.listing_button is not None:
            self.listing_button.set_sensitive(publish)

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
        self.price_button = None
        self.listing_button = None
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
