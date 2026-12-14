// XWayland-интеграция: спавн Xwayland и XWM (X11 window manager).
// X11-окна (Steam и другие) становятся обычными Window в Space и участвуют
// в тайлинге и физике наравне с Wayland-клиентами.

use std::process::Stdio;

use smithay::desktop::Window;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::{
    X11Surface, X11Wm, XWayland, XWaylandClientData, XWaylandEvent, XwmHandler,
    xwm::{Reorder, ResizeEdge, WmWindowProperty, WmWindowType, XwmId},
};

use crate::state::{AppState, FloatingDragMode, LayoutMode};

fn x11_wants_floating(surface: &X11Surface) -> bool {
    surface.is_transient_for().is_some()
        || surface.is_popup()
        || matches!(
            surface.window_type(),
            Some(
                WmWindowType::Dialog
                    | WmWindowType::Utility
                    | WmWindowType::Splash
                    | WmWindowType::Toolbar
                    | WmWindowType::Menu
                    | WmWindowType::DropdownMenu
                    | WmWindowType::PopupMenu
                    | WmWindowType::Tooltip
                    | WmWindowType::Notification
            )
        )
        || surface
            .min_size()
            .is_some_and(|min| min.w > 0 && min.h > 0 && surface.max_size() == Some(min))
}

impl XWaylandShellHandler for AppState {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    /// X11-окно связано со своей wl_surface: только теперь указатель может на
    /// него войти (вступает в силу на коммите — фокус пересчитается после
    /// обработки клиентов).
    fn surface_associated(&mut self, _xwm: XwmId, _wl_surface: WlSurface, surface: X11Surface) {
        if let Some(window) = self.x11_window(&surface)
            && (self.pending_x11_focus.as_ref() == Some(&surface)
                || self.get_focused_window().as_ref() == Some(&window))
        {
            self.focus_window(&window);
        }
        self.queue_pointer_refresh();
        self.needs_render = true;
    }
}
smithay::delegate_xwayland_shell!(AppState);

impl XwmHandler for AppState {
    fn disconnected(&mut self, _xwm: XwmId) {
        // Clear xwm BEFORE remove_window_common so we never attempt X11 calls
        // (such as sync_x11_stacking) on the dead connection.
        self.xwm = None;
        self.last_x11_stacking.clear();
        self.x11_stacking_dirty = false;
        let mut x11_windows: Vec<Window> = self
            .space
            .elements()
            .filter(|w| w.x11_surface().is_some())
            .cloned()
            .collect();
        for ws in &self.workspaces {
            x11_windows.extend(ws.windows.iter().filter(|w| w.x11_surface().is_some()).cloned());
        }
        for w in x11_windows {
            self.remove_window_common(&w);
        }
        self.xwayland_client = None;
        self.pending_x11_focus = None;
        self.xdisplay = None;
        self.xwayland_retry = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        eprintln!("[xwayland] connection lost; scheduling restart");
    }

    fn allow_selection_access(
        &mut self,
        _xwm: XwmId,
        _selection: smithay::wayland::selection::SelectionTarget,
    ) -> bool {
        if self.locked {
            return false;
        }
        let kbd_x11 = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .is_some_and(|f| matches!(f, crate::focus::KeyboardFocusTarget::X11 { .. }));
        let ptr_x11 = self
            .pointer_focus
            .as_ref()
            .and_then(|(s, _)| self.window_for_surface(s))
            .is_some_and(|w| w.x11_surface().is_some());
        kbd_x11 || self.pending_x11_focus.is_some() || ptr_x11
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
        if self.x11_window(&surface).is_some() {
            return;
        }
        if let Err(e) = surface.set_mapped(true) {
            eprintln!("[xwayland] set_mapped failed: {e:?}");
            return;
        }
        let out = self.focused_output();
        let ws_idx = out
            .as_ref()
            .and_then(|o| self.workspace_for_output(&o.name()))
            .unwrap_or(self.active_workspace);
        // Игры (SDL, Wine) ставят _NET_WM_STATE_FULLSCREEN ещё до map или
        // просто создают окно размером с экран — такое окно сразу становится
        // полноэкранным, а не встаёт в тайл/падает телом.
        let screen_geo = out
            .as_ref()
            .map(|o| self.output_geometry(o))
            .unwrap_or_else(|| self.output_rect());
        let geo = surface.geometry();
        let wants_fullscreen = surface.is_fullscreen()
            || (geo.size.w >= screen_geo.size.w
                && geo.size.h >= screen_geo.size.h
                && (geo.loc == screen_geo.loc || geo.loc == (0, 0).into()));
        let class = surface.class();
        let instance = surface.instance();
        let title = surface.title();
        let rules = self.config.match_window_rules(&class, &instance, &title, true);
        let wants_floating = rules.floating.unwrap_or_else(|| x11_wants_floating(&surface));

        let window = Window::new_x11_window(surface);
        self.window_workspace.insert(window.clone(), ws_idx);
        self.space.map_element(window.clone(), (0, 0), true);
        self.x11_stacking_dirty = true;

        if !wants_floating || wants_fullscreen {
            let area = out
                .as_ref()
                .map(|o| self.tiling_area_for_output(o))
                .unwrap_or_else(|| self.tiling_area());
            let focused = self
                .get_focused_window()
                .filter(|f| self.workspace_of_window(f) == ws_idx);
            self.with_workspace(ws_idx, |s| {
                if let Some(tree) = s.tile_tree.take() {
                    let target = focused.unwrap_or_else(|| window.clone());
                    s.tile_tree = Some(tree.insert(&target, window.clone(), area));
                } else {
                    s.tile_tree = Some(crate::tiling::TileNode::Leaf(window.clone()));
                }
            });
        }
        if !wants_fullscreen {
            self.detect_floating(&window);
        }

        // В физике тело появится в commit(), когда клиент отрисует буфер.
        if self.with_workspace(ws_idx, |s| s.layout_mode == LayoutMode::Tiling) {
            self.recalculate_layout();
        }

        // Поверх полноэкранного окна новое не выскакивает (см. new_toplevel).
        let final_ws = self.workspace_of_window(&window);
        let has_fs = self
            .output_for_workspace(final_ws)
            .and_then(|o| self.fullscreen_on_output(&o))
            .is_some();
        if wants_fullscreen {
            self.set_fullscreen(&window, true);
        } else if has_fs && self.is_workspace_visible(final_ws) {
            self.with_workspace(final_ws, |s| s.place_fullscreen_window());
        } else if !self.exclusive_layer_focus() && self.is_workspace_visible(final_ws) {
            self.focus_window(&window);
        }
        self.sync_x11_stacking();
        // Keep dirty until first commit (after MapNotify registers the window in Smithay's XWM stack).
        self.x11_stacking_dirty = true;
        self.sync_toplevel_protocols();
        self.queue_pointer_refresh();
        self.needs_render = true;
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        if self.x11_window(&surface).is_some() {
            return;
        }
        // Меню/тултипы/сплэши: кладём как есть, без тайлинга и без фокуса.
        let geo = surface.geometry();
        let out = self
            .output_at(geo.loc.to_f64())
            .or_else(|| self.focused_output());
        let ws_idx = out
            .as_ref()
            .and_then(|o| self.workspace_for_output(&o.name()))
            .unwrap_or(self.active_workspace);
        let window = Window::new_x11_window(surface);
        self.window_workspace.insert(window.clone(), ws_idx);
        self.space.map_element(window, geo.loc, true);
        self.x11_stacking_dirty = true;
        // Keep visible CEF popups above their parent in both compositor and X11.
        self.sync_x11_stacking();
        self.sync_toplevel_protocols();
        self.queue_pointer_refresh();
        self.needs_render = true;
    }

    fn unmapped_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        self.unmap_x11_surface(surface, true);
    }

    fn destroyed_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        self.unmap_x11_surface(surface, false);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        // До map — честно отвечаем на запрос размера, чтобы клиент не завис.
        let window = self.x11_window(&surface);
        let mapped = window.is_some();
        if crate::input::debug_pointer() {
            eprintln!(
                "[pointer] x11 configure request {:?} {:?}x{:?} mapped={mapped} now={:?}",
                (x, y),
                w,
                h,
                surface.geometry()
            );
        }
        if !mapped {
            let mut geo = surface.geometry();
            if let Some(x) = x {
                geo.loc.x = x;
            }
            if let Some(y) = y {
                geo.loc.y = y;
            }
            if let Some(w) = w {
                geo.size.w = (w as i32).clamp(1, 16384);
            }
            if let Some(h) = h {
                geo.size.h = (h as i32).clamp(1, 16384);
            }
            let _ = surface.configure(geo);
        } else if let Some(window) = window
            && self.floating_windows.contains_key(&window)
            && !self.is_fullscreen(&window)
            && !self.maximized_windows.contains_key(&window)
            && self.with_workspace(self.workspace_of_window(&window), |s| {
                s.layout_mode == LayoutMode::Tiling
            })
        {
            let cur = self.floating_windows.get(&window).copied().unwrap_or_default();
            let mut geo = cur;
            if let Some(x) = x {
                geo.loc.x = x;
            }
            if let Some(y) = y {
                geo.loc.y = y;
            }
            if let Some(w) = w {
                geo.size.w = (w as i32).clamp(64, 16384);
            }
            if let Some(h) = h {
                geo.size.h = (h as i32).clamp(64, 16384);
            }
            let constrained = self.constrain_floating(&window, geo);
            self.floating_windows.insert(window.clone(), constrained);
            self.space.map_element(window, constrained.loc, false);
            let _ = surface.configure(constrained);
            self.needs_render = true;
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
        above: Option<u32>,
    ) {
        // Override-redirect окна двигают себя сами (меню Steam и т.п.).
        // ВАЖНО: не вызывать здесь `sync_x11_stacking()` — X11 только что
        // сообщил о своём порядке стека; обратный `update_stacking_order_downwards`
        // вызывает бесконечный цикл `ConfigureNotify ↔ ConfigureWindow` и вешает WM.
        if surface.is_override_redirect() {
            let window = self
                .space
                .elements()
                .find(|w| w.x11_surface() == Some(&surface))
                .cloned();
            if let Some(window) = window {
                let above_idx = above.and_then(|above_id| {
                    self.space.elements().position(|w| {
                        w.x11_surface().is_some_and(|x| {
                            x.window_id() == above_id || x.mapped_window_id() == Some(above_id)
                        })
                    })
                });
                if let Some(idx) = above_idx {
                    let above_list: Vec<Window> = self
                        .space
                        .elements()
                        .skip(idx + 1)
                        .filter(|w| *w != &window)
                        .cloned()
                        .collect();
                    self.space.map_element(window.clone(), geometry.loc, true);
                    for w in above_list {
                        self.space.raise_element(&w, false);
                    }
                } else {
                    self.space.map_element(window, geometry.loc, false);
                }
                self.queue_pointer_refresh();
                self.needs_render = true;
            }
        }
    }

    fn property_notify(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        property: WmWindowProperty,
    ) {
        let Some(window) = self.x11_window(&surface) else {
            return;
        };
        match property {
            WmWindowProperty::WindowType
            | WmWindowProperty::TransientFor
            | WmWindowProperty::NormalHints => {
                self.floating_checked.remove(&window);
                self.detect_floating(&window);
            }
            WmWindowProperty::Title | WmWindowProperty::Class => {
                self.sync_toplevel_protocols();
                self.needs_render = true;
            }
            _ => {}
        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        if let Some(window) = self.x11_window(&surface) {
            self.set_maximized(&window, true);
        }
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        if let Some(window) = self.x11_window(&surface) {
            self.set_maximized(&window, false);
        }
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        _button: u32,
        edges: ResizeEdge,
    ) {
        if self.locked || surface.is_override_redirect() {
            return;
        }
        let Some(window) = self.x11_window(&surface) else {
            return;
        };
        let ws_idx = self.workspace_of_window(&window);
        if self.with_workspace(ws_idx, |s| s.layout_mode) != LayoutMode::Tiling
            || self.is_fullscreen(&window)
        {
            return;
        }
        let left = matches!(
            edges,
            ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
        );
        let top = matches!(
            edges,
            ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
        );
        if let Some(rect) = self.floating_windows.get(&window).copied() {
            self.focus_window(&window);
            self.floating_drag = Some((
                window,
                self.pointer_location,
                rect,
                FloatingDragMode::Resize { left, top },
            ));
            self.cursor_status = smithay::input::pointer::CursorImageStatus::Named(
                if left == top {
                    smithay::input::pointer::CursorIcon::NwseResize
                } else {
                    smithay::input::pointer::CursorIcon::NeswResize
                },
            );
            self.needs_render = true;
        } else {
            self.resize_window = Some(window);
            self.resize_start_ptr = Some((self.pointer_location.x, self.pointer_location.y));
            self.resize_edges = Some((left, top));
        }
    }

    fn move_request(&mut self, _xwm: XwmId, surface: X11Surface, _button: u32) {
        if self.locked || surface.is_override_redirect() {
            return;
        }
        let Some(window) = self.x11_window(&surface) else {
            return;
        };
        let ws_idx = self.workspace_of_window(&window);
        if self.with_workspace(ws_idx, |s| s.layout_mode) != LayoutMode::Tiling
            || self.is_fullscreen(&window)
        {
            return;
        }
        if !self.floating_windows.contains_key(&window) {
            self.set_tiled_floating(&window, true);
        }
        if let Some(rect) = self.floating_windows.get(&window).copied() {
            self.focus_window(&window);
            self.floating_drag = Some((window, self.pointer_location, rect, FloatingDragMode::Move));
            self.cursor_status = smithay::input::pointer::CursorImageStatus::Named(
                smithay::input::pointer::CursorIcon::Grabbing,
            );
            self.needs_render = true;
        }
    }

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
    fn unmap_x11_surface(&mut self, surface: X11Surface, clear_mapped: bool) {
        if surface.is_override_redirect() {
            if let Some(window) = self.x11_window(&surface) {
                self.window_workspace.remove(&window);
                self.space.unmap_elem(&window);
                self.snapshots.remove(&window);
                self.floating_checked.remove(&window);
                self.pending_configures.remove(&window);
                if self
                    .pointer_grab_target
                    .as_ref()
                    .is_some_and(|t| &t.window == &window)
                {
                    self.pointer_grab_target = None;
                }
                for ws in &mut self.workspaces {
                    ws.windows.retain(|w| w != &window);
                }
                self.x11_stacking_dirty = true;
                self.sync_x11_stacking();
                self.queue_pointer_refresh();
                self.needs_render = true;
            }
            return;
        }
        if let Some(window) = self.x11_window(&surface) {
            self.remove_window_common(&window);
        }
        if clear_mapped {
            let _ = surface.set_mapped(false);
        }
    }

    pub fn sync_x11_stacking(&mut self) {
        if self.xwm.is_none() {
            self.x11_stacking_dirty = false;
            return;
        }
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
        let ids: Vec<u32> = order.iter().map(|x| x.window_id()).collect();
        if !self.x11_stacking_dirty && ids == self.last_x11_stacking {
            return;
        }
        // Circuit breaker: cap X11 restack rate so an event storm can never
        // starve the compositor event loop or block TTY switching.
        let now = std::time::Instant::now();
        if now.duration_since(self.x11_restack_budget.0) >= std::time::Duration::from_secs(1) {
            self.x11_restack_budget = (now, 0);
        }
        if self.x11_restack_budget.1 >= 60 {
            if self.x11_restack_budget.1 == 60 {
                eprintln!("[xwayland] restack rate limit reached (>60/s); throttling");
                self.x11_restack_budget.1 += 1;
            }
            return;
        }
        self.x11_restack_budget.1 += 1;
        if let Some(xwm) = self.xwm.as_mut() {
            let _ = xwm.update_stacking_order_downwards(order.iter());
        }
        self.last_x11_stacking = ids;
        self.x11_stacking_dirty = false;
    }

    pub fn update_xwayland_scale(&self) {
        let Some(client) = self.xwayland_client.as_ref() else {
            return;
        };
        let scale = self
            .space
            .outputs()
            .map(|o| o.current_scale().fractional_scale())
            .fold(1.0_f64, f64::max);
        if let Some(data) = client.get_data::<XWaylandClientData>() {
            data.compositor_state.set_client_scale(scale);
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
                    state.xwayland_client = Some(client.clone());
                    state.update_xwayland_scale();
                    state.xdisplay = Some(display_number);
                    state.xwayland_retry = None;
                    let xdisplay_str = format!(":{display_number}");
                    // Обновляем окружение systemd/dbus, чтобы порталы и
                    // активируемые сервисы тоже видели DISPLAY (без UB от set_var).
                    if state.session.is_some() {
                        if let Ok(child) = std::process::Command::new("dbus-update-activation-environment")
                            .arg("--systemd")
                            .arg(format!("DISPLAY={xdisplay_str}"))
                            .spawn()
                        {
                            state.children.push(child);
                        }
                    }
                    println!("=====> XWayland готов: DISPLAY={xdisplay_str}");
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
