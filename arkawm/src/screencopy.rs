//! Trusted ScreenCast portal backend, monitor sources only. Capture uses SHM even without a render node.
use crate::ArkaWm;
use smithay::{
    backend::renderer::gles::GlesRenderer,
    output::Output,
    reexports::{
        wayland_protocols::ext::{
            image_capture_source::v1::server::{
                ext_image_capture_source_v1 as source,
                ext_output_image_capture_source_manager_v1 as outputs,
            },
            image_copy_capture::v1::server::{
                ext_image_copy_capture_cursor_session_v1 as cursor,
                ext_image_copy_capture_frame_v1 as frame,
                ext_image_copy_capture_manager_v1 as manager,
                ext_image_copy_capture_session_v1 as session,
            },
        },
        wayland_server::{
            protocol::{wl_buffer::WlBuffer, wl_output, wl_shm::Format},
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{Clock, Monotonic, Physical, Size},
    wayland::shm::with_buffer_contents_mut,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::time::Duration;

type Manager = manager::ExtImageCopyCaptureManagerV1;
type Outputs = outputs::ExtOutputImageCaptureSourceManagerV1;
type Source = source::ExtImageCaptureSourceV1;
pub type Session = session::ExtImageCopyCaptureSessionV1;
type Frame = frame::ExtImageCopyCaptureFrameV1;
type Cursor = cursor::ExtImageCopyCaptureCursorSessionV1;
pub fn create_global(dh: &DisplayHandle) {
    dh.create_global::<ArkaWm, Manager, _>(1, ());
    dh.create_global::<ArkaWm, Outputs, _>(1, ());
}
macro_rules! trusted_global {
    ($ty:ty) => {
        impl GlobalDispatch<$ty, ()> for ArkaWm {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &Client,
                new: New<$ty>,
                _: &(),
                init: &mut DataInit<'_, Self>,
            ) {
                init.init(new, ());
            }
            fn can_view(client: Client, _: &()) -> bool {
                crate::trust::client_trusted(&client, crate::trust::Role::ScreenCast)
            }
        }
    };
}
trusted_global!(Manager);
trusted_global!(Outputs);

impl Dispatch<Outputs, ()> for ArkaWm {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Outputs,
        req: outputs::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let outputs::Request::CreateSource { source, output } = req {
            init.init(source, Output::from_resource(&output));
        }
    }
}
impl Dispatch<Source, Option<Output>> for ArkaWm {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Source,
        _: source::Request,
        _: &Option<Output>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

pub struct SessionData {
    output: Option<Output>,
    pointer: bool,
    size: Size<i32, Physical>,
    stopped: AtomicBool,
    frame_exists: AtomicBool,
}
fn new_session(
    state: &mut ArkaWm,
    init: &mut DataInit<'_, ArkaWm>,
    new: New<Session>,
    output: Option<Output>,
    pointer: bool,
) {
    let output = output.filter(|o| !state.locked && state.space.outputs().any(|live| live == o));
    let size = output
        .as_ref()
        .and_then(Output::current_mode)
        .map(|m| m.size)
        .unwrap_or_default();
    let stopped = size.w <= 0 || size.h <= 0 || size.w.checked_mul(4).is_none();
    let session = init.init(
        new,
        SessionData {
            output,
            pointer,
            size,
            stopped: AtomicBool::new(stopped),
            frame_exists: AtomicBool::new(false),
        },
    );
    if stopped {
        session.stopped();
    } else {
        session.buffer_size(size.w as u32, size.h as u32);
        session.shm_format(Format::Xrgb8888);
        session.done();
        state.capture_sessions.push(session);
    }
}
impl Dispatch<Manager, ()> for ArkaWm {
    fn request(
        state: &mut Self,
        _: &Client,
        obj: &Manager,
        req: manager::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match req {
            manager::Request::CreateSession {
                session,
                source,
                options,
            } => {
                let options = options.into_result().ok();
                if options
                    .is_none_or(|flags| flags.bits() & !manager::Options::PaintCursors.bits() != 0)
                {
                    new_session(state, init, session, None, false);
                    obj.post_error(manager::Error::InvalidOption, "unknown capture flags");
                    return;
                }
                new_session(
                    state,
                    init,
                    session,
                    source.data::<Option<Output>>().cloned().flatten(),
                    options.unwrap().contains(manager::Options::PaintCursors),
                );
            }
            manager::Request::CreatePointerCursorSession { session, .. } => {
                init.init(session, AtomicBool::new(false));
            }
            _ => {}
        }
    }
}
impl Dispatch<Cursor, AtomicBool> for ArkaWm {
    fn request(
        state: &mut Self,
        _: &Client,
        obj: &Cursor,
        req: cursor::Request,
        created: &AtomicBool,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let cursor::Request::GetCaptureSession { session } = req {
            if created.swap(true, Ordering::Relaxed) {
                new_session(state, init, session, None, false);
                obj.post_error(cursor::Error::DuplicateSession, "duplicate cursor session");
                return;
            }
            new_session(state, init, session, None, false);
        }
    }
}
pub struct FrameData {
    session: Session,
    buffer: Mutex<Option<WlBuffer>>,
    captured: AtomicBool,
}
pub struct Pending {
    frame: Frame,
    buffer: WlBuffer,
}
impl Dispatch<Session, SessionData> for ArkaWm {
    fn request(
        state: &mut Self,
        _: &Client,
        obj: &Session,
        req: session::Request,
        data: &SessionData,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match req {
            session::Request::CreateFrame { frame } => {
                let duplicate = data.frame_exists.swap(true, Ordering::Relaxed);
                init.init(
                    frame,
                    FrameData {
                        session: obj.clone(),
                        buffer: Mutex::default(),
                        captured: AtomicBool::new(false),
                    },
                );
                if duplicate {
                    obj.post_error(
                        session::Error::DuplicateFrame,
                        "previous capture frame still exists",
                    );
                }
            }
            session::Request::Destroy => {
                data.stopped.store(true, Ordering::Relaxed);
                state.capture_sessions.retain(|s| s != obj && s.is_alive());
            }
            _ => {}
        }
    }
}
impl Dispatch<Frame, FrameData> for ArkaWm {
    fn request(
        state: &mut Self,
        _: &Client,
        obj: &Frame,
        req: frame::Request,
        data: &FrameData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let frame::Request::Destroy = req {
            if let Some(s) = data.session.data::<SessionData>() {
                s.frame_exists.store(false, Ordering::Relaxed);
            }
            state.screencopies.retain(|p| p.frame != *obj);
            return;
        }
        if data.captured.load(Ordering::Relaxed) {
            obj.post_error(frame::Error::AlreadyCaptured, "frame already submitted");
            return;
        }
        match req {
            frame::Request::AttachBuffer { buffer } => {
                *data.buffer.lock().unwrap() = Some(buffer);
            }
            frame::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } if x < 0 || y < 0 || width <= 0 || height <= 0 => {
                obj.post_error(
                    frame::Error::InvalidBufferDamage,
                    "invalid damage rectangle",
                );
            }
            frame::Request::Capture => {
                data.captured.store(true, Ordering::Relaxed);
                let Some(buffer) = data.buffer.lock().unwrap().take() else {
                    obj.post_error(frame::Error::NoBuffer, "no capture buffer");
                    return;
                };
                if state.locked
                    || data
                        .session
                        .data::<SessionData>()
                        .is_none_or(|s| s.stopped.load(Ordering::Relaxed))
                {
                    obj.failed(frame::FailureReason::Stopped);
                    return;
                }
                state.screencopies.push(Pending {
                    frame: obj.clone(),
                    buffer,
                });
                state.redraw_wanted = true;
            }
            _ => {}
        }
    }
}
/// Whether a screen share is running now: a session that is alive and not stopped.
pub fn sharing_active(state: &ArkaWm) -> bool {
    state.capture_sessions.iter().any(|s| {
        s.is_alive() && s.data::<SessionData>().is_some_and(|d| !d.stopped.load(Ordering::Relaxed))
    })
}
pub fn stop_sessions(state: &mut ArkaWm, output: Option<&Output>) {
    state.capture_sessions.retain(|s| {
        if !s.is_alive() {
            return false;
        }
        let data = s.data::<SessionData>().unwrap();
        if output.is_some() && data.output.as_ref() != output {
            return true;
        }
        data.stopped.store(true, Ordering::Relaxed);
        s.stopped();
        false
    });
    state.screencopies.retain(|p| {
        if !p.frame.is_alive() {
            return false;
        }
        let data = p
            .frame
            .data::<FrameData>()
            .unwrap()
            .session
            .data::<SessionData>()
            .unwrap();
        if output.is_some() && data.output.as_ref() != output {
            return true;
        }
        p.frame.failed(frame::FailureReason::Stopped);
        false
    });
}
fn copy_pixels(pixels: &[u8], buffer: &WlBuffer, size: Size<i32, Physical>) -> bool {
    let Some(stride) = size.w.checked_mul(4) else {
        return false;
    };
    let Some(length) = (stride as usize).checked_mul(size.h as usize) else {
        return false;
    };
    if pixels.len() != length {
        return false;
    }
    with_buffer_contents_mut(buffer, |pool, pool_len, data| {
        if data.format != Format::Xrgb8888
            || data.width != size.w
            || data.height != size.h
            || data.stride != stride
        {
            return false;
        }
        let Ok(offset) = usize::try_from(data.offset) else {
            return false;
        };
        if offset.checked_add(length).is_none_or(|end| end > pool_len) {
            return false;
        }
        // The SHM mapping is valid for this callback. Write without borrowing client-owned memory.
        for (index, rgba) in pixels.chunks_exact(4).enumerate() {
            let native = u32::from_be_bytes([255, rgba[0], rgba[1], rgba[2]]);
            unsafe {
                std::ptr::write_unaligned(pool.add(offset + index * 4).cast::<u32>(), native)
            };
        }
        true
    })
    .unwrap_or(false)
}

pub fn draw(state: &mut ArkaWm, renderer: &mut GlesRenderer, output: &Output, flipped: bool) {
    state.capture_sessions.retain(Resource::is_alive);
    if state.screencopies.is_empty() {
        return;
    }
    for pending in std::mem::take(&mut state.screencopies) {
        let f = &pending.frame;
        if !f.is_alive() {
            continue;
        }
        let data = f
            .data::<FrameData>()
            .unwrap()
            .session
            .data::<SessionData>()
            .unwrap();
        if data.output.as_ref() != Some(output) {
            state.screencopies.push(pending);
            continue;
        }
        if state.locked
            || data.stopped.load(Ordering::Relaxed)
            || output.current_mode().is_none_or(|m| m.size != data.size)
        {
            f.failed(frame::FailureReason::Stopped);
            continue;
        }
        let image = crate::render::frame(state, renderer, output, data.pointer);
        let Some(pixels) = crate::render::grab(renderer, output, data.size, &image, flipped) else {
            f.failed(frame::FailureReason::Unknown);
            continue;
        };
        if !pending.buffer.is_alive() || !copy_pixels(&pixels, &pending.buffer, data.size) {
            f.failed(frame::FailureReason::BufferConstraints);
            continue;
        }
        f.transform(wl_output::Transform::Normal);
        f.damage(0, 0, data.size.w, data.size.h);
        let timestamp = Duration::from(Clock::<Monotonic>::new().now());
        f.presentation_time(
            (timestamp.as_secs() >> 32) as u32,
            timestamp.as_secs() as u32,
            timestamp.subsec_nanos(),
        );
        f.ready();
    }
}
