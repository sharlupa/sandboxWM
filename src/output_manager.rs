//! zwlr-output-manager-v1 (v4): live output state, mode enumeration, and Test/Apply configuration.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use smithay::output::{Mode, Output};
use smithay::utils::{Logical, Point, Transform};
use wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};
use wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::{ClientId, GlobalId},
    protocol::wl_output,
};

use crate::config::OutputConfig;
use crate::state::AppState;

pub trait OutputManagerHandler {
    fn outputs(&self) -> Vec<(Output, Option<Point<i32, Logical>>)>;
}

struct ManagerInstance {
    manager: ZwlrOutputManagerV1,
    stopped: bool,
    heads: Vec<ZwlrOutputHeadV1>,
}

#[derive(Clone)]
pub struct HeadData {
    pub name: String,
}

#[derive(Clone)]
pub struct ModeData {
    pub mode: Mode,
}

#[derive(Clone)]
struct PendingHeadConfig {
    name: String,
    enabled: bool,
    mode: Option<Mode>,
    custom_mode: Option<(i32, i32, i32)>,
    position: Option<[i32; 2]>,
    transform: Option<String>,
    scale: Option<f64>,
}

#[derive(Default)]
struct ConfigInner {
    serial: u32,
    heads: Vec<PendingHeadConfig>,
    used: bool,
}

#[derive(Clone)]
pub struct ConfigData(Arc<Mutex<ConfigInner>>);

#[derive(Clone)]
pub struct ConfigHeadData {
    name: String,
    config: Arc<Mutex<ConfigInner>>,
}

pub struct OutputManagerState {
    _global: GlobalId,
    serial: u32,
    instances: Vec<ManagerInstance>,
}

impl std::fmt::Debug for OutputManagerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputManagerState")
            .field("serial", &self.serial)
            .field("instances", &self.instances.len())
            .finish()
    }
}

impl OutputManagerState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ZwlrOutputManagerV1, ()> + 'static,
    {
        let global = display.create_global::<D, ZwlrOutputManagerV1, ()>(4, ());
        Self {
            _global: global,
            serial: 1,
            instances: Vec::new(),
        }
    }
}

fn to_wl_transform(t: Transform) -> wl_output::Transform {
    match t {
        Transform::Normal => wl_output::Transform::Normal,
        Transform::_90 => wl_output::Transform::_90,
        Transform::_180 => wl_output::Transform::_180,
        Transform::_270 => wl_output::Transform::_270,
        Transform::Flipped => wl_output::Transform::Flipped,
        Transform::Flipped90 => wl_output::Transform::Flipped90,
        Transform::Flipped180 => wl_output::Transform::Flipped180,
        Transform::Flipped270 => wl_output::Transform::Flipped270,
    }
}

fn transform_name(t: wl_output::Transform) -> Option<&'static str> {
    match t {
        wl_output::Transform::Normal => Some("normal"),
        wl_output::Transform::_90 => Some("90"),
        wl_output::Transform::_180 => Some("180"),
        wl_output::Transform::_270 => Some("270"),
        wl_output::Transform::Flipped => Some("flipped"),
        wl_output::Transform::Flipped90 => Some("flipped-90"),
        wl_output::Transform::Flipped180 => Some("flipped-180"),
        wl_output::Transform::Flipped270 => Some("flipped-270"),
        _ => None,
    }
}

fn advertise_heads(
    manager: &ZwlrOutputManagerV1,
    client: &Client,
    dh: &DisplayHandle,
    outputs: &[(Output, Option<Point<i32, Logical>>)],
    old_heads: &mut Vec<ZwlrOutputHeadV1>,
    serial: u32,
) {
    for old in old_heads.drain(..) {
        old.finished();
    }
    for (output, loc) in outputs {
        let Ok(head) = client.create_resource::<ZwlrOutputHeadV1, _, AppState>(
            dh,
            manager.version(),
            HeadData {
                name: output.name(),
            },
        ) else {
            continue;
        };
        manager.head(&head);
        head.name(output.name());
        head.description(output.description());
        let props = output.physical_properties();
        head.physical_size(props.size.w, props.size.h);

        let current_mode = output.current_mode();
        let preferred_mode = output.preferred_mode();
        let mut modes = output.modes();
        if let Some(cm) = current_mode
            && !modes.contains(&cm)
        {
            modes.push(cm);
        }
        for mode in modes {
            let Ok(wlr_mode) = client.create_resource::<ZwlrOutputModeV1, _, AppState>(
                dh,
                head.version(),
                ModeData { mode },
            ) else {
                continue;
            };
            head.mode(&wlr_mode);
            wlr_mode.size(mode.size.w, mode.size.h);
            wlr_mode.refresh(mode.refresh);
            if preferred_mode == Some(mode) {
                wlr_mode.preferred();
            }
            if current_mode == Some(mode) {
                head.current_mode(&wlr_mode);
            }
        }

        head.enabled(1);
        let pos = loc.unwrap_or_default();
        head.position(pos.x, pos.y);
        head.transform(to_wl_transform(output.current_transform()));
        head.scale(output.current_scale().fractional_scale());
        old_heads.push(head);
    }
    manager.done(serial);
}

impl GlobalDispatch<ZwlrOutputManagerV1, (), AppState> for OutputManagerState {
    fn bind(
        state: &mut AppState,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AppState>,
    ) {
        let manager = data_init.init(resource, ());
        let outputs = state.outputs();
        let serial = state.wlr_output_manager_state.serial;
        let mut heads = Vec::new();
        advertise_heads(&manager, client, dh, &outputs, &mut heads, serial);
        state
            .wlr_output_manager_state
            .instances
            .push(ManagerInstance {
                manager,
                stopped: false,
                heads,
            });
    }
}

impl Dispatch<ZwlrOutputManagerV1, (), AppState> for OutputManagerState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, AppState>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    ConfigData(Arc::new(Mutex::new(ConfigInner {
                        serial,
                        heads: Vec::new(),
                        used: false,
                    }))),
                );
            }
            zwlr_output_manager_v1::Request::Stop => {
                if let Some(inst) = state
                    .wlr_output_manager_state
                    .instances
                    .iter_mut()
                    .find(|i| &i.manager == resource)
                {
                    inst.stopped = true;
                }
                resource.finished();
                state
                    .wlr_output_manager_state
                    .instances
                    .retain(|i| &i.manager != resource);
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut AppState,
        _client: ClientId,
        resource: &ZwlrOutputManagerV1,
        _data: &(),
    ) {
        state
            .wlr_output_manager_state
            .instances
            .retain(|i| &i.manager != resource);
    }
}

impl Dispatch<ZwlrOutputHeadV1, HeadData, AppState> for OutputManagerState {
    fn request(
        _state: &mut AppState,
        _client: &Client,
        _resource: &ZwlrOutputHeadV1,
        _request: zwlr_output_head_v1::Request,
        _data: &HeadData,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, AppState>,
    ) {
    }
}

impl Dispatch<ZwlrOutputModeV1, ModeData, AppState> for OutputManagerState {
    fn request(
        _state: &mut AppState,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        _request: zwlr_output_mode_v1::Request,
        _data: &ModeData,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, AppState>,
    ) {
    }
}

fn validate_configuration(state: &AppState, cfg: &ConfigInner) -> Result<HashMap<String, OutputConfig>, bool> {
    if cfg.serial != state.wlr_output_manager_state.serial {
        return Err(true); // stale serial -> cancelled
    }
    let outputs: HashMap<String, Output> = state
        .space
        .outputs()
        .map(|o| (o.name(), o.clone()))
        .collect();
    let mut updates = HashMap::new();
    for h in &cfg.heads {
        if updates.contains_key(&h.name) {
            return Err(false);
        }
        let Some(out) = outputs.get(&h.name) else {
            return Err(false);
        };
        let mut entry = state
            .config
            .outputs
            .get(&h.name)
            .cloned()
            .unwrap_or_default();
        entry.disabled = !h.enabled;
        if let Some(mode) = h.mode {
            let modes = out.modes();
            if !modes.is_empty() && !modes.contains(&mode) {
                return Err(false);
            }
            let hz = mode.refresh as f64 / 1000.0;
            entry.mode = if mode.refresh > 0 {
                format!("{}x{}@{hz:.2}", mode.size.w, mode.size.h)
            } else {
                format!("{}x{}", mode.size.w, mode.size.h)
            };
        } else if let Some((w, h_px, r)) = h.custom_mode {
            if w <= 0 || h_px <= 0 {
                return Err(false);
            }
            entry.mode = if r > 0 {
                format!("{w}x{h_px}@{:.2}", r as f64 / 1000.0)
            } else {
                format!("{w}x{h_px}")
            };
        }
        if let Some(pos) = h.position {
            entry.position = Some(pos);
        }
        if let Some(ref tr) = h.transform {
            entry.transform = tr.clone();
        }
        if let Some(scale) = h.scale {
            if !scale.is_finite() || !(0.25..=8.0).contains(&scale) {
                return Err(false);
            }
            entry.scale = scale;
        }
        updates.insert(h.name.clone(), entry);
    }
    Ok(updates)
}

impl Dispatch<ZwlrOutputConfigurationV1, ConfigData, AppState> for OutputManagerState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &ConfigData,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, AppState>,
    ) {
        let Ok(mut inner) = data.0.lock() else {
            resource.failed();
            return;
        };
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head } => {
                let name = head
                    .data::<HeadData>()
                    .map(|d| d.name.clone())
                    .unwrap_or_default();
                inner.heads.push(PendingHeadConfig {
                    name: name.clone(),
                    enabled: true,
                    mode: None,
                    custom_mode: None,
                    position: None,
                    transform: None,
                    scale: None,
                });
                drop(inner);
                data_init.init(
                    id,
                    ConfigHeadData {
                        name,
                        config: data.0.clone(),
                    },
                );
            }
            zwlr_output_configuration_v1::Request::DisableHead { head } => {
                if let Some(h) = head.data::<HeadData>() {
                    inner.heads.push(PendingHeadConfig {
                        name: h.name.clone(),
                        enabled: false,
                        mode: None,
                        custom_mode: None,
                        position: None,
                        transform: None,
                        scale: None,
                    });
                }
            }
            zwlr_output_configuration_v1::Request::Test => {
                if inner.used {
                    resource.failed();
                    return;
                }
                inner.used = true;
                match validate_configuration(state, &inner) {
                    Ok(_) => resource.succeeded(),
                    Err(true) => resource.cancelled(),
                    Err(false) => resource.failed(),
                }
            }
            zwlr_output_configuration_v1::Request::Apply => {
                if inner.used {
                    resource.failed();
                    return;
                }
                inner.used = true;
                match validate_configuration(state, &inner) {
                    Ok(updates) => {
                        for (name, cfg) in updates {
                            state.config.outputs.insert(name, cfg);
                        }
                        state.outputs_dirty = true;
                        state.needs_render = true;
                        resource.succeeded();
                    }
                    Err(true) => resource.cancelled(),
                    Err(false) => resource.failed(),
                }
            }
            zwlr_output_configuration_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ConfigHeadData, AppState> for OutputManagerState {
    fn request(
        _state: &mut AppState,
        _client: &Client,
        _resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &ConfigHeadData,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, AppState>,
    ) {
        let Ok(mut inner) = data.config.lock() else {
            return;
        };
        let Some(head) = inner.heads.iter_mut().rev().find(|h| h.name == data.name) else {
            return;
        };
        match request {
            zwlr_output_configuration_head_v1::Request::SetMode { mode } => {
                head.mode = mode.data::<ModeData>().map(|m| m.mode);
            }
            zwlr_output_configuration_head_v1::Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                head.custom_mode = Some((width, height, refresh));
            }
            zwlr_output_configuration_head_v1::Request::SetPosition { x, y } => {
                head.position = Some([x, y]);
            }
            zwlr_output_configuration_head_v1::Request::SetTransform { transform } => {
                if let Ok(tr) = transform.into_result() {
                    head.transform = transform_name(tr).map(str::to_string);
                }
            }
            zwlr_output_configuration_head_v1::Request::SetScale { scale } => {
                head.scale = Some(scale);
            }
            _ => {}
        }
    }
}

impl AppState {
    pub fn output_manager_changed(&mut self) {
        self.wlr_output_manager_state.serial =
            self.wlr_output_manager_state.serial.wrapping_add(1).max(1);
        let serial = self.wlr_output_manager_state.serial;
        let outputs = self.outputs();
        let dh = self.display_handle.clone();
        self.wlr_output_manager_state
            .instances
            .retain(|i| !i.stopped && i.manager.is_alive());
        for inst in &mut self.wlr_output_manager_state.instances {
            let Ok(client) = dh.get_client(inst.manager.id()) else {
                continue;
            };
            advertise_heads(
                &inst.manager,
                &client,
                &dh,
                &outputs,
                &mut inst.heads,
                serial,
            );
        }
    }
}

#[macro_export]
macro_rules! delegate_output_manager {
    ($ty: ty) => {
        wayland_server::delegate_global_dispatch!($ty: [
            wayland_protocols_wlr::output_management::v1::server::zwlr_output_manager_v1::ZwlrOutputManagerV1: ()
        ] => $crate::output_manager::OutputManagerState);

        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::output_management::v1::server::zwlr_output_manager_v1::ZwlrOutputManagerV1: ()
        ] => $crate::output_manager::OutputManagerState);

        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::output_management::v1::server::zwlr_output_head_v1::ZwlrOutputHeadV1: $crate::output_manager::HeadData
        ] => $crate::output_manager::OutputManagerState);

        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::output_management::v1::server::zwlr_output_mode_v1::ZwlrOutputModeV1: $crate::output_manager::ModeData
        ] => $crate::output_manager::OutputManagerState);

        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::output_management::v1::server::zwlr_output_configuration_v1::ZwlrOutputConfigurationV1: $crate::output_manager::ConfigData
        ] => $crate::output_manager::OutputManagerState);

        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::output_management::v1::server::zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1: $crate::output_manager::ConfigHeadData
        ] => $crate::output_manager::OutputManagerState);
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{PhysicalProperties, Subpixel};
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    #[test]
    fn output_manager_stop_sends_finished_and_validates_serial() {
        let mut display = Display::<AppState>::new().unwrap();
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
            Some((0, 0).into()),
        );
        state.space.map_output(&out, (0, 0));

        let (mut stream, server) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        display
            .handle()
            .insert_client(server, Arc::new(crate::state::ClientState::default()))
            .unwrap();
        let send = |s: &mut UnixStream, obj: u32, op: u16, args: &[u8]| {
            s.write_all(&obj.to_ne_bytes()).unwrap();
            s.write_all(&(((8 + args.len() as u32) << 16) | op as u32).to_ne_bytes())
                .unwrap();
            s.write_all(args).unwrap();
        };
        let pump = |display: &mut Display<AppState>, state: &mut AppState, s: &mut UnixStream| {
            for _ in 0..3 {
                display.dispatch_clients(state).unwrap();
                display.flush_clients().unwrap();
            }
            let mut bytes = Vec::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = s.read(&mut buf) {
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            let mut events = Vec::new();
            let mut at = 0;
            while at + 8 <= bytes.len() {
                let obj = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
                let hdr = u32::from_ne_bytes(bytes[at + 4..at + 8].try_into().unwrap());
                let len = (hdr >> 16) as usize;
                events.push((obj, hdr as u16, bytes[at + 8..at + len].to_vec()));
                at += len;
            }
            events
        };

        send(&mut stream, 1, 1, &2u32.to_ne_bytes());
        let events = pump(&mut display, &mut state, &mut stream);
        let mgr_name = events
            .iter()
            .filter(|(o, op, _)| *o == 2 && *op == 0)
            .find_map(|(_, _, data)| {
                let n = u32::from_ne_bytes(data[..4].try_into().unwrap());
                let l = u32::from_ne_bytes(data[4..8].try_into().unwrap()) as usize;
                (&data[8..8 + l - 1] == b"zwlr_output_manager_v1").then_some(n)
            })
            .unwrap();
        let iface = b"zwlr_output_manager_v1";
        let mut args = Vec::from(mgr_name.to_ne_bytes());
        args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
        args.extend_from_slice(iface);
        args.push(0);
        while args.len() % 4 != 0 {
            args.push(0);
        }
        args.extend_from_slice(&4u32.to_ne_bytes());
        args.extend_from_slice(&3u32.to_ne_bytes());
        send(&mut stream, 2, 0, &args);
        let evs = pump(&mut display, &mut state, &mut stream);
        assert!(evs.iter().any(|(o, op, _)| *o == 3 && *op == 1)); // done

        // Stale serial test -> cancelled (opcode 2 on zwlr_output_configuration_v1).
        send(&mut stream, 3, 0, &[4u32.to_ne_bytes(), 999u32.to_ne_bytes()].concat());
        send(&mut stream, 4, 3, &[]); // test
        let evs = pump(&mut display, &mut state, &mut stream);
        assert!(evs.iter().any(|(o, op, _)| *o == 4 && *op == 2));

        // Stop -> finished (opcode 2 on zwlr_output_manager_v1).
        send(&mut stream, 3, 1, &[]);
        let evs = pump(&mut display, &mut state, &mut stream);
        assert!(evs.iter().any(|(o, op, _)| *o == 3 && *op == 2));
        assert!(state.wlr_output_manager_state.instances.is_empty());
    }
}
