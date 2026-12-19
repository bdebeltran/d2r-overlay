import json
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import Mock

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
from companion import Companion


class CompanionMonitorTests(unittest.TestCase):
    def setUp(self):
        self.companion = Companion.__new__(Companion)
        self.companion.overlay = None
        self.companion.mode = "live"
        self.companion.stopping = None
        self.companion.closing = False
        self.companion.capture_monitor = None
        self.companion.source = Mock()
        self.companion.source.get_active_id.return_value = "monitor"
        self.companion.status = Mock()
        self.companion.controls = Mock()
        self.companion.message = Mock()
        self.companion.child = Mock()
        self.companion.display = Mock()
        self.game = Mock()
        self.game.get_geometry.return_value = SimpleNamespace(x=0, y=0)
        self.other = Mock()
        self.other.get_geometry.return_value = SimpleNamespace(x=1920, y=0)
        self.companion.display.get_n_monitors.return_value = 2
        self.companion.display.get_monitor.side_effect = [self.game, self.other]

    def test_selected_monitor_loss_stops_capture(self):
        app = self.companion
        app.receive(json.dumps({"event": "armed", "position": [0, 0]}))
        self.assertIs(app.capture_monitor, self.game)
        app.monitor_removed(app.display, self.other)
        app.child.stop.assert_not_called()
        app.monitor_removed(app.display, self.game)
        app.child.stop.assert_called_once()
        app.finished(False, "")
        app.status.set_text.assert_called_with("Display disconnected. Start sharing to pick a display again.")
        app.message.assert_called_once_with("No item captured")
        self.assertIsNone(app.capture_monitor)

    def test_removal_stops_unresolved_monitor_capture(self):
        app = self.companion
        app.receive(json.dumps({"event": "armed"}))
        app.monitor_removed(app.display, self.other)
        app.child.stop.assert_called_once()

    def test_monitor_removal_keeps_window_capture(self):
        app = self.companion
        app.source.get_active_id.return_value = "window"
        app.receive(json.dumps({"event": "armed", "position": [0, 0]}))
        app.monitor_removed(app.display, self.other)
        app.child.stop.assert_not_called()
