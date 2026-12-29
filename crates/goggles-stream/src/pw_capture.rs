//! Frames from PipeWire on Linux: DMA-BUF with explicit sync, or shared memory when the desktop offers no
//! DMA-BUF. Everything runs on the caller's thread, inside `pump`; only the newest frame is kept.
use crate::clock::now_100ns;
use crate::gl::{ARGB8888, FrameFormat, Rect, XRGB8888};
use pipewire as pw;
use pw::spa;
use pw::stream::{Stream, StreamFlags, StreamListener, StreamRc, StreamState};
use spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use spa::sys as spa_sys;
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};
use std::cell::RefCell;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd};
use std::rc::Rc;
use std::time::{Duration, Instant};

// PipeWire 1.2's explicit sync, written out: the AppImage is built on Ubuntu 24.04, whose headers are 1.0.
const META_SYNC_TIMELINE: u32 = 9; // SPA_META_SyncTimeline
const BUFFERS_META_TYPE: u32 = 7; // SPA_PARAM_BUFFERS_metaType
const UNSCHEDULED_RELEASE: u32 = 1; // SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE

/// spa_meta_sync_timeline
#[repr(C)]
struct SyncTimeline {
    flags: u32,
    padding: u32,
    acquire_point: u64,
    release_point: u64,
}

/// Whether a buffer carries a picture: GNOME also sends empty ones (OBS skips the same two kinds).
pub fn usable(chunk_size: u32, chunk_flags: i32) -> bool {
    chunk_size != 0 && chunk_flags & spa_sys::SPA_CHUNK_FLAG_CORRUPTED as i32 == 0
}

/// The part of a w x h buffer to show. GNOME sends a window in a buffer the size of its monitor and says
/// where it is (`crop`); some buffers say 0x0, and then the `last` good crop stays. Always inside the buffer.
pub fn crop_rect(w: u32, h: u32, crop: Option<(i32, i32, u32, u32)>, last: Option<Rect>) -> Rect {
    let whole = Rect { x: 0, y: 0, w, h };
    let inside = |x: i64, y: i64, cw: u32, ch: u32| {
        let (x0, y0) = (x.clamp(0, w as i64), y.clamp(0, h as i64));
        let (x1, y1) = ((x + cw as i64).clamp(x0, w as i64), (y + ch as i64).clamp(y0, h as i64));
        let r = Rect { x: x0 as u32, y: y0 as u32, w: (x1 - x0) as u32, h: (y1 - y0) as u32 };
        (r.w > 0 && r.h > 0).then_some(r)
    };
    let Some((x, y, cw, ch)) = crop else { return whole };
    inside(x as i64, y as i64, cw, ch).or_else(|| last.and_then(|l| inside(l.x as i64, l.y as i64, l.w, l.h))).unwrap_or(whole)
}

pub enum FrameData<'a> {
    DmaBuf { fd: RawFd, offset: u32, stride: u32 },
    Shm { bytes: &'a [u8], stride: u32 },
}

pub struct Frame<'a> {
    pub format: FrameFormat,
    pub crop: Rect,
    pub data: FrameData<'a>,
}

// ---------------------------------------------------------------- explicit sync (DRM syncobj, on the CPU)

/// A render node, for its syncobj calls. Any GPU's will do: syncobjs are the kernel's, not the driver's.
struct Drm(std::fs::File);

impl AsFd for Drm {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Drm {}
impl drm::control::Device for Drm {}

impl Drm {
    fn open() -> Result<Drm, String> {
        let open = |n| std::fs::OpenOptions::new().read(true).write(true).open(format!("/dev/dri/renderD{n}"));
        (128..144).find_map(|n| open(n).ok()).map(Drm).ok_or("can't open the GPU (/dev/dri/renderD128)".into())
    }

    fn with<T>(&self, fd: RawFd, f: impl FnOnce(drm::control::syncobj::Handle) -> std::io::Result<T>) -> Result<T, String> {
        use drm::control::Device;
        let handle = self.fd_to_syncobj(unsafe { BorrowedFd::borrow_raw(fd) }, false).map_err(|e| format!("frame sync: {e}"))?;
        let r = f(handle);
        let _ = self.destroy_syncobj(handle);
        r.map_err(|e| format!("frame sync: {e}"))
    }

    /// Waits up to 100 ms for the desktop to finish drawing.
    fn wait(&self, fd: RawFd, point: u64) -> Result<(), String> {
        use drm::control::Device;
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        let until = now.tv_sec * 1_000_000_000 + now.tv_nsec + 100_000_000; // the kernel wants an absolute time
        self.with(fd, |h| self.syncobj_timeline_wait(&[h], &[point], until, true, true, false)).map(|_| ())
    }

    fn signal(&self, fd: RawFd, point: u64) -> Result<(), String> {
        use drm::control::Device;
        self.with(fd, |h| self.syncobj_timeline_signal(&[h], &[point]))
    }
}

// ---------------------------------------------------------------- PipeWire buffers

/// A buffer that is ours until `release`.
#[derive(Clone, Copy, PartialEq)]
struct Buffer(*mut pw::sys::pw_buffer);

impl Buffer {
    fn spa(&self) -> &spa_sys::spa_buffer {
        unsafe { &*(*self.0).buffer }
    }

    fn datas(&self) -> &[spa_sys::spa_data] {
        let b = self.spa();
        if b.n_datas == 0 { &[] } else { unsafe { std::slice::from_raw_parts(b.datas, b.n_datas as usize) } }
    }

    fn meta<T>(&self, kind: u32) -> Option<*mut T> {
        let b = self.spa();
        let metas = if b.n_metas == 0 { &[] } else { unsafe { std::slice::from_raw_parts(b.metas, b.n_metas as usize) } };
        metas.iter().find(|m| m.type_ == kind && m.size as usize >= size_of::<T>() && !m.data.is_null()).map(|m| m.data as *mut T)
    }

    /// The sync points, with the fds of their syncobjs: the last two datas, acquire then release.
    fn sync(&self) -> Option<(*mut SyncTimeline, RawFd, RawFd)> {
        let meta = self.meta(META_SYNC_TIMELINE)?;
        match self.datas() {
            [_, .., acquire, release] => Some((meta, acquire.fd as RawFd, release.fd as RawFd)),
            _ => None,
        }
    }

    fn crop(&self) -> Option<(i32, i32, u32, u32)> {
        let r = unsafe { (*self.meta::<spa_sys::spa_meta_region>(spa_sys::SPA_META_VideoCrop)?).region };
        Some((r.position.x, r.position.y, r.size.width, r.size.height))
    }

    fn usable(&self) -> bool {
        self.datas().first().and_then(|d| unsafe { d.chunk.as_ref() }).is_some_and(|c| usable(c.size, c.flags))
    }

    /// Waits until the desktop finished drawing into it.
    fn acquire(&self, drm: &Drm) -> Result<(), String> {
        match self.sync() {
            Some((m, fd, _)) if unsafe { (*m).acquire_point } != 0 => drm.wait(fd, unsafe { (*m).acquire_point }),
            _ => Ok(()),
        }
    }

    /// We are done with it: says so on its release point, then gives it back.
    fn release(self, stream: &Stream, drm: &Drm) {
        if let Some((m, _, fd)) = self.sync() {
            let m = unsafe { &mut *m };
            if m.release_point != 0 {
                m.flags &= !UNSCHEDULED_RELEASE; // we signal it ourselves
                if let Err(e) = drm.signal(fd, m.release_point) {
                    out!("{e}");
                }
            }
        }
        unsafe { stream.queue_raw_buffer(self.0) };
    }

    fn frame(&self, format: FrameFormat, crop: Rect) -> Result<Frame<'_>, String> {
        let d = self.datas().first().ok_or("a captured frame has no data")?;
        let chunk = unsafe { d.chunk.as_ref() }.ok_or("a captured frame has no data")?;
        let stride = u32::try_from(chunk.stride).map_err(|_| "a captured frame is upside down")?;
        let data = if d.type_ == spa_sys::SPA_DATA_DmaBuf {
            FrameData::DmaBuf { fd: d.fd as RawFd, offset: chunk.offset, stride }
        } else if d.data.is_null() {
            return Err(format!("can't read a captured frame (buffer type {})", d.type_));
        } else {
            let start = chunk.offset.min(d.maxsize);
            let len = chunk.size.min(d.maxsize - start);
            FrameData::Shm { bytes: unsafe { std::slice::from_raw_parts((d.data as *const u8).add(start as usize), len as usize) }, stride }
        };
        Ok(Frame { format, crop, data })
    }
}

// ---------------------------------------------------------------- what we ask PipeWire for

fn pod(v: Value) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &v).expect("a pod in memory").0.into_inner()
}

fn prop(key: u32, value: Value) -> Property {
    Property { key, flags: PropertyFlags::empty(), value }
}

/// BGRx or BGRA of any size: DMA-BUF in one of `modifiers`, or shared memory.
fn enum_format(modifiers: Option<&[u64]>) -> Vec<u8> {
    use spa::param::format::{FormatProperties as F, MediaSubtype, MediaType};
    use spa::param::video::VideoFormat;
    let (bgrx, bgra) = (Id(VideoFormat::BGRx.as_raw()), Id(VideoFormat::BGRA.as_raw()));
    let format = ChoiceEnum::Enum { default: bgrx, alternatives: vec![bgrx, bgra] };
    let size = |width, height| Rectangle { width, height };
    let sizes = ChoiceEnum::Range { default: size(1920, 1080), min: size(1, 1), max: size(8192, 8192) };
    let rate = |num| Fraction { num, denom: 1 };
    let rates = ChoiceEnum::Range { default: rate(0), min: rate(0), max: rate(1000) };
    let mut properties = vec![
        prop(F::MediaType.as_raw(), Value::Id(Id(MediaType::Video.as_raw()))),
        prop(F::MediaSubtype.as_raw(), Value::Id(Id(MediaSubtype::Raw.as_raw()))),
        prop(F::VideoFormat.as_raw(), Value::Choice(ChoiceValue::Id(Choice(ChoiceFlags::empty(), format)))),
        prop(F::VideoSize.as_raw(), Value::Choice(ChoiceValue::Rectangle(Choice(ChoiceFlags::empty(), sizes)))),
        prop(F::VideoFramerate.as_raw(), Value::Choice(ChoiceValue::Fraction(Choice(ChoiceFlags::empty(), rates)))),
    ];
    if let Some(m) = modifiers {
        let layouts = ChoiceEnum::Enum { default: m[0] as i64, alternatives: m.iter().map(|&x| x as i64).collect() };
        properties.push(Property {
            key: F::VideoModifier.as_raw(),
            flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
            value: Value::Choice(ChoiceValue::Long(Choice(ChoiceFlags::empty(), layouts))),
        });
    }
    let (type_, id) = (SpaTypes::ObjectParamFormat.as_raw(), spa::param::ParamType::EnumFormat.as_raw());
    pod(Value::Object(Object { type_, id, properties }))
}

/// The answer to a format: DMA-BUF with sync points, else DMA-BUF without; or shared memory. Always with
/// the window's place in the buffer.
fn buffer_params(dmabuf: bool) -> Vec<Vec<u8>> {
    let buffers = |blocks: i32, types: i32, sync: bool| {
        let count = ChoiceEnum::Range { default: 4, min: 2, max: 16 };
        let kinds = ChoiceEnum::Flags { default: types, flags: vec![types] };
        let mut properties = vec![
            prop(spa_sys::SPA_PARAM_BUFFERS_buffers, Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), count)))),
            prop(spa_sys::SPA_PARAM_BUFFERS_blocks, Value::Int(blocks)),
            prop(spa_sys::SPA_PARAM_BUFFERS_dataType, Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), kinds)))),
        ];
        if sync {
            properties.push(Property {
                key: BUFFERS_META_TYPE,
                flags: PropertyFlags::MANDATORY,
                value: Value::Int(1 << META_SYNC_TIMELINE),
            });
        }
        let (type_, id) = (SpaTypes::ObjectParamBuffers.as_raw(), spa::param::ParamType::Buffers.as_raw());
        pod(Value::Object(Object { type_, id, properties }))
    };
    let meta = |kind: u32, size: usize| {
        let properties = vec![prop(spa_sys::SPA_PARAM_META_type, Value::Id(Id(kind))), prop(spa_sys::SPA_PARAM_META_size, Value::Int(size as i32))];
        let (type_, id) = (SpaTypes::ObjectParamMeta.as_raw(), spa::param::ParamType::Meta.as_raw());
        pod(Value::Object(Object { type_, id, properties }))
    };
    let crop = meta(spa_sys::SPA_META_VideoCrop, size_of::<spa_sys::spa_meta_region>());
    if !dmabuf {
        return vec![buffers(1, (1 << spa_sys::SPA_DATA_MemFd) | (1 << spa_sys::SPA_DATA_MemPtr), false), crop];
    }
    let dma = 1 << spa_sys::SPA_DATA_DmaBuf;
    let sync = meta(META_SYNC_TIMELINE, size_of::<SyncTimeline>());
    vec![buffers(3, dma, true), buffers(1, dma, false), sync, crop]
}

// ---------------------------------------------------------------- the stream

/// The newest frame, waiting to be picked up, with the format it was made in.
struct Held {
    buffer: Buffer,
    format: FrameFormat,
    crop: Rect,
    arrived_100ns: i64,
}

#[derive(Default)]
struct State {
    format: Option<FrameFormat>,
    crop: Option<Rect>,
    newest: Option<Held>,
    streamed: bool,
    /// It ended before the first picture: an error.
    failed: Option<String>,
    /// It ended after streaming: the window closed, or sharing was stopped.
    gone: Option<String>,
}

fn properties() -> pw::properties::PropertiesBox {
    pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
        // when the source goes away, end with an error: the session manager would keep the stream waiting,
        // or link it to a camera
        "node.dont-fallback" => "true",
    }
}

pub struct Capture {
    _listener: StreamListener<()>, // before the stream it listens to
    stream: StreamRc,
    main_loop: pw::main_loop::MainLoopRc,
    drm: Rc<Drm>,
    state: Rc<RefCell<State>>,
}

impl Capture {
    /// Connects to the portal's stream. With no `modifiers` only shared memory is asked for.
    pub fn start(fd: OwnedFd, node: u32, modifiers: &[u64]) -> Result<Capture, String> {
        let failed = |e: pw::Error| format!("can't get the picture from PipeWire: {e}");
        let drm = Rc::new(Drm::open()?);
        let state = Rc::new(RefCell::new(State::default()));
        pw::init();
        let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(failed)?;
        let context = pw::context::ContextRc::new(&main_loop, None).map_err(failed)?;
        let core = context.connect_fd_rc(fd, None).map_err(failed)?;
        let stream = StreamRc::new(core, "goggles-stream", properties()).map_err(failed)?;

        // no callback may hold the state while it calls into PipeWire, which can call back at once
        let (on_state, on_format, on_frame, on_remove) = (state.clone(), state.clone(), state.clone(), state.clone());
        let frame_drm = drm.clone();
        let listener = stream
            .add_local_listener_with_user_data(())
            .state_changed(move |_, _, _, new| {
                let mut s = on_state.borrow_mut();
                let why = match &new {
                    StreamState::Streaming => return s.streamed = true,
                    StreamState::Error(e) => e.clone(),
                    StreamState::Unconnected => "disconnected".into(),
                    _ => return,
                };
                let end = if s.streamed { &mut s.gone } else { &mut s.failed };
                end.get_or_insert(why); // the first reason is the real one
            })
            .param_changed(move |stream, _, id, param| {
                let Some(param) = param.filter(|_| id == spa::param::ParamType::Format.as_raw()) else { return };
                let mut info = spa::param::video::VideoInfoRaw::default();
                if info.parse(param).is_err() {
                    return;
                }
                let dmabuf = info.flags().contains(spa::param::video::VideoFlags::MODIFIER);
                let fourcc = if info.format() == spa::param::video::VideoFormat::BGRA { ARGB8888 } else { XRGB8888 };
                let format = FrameFormat { w: info.size().width, h: info.size().height, fourcc, modifier: info.modifier() };
                out!("capture: {}x{} {}", format.w, format.h, if dmabuf { "on the GPU" } else { "through shared memory" });
                on_format.borrow_mut().format = Some(format);
                let bytes = buffer_params(dmabuf);
                let mut pods: Vec<&Pod> = bytes.iter().filter_map(|b| Pod::from_bytes(b)).collect();
                if let Err(e) = stream.update_params(&mut pods) {
                    on_format.borrow_mut().failed = Some(format!("can't get the picture from PipeWire: {e}"));
                }
            })
            .remove_buffer(move |_, _, b| {
                // a new size: the old buffers go, the waiting one included
                on_remove.borrow_mut().newest.take_if(|h| h.buffer == Buffer(b));
            })
            .process(move |stream, _| {
                loop {
                    let buffer = Buffer(unsafe { stream.dequeue_raw_buffer() });
                    if buffer.0.is_null() {
                        break;
                    }
                    let mut s = on_frame.borrow_mut();
                    // the older frame goes back at once; so does a buffer without a picture
                    let back = match s.format {
                        Some(format) if buffer.usable() => {
                            let crop = crop_rect(format.w, format.h, buffer.crop(), s.crop);
                            s.crop = Some(crop);
                            s.newest.replace(Held { buffer, format, crop, arrived_100ns: now_100ns() }).map(|old| old.buffer)
                        }
                        _ => Some(buffer),
                    };
                    drop(s);
                    if let Some(b) = back {
                        let _ = b.acquire(&frame_drm);
                        b.release(stream, &frame_drm);
                    }
                }
            })
            .register()
            .map_err(failed)?;

        let mut formats = vec![enum_format(None)];
        if !modifiers.is_empty() {
            formats.insert(0, enum_format(Some(modifiers)));
        }
        let mut pods: Vec<&Pod> = formats.iter().filter_map(|b| Pod::from_bytes(b)).collect();
        let flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS;
        stream.connect(spa::utils::Direction::Input, Some(node), flags, &mut pods).map_err(failed)?;
        Ok(Capture { _listener: listener, stream, main_loop, drm, state })
    }

    /// One turn of PipeWire's loop: up to `timeout` (whole milliseconds) for something to happen.
    fn pump(&mut self, timeout: Duration) {
        self.main_loop.loop_().iterate(pw::loop_::Timeout::Finite(timeout));
    }

    /// Takes in frames for `time`, keeping the newest: a frame is stamped, and an older one goes back to
    /// the desktop, when it comes and not when somebody asks.
    pub fn idle(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if left < Duration::from_millis(1) {
                return std::thread::sleep(left);
            }
            self.pump(left);
        }
    }

    /// Waits up to `timeout` for a frame, or the end of the stream.
    pub fn wait(&mut self, timeout: Duration) {
        let end = Instant::now() + timeout;
        while {
            let s = self.state.borrow();
            s.newest.is_none() && s.failed.is_none() && s.gone.is_none()
        } {
            let Some(left) = end.checked_duration_since(Instant::now()) else { return };
            self.pump(left.max(Duration::from_millis(1)));
        }
    }

    /// Hands the newest frame to `f` once the desktop has finished drawing it, then gives it back.
    /// Its arrival time on `clock::now_100ns`, or None if there is nothing new.
    pub fn with_newest(&mut self, f: impl FnOnce(&Frame) -> Result<(), String>) -> Result<Option<i64>, String> {
        self.pump(Duration::ZERO);
        let held = {
            let mut s = self.state.borrow_mut();
            if let Some(e) = &s.failed {
                return Err(e.clone());
            }
            s.newest.take()
        };
        let Some(held) = held else { return Ok(None) };
        let done = held.buffer.acquire(&self.drm).and_then(|()| f(&held.buffer.frame(held.format, held.crop)?));
        held.buffer.release(&self.stream, &self.drm);
        done.map(|()| Some(held.arrived_100ns))
    }

    /// Why the stream ended, once it has: it doesn't come back.
    pub fn gone(&self) -> Option<String> {
        self.state.borrow().gone.clone()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let held = self.state.borrow_mut().newest.take();
        if let Some(h) = held {
            let _ = h.buffer.acquire(&self.drm);
            h.buffer.release(&self.stream, &self.drm);
        }
        let _ = self.stream.disconnect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_window_ends_the_stream_instead_of_waiting_for_another_source() {
        // without this the session manager only pauses the stream, or links it to a camera (measured 2026-12-29)
        pw::init();
        assert_eq!(properties().get("node.dont-fallback"), Some("true"));
    }

    #[test]
    fn empty_and_corrupted_buffers_are_skipped() {
        // GNOME sends buffers with no new picture; importing one shows an older frame (NOTES 2026-12-06)
        assert!(usable(8_294_400, 0));
        assert!(!usable(0, 0));
        assert!(!usable(8_294_400, spa_sys::SPA_CHUNK_FLAG_CORRUPTED as i32));
    }

    #[test]
    fn crop_follows_the_window_and_ignores_empty_ones() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        assert_eq!(crop_rect(3440, 1440, None, None), r(0, 0, 3440, 1440), "monitor casts: the whole buffer");
        let calc = crop_rect(3440, 1440, Some((0, 0, 410, 666)), None);
        assert_eq!(calc, r(0, 0, 410, 666));
        assert_eq!(crop_rect(3440, 1440, Some((0, 0, 0, 0)), Some(calc)), calc, "0x0: keep the last one");
        assert_eq!(crop_rect(1920, 1080, Some((100, 50, 4000, 4000)), None), r(100, 50, 1820, 1030), "clamped inside the buffer");
        assert_eq!(crop_rect(1920, 1080, Some((0, 0, 0, 0)), Some(r(0, 0, 3000, 1400))), r(0, 0, 1920, 1080), "a last crop from a bigger monitor is clamped too");
        assert_eq!(crop_rect(1920, 1080, Some((-10, -20, 110, 220)), None), r(0, 0, 100, 200), "partly off the top left");
        assert_eq!(crop_rect(1920, 1080, Some((0, 0, 0, 0)), Some(r(2000, 0, 100, 100))), r(0, 0, 1920, 1080), "a last crop outside the new buffer");
        assert_eq!(crop_rect(1920, 1080, Some((5000, 0, 100, 100)), Some(calc)), calc, "a crop outside the buffer is an empty one");
    }
}
