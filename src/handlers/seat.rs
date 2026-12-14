//! wl_seat (фокус клавиатуры, курсор) и буфер обмена: wl_data_device и
//! primary selection.

use smithay::input::{Seat, SeatHandler, SeatState, pointer::CursorImageStatus};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    set_data_device_focus,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};

use crate::state::AppState;
use smithay::wayland::selection::{SelectionSource, SelectionTarget};
use std::os::fd::OwnedFd;

impl SeatHandler for AppState {
    type KeyboardFocus = crate::focus::KeyboardFocusTarget;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }
    fn focus_changed(
        &mut self,
        seat: &Seat<Self>,
        focused: Option<&crate::focus::KeyboardFocusTarget>,
    ) {
        let focused = focused.and_then(|f| f.surface());
        let focused = focused.as_ref();
        // Буфер обмена привязан к клиенту с клавиатурным фокусом: без этого
        // клиент не получает wl_data_offer и копирование/вставка не работают.
        let client = if self.locked {
            None
        } else {
            focused.and_then(|s| self.display_handle.get_client(s.id()).ok())
        };
        set_data_device_focus(&self.display_handle, seat, client.clone());
        set_primary_focus(&self.display_handle, seat, client);
        {
            use smithay::wayland::text_input::TextInputSeat;
            let text_input = seat.text_input();
            if text_input.focus().as_ref() != focused {
                text_input.leave();
                text_input.set_focus(focused.cloned());
                text_input.enter();
            }
        }
        // Клавиатура ушла с игры — захват мыши снимается.
        self.release_constraint_on_focus_change(focused);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.needs_render = true;
    }
}
smithay::delegate_seat!(AppState);

impl SelectionHandler for AppState {
    type SelectionUserData = smithay::xwayland::xwm::XwmId;

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        if self.locked {
            return;
        }
        if let Some(xwm) = self.xwm.as_mut() {
            if let Err(err) = xwm.new_selection(ty, source.map(|s| s.mime_types())) {
                eprintln!("[clipboard] Wayland → X11: {err}");
            }
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        user_data: &Self::SelectionUserData,
    ) {
        if self.locked {
            return;
        }
        if let Some(xwm) = self.xwm.as_mut().filter(|x| x.id() == *user_data) {
            if let Err(err) = xwm.send_selection(ty, mime_type, fd, self.loop_handle.clone()) {
                eprintln!("[clipboard] X11 → Wayland: {err}");
            }
        }
    }
}

impl DataDeviceHandler for AppState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for AppState {}
impl ServerDndGrabHandler for AppState {}

impl PrimarySelectionHandler for AppState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

smithay::delegate_data_device!(AppState);
smithay::delegate_primary_selection!(AppState);

impl smithay::wayland::selection::wlr_data_control::DataControlHandler for AppState {
    fn data_control_state(
        &self,
    ) -> &smithay::wayland::selection::wlr_data_control::DataControlState {
        &self.data_control_state
    }
}
smithay::delegate_data_control!(AppState);
impl smithay::wayland::selection::ext_data_control::DataControlHandler for AppState {
    fn data_control_state(
        &self,
    ) -> &smithay::wayland::selection::ext_data_control::DataControlState {
        &self.ext_data_control_state
    }
}
smithay::delegate_ext_data_control!(AppState);
