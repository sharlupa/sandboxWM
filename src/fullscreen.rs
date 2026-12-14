//! Per-monitor fullscreen windows (tiling & physics).

use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::utils::{Logical, Point, Rectangle, Size};

use crate::state::{AppState, LayoutMode};
use crate::workspace::Fullscreen;

impl AppState {
    pub fn fullscreen_on_output(&self, output: &Output) -> Option<Window> {
        let ws_idx = self.workspace_for_output(&output.name())?;
        let fs = if ws_idx == self.active_workspace {
            self.fullscreen.as_ref()
        } else {
            self.workspaces.get(ws_idx)?.fullscreen.as_ref()
        }?;
        self.space
            .elements()
            .any(|e| e == &fs.window)
            .then(|| fs.window.clone())
    }

    pub fn fullscreen_rect_for(&self, window: &Window) -> Rectangle<i32, Logical> {
        let ws_idx = self.workspace_of_window(window);
        let fs_out = if ws_idx == self.active_workspace {
            self.fullscreen.as_ref().map(|f| f.output.clone())
        } else {
            self.workspaces
                .get(ws_idx)
                .and_then(|w| w.fullscreen.as_ref().map(|f| f.output.clone()))
        };
        fs_out
            .and_then(|name| self.space.outputs().find(|o| o.name() == name))
            .cloned()
            .or_else(|| self.output_for_workspace(ws_idx))
            .or_else(|| self.space.outputs().next().cloned())
            .map(|o| self.output_geometry(&o))
            .unwrap_or_else(|| self.output_rect())
    }

    pub fn fullscreen_rect(&self) -> Rectangle<i32, Logical> {
        self.fullscreen
            .as_ref()
            .and_then(|fs| self.space.outputs().find(|o| o.name() == fs.output))
            .cloned()
            .or_else(|| self.output_for_workspace(self.active_workspace))
            .or_else(|| self.space.outputs().next().cloned())
            .map(|o| self.output_geometry(&o))
            .unwrap_or_else(|| self.output_rect())
    }

    pub fn refresh_fullscreen(&mut self) {
        let visible_ws: Vec<usize> = if self.active_workspaces.is_empty() {
            vec![self.active_workspace]
        } else {
            self.active_workspaces.values().copied().collect()
        };
        for ws_idx in visible_ws {
            self.with_workspace(ws_idx, |s| {
                if let Some(window) = s.fullscreen_window() {
                    let size = s.fullscreen_rect().size;
                    s.configure_fullscreen(&window, true, size);
                    s.place_fullscreen_window();
                }
            });
        }
    }

    /// Fullscreen window on the currently selected workspace (`self.active_workspace`).
    pub fn fullscreen_window(&self) -> Option<Window> {
        self.fullscreen
            .as_ref()
            .map(|f| f.window.clone())
            .filter(|w| self.space.elements().any(|e| e == w))
    }

    pub fn is_fullscreen(&self, window: &Window) -> bool {
        let ws_idx = self.workspace_of_window(window);
        if ws_idx == self.active_workspace {
            self.fullscreen
                .as_ref()
                .is_some_and(|f| &f.window == window)
        } else {
            self.workspaces
                .get(ws_idx)
                .and_then(|w| w.fullscreen.as_ref())
                .is_some_and(|f| &f.window == window)
        }
    }

    /// Super+F: toggle fullscreen on focused window.
    pub fn toggle_fullscreen_focused(&mut self) {
        let Some(window) = self.get_focused_window() else {
            return;
        };
        let on = !self.is_fullscreen(&window);
        self.set_fullscreen(&window, on);
    }

    /// Exit fullscreen on the currently selected workspace.
    pub fn exit_fullscreen(&mut self) {
        if let Some(f) = self.fullscreen.clone() {
            self.set_fullscreen(&f.window, false);
        }
    }

    pub fn set_fullscreen(&mut self, window: &Window, on: bool) {
        if window
            .x11_surface()
            .is_some_and(|x| x.is_override_redirect())
        {
            return;
        }
        let ws_idx = self.workspace_of_window(window);
        if self.space.elements().any(|w| w == window) {
            self.with_workspace(ws_idx, |s| s.set_fullscreen_impl(window, on, true));
        } else if let Some(idx) = self.hidden_workspace_of(window) {
            self.with_workspace(idx, |s| s.set_fullscreen_impl(window, on, false));
        } else {
            self.configure_fullscreen(window, on, self.output_size());
        }
        self.sync_toplevel_protocols();
        self.needs_render = true;
    }

    fn set_fullscreen_impl(&mut self, window: &Window, on: bool, visible: bool) {
        let output = self
            .output_for_workspace(self.active_workspace)
            .or_else(|| self.window_output(window));
        let screen = output
            .as_ref()
            .map(|o| self.output_geometry(o).size)
            .unwrap_or_else(|| self.output_size());
        if on {
            match self.fullscreen.clone() {
                Some(cur) if &cur.window == window => {
                    self.configure_fullscreen(window, true, screen);
                    if visible {
                        self.place_fullscreen_window();
                    }
                    return;
                }
                Some(cur) => self.set_fullscreen_impl(&cur.window, false, visible),
                None => {}
            }
            if visible {
                self.finish_transition();
                self.end_resize();
                self.cancel_interactions();
            }
            let raw_size = self
                .physics_sizes
                .get(window)
                .copied()
                .unwrap_or_else(|| window.geometry().size);
            let def = self.config.layout.default_floating_size;
            let restore_size = if raw_size.w > 0 && raw_size.h > 0 {
                raw_size
            } else {
                (def[0].min(screen.w.max(1)), def[1].min(screen.h.max(1))).into()
            };
            self.fullscreen = Some(Fullscreen {
                window: window.clone(),
                restore_size,
                output: output.map(|o| o.name()).unwrap_or_default(),
            });
            self.set_window_bodies_enabled(window, false);
            self.configure_fullscreen(window, true, screen);
            if visible {
                self.place_fullscreen_window();
                self.focus_window(window);
                self.queue_pointer_refresh();
            }
            println!(
                "[fullscreen] {:?}: fullscreen on",
                crate::sandbox::window_app_id(window)
            );
        } else {
            let Some(cur) = self.fullscreen.clone().filter(|f| &f.window == window) else {
                let cur_size = window.geometry().size;
                let def = self.config.layout.default_floating_size;
                let fallback = if cur_size.w > 0 && cur_size.h > 0 {
                    cur_size
                } else {
                    (def[0], def[1]).into()
                };
                self.configure_fullscreen(window, false, fallback);
                return;
            };
            self.fullscreen = None;
            let size = match self.layout_mode {
                LayoutMode::Tiling => self
                    .tile_rect(window)
                    .or_else(|| self.floating_windows.get(window).copied())
                    .map(|r| r.size)
                    .unwrap_or(cur.restore_size),
                LayoutMode::Physics => cur.restore_size,
            };
            self.configure_fullscreen(window, false, size);
            if self.layout_mode == LayoutMode::Physics && self.transition.is_none() {
                self.set_window_bodies_enabled(window, true);
            }
            if visible {
                match self.layout_mode {
                    LayoutMode::Tiling => self.recalculate_layout(),
                    LayoutMode::Physics => {
                        if self.transition.is_none() && self.pieces_of(window).next().is_none() {
                            self.physics_spawn_window(window);
                        }
                        self.sync_space_positions();
                    }
                }
                self.queue_pointer_refresh();
            }
            println!(
                "[fullscreen] {:?}: fullscreen off",
                crate::sandbox::window_app_id(window)
            );
        }
    }

    fn set_window_bodies_enabled(&mut self, window: &Window, enabled: bool) {
        let ids: Vec<u32> = self.pieces_of(window).map(|p| p.id).collect();
        if let Some(phys) = self.physics.as_mut() {
            for id in ids {
                phys.set_piece_enabled(id, enabled);
            }
        }
        self.last_physics_tick = None;
    }

    fn configure_fullscreen(&mut self, window: &Window, on: bool, size: Size<i32, Logical>) {
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
                if on {
                    state.states.set(xdg_toplevel::State::Fullscreen);
                } else {
                    state.states.unset(xdg_toplevel::State::Fullscreen);
                }
                if size.w > 0 && size.h > 0 {
                    state.size = Some(size);
                }
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_configure();
                self.pending_configures.insert(window.clone());
            }
        } else if let Some(x11) = window.x11_surface() {
            let _ = x11.set_fullscreen(on);
            if size.w > 0 && size.h > 0 {
                let geo = if on {
                    Rectangle::new(self.fullscreen_rect_for(window).loc, size)
                } else {
                    Rectangle::new(x11.geometry().loc, size)
                };
                let _ = x11.configure(geo);
            }
        }
    }

    fn screen_origin_in_space(&self) -> Point<i32, Logical> {
        match self.layout_mode {
            LayoutMode::Tiling => (0, 0).into(),
            LayoutMode::Physics => {
                (self.camera_offset.0 as i32, self.camera_offset.1 as i32).into()
            }
        }
    }

    pub fn place_fullscreen_window(&mut self) {
        let Some(window) = self.fullscreen_window() else {
            return;
        };
        let rect = self.fullscreen_rect_for(&window);
        let loc = rect.loc + self.screen_origin_in_space();
        let mut restack = false;
        if self.space.element_location(&window) != Some(loc) {
            self.space.map_element(window.clone(), loc, false);
            restack = true;
        }
        if self.space.elements().last() != Some(&window) {
            self.space.raise_element(&window, false);
            restack = true;
        }
        if let Some(x11) = window.x11_surface() {
            let target = rect;
            if x11.geometry() != target {
                let _ = x11.configure(target);
            }
        }
        if restack {
            self.sync_x11_stacking();
        }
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

    #[test]
    fn per_monitor_fullscreen_is_isolated() {
        let mut display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);

        let mk_out = |state: &mut AppState, name: &str, x: i32| {
            let out = Output::new(
                name.into(),
                PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: Subpixel::Unknown,
                    make: "test".into(),
                    model: "test".into(),
                },
            );
            out.change_current_state(
                Some(Mode {
                    size: (1920, 1080).into(),
                    refresh: 60000,
                }),
                None,
                None,
                Some((x, 0).into()),
            );
            state.space.map_output(&out, (x, 0));
            out
        };
        let out_a = mk_out(&mut state, "DP-1", 0);
        let out_b = mk_out(&mut state, "HDMI-A-1", 1920);
        state.ensure_output_workspaces();

        let (mut stream, server) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        display
            .handle()
            .insert_client(server, Arc::new(crate::state::ClientState::default()))
            .unwrap();
        let send = |s: &mut UnixStream, obj: u32, op: u16, args: &[u8]| {
            s.write_all(&obj.to_ne_bytes()).unwrap();
            s.write_all(&(((8 + args.len() as u32) << 16) | op as u32).to_ne_bytes())
                .unwrap();
            s.write_all(args).unwrap();
        };
        send(&mut stream, 1, 1, &2u32.to_ne_bytes());
        for _ in 0..3 {
            display.dispatch_clients(&mut state).unwrap();
            display.flush_clients().unwrap();
        }
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        let mut at = 0;
        let mut globals = Vec::new();
        while at + 8 <= bytes.len() {
            let obj = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
            let hdr = u32::from_ne_bytes(bytes[at + 4..at + 8].try_into().unwrap());
            let len = (hdr >> 16) as usize;
            if obj == 2 && (hdr as u16) == 0 {
                let name = u32::from_ne_bytes(bytes[at + 8..at + 12].try_into().unwrap());
                let slen = u32::from_ne_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
                globals.push((name, bytes[at + 16..at + 16 + slen - 1].to_vec()));
            }
            at += len;
        }
        for (iface, id, ver) in [
            (&b"wl_compositor"[..], 3u32, 4u32),
            (&b"xdg_wm_base"[..], 4u32, 1u32),
        ] {
            let name = globals.iter().find(|(_, g)| g.as_slice() == iface).unwrap().0;
            let mut args = Vec::from(name.to_ne_bytes());
            args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
            args.extend_from_slice(iface);
            args.push(0);
            while args.len() % 4 != 0 {
                args.push(0);
            }
            args.extend_from_slice(&ver.to_ne_bytes());
            args.extend_from_slice(&id.to_ne_bytes());
            send(&mut stream, 2, 0, &args);
        }
        send(&mut stream, 3, 0, &5u32.to_ne_bytes());
        send(&mut stream, 4, 2, &[6u32.to_ne_bytes(), 5u32.to_ne_bytes()].concat());
        send(&mut stream, 6, 1, &7u32.to_ne_bytes());
        send(&mut stream, 5, 6, &[]);
        for _ in 0..3 {
            display.dispatch_clients(&mut state).unwrap();
            display.flush_clients().unwrap();
        }
        let win = state.space.elements().next().cloned().unwrap();
        state.set_fullscreen(&win, true);

        let fs_ws = state.workspace_of_window(&win);
        let fs_out = state.output_for_workspace(fs_ws).unwrap();
        let other_out = if fs_out == out_a { &out_b } else { &out_a };
        assert_eq!(state.fullscreen_on_output(&fs_out), Some(win.clone()));
        assert_eq!(state.fullscreen_on_output(other_out), None);
        assert_eq!(state.fullscreen_rect_for(&win), state.output_geometry(&fs_out));
    }
}
