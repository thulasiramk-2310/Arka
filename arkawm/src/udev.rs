//! Running directly on the hardware, with no other desktop underneath: ArkaWM takes the screen
//! from the kernel (DRM), the keyboard, mouse and touchpad from libinput, and permission for both
//! from the login session (libseat).
//!
//! Connected monitors on the selected GPU form one horizontal logical desktop.

use std::{path::PathBuf, time::Duration};

use smithay::{
    backend::{
        allocator::{
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Fourcc,
        },
        drm::{DrmDevice, DrmDeviceFd, DrmEvent, GbmBufferedSurface},
        egl::{EGLContext, EGLDevice, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{damage::OutputDamageTracker, gles::GlesRenderer, Bind, ImportDma},
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
        udev::{all_gpus, primary_gpu, UdevBackend, UdevEvent},
    },
    output::{Mode as OutputMode, Output, PhysicalProperties, Scale as OutputScale, Subpixel},
    reexports::{
        wayland_server::{backend::GlobalId, Resource},
        calloop::{
            timer::{TimeoutAction, Timer},
            EventLoop,
        },
        drm::control::{connector, crtc, Device as ControlDevice, ModeTypeFlags},
        input::Libinput,
        rustix::fs::OFlags,
    },
    utils::{DeviceFd, Logical, Rectangle, Transform},
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::ArkaWm;

type Surface = GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, bool>;

/// Everything ArkaWM holds while it owns the screen.
/// Night light: how much of each colour is kept, about a 4000 K white (Redshift's table).
const WARM: (f64, f64, f64) = (1.0, 0.8128, 0.6339);

impl Udev {
    /// Make the screen warmer, or put its colours back, through the display pipe's gamma table.
    pub fn set_warmth(&self, on: bool) {
        for screen in &self.screens { self.set_crtc_warmth(screen.crtc, on); }
    }

    fn set_crtc_warmth(&self, crtc: crtc::Handle, on: bool) {
        let fd = self.drm.device_fd();
        let size = match fd.get_crtc(crtc) {
            Ok(info) => info.gamma_length() as usize,
            Err(err) => return tracing::warn!("night light: screen not readable: {err}"),
        };
        if size < 2 {
            return tracing::warn!("night light: this screen has no gamma table");
        }
        let (r, g, b) = if on { WARM } else { (1.0, 1.0, 1.0) };
        let ramp = |gain: f64| -> Vec<u16> {
            (0..size).map(|i| (i as f64 / (size - 1) as f64 * gain * 65535.0).round() as u16).collect()
        };
        match fd.set_gamma(crtc, &ramp(r), &ramp(g), &ramp(b)) {
            Ok(()) => tracing::info!("night light {}", if on { "on" } else { "off" }),
            Err(err) => tracing::warn!("night light could not be set: {err}"),
        }
    }
}

struct Screen {
    surface: Surface,
    connector: connector::Handle,
    crtc: crtc::Handle,
    output: Output,
    global: GlobalId,
    tracker: OutputDamageTracker,
    waiting: bool,
    dirty: bool,
    mode: smithay::reexports::drm::control::Mode,
}

pub struct Udev {
    pub renderer: GlesRenderer,
    screens: Vec<Screen>,
    allocator: GbmAllocator<DrmDeviceFd>,
    drm: DrmDevice,
    active: bool,
    layers_without_output: Vec<smithay::desktop::LayerSurface>,
    pub session: LibSeatSession,
}

impl Udev {
    fn attach(&mut self, state: &mut ArkaWm, info: &connector::Info, crtc: crtc::Handle,
        mode: smithay::reexports::drm::control::Mode) -> Result<(), Box<dyn std::error::Error>> {
        let drm_surface = self.drm.create_surface(crtc, mode, &[info.handle()])?;
        let formats = self.renderer.egl_context().dmabuf_render_formats().clone();
        let surface = GbmBufferedSurface::new(drm_surface, self.allocator.clone(),
            &[Fourcc::Argb8888, Fourcc::Xrgb8888], formats)?;
        let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
        let (w, h) = info.size().unwrap_or((0, 0));
        let output = Output::new(name, PhysicalProperties {
            size: (w as i32, h as i32).into(), subpixel: Subpixel::Unknown,
            make: "ArkaOS".into(), model: info.interface().as_str().into(),
        });
        let mode_out = OutputMode::from(mode);
        output.change_current_state(Some(mode_out), Some(Transform::Normal), Some(OutputScale::Fractional(state.scale)), None);
        output.set_preferred(mode_out);
        let global = output.create_global::<ArkaWm>(&state.display_handle);
        if state.lock_pending.is_some() { state.awaiting_lock_frame.insert(output.clone()); }
        let tracker = OutputDamageTracker::from_output(&output);
        tracing::info!("connected {} on {:?}", output.name(), crtc);
        self.screens.push(Screen { surface, connector: info.handle(), crtc, output, global,
            tracker, mode, waiting: false, dirty: true });
        if state.night { self.set_crtc_warmth(crtc, true); }
        Ok(())
    }

    fn scan(&mut self, state: &mut ArkaWm) -> Result<(), Box<dyn std::error::Error>> {
        if !self.active { return Ok(()); }
        let fd = self.drm.device_fd().clone();
        let resources = fd.resource_handles()?;
        let mut connected = Vec::new();
        for handle in resources.connectors() {
            let Ok(info) = fd.get_connector(*handle, true) else {
                tracing::warn!("could not read connector {handle:?}; skipping it");
                continue;
            };
            if info.state() != connector::State::Connected { continue; }
            let Some(mode) = info.modes().iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
                .or_else(|| info.modes().first()).copied() else { continue };
            connected.push((info, mode));
        }
        let old: Vec<_> = self.screens.iter().filter_map(|s|
            Some((s.output.clone(), state.space.output_geometry(&s.output)?))).collect();
        let mut changed = false;
        self.screens.retain(|screen| {
            if connected.iter().any(|(info, mode)| info.handle() == screen.connector && *mode == screen.mode) {
                return true;
            }
            changed = true;
            let out = &screen.output;
            crate::screencopy::stop_sessions(state, Some(out));
            let mut layers = smithay::desktop::layer_map_for_output(out);
            let detached: Vec<_> = layers.layers().cloned().collect();
            for layer in detached {
                layers.unmap_layer(&layer);
                if layer.user_data().get::<crate::handlers::ExplicitOutput>().is_some() {
                    layer.layer_surface().send_close();
                } else {
                    self.layers_without_output.push(layer);
                }
            }
            drop(layers);
            state.space.unmap_output(out);
            state.display_handle.disable_global::<ArkaWm>(screen.global.clone());
            // Clients may still have a bind in flight when global_remove is sent.
            let global = screen.global.clone();
            let _ = state.loop_handle.insert_source(Timer::from_duration(Duration::from_secs(10)), move |_, _, state| {
                state.display_handle.remove_global::<ArkaWm>(global.clone());
                TimeoutAction::Drop
            });
            state.lock_surfaces.remove(out);
            state.awaiting_lock_frame.remove(out);
            false
        });
        for (info, mode) in connected {
            if self.screens.iter().any(|screen| screen.connector == info.handle()) { continue; }
            for crtc in info.encoders().iter().filter_map(|encoder| fd.get_encoder(*encoder).ok())
                .flat_map(|enc| resources.filter_crtcs(enc.possible_crtcs())) {
                if self.screens.iter().any(|s| s.crtc == crtc) { continue; }
                match self.attach(state, &info, crtc, mode) {
                    Ok(()) => { changed = true; break; }
                    Err(err) => tracing::warn!("could not use connector {:?} on {:?}: {err}", info.handle(), crtc),
                }
            }
        }
        if !changed { return Ok(()); }
        let mut x = 0;
        for screen in &self.screens {
            screen.output.change_current_state(None, None, None, Some((x, 0).into()));
            state.space.map_output(&screen.output, (x, 0));
            x += state.space.output_geometry(&screen.output).map_or(0, |r| r.size.w);
        }
        if let Some(first) = self.screens.first() {
            let mut map = smithay::desktop::layer_map_for_output(&first.output);
            for layer in self.layers_without_output.drain(..) {
                if layer.wl_surface().is_alive() { let _ = map.map_layer(&layer); }
            }
            map.arrange();
            drop(map);
            let fallback = state.usable_on(&first.output);
            for window in &mut state.windows {
                window.rect = relocate_window(window.rect, &old, |o| state.space.output_geometry(o), fallback);
            }
            state.arrange();
            let pointer = state.seat.get_pointer().unwrap().current_location();
            if let Some(pos) = state.reachable_pointer(pointer) { state.pointer_move(pos, 0); }
        }
        if state.locked {
            if let Some(lock) = state.lock_surfaces.values().next() {
                let surface = lock.wl_surface().clone();
                state.seat.get_keyboard().unwrap().set_focus(state, Some(surface), smithay::utils::SERIAL_COUNTER.next_serial());
            } else {
                state.seat.get_keyboard().unwrap().set_focus(state, None, smithay::utils::SERIAL_COUNTER.next_serial());
            }
            state.confirm_presented_locks();
        }
        state.redraw_wanted = true;
        Ok(())
    }
}

/// Keep the frame on its previous connector, or restore it on the surviving screen.
fn relocate_window<K>(mut rect: Rectangle<i32, Logical>, old: &[(K, Rectangle<i32, Logical>)],
    current: impl Fn(&K) -> Option<Rectangle<i32, Logical>>, fallback: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    let owner = old.iter().filter_map(|(key, area)| {
        let overlap = area.intersection(rect)?;
        Some((i64::from(overlap.size.w) * i64::from(overlap.size.h), key, area))
    }).max_by_key(|(size, _, _)| *size);
    if let Some((_, key, previous)) = owner {
        if let Some(now) = current(key) {
            rect.loc += now.loc - previous.loc;
            return rect;
        }
        rect.loc -= previous.loc;
    }
    fit_on_screen(rect, fallback)
}

/// Keep the restored frame, including its title bar, inside the surviving monitor.
fn fit_on_screen(mut rect: Rectangle<i32, Logical>, area: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    rect.size.w = rect.size.w.clamp(1, area.size.w.max(1));
    rect.size.h = rect.size.h.clamp(1, area.size.h.max(1));
    rect.loc.x = area.loc.x + rect.loc.x.clamp(0, (area.size.w - rect.size.w).max(0));
    rect.loc.y = area.loc.y + rect.loc.y.clamp(0, (area.size.h - rect.size.h).max(0));
    rect
}

fn rescan(state: &mut ArkaWm) {
    if let Some(mut backend) = state.udev.take() {
        if let Err(err) = backend.scan(state) { tracing::warn!("display reprobe failed: {err}"); }
        state.udev = Some(backend);
    }
}

pub fn init_udev(event_loop: &mut EventLoop<'static, ArkaWm>, state: &mut ArkaWm) -> Result<(), Box<dyn std::error::Error>> {
    let (mut session, notifier) = LibSeatSession::new()?;
    let seat = session.seat();

    // `ARKAWM_GPU=/dev/dri/card1` picks a GPU by hand on machines with two.
    let gpu = match std::env::var_os("ARKAWM_GPU") {
        Some(path) => PathBuf::from(path),
        None => primary_gpu(&seat)?
            .or_else(|| all_gpus(&seat).ok().and_then(|gpus| gpus.into_iter().next()))
            .ok_or("no GPU found")?,
    };
    tracing::info!("using GPU {}", gpu.display());

    let fd = session.open(&gpu, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let (drm, drm_events) = DrmDevice::new(fd.clone(), true)?;
    let gbm = GbmDevice::new(fd.clone())?;
    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    let context = EGLContext::new(&egl)?;
    let renderer = unsafe { GlesRenderer::new(context)? };

    let allocator = GbmAllocator::new(gbm, GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
    // Select one logical scale for the desktop when no override was requested.
    if std::env::var_os("ARKAWM_SCALE").is_none() {
        let resources = fd.resource_handles()?;
        if let Some(info) = resources.connectors().iter().filter_map(|h| fd.get_connector(*h, true).ok())
            .find(|info| info.state() == connector::State::Connected && !info.modes().is_empty()) {
            let width = info.modes().iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
                .unwrap_or(&info.modes()[0]).size().0;
            state.scale = crate::state::scale_for_screen(width.into(), info.size().unwrap_or_default().0 as i32);
        }
    }

    // GPU buffers from apps (linux-dmabuf), as in the nested backend.
    let dmabuf_formats = renderer.dmabuf_formats();
    let display = state.display_handle.clone();
    let render_node = EGLDevice::device_for_display(&egl).ok().and_then(|device| device.try_get_render_node().ok().flatten());
    let mut dmabuf_state = DmabufState::new();
    let dmabuf_global = match render_node
        .and_then(|node| DmabufFeedbackBuilder::new(node.dev_id(), dmabuf_formats.clone()).build().ok())
    {
        Some(feedback) => dmabuf_state.create_global_with_default_feedback::<ArkaWm>(&display, &feedback),
        None => dmabuf_state.create_global::<ArkaWm>(&display, dmabuf_formats),
    };
    state.dmabuf = Some((dmabuf_state, dmabuf_global));

    // Keyboard, mouse and touchpad.
    let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput.udev_assign_seat(&seat).map_err(|_| "libinput could not take the seat")?;
    event_loop.handle().insert_source(LibinputInputBackend::new(libinput.clone()), |mut event, _, state| {
        if let InputEvent::DeviceAdded { device } = &mut event {
            // Tap to click, as people expect from a laptop touchpad.
            let _ = device.config_tap_set_enabled(true);
        }
        state.redraw_wanted = true;
        state.process_input_event(event);
    })?;

    // Switching away to another console and back.
    event_loop.handle().insert_source(notifier, move |event, _, state| {
        let Some(udev) = state.udev.as_mut() else { return };
        match event {
            SessionEvent::PauseSession => {
                libinput.suspend();
                udev.drm.pause();
                udev.active = false;
            }
            SessionEvent::ActivateSession => {
                if libinput.resume().is_err() {
                    tracing::warn!("input devices did not come back");
                }
                if let Err(err) = udev.drm.activate(false) {
                    tracing::warn!("screen did not come back: {err}");
                }
                for screen in &mut udev.screens {
                    screen.surface.reset_buffers();
                    screen.waiting = false;
                    screen.dirty = true;
                }
                udev.set_warmth(state.night);
                udev.active = true;
                state.redraw_wanted = true;
                rescan(state);
            }
        }
    })?;

    // The screen has shown a frame: draw the next.
    event_loop.handle().insert_source(drm_events, |event, meta, state| match event {
        DrmEvent::VBlank(crtc) => {
            // when the screen really showed the frame: the animations are timed by it
            if let Some(smithay::backend::drm::DrmEventTime::Monotonic(time)) = meta.as_ref().map(|m| m.time) {
                state.vblank_stamp = Some(time);
            }
            if let Some(screen) = state.udev.as_mut().and_then(|u| u.screens.iter_mut().find(|s| s.crtc == crtc)) {
                match screen.surface.frame_submitted() {
                    Ok(Some(true)) if state.locked => { state.awaiting_lock_frame.remove(&screen.output); }
                    Err(err) => tracing::warn!("frame bookkeeping failed: {err}"),
                    _ => {}
                }
                screen.waiting = false;
            }
            state.confirm_presented_locks();
        }
        DrmEvent::Error(err) => tracing::warn!("screen error: {err}"),
    })?;

    // Safety net: look again twice a second even if nothing asked, so a missed change cannot
    // leave a stale picture on screen for long.
    event_loop.handle().insert_source(Timer::from_duration(Duration::from_millis(500)), |_, _, state| {
        state.redraw_wanted = true;
        TimeoutAction::ToDuration(Duration::from_millis(500))
    })?;
    let gpu_id = drm.device_id();
    let monitor = UdevBackend::new(&seat)?;
    event_loop.handle().insert_source(monitor, move |event, _, state| {
        if matches!(event, UdevEvent::Changed { device_id } if device_id == gpu_id) { rescan(state); }
    })?;
    let mut backend = Udev { renderer, screens: Vec::new(), allocator, drm, active: true,
        layers_without_output: Vec::new(), session };
    backend.scan(state)?;
    state.udev = Some(Box::new(backend));
    std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);
    crate::state::center_pointer(state);
    state.redraw_wanted = true;
    Ok(())
}

/// Called after every round of events: draw a frame if one was asked for and the screen is free.
pub fn draw_if_wanted(state: &mut ArkaWm) {
    let Some(mut backend) = state.udev.take() else { return };
    if backend.active {
        let dirty = std::mem::take(&mut state.redraw_wanted);
        let pointer_output = state.pointer_output().cloned();
        for screen in &mut backend.screens {
            screen.dirty |= dirty;
            if screen.waiting || !screen.dirty { continue; }
            screen.dirty = false;
            let selected = pointer_output.as_ref() == Some(&screen.output);
            match draw_output(state, &mut backend.renderer, screen, selected) {
                Ok(()) => crate::render::after_frame(state, &screen.output, false),
                Err(err) => tracing::warn!("could not draw {}: {err}", screen.output.name()),
            }
        }
    }
    state.udev = Some(backend);
}

fn draw_output(state: &mut ArkaWm, renderer: &mut GlesRenderer, screen: &mut Screen, selected: bool)
    -> Result<(), Box<dyn std::error::Error>> {
    let output = &screen.output;
    let (mut dmabuf, age) = screen.surface.next_buffer()?;
    let frame = crate::render::frame(state, renderer, output, true);
    let size = output.current_mode().map(|mode| mode.size).unwrap_or_default();
    if selected {
        if let Some(path) = state.shot_request.take() {
            crate::render::save_shot(renderer, output, size, &frame, &path, false);
        }
        if let Some(capture) = state.capture.take() {
            let clean = crate::render::frame(state, renderer, output, false);
            if let Some(rgba) = crate::render::grab(renderer, output, size, &clean, false) {
                state.finish_capture(capture, rgba, size);
            }
        }
    }
    crate::screencopy::draw(state, renderer, output, false);
    let mut target = renderer.bind(&mut dmabuf)?;
    // Even a solid black frame must reach the CRTC before acknowledging a new lock.
    let age = if state.awaiting_lock_frame.contains(output) { 0 } else { age as usize };
    let changed = screen.tracker.render_output(renderer, &mut target, age, &frame.elements, frame.clear)
        .map_err(|err| format!("{err:?}"))?.damage.is_some();
    if changed {
        screen.surface.queue_buffer(None, None, frame.locked)?;
        screen.waiting = true;
    } else {
        // Nothing went to the screen, so no refresh signal will come back. Wait one refresh by
        // the clock instead, so apps asking for frames are paced and the loop does not spin.
        screen.waiting = true;
        let crtc = screen.crtc;
        let refresh = refresh_interval(screen.mode.vrefresh());
        let armed = state.loop_handle.insert_source(Timer::from_duration(refresh), move |_, _, state| {
            if let Some(screen) = state.udev.as_mut().and_then(|u| u.screens.iter_mut().find(|s| s.crtc == crtc)) {
                screen.waiting = false;
            }
            TimeoutAction::Drop
        });
        if armed.is_err() { screen.waiting = false; }
    }
    Ok(())
}

impl ArkaWm {
    /// A layer surface that arrived while no monitor was connected: mapped by the next scan.
    pub fn park_layer(&mut self, layer: smithay::desktop::LayerSurface) {
        match self.udev.as_mut() {
            Some(udev) => udev.layers_without_output.push(layer),
            None => layer.layer_surface().send_close(),
        }
    }

    /// Ctrl+Alt+F-key: hand the screen to another console.
    pub fn switch_console(&mut self, number: i32) {
        if let Some(udev) = self.udev.as_mut() {
            if let Err(err) = udev.session.change_vt(number) {
                tracing::warn!("could not switch console: {err}");
            }
        }
    }
}

/// How long to wait for a screen that took no new frame: one refresh, at least 30 Hz worth.
fn refresh_interval(vrefresh: u32) -> Duration {
    Duration::from_secs_f64(1.0 / vrefresh.max(30) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dock_move_undock_and_remove_left_display() {
        let laptop = Rectangle::new((0, 0).into(), (1280, 720).into());
        let external = Rectangle::new((1280, 0).into(), (1920, 1080).into());
        let window = Rectangle::new((80, 90).into(), (640, 360).into());
        let docked = [(0, laptop), (1, external)];
        assert_eq!(relocate_window(window, &[(0, laptop)], |_| Some(laptop), laptop), window);
        let moved = Rectangle::new((1360, 90).into(), window.size);
        assert_eq!(relocate_window(moved, &docked, |k| (*k == 0).then_some(laptop), laptop), window);
        let remaining = Rectangle::new((0, 0).into(), external.size);
        assert_eq!(relocate_window(moved, &docked, |k| (*k == 1).then_some(remaining), remaining), window);
    }

    #[test]
    fn refresh_interval_follows_the_mode_and_never_spins() {
        assert_eq!(refresh_interval(60), Duration::from_secs_f64(1.0 / 60.0));
        assert_eq!(refresh_interval(144), Duration::from_secs_f64(1.0 / 144.0));
        // a mode that reports no rate must not give a zero-length timer
        assert_eq!(refresh_interval(0), Duration::from_secs_f64(1.0 / 30.0));
    }

    #[test]
    fn unplug_moves_window_inside_surviving_usable_area() {
        let fallback = Rectangle::new((0, 40).into(), (1024, 728).into());
        let large = Rectangle::new((480, 240).into(), (1400, 900).into());
        assert_eq!(fit_on_screen(large, fallback), fallback);
        let partially_visible = Rectangle::new((900, -60).into(), (400, 300).into());
        assert_eq!(fit_on_screen(partially_visible, fallback).loc, (624, 40).into());
    }
}
