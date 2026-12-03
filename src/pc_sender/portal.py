"""Screen capture permission through the desktop's ScreenCast portal (GNOME on Wayland).

open_screencast() asks the portal for one monitor (or one window), with the cursor drawn in, and
returns a PipeWire fd and node id for pipewiresrc. The first time, GNOME shows a "Share" dialog;
the portal's restore token is saved so later runs don't ask again. Calling it again closes the
previous cast first (GNOME ends a cast when the shared monitor changes size: pc_sender.capture).

display_layout() reads the monitors' modes and positions from GNOME (None elsewhere), so a cast
ended by a display change can be told from one stopped with GNOME's "stop sharing".
"""
import os
from pathlib import Path

import gi

gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib  # noqa: E402

BUS_NAME = 'org.freedesktop.portal.Desktop'
OBJ_PATH = '/org/freedesktop/portal/desktop'
IFACE = 'org.freedesktop.portal.ScreenCast'
TOKEN_PATH = Path.home() / '.config/goggles-bridge/screencast-token'
MONITOR, WINDOW, CURSOR_EMBEDDED, PERSIST_UNTIL_REVOKED = 1, 2, 2, 2
# window casts don't freeze on fullscreen apps: mutter records them on the window's own damage


class _Portal:
    def __init__(self):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        self.sender = self.bus.get_unique_name()[1:].replace('.', '_')
        self.count = 0

    def request(self, method: str, sig: str, values: tuple, options: dict) -> dict:
        """Call a portal method that answers through a Request object; return its results."""
        self.count += 1
        token = f'goggles_{os.getpid()}_{self.count}'
        path = f'{OBJ_PATH}/request/{self.sender}/{token}'
        loop, out = GLib.MainLoop(), {}

        def on_response(_conn, _sender, _path, _iface, _signal, params):
            out['code'], out['results'] = params.unpack()
            loop.quit()

        sub = self.bus.signal_subscribe(BUS_NAME, 'org.freedesktop.portal.Request', 'Response', path, None,
                                        Gio.DBusSignalFlags.NONE, on_response)
        try:
            opts = {**options, 'handle_token': GLib.Variant('s', token)}
            self.bus.call_sync(BUS_NAME, OBJ_PATH, IFACE, method, GLib.Variant(f'({sig}a{{sv}})', (*values, opts)),
                               None, Gio.DBusCallFlags.NONE, -1, None)
            loop.run()
        finally:
            self.bus.signal_unsubscribe(sub)
        if out['code'] == 1:
            raise RuntimeError('screen sharing was cancelled')
        if out['code'] != 0:
            raise RuntimeError(f'the ScreenCast portal refused {method} (code {out["code"]})')
        return out['results']


_portal = None   # keeps the D-Bus session (and so the screencast) alive for the process
_session = _fd = None


def _close_previous():
    global _session, _fd
    if _session:
        try:
            _portal.bus.call_sync(BUS_NAME, _session, 'org.freedesktop.portal.Session', 'Close', None, None,
                                  Gio.DBusCallFlags.NONE, 2000, None)
        except GLib.Error:
            pass   # GNOME closed it already
    if _fd is not None:
        os.close(_fd)
    _session = _fd = None


def open_screencast(token_path: Path = TOKEN_PATH, types: int = MONITOR) -> tuple[int, int]:
    global _portal, _session, _fd
    _close_previous()
    if _portal is None:
        _portal = _Portal()
    p = _portal
    session = p.request('CreateSession', '', (), {'session_handle_token': GLib.Variant('s', f'goggles_{p.count}')}
                        )['session_handle']
    _session = session
    select = {'types': GLib.Variant('u', types), 'multiple': GLib.Variant('b', False),
              'cursor_mode': GLib.Variant('u', CURSOR_EMBEDDED),
              'persist_mode': GLib.Variant('u', PERSIST_UNTIL_REVOKED)}
    if token_path.exists():
        select['restore_token'] = GLib.Variant('s', token_path.read_text().strip())
    p.request('SelectSources', 'o', (session,), select)
    started = p.request('Start', 'os', (session, ''), {})
    if started.get('restore_token'):
        token_path.parent.mkdir(parents=True, exist_ok=True)
        token_path.write_text(started['restore_token'])
        token_path.chmod(0o600)
    node_id = started['streams'][0][0]
    result, fds = p.bus.call_with_unix_fd_list_sync(
        BUS_NAME, OBJ_PATH, IFACE, 'OpenPipeWireRemote', GLib.Variant('(oa{sv})', (session, {})),
        GLib.VariantType('(h)'), Gio.DBusCallFlags.NONE, -1, None, None)
    _fd = fds.get(result.unpack()[0])
    return _fd, node_id


def display_layout():
    """Each monitor's current mode and each logical monitor's position, scale and rotation, from
    GNOME's DisplayConfig; None if that can't be read."""
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        state = bus.call_sync('org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
                              'org.gnome.Mutter.DisplayConfig', 'GetCurrentState', None, None,
                              Gio.DBusCallFlags.NONE, 2000, None)
    except GLib.Error:
        return None
    _serial, monitors, logical, _props = state.unpack()
    modes = tuple(sorted((spec[0], tuple(m[0] for m in ms if m[6].get('is-current'))) for spec, ms, _ in monitors))
    places = tuple(sorted((x, y, scale, transform, tuple(m[0] for m in ms))
                          for x, y, scale, transform, _primary, ms, _ in logical))
    return modes, places
