//! wlr-layer-shell: панели (waybar), фоны (swaybg), лаунчеры (wofi,
//! fuzzel, rofi-wayland), уведомления (mako) и прочие поверхности слоёв.
//!
//! Слои рисуются в экранных координатах поверх/под окнами в обоих режимах:
//! `overlay` и `top` — над окнами (`top` прячется под полноэкранным окном),
//! `bottom` и `background` — под ними. Эксклюзивные зоны панелей вычитаются
//! из области тайлинга, а пол физики встаёт над нижней панелью.

use smithay::backend::renderer::element::{
    AsRenderElements, Kind,
    surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::{LayerSurface, PopupManager, WindowSurfaceType, layer_map_for_output};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface};
use smithay::utils::{Logical, Point, Rectangle, Scale};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::wlr_layer::{
    KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
    WlrLayerShellHandler, WlrLayerShellState,
};

use crate::render::CustomRenderElements;
use crate::state::AppState;

impl WlrLayerShellHandler for AppState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.focused_output());
        let Some(output) = output else {
            // Выхода ещё нет — поверхности негде жить.
            surface.send_close();
            return;
        };
        let layer = LayerSurface::new(surface, namespace);
        if let Err(e) = layer_map_for_output(&output).map_layer(&layer) {
            eprintln!(
                "[layer-shell] не удалось разместить {:?}: {e}",
                layer.namespace()
            );
        } else {
            output.enter(layer.wl_surface());
            self.update_surface_scale(layer.wl_surface());
        }
        // Первый configure уйдёт на первом коммите (см. `layer_commit`).
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let outputs: Vec<Output> = self.space.outputs().cloned().collect();
        for output in outputs {
            let mut map = layer_map_for_output(&output);
            let layer = map
                .layers()
                .find(|l| l.layer_surface() == &surface)
                .cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
            }
        }
        // Лаунчер закрылся — фокус возвращается окну.
        let had_focus = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|f| f.surface())
            .is_some_and(|f| &f == surface.wl_surface());
        if had_focus {
            self.focus_top_window();
        }
        self.queue_pointer_refresh();
        self.layers_changed();
    }
}
smithay::delegate_layer_shell!(AppState);

impl AppState {
    pub fn usable_area_for_output(&self, output: &Output) -> Rectangle<i32, Logical> {
        let out_geo = self.output_geometry(output);
        let mut zone = layer_map_for_output(output).non_exclusive_zone();
        if zone.size.w < 1 || zone.size.h < 1 {
            return out_geo;
        }
        zone.loc += out_geo.loc;
        zone
    }

    /// Область экрана без эксклюзивных зон панелей.
    pub fn usable_area(&self) -> Rectangle<i32, Logical> {
        match self.focused_output() {
            Some(output) => self.usable_area_for_output(&output),
            None => self.output_rect(),
        }
    }

    /// Перерасчёт слоёв (сменился размер выхода или зоны панелей).
    pub fn arrange_layers(&mut self) {
        let outputs: Vec<Output> = self.space.outputs().cloned().collect();
        for output in outputs {
            layer_map_for_output(&output).arrange();
        }
    }

    /// Эксклюзивные зоны могли измениться: тайлинг подстраивается.
    fn layers_changed(&mut self) {
        self.layout_dirty = true;
        self.needs_render = true;
    }

    /// Коммит поверхности слоя: первый configure, раскладка, фокус
    /// клавиатуры. `true` — поверхность принадлежит слою.
    pub fn layer_commit(&mut self, surface: &WlSurface) -> bool {
        let Some(output) = self
            .space
            .outputs()
            .find(|o| {
                layer_map_for_output(o)
                    .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .cloned()
        else {
            return false;
        };
        let initial_configure_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .map(|d| {
                    d.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .initial_configure_sent
                })
                .unwrap_or(true)
        });
        let (zone_before, zone_after, layer) = {
            let mut map = layer_map_for_output(&output);
            let before = map.non_exclusive_zone();
            map.arrange();
            let after = map.non_exclusive_zone();
            let layer = map
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned();
            (before, after, layer)
        };
        let Some(layer) = layer else {
            return true;
        };
        if !initial_configure_sent {
            layer.layer_surface().send_configure();
        }
        if zone_before != zone_after {
            self.layers_changed();
        }
        // Лаунчеры (wofi, fuzzel) просят эксклюзивную клавиатуру.
        let state = layer.cached_state();
        let mapped = layer.bbox().size.w > 0 && layer.bbox().size.h > 0;
        let has_fs = self.fullscreen_on_output(&output).is_some();
        let had_focus = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|f| f.surface())
            .as_ref()
            == Some(surface);
        if mapped
            && state.keyboard_interactivity == KeyboardInteractivity::Exclusive
            && matches!(state.layer, Layer::Top | Layer::Overlay)
        {
            if state.layer == Layer::Overlay || (!has_fs && !self.exclusive_overlay_focus()) {
                self.focus_layer(&layer);
            }
        } else if had_focus
            && (!mapped || state.keyboard_interactivity == KeyboardInteractivity::None)
        {
            self.focus_top_window();
        }
        self.needs_render = true;
        true
    }

    pub fn exclusive_overlay_focus(&self) -> bool {
        let Some(focus) = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|f| f.surface())
        else {
            return false;
        };
        self.space.outputs().any(|o| {
            layer_map_for_output(o)
                .layer_for_surface(&focus, WindowSurfaceType::TOPLEVEL)
                .is_some_and(|l| {
                    let cached = l.cached_state();
                    cached.layer == Layer::Overlay
                        && cached.keyboard_interactivity == KeyboardInteractivity::Exclusive
                })
        })
    }

    /// Клавиатурный фокус — поверхности слоя.
    pub fn focus_layer(&mut self, layer: &LayerSurface) {
        if self.locked {
            return;
        }
        if layer.layer() != Layer::Overlay && self.exclusive_overlay_focus() {
            return;
        }
        let surface = layer.wl_surface().clone();
        let Some(kbd) = self.seat.get_keyboard() else {
            return;
        };
        if kbd.current_focus().and_then(|f| f.surface()).as_ref() == Some(&surface) {
            return;
        }
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        self.deactivate_all_windows();
        kbd.set_focus(self, Some(surface.into()), serial);
        self.needs_render = true;
    }

    /// Фокус — верхнему обычному окну активного стола (или никому).
    pub fn focus_top_window(&mut self) {
        if self.locked {
            self.focus_lock_surface();
            return;
        }
        let next = self.fullscreen_window().or_else(|| {
            self.space
                .elements()
                .rev()
                .find(|w| !w.x11_surface().is_some_and(|x| x.is_override_redirect()))
                .cloned()
        });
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

    /// Слой с эксклюзивной клавиатурой держит фокус (лаунчер открыт).
    pub fn exclusive_layer_focus(&self) -> bool {
        let Some(focus) = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|f| f.surface())
        else {
            return false;
        };
        self.space.outputs().any(|o| {
            layer_map_for_output(o)
                .layer_for_surface(&focus, WindowSurfaceType::TOPLEVEL)
                .is_some_and(|l| {
                    l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
                })
        })
    }

    /// Поверхность слоя под экранной точкой: (поверхность, её начало на
    /// экране) и сам слой. Попапы проверяются первыми (могут выходить за панель).
    pub fn layer_surface_under(
        &self,
        pos: Point<f64, Logical>,
        layers: &[Layer],
    ) -> Option<((WlSurface, Point<f64, Logical>), LayerSurface)> {
        let output = self.output_at(pos)?;
        let origin = self.output_geometry(&output).loc;
        let pos = pos - origin.to_f64();
        let map = layer_map_for_output(&output);
        for layer in layers {
            for l in map.layers_on(*layer).rev() {
                let Some(geo) = map.layer_geometry(l) else {
                    continue;
                };
                for (popup, popup_offset) in PopupManager::popups_for_surface(l.wl_surface()) {
                    let offset = geo.loc + popup_offset - popup.geometry().loc;
                    if let Some((surface, loc)) = smithay::desktop::utils::under_from_surface_tree(
                        popup.wl_surface(),
                        pos - offset.to_f64(),
                        (0, 0),
                        WindowSurfaceType::ALL,
                    ) {
                        return Some((
                            (surface, (loc + offset + origin).to_f64()),
                            l.clone(),
                        ));
                    }
                }
            }
            let Some(l) = map.layer_under(*layer, pos) else {
                continue;
            };
            let Some(geo) = map.layer_geometry(l) else {
                continue;
            };
            if let Some((surface, loc)) =
                l.surface_under(pos - geo.loc.to_f64(), WindowSurfaceType::ALL)
            {
                return Some(((surface, (loc + geo.loc + origin).to_f64()), l.clone()));
            }
        }
        None
    }

    /// Слои, которые сейчас перехватывают указатель над окнами в точке `pos`.
    pub fn upper_layers(&self, pos: Point<f64, Logical>) -> &'static [Layer] {
        if self
            .output_at(pos)
            .and_then(|o| self.fullscreen_on_output(&o))
            .is_some()
        {
            &[Layer::Overlay]
        } else {
            &[Layer::Overlay, Layer::Top]
        }
    }

    /// Отправляет кадровые колбэки поверхностям слоёв и чистит мёртвые.
    /// Под полноэкранным окном (`fullscreen`) видны только слои `overlay`,
    /// остальные получают колбэки редко (см. `render::send_frames`).
    pub fn send_layer_frames<T: Into<std::time::Duration> + Copy>(
        &self,
        output: &Output,
        now: T,
        fullscreen: bool,
    ) {
        let mut map = layer_map_for_output(output);
        map.cleanup();
        for layer in map.layers() {
            if fullscreen && layer.layer() != Layer::Overlay {
                layer.send_frame(
                    output,
                    now,
                    Some(crate::render::HIDDEN_FRAME_INTERVAL),
                    |_, _| None,
                );
            } else {
                layer.send_frame(output, now, Some(std::time::Duration::ZERO), |_, _| {
                    Some(output.clone())
                });
            }
        }
    }
}

/// Render-элементы слоёв `layers` (по порядку: первый — верхний),
/// front-to-back, в экранных координатах. Попапы идут перед самим слоем.
pub fn layer_elements(
    renderer: &mut GlesRenderer,
    output: &Output,
    layers: &[Layer],
) -> Vec<CustomRenderElements> {
    let map = layer_map_for_output(output);
    let mut out = Vec::new();
    for layer in layers {
        // Позже размещённые — выше.
        for surface in map.layers_on(*layer).rev() {
            let Some(geo) = map.layer_geometry(surface) else {
                continue;
            };
            for (popup, popup_offset) in PopupManager::popups_for_surface(surface.wl_surface()) {
                let offset = geo.loc + output.current_location() + popup_offset - popup.geometry().loc;
                let popup_elems: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                    render_elements_from_surface_tree(
                        renderer,
                        popup.wl_surface(),
                        offset.to_physical(1),
                        Scale::from(1.0),
                        1.0,
                        Kind::Unspecified,
                    );
                out.extend(popup_elems.into_iter().map(CustomRenderElements::Surface));
            }
            let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = surface.render_elements(
                renderer,
                (geo.loc + output.current_location()).to_physical(1),
                Scale::from(1.0),
                1.0,
            );
            out.extend(elements.into_iter().map(CustomRenderElements::Surface));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{Mode, PhysicalProperties, Subpixel};
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;

    #[test]
    fn upper_layers_respects_per_output_fullscreen() {
        let display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);

        for (name, x) in [("DP-1", 0), ("HDMI-A-1", 1920)] {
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
        }
        state.ensure_output_workspaces();
        assert_eq!(state.upper_layers((100.0, 100.0).into()), &[Layer::Overlay, Layer::Top]);
        assert_eq!(state.upper_layers((2000.0, 100.0).into()), &[Layer::Overlay, Layer::Top]);
    }
}
