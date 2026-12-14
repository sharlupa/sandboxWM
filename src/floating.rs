//! Floating toplevels (ordinary floating windows, distinct from zero-gravity physics bodies).
use crate::state::{AppState, FloatingDragMode, LayoutMode};
use smithay::{
    desktop::Window,
    utils::{Logical, Point, Rectangle, Size},
};

pub fn fit_geometry(
    mut rect: Rectangle<i32, Logical>,
    area: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let max_w = area.size.w.max(1);
    let max_h = area.size.h.max(1);
    rect.size.w = rect.size.w.clamp(1, max_w);
    rect.size.h = rect.size.h.clamp(1, max_h);
    let max_x = area.loc.x + (area.size.w - rect.size.w).max(0);
    let max_y = area.loc.y + (area.size.h - rect.size.h).max(0);
    rect.loc.x = rect.loc.x.clamp(area.loc.x, max_x);
    rect.loc.y = rect.loc.y.clamp(area.loc.y, max_y);
    rect
}

/// Multi-monitor clamp: allows smoothly dragging across monitor edges while
/// keeping at least `margin` logical px visible on an output.
pub fn fit_multi_output(
    mut rect: Rectangle<i32, Logical>,
    outputs: &[Rectangle<i32, Logical>],
) -> Rectangle<i32, Logical> {
    if outputs.is_empty() {
        return rect;
    }
    let margin = 64.min(rect.size.w).min(rect.size.h).max(16);
    if outputs.iter().any(|o| {
        o.overlaps(Rectangle::new(
            (rect.loc.x + margin - 1, rect.loc.y + margin - 1).into(),
            (
                (rect.size.w - margin * 2 + 2).max(1),
                (rect.size.h - margin * 2 + 2).max(1),
            )
                .into(),
        )) || o.overlaps(rect)
    }) {
        // Keep top bar/portion reachable vertically.
        let best = outputs
            .iter()
            .min_by_key(|o| {
                let cx = rect.loc.x + rect.size.w / 2;
                let cy = rect.loc.y + rect.size.h / 2;
                let ox = o.loc.x + o.size.w / 2;
                let oy = o.loc.y + o.size.h / 2;
                (cx - ox).abs() + (cy - oy).abs()
            })
            .copied()
            .unwrap();
        let min_y = best.loc.y - rect.size.h + margin;
        let max_y = (best.loc.y + best.size.h - margin).max(min_y);
        rect.loc.y = rect.loc.y.clamp(min_y, max_y);
        let min_x = best.loc.x - rect.size.w + margin;
        let max_x = (best.loc.x + best.size.w - margin).max(min_x);
        rect.loc.x = rect.loc.x.clamp(min_x, max_x);
        return rect;
    }
    fit_geometry(rect, outputs[0])
}

impl AppState {
    pub(crate) fn constrain_floating(
        &self,
        window: &Window,
        mut rect: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        let (min, max) = if let Some(t) = window.toplevel() {
            smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
                let mut cached = s
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                let state = cached.current();
                (state.min_size, state.max_size)
            })
        } else if let Some(x) = window.x11_surface() {
            (
                x.min_size().unwrap_or_default(),
                x.max_size().unwrap_or_default(),
            )
        } else {
            (Size::from((0, 0)), Size::from((0, 0)))
        };
        rect.size.w = rect.size.w.max(min.w.max(1));
        rect.size.h = rect.size.h.max(min.h.max(1));
        if max.w > 0 {
            rect.size.w = rect.size.w.min(max.w.max(min.w));
        }
        if max.h > 0 {
            rect.size.h = rect.size.h.min(max.h.max(min.h));
        }
        let outputs: Vec<_> = self
            .space
            .outputs()
            .map(|o| self.output_geometry(o))
            .collect();
        if outputs.len() > 1 {
            fit_multi_output(rect, &outputs)
        } else {
            fit_geometry(rect, self.floating_area(rect))
        }
    }

    pub fn floating_area(&self, rect: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        let center: Point<f64, Logical> = (
            rect.loc.x as f64 + rect.size.w as f64 / 2.0,
            rect.loc.y as f64 + rect.size.h as f64 / 2.0,
        )
            .into();
        let output = self
            .output_at(self.constrain_pointer(center))
            .or_else(|| self.focused_output())
            .or_else(|| self.space.outputs().next().cloned());
        output
            .map(|o| self.usable_area_for_output(&o))
            .unwrap_or_else(|| self.output_rect())
    }

    pub fn toggle_tiled_floating(&mut self) {
        if self.locked || self.layout_mode != LayoutMode::Tiling {
            return;
        }
        if let Some(window) = self.get_focused_window() {
            if self.is_fullscreen(&window) {
                self.set_fullscreen(&window, false);
            }
            let floating = !self.floating_windows.contains_key(&window);
            self.set_tiled_floating(&window, floating);
        }
    }

    pub fn detect_floating(&mut self, window: &Window) {
        if self.is_fullscreen(window) {
            return;
        }
        if !self.floating_checked.insert(window.clone()) {
            return;
        }
        let app_id = crate::sandbox::window_app_id(window);
        let instance = window
            .x11_surface()
            .map(|x| x.instance())
            .unwrap_or_default();
        let title = crate::sandbox::window_title(window);
        let is_xw = window.x11_surface().is_some();
        let rules = self
            .config
            .match_window_rules(&app_id, &instance, &title, is_xw);

        let transient = window.toplevel().is_some_and(|t| t.parent().is_some())
            || window.x11_surface().is_some_and(|x| {
                x.is_transient_for().is_some()
                    || x.is_popup()
                    || matches!(
                        x.window_type(),
                        Some(
                            smithay::xwayland::xwm::WmWindowType::Dialog
                                | smithay::xwayland::xwm::WmWindowType::Utility
                                | smithay::xwayland::xwm::WmWindowType::Splash
                                | smithay::xwayland::xwm::WmWindowType::Toolbar
                                | smithay::xwayland::xwm::WmWindowType::Menu
                                | smithay::xwayland::xwm::WmWindowType::DropdownMenu
                                | smithay::xwayland::xwm::WmWindowType::PopupMenu
                                | smithay::xwayland::xwm::WmWindowType::Tooltip
                                | smithay::xwayland::xwm::WmWindowType::Notification
                        )
                    )
            });
        let fixed = if let Some(t) = window.toplevel() {
            let state = smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
                *s.cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>()
                    .current()
            });
            state.min_size.w > 0 && state.min_size.h > 0 && state.min_size == state.max_size
        } else {
            window.x11_surface().is_some_and(|x| {
                x.min_size()
                    .is_some_and(|min| min.w > 0 && min.h > 0 && x.max_size() == Some(min))
            })
        };

        let should_float = rules.floating.unwrap_or(transient || fixed);
        if should_float {
            self.set_tiled_floating(window, true);
            if let Some(sz) = rules.size
                && let Some(mut r) = self.floating_windows.get(window).copied()
            {
                r.size = (sz[0].max(64), sz[1].max(64)).into();
                let constrained = self.constrain_floating(window, r);
                self.floating_windows.insert(window.clone(), constrained);
                self.recalculate_layout();
            }
        }
        if let Some(ws) = rules.workspace
            && ws > 0
            && ws <= self.workspaces.len()
        {
            self.move_window_to_workspace(window, ws - 1);
        }
        if rules.fullscreen == Some(true) {
            self.set_fullscreen(window, true);
        }
    }

    pub fn set_tiled_floating(&mut self, window: &Window, floating: bool) {
        let ws_idx = self.workspace_of_window(window);
        if floating {
            if self.floating_windows.contains_key(window) {
                return;
            }
            self.maximized_windows.remove(window);
            let area = self
                .output_for_workspace(ws_idx)
                .or_else(|| self.window_output(window))
                .map(|o| self.usable_area_for_output(&o))
                .unwrap_or_else(|| self.usable_area());
            let cur_size = window.geometry().size;
            let def_size = self.config.layout.default_floating_size;
            let size: Size<i32, Logical> = if cur_size.w > 1 && cur_size.h > 1 {
                (cur_size.w.min(area.size.w), cur_size.h.min(area.size.h)).into()
            } else {
                (def_size[0].min(area.size.w), def_size[1].min(area.size.h)).into()
            };
            let wayland_parent = window
                .toplevel()
                .and_then(|t| t.parent())
                .and_then(|p| self.window_for_surface(&p))
                .and_then(|w| self.space.element_geometry(&w));
            let x11_parent = window
                .x11_surface()
                .and_then(|x| x.is_transient_for())
                .and_then(|pid| {
                    self.space
                        .elements()
                        .find(|w| w.x11_surface().is_some_and(|x| x.window_id() == pid))
                        .and_then(|w| self.space.element_geometry(w))
                });
            let parent = wayland_parent.or(x11_parent).unwrap_or(area);
            let rect = Rectangle::new(
                (
                    parent.loc.x + (parent.size.w - size.w) / 2,
                    parent.loc.y + (parent.size.h - size.h) / 2,
                )
                    .into(),
                size,
            );
            self.floating_windows
                .insert(window.clone(), self.constrain_floating(window, rect));
            self.with_workspace(ws_idx, |s| {
                if let Some(tree) = s.tile_tree.take() {
                    s.tile_tree = tree.remove(window);
                }
            });
        } else {
            if self.floating_windows.remove(window).is_none() {
                return;
            }
            let area = self
                .output_for_workspace(ws_idx)
                .map(|o| self.tiling_area_for_output(&o))
                .unwrap_or_else(|| self.tiling_area());
            let ratio = self.config.layout.default_split_ratio;
            self.with_workspace(ws_idx, |s| {
                s.tile_tree = Some(match s.tile_tree.take() {
                    Some(tree) => {
                        let anchor = tree
                            .windows()
                            .last()
                            .cloned()
                            .unwrap_or_else(|| window.clone());
                        tree.insert_with_ratio(&anchor, window.clone(), area, ratio)
                    }
                    None => crate::tiling::TileNode::Leaf(window.clone()),
                });
            });
        }
        self.recalculate_layout();
        self.queue_pointer_refresh();
        self.needs_render = true;
    }

    pub fn place_floating_windows_for(&mut self, ws_idx: usize) {
        let windows: Vec<_> = self
            .space
            .elements()
            .filter(|w| self.workspace_of_window(w) == ws_idx)
            .filter_map(|w| self.floating_windows.get(w).map(|r| (w.clone(), *r)))
            .collect();
        for (window, mut rect) in windows {
            if self.is_fullscreen(&window)
                || self.maximized_windows.contains_key(&window)
                || !self.space.elements().any(|w| w == &window)
            {
                continue;
            }
            // Respect client-initiated size changes when not actively dragging.
            let being_dragged = self
                .floating_drag
                .as_ref()
                .is_some_and(|d| &d.0 == &window);
            if !being_dragged && !self.pending_configures.contains(&window) {
                let g = window.geometry().size;
                if g.w > 1 && g.h > 1 {
                    rect.size = g;
                }
            }
            let rect = self.constrain_floating(&window, rect);
            self.floating_windows.insert(window.clone(), rect);
            self.apply_window_geometry(&window, rect);
            self.space.raise_element(&window, false);
        }
        // Keep X11 OR popups above floating windows.
        let or_wins: Vec<_> = self
            .space
            .elements()
            .filter(|w| w.x11_surface().is_some_and(|x| x.is_override_redirect()))
            .cloned()
            .collect();
        for w in or_wins {
            self.space.raise_element(&w, false);
        }
    }

    pub fn place_floating_windows(&mut self) {
        self.place_floating_windows_for(self.active_workspace);
    }

    pub fn floating_motion(&mut self, pos: Point<f64, Logical>) -> bool {
        let Some((window, start, initial, mode)) = self.floating_drag.clone() else {
            return false;
        };
        let delta: Point<i32, Logical> = (pos - start).to_i32_round();
        let mut rect = initial;
        match mode {
            FloatingDragMode::Move => {
                rect.loc += delta;
            }
            FloatingDragMode::Resize { left, top } => {
                let min_s = 64;
                if left {
                    let new_w = (initial.size.w - delta.x).max(min_s);
                    rect.loc.x = initial.loc.x + (initial.size.w - new_w);
                    rect.size.w = new_w;
                } else {
                    rect.size.w = (initial.size.w + delta.x).max(min_s);
                }
                if top {
                    let new_h = (initial.size.h - delta.y).max(min_s);
                    rect.loc.y = initial.loc.y + (initial.size.h - new_h);
                    rect.size.h = new_h;
                } else {
                    rect.size.h = (initial.size.h + delta.y).max(min_s);
                }
            }
        }
        let rect = self.constrain_floating(&window, rect);
        self.floating_windows.insert(window.clone(), rect);
        self.apply_window_geometry(&window, rect);
        self.needs_render = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnected_screen_geometry_is_recovered() {
        let area = Rectangle::new((0, 0).into(), (1280, 720).into());
        let r = fit_geometry(
            Rectangle::new((3000, -100).into(), (1920, 1080).into()),
            area,
        );
        assert_eq!(r, area);
    }

    #[test]
    fn multi_output_floating_crosses_boundary_smoothly() {
        let outs = [
            Rectangle::new((0, 0).into(), (1920, 1080).into()),
            Rectangle::new((1920, 0).into(), (1920, 1080).into()),
        ];
        // Straddling boundary at x=1600 with width 800 should NOT snap back to left monitor.
        let rect = Rectangle::new((1600, 100).into(), (800, 600).into());
        assert_eq!(fit_multi_output(rect, &outs), rect);
    }
}
