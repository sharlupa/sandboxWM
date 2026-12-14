//! zwlr-output-power-management-v1 + DPMS power state per output.

use std::collections::HashMap;

use smithay::output::Output;
use wayland_protocols_wlr::output_power_management::v1::server::{
    zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
    zwlr_output_power_v1::{self, Mode, ZwlrOutputPowerV1},
};
use wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::{ClientId, GlobalId},
};

use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMode {
    Off,
    On,
}

impl From<PowerMode> for Mode {
    fn from(m: PowerMode) -> Self {
        match m {
            PowerMode::Off => Mode::Off,
            PowerMode::On => Mode::On,
        }
    }
}

pub struct OutputPowerState {
    _global: GlobalId,
    pub modes: HashMap<String, PowerMode>,
    pub listeners: Vec<(ZwlrOutputPowerV1, String)>,
    pub pending_drm: Vec<(String, PowerMode)>,
}

impl OutputPowerState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ZwlrOutputPowerManagerV1, ()> + 'static,
    {
        let global = display.create_global::<D, ZwlrOutputPowerManagerV1, ()>(1, ());
        Self {
            _global: global,
            modes: HashMap::new(),
            listeners: Vec::new(),
            pending_drm: Vec::new(),
        }
    }

    pub fn is_on(&self, output_name: &str) -> bool {
        self.modes.get(output_name).copied().unwrap_or(PowerMode::On) == PowerMode::On
    }
}

impl GlobalDispatch<ZwlrOutputPowerManagerV1, (), AppState> for OutputPowerState {
    fn bind(
        _state: &mut AppState,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputPowerManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AppState>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, (), AppState> for OutputPowerState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        _resource: &ZwlrOutputPowerManagerV1,
        request: zwlr_output_power_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AppState>,
    ) {
        if let zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } = request {
            let Some(out) = Output::from_resource(&output) else {
                let pwr = data_init.init(id, None);
                pwr.failed();
                return;
            };
            let name = out.name();
            let cur = state
                .output_power_state
                .modes
                .get(&name)
                .copied()
                .unwrap_or(PowerMode::On);
            let pwr = data_init.init(id, Some(name.clone()));
            pwr.mode(cur.into());
            state.output_power_state.listeners.push((pwr, name));
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, Option<String>, AppState> for OutputPowerState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        resource: &ZwlrOutputPowerV1,
        request: zwlr_output_power_v1::Request,
        data: &Option<String>,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AppState>,
    ) {
        if let zwlr_output_power_v1::Request::SetMode { mode } = request {
            let Some(name) = data.as_deref() else {
                resource.failed();
                return;
            };
            let power = match mode.into_result() {
                Ok(Mode::On) => PowerMode::On,
                Ok(Mode::Off) => PowerMode::Off,
                _ => {
                    resource.post_error(
                        zwlr_output_power_v1::Error::InvalidMode,
                        "invalid power mode",
                    );
                    return;
                }
            };
            state.set_output_power(name, power);
        }
    }

    fn destroyed(
        state: &mut AppState,
        _client: ClientId,
        resource: &ZwlrOutputPowerV1,
        _data: &Option<String>,
    ) {
        state
            .output_power_state
            .listeners
            .retain(|(r, _)| r != resource);
    }
}

#[macro_export]
macro_rules! delegate_output_power {
    ($ty: ty) => {
        wayland_server::delegate_global_dispatch!($ty: [
            wayland_protocols_wlr::output_power_management::v1::server::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1: ()
        ] => $crate::output_power::OutputPowerState);
        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::output_power_management::v1::server::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1: ()
        ] => $crate::output_power::OutputPowerState);
        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::output_power_management::v1::server::zwlr_output_power_v1::ZwlrOutputPowerV1: Option<String>
        ] => $crate::output_power::OutputPowerState);
    };
}

impl AppState {
    pub fn set_output_power(&mut self, output_name: &str, mode: PowerMode) {
        let prev = self
            .output_power_state
            .modes
            .insert(output_name.to_string(), mode);
        if prev != Some(mode) {
            self.output_power_state
                .pending_drm
                .push((output_name.to_string(), mode));
            self.output_power_state
                .listeners
                .retain(|(r, _)| r.is_alive());
            for (listener, name) in &self.output_power_state.listeners {
                if name == output_name {
                    listener.mode(mode.into());
                }
            }
            self.needs_render = true;
        }
    }

    pub fn toggle_output_power(&mut self, action: &str, target: Option<&str>) {
        let names: Vec<String> = match target {
            Some(n) => vec![n.to_string()],
            None => self.space.outputs().map(Output::name).collect(),
        };
        for name in names {
            let next = match action {
                "on" => PowerMode::On,
                "off" => PowerMode::Off,
                "toggle" => {
                    if self.output_power_state.is_on(&name) {
                        PowerMode::Off
                    } else {
                        PowerMode::On
                    }
                }
                _ => continue,
            };
            self.set_output_power(&name, next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{Mode, PhysicalProperties, Subpixel};
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;

    #[test]
    fn dpms_toggle_updates_modes_and_queues_drm() {
        let display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        let out = Output::new(
            "DP-1".into(),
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
            None,
        );
        state.space.map_output(&out, (0, 0));

        assert!(state.output_power_state.is_on("DP-1"));
        state.toggle_output_power("toggle", Some("DP-1"));
        assert!(!state.output_power_state.is_on("DP-1"));
        assert_eq!(
            state.output_power_state.pending_drm,
            vec![("DP-1".to_string(), PowerMode::Off)]
        );
        state.toggle_output_power("on", None);
        assert!(state.output_power_state.is_on("DP-1"));
    }
}
