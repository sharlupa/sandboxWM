pub mod backend_drm;
pub mod config;
pub mod cursor;
pub mod ext_workspace;
pub mod floating;
pub mod focus;
pub mod fullscreen;
pub mod foreign_toplevel;
pub mod gamma_control;
pub mod handlers;
pub mod input;
pub mod ipc;
pub mod layer_shell;
pub mod layout;
pub mod lock;
pub mod mesh_render;
pub mod output_manager;
pub mod output_power;
pub mod outputs;
pub mod overlay;
pub mod physics;
pub mod render;
pub mod runtime;
pub mod sandbox;
pub mod screencopy;
pub mod session;
pub mod softbody;
pub mod state;
pub mod tiling;
pub mod workspace;
pub mod xwm;

use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::winit::{self, WinitEvent};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::{
    EventLoop, Interest, PostAction, generic::Generic, timer::TimeoutAction, timer::Timer,
};
use smithay::reexports::wayland_server::Display;
use smithay::utils::Transform;
use smithay::wayland::socket::ListeningSocketSource;
use std::sync::Arc;
use std::time::Duration;

use crate::state::{AppState, ClientState};

fn print_help() {
    println!(
        "sandboxWM {} — Wayland compositor with BSP tiling and a 2D physics sandbox

USAGE:
    sandboxWM [OPTIONS]
    sandboxWM check [--config <PATH>]
    sandboxWM msg <COMMAND...>

OPTIONS:
    -c, --config <PATH>   Use config file or legacy *.conf directory
    -h, --help            Print help information
    -V, --version         Print version information",
        env!("CARGO_PKG_VERSION")
    );
}

enum CliCommand {
    Run,
    Check,
    Msg(Vec<String>),
}

fn parse_cli() -> Result<CliCommand, Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).peekable();
    let mut config_path: Option<std::path::PathBuf> = None;
    let mut cmd = CliCommand::Run;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("sandboxWM {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-c" | "--config" => {
                let p = args
                    .next()
                    .ok_or_else(|| format!("{arg} requires a path argument"))?;
                config_path = Some(std::path::PathBuf::from(p));
            }
            "check" => {
                cmd = CliCommand::Check;
            }
            "msg" => {
                let rest: Vec<String> = args.collect();
                cmd = CliCommand::Msg(rest);
                break;
            }
            other => {
                return Err(format!("unknown argument '{other}' (try --help)").into());
            }
        }
    }
    if let Some(p) = config_path {
        crate::config::set_config_override(p);
    }
    Ok(cmd)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match parse_cli()? {
        CliCommand::Msg(rest) => return crate::ipc::client(&rest),
        CliCommand::Check => {
            let report = crate::config::Config::check();
            if let Some(src) = &report.source {
                println!("Config source: {}", src.display_path().display());
            }
            for w in &report.warnings {
                eprintln!("warning: {w}");
            }
            for e in &report.errors {
                eprintln!("error: {e}");
            }
            if !report.errors.is_empty() {
                std::process::exit(1);
            }
            println!("OK");
            return Ok(());
        }
        CliCommand::Run => {}
    }
    install_panic_hook();

    // Определяем, где запущены: в TTY или в графической сессии
    let in_tty = std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty())
        && std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty());

    let event_loop: EventLoop<AppState> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();

    let mut display: Display<AppState> = Display::new()?;
    let display_handle = display.handle();

    let mut state = AppState::new(display_handle.clone(), loop_handle.clone());

    // Winit-бэкенд инициализируем ДО подмены WAYLAND_DISPLAY: иначе winit
    // подключается как клиент к нашему же (ещё не обслуживаемому) сокету и
    // навсегда зависает в roundtrip.
    let winit_backend = if in_tty {
        None
    } else {
        Some(winit::init::<smithay::backend::renderer::gles::GlesRenderer>()?)
    };

    // Запускаем Wayland сокет и IPC на одном главном потоке ДО старта потоков/дочерних процессов.
    let ipc_server = crate::ipc::start(&state)?;
    let listening_socket = ListeningSocketSource::new_auto()?;
    let socket_name = listening_socket
        .socket_name()
        .to_string_lossy()
        .into_owned();
    println!("=====> Сокет: {}", socket_name);
    unsafe {
        std::env::set_var("SANDBOXWM_SOCKET", ipc_server.path());
        std::env::set_var("WAYLAND_DISPLAY", &socket_name);
        std::env::set_var("XDG_CURRENT_DESKTOP", "sandboxWM");
        std::env::set_var("XDG_SESSION_DESKTOP", "sandboxWM");
        std::env::set_var("XDG_SESSION_TYPE", "wayland");
        // Electron/Chromium (Discord, VS Code, ...): без этой подсказки ozone
        // выбирает X11, а X-сервера/XWayland у нас нет →
        // "Missing X server or $DISPLAY". С auto они берут Wayland-сокет.
        std::env::set_var("ELECTRON_OZONE_PLATFORM_HINT", "auto");
        if let Some(theme) = &state.config.cursor.theme
            && !theme.trim().is_empty()
        {
            std::env::set_var("XCURSOR_THEME", theme.trim());
        }
        if let Some(size) = state.config.cursor.size {
            std::env::set_var("XCURSOR_SIZE", size.to_string());
        }
        for (k, v) in &state.config.env {
            if !k.trim().is_empty() && !k.contains('=') {
                std::env::set_var(k.trim(), v);
            }
        }
    }
    let _ipc = ipc_server;

    if in_tty {
        if let Ok(child) = std::process::Command::new("dbus-update-activation-environment")
            .args([
                "--systemd",
                "WAYLAND_DISPLAY",
                "XDG_CURRENT_DESKTOP",
                "XDG_SESSION_DESKTOP",
                "XDG_SESSION_TYPE",
                "SANDBOXWM_SOCKET",
                "ELECTRON_OZONE_PLATFORM_HINT",
                "XCURSOR_THEME",
                "XCURSOR_SIZE",
            ])
            .spawn()
        {
            state.children.push(child);
        }
        if let Ok(child) = std::process::Command::new("systemctl")
            .args(["--user", "start", "--no-block", "graphical-session.target"])
            .spawn()
        {
            state.children.push(child);
        }

        // Отложенный и упорядоченный рестарт порталов через calloop-таймер,
        // чтобы не плодить зомби и не блокировать старт цикла.
        let mut portal_stage = 0u8;
        let _ = loop_handle.insert_source(
            Timer::from_duration(Duration::from_secs(2)),
            move |_, _, state| {
                let manual = ["SANDBOXWM_PORTAL_LOG", "SANDBOXWM_PORTAL_BIN"]
                    .iter()
                    .any(|v| std::env::var_os(v).is_some());
                match portal_stage {
                    0 => {
                        portal_stage = 1;
                        if manual {
                            let cmd = "systemctl --user stop xdg-desktop-portal-wlr.service; \
                                 log=\"${SANDBOXWM_PORTAL_LOG:-/dev/null}\"; \
                                 for p in \"$SANDBOXWM_PORTAL_BIN\" /usr/lib/xdg-desktop-portal-wlr /usr/libexec/xdg-desktop-portal-wlr \
                                 /usr/lib/xdg-desktop-portal/xdg-desktop-portal-wlr \"$(command -v xdg-desktop-portal-wlr)\"; do \
                                 if [ -x \"$p\" ]; then \"$p\" -r -l DEBUG > \"$log\" 2>&1 & break; fi; done";
                            if let Ok(child) = std::process::Command::new("sh").arg("-c").arg(cmd).spawn() {
                                state.children.push(child);
                            }
                        } else if let Ok(child) = std::process::Command::new("systemctl")
                            .args(["--user", "restart", "--no-block", "xdg-desktop-portal-wlr.service"])
                            .spawn()
                        {
                            state.children.push(child);
                        }
                        TimeoutAction::ToDuration(Duration::from_secs(1))
                    }
                    _ => {
                        if let Ok(child) = std::process::Command::new("systemctl")
                            .args(["--user", "restart", "--no-block", "xdg-desktop-portal.service"])
                            .spawn()
                        {
                            state.children.push(child);
                        }
                        TimeoutAction::Drop
                    }
                }
            },
        );
    }

    loop_handle.insert_source(listening_socket, |client_stream, _, state| {
        if let Err(err) = state
            .display_handle
            .insert_client(client_stream, Arc::new(ClientState::default()))
        {
            eprintln!("[wayland] insert_client failed: {err}");
        }
    })?;
    // Цикл просыпается, как только клиенты прислали запросы (сами запросы
    // разбирает dispatch_clients после dispatch). Без этого источника
    // event_loop.dispatch спал до 16 мс, пока его не будил ввод или таймер, и
    // столько же ждал каждый запрос: кадры клиентов, связь X11-окна с его
    // поверхностью, захват мыши и подсказки курсора XWayland.
    let client_fd = display.backend().poll_fd().try_clone_to_owned()?;
    loop_handle.insert_source(
        Generic::new(
            client_fd,
            Interest::READ,
            smithay::reexports::calloop::Mode::Level,
        ),
        |_, _, _| Ok(PostAction::Continue),
    )?;

    // XWayland: встроенный X-сервер для X11-приложений (Steam, старые игры).
    // Steam — X11-клиент: без X-сервера он падает с "XOpenDisplay failed".
    match crate::xwm::spawn_xwayland(&loop_handle, &display_handle) {
        Ok(token) => state.xwayland_source = Some(token),
        Err(e) => {
            eprintln!("[xwayland] не удалось запустить Xwayland: {e}");
            state.xwayland_retry =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(5));
        }
    }

    if in_tty {
        // ── TTY / DRM режим ──────────────────────────────────────────────
        // run_tty() takes ownership of event_loop + display, runs the main
        // dispatch loop internally, and handles all DRM/EGL/GBM resource
        // cleanup in the correct order before returning.
        //
        // state.session (the last LibSeatSession Arc) drops when main()
        // returns — AFTER all native DRM/EGL resources are already gone.
        println!("=====> Режим: DRM/KMS (TTY)");
        drop(loop_handle);
        backend_drm::run_tty(event_loop, display, &mut state)?;
    } else {
        // ── Winit режим (вложенное окно в X11 / Wayland) ─────────────────
        println!("=====> Режим: Winit (вложенное окно)");
        let (backend, winit_loop) = winit_backend.expect("winit backend initialized above");
        run_winit(event_loop, display, state, backend, winit_loop)?;
        return Ok(());
    }

    Ok(())
}

/// Паника → stderr и `$XDG_STATE_HOME/sandboxWM/panic.log` (раньше путь был
/// захардкожен в каталог репозитория и хук ставился только при старте XWayland).
fn install_panic_hook() {
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".local").join("state"))
        })
        .map(|d| d.join("sandboxWM"));
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let msg = format!("PANIC: {info}\n\nbacktrace:\n{bt}\n");
        eprintln!("{msg}");
        if let Some(dir) = &dir {
            use std::io::Write as _;
            let _ = std::fs::create_dir_all(dir);
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("panic.log"))
            {
                let _ = f.write_all(msg.as_bytes());
            }
        }
    }));
}

fn run_winit(
    mut event_loop: EventLoop<AppState>,
    mut display: Display<AppState>,
    mut state: AppState,
    backend: winit::WinitGraphicsBackend<smithay::backend::renderer::gles::GlesRenderer>,
    winit_loop: winit::WinitEventLoop,
) -> Result<(), Box<dyn std::error::Error>> {
    let loop_handle = event_loop.handle();
    // Бэкенд нужен и обработчику winit-событий, и основному циклу: после
    // dispatch_clients коммиты клиентов поднимают needs_render, а без
    // request_redraw winit спит до следующего события ввода — окно
    // появлялось только после движения мыши.
    let backend = std::rc::Rc::new(std::cell::RefCell::new(backend));
    let mut backend_guard = backend.borrow_mut();
    let backend_ref = &mut *backend_guard;
    let backend_loop = backend.clone();
    // Курсор нужен только для захвата экрана с overlay_cursor (на экране
    // указатель рисует хост); screencopy общий с основным циклом, чтобы
    // ожидающий кадр будил рендер и на неподвижном столе.
    let mut cursor_renderer = crate::cursor::CursorRenderer::new();
    cursor_renderer.reload(
        state.config.cursor.theme.as_deref(),
        state.config.cursor.size,
    );
    state.cursor_dirty = false;
    let screencopy = std::rc::Rc::new(std::cell::RefCell::new(
        crate::screencopy::ScreencopyRenderer::new(),
    ));
    let screencopy_loop = screencopy.clone();

    // Создаём Output для winit окна
    let size = backend_ref.window_size();
    backend_ref.window().request_redraw();

    let mode = Mode {
        size,
        refresh: 60_000,
    };
    let output = Output::new(
        "winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Smithay".into(),
            model: "Winit".into(),
        },
    );
    let _global = output.create_global::<AppState>(&state.display_handle);
    // Framebuffer winit-окна — обычный GL с началом координат внизу слева,
    // поэтому как в примерах Smithay выход помечается Flipped180. С Normal
    // вложенный режим рисовал всё вверх ногами.
    let init_scale = backend_ref.scale_factor();
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        Some(Scale::Fractional(init_scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.gamma_control_state.sizes.insert(output.name(), 256);
    state.space.map_output(&output, (0, 0));
    state.ensure_output_workspaces();
    state.output_manager_changed();
    let mut damage_tracker = OutputDamageTracker::from_output(&output);
    let output_main = output.clone();
    // Выход есть — можно грузить сессию (пол/камера зависят от размера экрана).
    state.on_output_ready();

    // DMA-BUF (zero-copy) for winit/nested mode.
    //
    // Bind the GLES renderer's EGL reader to the display (Mesa clients need
    // either this wl_drm binding or a v4 dmabuf feedback). Then advertise the
    // linux-dmabuf global built from the renderer's supported formats, so GPU
    // clients can submit buffers as dmabuf file descriptors instead of wl_shm.
    use smithay::backend::renderer::{ImportDma, ImportEgl};
    if let Err(e) = backend_ref
        .renderer()
        .bind_wl_display(&state.display_handle)
    {
        eprintln!("[Winit] EGL bind_wl_display failed: {e:?}");
    }

    let dmabuf_formats = backend_ref.renderer().dmabuf_formats();
    state.screencopy_state.set_renderer(backend_ref.renderer());
    use smithay::backend::egl::EGLDevice;
    let render_node = EGLDevice::device_for_display(backend_ref.renderer().egl_context().display())
        .and_then(|device| device.try_get_render_node());
    // Явная синхронизация и во вложенном режиме — на render node той же GPU.
    if let Ok(Some(node)) = &render_node {
        if let Some(path) = node.dev_path() {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
            {
                Ok(file) => state.enable_explicit_sync(smithay::backend::drm::DrmDeviceFd::new(
                    smithay::utils::DeviceFd::from(std::os::fd::OwnedFd::from(file)),
                )),
                Err(e) => eprintln!("[sync] не открыть {}: {e}", path.display()),
            }
        }
    }
    let dmabuf_state = &mut state.dmabuf_state;
    let feedback = match render_node {
        Ok(Some(node)) => {
            smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(node.dev_id(), dmabuf_formats.clone())
                .build()
                .ok()
        }
        _ => None,
    };
    if let Some(feedback) = feedback {
        let global = dmabuf_state
            .create_global_with_default_feedback::<AppState>(&state.display_handle, &feedback);
        state.dmabuf_global = Some(global);
    } else {
        // No render node or feedback build failed: fall back to v3 global.
        eprintln!("[Winit] dmabuf using v3 fallback");
        let global =
            dmabuf_state.create_global::<AppState>(&state.display_handle, dmabuf_formats);
        state.dmabuf_global = Some(global);
    }

    drop(backend_guard);

    loop_handle.insert_source(winit_loop, move |event, _, state| {
        let mut backend = backend_loop.borrow_mut();
        match event {
            WinitEvent::Resized {
                size,
                scale_factor,
            } => {
                let new_mode = Mode {
                    size,
                    refresh: 60_000,
                };
                output.change_current_state(
                    Some(new_mode),
                    None,
                    Some(Scale::Fractional(scale_factor)),
                    None,
                );
                // Панели (layer-shell) растягиваются под новый размер.
                state.arrange_layers();
                state.refresh_fullscreen();
                state.output_manager_changed();
                state.pointer_location = state.constrain_pointer(state.pointer_location);
                state.queue_pointer_refresh();
                // Defer layout to the Redraw handler — during drag-resize
                // of the winit window, Resized fires at the mouse event rate
                // (100-1000 Hz). layout_dirty batches them to ~60 Hz.
                state.layout_dirty = true;
                state.needs_render = true;
                backend.window().request_redraw();
            }
            WinitEvent::Input(input_event) => {
                input::process_event(state, input_event);
                // If input set needs_render (resize, etc.), schedule a
                // Redraw so the render loop picks it up.
                if state.needs_render {
                    backend.window().request_redraw();
                }
            }
            WinitEvent::Redraw => {
                let size = backend.window_size();
                if size.w == 0 || size.h == 0 {
                    return;
                }

                // map_output смещает вид Space: world = screen + camera_offset
                // (output enter/leave для окон в физике).
                state.space.map_output(
                    &output,
                    (state.camera_offset.0 as i32, state.camera_offset.1 as i32),
                );
                // Шаг физики (no-op в тайлинге): держит needs_render поднятым,
                // пока тела двигаются; когда всё улеглось — рендер засыпает.
                state.step_physics();

                // Process deferred layout (resize, winit window resize).
                // This runs at most once per frame (~60 Hz) instead of
                // once per mouse event (100-1000 Hz).
                if state.layout_dirty {
                    state.recalculate_layout();
                    state.layout_dirty = false;
                }

                if screencopy_loop
                    .borrow()
                    .wants_render(&state.screencopy_state, &output)
                {
                    state.needs_render = true;
                }

                if state.needs_render {
                    if std::mem::take(&mut state.cursor_dirty) {
                        cursor_renderer.reload(
                            state.config.cursor.theme.as_deref(),
                            state.config.cursor.size,
                        );
                    }
                    let age = backend.buffer_age().unwrap_or(0);
                    let clear = state.background_color();
                    let scale = output.current_scale().fractional_scale();
                    // Элементы собираем до bind(): снимки мягких окон и захват
                    // экрана рендерят в свои offscreen-текстуры.
                    let renderer = backend.renderer();
                    let scene = crate::render::frame_elements(renderer, state, &output);
                    let mut elements: Vec<crate::render::OutputElement> = scene
                        .into_iter()
                        .map(|e| crate::render::OutputElement::new(e, scale, (0, 0).into()))
                        .collect();
                    let cursor = cursor_renderer.elements(
                        renderer,
                        &mut state.cursor_status,
                        state.pointer_location,
                        scale,
                    );
                    let cursor_count = cursor.len();
                    elements.splice(
                        0..0,
                        cursor
                            .into_iter()
                            .map(|e| crate::render::OutputElement::new_cursor(e, scale)),
                    );
                    screencopy_loop.borrow_mut().fulfill_pending(
                        renderer,
                        &state.screencopy_state,
                        &output,
                        &elements,
                        cursor_count,
                        clear,
                    );
                    let render_res = backend.bind().map(|(renderer, mut fb)| {
                        damage_tracker.render_output(
                            renderer,
                            &mut fb,
                            age,
                            &elements[cursor_count..],
                            clear,
                        )
                    });

                    let mut rendered_ok = false;
                    match render_res {
                        Ok(Ok(result)) => {
                            let mut feedback =
                                state.take_presentation_feedback(&output, &result.states);
                            let _ = backend.submit(result.damage.as_deref().map(|v| &**v));
                            feedback.presented(
                                state.clock.now(),
                                smithay::wayland::presentation::Refresh::fixed(
                                    std::time::Duration::from_nanos(16_666_667),
                                ),
                                0,
                                AppState::winit_presentation_feedback_flags(),
                            );
                            rendered_ok = true;
                        }
                        Ok(Err(err)) => {
                            eprintln!("[Winit] Ошибка рендера: {err:?}");
                            let _ = backend.submit(None);
                        }
                        Err(err) => {
                            eprintln!("[Winit] Ошибка bind: {err:?}");
                        }
                    }

                    state.space.refresh();
                    state.popup_manager.cleanup();
                    let now = state.clock.now();
                    crate::render::send_frames(state, &output, now);
                    crate::cursor::send_frames(&state.cursor_status, &output, now);
                    if rendered_ok {
                        state.needs_render = false;
                    } else {
                        // Avoid busy-spinning on persistent bind/render errors.
                        state.needs_render = false;
                    }
                }

                // Only request the next frame when there is something to
                // draw — otherwise a permanent Redraw kept calloop's
                // dispatch() from ever blocking (busy-spin on an idle desktop).
                if state.needs_render || state.layout_dirty || state.physics_animating() {
                    backend.window().request_redraw();
                }
            }
            WinitEvent::CloseRequested => {
                state.running = false;
            }
            _ => {}
        }
    })?;

    while state.running {
        event_loop.dispatch(std::time::Duration::from_millis(16), &mut state)?;
        display.dispatch_clients(&mut state)?;
        state.flush_pointer_refresh();
        state.maintenance();
        state.start_programs();
        display.flush_clients()?;
        // Redraw в winit приходит только при изменениях — автосохранение
        // проверяем и в простое.
        state.maybe_autosave(std::time::Instant::now());
        let capture = screencopy
            .borrow()
            .wants_render(&state.screencopy_state, &output_main);
        if state.needs_render || state.layout_dirty || state.physics_animating() || capture {
            backend.borrow().window().request_redraw();
        }
    }

    state.save_session();
    Ok(())
}
