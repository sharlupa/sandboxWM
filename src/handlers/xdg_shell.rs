//! xdg-shell (Wayland toplevels & popups) and xdg-decoration.

use smithay::desktop::{
    PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window,
    find_popup_root_surface, get_popup_toplevel_coords,
};
use smithay::input::{Seat, pointer::Focus};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::utils::{Logical, Rectangle, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    decoration::XdgDecorationHandler,
};

use crate::state::{AppState, FloatingDragMode, LayoutMode};

impl XdgShellHandler for AppState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let out = self.focused_output();
        let ws_idx = out
            .as_ref()
            .and_then(|o| self.workspace_for_output(&o.name()))
            .unwrap_or(self.active_workspace);
        let bounds = out
            .as_ref()
            .map(|o| self.usable_area_for_output(o).size)
            .unwrap_or_else(|| self.usable_area().size);

        surface.with_pending_state(|state| {
            state.bounds = Some(bounds);
            state.decoration_mode = Some(DecorationMode::ServerSide);
            state.states.set(xdg_toplevel::State::Activated);
        });
        // Initial configure is deferred until the client's initial commit in CompositorHandler::commit.

        let window = Window::new_wayland_window(surface);
        self.window_workspace.insert(window.clone(), ws_idx);
        self.space.map_element(window.clone(), (0, 0), true);

        let area = out
            .as_ref()
            .map(|o| self.tiling_area_for_output(o))
            .unwrap_or_else(|| self.tiling_area());
        let ratio = self.config.layout.default_split_ratio;
        let focused = self.get_focused_window().filter(|w| self.workspace_of_window(w) == ws_idx);

        self.with_workspace(ws_idx, |s| {
            if let Some(tree) = s.tile_tree.take() {
                let target = focused.unwrap_or_else(|| window.clone());
                s.tile_tree = Some(tree.insert_with_ratio(&target, window.clone(), area, ratio));
            } else {
                s.tile_tree = Some(crate::tiling::TileNode::Leaf(window.clone()));
            }
        });

        if self.with_workspace(ws_idx, |s| s.layout_mode == LayoutMode::Tiling) {
            self.recalculate_layout();
        }

        let has_fs = out
            .as_ref()
            .and_then(|o| self.fullscreen_on_output(o))
            .is_some();
        if has_fs {
            self.with_workspace(ws_idx, |s| s.place_fullscreen_window());
        } else if !self.exclusive_layer_focus() {
            self.focus_window(&window);
        }
        self.sync_toplevel_protocols();
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for_surface(surface.wl_surface()) {
            self.floating_checked.remove(&window);
            self.detect_floating(&window);
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let is_it = |w: &Window| w.toplevel().is_some_and(|t| t == &surface);
        let window = self
            .space
            .elements()
            .find(|w| is_it(w))
            .cloned()
            .or_else(|| self.find_hidden_window(is_it));
        if let Some(window) = window {
            self.remove_window_common(&window);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, _serial: Serial) {
        if self.locked || self.layout_mode != LayoutMode::Tiling {
            return;
        }
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        if self.is_fullscreen(&window) {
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

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        _serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        if self.locked || self.layout_mode != LayoutMode::Tiling {
            return;
        }
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        if self.is_fullscreen(&window) {
            return;
        }
        let (left, top) = match edges {
            xdg_toplevel::ResizeEdge::TopLeft => (true, true),
            xdg_toplevel::ResizeEdge::TopRight | xdg_toplevel::ResizeEdge::Top => (false, true),
            xdg_toplevel::ResizeEdge::BottomLeft | xdg_toplevel::ResizeEdge::Left => (true, false),
            _ => (false, false),
        };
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

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            surface.with_pending_state(|s| {
                s.states.set(xdg_toplevel::State::Maximized);
            });
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
            return;
        };
        self.set_maximized(&window, true);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            surface.with_pending_state(|s| {
                s.states.unset(xdg_toplevel::State::Maximized);
            });
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
            return;
        };
        self.set_maximized(&window, false);
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        let is_it = |w: &Window| w.toplevel().is_some_and(|t| t == &surface);
        let window = self
            .space
            .elements()
            .find(|w| is_it(w))
            .cloned()
            .or_else(|| self.find_hidden_window(is_it));
        if let Some(wl_out) = output.as_ref()
            && let Some(target_out) = Output::from_resource(wl_out)
            && let Some(target_ws) = self.workspace_for_output(&target_out.name())
            && let Some(ref w) = window
        {
            if self.workspace_of_window(w) != target_ws {
                self.move_window_to_workspace(w, target_ws);
            }
        }
        match window {
            Some(window) => self.set_fullscreen(&window, true),
            None => {
                surface.with_pending_state(|state| {
                    state.states.set(xdg_toplevel::State::Fullscreen);
                });
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
            }
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        let is_it = |w: &Window| w.toplevel().is_some_and(|t| t == &surface);
        let window = self
            .space
            .elements()
            .find(|w| is_it(w))
            .cloned()
            .or_else(|| self.find_hidden_window(is_it));
        if let Some(window) = window {
            self.set_fullscreen(&window, false);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.position_popup(&surface);
        let _ = self
            .popup_manager
            .track_popup(PopupKind::Xdg(surface.clone()));
        let _ = surface.send_configure();
        self.needs_render = true;
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        if self.locked {
            return;
        }
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Some(root_wl) = find_popup_root_surface(&kind).ok() else {
            return;
        };
        let root_surface = self
            .window_for_surface(&root_wl)
            .and_then(|w| w.wl_surface().map(|s| s.into_owned()))
            .or_else(|| {
                // Also support grabs rooted on wlr-layer-shell surfaces (e.g. Waybar menus).
                self.space.outputs().find_map(|o| {
                    smithay::desktop::layer_map_for_output(o)
                        .layer_for_surface(&root_wl, smithay::desktop::WindowSurfaceType::ALL)
                        .map(|l| l.wl_surface().clone())
                })
            });
        let Some(root_surface) = root_surface else {
            return;
        };
        let root = crate::focus::KeyboardFocusTarget::Wayland(root_surface);
        let Ok(mut grab) = self.popup_manager.grab_popup(root, kind, &seat, serial) else {
            return;
        };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.positioner = positioner;
        });
        self.position_popup(&surface);
        surface.send_repositioned(token);
        let _ = surface.send_configure();
        self.needs_render = true;
    }
}
smithay::delegate_xdg_shell!(AppState);

use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;

impl XdgDecorationHandler for AppState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }
}
smithay::delegate_xdg_decoration!(AppState);

impl AppState {
    fn position_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let target = (|| -> Option<Rectangle<i32, Logical>> {
            let root = find_popup_root_surface(&kind).ok()?;
            if let Some(window) = self.window_for_surface(&root) {
                if self.layout_mode != LayoutMode::Tiling {
                    return None;
                }
                let window_geo = self.space.element_geometry(&window)?;
                let output = self.window_output(&window)?;
                let mut target = self.output_geometry(&output);
                target.loc -= get_popup_toplevel_coords(&kind);
                target.loc -= window_geo.loc;
                return Some(target);
            }
            // Layer-shell parent (e.g. Waybar tray menu): clamp to that layer's output.
            for output in self.space.outputs() {
                let map = smithay::desktop::layer_map_for_output(output);
                if let Some(layer) =
                    map.layer_for_surface(&root, smithay::desktop::WindowSurfaceType::ALL)
                {
                    let geo = map.layer_geometry(layer)?;
                    let out_geo = self.output_geometry(output);
                    let mut target = Rectangle::from_size(out_geo.size);
                    target.loc -= get_popup_toplevel_coords(&kind);
                    target.loc -= geo.loc;
                    return Some(target);
                }
            }
            None
        })();
        popup.with_pending_state(|state| {
            state.geometry = match target {
                Some(t) => state.positioner.get_unconstrained_geometry(t),
                None => state.positioner.get_geometry(),
            };
        });
    }
}
