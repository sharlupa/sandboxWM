//! Keyboard focus targets (Wayland or X11) and per-monitor focus management.

use std::borrow::Cow;

use smithay::backend::input::KeyState;
use smithay::desktop::{PopupKind, Window};
use smithay::input::Seat;
use smithay::input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Rectangle, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::xwayland::X11Surface;

use crate::state::AppState;

#[derive(Debug, Clone)]
pub enum KeyboardFocusTarget {
    Wayland(WlSurface),
    X11 {
        x11: X11Surface,
        surface: Option<WlSurface>,
    },
}

impl PartialEq for KeyboardFocusTarget {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Wayland(a), Self::Wayland(b)) => a == b,
            // Compare surface presence too so `surface_associated` transitions
            // focus from X11-only (SetInputFocus/WM_TAKE_FOCUS) to X11 + wl_keyboard.enter.
            (
                Self::X11 {
                    x11: a,
                    surface: sa,
                },
                Self::X11 {
                    x11: b,
                    surface: sb,
                },
            ) => a == b && sa.is_some() == sb.is_some(),
            _ => false,
        }
    }
}

impl KeyboardFocusTarget {
    pub fn for_window(window: &Window) -> Option<Self> {
        match window.x11_surface() {
            // Immediately focus X11 windows even before wl_surface is associated:
            // Wine/Proton/Unity games require X11 SetInputFocus / WM_TAKE_FOCUS
            // right on MapWindow, otherwise Unity pauses at frame 1 (runInBackground=false).
            Some(x11) => Some(Self::X11 {
                x11: x11.clone(),
                surface: x11.wl_surface(),
            }),
            None => window.wl_surface().map(|s| Self::Wayland(s.into_owned())),
        }
    }

    pub fn surface(&self) -> Option<WlSurface> {
        self.wl_surface().map(Cow::into_owned)
    }

    pub fn is_window(&self, window: &Window) -> bool {
        match self {
            Self::X11 { x11, .. } => window.x11_surface() == Some(x11),
            Self::Wayland(surface) => window.wl_surface().as_deref() == Some(surface),
        }
    }
}

impl From<WlSurface> for KeyboardFocusTarget {
    fn from(surface: WlSurface) -> Self {
        Self::Wayland(surface)
    }
}

impl From<PopupKind> for KeyboardFocusTarget {
    fn from(popup: PopupKind) -> Self {
        Self::Wayland(popup.wl_surface().clone())
    }
}

impl From<KeyboardFocusTarget> for WlSurface {
    fn from(target: KeyboardFocusTarget) -> Self {
        match target {
            KeyboardFocusTarget::Wayland(surface) => surface,
            KeyboardFocusTarget::X11 { x11, surface } => surface
                .or_else(|| x11.wl_surface())
                .expect("X11 focus target converted to WlSurface before surface_associated"),
        }
    }
}

impl IsAlive for KeyboardFocusTarget {
    fn alive(&self) -> bool {
        match self {
            Self::Wayland(surface) => surface.alive(),
            Self::X11 { x11, .. } => x11.alive(),
        }
    }
}

impl WaylandFocus for KeyboardFocusTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            Self::Wayland(surface) => Some(Cow::Borrowed(surface)),
            Self::X11 { x11, surface } => surface
                .as_ref()
                .map(Cow::Borrowed)
                .or_else(|| x11.wl_surface().map(Cow::Owned)),
        }
    }
}

impl KeyboardTarget<AppState> for KeyboardFocusTarget {
    fn enter(
        &self,
        seat: &Seat<AppState>,
        data: &mut AppState,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::enter(surface, seat, data, keys, serial),
            Self::X11 { x11, .. } => KeyboardTarget::enter(x11, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<AppState>, data: &mut AppState, serial: Serial) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::leave(surface, seat, data, serial),
            Self::X11 { x11, .. } => KeyboardTarget::leave(x11, seat, data, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<AppState>,
        data: &mut AppState,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        match self {
            Self::Wayland(surface) => {
                KeyboardTarget::key(surface, seat, data, key, state, serial, time)
            }
            Self::X11 { x11, .. } => KeyboardTarget::key(x11, seat, data, key, state, serial, time),
        }
    }

    fn modifiers(
        &self,
        seat: &Seat<AppState>,
        data: &mut AppState,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(surface) => {
                KeyboardTarget::modifiers(surface, seat, data, modifiers, serial)
            }
            Self::X11 { x11, .. } => KeyboardTarget::modifiers(x11, seat, data, modifiers, serial),
        }
    }
}

pub(crate) fn is_transient_child_of(child: &Window, parent: &Window) -> bool {
    if child == parent {
        return false;
    }
    if let (Some(ct), Some(ps)) = (child.toplevel(), parent.wl_surface()) {
        if ct.parent().as_ref() == Some(ps.as_ref()) {
            return true;
        }
    }
    if let (Some(cx), Some(px)) = (child.x11_surface(), parent.x11_surface()) {
        if cx.is_transient_for() == Some(px.window_id()) {
            return true;
        }
    }
    false
}

impl AppState {
    pub fn deactivate_all_windows(&mut self) {
        self.pending_x11_focus = None;
        let windows: Vec<Window> = self.space.elements().cloned().collect();
        for w in &windows {
            if let Some(toplevel) = w.toplevel() {
                let mut changed = false;
                toplevel.with_pending_state(|state| {
                    if state.states.contains(xdg_toplevel::State::Activated) {
                        state.states.unset(xdg_toplevel::State::Activated);
                        changed = true;
                    }
                });
                w.set_activated(false);
                if changed && toplevel.is_initial_configure_sent() {
                    toplevel.send_configure();
                }
            } else if let Some(x11) = w.x11_surface() {
                if x11.is_override_redirect() {
                    continue;
                }
                let _ = x11.set_activated(false);
                w.set_activated(false);
            }
        }
        self.sync_toplevel_protocols();
        self.needs_render = true;
    }

    /// Set keyboard focus to a specific normal toplevel window.
    pub fn focus_window(&mut self, window: &Window) {
        if self.locked || self.exclusive_layer_focus() {
            return;
        }
        if window
            .x11_surface()
            .is_some_and(|x| x.is_override_redirect())
        {
            return;
        }

        // Select the window's workspace/output so per-monitor fullscreen and layout state match.
        let win_ws = self.workspace_of_window(window);
        if self.is_workspace_visible(win_ws) {
            self.select_workspace_slot(win_ws);
            if let Some(out) = self.output_for_workspace(win_ws) {
                self.focused_output = Some(out.name());
            }
        }

        // Only exit fullscreen on THIS workspace if focusing a non-transient window on the same workspace.
        if let Some(fs) = self.fullscreen_window() {
            if &fs != window && !is_transient_child_of(window, &fs) {
                self.set_fullscreen(&fs, false);
            }
        }

        // Check actual keyboard focus AND whether wl_surface association matches,
        // so `surface_associated` still completes `wl_keyboard.enter` handoff.
        let already_focused = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .is_some_and(|focused| {
                focused.is_window(window)
                    && (window.x11_surface().is_none()
                        || matches!(&focused, KeyboardFocusTarget::X11 { surface, .. } if surface.is_some() == window.wl_surface().is_some()))
            });

        self.space.raise_element(window, true);
        if self.layout_mode == crate::state::LayoutMode::Tiling && self.fullscreen.is_none() {
            let floating: Vec<_> = self
                .space
                .elements()
                .filter(|w| self.floating_windows.contains_key(*w))
                .cloned()
                .collect();
            for w in floating {
                self.space.raise_element(&w, false);
            }
        }
        // Keep X11 override-redirect popups above floating windows.
        let or_windows: Vec<_> = self
            .space
            .elements()
            .filter(|w| w.x11_surface().is_some_and(|x| x.is_override_redirect()))
            .cloned()
            .collect();
        for w in or_windows {
            self.space.raise_element(&w, false);
        }

        if already_focused {
            self.sync_x11_stacking();
            self.needs_render = true;
            return;
        }

        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        let windows: Vec<Window> = self.space.elements().cloned().collect();
        for w in &windows {
            let is_target = w == window;
            if let Some(toplevel) = w.toplevel() {
                let mut changed = false;
                toplevel.with_pending_state(|state| {
                    let already = state.states.contains(xdg_toplevel::State::Activated);
                    if is_target && !already {
                        state.states.set(xdg_toplevel::State::Activated);
                        changed = true;
                    } else if !is_target && already {
                        state.states.unset(xdg_toplevel::State::Activated);
                        changed = true;
                    }
                });
                w.set_activated(is_target);
                if changed && toplevel.is_initial_configure_sent() {
                    toplevel.send_configure();
                }
            } else if let Some(x11) = w.x11_surface() {
                if x11.is_override_redirect() {
                    continue;
                }
                let _ = x11.set_activated(is_target);
                w.set_activated(is_target);
            }
        }

        if let Some(target) = crate::focus::KeyboardFocusTarget::for_window(window) {
            self.pending_x11_focus = match &target {
                KeyboardFocusTarget::X11 { x11, surface: None } => Some(x11.clone()),
                _ => None,
            };
            if let Some(kbd) = self.seat.get_keyboard() {
                kbd.set_focus(self, Some(target), serial);
            }
        } else {
            self.pending_x11_focus = window.x11_surface().cloned();
            if let Some(kbd) = self.seat.get_keyboard() {
                kbd.set_focus(self, None, serial);
            }
        }

        self.sync_x11_stacking();
        self.sync_toplevel_protocols();
        self.needs_render = true;
    }

    /// Move focus to the next or previous window on the focused workspace.
    pub fn focus_next(&mut self, forward: bool) {
        let ws_idx = self.active_workspace;
        let windows: Vec<Window> = self
            .space
            .elements()
            .filter(|w| {
                !w.x11_surface().is_some_and(|x| x.is_override_redirect())
                    && self.workspace_of_window(w) == ws_idx
            })
            .cloned()
            .collect();
        if windows.is_empty() {
            return;
        }
        let ordered: Vec<Window> = match &self.tile_tree {
            Some(tree) => {
                let mut v: Vec<Window> = tree
                    .windows()
                    .into_iter()
                    .filter(|w| windows.contains(w))
                    .collect();
                let rest: Vec<Window> =
                    windows.iter().filter(|w| !v.contains(w)).cloned().collect();
                v.extend(rest);
                v
            }
            None => windows,
        };
        let current = self.get_focused_window();
        let next_idx = match current.and_then(|c| ordered.iter().position(|w| *w == c)) {
            Some(idx) if forward => (idx + 1) % ordered.len(),
            Some(idx) => (idx + ordered.len() - 1) % ordered.len(),
            None => 0,
        };
        let target = ordered[next_idx].clone();
        self.focus_window(&target);
    }

    /// Finds the nearest window in `(dx, dy)` without wrapping.
    pub fn neighbor_in_direction(&self, current: &Window, dx: f64, dy: f64) -> Option<Window> {
        let cur = self.space.element_geometry(current)?;
        let center = |r: Rectangle<i32, Logical>| {
            (
                r.loc.x as f64 + r.size.w as f64 * 0.5,
                r.loc.y as f64 + r.size.h as f64 * 0.5,
            )
        };
        let (cx, cy) = center(cur);
        self.space
            .elements()
            .filter(|w| **w != *current)
            .filter(|w| !w.x11_surface().is_some_and(|x| x.is_override_redirect()))
            .filter_map(|w| {
                let (x, y) = center(self.space.element_geometry(w)?);
                let along = (x - cx) * dx + (y - cy) * dy;
                let across = ((x - cx) * dy - (y - cy) * dx).abs();
                (along > 1.0).then(|| (w.clone(), along + across * 2.0))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(w, _)| w)
    }

    pub fn focus_direction(&mut self, dx: f64, dy: f64) {
        let Some(current) = self.get_focused_window() else {
            self.focus_next(true);
            return;
        };
        match self.neighbor_in_direction(&current, dx, dy) {
            Some(w) => self.focus_window(&w),
            None => self.focus_next(dx + dy > 0.0),
        }
    }

    pub fn focus_output_next(&mut self) {
        let outputs: Vec<_> = self.space.outputs().cloned().collect();
        if outputs.len() <= 1 {
            return;
        }
        let cur = self.focused_output();
        let idx = cur
            .and_then(|c| outputs.iter().position(|o| *o == c))
            .map(|i| (i + 1) % outputs.len())
            .unwrap_or(0);
        let next_out = outputs[idx].clone();
        let next_name = next_out.name();
        let next_geo = self.output_geometry(&next_out);
        if let Some(ws_idx) = self.workspace_for_output(&next_name) {
            self.focused_output = Some(next_name);
            self.select_workspace_slot(ws_idx);
            let target = self
                .fullscreen_window()
                .or_else(|| {
                    self.space
                        .elements()
                        .rev()
                        .find(|w| {
                            !w.x11_surface().is_some_and(|x| x.is_override_redirect())
                                && self.workspace_of_window(w) == ws_idx
                        })
                        .cloned()
                });
            if let Some(w) = target {
                self.focus_window(&w);
            } else if !self.locked {
                self.deactivate_all_windows();
                if let Some(kbd) = self.seat.get_keyboard() {
                    kbd.set_focus(
                        self,
                        None,
                        smithay::utils::SERIAL_COUNTER.next_serial(),
                    );
                }
            }
            self.ext_workspace_changed();
        }
        if self.config.general.cursor_warp {
            self.pointer_location = (
                next_geo.loc.x as f64 + next_geo.size.w as f64 * 0.5,
                next_geo.loc.y as f64 + next_geo.size.h as f64 * 0.5,
            )
                .into();
            self.queue_pointer_refresh();
            self.needs_render = true;
        }
    }

    pub fn move_focused_to_output_next(&mut self) {
        let Some(win) = self.get_focused_window() else {
            return;
        };
        let outputs: Vec<_> = self.space.outputs().cloned().collect();
        if outputs.len() <= 1 {
            return;
        }
        let cur_ws = self.workspace_of_window(&win);
        let cur_out = self
            .output_for_workspace(cur_ws)
            .or_else(|| self.focused_output());
        let idx = cur_out
            .and_then(|c| outputs.iter().position(|o| *o == c))
            .map(|i| (i + 1) % outputs.len())
            .unwrap_or(0);
        let next_out = &outputs[idx];
        let Some(target_ws) = self.workspace_for_output(&next_out.name()) else {
            return;
        };
        self.move_window_to_workspace(&win, target_ws);
        self.focus_window(&win);
    }

    pub fn get_focused_window(&self) -> Option<Window> {
        let kbd = self.seat.get_keyboard()?;
        if let Some(focus) = kbd.current_focus() {
            return self.space.elements().find(|w| focus.is_window(w)).cloned();
        }
        let pending = self.pending_x11_focus.as_ref()?;
        self.space
            .elements()
            .find(|w| w.x11_surface() == Some(pending))
            .cloned()
    }
}
