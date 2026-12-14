//! wl_output / xdg-output, wlr-output-management и wlr-screencopy.

use smithay::wayland::output::OutputHandler;

use crate::state::AppState;

impl OutputHandler for AppState {
    fn output_bound(
        &mut self,
        output: smithay::output::Output,
        wl_output: smithay::reexports::wayland_server::protocol::wl_output::WlOutput,
    ) {
        self.ext_workspace_output_bound(&output, &wl_output);
    }
}
smithay::delegate_output!(AppState);

impl smithay::wayland::fractional_scale::FractionalScaleHandler for AppState {
    fn new_fractional_scale(
        &mut self,
        surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) {
        self.update_surface_scale(&surface);
    }
}
smithay::delegate_fractional_scale!(AppState);

impl AppState {
    pub fn update_surface_scale(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) {
        let root = crate::input::constraints::root_surface(surface);
        let output = self
            .window_for_surface(&root)
            .and_then(|w| self.window_output(&w))
            .or_else(|| {
                self.space
                    .outputs()
                    .find(|o| {
                        smithay::desktop::layer_map_for_output(o)
                            .layer_for_surface(&root, smithay::desktop::WindowSurfaceType::ALL)
                            .is_some()
                    })
                    .cloned()
            })
            .or_else(|| {
                self.lock_surfaces
                    .iter()
                    .find(|(_, s)| s.wl_surface() == &root)
                    .map(|(o, _)| o.clone())
            })
            .or_else(|| self.output_at(self.pointer_location));
        let scale = output.map_or(1.0, |o| o.current_scale().fractional_scale());
        smithay::wayland::compositor::with_states(surface, |states| {
            smithay::wayland::fractional_scale::with_fractional_scale(states, |s| {
                s.set_preferred_scale(scale)
            });
            smithay::wayland::compositor::send_surface_state(
                surface,
                states,
                scale.ceil() as i32,
                smithay::utils::Transform::Normal,
            );
        });
    }
}

impl AsMut<crate::screencopy::ScreencopyState> for AppState {
    fn as_mut(&mut self) -> &mut crate::screencopy::ScreencopyState {
        &mut self.screencopy_state
    }
}

impl AsMut<crate::output_manager::OutputManagerState> for AppState {
    fn as_mut(&mut self) -> &mut crate::output_manager::OutputManagerState {
        &mut self.wlr_output_manager_state
    }
}

impl crate::output_manager::OutputManagerHandler for AppState {
    fn outputs(
        &self,
    ) -> Vec<(
        smithay::output::Output,
        Option<smithay::utils::Point<i32, smithay::utils::Logical>>,
    )> {
        self.space
            .outputs()
            .map(|o| (o.clone(), Some(self.output_geometry(o).loc)))
            .collect()
    }
}

crate::delegate_screencopy!(AppState);
crate::delegate_output_manager!(AppState);
crate::delegate_foreign_toplevel!(AppState);
crate::delegate_output_power!(AppState);
crate::delegate_gamma_control!(AppState);
