//! DRM/KMS backend: multiple outputs on one selectable GPU, hotplug and mixed DPI.
use crate::{cursor::CursorRenderer, screencopy::ScreencopyRenderer, state::AppState};
use smithay::{
    backend::{
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode,
            compositor::{DrmCompositor, FrameFlags},
            exporter::gbm::GbmFramebufferExporter,
        },
        egl::{EGLContext, EGLDisplay},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::gles::GlesRenderer,
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu},
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{EventLoop, timer::Timer},
        drm::control::{Device as ControlDevice, ModeTypeFlags, connector},
        rustix,
        wayland_server::Display,
    },
    utils::DeviceFd,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

type DrmMode = smithay::reexports::drm::control::Mode;

fn connector_name(c: &connector::Info) -> String {
    format!("{}-{}", c.interface().as_str(), c.interface_id())
}

fn preferred_mode(modes: &[DrmMode]) -> Option<DrmMode> {
    modes
        .iter()
        .max_by_key(|m| {
            (
                m.mode_type().contains(ModeTypeFlags::PREFERRED),
                m.size().0 as u32 * m.size().1 as u32,
                m.vrefresh(),
            )
        })
        .copied()
}

struct DesktopBackend {
    // GL resources drop before libseat revokes the device.
    outputs: HashMap<connector::Handle, OutputFrames>,
    renderer: Rc<RefCell<GlesRenderer>>,
    gbm: GbmDevice<DrmDeviceFd>,
    drm: DrmDevice,
    node: Option<DrmNode>,
}

fn pick_mode(modes: &[DrmMode], requested: &str) -> Option<DrmMode> {
    if requested == "preferred" || requested.is_empty() {
        return preferred_mode(modes);
    }
    let (size, refresh) = requested
        .split_once('@')
        .map_or((requested, None), |(s, r)| (s, r.parse::<f64>().ok()));
    let (w, h) = size.split_once('x')?;
    let (w, h) = (w.parse::<u16>().ok()?, h.parse::<u16>().ok()?);
    modes
        .iter()
        .filter(|m| m.size() == (w, h))
        .filter(|m| {
            refresh.is_none_or(|r| (Mode::from(**m).refresh as f64 / 1000.0 - r).abs() < 0.6)
        })
        .max_by_key(|m| m.vrefresh())
        .copied()
}

impl DesktopBackend {
    fn reconfigure(&mut self, state: &mut AppState) -> Result<(), Box<dyn std::error::Error>> {
        let resources = self.drm.resource_handles()?;
        let connected: Vec<_> = resources
            .connectors()
            .iter()
            .filter_map(|&h| self.drm.get_connector(h, true).ok())
            .filter(|c| c.state() == connector::State::Connected)
            .collect();
        let enabled: HashSet<_> = connected
            .iter()
            .filter(|c| {
                let name = connector_name(c);
                !state
                    .config
                    .outputs
                    .get(&name)
                    .or_else(|| state.config.outputs.get("*"))
                    .is_some_and(|c| c.disabled)
            })
            .map(|c| c.handle())
            .collect();
        let removed: Vec<_> = self
            .outputs
            .keys()
            .filter(|c| !enabled.contains(c))
            .copied()
            .collect();
        for handle in removed {
            if let Some(frame) = self.outputs.remove(&handle) {
                state.space.unmap_output(&frame.output);
                state.output_positions.remove(&frame.output.name());
                state.lock_waiting.remove(&frame.output.name());
                state.ext_workspace_output_removed(&frame.output);
                state.gamma_control_state.sizes.remove(&frame.output.name());
                state.gamma_control_state.active.remove(&frame.output.name());
                state.output_power_state.modes.remove(&frame.output.name());
                state.display_handle.remove_global::<AppState>(frame.global);
                let layers: Vec<_> = smithay::desktop::layer_map_for_output(&frame.output)
                    .layers()
                    .cloned()
                    .collect();
                for layer in layers {
                    layer.layer_surface().send_close();
                }
            }
        }
        let mut used: HashSet<_> = self.outputs.values().map(|o| o.crtc).collect();
        let mut x = 0;
        for connector in connected {
            if !enabled.contains(&connector.handle()) {
                continue;
            }
            let name = connector_name(&connector);
            let config = state
                .config
                .outputs
                .get(&name)
                .or_else(|| state.config.outputs.get("*"))
                .cloned()
                .unwrap_or_default();
            let Some(mode) = pick_mode(connector.modes(), &config.mode) else {
                eprintln!(
                    "[output] {name}: unsupported mode {:?}, keeping previous mode",
                    config.mode
                );
                if let Some(frame) = self.outputs.get(&connector.handle()) {
                    let geo = state.output_geometry(&frame.output);
                    x = x.max(geo.loc.x + geo.size.w);
                }
                continue;
            };
            // Recreate Output if physical size changed (e.g. different monitor plugged into same connector).
            let physical = connector.size().unwrap_or((0, 0));
            let physical_size: smithay::utils::Size<i32, smithay::utils::Raw> =
                (physical.0 as i32, physical.1 as i32).into();
            if let Some(existing) = self.outputs.get(&connector.handle())
                && existing.output.physical_properties().size != physical_size
                && let Some(frame) = self.outputs.remove(&connector.handle())
            {
                used.remove(&frame.crtc);
                state.space.unmap_output(&frame.output);
                state.output_positions.remove(&frame.output.name());
                state.lock_waiting.remove(&frame.output.name());
                state.ext_workspace_output_removed(&frame.output);
                state.gamma_control_state.sizes.remove(&frame.output.name());
                state.gamma_control_state.active.remove(&frame.output.name());
                state.output_power_state.modes.remove(&frame.output.name());
                state.display_handle.remove_global::<AppState>(frame.global);
            }
            if !self.outputs.contains_key(&connector.handle()) {
                let current_crtc = connector
                    .current_encoder()
                    .and_then(|h| self.drm.get_encoder(h).ok())
                    .and_then(|e| e.crtc())
                    .filter(|c| !used.contains(c));
                let crtc = current_crtc.or_else(|| {
                    connector
                        .encoders()
                        .iter()
                        .filter_map(|&h| self.drm.get_encoder(h).ok())
                        .flat_map(|e| resources.filter_crtcs(e.possible_crtcs()))
                        .find(|c| !used.contains(c))
                });
                let Some(crtc) = crtc else {
                    eprintln!("[output] {name}: no free CRTC");
                    continue;
                };
                let surface = match self.drm.create_surface(crtc, mode, &[connector.handle()]) {
                    Ok(surface) => surface,
                    Err(err) => {
                        eprintln!("[output] {name}: {err}");
                        continue;
                    }
                };
                let output = Output::new(
                    name.clone(),
                    PhysicalProperties {
                        size: physical_size,
                        subpixel: Subpixel::Unknown,
                        make: "Generic".into(),
                        model: name.clone(),
                    },
                );
                for m in connector.modes() {
                    output.add_mode(Mode::from(*m));
                }
                let smode = Mode::from(mode);
                let transform = config.wl_transform();
                output.change_current_state(
                    Some(smode),
                    Some(transform),
                    Some(Scale::Fractional(config.scale)),
                    Some((0, 0).into()),
                );
                let pref = preferred_mode(connector.modes()).map(Mode::from).unwrap_or(smode);
                output.set_preferred(pref);
                let compositor = {
                    let renderer = self.renderer.borrow_mut();
                    match DrmCompositor::new(
                        &output,
                        surface,
                        None,
                        GbmAllocator::new(
                            self.gbm.clone(),
                            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
                        ),
                        GbmFramebufferExporter::new(self.gbm.clone(), self.node),
                        [Fourcc::Abgr8888, Fourcc::Argb8888],
                        renderer.egl_context().dmabuf_render_formats().clone(),
                        self.drm.cursor_size(),
                        Some(self.gbm.clone()),
                    ) {
                        Ok(c) => c,
                        Err(err) => {
                            eprintln!("[output] {name}: DrmCompositor init failed: {err}");
                            continue;
                        }
                    }
                };
                let gamma_len = self
                    .drm
                    .get_crtc(crtc)
                    .ok()
                    .map(|c| c.gamma_length())
                    .unwrap_or(256);
                state
                    .gamma_control_state
                    .sizes
                    .insert(name.clone(), gamma_len);
                let cursor_renderer = CursorRenderer::new();
                let global = output.create_global::<AppState>(&state.display_handle);
                self.outputs.insert(
                    connector.handle(),
                    OutputFrames {
                        renderer: self.renderer.clone(),
                        compositor: Rc::new(RefCell::new(compositor)),
                        output,
                        global,
                        connector: connector.handle(),
                        crtc,
                        mode,
                        dirty: true,
                        powered: true,
                        confirmed_lock_generation: 0,
                        cursor_renderer,
                        last_cursor_pos: None,
                        screencopy: ScreencopyRenderer::new(),
                        frame_interval: frame_interval(smode.refresh),
                        vblank_seq: 0,
                        pending_since: None,
                        pending_lock_generation: None,
                        stats: FrameStats::from_env(),
                    },
                );
                used.insert(crtc);
                if state.locked {
                    state.lock_waiting.insert(name.clone());
                }
            } else if let Some(frame) = self.outputs.get(&connector.handle()) {
                let new_modes: Vec<Mode> = connector.modes().iter().copied().map(Mode::from).collect();
                for old in frame.output.modes() {
                    if !new_modes.contains(&old) {
                        frame.output.delete_mode(old);
                    }
                }
                for m in &new_modes {
                    frame.output.add_mode(*m);
                }
                if let Some(pref) = preferred_mode(connector.modes()).map(Mode::from) {
                    frame.output.set_preferred(pref);
                }
            }
            let Some(frame) = self.outputs.get_mut(&connector.handle()) else {
                continue;
            };
            if frame.mode != mode {
                if let Err(err) = frame.compositor.borrow_mut().use_mode(mode) {
                    eprintln!("[output] {name}: {err}");
                    continue;
                }
                frame.mode = mode;
                frame.pending_since = None;
                frame.pending_lock_generation = None;
            }
            let position = config.position.unwrap_or([x, 0]);
            let smode = Mode::from(frame.mode);
            let transform = config.wl_transform();
            frame.output.change_current_state(
                Some(smode),
                Some(transform),
                Some(Scale::Fractional(config.scale)),
                Some((position[0], position[1]).into()),
            );
            state
                .output_positions
                .insert(name.clone(), (position[0], position[1]).into());
            let logical: smithay::utils::Size<i32, smithay::utils::Logical> = transform
                .transform_size(smode.size)
                .to_f64()
                .to_logical(config.scale)
                .to_i32_round();
            x = x.max(position[0] + logical.w);
            state
                .space
                .map_output(&frame.output, (position[0], position[1]));
            frame.frame_interval = frame_interval(smode.refresh);
            frame.dirty = true;
        }
        state.ensure_output_workspaces();
        state.update_xwayland_scale();
        state.output_manager_changed();
        state.confirm_lock_if_ready();
        state
            .lock_surfaces
            .retain(|(o, _)| self.outputs.values().any(|f| f.output == *o));
        state.arrange_layers();
        for output in state.space.outputs().cloned().collect::<Vec<_>>() {
            let surfaces: Vec<_> = smithay::desktop::layer_map_for_output(&output)
                .layers()
                .map(|l| l.wl_surface().clone())
                .collect();
            for s in surfaces {
                state.update_surface_scale(&s);
            }
        }
        for (output, surface) in &state.lock_surfaces {
            let size = state.output_geometry(output).size;
            let size = Some((size.w as u32, size.h as u32).into());
            if surface.current_state().size != size {
                surface.with_pending_state(|pending| pending.size = size);
                surface.send_configure();
                state.update_surface_scale(surface.wl_surface());
            }
        }
        state.refresh_fullscreen();
        state.layout_dirty = true;
        state.needs_render = true;
        state.pointer_location = state.constrain_pointer(state.pointer_location);
        state.queue_pointer_refresh();
        if !self.outputs.is_empty() {
            state.on_output_ready();
        }
        Ok(())
    }

    fn render(&mut self, state: &mut AppState) {
        if std::mem::take(&mut state.outputs_dirty) {
            if let Err(err) = self.reconfigure(state) {
                eprintln!("[output] {err}");
            }
        }
        let dpms_updates: Vec<_> = state.output_power_state.pending_drm.drain(..).collect();
        for (out_name, pwr_mode) in dpms_updates {
            if let Some(frame) = self.outputs.values_mut().find(|f| f.output.name() == out_name) {
                let on = pwr_mode == crate::output_power::PowerMode::On;
                frame.powered = on;
                if let Ok(props) = self.drm.get_properties(frame.connector) {
                    for (&prop, _) in props.iter() {
                        if self
                            .drm
                            .get_property(prop)
                            .ok()
                            .is_some_and(|info| info.name().to_str() == Ok("DPMS"))
                        {
                            let val = if on { 0 } else { 3 };
                            let _ = self.drm.set_property(frame.connector, prop, val);
                            break;
                        }
                    }
                }
                if on {
                    let _ = frame.compositor.borrow_mut().reset_state();
                    frame.pending_since = None;
                    frame.dirty = true;
                }
            }
        }
        let gamma_updates: Vec<_> = state.gamma_control_state.pending.drain().collect();
        for (out_name, ramp) in gamma_updates {
            if let Some(frame) = self.outputs.values().find(|f| f.output.name() == out_name) {
                if let Err(err) = self
                    .drm
                    .set_gamma(frame.crtc, &ramp.red, &ramp.green, &ramp.blue)
                {
                    eprintln!("[gamma] {out_name}: set_gamma failed: {err}");
                }
            }
        }
        if !state.locked {
            let visible_ws: Vec<usize> = if state.active_workspaces.is_empty() {
                vec![state.active_workspace]
            } else {
                state.active_workspaces.values().copied().collect()
            };
            let prev_tick = state.last_physics_tick;
            for ws_idx in visible_ws {
                state.last_physics_tick = prev_tick;
                state.with_workspace(ws_idx, |s| s.step_physics());
            }
        }
        if state.layout_dirty {
            state.recalculate_layout();
            state.layout_dirty = false;
        }
        if std::mem::take(&mut state.cursor_dirty) {
            for frame in self.outputs.values_mut() {
                frame.cursor_renderer.reload(
                    state.config.cursor.theme.as_deref(),
                    state.config.cursor.size,
                );
                frame.dirty = true;
            }
        }
        state.popup_manager.cleanup();
        let dirty = state.needs_render;
        for frame in self.outputs.values_mut() {
            frame.dirty |= dirty;
        }
        for frame in self.outputs.values_mut() {
            state.needs_render = frame.dirty;
            frame.render_if_needed(state);
            frame.dirty = state.needs_render;
        }
        state.needs_render = false;
        state.maybe_autosave(Instant::now());
    }

    fn min_frame_interval(&self) -> Duration {
        self.outputs
            .values()
            .map(|f| f.frame_interval)
            .min()
            .unwrap_or(Duration::from_millis(16))
    }

    fn any_active(&self, state: &AppState) -> bool {
        self.outputs.values().any(|f| {
            f.dirty
                || f.pending_since.is_some()
                || f.screencopy.wants_render(&state.screencopy_state, &f.output)
        })
    }
}

pub fn run_tty(
    mut event_loop: EventLoop<AppState>,
    mut display: Display<AppState>,
    state: &mut AppState,
) -> Result<(), Box<dyn std::error::Error>> {
    let handle = event_loop.handle();
    let (session, notifier) = LibSeatSession::new().map_err(|e| format!("libseat: {e}"))?;
    let seat = session.seat();
    state.session = Some(session.clone());
    let gpu = if let Some(path) = &state.config.gpu {
        path.clone()
    } else {
        primary_gpu(&seat)
            .ok()
            .flatten()
            .or_else(|| all_gpus(&seat).ok()?.into_iter().next())
            .ok_or("no GPU")?
    };
    let raw = session.clone().open(
        &gpu,
        rustix::fs::OFlags::RDWR
            | rustix::fs::OFlags::CLOEXEC
            | rustix::fs::OFlags::NOCTTY
            | rustix::fs::OFlags::NONBLOCK,
    )?;
    let fd = DrmDeviceFd::new(DeviceFd::from(raw));
    let (drm, drm_notifier) = DrmDevice::new(fd.clone(), true)?;
    let gbm = GbmDevice::new(fd.clone())?;
    state.enable_explicit_sync(fd.clone());
    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    let context = EGLContext::new(&egl)?;
    let mut renderer = unsafe { GlesRenderer::new(context)? };
    use smithay::backend::renderer::{ImportDma, ImportEgl};
    if let Err(err) = renderer.bind_wl_display(&state.display_handle) {
        eprintln!("[EGL] {err:?}");
    }
    state.screencopy_state.set_renderer(&renderer);
    let feedback = smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(
        fd.dev_id()?,
        renderer.dmabuf_formats(),
    )
    .build()?;
    state.dmabuf_global = Some(
        state
            .dmabuf_state
            .create_global_with_default_feedback::<AppState>(&state.display_handle, &feedback),
    );
    let drm_device_id = drm.device_id();
    let backend = Rc::new(RefCell::new(DesktopBackend {
        outputs: HashMap::new(),
        renderer: Rc::new(RefCell::new(renderer)),
        gbm,
        drm,
        node: DrmNode::from_path(&gpu).ok(),
    }));
    backend.borrow_mut().reconfigure(state)?;
    let mut input = smithay::reexports::input::Libinput::new_with_udev(
        LibinputSessionInterface::from(session.clone()),
    );
    input
        .udev_assign_seat(&seat)
        .map_err(|()| "libinput seat")?;
    let input_session = input.clone();
    handle.insert_source(LibinputInputBackend::new(input), |event, _, state| {
        use smithay::backend::input::InputEvent;
        match &event {
            InputEvent::DeviceAdded { device } => {
                let mut device = device.clone();
                crate::runtime::configure_device(&mut device, &state.config.input);
                state.input_devices.push(device);
                if state
                    .input_devices
                    .iter()
                    .any(|d| d.has_capability(smithay::reexports::input::DeviceCapability::Touch))
                    && state.seat.get_touch().is_none()
                {
                    let _ = state.seat.add_touch();
                }
            }
            InputEvent::DeviceRemoved { device } => {
                state.input_devices.retain(|d| d != device);
                if !state
                    .input_devices
                    .iter()
                    .any(|d| d.has_capability(smithay::reexports::input::DeviceCapability::Touch))
                    && state.seat.get_touch().is_some()
                {
                    state.seat.remove_touch();
                }
            }
            _ => {}
        }
        crate::input::process_event(state, event);
    })?;
    let session_backend = backend.clone();
    let mut input_session = input_session;
    handle.insert_source(notifier, move |event, _, state| {
        let mut backend = session_backend.borrow_mut();
        match event {
            SessionEvent::PauseSession => {
                state.session_paused = true;
                state.cancel_interactions();
                state.end_resize();
                state.intercepted_keys.clear();
                state.forwarded_buttons.clear();
                state.pointer_on_layer = false;
                input_session.suspend();
                backend.drm.pause();
            }
            SessionEvent::ActivateSession => {
                let _ = input_session.resume();
                let _ = backend.drm.activate(false);
                for frame in backend.outputs.values_mut() {
                    let _ = frame.compositor.borrow_mut().reset_state();
                    frame.pending_since = None;
                    frame.pending_lock_generation = None;
                    frame.dirty = true;
                }
                state.session_paused = false;
                state.outputs_dirty = true;
                state.needs_render = true;
            }
        }
    })?;
    let vb_backend = backend.clone();
    handle.insert_source(drm_notifier, move |event, _, state| match event {
        DrmEvent::VBlank(crtc) => {
            let mut backend = vb_backend.borrow_mut();
            let now = state.clock.now();
            if let Some(frame) = backend.outputs.values_mut().find(|f| f.crtc == crtc) {
                if let Ok(Some(mut feedback)) = frame.compositor.borrow_mut().frame_submitted() {
                    use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind;
                    feedback.presented(
                        now,
                        smithay::wayland::presentation::Refresh::fixed(frame.frame_interval),
                        frame.vblank_seq,
                        Kind::Vsync | Kind::HwClock | Kind::HwCompletion,
                    );
                    if let Some(generation) = frame.pending_lock_generation.take() {
                        frame.confirmed_lock_generation = generation;
                        state.lock_frame_presented(&frame.output, generation);
                    }
                }
                frame.vblank_seq = frame.vblank_seq.wrapping_add(1);
                frame.pending_since = None;
                if let Some(stats) = frame.stats.as_mut() {
                    stats.vblank(Instant::now());
                }
            }
            backend.render(state);
        }
        DrmEvent::Error(err) => {
            eprintln!("[DRM] event error: {err}");
            let mut backend = vb_backend.borrow_mut();
            for frame in backend.outputs.values_mut() {
                frame.pending_since = None;
                frame.pending_lock_generation = None;
                frame.dirty = true;
            }
            state.needs_render = true;
        }
    })?;
    handle.insert_source(UdevBackend::new(&seat)?, move |event, _, state| {
        let dev = match event {
            UdevEvent::Added { device_id, .. }
            | UdevEvent::Changed { device_id }
            | UdevEvent::Removed { device_id } => Some(device_id),
        };
        if dev == Some(drm_device_id) {
            state.outputs_dirty = true;
        }
    })?;
    let timer_backend = backend.clone();
    handle.insert_source(
        Timer::from_duration(Duration::from_millis(500)),
        move |_, _, state| {
            let mut b = timer_backend.borrow_mut();
            b.render(state);
            let next = if state.physics_animating() || b.any_active(state) {
                b.min_frame_interval()
            } else {
                Duration::from_millis(500)
            };
            smithay::reexports::calloop::timer::TimeoutAction::ToDuration(next)
        },
    )?;
    while state.running {
        let active = state.physics_animating()
            || state.needs_render
            || state.outputs_dirty
            || state.layout_dirty
            || backend.borrow().any_active(state);
        let timeout = if active {
            backend.borrow().min_frame_interval()
        } else {
            Duration::from_millis(500)
        };
        event_loop.dispatch(timeout, state)?;
        display.dispatch_clients(state)?;
        state.flush_pointer_refresh();
        state.maintenance();
        state.start_programs();
        if state.needs_render
            || state.outputs_dirty
            || state.layout_dirty
            || state.physics_animating()
            || backend.borrow().any_active(state)
        {
            backend.borrow_mut().render(state);
        }
        display.flush_clients()?;
    }
    state.save_session();
    state.snapshots.clear();
    state.render_cache = Default::default();
    state.dmabuf_global = None;
    state.syncobj_state = None;
    drop(handle);
    drop(event_loop);
    drop(backend);
    drop(display);
    drop(egl);
    Ok(())
}

type GbmDrmCompositor = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    smithay::desktop::utils::OutputPresentationFeedback,
    DrmDeviceFd,
>;

/// Кадры на выходе: рендер сразу после vblank прошлого кадра.
///
/// Раньше кадры рисовал таймер с периодом обновления монитора, перезаводимый
/// после каждого рендера: настоящий период выходил длиннее на время рендера
/// и не совпадал с vblank по фазе. Клиенты (и XWayland за игры) рисуют
/// следующий кадр по нашему frame callback — игры получали меньше кадров,
/// чем частота монитора, а биение таймера с vblank давало повторы кадров
/// (заметные подёргивания).
struct OutputFrames {
    // Рендерер освобождается раньше компоновщика, как и раньше.
    renderer: Rc<RefCell<GlesRenderer>>,
    global: smithay::reexports::wayland_server::backend::GlobalId,
    connector: smithay::reexports::drm::control::connector::Handle,
    crtc: smithay::reexports::drm::control::crtc::Handle,
    mode: smithay::reexports::drm::control::Mode,
    dirty: bool,
    powered: bool,
    confirmed_lock_generation: u64,
    compositor: Rc<RefCell<GbmDrmCompositor>>,
    output: Output,
    cursor_renderer: CursorRenderer,
    last_cursor_pos: Option<smithay::utils::Point<f64, smithay::utils::Logical>>,
    screencopy: ScreencopyRenderer,
    frame_interval: Duration,
    vblank_seq: u64,
    /// Кадр отдан DRM и ждёт vblank — с этого момента.
    pending_since: Option<Instant>,
    pending_lock_generation: Option<u64>,
    /// `SANDBOXWM_DEBUG_FRAMES=1`: статистика кадров раз в секунду.
    stats: Option<FrameStats>,
}

/// Статистика кадров за секунду (`SANDBOXWM_DEBUG_FRAMES=1`): сколько
/// кадров показано и сколько из них — буфер клиента прямо на экране
/// (scanout, без перерисовки), самый долгий рендер и промежуток между
/// vblank. Диагностика FPS и подёргиваний в играх.
#[derive(Default)]
struct FrameStats {
    since: Option<Instant>,
    last_vblank: Option<Instant>,
    vblanks: u32,
    max_vblank_gap: Duration,
    frames: u32,
    scanout: u32,
    max_render: Duration,
    max_elements: usize,
}

impl FrameStats {
    fn from_env() -> Option<Self> {
        std::env::var_os("SANDBOXWM_DEBUG_FRAMES")
            .is_some_and(|v| v != "0")
            .then(Self::default)
    }

    fn vblank(&mut self, now: Instant) {
        if let Some(last) = self.last_vblank.replace(now) {
            self.max_vblank_gap = self.max_vblank_gap.max(now - last);
        }
        self.vblanks += 1;
        let since = *self.since.get_or_insert(now);
        if now - since >= Duration::from_secs(1) {
            println!(
                "[frames] vblank {} (макс. промежуток {:.1} мс), кадров {}, напрямую {}, \
                 рендер до {:.1} мс, элементов до {}",
                self.vblanks,
                self.max_vblank_gap.as_secs_f64() * 1000.0,
                self.frames,
                self.scanout,
                self.max_render.as_secs_f64() * 1000.0,
                self.max_elements
            );
            *self = Self {
                since: Some(now),
                last_vblank: Some(now),
                ..Self::default()
            };
        }
    }

    fn frame(&mut self, scanout: bool, render: Duration, elements: usize) {
        self.frames += 1;
        self.scanout += u32::from(scanout);
        self.max_render = self.max_render.max(render);
        self.max_elements = self.max_elements.max(elements);
    }
}

impl OutputFrames {
    /// Нарисовать кадр, если что-то изменилось и экран не ждёт vblank
    /// прошлого кадра.
    fn render_if_needed(&mut self, state: &mut AppState) {
        if !self.powered {
            return;
        }
        if let Some(since) = self.pending_since {
            // vblank потерялся (выход выключен, флип не удался) — не ждём
            // его вечно.
            let timeout = self.frame_interval.max(Duration::from_millis(16)) * 4;
            if since.elapsed() < timeout {
                return;
            }
            self.pending_since = None;
            self.pending_lock_generation = None;
            state.needs_render = true;
        }

        if self
            .screencopy
            .wants_render(&state.screencopy_state, &self.output)
        {
            state.needs_render = true;
        }
        // Перерисовываем ради курсора только если прошлый или текущий курсор
        // касается этого выхода (движение по 1-му монитору не будит 2-й).
        let out_geo = state.output_geometry(&self.output);
        let cursor_margin = 128.0;
        let in_out = |p: smithay::utils::Point<f64, smithay::utils::Logical>| {
            p.x >= out_geo.loc.x as f64 - cursor_margin
                && p.y >= out_geo.loc.y as f64 - cursor_margin
                && p.x <= (out_geo.loc.x + out_geo.size.w) as f64 + cursor_margin
                && p.y <= (out_geo.loc.y + out_geo.size.h) as f64 + cursor_margin
        };
        let touches_output = in_out(state.pointer_location)
            || self.last_cursor_pos.is_some_and(in_out);
        if touches_output
            && self.cursor_renderer.needs_redraw(
                &state.cursor_status,
                state.pointer_location - out_geo.loc.to_f64(),
            )
        {
            state.needs_render = true;
        }
        if state.session_paused || !state.needs_render {
            return;
        }

        let Self {
            renderer: shared_renderer,
            compositor,
            output,
            cursor_renderer,
            last_cursor_pos,
            screencopy,
            pending_since,
            pending_lock_generation,
            confirmed_lock_generation,
            stats,
            ..
        } = self;
        *last_cursor_pos = Some(state.pointer_location);
        let mut renderer = shared_renderer.borrow_mut();
        let renderer = &mut *renderer;
        let started = Instant::now();

        // Process deferred layout (resize, etc.) once per frame.
        if state.layout_dirty {
            state.recalculate_layout();
            state.layout_dirty = false;
        }

        let ws_idx = state
            .workspace_for_output(&output.name())
            .unwrap_or(state.active_workspace);
        let (cam_offset, ws_mode) =
            state.with_workspace(ws_idx, |s| (s.camera_offset, s.layout_mode));
        let origin = state.output_geometry(output).loc;
        state.space.map_output(
            output,
            (origin.x + cam_offset.0 as i32, origin.y + cam_offset.1 as i32),
        );
        let scale = output.current_scale().fractional_scale();
        let scene = crate::render::frame_elements(renderer, state, output);
        let mut elements: Vec<crate::render::OutputElement> = scene
            .into_iter()
            .map(|element| crate::render::OutputElement::new(element, scale, origin))
            .collect();

        // Курсор поверх окон. `render_frame` принимает элементы в порядке
        // front-to-back: первый элемент в слайсе рисуется поверх всех
        // остальных. Поэтому вставляем курсор в начало вектора.
        let cursor_elements = cursor_renderer.elements(
            renderer,
            &mut state.cursor_status,
            state.pointer_location - origin.to_f64(),
            scale,
        );
        let cursor_count = cursor_elements.len();
        elements.splice(
            0..0,
            cursor_elements
                .into_iter()
                .map(|e| crate::render::OutputElement::new_cursor(e, scale)),
        );

        // Screencopy до DRM-рендера: offscreen-захват в своей текстуре, курсор
        // (первые cursor_count элементов) — только для overlay_cursor.
        // Вызывается на каждом рендере, чтобы copy_with_damage видел все изменения.
        screencopy.fulfill_pending(
            renderer,
            &state.screencopy_state,
            output,
            &elements,
            cursor_count,
            state.background_color(),
        );

        let mut comp = compositor.borrow_mut();
        let frame_flags = if state.fullscreen_on_output(output).is_some() {
            // Полноэкранное окно: его буфер — прямо на основную плоскость при
            // любом формате swapchain (игры отдают XR24, swapchain — с
            // альфой). Без overlay-плоскостей: на них дисплей сам смешивает
            // альфу буфера с тем, что под ним, а у игр в альфе мусор.
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT
                | FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY
                | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        } else if ws_mode == crate::state::LayoutMode::Physics {
            // Без primary/overlay scanout: иначе DRM кладёт неповёрнутый буфер
            // на плоскость рядом с GLES-поворотом → «копия» окна на кадр.
            // Cursor-плоскость безопасна: на неё попадают только Kind::Cursor.
            FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        } else {
            FrameFlags::DEFAULT
        };
        let awaiting_lock = state.locked && state.lock_waiting.contains(&output.name());
        if state.locked && *confirmed_lock_generation != state.lock_generation {
            comp.reset_buffer_ages();
        }
        match comp.render_frame::<_, _>(renderer, &elements, state.background_color(), frame_flags)
        {
            Ok(result) => {
                let scanout = matches!(
                    result.primary_element,
                    smithay::backend::drm::compositor::PrimaryPlaneElement::Element(_)
                );
                let mut lock_queued = false;
                let feedback = state.take_presentation_feedback(output, &result.states);
                if !result.is_empty && comp.queue_frame(feedback).is_ok() {
                    *pending_since = Some(Instant::now());
                    *pending_lock_generation = state.locked.then_some(state.lock_generation);
                    lock_queued = true;
                    if let Some(stats) = stats.as_mut() {
                        stats.frame(scanout, started.elapsed(), elements.len());
                    }
                } else if awaiting_lock {
                    // Lock confirmation still pending on this output: force damage retry.
                    comp.reset_buffer_ages();
                }
                state.space.refresh();
                let now = state.clock.now();
                crate::render::send_frames(state, output, now);
                crate::cursor::send_frames(&state.cursor_status, output, now);

                // Do not clear dirty if lock presentation on this output wasn't queued yet.
                if !(awaiting_lock && !lock_queued) {
                    state.needs_render = false;
                }
            }
            Err(e) => eprintln!("[DRM] ошибка рендера: {e:?}"),
        }
    }
}

/// Период рендер-таймера по частоте режима (в мГц): 1/refresh, но не чаще
/// 4 мс; без данных о частоте — ~60 Гц.
fn frame_interval(refresh_mhz: i32) -> Duration {
    if refresh_mhz <= 0 {
        return Duration::from_millis(16);
    }
    Duration::from_micros(1_000_000_000 / refresh_mhz as u64).max(Duration::from_millis(4))
}

#[cfg(test)]
mod tests {
    use super::frame_interval;
    use smithay::reexports::drm::control::connector::Interface;
    use std::time::Duration;

    #[test]
    fn connector_interface_uses_standard_kms_names() {
        assert_eq!(format!("{}-{}", Interface::DisplayPort.as_str(), 1), "DP-1");
        assert_eq!(format!("{}-{}", Interface::HDMIA.as_str(), 1), "HDMI-A-1");
        assert_eq!(
            format!("{}-{}", Interface::EmbeddedDisplayPort.as_str(), 1),
            "eDP-1"
        );
        assert_eq!(format!("{}-{}", Interface::DVID.as_str(), 1), "DVI-D-1");
    }

    #[test]
    fn frame_interval_follows_refresh() {
        assert_eq!(frame_interval(60_000), Duration::from_micros(16_666));
        assert_eq!(frame_interval(59_940), Duration::from_micros(16_683));
        assert_eq!(frame_interval(144_000), Duration::from_micros(6_944));
        assert_eq!(frame_interval(500_000), Duration::from_millis(4));
        assert_eq!(frame_interval(0), Duration::from_millis(16));
        assert_eq!(frame_interval(-1), Duration::from_millis(16));
    }
}
