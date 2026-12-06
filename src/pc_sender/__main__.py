"""PC sender: the screen (or a test pattern) as DJI video packets to the goggles bridge.

Usage: cd src && python3 -m pc_sender --source {test,screen,window} [--encoder {openh264,nvenc}]
           [--bridge goggles-bridge.local | usb] [--port 5700] [--fps 14] [--kbps 2400] [--gop-seconds 15]

--bridge usb: the goggles straight on a USB-A to USB-C cable, no bridge board (pc_sender.usb_link);
defaults then become nvenc, 100 fps (the goggles' panel rate), 25000 kbit/s. For a smooth picture
use --source window on a 1920x1080 window, and restart after changing its size (work/NOTES.md 2026-12-03).
           [--timing-log PATH] [--seconds N]

Video only flows while the bridge reports the goggles session up. Each new session (and each
keyframe request from the bridge) restarts the packet counter and begins with an IDR. Frames the
link can't take right away are skipped, never queued (pc_sender.flow). A screen cast that GNOME
ends because the display changed is opened again (pc_sender.capture).
"""
import argparse
import time

from common.h264 import app_layout, is_idr_au
from common.link import PORT
from common.video import TIME_UNITS_PER_SECOND, VideoPacker, packet_counter

from .capture import Capture
from .encode import ENCODERS, pipeline_description
from .flow import FlowControl
from .link_client import LinkClient
from .usb_link import MAX_FRAME, UsbLink

DEFAULT_KBPS = 2400   # about the app's 0.3 MB/s; step one's value is set from the Task 5 link measurement
# 100 fps matches the goggles' 100 Hz panel; nvenc's one-frame VBV keeps frames near kbps/fps (31 KB), under
# MAX_FRAME. A 3440x1440 capture tops out near 87 fps: use --fps 60 there, or a 1920x1080 window.
USB_DEFAULTS = dict(encoder='nvenc', fps=100, kbps=25000)
BRIDGE_DEFAULTS = dict(encoder=ENCODERS[0], fps=14, kbps=DEFAULT_KBPS)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--source', choices=('test', 'screen', 'window'), default='test',
                    help='window: one app window (GNOME asks which); keeps updating when that app is fullscreen')
    ap.add_argument('--encoder', choices=ENCODERS,
                    help="openh264 matches the app's single reference frame; nvenc declares 3")
    ap.add_argument('--bridge', default='goggles-bridge.local', help="'usb': goggles on a USB-A to USB-C cable")
    ap.add_argument('--port', type=int, default=PORT)
    ap.add_argument('--fps', type=int)
    ap.add_argument('--kbps', type=int)
    ap.add_argument('--gop-seconds', type=float, default=15)
    ap.add_argument('--timing-log', help="write '<packet counter> <monotonic_ns>' per sent packet; with --bridge usb: "
                         "one line per frame and per message from the goggles")
    ap.add_argument('--save-h264', help='also write every frame sent over USB to this H.264 file')
    ap.add_argument('--seconds', type=float, help='stop after this long (default: run until Ctrl+C)')
    args = ap.parse_args()
    usb = args.bridge == 'usb'
    for k, v in (USB_DEFAULTS if usb else BRIDGE_DEFAULTS).items():
        if getattr(args, k) is None:
            setattr(args, k, v)

    gop = round(args.gop_seconds * args.fps)
    if args.source in ('screen', 'window'):
        from .portal import TOKEN_PATH, WINDOW, display_layout, open_screencast
        cast = (dict(types=WINDOW, token_path=TOKEN_PATH.with_name('screencast-token-window'))
                if args.source == 'window' else {})

        def describe():
            return pipeline_description(args.source, args.fps, args.kbps, gop, *open_screencast(**cast), args.encoder)
    else:
        def describe():
            return pipeline_description(args.source, args.fps, args.kbps, gop, encoder=args.encoder)

        def display_layout():
            return None
    enc = Capture(describe, display_layout)
    timing = open(args.timing_log, 'w', buffering=1) if args.timing_log else None
    link = UsbLink(trace=timing) if usb else LinkClient(args.bridge, args.port)
    saved = open(args.save_h264, 'wb') if args.save_h264 else None
    packer, flow = VideoPacker(), FlowControl()
    print(f'sending {args.source} ({args.encoder}) at {args.fps} fps, {args.kbps} kbit/s to {"the goggles over USB" if usb else f"{args.bridge}:{args.port}"} (Ctrl+C stops)',
          flush=True)

    t_start = last_stat = time.monotonic()
    was_ready, was_connected = False, False
    sent = sent_bytes = skipped = idr_requests = 0
    restarts = 0
    try:
        while args.seconds is None or time.monotonic() - t_start < args.seconds:
            now = time.monotonic()
            link.poll(now)
            if link.connected != was_connected:
                print('bridge connected' if link.connected else 'bridge disconnected, retrying', flush=True)
                was_connected = link.connected
            ready = bool(link.status and link.status.ready)
            if ready != was_ready:
                print('goggles session up: starting with an IDR' if ready else 'goggles session down', flush=True)
                if ready:
                    packer.reset()
                    if flow.reset(now):
                        enc.force_idr()
                        idr_requests += 1
                was_ready = ready
            if link.take_need_keyframe() and flow.reset(now):
                enc.force_idr()
                idr_requests += 1

            got = enc.pull(0.02)
            if enc.restarts != restarts:
                restarts = enc.restarts
                print('screen cast ended by a display change: opened a new one, waiting for its IDR', flush=True)
                if flow.reset(now):
                    enc.force_idr()
                    idr_requests += 1
            if got:
                au = app_layout(got[0])
                fits = not usb or len(au) <= MAX_FRAME     # oversize: skipped like a busy link, then an IDR
                send, want_idr = flow.decide(ready, is_idr_au(au), link.can_send() and fits, now)
                if usb and timing:
                    timing.write(f'{now:.3f} frame {len(au)} idr={int(is_idr_au(au))} sent={int(send)} fits={int(fits)}\n')
                if want_idr:
                    enc.force_idr()
                    idr_requests += 1
                if send:
                    # t: Unix time in ms, as the app sends it (work/PROTOCOL.md §9.5)
                    t = int(time.time() * TIME_UNITS_PER_SECOND)
                    sent += 1
                    if usb:
                        link.send_au(au, t)
                        if timing:
                            # SPIKE: PC delay as the Rust spike measures it, from pipewiresrc's buffer to USB done
                            delay = (enc.encoder.running_time_ns() - got[1]) / 1e6
                            timing.write(f'{time.monotonic():.4f} sent {len(au)} delay_ms={delay:.2f}\n')
                        sent_bytes += len(au)
                        if saved:
                            saved.write(au)
                    else:
                        packets = packer.pack(au, t)
                        link.send_frame(packets)
                        sent_bytes += sum(map(len, packets))
                        if timing:
                            stamp = time.monotonic_ns()
                            timing.writelines(f'{packet_counter(p)} {stamp}\n' for p in packets)
                elif ready:
                    skipped += 1

            if now - last_stat >= 1:
                s = link.status
                bridge = (f'bridge ready={int(s.ready)} queued={s.queued} usb {s.usb_video_bytes / 1e6:.1f} MB '
                          f'failed={s.usb_failed}' if s else 'bridge: no status')
                print(f'{sent / (now - last_stat):4.1f} fps sent, {sent_bytes / 1024 / (now - last_stat):5.0f} kB/s, '
                      f'skipped {skipped}, IDR requests {idr_requests} | {bridge}', flush=True)
                sent = sent_bytes = 0
                last_stat = now
    except KeyboardInterrupt:
        pass
    finally:
        enc.stop()
        link.close()
        if timing:
            timing.close()
        if saved:
            saved.close()


if __name__ == '__main__':
    main()
