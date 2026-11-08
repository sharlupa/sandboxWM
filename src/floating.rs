//! Floating toplevels are distinct from zero-gravity physics bodies.
use crate::state::{AppState, LayoutMode};
use smithay::{
    desktop::Window,
    utils::{Logical, Point, Rectangle, Size},
};

pub fn fit_geometry(
    mut rect: Rectangle<i32, Logical>,
    area: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    rect.size.w = rect.size.w.clamp(1, area.size.w.max(1));
    rect.size.h = rect.size.h.clamp(1, area.size.h.max(1));
    rect.loc.x = rect
        .loc
        .x
        .clamp(area.loc.x, area.loc.x + area.size.w - rect.size.w);
    rect.loc.y = rect
        .loc
        .y
        .clamp(area.loc.y, area.loc.y + area.size.h - rect.size.h);
    rect
}

impl AppState {
    fn constrain_floating(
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
        fit_geometry(rect, self.floating_area(rect))
    }

    pub fn floating_area(&self, rect: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        let center: Point<f64, Logical> = (
            rect.loc.x as f64 + rect.size.w as f64 / 2.0,
            rect.loc.y as f64 + rect.size.h as f64 / 2.0,
        )
            .into();
        let output = self
            .output_at(self.constrain_pointer(center))
            .or_else(|| self.space.outputs().next().cloned());
        output
            .map(|o| {
                let r = self.output_geometry(&o);
                let mut zone = smithay::desktop::layer_map_for_output(&o).non_exclusive_zone();
                if zone.size.w < 1 || zone.size.h < 1 {
                    zone = Rectangle::from_size(r.size);
                }
                zone.loc += r.loc;
                zone
            })
            .unwrap_or_else(|| self.output_rect())
    }

    pub fn toggle_tiled_floating(&mut self) {
        if self.locked || self.layout_mode != LayoutMode::Tiling {
            return;
        }
        if let Some(window) = self.get_focused_window() {
            let floating = !self.floating_windows.contains_key(&window);
            self.set_tiled_floating(&window, floating);
        }
    }

    pub fn detect_floating(&mut self, window: &Window) {
        if !self.floating_checked.insert(window.clone()) {
            return;
        }
        let app_id = crate::sandbox::window_app_id(window);
        let rule = self
            .config
            .floating_apps
            .iter()
            .any(|app| app.eq_ignore_ascii_case(&app_id));
        let transient = window.toplevel().is_some_and(|t| t.parent().is_some())
            || window
                .x11_surface()
                .is_some_and(|x| x.is_transient_for().is_some() || x.is_popup());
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
        if rule || transient || fixed {
            self.set_tiled_floating(window, true);
        }
    }

    pub fn set_tiled_floating(&mut self, window: &Window, floating: bool) {
        if floating {
            if self.floating_windows.contains_key(window) {
                return;
            }
            let area = self
                .window_output(window)
                .map(|o| self.output_geometry(&o))
                .unwrap_or_else(|| self.usable_area());
            let size: Size<i32, Logical> = (800.min(area.size.w), 600.min(area.size.h)).into();
            let parent = window
                .toplevel()
                .and_then(|t| t.parent())
                .and_then(|p| self.window_for_surface(&p))
                .and_then(|w| self.space.element_geometry(&w))
                .unwrap_or(area);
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
            if let Some(tree) = self.tile_tree.take() {
                self.tile_tree = tree.remove(window);
            }
        } else {
            if self.floating_windows.remove(window).is_none() {
                return;
            }
            self.tile_tree = Some(match self.tile_tree.take() {
                Some(tree) => {
                    let anchor = tree
                        .windows()
                        .last()
                        .cloned()
                        .unwrap_or_else(|| window.clone());
                    tree.insert(&anchor, window.clone(), self.tiling_area())
                }
                None => crate::tiling::TileNode::Leaf(window.clone()),
            });
        }
        self.recalculate_layout();
        self.queue_pointer_refresh();
        self.needs_render = true;
    }

    pub fn place_floating_windows(&mut self) {
        let windows: Vec<_> = self
            .space
            .elements()
            .filter_map(|w| self.floating_windows.get(w).map(|r| (w.clone(), *r)))
            .collect();
        for (window, rect) in windows {
            if self.is_fullscreen(&window) || !self.space.elements().any(|w| w == &window) {
                continue;
            }
            let rect = self.constrain_floating(&window, rect);
            self.floating_windows.insert(window.clone(), rect);
            self.apply_window_geometry(&window, rect);
            self.space.raise_element(&window, false);
        }
    }

    pub fn floating_motion(&mut self, pos: Point<f64, Logical>) -> bool {
        let Some((window, start, initial, resize)) = self.floating_drag.clone() else {
            return false;
        };
        let delta: Point<i32, Logical> = (pos - start).to_i32_round();
        let mut rect = initial;
        if resize {
            rect.size = (
                (initial.size.w + delta.x).max(64),
                (initial.size.h + delta.y).max(64),
            )
                .into();
        } else {
            rect.loc += delta;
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
}
