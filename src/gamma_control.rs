//! zwlr-gamma-control-manager-v1: CRTC gamma LUT control (e.g. wlsunset, gammastep).

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::OwnedFd;

use smithay::output::Output;
use wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};
use wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::{ClientId, GlobalId},
};

use crate::state::AppState;

pub struct GammaRamp {
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

pub struct GammaControlState {
    _global: GlobalId,
    /// Output name -> CRTC gamma ramp length (e.g. 256).
    pub sizes: HashMap<String, u32>,
    /// Output name -> active exclusive client control object.
    pub active: HashMap<String, ZwlrGammaControlV1>,
    /// Pending CRTC LUT updates consumed by the DRM backend.
    pub pending: HashMap<String, GammaRamp>,
}

impl GammaControlState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ZwlrGammaControlManagerV1, ()> + 'static,
    {
        let global = display.create_global::<D, ZwlrGammaControlManagerV1, ()>(1, ());
        Self {
            _global: global,
            sizes: HashMap::new(),
            active: HashMap::new(),
            pending: HashMap::new(),
        }
    }

    pub fn identity_ramp(len: u32) -> GammaRamp {
        let len = len.max(2) as usize;
        let max_val = u16::MAX as f64;
        let mut ramp = Vec::with_capacity(len);
        for i in 0..len {
            let v = ((i as f64 / (len - 1) as f64) * max_val).round() as u16;
            ramp.push(v);
        }
        GammaRamp {
            red: ramp.clone(),
            green: ramp.clone(),
            blue: ramp,
        }
    }
}

fn parse_gamma_fd(fd: OwnedFd, gamma_size: u32) -> Result<GammaRamp, &'static str> {
    let n = gamma_size as usize;
    let expected_bytes = n
        .checked_mul(6)
        .ok_or("gamma size overflow")?;
    let mut file = std::fs::File::from(fd);
    let mut buf = Vec::with_capacity(expected_bytes + 1);
    let read = file
        .by_ref()
        .take((expected_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| "failed to read gamma fd")?;
    if read != expected_bytes {
        return Err("gamma table byte size mismatch");
    }
    let mut channels = buf
        .chunks_exact(2)
        .map(|b| u16::from_ne_bytes([b[0], b[1]]))
        .collect::<Vec<_>>();
    let blue = channels.split_off(2 * n);
    let green = channels.split_off(n);
    let red = channels;
    Ok(GammaRamp { red, green, blue })
}

impl GlobalDispatch<ZwlrGammaControlManagerV1, (), AppState> for GammaControlState {
    fn bind(
        _state: &mut AppState,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AppState>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, (), AppState> for GammaControlState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        _resource: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AppState>,
    ) {
        if let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request {
            let Some(out) = Output::from_resource(&output) else {
                let ctrl = data_init.init(id, None);
                ctrl.failed();
                return;
            };
            let name = out.name();
            let gamma_size = state.gamma_control_state.sizes.get(&name).copied().unwrap_or(0);
            let occupied = state
                .gamma_control_state
                .active
                .get(&name)
                .is_some_and(Resource::is_alive);
            if gamma_size == 0 || occupied {
                let ctrl = data_init.init(id, None);
                ctrl.failed();
                return;
            }
            let ctrl = data_init.init(id, Some(name.clone()));
            ctrl.gamma_size(gamma_size);
            state.gamma_control_state.active.insert(name, ctrl);
        }
    }
}

fn release_gamma_control(state: &mut AppState, resource: &ZwlrGammaControlV1, data: &Option<String>) {
    let Some(name) = data.as_deref() else {
        return;
    };
    if state.gamma_control_state.active.get(name) == Some(resource) {
        state.gamma_control_state.active.remove(name);
        if let Some(&len) = state.gamma_control_state.sizes.get(name)
            && len > 0
        {
            state
                .gamma_control_state
                .pending
                .insert(name.to_string(), GammaControlState::identity_ramp(len));
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, Option<String>, AppState> for GammaControlState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        data: &Option<String>,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AppState>,
    ) {
        match request {
            zwlr_gamma_control_v1::Request::SetGamma { fd } => {
                let Some(name) = data.as_deref() else {
                    resource.failed();
                    return;
                };
                if state.gamma_control_state.active.get(name) != Some(resource) {
                    resource.failed();
                    return;
                }
                let size = state
                    .gamma_control_state
                    .sizes
                    .get(name)
                    .copied()
                    .unwrap_or(0);
                if size == 0 {
                    resource.failed();
                    return;
                }
                match parse_gamma_fd(fd, size) {
                    Ok(ramp) => {
                        state
                            .gamma_control_state
                            .pending
                            .insert(name.to_string(), ramp);
                    }
                    Err(msg) => {
                        resource.post_error(zwlr_gamma_control_v1::Error::InvalidGamma, msg);
                        release_gamma_control(state, resource, data);
                    }
                }
            }
            zwlr_gamma_control_v1::Request::Destroy => {
                release_gamma_control(state, resource, data);
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut AppState,
        _client: ClientId,
        resource: &ZwlrGammaControlV1,
        data: &Option<String>,
    ) {
        release_gamma_control(state, resource, data);
    }
}

#[macro_export]
macro_rules! delegate_gamma_control {
    ($ty: ty) => {
        wayland_server::delegate_global_dispatch!($ty: [
            wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1: ()
        ] => $crate::gamma_control::GammaControlState);
        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1: ()
        ] => $crate::gamma_control::GammaControlState);
        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_v1::ZwlrGammaControlV1: Option<String>
        ] => $crate::gamma_control::GammaControlState);
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::IntoRawFd;

    #[test]
    fn identity_ramp_is_linear_and_validates_fd_size() {
        let id = GammaControlState::identity_ramp(256);
        assert_eq!(id.red.len(), 256);
        assert_eq!(id.red[0], 0);
        assert_eq!(id.red[255], u16::MAX);

        let mut tmp = std::fs::File::from(
            smithay::reexports::rustix::fs::memfd_create(
                "gamma-test",
                smithay::reexports::rustix::fs::MemfdFlags::CLOEXEC,
            )
            .unwrap(),
        );
        for v in id.red.iter().chain(&id.green).chain(&id.blue) {
            tmp.write_all(&v.to_ne_bytes()).unwrap();
        }
        use std::io::Seek;
        tmp.rewind().unwrap();
        let fd = unsafe {
            use std::os::fd::FromRawFd;
            OwnedFd::from_raw_fd(tmp.into_raw_fd())
        };
        let parsed = parse_gamma_fd(fd, 256).unwrap();
        assert_eq!(parsed.red, id.red);
        assert_eq!(parsed.blue[255], u16::MAX);
    }
}
