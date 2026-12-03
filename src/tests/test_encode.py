"""The encoder pipelines (NVENC, OpenH264): settings, and a stream laid out like the app's."""
import shutil
import subprocess
import time
import unittest

from common.h264 import app_layout, is_idr_au, nal_type, parse_sps, split_nals


def have_element(name):
    return shutil.which('gst-inspect-1.0') and subprocess.run(
        ['gst-inspect-1.0', name], capture_output=True).returncode == 0


def have_nvenc():
    return have_element('nvh264enc')


class StreamChecks:
    """Checks every encoder must pass; ENCODER picks the pipeline."""
    ENCODER = 'nvenc'

    def collect(self, enc, seconds):
        aus, end = [], time.monotonic() + seconds
        while time.monotonic() < end:
            got = enc.pull(0.5)
            if got:
                aus.append(app_layout(got[0]))
        return aus

    def encode(self, seconds):
        from pc_sender.encode import Encoder, pipeline_description
        enc = Encoder(pipeline_description('test', 14, 2400, 210, encoder=self.ENCODER))
        enc.start()
        try:
            return self.collect(enc, seconds)
        finally:
            enc.stop()

    def test_encoded_stream_matches_app_layout(self):
        aus = self.encode(3)
        self.assertGreater(len(aus), 20)
        self.assertEqual([nal_type(n) for n in split_nals(aus[0])], [7, 8, 5])
        for au in aus[1:]:
            if not is_idr_au(au):
                self.assertEqual([nal_type(n) for n in split_nals(au)], [1])
        sps = parse_sps(split_nals(aus[0])[0])
        self.assertEqual((sps['profile_idc'], sps['level_idc'], sps['width'], sps['height']), (66, 40, 1920, 1080))

    def test_force_idr(self):
        from pc_sender.encode import Encoder, pipeline_description
        enc = Encoder(pipeline_description('test', 14, 2400, 210, encoder=self.ENCODER))
        enc.start()
        try:
            self.collect(enc, 1.5)              # past the first IDR
            enc.force_idr()
            aus = []
            while len(aus) < 4:
                got = enc.pull(1.0)
                self.assertIsNotNone(got)
                aus.append(got[0])
        finally:
            enc.stop()
        self.assertTrue(any(is_idr_au(au) for au in aus[:4]))


@unittest.skipUnless(have_element('openh264enc'), 'GStreamer OpenH264 (openh264enc) not installed')
class OpenH264Encoding(StreamChecks, unittest.TestCase):
    """The app's stream has one reference frame (SPS num_ref_frames 1); nvh264enc declares 3."""
    ENCODER = 'openh264'

    def test_description_selects_openh264(self):
        from pc_sender.encode import pipeline_description
        d = pipeline_description('test', 14, 2400, 210, encoder='openh264')
        for want in ('openh264enc', 'bitrate=2400000', 'gop-size=210', 'num-slices=1', 'config-interval=-1'):
            self.assertIn(want, d)
        self.assertNotIn('nvh264enc', d)

    def test_stream_has_one_reference_frame_like_the_app(self):
        sps = parse_sps(split_nals(self.encode(2)[0])[0])
        self.assertEqual((sps['num_ref_frames'], sps['pic_order_cnt_type']), (1, 2))


@unittest.skipUnless(have_nvenc(), 'GStreamer NVENC (nvh264enc) not installed')
class Encoding(StreamChecks, unittest.TestCase):
    def test_description_has_settings(self):
        from pc_sender.encode import pipeline_description
        d = pipeline_description('test', 14, 2400, 210)
        for want in ('bframes=0', 'gop-size=210', 'config-interval=-1', 'constrained-baseline', 'width=1920,height=1080'):
            self.assertIn(want, d)

    def test_big_screens_are_shrunk_first_on_several_threads(self):
        # one thread converting a 3440x1440 screen managed only 59 frames/s, so 60 fps capture stalled
        # and jumped (work/NOTES.md 2026-12-03); nvenc converts colour itself on the GPU
        from pc_sender.encode import pipeline_description
        d = pipeline_description('test', 60, 16000, 900)
        self.assertLess(d.index('videoscale n-threads='), d.index('videoconvert'))
        self.assertIn('format=BGRx,width=1920,height=1080', d)

    def test_screen_source_has_keepalive_and_videorate(self):
        from pc_sender.encode import pipeline_description
        for source in ('screen', 'window'):
            d = pipeline_description(source, 14, 2400, 210, pw_fd=3, pw_node=42)
            for want in ('pipewiresrc fd=3 path=42', 'keepalive-time=71', 'videorate', 'framerate=14/1'):
                self.assertIn(want, d)

    def test_non_16_9_source_is_letterboxed_to_1080p(self):
        from pc_sender.encode import Encoder, pipeline_description
        d = pipeline_description('gst:videotestsrc is-live=true ! video/x-raw,width=2560,height=1080', 14, 2400, 210)
        self.assertIn('add-borders=true', d)
        enc = Encoder(d)
        enc.start()
        try:
            aus = self.collect(enc, 2)
        finally:
            enc.stop()
        sps = parse_sps(split_nals(aus[0])[0])
        self.assertEqual((sps['width'], sps['height']), (1920, 1080))


if __name__ == '__main__':
    unittest.main()
