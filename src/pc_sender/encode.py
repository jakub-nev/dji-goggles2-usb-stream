"""GStreamer: source -> 1920x1080 at a fixed frame rate -> H.264 with the app's stream settings.

The app's stream (work/PROTOCOL.md §9.5a) is Baseline, level 4.0, 1920x1080, no B-frames, one
reference frame, one slice per frame, SPS+PPS before every IDR.
  openh264  matches that, including the single reference frame (CPU, one thread)
  nvenc     declares 3 reference frames and has no setting for it; it runs at its lowest-latency
            settings and CBR with about one frame of VBV buffer, so frames stay small and even
"""
import gi

gi.require_version('Gst', '1.0')
gi.require_version('GstVideo', '1.0')
from gi.repository import Gst, GstVideo  # noqa: E402

Gst.init(None)


ENCODERS = ('openh264', 'nvenc')


def pipeline_description(source: str, fps: int, kbps: int, gop_frames: int,
                         pw_fd: int | None = None, pw_node: int | None = None, encoder: str = 'nvenc') -> str:
    if source == 'test':
        src = 'videotestsrc is-live=true pattern=ball'
    elif source in ('screen', 'window'):
        # Shared memory: DMA-BUF imports read back all black on NVIDIA (GStreamer's pipewiresrc has no
        # explicit sync). Fullscreen apps freeze this stream unless GNOME's direct scanout is off (NOTES 2026-12-03).
        src = (f'pipewiresrc fd={pw_fd} path={pw_node} do-timestamp=true '
               f'keepalive-time={max(1, 1000 // fps)} always-copy=true')
    elif source.startswith('gst:'):
        src = source[4:]
    else:
        raise ValueError(f'unknown source {source!r}')
    if encoder == 'nvenc':
        enc = (f'nvh264enc preset=p1 tune=ultra-low-latency zerolatency=true bframes=0 rc-mode=cbr '
               f'bitrate={kbps} vbv-buffer-size={max(1, kbps // fps)} gop-size={gop_frames} '
               f'repeat-sequence-header=true aud=false rc-lookahead=0')
        fmt = 'format=BGRx,'              # the screen's own format: nvenc converts colour on the GPU
    elif encoder == 'openh264':
        enc = (f'openh264enc bitrate={kbps * 1000} rate-control=bitrate complexity=low gop-size={gop_frames} '
               f'slice-mode=n-slices num-slices=1 multi-thread=1 usage-type=screen enable-frame-skip=false')
        fmt = ''
    else:
        raise ValueError(f'unknown encoder {encoder!r}')
    # shrink first, on several threads: one thread converting a 3440x1440 screen managed only 59 frames/s
    return (f'{src} ! videorate ! video/x-raw,framerate={fps}/1 '
            f'! videoscale n-threads=8 add-borders=true ! videoconvert n-threads=8 '
            f'! video/x-raw,{fmt}width=1920,height=1080,pixel-aspect-ratio=1/1 '
            f'! {enc} '
            f'! video/x-h264,profile=constrained-baseline,stream-format=byte-stream,alignment=au '
            f'! h264parse config-interval=-1 '
            f'! appsink name=out sync=false max-buffers=2 drop=false')


class Encoder:
    def __init__(self, description: str):
        self.pipeline = Gst.parse_launch(description)
        self.sink = self.pipeline.get_by_name('out')
        self.bus = self.pipeline.get_bus()

    def start(self) -> None:
        self.pipeline.set_state(Gst.State.PLAYING)

    def stop(self) -> None:
        self.pipeline.set_state(Gst.State.NULL)

    def running_time_ns(self) -> int:
        """SPIKE (linux-spike branch): now on the pts clock (pipewiresrc do-timestamp), for the PC delay."""
        return self.pipeline.get_clock().get_time() - self.pipeline.get_base_time()

    def pull(self, timeout_s: float) -> tuple[bytes, int] | None:
        """(Annex-B access unit, pts in ns), or None if nothing came within timeout_s."""
        sample = self.sink.emit('try-pull-sample', int(timeout_s * Gst.SECOND))
        if sample is None:
            msg = self.bus.pop_filtered(Gst.MessageType.ERROR)
            if msg:
                err, dbg = msg.parse_error()
                raise RuntimeError(f'GStreamer: {err.message} ({dbg})')
            return None
        buf = sample.get_buffer()
        ok, info = buf.map(Gst.MapFlags.READ)
        try:
            return bytes(info.data), buf.pts
        finally:
            buf.unmap(info)

    def force_idr(self) -> None:
        self.sink.send_event(GstVideo.video_event_new_upstream_force_key_unit(Gst.CLOCK_TIME_NONE, True, 0))
