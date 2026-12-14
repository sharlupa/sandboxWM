//! Logical desktop geometry; output positions never depend on the physics camera.
use crate::state::AppState;
use smithay::{
    output::Output,
    utils::{Logical, Point, Rectangle},
};

impl AppState {
    pub fn output_geometry(&self, output: &Output) -> Rectangle<i32, Logical> {
        let origin = self
            .output_positions
            .get(&output.name())
            .copied()
            .unwrap_or_default();
        let size = output
            .current_mode()
            .map(|m| {
                output
                    .current_transform()
                    .transform_size(m.size)
                    .to_f64()
                    .to_logical(output.current_scale().fractional_scale())
                    .to_i32_round()
            })
            .unwrap_or_else(|| (1, 1).into());
        Rectangle::new(origin, size)
    }

    pub fn desktop_geometry(&self) -> Rectangle<i32, Logical> {
        self.space
            .outputs()
            .map(|o| self.output_geometry(o))
            .reduce(|a, b| a.merge(b))
            .unwrap_or_else(|| Rectangle::new((0, 0).into(), (1920, 1080).into()))
    }

    pub fn output_at(&self, pos: Point<f64, Logical>) -> Option<Output> {
        self.space
            .outputs()
            .find(|o| self.output_geometry(o).to_f64().contains(pos))
            .cloned()
    }

    pub fn window_output(&self, window: &smithay::desktop::Window) -> Option<Output> {
        self.space
            .element_geometry(window)
            .and_then(|r| {
                self.output_at(
                    (
                        r.loc.x as f64 + r.size.w as f64 / 2.0,
                        r.loc.y as f64 + r.size.h as f64 / 2.0,
                    )
                        .into(),
                )
            })
            .or_else(|| self.output_at(self.pointer_location))
            .or_else(|| self.space.outputs().next().cloned())
    }

    pub fn constrain_pointer(&self, target: Point<f64, Logical>) -> Point<f64, Logical> {
        if self.output_at(target).is_some() {
            return target;
        }
        self.space
            .outputs()
            .map(|o| {
                let r = self.output_geometry(o);
                let max_x = (r.loc.x + r.size.w - 1).max(r.loc.x) as f64;
                let max_y = (r.loc.y + r.size.h - 1).max(r.loc.y) as f64;
                let point: Point<f64, Logical> = (
                    target.x.clamp(r.loc.x as f64, max_x),
                    target.y.clamp(r.loc.y as f64, max_y),
                )
                    .into();
                let delta = point - target;
                (point, delta.x * delta.x + delta.y * delta.y)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|x| x.0)
            .unwrap_or(target)
    }

    pub fn tiling_areas(&self) -> Vec<Rectangle<i32, Logical>> {
        let mut outputs: Vec<_> = self.space.outputs().cloned().collect();
        outputs.sort_by_key(|o| {
            let r = self.output_geometry(o);
            (r.loc.x, r.loc.y, o.name())
        });
        let areas: Vec<_> = outputs
            .iter()
            .map(|o| {
                let r = self.output_geometry(o);
                let mut zone = smithay::desktop::layer_map_for_output(o).non_exclusive_zone();
                if zone.size.w < 1 || zone.size.h < 1 {
                    zone = Rectangle::from_size(r.size);
                }
                zone.loc += r.loc;
                let (_, gaps_out) = self.effective_gaps();
                crate::tiling::shrink(zone, gaps_out)
            })
            .collect();
        if areas.is_empty() {
            let (_, gaps_out) = self.effective_gaps();
            vec![crate::tiling::shrink(
                self.desktop_geometry(),
                gaps_out,
            )]
        } else {
            areas
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_dpi_and_negative_origins_keep_pointer_on_real_outputs() {
        let display = smithay::reexports::wayland_server::Display::<AppState>::new().unwrap();
        let event_loop = smithay::reexports::calloop::EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        for (name, physical, scale, origin) in [
            ("left", (1000, 800), 1.25, (-800, 0)),
            ("right", (1920, 1080), 1.0, (100, 0)),
        ] {
            let output = Output::new(
                name.into(),
                smithay::output::PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: smithay::output::Subpixel::Unknown,
                    make: "test".into(),
                    model: name.into(),
                },
            );
            output.change_current_state(
                Some(smithay::output::Mode {
                    size: physical.into(),
                    refresh: 60000,
                }),
                None,
                Some(smithay::output::Scale::Fractional(scale)),
                Some(origin.into()),
            );
            state.output_positions.insert(name.into(), origin.into());
            state.space.map_output(&output, origin);
        }
        assert_eq!(
            state.desktop_geometry(),
            Rectangle::new((-800, 0).into(), (2820, 1080).into())
        );
        let left = state.output_at((-400.0, 300.0).into()).unwrap();
        assert_eq!(state.output_geometry(&left).size, (800, 640).into());
        assert!(state.output_at((50.0, 400.0).into()).is_none());
        let clamped = state.constrain_pointer((50.0, 400.0).into());
        assert!(state.output_at(clamped).is_some());
        assert_eq!(
            state.constrain_pointer((-999.0, -20.0).into()),
            (-800.0, 0.0).into()
        );
        assert!(
            state
                .tiling_areas()
                .iter()
                .all(|r| r.size.w > 0 && r.size.h > 0)
        );
    }
}
