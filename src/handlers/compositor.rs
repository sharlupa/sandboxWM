//! wl_compositor (коммиты поверхностей) и буферы: wl_shm, linux-dmabuf,
//! wp_viewporter.

use smithay::input::pointer::CursorImageStatus;
use smithay::reexports::wayland_server::Client;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{CompositorClientState, CompositorHandler, CompositorState};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shm::{ShmHandler, ShmState};

use crate::state::{AppState, ClientState, LayoutMode};

impl CompositorHandler for AppState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Обычные Wayland-клиенты несут ClientState, а клиент XWayland —
        // XWaylandClientData (его создаёт smithay при XWayland::spawn).
        // Раньше unwrap() здесь ронял композитор (SIGABRT в global_bind),
        // как только Xwayland подключался к композитору.
        if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        if let Some(data) = client.get_data::<ClientState>() {
            return &data.compositor_state;
        }
        static FALLBACK: std::sync::OnceLock<CompositorClientState> = std::sync::OnceLock::new();
        FALLBACK.get_or_init(CompositorClientState::default)
    }
    fn new_surface(&mut self, surface: &WlSurface) {
        super::sync::wait_for_buffers(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        self.update_surface_scale(surface);
        // Поверхность курсора: wl_surface.offset сдвигает hotspot.
        if let CursorImageStatus::Surface(cursor) = &self.cursor_status {
            if cursor == surface {
                crate::cursor::apply_hotspot_delta(surface);
                self.needs_render = true;
            }
        }
        self.popup_manager.commit(surface);
        self.popup_manager.cleanup();
        // Обновляем буферы рендера
        smithay::backend::renderer::utils::on_commit_buffer_handler::<Self>(surface);

        // Панель/фон/лаунчер (layer-shell).
        if self.layer_commit(surface) {
            return;
        }

        self.activate_pending_constraint(surface);

        // Найдём окно, которому принадлежит эта поверхность, и обновим его bbox.
        // ВАЖНО: recalculate_layout() здесь НЕ вызываем — это создаёт петлю
        // commit → configure → commit → ... (~30–40% CPU на простое рабочем столе,
        // т.к. мигание курсора терминала триггерит commit). Тайловые позиции
        // выставляются в new_toplevel / remove_window_common и отложенной
        // раскладкой (layout_dirty).
        let root = crate::input::constraints::root_surface(surface);
        let mut found = None;
        for window in self.space.elements() {
            if window.wl_surface().as_deref() == Some(&root) {
                found = Some(window.clone());
                break;
            }
        }
        if found.is_none() {
            // Окно скрытого рабочего стола: на экране его нет, но ответ на
            // configure засчитываем, иначе после возврата ему не уйдёт новый.
            if let Some(window) =
                self.find_hidden_window(|w| w.wl_surface().as_deref() == Some(&root))
            {
                window.on_commit();
                self.pending_configures.remove(&window);
                return;
            }
        }
        if let Some(window) = found {
            let bbox = window.bbox();
            window.on_commit();
            let has_buffer = window.bbox().size.w > 0 && window.bbox().size.h > 0;
            if has_buffer {
                self.detect_floating(&window);
            } else if window
                .toplevel()
                .is_some_and(|t| !t.is_initial_configure_sent())
            {
                // Run pre-buffer floating/rule detection so the very first configure
                // carries the final floating or tiled size.
                self.detect_floating(&window);
                if !self.floating_windows.contains_key(&window) {
                    // Re-check once buffer/min_size/title arrives on buffer commit.
                    self.floating_checked.remove(&window);
                }
            }
            if let Some(toplevel) = window.toplevel()
                && !toplevel.is_initial_configure_sent()
            {
                let is_focused = self.get_focused_window().as_ref() == Some(&window);
                let out = self.window_output(&window);
                let bounds = out
                    .as_ref()
                    .map(|o| self.usable_area_for_output(o).size)
                    .unwrap_or_else(|| self.usable_area().size);
                toplevel.with_pending_state(|s| {
                    s.bounds = Some(bounds);
                    s.decoration_mode = Some(
                        smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode::ServerSide,
                    );
                    if is_focused {
                        s.states.set(
                            smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated,
                        );
                    } else {
                        s.states.unset(
                            smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated,
                        );
                    }
                });
                toplevel.send_configure();
                self.pending_configures.insert(window.clone());
            }
            // Окно впервые отрисовалось или сменило размер — под курсором
            // теперь, может быть, оно. Полноэкранное окно (игра) получает
            // указатель, как только у него появилась поверхность: раньше, чем
            // захватит мышь и вернёт курсор в центр. Иначе `enter` приходил
            // позже, и XWayland переносил X-курсор игры к курсору композитора.
            let pointer_elsewhere = self.is_fullscreen(&window)
                && self.seat.get_pointer().is_some_and(|p| {
                    p.current_focus()
                        .is_none_or(|s| &crate::input::constraints::root_surface(&s) != surface)
                });
            if window.bbox() != bbox || pointer_elsewhere {
                self.queue_pointer_refresh();
            }
            // Client has committed a buffer, meaning it has processed the last
            // configure event. We can send new configure events to it now.
            self.pending_configures.remove(&window);
            if self.x11_stacking_dirty && window.x11_surface().is_some() {
                self.x11_stacking_dirty = false;
                self.sync_x11_stacking();
            }
            // Размер, отложенный backpressure-ом (например, сосед закрылся,
            // пока клиент ещё не ответил на прошлый configure), уходит сейчас:
            // иначе окно так и оставалось старого размера.
            if let Some(toplevel) = window.toplevel() {
                if toplevel.is_initial_configure_sent() && toplevel.has_pending_changes() {
                    toplevel.send_configure();
                    self.pending_configures.insert(window.clone());
                }
            }
            // Окно перерисовалось в размер тайла — ставим его ровно в тайл.
            self.reposition_tiled_window(&window);

            let is_or = window
                .x11_surface()
                .map_or(false, |x| x.is_override_redirect());
            let size = window.geometry().size;
            if !is_or && size.w > 1 && size.h > 1 {
                let win_ws = self.workspace_of_window(&window);
                self.with_workspace(win_ws, |s| {
                    if s.pieces_of(&window).next().is_none() {
                        // Первый настоящий буфер: в физике окно получает тело
                        // (или сохранённое место из сессии); в тайлинге —
                        // только сохранённое место на будущее.
                        if s.layout_mode == LayoutMode::Physics && s.transition.is_none() {
                            s.physics_spawn_window(&window);
                        } else if s.restorer.is_some() {
                            s.restore_window_for_later(&window);
                        }
                    } else {
                        // Клиент сменил размер — коллайдер следует за окном.
                        s.physics_window_resized(&window);
                    }
                });
            }

            // During active resize: do NOT call apply_window_geometry or
            // recalculate_layout here (commit → configure → commit loop).
            self.sync_toplevel_protocols();
        }

        // Новый буфер — экран нужно перерисовать.
        self.needs_render = true;
    }
}

smithay::delegate_compositor!(AppState);

impl BufferHandler for AppState {
    fn buffer_destroyed(
        &mut self,
        _buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    ) {
    }
}

impl smithay::wayland::dmabuf::DmabufHandler for AppState {
    fn dmabuf_state(&mut self) -> &mut smithay::wayland::dmabuf::DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &smithay::wayland::dmabuf::DmabufGlobal,
        _dmabuf: smithay::backend::allocator::dmabuf::Dmabuf,
        notifier: smithay::wayland::dmabuf::ImportNotifier,
    ) {
        // We accept all dmabufs. The actual GPU import is done lazily by the GLES
        // renderer's EGL buffer reader (set up via bind_wl_display) when the
        // client attaches this buffer to a surface and commits it — so there is
        // no renderer to test against here.
        let _ = notifier.successful::<AppState>();
    }
}

impl ShmHandler for AppState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}
smithay::delegate_shm!(AppState);
smithay::delegate_dmabuf!(AppState);
smithay::delegate_viewporter!(AppState);
