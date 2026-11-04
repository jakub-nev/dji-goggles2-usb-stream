"""The encoder pipeline, opened again when the screen cast ends because the display changed.

GNOME ends a monitor screen cast whenever that monitor's size or position changes (mutter 50.1,
src/backends/meta-screen-cast-monitor-stream.c: update_monitor, on_monitors_changed); pipewiresrc
then fails with "not-negotiated". GNOME's "stop sharing" ends it the same way, so the display
layout tells the two apart: changed since the cast opened -> open a new one (the portal's restore
token means no dialog); unchanged or unknown -> the error stands and the sender stops, as asked.
"""
from collections.abc import Callable

from .encode import Encoder


class Capture:
    def __init__(self, open_description: Callable[[], str], display_layout: Callable[[], object]):
        """open_description: opens the source and returns the pipeline; display_layout: a value
        that changes with the monitors' modes and positions, or None if it can't be read."""
        self.open_description, self.display_layout = open_description, display_layout
        self.restarts = 0
        self.encoder = None
        self._open()

    def _open(self):
        self.layout = self.display_layout()
        self.encoder = Encoder(self.open_description())
        self.encoder.start()

    def pull(self, timeout_s: float) -> tuple[bytes, int] | None:
        """As Encoder.pull; None while a new cast opens. A new cast starts with an IDR."""
        try:
            return self.encoder.pull(timeout_s)
        except RuntimeError:
            layout = self.display_layout()
            if layout is None or layout == self.layout:
                raise
        self.encoder.stop()
        self.restarts += 1
        self._open()
        return None

    def force_idr(self) -> None:
        self.encoder.force_idr()

    def stop(self) -> None:
        if self.encoder:
            self.encoder.stop()
