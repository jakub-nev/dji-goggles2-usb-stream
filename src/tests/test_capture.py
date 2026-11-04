"""The encoder pipeline survives a display change: GNOME ends a monitor screen cast whenever that
monitor's size or position changes (mutter 50.1 meta-screen-cast-monitor-stream.c, update_monitor
and on_monitors_changed), so the capture has to be opened again."""
import time
import unittest

from common.h264 import app_layout, is_idr_au
from pc_sender.encode import pipeline_description

from tests.test_encode import have_element

# The test pattern, failing after 5 source frames the way pipewiresrc fails when the cast ends.
ENDING = pipeline_description('gst:videotestsrc is-live=true pattern=ball ! identity error-after=5',
                              14, 2400, 210, encoder='openh264')
WORKING = pipeline_description('test', 14, 2400, 210, encoder='openh264')


def pull_for(cap, seconds):
    """[(restarts so far, access unit)] for everything the capture gives within seconds."""
    out, end = [], time.monotonic() + seconds
    while time.monotonic() < end:
        got = cap.pull(0.1)
        if got:
            out.append((cap.restarts, app_layout(got[0])))
    return out


@unittest.skipUnless(have_element('openh264enc'), 'needs openh264enc')
class CaptureTests(unittest.TestCase):
    def test_reopens_when_the_cast_ends_because_the_display_changed(self):
        from pc_sender.capture import Capture
        layout = ['3440x1440']
        descriptions = iter([ENDING, WORKING])
        cap = Capture(lambda: next(descriptions), lambda: layout[0])
        self.addCleanup(cap.stop)
        layout[0] = '1920x1080'                     # the owner changes the resolution
        got = pull_for(cap, 3)
        self.assertEqual(cap.restarts, 1)
        after = [au for restarts, au in got if restarts == 1]
        self.assertGreater(len(after), 20)          # 14 fps from the new pipeline
        self.assertTrue(is_idr_au(after[0]))        # the goggles' decoder restarts cleanly

    def test_raises_when_the_cast_ends_with_the_display_unchanged(self):
        # GNOME's "stop sharing" ends the cast too; that one must stay stopped
        from pc_sender.capture import Capture
        cap = Capture(lambda: ENDING, lambda: '3440x1440')
        self.addCleanup(cap.stop)
        with self.assertRaises(RuntimeError):
            pull_for(cap, 3)
        self.assertEqual(cap.restarts, 0)

    def test_raises_when_the_display_layout_is_unknown(self):
        # not GNOME: no way to tell a display change from a stopped share
        from pc_sender.capture import Capture
        cap = Capture(lambda: ENDING, lambda: None)
        self.addCleanup(cap.stop)
        with self.assertRaises(RuntimeError):
            pull_for(cap, 3)
        self.assertEqual(cap.restarts, 0)


if __name__ == '__main__':
    unittest.main()
