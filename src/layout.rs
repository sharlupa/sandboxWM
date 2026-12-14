//! Per-monitor BSP tiling -> window positions and sizes in Space.

use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::seat::WaylandFocus;

use crate::state::{AppState, LayoutMode};

pub const GAPS_IN: i32 = 4;
pub const GAPS_OUT: i32 = 8;

impl AppState {
    fn smart_gaps_for(&self, tree: Option<&crate::tiling::TileNode>) -> bool {
        self.config.layout.smart_gaps && tree.is_some_and(|t| t.count() <= 1)
    }

    pub fn effective_gaps_for(&self, tree: Option<&crate::tiling::TileNode>) -> (i32, i32) {
        if self.smart_gaps_for(tree) {
            (0, 0)
        } else {
            (self.config.layout.gaps_in, self.config.layout.gaps_out)
        }
    }

    pub fn effective_gaps(&self) -> (i32, i32) {
        self.effective_gaps_for(self.tile_tree.as_ref())
    }

    pub fn tiling_area_for_output(&self, output: &Output) -> Rectangle<i32, Logical> {
        let usable = self.usable_area_for_output(output);
        let ws_idx = self
            .workspace_for_output(&output.name())
            .unwrap_or(self.active_workspace);
        let tree = if ws_idx == self.active_workspace {
            self.tile_tree.as_ref()
        } else {
            self.workspaces.get(ws_idx).and_then(|w| w.tile_tree.as_ref())
        };
        let (_, gaps_out) = self.effective_gaps_for(tree);
        Rectangle::new(
            (usable.loc.x + gaps_out, usable.loc.y + gaps_out).into(),
            (
                (usable.size.w - gaps_out * 2).max(1),
                (usable.size.h - gaps_out * 2).max(1),
            )
                .into(),
        )
    }

    pub fn tiling_area(&self) -> Rectangle<i32, Logical> {
        if let Some(out) = self.focused_output() {
            return self.tiling_area_for_output(&out);
        }
        let usable = self.usable_area();
        let (_, gaps_out) = self.effective_gaps();
        Rectangle::new(
            (usable.loc.x + gaps_out, usable.loc.y + gaps_out).into(),
            (
                (usable.size.w - gaps_out * 2).max(1),
                (usable.size.h - gaps_out * 2).max(1),
            )
                .into(),
        )
    }

    /// Tiled rectangle of `window` inside its own workspace/output.
    pub fn tile_rect(&self, window: &Window) -> Option<Rectangle<i32, Logical>> {
        if self.floating_windows.contains_key(window) || self.maximized_windows.contains_key(window)
        {
            return None;
        }
        let ws_idx = self.workspace_of_window(window);
        let tree = if ws_idx == self.active_workspace {
            self.tile_tree.as_ref()?
        } else {
            self.workspaces.get(ws_idx)?.tile_tree.as_ref()?
        };
        let area = self
            .output_for_workspace(ws_idx)
            .map(|o| self.tiling_area_for_output(&o))
            .unwrap_or_else(|| self.tiling_area());
        let (gaps_in, _) = self.effective_gaps_for(Some(tree));
        let mut rects = Vec::new();
        tree.collect_rects(area, gaps_in, &mut rects);
        rects.into_iter().find(|(w, _)| w == window).map(|(_, r)| r)
    }

    /// BSP tiling layout calculation across all visible workspaces/outputs.
    pub fn recalculate_layout(&mut self) {
        if self.active_workspaces.is_empty() {
            let area = self.tiling_area();
            let ws_idx = self.active_workspace;
            self.recalculate_layout_for_ws(ws_idx, area);
            return;
        }
        let pairs: Vec<(Output, usize)> = self
            .space
            .outputs()
            .filter_map(|o| {
                self.active_workspaces
                    .get(&o.name())
                    .copied()
                    .map(|ws| (o.clone(), ws))
            })
            .collect();
        for (output, ws_idx) in pairs {
            let area = self.tiling_area_for_output(&output);
            self.with_workspace(ws_idx, |s| s.recalculate_layout_for_ws(ws_idx, area));
        }
    }

    fn recalculate_layout_for_ws(&mut self, ws_idx: usize, area: Rectangle<i32, Logical>) {
        if self.layout_mode != LayoutMode::Tiling {
            return;
        }
        self.place_floating_windows_for(ws_idx);
        let max_wins: Vec<(Window, Rectangle<i32, Logical>)> = self
            .maximized_windows
            .iter()
            .filter(|(w, _)| self.workspace_of_window(w) == ws_idx)
            .map(|(w, r)| (w.clone(), *r))
            .collect();
        if let Some(tree) = self.tile_tree.clone() {
            let (gaps_in, _) = self.effective_gaps_for(Some(&tree));
            let mut rects = Vec::new();
            tree.collect_rects(area, gaps_in, &mut rects);
            let order: Vec<Window> = self.space.elements().cloned().collect();
            let mut moved = false;
            for (win, rect) in rects {
                if self.is_fullscreen(&win) || self.maximized_windows.contains_key(&win) {
                    continue;
                }
                moved |= self.apply_window_geometry(&win, rect);
            }
            if moved {
                for w in &order {
                    self.space.raise_element(w, false);
                }
            }
        }
        if !max_wins.is_empty() {
            let usable = self
                .output_for_workspace(ws_idx)
                .map(|o| self.usable_area_for_output(&o))
                .unwrap_or_else(|| self.usable_area());
            for (win, _) in max_wins {
                if !self.is_fullscreen(&win) {
                    self.apply_window_geometry(&win, usable);
                }
            }
        }
        self.place_fullscreen_window();
    }

    fn tile_location(&self, window: &Window, rect: Rectangle<i32, Logical>) -> Point<i32, Logical> {
        let current = window.geometry().size;
        let mut loc = rect.loc;
        if current == rect.size {
            return loc;
        }
        if let Some(old_geo) = self.space.element_geometry(window) {
            let old_right = old_geo.loc.x + old_geo.size.w;
            let old_bottom = old_geo.loc.y + old_geo.size.h;
            let target_right = rect.loc.x + rect.size.w;
            let target_bottom = rect.loc.y + rect.size.h;
            if (target_right - old_right).abs() < 5 && rect.loc.x != old_geo.loc.x {
                loc.x = target_right - current.w;
            }
            if (target_bottom - old_bottom).abs() < 5 && rect.loc.y != old_geo.loc.y {
                loc.y = target_bottom - current.h;
            }
        }
        loc
    }

    pub(crate) fn reposition_tiled_window(&mut self, window: &Window) {
        if self.is_fullscreen(window)
            || window
                .x11_surface()
                .is_some_and(|x| x.is_override_redirect())
        {
            return;
        }
        let ws_idx = self.workspace_of_window(window);
        if self.with_workspace(ws_idx, |s| s.layout_mode != LayoutMode::Tiling) {
            return;
        }
        let Some(rect) = self.tile_rect(window) else {
            return;
        };
        let loc = self.tile_location(window, rect);
        if self.space.element_location(window) == Some(loc) {
            return;
        }
        let order: Vec<Window> = self.space.elements().cloned().collect();
        self.space.map_element(window.clone(), loc, false);
        for w in &order {
            self.space.raise_element(w, false);
        }
        if let Some(x11) = window.x11_surface() {
            let target = Rectangle::new(loc, rect.size);
            if x11.geometry() != target {
                let _ = x11.configure(target);
            }
        }
        self.needs_render = true;
    }

    pub(crate) fn apply_window_geometry(
        &mut self,
        window: &Window,
        rect: Rectangle<i32, Logical>,
    ) -> bool {
        if !self.space.elements().any(|w| w == window) {
            return false;
        }
        let loc = if self.floating_windows.contains_key(window) {
            rect.loc
        } else {
            self.tile_location(window, rect)
        };

        let moved = self.space.element_location(window) != Some(loc);
        if moved {
            self.space.map_element(window.clone(), loc, false);
        }

        if let Some(surface) = window.wl_surface() {
            self.update_surface_scale(&surface);
        }
        if let Some(toplevel) = window.toplevel() {
            let mut changed = false;
            toplevel.with_pending_state(|state| {
                if state.size != Some(rect.size) {
                    state.size = Some(rect.size);
                    changed = true;
                }
            });
            if changed
                && toplevel.is_initial_configure_sent()
                && !self.pending_configures.contains(window)
            {
                toplevel.send_configure();
                self.pending_configures.insert(window.clone());
            }
        }

        if let Some(x11) = window.x11_surface() {
            let target = Rectangle::new(loc, rect.size);
            if x11.geometry() != target {
                let _ = x11.configure(target);
            }
        }
        moved
    }

    pub fn set_maximized(&mut self, window: &Window, maximize: bool) {
        if self.is_fullscreen(window) {
            return;
        }
        if maximize {
            if !self.maximized_windows.contains_key(window) {
                let restore = self
                    .floating_windows
                    .get(window)
                    .copied()
                    .or_else(|| self.space.element_geometry(window))
                    .unwrap_or_else(|| Rectangle::new((0, 0).into(), (800, 600).into()));
                self.maximized_windows.insert(window.clone(), restore);
            }
            if let Some(toplevel) = window.toplevel() {
                toplevel.with_pending_state(|s| {
                    s.states
                        .set(smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Maximized);
                });
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_configure();
                }
            } else if let Some(x11) = window.x11_surface() {
                let _ = x11.set_maximized(true);
            }
        } else {
            if let Some(restore) = self.maximized_windows.remove(window)
                && self.floating_windows.contains_key(window)
            {
                self.floating_windows.insert(window.clone(), restore);
            }
            if let Some(toplevel) = window.toplevel() {
                toplevel.with_pending_state(|s| {
                    s.states
                        .unset(smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Maximized);
                });
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_configure();
                }
            } else if let Some(x11) = window.x11_surface() {
                let _ = x11.set_maximized(false);
            }
        }
        self.recalculate_layout();
        self.sync_toplevel_protocols();
        self.needs_render = true;
    }

    pub fn toggle_focused_split(&mut self) {
        let Some(win) = self.get_focused_window() else {
            return;
        };
        let ws_idx = self.workspace_of_window(&win);
        let changed = self.with_workspace(ws_idx, |s| {
            s.tile_tree.as_mut().is_some_and(|t| t.toggle_split(&win))
        });
        if changed {
            self.recalculate_layout();
            self.needs_render = true;
        }
    }

    pub fn equalize_tiles(&mut self) {
        let ws_idx = self.active_workspace;
        if let Some(tree) = self.tile_tree.as_mut() {
            tree.equalize();
            self.recalculate_layout();
            self.needs_render = true;
        } else if let Some(tree) = self.workspaces.get_mut(ws_idx).and_then(|w| w.tile_tree.as_mut())
        {
            tree.equalize();
            self.recalculate_layout();
            self.needs_render = true;
        }
    }

    pub fn move_focused_in_direction(&mut self, dx: f64, dy: f64) {
        let Some(current) = self.get_focused_window() else {
            return;
        };
        if self.floating_windows.contains_key(&current) {
            if let Some(rect) = self.floating_windows.get_mut(&current) {
                rect.loc.x += (dx * 40.0) as i32;
                rect.loc.y += (dy * 40.0) as i32;
                let r = *rect;
                self.apply_window_geometry(&current, r);
                self.needs_render = true;
            }
            return;
        }
        let Some(target) = self.neighbor_in_direction(&current, dx, dy) else {
            return;
        };
        let ws_cur = self.workspace_of_window(&current);
        let ws_tgt = self.workspace_of_window(&target);
        if ws_cur == ws_tgt {
            let swapped = self.with_workspace(ws_cur, |s| {
                s.tile_tree
                    .as_mut()
                    .is_some_and(|t| t.swap(&current, &target))
            });
            if swapped {
                self.recalculate_layout();
                self.queue_pointer_refresh();
                self.needs_render = true;
            }
        } else {
            self.move_window_to_workspace(&current, ws_tgt);
        }
    }

    pub fn resize_focused_in_direction(&mut self, dx: f64, dy: f64) {
        let Some(current) = self.get_focused_window() else {
            return;
        };
        let step = 40.0;
        if let Some(mut rect) = self.floating_windows.get(&current).copied() {
            rect.size.w = (rect.size.w + (dx * step) as i32).max(64);
            rect.size.h = (rect.size.h + (dy * step) as i32).max(64);
            self.floating_windows.insert(current.clone(), rect);
            self.apply_window_geometry(&current, rect);
            self.needs_render = true;
            return;
        }
        let ws_idx = self.workspace_of_window(&current);
        let area = self
            .output_for_workspace(ws_idx)
            .map(|o| self.tiling_area_for_output(&o))
            .unwrap_or_else(|| self.tiling_area());
        let changed = self.with_workspace(ws_idx, |s| {
            s.tile_tree
                .as_mut()
                .is_some_and(|t| t.resize_target(&current, dx * step, dy * step, false, false, area))
        });
        if changed {
            self.recalculate_layout();
            self.needs_render = true;
        }
    }
}
