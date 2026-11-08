// XWayland-интеграция: спавн Xwayland и XWM (X11 window manager).
// X11-окна (Steam и другие) становятся обычными Window в Space и участвуют
// в тайлинге и физике наравне с Wayland-клиентами.

use std::process::Stdio;

use smithay::desktop::Window;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::{
    X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler,
    xwm::{Reorder, ResizeEdge, XwmId},
};

use crate::state::{AppState, LayoutMode};

impl XWaylandShellHandler for AppState {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    /// X11-окно связано со своей wl_surface: только теперь указатель может на
    /// него войти (вступает в силу на коммите — фокус пересчитается после
    /// обработки клиентов).
    fn surface_associated(&mut self, _xwm: XwmId, _wl_surface: WlSurface, _surface: X11Surface) {
        self.queue_pointer_refresh();
    }
}
smithay::delegate_xwayland_shell!(AppState);

impl XwmHandler for AppState {
    fn disconnected(&mut self, _xwm: XwmId) {
        self.xdisplay = None;
        self.xwayland_retry = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        eprintln!("[xwayland] connection lost; scheduling restart");
    }

    fn allow_selection_access(
        &mut self,
        _xwm: XwmId,
        _selection: smithay::wayland::selection::SelectionTarget,
    ) -> bool {
        !self.locked
            && self
                .seat
                .get_keyboard()
                .and_then(|k| k.current_focus())
                .is_some_and(|f| matches!(f, crate::focus::KeyboardFocusTarget::X11(_)))
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        ty: smithay::wayland::selection::SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
    ) {
        use smithay::wayland::selection::{
            SelectionTarget, data_device::request_data_device_client_selection,
            primary_selection::request_primary_client_selection,
        };
        if self.locked {
            return;
        }
        let result = match ty {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime_type, fd)
            }
            SelectionTarget::Primary => request_primary_client_selection(&self.seat, mime_type, fd)
                .map_err(|_| {
                    smithay::wayland::selection::data_device::SelectionRequestError::NoSelection
                }),
        };
        if let Err(err) = result {
            eprintln!("[clipboard] selection: {err}");
        }
    }

    fn new_selection(
        &mut self,
        xwm: XwmId,
        ty: smithay::wayland::selection::SelectionTarget,
        mime_types: Vec<String>,
    ) {
        use smithay::wayland::selection::{
            SelectionTarget, data_device::set_data_device_selection,
            primary_selection::set_primary_selection,
        };
        if self.locked {
            return;
        }
        match ty {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display_handle, &self.seat, mime_types, xwm)
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display_handle, &self.seat, mime_types, xwm)
            }
        }
    }

    fn cleared_selection(&mut self, xwm: XwmId, ty: smithay::wayland::selection::SelectionTarget) {
        use smithay::wayland::selection::{
            SelectionTarget,
            data_device::{clear_data_device_selection, current_data_device_selection_userdata},
            primary_selection::{clear_primary_selection, current_primary_selection_userdata},
        };
        match ty {
            SelectionTarget::Clipboard => {
                let ours =
                    current_data_device_selection_userdata(&self.seat).is_some_and(|id| *id == xwm);
                if ours {
                    clear_data_device_selection(&self.display_handle, &self.seat);
                }
            }
            SelectionTarget::Primary => {
                let ours =
                    current_primary_selection_userdata(&self.seat).is_some_and(|id| *id == xwm);
                if ours {
                    clear_primary_selection(&self.display_handle, &self.seat);
                }
            }
        }
    }
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().expect("XWM запрошен до инициализации")
    }

    fn new_window(&mut self, _xwm: XwmId, _surface: X11Surface) {}
    fn new_override_redirect_window(&mut self, _xwm: XwmId, _surface: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        if let Err(e) = surface.set_mapped(true) {
            eprintln!("[xwayland] set_mapped failed: {e:?}");
            return;
        }
        // Игры (SDL, Wine) ставят _NET_WM_STATE_FULLSCREEN ещё до map или
        // просто создают окно размером с экран в его начале — такое окно
        // сразу становится полноэкранным, а не встаёт в тайл/падает телом.
        let screen = self.output_size();
        let geo = surface.geometry();
        let wants_fullscreen = surface.is_fullscreen()
            || (geo.loc == (0, 0).into() && geo.size.w >= screen.w && geo.size.h >= screen.h);
        let window = Window::new_x11_window(surface);
        self.space.map_element(window.clone(), (0, 0), true);
        self.x11_stacking_dirty = true;

        // Как в new_toplevel: вставляем в BSP-дерево всегда, чтобы окно
        // корректно встало в тайл при возврате из физического режима.
        let focused = self.get_focused_window();
        if let Some(tree) = self.tile_tree.take() {
            let target = focused.unwrap_or_else(|| window.clone());
            self.tile_tree = Some(tree.insert(&target, window.clone(), self.tiling_area()));
        } else {
            self.tile_tree = Some(crate::tiling::TileNode::Leaf(window.clone()));
        }

        // В физике тело появится в commit(), когда клиент отрисует буфер.
        if self.layout_mode == LayoutMode::Tiling {
            self.recalculate_layout();
        }

        // Поверх полноэкранного окна новое не выскакивает (см. new_toplevel).
        if wants_fullscreen {
            self.set_fullscreen(&window, true);
        } else if self.fullscreen_window().is_some() {
            self.place_fullscreen_window();
        } else {
            self.focus_window(&window);
        }
        self.needs_render = true;
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        // Меню/тултипы/сплэши: кладём как есть, без тайлинга и без фокуса.
        let geo = surface.geometry();
        let window = Window::new_x11_window(surface);
        self.space.map_element(window, geo.loc, true);
        self.x11_stacking_dirty = true;
        // Keep visible CEF popups above their parent in both compositor and X11.
        self.sync_x11_stacking();
        self.needs_render = true;
    }

    fn unmapped_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let window = self.x11_window(&surface);
        if let Some(window) = window {
            self.remove_window_common(&window);
        }
        if !surface.is_override_redirect() {
            let _ = surface.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, xwm: XwmId, surface: X11Surface) {
        self.unmapped_window(xwm, surface);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        _x: Option<i32>,
        _y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        // До map — честно отвечаем на запрос размера, чтобы клиент не завис.
        // После map размер диктует наш тайлинг/физика.
        let mapped = self.x11_window(&surface).is_some();
        if crate::input::debug_pointer() {
            eprintln!(
                "[pointer] x11 configure request {:?} {:?}x{:?} mapped={mapped} now={:?}",
                (_x, _y),
                w,
                h,
                surface.geometry()
            );
        }
        if !mapped {
            let mut geo = surface.geometry();
            if let Some(w) = w {
                geo.size.w = w as i32;
            }
            if let Some(h) = h {
                geo.size.h = h as i32;
            }
            let _ = surface.configure(geo);
        } else {
            // Отказ по ICCCM: синтетический ConfigureNotify с текущей
            // геометрией, иначе клиент (SDL-игры) ждёт ответа и считает свои
            // размер/позицию не теми, что на экране.
            let _ = surface.configure(None);
        }
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        // Override-redirect окна двигают себя сами (меню Steam и т.п.).
        if surface.is_override_redirect() {
            let window = self
                .space
                .elements()
                .find(|w| w.x11_surface().map(|x| x == &surface).unwrap_or(false))
                .cloned();
            if let Some(window) = window {
                self.space.map_element(window, geometry.loc, true);
                self.sync_x11_stacking();
                self.needs_render = true;
            }
        }
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        _surface: X11Surface,
        _button: u32,
        _edges: ResizeEdge,
    ) {
    }
    fn move_request(&mut self, _xwm: XwmId, _surface: X11Surface, _button: u32) {}

    /// Игры (Wine/Proton) просят _NET_WM_STATE_FULLSCREEN.
    fn fullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        match self.x11_window(&surface) {
            Some(window) => self.set_fullscreen(&window, true),
            None => {
                let _ = surface.set_fullscreen(true);
            }
        }
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        match self.x11_window(&surface) {
            Some(window) => self.set_fullscreen(&window, false),
            None => {
                let _ = surface.set_fullscreen(false);
            }
        }
    }
}

impl AppState {
    /// Synchronize Smithay's visual Space order with XWayland's internal
    /// X11 stacking order. Steam/CEF uses many override-redirect popup windows;
    /// if the two stacks diverge, a popup may be visible on top while X11 sends
    /// the click to the main window underneath it.
    ///
    /// X11-окна скрытых рабочих столов в X-сервере остаются отображёнными —
    /// они уходят в самый низ стека. Иначе XWayland, выбирающий окно для
    /// клика по X-стеку, отдавал клик окну с другого стола (или окну под
    /// полноэкранной игрой).
    ///
    /// Порядок для `update_stacking_order_downwards` — СВЕРХУ ВНИЗ: так
    /// работает его код (документация Smithay утверждает обратное). Раньше
    /// сюда шёл порядок Space снизу вверх, и X-стек получался перевёрнутым:
    /// окно в фокусе (и полноэкранная игра) оказывалось в X внизу, а клики
    /// уходили окнам, лежащим под ним.
    pub fn sync_x11_stacking(&mut self) {
        let visible = self
            .space
            .elements()
            .rev()
            .filter_map(|w| w.x11_surface().cloned());
        let hidden = self
            .workspaces
            .iter()
            .flat_map(|ws| ws.windows.iter())
            .filter_map(|w| w.x11_surface().cloned());
        let order: Vec<smithay::xwayland::X11Surface> = visible.chain(hidden).collect();
        if let Some(xwm) = self.xwm.as_mut() {
            let _ = xwm.update_stacking_order_downwards(order.iter());
        }
    }

    /// Окно X11-поверхности на любом рабочем столе.
    fn x11_window(&self, surface: &X11Surface) -> Option<Window> {
        let is_it = |w: &Window| w.x11_surface() == Some(surface);
        self.space
            .elements()
            .find(|w| is_it(w))
            .cloned()
            .or_else(|| self.find_hidden_window(is_it))
    }
}

/// Спавнит Xwayland и вешает обработчик готовности на event loop.
/// После готовности выставляет $DISPLAY — X11-приложения (Steam) смогут
/// подключаться к встроенному X-серверу.
pub fn spawn_xwayland(
    loop_handle: &smithay::reexports::calloop::LoopHandle<'static, AppState>,
    display_handle: &smithay::reexports::wayland_server::DisplayHandle,
) -> Result<smithay::reexports::calloop::RegistrationToken, Box<dyn std::error::Error>> {
    // SANDBOXWM_XWAYLAND_LOG=<файл>: XWayland пишет в него свой протокол
    // Wayland (WAYLAND_DEBUG=client) — диагностика мыши в X11-играх.
    let debug_log = std::env::var_os("SANDBOXWM_XWAYLAND_LOG")
        .and_then(|path| std::fs::File::create(&path).ok());
    let (envs, stderr) = match debug_log {
        Some(file) => (
            vec![("WAYLAND_DEBUG".to_string(), "client".to_string())],
            Stdio::from(file),
        ),
        None => (Vec::new(), Stdio::null()),
    };
    let (xwayland, client) = XWayland::spawn(
        display_handle,
        None,
        envs,
        true,
        Stdio::null(),
        stderr,
        |_| {},
    )?;

    let lh = loop_handle.clone();
    let token = loop_handle.insert_source(xwayland, move |event, _, state| match event {
        XWaylandEvent::Ready {
            x11_socket,
            display_number,
        } => {
            match X11Wm::start_wm(lh.clone(), x11_socket, client.clone()) {
                Ok(wm) => {
                    state.xwm = Some(wm);
                    state.xdisplay = Some(display_number);
                    state.xwayland_retry = None;
                    unsafe { std::env::set_var("DISPLAY", format!(":{display_number}")) };
                    // Обновляем окружение systemd/dbus, чтобы порталы и
                    // активируемые сервисы тоже видели DISPLAY.
                    if state.session.is_some() {
                        let _ = std::process::Command::new("dbus-update-activation-environment")
                            .arg("--systemd")
                            .arg("DISPLAY")
                            .spawn()
                            .map(|mut child| child.wait());
                    }
                    println!("=====> XWayland готов: DISPLAY=:{display_number}");
                }
                Err(e) => eprintln!("[xwayland] не удалось запустить XWM: {e}"),
            }
        }
        XWaylandEvent::Error => {
            state.xdisplay = None;
            state.xwayland_retry =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
            eprintln!("[xwayland] Xwayland завершился; повторный запуск через секунду");
        }
    })?;

    Ok(token)
}
