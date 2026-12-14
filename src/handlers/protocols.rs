//! Standard Wayland protocols built into Smithay 0.7:
//! cursor-shape, xdg-activation, xdg-foreign, xdg-dialog, single-pixel-buffer,
//! alpha-modifier, pointer-gestures, presentation-time, text-input-v3,
//! input-method-v2, keyboard-shortcuts-inhibit, xwayland-keyboard-grab, and
//! ext-foreign-toplevel-list.

use std::time::Duration;

use smithay::backend::renderer::element::RenderElementStates;
use smithay::desktop::Window;
use smithay::desktop::utils::{
    OutputPresentationFeedback, surface_presentation_feedback_flags_from_states,
    take_presentation_feedback_surface_tree,
};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelListHandler, ForeignToplevelListState,
};
use smithay::wayland::input_method::{InputMethodHandler, PopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
};
use smithay::wayland::shell::xdg::{ToplevelSurface, dialog::XdgDialogHandler};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::wayland::xdg_foreign::{XdgForeignHandler, XdgForeignState};
use smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabHandler;

use crate::focus::KeyboardFocusTarget;
use crate::state::AppState;

impl TabletSeatHandler for AppState {}
smithay::delegate_cursor_shape!(AppState);
smithay::delegate_single_pixel_buffer!(AppState);
smithay::delegate_alpha_modifier!(AppState);
smithay::delegate_pointer_gestures!(AppState);
smithay::delegate_presentation!(AppState);
smithay::delegate_text_input_manager!(AppState);

impl XdgActivationHandler for AppState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.xdg_activation_state.remove_token(&token);
        if self.locked || token_data.timestamp.elapsed() >= Duration::from_secs(10) {
            return;
        }
        let root = crate::input::constraints::root_surface(&surface);
        let Some(window) = self.any_window_for_surface(&root) else {
            return;
        };
        let ws = self.workspace_of_window(&window);
        if !self.is_workspace_visible(ws) {
            let out_name = self
                .output_for_workspace(ws)
                .or_else(|| self.focused_output())
                .map(|o| o.name());
            if let Some(name) = out_name {
                self.switch_workspace_on_output(&name, ws);
            }
        }
        self.focus_window(&window);
    }
}
smithay::delegate_xdg_activation!(AppState);

impl XdgForeignHandler for AppState {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.xdg_foreign_state
    }
}
smithay::delegate_xdg_foreign!(AppState);

impl XdgDialogHandler for AppState {
    fn modal_changed(&mut self, toplevel: ToplevelSurface, is_modal: bool) {
        if let Some(window) = self.any_window_for_surface(toplevel.wl_surface())
            && is_modal
            && !self.is_fullscreen(&window)
        {
            self.set_tiled_floating(&window, true);
        }
    }
}
smithay::delegate_xdg_dialog!(AppState);

impl InputMethodHandler for AppState {
    fn new_popup(&mut self, surface: PopupSurface) {
        self.input_method_popups.retain(PopupSurface::alive);
        self.input_method_popups.push(surface);
        self.needs_render = true;
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        self.input_method_popups.retain(|p| p != &surface && p.alive());
        self.needs_render = true;
    }

    fn popup_repositioned(&mut self, _surface: PopupSurface) {
        self.needs_render = true;
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        let root = crate::input::constraints::root_surface(parent);
        if let Some(origin) = self.surface_screen_origin(&root) {
            if let Some(window) = self.any_window_for_surface(&root) {
                let size = window.geometry().size;
                return Rectangle::new((origin.x.round() as i32, origin.y.round() as i32).into(), size);
            }
        }
        Rectangle::default()
    }
}
smithay::delegate_input_method_manager!(AppState);

impl KeyboardShortcutsInhibitHandler for AppState {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}
smithay::delegate_keyboard_shortcuts_inhibit!(AppState);

impl XWaylandKeyboardGrabHandler for AppState {
    fn keyboard_focus_for_xsurface(&self, surface: &WlSurface) -> Option<Self::KeyboardFocus> {
        self.any_window_for_surface(surface)
            .and_then(|w| KeyboardFocusTarget::for_window(&w))
    }
}
smithay::delegate_xwayland_keyboard_grab!(AppState);

impl ForeignToplevelListHandler for AppState {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_list_state
    }
}
smithay::delegate_foreign_toplevel_list!(AppState);

impl AppState {
    pub fn take_presentation_feedback(
        &self,
        output: &Output,
        states: &RenderElementStates,
    ) -> OutputPresentationFeedback {
        let mut feedback = OutputPresentationFeedback::new(output);
        if self.locked {
            if let Some(lock) = self.lock_surface_for(output) {
                take_presentation_feedback_surface_tree(
                    lock.wl_surface(),
                    &mut feedback,
                    |_, _| Some(output.clone()),
                    |surface, _| {
                        surface_presentation_feedback_flags_from_states(surface, states)
                    },
                );
            }
            return feedback;
        }
        let ws_idx = self
            .workspace_for_output(&output.name())
            .unwrap_or(self.active_workspace);
        let fullscreen = self.fullscreen_on_output(output);
        for window in self.space.elements() {
            let is_or = window
                .x11_surface()
                .is_some_and(|x| x.is_override_redirect());
            let on_output = fullscreen.as_ref() == Some(window)
                || is_or
                || self.space.outputs_for_element(window).contains(output)
                || self.workspace_of_window(window) == ws_idx;
            if !on_output {
                continue;
            }
            // Resolve primary output outside `take_presentation_feedback`: Smithay holds
            // each surface's internal `Mutex` while invoking the callback, so calling
            // `root_surface`/`get_parent` inside the callback deadlocks the main thread.
            let primary_output = self
                .output_for_workspace(self.workspace_of_window(window))
                .or_else(|| Some(output.clone()));
            window.take_presentation_feedback(
                &mut feedback,
                |_, _| primary_output.clone(),
                |surface, _| surface_presentation_feedback_flags_from_states(surface, states),
            );
        }
        for layer in smithay::desktop::layer_map_for_output(output).layers() {
            take_presentation_feedback_surface_tree(
                layer.wl_surface(),
                &mut feedback,
                |_, _| Some(output.clone()),
                |surface, _| surface_presentation_feedback_flags_from_states(surface, states),
            );
        }
        feedback
    }

    pub fn winit_presentation_feedback_flags() -> wp_presentation_feedback::Kind {
        wp_presentation_feedback::Kind::Vsync
    }

    /// Synchronize `ext-foreign-toplevel-list-v1` handles with current non-OR windows.
    pub fn sync_foreign_toplevel_list(&mut self) {
        let mut all_windows: Vec<Window> = self
            .space
            .elements()
            .filter(|w| !w.x11_surface().is_some_and(|x| x.is_override_redirect()))
            .cloned()
            .collect();
        for ws in &self.workspaces {
            all_windows.extend(
                ws.windows
                    .iter()
                    .filter(|w| !w.x11_surface().is_some_and(|x| x.is_override_redirect()))
                    .cloned(),
            );
        }

        let removed: Vec<Window> = self
            .foreign_toplevel_list_handles
            .keys()
            .filter(|w| !all_windows.contains(w))
            .cloned()
            .collect();
        for w in removed {
            if let Some(handle) = self.foreign_toplevel_list_handles.remove(&w) {
                handle.send_closed();
                self.foreign_toplevel_list_state.remove_toplevel(&handle);
            }
        }

        for w in all_windows {
            let title = crate::sandbox::window_title(&w);
            let app_id = crate::sandbox::window_app_id(&w);
            if let Some(handle) = self.foreign_toplevel_list_handles.get(&w) {
                handle.send_title(&title);
                handle.send_app_id(&app_id);
                handle.send_done();
            } else {
                let handle = self
                    .foreign_toplevel_list_state
                    .new_toplevel::<Self>(&title, &app_id);
                handle.send_done();
                self.foreign_toplevel_list_handles.insert(w, handle);
            }
        }
    }
}
