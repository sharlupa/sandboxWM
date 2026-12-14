//! Per-monitor workspaces.
//!
//! Each workspace owns its own window list, BSP tree, layout mode, physics world,
//! camera, and fullscreen window. Every connected output displays one active
//! workspace (`active_workspaces[output_name] = ws_idx`). The currently focused
//! output's active workspace (`self.active_workspace`) has its fields swapped into
//! `AppState` for zero-friction access by `sandbox/*`.

use std::collections::HashMap;

use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::utils::{Logical, Size};
use smithay::wayland::seat::WaylandFocus;

use crate::physics::WindowPhysics;
use crate::sandbox::{Piece, SoftPiece};
use crate::state::{AppState, LayoutMode};
use crate::tiling::TileNode;

/// Fullscreen window and its pre-fullscreen logical size.
#[derive(Debug, Clone)]
pub struct Fullscreen {
    pub window: Window,
    pub restore_size: Size<i32, Logical>,
    pub output: String,
}

/// Per-workspace state. The slot for `AppState::active_workspace` is swapped into
/// `AppState`'s direct fields.
pub struct Workspace {
    /// Windows in stack order (when hidden, or tracked alongside `window_workspace`).
    pub windows: Vec<Window>,
    pub focused: Option<Window>,
    pub output: Option<String>,
    pub tile_tree: Option<TileNode>,
    pub layout_mode: LayoutMode,
    pub physics: Option<WindowPhysics>,
    pub pieces: Vec<Piece>,
    pub soft: HashMap<u32, SoftPiece>,
    pub camera_offset: (f64, f64),
    pub target_camera_offset: (f64, f64),
    pub camera_zoom: f64,
    pub saved_camera: (f64, f64, f64),
    pub physics_sizes: HashMap<Window, Size<i32, Logical>>,
    pub fullscreen: Option<Fullscreen>,
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

impl Workspace {
    pub fn new() -> Self {
        Self {
            windows: Vec::new(),
            focused: None,
            output: None,
            tile_tree: None,
            layout_mode: LayoutMode::default(),
            physics: None,
            pieces: Vec::new(),
            soft: HashMap::new(),
            camera_offset: (0.0, 0.0),
            target_camera_offset: (0.0, 0.0),
            camera_zoom: 1.0,
            saved_camera: (0.0, 0.0, 1.0),
            physics_sizes: HashMap::new(),
            fullscreen: None,
        }
    }
}

fn is_override_redirect(window: &Window) -> bool {
    window
        .x11_surface()
        .is_some_and(|x| x.is_override_redirect())
}

fn deactivate(window: &Window) {
    window.set_activated(false);
    if let Some(toplevel) = window.toplevel() {
        let mut changed = false;
        toplevel.with_pending_state(|state| {
            changed = state.states.contains(xdg_toplevel::State::Activated);
            state.states.unset(xdg_toplevel::State::Activated);
        });
        if changed && toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    } else if let Some(x11) = window.x11_surface() {
        let _ = x11.set_activated(false);
    }
}

impl AppState {
    fn swap_workspace(&mut self, idx: usize) {
        let ws = &mut self.workspaces[idx];
        std::mem::swap(&mut self.tile_tree, &mut ws.tile_tree);
        std::mem::swap(&mut self.layout_mode, &mut ws.layout_mode);
        std::mem::swap(&mut self.physics, &mut ws.physics);
        std::mem::swap(&mut self.pieces, &mut ws.pieces);
        std::mem::swap(&mut self.soft, &mut ws.soft);
        std::mem::swap(&mut self.camera_offset, &mut ws.camera_offset);
        std::mem::swap(&mut self.target_camera_offset, &mut ws.target_camera_offset);
        std::mem::swap(&mut self.camera_zoom, &mut ws.camera_zoom);
        std::mem::swap(&mut self.saved_camera, &mut ws.saved_camera);
        std::mem::swap(&mut self.physics_sizes, &mut ws.physics_sizes);
        std::mem::swap(&mut self.fullscreen, &mut ws.fullscreen);
    }

    /// Selects `target` into `AppState`'s direct fields without changing `Space` mapping.
    pub fn select_workspace_slot(&mut self, target: usize) {
        if target == self.active_workspace || target >= self.workspaces.len() {
            return;
        }
        let prev = self.active_workspace;
        self.swap_workspace(prev);
        self.swap_workspace(target);
        self.active_workspace = target;
    }

    /// Runs `f` with workspace `idx` swapped into `AppState`'s direct fields.
    pub fn with_workspace<R>(&mut self, idx: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        if idx == self.active_workspace || idx >= self.workspaces.len() {
            return f(self);
        }
        let prev = self.active_workspace;
        self.select_workspace_slot(idx);
        let r = f(self);
        self.select_workspace_slot(prev);
        r
    }

    pub fn is_workspace_visible(&self, idx: usize) -> bool {
        if self.active_workspaces.is_empty() {
            idx == self.active_workspace
        } else {
            self.active_workspaces.values().any(|&v| v == idx)
        }
    }

    pub fn workspace_for_output(&self, output_name: &str) -> Option<usize> {
        self.active_workspaces
            .get(output_name)
            .copied()
            .or_else(|| {
                if self.active_workspaces.is_empty() {
                    Some(self.active_workspace)
                } else {
                    None
                }
            })
    }

    pub fn output_for_workspace(&self, idx: usize) -> Option<Output> {
        let name = self
            .active_workspaces
            .iter()
            .find(|(_, v)| **v == idx)
            .map(|(k, _)| k.as_str())
            .or_else(|| self.workspaces.get(idx).and_then(|w| w.output.as_deref()));
        if let Some(name) = name {
            if let Some(out) = self.space.outputs().find(|o| o.name() == name) {
                return Some(out.clone());
            }
        }
        self.space.outputs().next().cloned()
    }

    pub fn focused_output(&self) -> Option<Output> {
        self.focused_output
            .as_deref()
            .and_then(|name| self.space.outputs().find(|o| o.name() == name).cloned())
            .or_else(|| self.output_at(self.pointer_location))
            .or_else(|| self.space.outputs().next().cloned())
    }

    pub fn workspace_of_window(&self, window: &Window) -> usize {
        self.window_workspace
            .get(window)
            .copied()
            .unwrap_or(self.active_workspace)
    }

    pub fn workspace_windows(&self, idx: usize) -> Vec<Window> {
        if self.is_workspace_visible(idx) {
            self.space
                .elements()
                .filter(|w| {
                    !is_override_redirect(w)
                        && self
                            .window_workspace
                            .get(*w)
                            .copied()
                            .unwrap_or(self.active_workspace)
                            == idx
                })
                .cloned()
                .collect()
        } else {
            self.workspaces
                .get(idx)
                .map(|ws| ws.windows.clone())
                .unwrap_or_default()
        }
    }

    /// Assigns every connected output a distinct active workspace and parks disconnected outputs' windows.
    pub fn ensure_output_workspaces(&mut self) {
        let current_outputs: Vec<String> = self.space.outputs().map(Output::name).collect();
        let removed_outputs: Vec<String> = self
            .active_workspaces
            .keys()
            .filter(|name| !current_outputs.contains(name))
            .cloned()
            .collect();

        for name in removed_outputs {
            if let Some(ws_idx) = self.active_workspaces.remove(&name) {
                let windows: Vec<Window> = self
                    .space
                    .elements()
                    .filter(|w| {
                        !is_override_redirect(w)
                            && self.window_workspace.get(*w).copied() == Some(ws_idx)
                    })
                    .cloned()
                    .collect();
                for w in &windows {
                    self.space.unmap_elem(w);
                    deactivate(w);
                }
                if let Some(ws) = self.workspaces.get_mut(ws_idx) {
                    ws.windows = windows;
                    ws.output = None;
                }
            }
        }

        if current_outputs.is_empty() {
            self.focused_output = None;
            return;
        }

        for name in &current_outputs {
            if self.active_workspaces.contains_key(name) {
                continue;
            }
            let target = (0..self.workspaces.len())
                .find(|idx| !self.active_workspaces.values().any(|&v| v == *idx))
                .unwrap_or_else(|| {
                    self.workspaces.push(Workspace::new());
                    self.workspaces.len() - 1
                });
            self.active_workspaces.insert(name.clone(), target);
            self.workspaces[target].output = Some(name.clone());
            let windows = std::mem::take(&mut self.workspaces[target].windows);
            for w in &windows {
                self.space.map_element(w.clone(), (0, 0), false);
            }
            self.with_workspace(target, |s| s.after_workspace_shown());
        }

        let valid_focus = self
            .focused_output
            .as_ref()
            .is_some_and(|n| current_outputs.contains(n));
        if !valid_focus {
            self.focused_output = Some(current_outputs[0].clone());
        }
        if let Some(name) = self.focused_output.clone()
            && let Some(&ws_idx) = self.active_workspaces.get(&name)
        {
            self.select_workspace_slot(ws_idx);
        }
        self.ext_workspace_changed();
    }

    /// Hidden workspace index containing `window`, if any.
    pub fn hidden_workspace_of(&self, window: &Window) -> Option<usize> {
        if let Some(&idx) = self.window_workspace.get(window) {
            return (!self.is_workspace_visible(idx)).then_some(idx);
        }
        self.workspaces
            .iter()
            .enumerate()
            .find(|(i, ws)| !self.is_workspace_visible(*i) && ws.windows.contains(window))
            .map(|(i, _)| i)
    }

    pub fn find_hidden_window(&self, pred: impl Fn(&Window) -> bool) -> Option<Window> {
        self.workspaces
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.is_workspace_visible(*i))
            .flat_map(|(_, ws)| ws.windows.iter())
            .find(|w| pred(w))
            .cloned()
    }

    pub fn remove_hidden_workspace_window(&mut self, idx: usize, window: &Window) -> bool {
        if idx >= self.workspaces.len() || self.is_workspace_visible(idx) {
            return false;
        }
        self.with_workspace(idx, |s| {
            s.physics_remove_window(window);
            if let Some(tree) = s.tile_tree.take() {
                s.tile_tree = tree.remove(window);
            }
            s.physics_sizes.remove(window);
            if s.fullscreen.as_ref().is_some_and(|f| &f.window == window) {
                s.fullscreen = None;
            }
        });
        let ws = &mut self.workspaces[idx];
        ws.windows.retain(|w| w != window);
        if ws.focused.as_ref() == Some(window) {
            ws.focused = None;
        }
        self.pending_configures.remove(window);
        self.window_workspace.remove(window);
        self.restore_tried.remove(window);
        true
    }

    pub fn remove_hidden_window(&mut self, window: &Window) -> bool {
        let Some(idx) = self.hidden_workspace_of(window) else {
            return false;
        };
        self.remove_hidden_workspace_window(idx, window)
    }

    /// Switches workspace on the currently focused output (or focuses the output
    /// already displaying `target`).
    pub fn switch_workspace(&mut self, target: usize) {
        if self.locked || target >= self.workspaces.len() {
            return;
        }
        if let Some(out) = self.focused_output() {
            self.switch_workspace_on_output(&out.name(), target);
        } else {
            // Headless unit test without mapped outputs
            let current = self.active_workspace;
            if target == current {
                return;
            }
            let windows: Vec<Window> = self
                .space
                .elements()
                .filter(|w| !is_override_redirect(w))
                .cloned()
                .collect();
            for w in &windows {
                self.space.unmap_elem(w);
                deactivate(w);
            }
            self.workspaces[current].windows = windows;
            self.select_workspace_slot(target);
            let next_windows = std::mem::take(&mut self.workspaces[target].windows);
            for w in &next_windows {
                self.space.map_element(w.clone(), (0, 0), false);
            }
            self.after_workspace_shown();
            self.ext_workspace_changed();
        }
    }

    pub fn switch_workspace_on_output(&mut self, output_name: &str, target: usize) {
        if self.locked || target >= self.workspaces.len() {
            return;
        }
        // If `target` is already displayed on another output, focus that output!
        if let Some((other_out, _)) = self
            .active_workspaces
            .iter()
            .find(|(name, idx)| **idx == target && name.as_str() != output_name)
            .map(|(n, i)| (n.clone(), *i))
        {
            self.focused_output = Some(other_out.clone());
            self.select_workspace_slot(target);
            let focus = self
                .fullscreen_window()
                .or_else(|| self.workspaces[target].focused.clone())
                .or_else(|| {
                    self.space
                        .elements()
                        .rev()
                        .find(|w| {
                            !is_override_redirect(w)
                                && self.window_workspace.get(*w).copied() == Some(target)
                        })
                        .cloned()
                });
            if let Some(w) = focus {
                self.focus_window(&w);
            }
            let warp_out = if self.config.general.cursor_warp {
                self.space.outputs().find(|o| o.name() == other_out).cloned()
            } else {
                None
            };
            if let Some(out) = warp_out {
                let g = self.output_geometry(&out);
                self.pointer_location = (
                    g.loc.x as f64 + g.size.w as f64 * 0.5,
                    g.loc.y as f64 + g.size.h as f64 * 0.5,
                )
                    .into();
                self.queue_pointer_refresh();
            }
            self.ext_workspace_changed();
            self.needs_render = true;
            return;
        }

        let current = self
            .workspace_for_output(output_name)
            .unwrap_or(self.active_workspace);
        if target == current {
            self.focused_output = Some(output_name.to_string());
            self.select_workspace_slot(target);
            return;
        }

        self.select_workspace_slot(current);
        self.finish_transition();
        self.end_resize();
        self.cancel_interactions();

        // Dismiss active popup/pointer grabs cleanly on workspace switch.
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        if let Some(kbd) = self.seat.get_keyboard()
            && kbd.is_grabbed()
        {
            kbd.unset_grab(self);
        }
        if let Some(ptr) = self.seat.get_pointer()
            && ptr.is_grabbed()
        {
            ptr.unset_grab(self, serial, 0);
        }

        let out_geo = self
            .space
            .outputs()
            .find(|o| o.name() == output_name)
            .map(|o| self.output_geometry(o));

        let focused = self.get_focused_window().filter(|w| {
            self.window_workspace.get(w).copied().unwrap_or(current) == current
        });
        let windows: Vec<Window> = self
            .space
            .elements()
            .filter(|w| {
                if is_override_redirect(w) {
                    self.window_workspace.get(*w).copied() == Some(current)
                        || (self.window_workspace.get(*w).is_none()
                            && out_geo.is_some_and(|og| {
                                self.space
                                    .element_geometry(w)
                                    .is_some_and(|wg| og.overlaps(wg))
                            }))
                } else {
                    self.window_workspace.get(*w).copied().unwrap_or(current) == current
                }
            })
            .cloned()
            .collect();
        for w in &windows {
            self.space.unmap_elem(w);
            if !is_override_redirect(w) {
                deactivate(w);
            }
        }

        self.workspaces[current].windows = windows;
        self.workspaces[current].focused = focused;
        self.workspaces[current].output = None;

        self.select_workspace_slot(target);
        self.active_workspaces.insert(output_name.to_string(), target);
        self.focused_output = Some(output_name.to_string());
        self.workspaces[target].output = Some(output_name.to_string());

        let windows = std::mem::take(&mut self.workspaces[target].windows);
        let focused = self.workspaces[target].focused.take();
        for w in &windows {
            self.window_workspace.insert(w.clone(), target);
            let loc = if is_override_redirect(w) {
                w.x11_surface()
                    .map(|x| x.geometry().loc)
                    .unwrap_or_default()
            } else {
                (0, 0).into()
            };
            self.space.map_element(w.clone(), loc, false);
        }
        self.after_workspace_shown();

        let focus = self
            .fullscreen_window()
            .or_else(|| {
                focused.filter(|w| !is_override_redirect(w) && windows.contains(w))
            })
            .or_else(|| {
                windows
                    .iter()
                    .rev()
                    .find(|w| !is_override_redirect(w))
                    .cloned()
            });
        match focus {
            Some(w) => self.focus_window(&w),
            None => {
                let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                if let Some(kbd) = self.seat.get_keyboard() {
                    kbd.set_focus(self, None, serial);
                }
            }
        }
        self.queue_pointer_refresh();
        self.sync_x11_stacking();
        self.sync_toplevel_protocols();
        self.ext_workspace_changed();
        println!("[workspace] {output_name} -> workspace {}", target + 1);
    }

    fn after_workspace_shown(&mut self) {
        self.render_cache = Default::default();
        self.last_physics_tick = None;
        match self.layout_mode {
            LayoutMode::Tiling => self.recalculate_layout(),
            LayoutMode::Physics => {
                let cur = self.active_workspace;
                let orphans: Vec<Window> = self
                    .space
                    .elements()
                    .filter(|w| {
                        !is_override_redirect(w)
                            && self.window_workspace.get(*w).copied().unwrap_or(cur) == cur
                            && self.pieces_of(w).next().is_none()
                    })
                    .cloned()
                    .collect();
                for w in orphans {
                    self.physics_spawn_window(&w);
                }
                self.sync_space_positions();
            }
        }
        self.refresh_fullscreen();
        self.needs_render = true;
    }

    pub fn move_focused_to_workspace(&mut self, target: usize) {
        if let Some(window) = self.get_focused_window() {
            self.move_window_to_workspace(&window, target);
        }
    }

    /// Moves `window` to `target` (whether `target` is hidden or visible on another output).
    pub fn move_window_to_workspace(&mut self, window: &Window, target: usize) {
        if target >= self.workspaces.len() || is_override_redirect(window) {
            return;
        }
        let in_space = self.space.elements().any(|w| w == window);
        let src_ws = self.workspace_of_window(window);
        if !in_space
            && !self
                .workspaces
                .get(src_ws)
                .is_some_and(|ws| ws.windows.contains(window))
        {
            return;
        }
        if src_ws == target {
            return;
        }
        if !in_space && let Some(ws) = self.workspaces.get_mut(src_ws) {
            ws.windows.retain(|w| w != window);
            if ws.focused.as_ref() == Some(window) {
                ws.focused = None;
            }
        }

        self.with_workspace(src_ws, |s| {
            s.finish_transition();
            s.end_resize();
            s.cancel_interactions();
            if s.fullscreen.as_ref().is_some_and(|f| &f.window == window) {
                s.set_fullscreen(window, false);
            }
            s.physics_remove_window(window);
            s.physics_sizes.remove(window);
            if let Some(tree) = s.tile_tree.take() {
                s.tile_tree = tree.remove(window);
            }
        });

        let was_focused = self.get_focused_window().as_ref() == Some(window);
        let dst_visible = self.is_workspace_visible(target);

        if dst_visible {
            let dst_area = self
                .output_for_workspace(target)
                .map(|o| self.tiling_area_for_output(&o))
                .unwrap_or_else(|| self.tiling_area());
            self.window_workspace.insert(window.clone(), target);
            if !in_space {
                self.space.map_element(window.clone(), (0, 0), false);
            }
            self.with_workspace(target, |s| {
                if !s.floating_windows.contains_key(window) {
                    let ratio = s.config.layout.default_split_ratio;
                    s.tile_tree = Some(match s.tile_tree.take() {
                        Some(tree) => {
                            let anchor = tree.windows().last().cloned();
                            match anchor {
                                Some(anchor) => {
                                    tree.insert_with_ratio(&anchor, window.clone(), dst_area, ratio)
                                }
                                None => tree.append(window.clone(), dst_area),
                            }
                        }
                        None => TileNode::Leaf(window.clone()),
                    });
                }
                if s.layout_mode == LayoutMode::Physics {
                    s.physics_spawn_window(window);
                }
            });
            self.recalculate_layout();
        } else {
            self.pending_configures.remove(window);
            self.space.unmap_elem(window);
            deactivate(window);
            self.window_workspace.insert(window.clone(), target);
            let area = self.tiling_area();
            let ratio = self.config.layout.default_split_ratio;
            let floating = self.floating_windows.contains_key(window);
            let ws = &mut self.workspaces[target];
            if !floating {
                ws.tile_tree = Some(match ws.tile_tree.take() {
                    Some(tree) => {
                        let anchor = ws
                            .focused
                            .clone()
                            .filter(|f| tree.contains(f))
                            .or_else(|| tree.windows().last().cloned());
                        match anchor {
                            Some(anchor) => tree.insert_with_ratio(&anchor, window.clone(), area, ratio),
                            None => tree.append(window.clone(), area),
                        }
                    }
                    None => TileNode::Leaf(window.clone()),
                });
            }
            ws.windows.push(window.clone());
            ws.focused = Some(window.clone());
            self.recalculate_layout();
        }

        if was_focused && !dst_visible {
            let next = self
                .space
                .elements()
                .rev()
                .find(|w| {
                    !is_override_redirect(w)
                        && self.window_workspace.get(*w).copied().unwrap_or(src_ws) == src_ws
                })
                .cloned();
            match next {
                Some(w) => self.focus_window(&w),
                None => {
                    let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                    if let Some(kbd) = self.seat.get_keyboard() {
                        kbd.set_focus(self, None, serial);
                    }
                }
            }
        }
        self.queue_pointer_refresh();
        self.sync_x11_stacking();
        self.sync_toplevel_protocols();
        self.needs_render = true;
        println!(
            "[workspace] {:?} -> workspace {}",
            crate::sandbox::window_app_id(window),
            target + 1
        );
    }

    pub fn any_window_for_surface(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> Option<Window> {
        self.space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .cloned()
            .or_else(|| self.find_hidden_window(|w| w.wl_surface().as_deref() == Some(surface)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{Mode, PhysicalProperties, Subpixel};
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    fn add_test_output(state: &mut AppState, name: &str, x: i32) -> Output {
        let output = Output::new(
            name.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "test".into(),
                model: "test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            None,
            None,
            Some((x, 0).into()),
        );
        state.space.map_output(&output, (x, 0));
        output
    }

    fn send_req(stream: &mut UnixStream, obj: u32, opcode: u16, args: &[u8]) {
        let len = (8 + args.len()) as u32;
        stream.write_all(&obj.to_ne_bytes()).unwrap();
        stream
            .write_all(&((len << 16) | opcode as u32).to_ne_bytes())
            .unwrap();
        stream.write_all(args).unwrap();
    }

    fn pump(display: &mut Display<AppState>, state: &mut AppState, stream: &mut UnixStream) -> Vec<(u32, u16, Vec<u8>)> {
        for _ in 0..3 {
            display.dispatch_clients(state).unwrap();
            display.flush_clients().unwrap();
        }
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
        let mut out = Vec::new();
        let mut at = 0;
        while at + 8 <= bytes.len() {
            let obj = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
            let hdr = u32::from_ne_bytes(bytes[at + 4..at + 8].try_into().unwrap());
            let len = (hdr >> 16) as usize;
            out.push((obj, hdr as u16, bytes[at + 8..at + len].to_vec()));
            at += len;
        }
        out
    }

    fn spawn_window(
        display: &mut Display<AppState>,
        state: &mut AppState,
        stream: &mut UnixStream,
        compositor_id: u32,
        wm_base_id: u32,
        next_id: &mut u32,
    ) -> Window {
        let surf = *next_id;
        *next_id += 1;
        let xdg_surf = *next_id;
        *next_id += 1;
        let toplevel = *next_id;
        *next_id += 1;
        send_req(stream, compositor_id, 0, &surf.to_ne_bytes());
        let mut args = Vec::from(xdg_surf.to_ne_bytes());
        args.extend_from_slice(&surf.to_ne_bytes());
        send_req(stream, wm_base_id, 2, &args);
        send_req(stream, xdg_surf, 1, &toplevel.to_ne_bytes());
        send_req(stream, surf, 6, &[]);
        pump(display, state, stream);
        state
            .space
            .elements()
            .find(|w| {
                w.wl_surface()
                    .is_some_and(|s| smithay::reexports::wayland_server::Resource::id(&*s).protocol_id() == surf)
            })
            .cloned()
            .expect("spawned test window")
    }

    fn connect_wayland_client(display: &mut Display<AppState>, state: &mut AppState) -> (UnixStream, u32, u32, u32) {
        let (mut stream, server) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        display
            .handle()
            .insert_client(server, Arc::new(crate::state::ClientState::default()))
            .unwrap();
        send_req(&mut stream, 1, 1, &2u32.to_ne_bytes());
        let events = pump(display, state, &mut stream);
        let mut bind_global = |iface: &[u8], new_id: u32, ver: u32| {
            let name = events
                .iter()
                .filter(|(obj, op, _)| *obj == 2 && *op == 0)
                .find_map(|(_, _, data)| {
                    let name = u32::from_ne_bytes(data[..4].try_into().unwrap());
                    let len = u32::from_ne_bytes(data[4..8].try_into().unwrap()) as usize;
                    (&data[8..8 + len - 1] == iface).then_some(name)
                })
                .expect("global missing");
            let mut args = Vec::from(name.to_ne_bytes());
            args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
            args.extend_from_slice(iface);
            args.push(0);
            while args.len() % 4 != 0 {
                args.push(0);
            }
            args.extend_from_slice(&ver.to_ne_bytes());
            args.extend_from_slice(&new_id.to_ne_bytes());
            send_req(&mut stream, 2, 0, &args);
        };
        bind_global(b"wl_compositor", 3, 4);
        bind_global(b"xdg_wm_base", 4, 1);
        pump(display, state, &mut stream);
        (stream, 3, 4, 5)
    }

    #[test]
    fn per_monitor_workspaces_stay_isolated_and_move_updates_map() {
        let mut display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        let out_a = add_test_output(&mut state, "DP-1", 0);
        let out_b = add_test_output(&mut state, "HDMI-A-1", 1920);
        state.ensure_output_workspaces();

        let ws_a = state.workspace_for_output("DP-1").unwrap();
        let ws_b = state.workspace_for_output("HDMI-A-1").unwrap();
        assert_ne!(ws_a, ws_b);

        let (mut stream, comp, wm, mut next_id) = connect_wayland_client(&mut display, &mut state);
        state.focused_output = Some(out_a.name());
        state.select_workspace_slot(ws_a);
        let win_a = spawn_window(&mut display, &mut state, &mut stream, comp, wm, &mut next_id);

        state.focused_output = Some(out_b.name());
        state.select_workspace_slot(ws_b);
        let win_b = spawn_window(&mut display, &mut state, &mut stream, comp, wm, &mut next_id);

        assert_eq!(state.workspace_of_window(&win_a), ws_a);
        assert_eq!(state.workspace_of_window(&win_b), ws_b);
        assert_eq!(state.workspace_windows(ws_a), vec![win_a.clone()]);
        assert_eq!(state.workspace_windows(ws_b), vec![win_b.clone()]);

        // Switching DP-1 to workspace 4 leaves HDMI-A-1's workspace intact.
        state.switch_workspace_on_output("DP-1", 3);
        assert_eq!(state.workspace_for_output("DP-1"), Some(3));
        assert_eq!(state.workspace_for_output("HDMI-A-1"), Some(ws_b));
        assert!(!state.is_workspace_visible(ws_a));
        assert!(state.is_workspace_visible(ws_b));
        assert_eq!(state.workspace_windows(ws_b), vec![win_b]);

        state.move_window_to_workspace(&win_a, 4);
        assert_eq!(state.workspace_of_window(&win_a), 4);
        assert!(state.workspace_windows(ws_a).is_empty());
        assert_eq!(state.workspace_windows(4), vec![win_a]);
    }
}
