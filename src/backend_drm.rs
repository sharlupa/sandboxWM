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
    utils::{DeviceFd, Transform},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

type DrmMode = smithay::reexports::drm::control::Mode;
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
        return modes
            .iter()
            .max_by_key(|m| {
                (
                    m.mode_type().contains(ModeTypeFlags::PREFERRED),
                    m.size().0 as u32 * m.size().1 as u32,
                    m.vrefresh(),
                )
            })
            .copied();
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
                let name = format!("{:?}-{}", c.interface(), c.interface_id());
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
            let name = format!("{:?}-{}", connector.interface(), connector.interface_id());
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
                continue;
            };
            if !self.outputs.contains_key(&connector.handle()) {
                let crtc = connector
                    .encoders()
                    .iter()
                    .filter_map(|&h| self.drm.get_encoder(h).ok())
                    .flat_map(|e| resources.filter_crtcs(e.possible_crtcs()))
                    .find(|c| !used.contains(c));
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
                let physical = connector.size().unwrap_or((0, 0));
                let output = Output::new(
                    name.clone(),
                    PhysicalProperties {
                        size: (physical.0 as i32, physical.1 as i32).into(),
                        subpixel: Subpixel::Unknown,
                        make: "Generic".into(),
                        model: name.clone(),
                    },
                );
                for mode in connector.modes() {
                    output.add_mode(Mode::from(*mode));
                }
                let smode = Mode::from(mode);
                output.change_current_state(
                    Some(smode),
                    Some(Transform::Normal),
                    Some(Scale::Fractional(config.scale)),
                    Some((0, 0).into()),
                );
                output.set_preferred(smode);
                let renderer = self.renderer.borrow_mut();
                let compositor = DrmCompositor::new(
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
                )?;
                let cursor_renderer = CursorRenderer::new();
                drop(renderer);
                let global = output.create_global::<AppState>(&state.display_handle);
                self.outputs.insert(
                    connector.handle(),
                    OutputFrames {
                        renderer: self.renderer.clone(),
                        compositor: Rc::new(RefCell::new(compositor)),
                        output,
                        global,
                        crtc,
                        mode,
                        dirty: true,
                        last_lock_generation: 0,
                        cursor_renderer,
                        screencopy: ScreencopyRenderer::new(),
                        frame_interval: frame_interval(smode.refresh),
                        pending_since: None,
                        pending_lock_generation: None,
                        stats: FrameStats::from_env(),
                    },
                );
                used.insert(crtc);
                if state.locked {
                    state.lock_waiting.insert(name.clone());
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
            frame.output.change_current_state(
                Some(smode),
                None,
                Some(Scale::Fractional(config.scale)),
                Some((position[0], position[1]).into()),
            );
            state
                .output_positions
                .insert(name.clone(), (position[0], position[1]).into());
            let logical: smithay::utils::Size<i32, smithay::utils::Logical> =
                smode.size.to_f64().to_logical(config.scale).to_i32_round();
            x = x.max(position[0] + logical.w);
            state
                .space
                .map_output(&frame.output, (position[0], position[1]));
            frame.frame_interval = frame_interval(smode.refresh);
            frame.dirty = true;
        }
        state.confirm_lock_if_ready();
        state
            .lock_surfaces
            .retain(|(o, _)| self.outputs.values().any(|f| f.output == *o));
        state.arrange_layers();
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
        if !state.locked {
            state.step_physics();
        }
        if state.layout_dirty {
            state.recalculate_layout();
            state.layout_dirty = false;
        }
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
        primary_gpu(&seat)?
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
            }
            InputEvent::DeviceRemoved { device } => state.input_devices.retain(|d| d != device),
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
    handle.insert_source(drm_notifier, move |event, _, state| {
        if let DrmEvent::VBlank(crtc) = event {
            let mut backend = vb_backend.borrow_mut();
            if let Some(frame) = backend.outputs.values_mut().find(|f| f.crtc == crtc) {
                if frame.compositor.borrow_mut().frame_submitted().is_ok() {
                    if let Some(generation) = frame.pending_lock_generation.take() {
                        state.lock_frame_presented(&frame.output, generation);
                    }
                }
                frame.pending_since = None;
                if let Some(stats) = frame.stats.as_mut() {
                    stats.vblank(Instant::now());
                }
            }
            backend.render(state);
        }
    })?;
    handle.insert_source(UdevBackend::new(&seat)?, |event, _, state| {
        if matches!(
            event,
            UdevEvent::Added { .. } | UdevEvent::Changed { .. } | UdevEvent::Removed { .. }
        ) {
            state.outputs_dirty = true;
        }
    })?;
    let timer_backend = backend.clone();
    handle.insert_source(
        Timer::from_duration(Duration::from_millis(16)),
        move |_, _, state| {
            timer_backend.borrow_mut().render(state);
            smithay::reexports::calloop::timer::TimeoutAction::ToDuration(Duration::from_millis(16))
        },
    )?;
    while state.running {
        event_loop.dispatch(Duration::from_millis(16), state)?;
        display.dispatch_clients(state)?;
        state.flush_pointer_refresh();
        state.maintenance();
        state.start_programs();
        display.flush_clients()?;
    }
    state.save_session();
    drop(handle);
    drop(event_loop);
    drop(backend);
    drop(display);
    drop(egl);
    Ok(())
}

type GbmDrmCompositor =
    DrmCompositor<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;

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
    crtc: smithay::reexports::drm::control::crtc::Handle,
    mode: smithay::reexports::drm::control::Mode,
    dirty: bool,
    last_lock_generation: u64,
    compositor: Rc<RefCell<GbmDrmCompositor>>,
    output: Output,
    cursor_renderer: CursorRenderer,
    screencopy: ScreencopyRenderer,
    frame_interval: Duration,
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
        if let Some(since) = self.pending_since {
            // vblank потерялся (выход выключен, флип не удался) — не ждём
            // его вечно.
            if since.elapsed() < self.frame_interval * 4 {
                return;
            }
            self.pending_since = None;
        }

        // ── Физический режим: шаг симуляции ─────────────
        // Выполняем шаг ДО проверки `needs_render`. Если тела движутся,
        // `step_physics` сам выставит `needs_render = true`, разбудив рендер.

        // Screencopy-клиент (OBS через portal-wlr) ждёт кадр — будим рендер,
        // даже если сцена статична: иначе захват замирает/чернеет.
        // copy_with_damage будит рендер, только когда в его регионе что-то
        // изменилось.
        if self
            .screencopy
            .wants_render(&state.screencopy_state, &self.output)
        {
            state.needs_render = true;
        }
        // Указатель сдвинулся, клиент сменил курсор или анимированный
        // курсор перешёл на следующий кадр.
        if self.cursor_renderer.needs_redraw(
            &state.cursor_status,
            state.pointer_location - state.output_geometry(&self.output).loc.to_f64(),
        ) {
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
            screencopy,
            pending_since,
            pending_lock_generation,
            last_lock_generation,
            stats,
            ..
        } = self;
        let mut renderer = shared_renderer.borrow_mut();
        let renderer = &mut *renderer;
        let started = Instant::now();

        // Process deferred layout (resize, etc.) once per frame.
        if state.layout_dirty {
            state.recalculate_layout();
            state.layout_dirty = false;
        }

        let origin = state.output_geometry(output).loc;
        state.space.map_output(
            output,
            (
                origin.x + state.camera_offset.0 as i32,
                origin.y + state.camera_offset.1 as i32,
            ),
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
                .map(|e| crate::render::OutputElement::new(e, 1.0, (0, 0).into())),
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
        let frame_flags = if state.fullscreen_window().is_some() {
            // Полноэкранное окно: его буфер — прямо на основную плоскость при
            // любом формате swapchain (игры отдают XR24, swapchain — с
            // альфой). Без overlay-плоскостей: на них дисплей сам смешивает
            // альфу буфера с тем, что под ним, а у игр в альфе мусор.
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT
                | FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY
                | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        } else if state.layout_mode == crate::state::LayoutMode::Physics {
            // Без primary/overlay scanout: иначе DRM кладёт неповёрнутый буфер
            // на плоскость рядом с GLES-поворотом → «копия» окна на кадр.
            // Cursor-плоскость безопасна: на неё попадают только Kind::Cursor.
            FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        } else {
            FrameFlags::DEFAULT
        };
        if state.locked && *last_lock_generation != state.lock_generation {
            comp.reset_buffer_ages();
        }
        match comp.render_frame::<_, _>(renderer, &elements, state.background_color(), frame_flags)
        {
            Ok(result) => {
                let scanout = matches!(
                    result.primary_element,
                    smithay::backend::drm::compositor::PrimaryPlaneElement::Element(_)
                );
                // Кадр без изменений DRM не показывает и vblank не пришлёт —
                // следующий кадр разбудит таймер.
                if !result.is_empty && comp.queue_frame(()).is_ok() {
                    *pending_since = Some(Instant::now());
                    *pending_lock_generation = state.locked.then_some(state.lock_generation);
                    *last_lock_generation = state.lock_generation;
                    if let Some(stats) = stats.as_mut() {
                        stats.frame(scanout, started.elapsed(), elements.len());
                    }
                }
                state.space.refresh();
                let now = state.clock.now();
                crate::render::send_frames(state, output, now);
                crate::cursor::send_frames(&state.cursor_status, output, now);

                // Frame rendered — clear the damage flag so we don't render
                // again until the next real change.
                state.needs_render = false;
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
    use std::time::Duration;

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
