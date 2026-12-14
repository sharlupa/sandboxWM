//! ext-workspace-v1: per-output workspace groups and activation for panels (e.g. Waybar).

use std::collections::HashMap;

use smithay::output::Output;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::{ClientId, GlobalId},
    protocol::wl_output::WlOutput,
};
use wayland_protocols::ext::workspace::v1::server::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

use crate::state::AppState;

const VERSION: u32 = 1;

struct GroupEntry {
    group: ExtWorkspaceGroupHandleV1,
    outputs: Vec<WlOutput>,
    assigned: Vec<usize>,
}

struct Instance {
    manager: ExtWorkspaceManagerV1,
    groups: HashMap<String, GroupEntry>,
    fallback_group: ExtWorkspaceGroupHandleV1,
    fallback_assigned: Vec<usize>,
    workspaces: Vec<ExtWorkspaceHandleV1>,
    pending_activate: Option<usize>,
}

pub struct ExtWorkspaceState {
    _global: GlobalId,
    instances: Vec<Instance>,
}

impl ExtWorkspaceState {
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            _global: display.create_global::<AppState, ExtWorkspaceManagerV1, _>(VERSION, ()),
            instances: Vec::new(),
        }
    }
}

fn state_flags(active: bool) -> ext_workspace_handle_v1::State {
    if active {
        ext_workspace_handle_v1::State::Active
    } else {
        ext_workspace_handle_v1::State::empty()
    }
}

impl AppState {
    fn workspace_group_key(&self, idx: usize) -> Option<String> {
        self.active_workspaces
            .iter()
            .find(|(_, v)| **v == idx)
            .map(|(k, _)| k.clone())
            .or_else(|| self.workspaces.get(idx).and_then(|w| w.output.clone()))
            .filter(|name| self.space.outputs().any(|o| o.name() == *name))
            .or_else(|| self.space.outputs().next().map(Output::name))
    }

    pub fn ext_workspace_changed(&mut self) {
        let count = self.workspaces.len();
        let active_flags: Vec<bool> = (0..count).map(|i| self.is_workspace_visible(i)).collect();
        let assignments: Vec<Option<String>> =
            (0..count).map(|i| self.workspace_group_key(i)).collect();
        let ws_names: Vec<String> = (0..count).map(|i| self.config.workspace_name(i)).collect();

        let state = &mut self.ext_workspace_state;
        state.instances.retain(|i| i.manager.is_alive());
        for inst in &mut state.instances {
            // Ensure workspace handles exist if new outputs created extra workspaces.
            if inst.workspaces.len() < count {
                if let Some(client) = inst.manager.client() {
                    for idx in inst.workspaces.len()..count {
                        if let Ok(ws) = client.create_resource::<ExtWorkspaceHandleV1, _, AppState>(
                            &self.display_handle,
                            inst.manager.version(),
                            idx,
                        ) {
                            inst.manager.workspace(&ws);
                            ws.id(format!("sandboxwm-{}", idx + 1));
                            ws.name(ws_names[idx].clone());
                            ws.coordinates((idx as u32).to_ne_bytes().to_vec());
                            ws.capabilities(
                                ext_workspace_handle_v1::WorkspaceCapabilities::Activate,
                            );
                            inst.workspaces.push(ws);
                        }
                    }
                }
            }

            // Update workspace active states & group assignments.
            for (idx, ws) in inst.workspaces.iter().enumerate() {
                if !ws.is_alive() {
                    continue;
                }
                let active = active_flags.get(idx).copied().unwrap_or(false);
                ws.state(state_flags(active));
                let target_group = assignments.get(idx).and_then(|g| g.as_ref());

                // Remove from old groups if changed.
                for (gname, ge) in &mut inst.groups {
                    if target_group != Some(gname) && ge.assigned.contains(&idx) {
                        ge.group.workspace_leave(ws);
                        ge.assigned.retain(|&x| x != idx);
                    }
                }
                if target_group.is_some() && inst.fallback_assigned.contains(&idx) {
                    inst.fallback_group.workspace_leave(ws);
                    inst.fallback_assigned.retain(|&x| x != idx);
                }

                // Enter new group.
                if let Some(gname) = target_group
                    && let Some(ge) = inst.groups.get_mut(gname)
                {
                    if !ge.assigned.contains(&idx) {
                        ge.group.workspace_enter(ws);
                        ge.assigned.push(idx);
                    }
                } else if !inst.fallback_assigned.contains(&idx) {
                    inst.fallback_group.workspace_enter(ws);
                    inst.fallback_assigned.push(idx);
                }
            }
            inst.manager.done();
        }
    }

    /// Client bound a `wl_output`: add to that output's workspace group.
    pub fn ext_workspace_output_bound(&mut self, output: &Output, wl_output: &WlOutput) {
        let Some(client) = wl_output.client() else {
            return;
        };
        let out_name = output.name();
        let dh = self.display_handle.clone();
        for inst in &mut self.ext_workspace_state.instances {
            if !inst.manager.is_alive()
                || inst.manager.client().map(|c| c.id()) != Some(client.id())
            {
                continue;
            }
            if !inst.groups.contains_key(&out_name) {
                let Ok(g) = client.create_resource::<ExtWorkspaceGroupHandleV1, _, AppState>(
                    &dh,
                    inst.manager.version(),
                    (),
                ) else {
                    continue;
                };
                inst.manager.workspace_group(&g);
                g.capabilities(ext_workspace_group_handle_v1::GroupCapabilities::empty());
                inst.groups.insert(
                    out_name.clone(),
                    GroupEntry {
                        group: g,
                        outputs: Vec::new(),
                        assigned: Vec::new(),
                    },
                );
            }
            if let Some(entry) = inst.groups.get_mut(&out_name)
                && !entry.outputs.contains(wl_output)
            {
                entry.group.output_enter(wl_output);
                entry.outputs.push(wl_output.clone());
            }
        }
        self.ext_workspace_changed();
    }

    /// Output was disconnected: emit `output_leave` and remove dead output group.
    pub fn ext_workspace_output_removed(&mut self, output: &Output) {
        let name = output.name();
        for inst in &mut self.ext_workspace_state.instances {
            if !inst.manager.is_alive() {
                continue;
            }
            if let Some(entry) = inst.groups.remove(&name) {
                for idx in entry.assigned {
                    if let Some(ws) = inst.workspaces.get(idx)
                        && ws.is_alive()
                    {
                        entry.group.workspace_leave(ws);
                    }
                }
                for wl_out in entry.outputs {
                    if wl_out.is_alive() {
                        entry.group.output_leave(&wl_out);
                    }
                }
                entry.group.removed();
            }
        }
        self.ext_workspace_changed();
    }

    fn ext_workspace_bind(
        &mut self,
        dh: &DisplayHandle,
        client: &Client,
        manager: ExtWorkspaceManagerV1,
    ) {
        let version = manager.version();
        let Ok(fallback_group) =
            client.create_resource::<ExtWorkspaceGroupHandleV1, _, AppState>(dh, version, ())
        else {
            return;
        };
        manager.workspace_group(&fallback_group);
        fallback_group.capabilities(ext_workspace_group_handle_v1::GroupCapabilities::empty());

        let mut groups: HashMap<String, GroupEntry> = HashMap::new();
        let space_outputs: Vec<Output> = self.space.outputs().cloned().collect();
        for output in &space_outputs {
            let Ok(group) =
                client.create_resource::<ExtWorkspaceGroupHandleV1, _, AppState>(dh, version, ())
            else {
                continue;
            };
            manager.workspace_group(&group);
            group.capabilities(ext_workspace_group_handle_v1::GroupCapabilities::empty());
            let mut outputs = Vec::new();
            for wl_output in output.client_outputs(client) {
                group.output_enter(&wl_output);
                outputs.push(wl_output);
            }
            groups.insert(
                output.name(),
                GroupEntry {
                    group,
                    outputs,
                    assigned: Vec::new(),
                },
            );
        }

        let mut workspaces = Vec::new();
        let mut fallback_assigned = Vec::new();
        for idx in 0..self.workspaces.len() {
            let Ok(ws) =
                client.create_resource::<ExtWorkspaceHandleV1, _, AppState>(dh, version, idx)
            else {
                continue;
            };
            manager.workspace(&ws);
            ws.id(format!("sandboxwm-{}", idx + 1));
            ws.name(self.config.workspace_name(idx));
            ws.coordinates((idx as u32).to_ne_bytes().to_vec());
            ws.capabilities(ext_workspace_handle_v1::WorkspaceCapabilities::Activate);
            ws.state(state_flags(self.is_workspace_visible(idx)));
            if let Some(gname) = self.workspace_group_key(idx)
                && let Some(ge) = groups.get_mut(&gname)
            {
                ge.group.workspace_enter(&ws);
                ge.assigned.push(idx);
            } else {
                fallback_group.workspace_enter(&ws);
                fallback_assigned.push(idx);
            }
            workspaces.push(ws);
        }
        manager.done();
        self.ext_workspace_state.instances.push(Instance {
            manager,
            groups,
            fallback_group,
            fallback_assigned,
            workspaces,
            pending_activate: None,
        });
    }
}

impl GlobalDispatch<ExtWorkspaceManagerV1, ()> for AppState {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        state.ext_workspace_bind(dh, client, manager);
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for AppState {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_workspace_manager_v1::Request::Commit => {
                let pending = state
                    .ext_workspace_state
                    .instances
                    .iter_mut()
                    .find(|i| &i.manager == resource)
                    .and_then(|i| i.pending_activate.take());
                if let Some(idx) = pending {
                    state.switch_workspace(idx);
                }
            }
            ext_workspace_manager_v1::Request::Stop => {
                resource.finished();
                state
                    .ext_workspace_state
                    .instances
                    .retain(|i| &i.manager != resource);
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ExtWorkspaceManagerV1,
        _data: &(),
    ) {
        state
            .ext_workspace_state
            .instances
            .retain(|i| &i.manager != resource);
    }
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for AppState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ExtWorkspaceGroupHandleV1,
        _request: ext_workspace_group_handle_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ExtWorkspaceHandleV1, usize> for AppState {
    fn request(
        state: &mut Self,
        client: &Client,
        _resource: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        data: &usize,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_workspace_handle_v1::Request::Activate = request {
            let cid = client.id();
            for inst in &mut state.ext_workspace_state.instances {
                if inst.manager.client().map(|c| c.id()).as_ref() == Some(&cid) {
                    inst.pending_activate = Some(*data);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{Mode, PhysicalProperties, Subpixel};
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    #[test]
    fn ext_workspace_per_output_groups_and_per_instance_activation() {
        let mut display = Display::<AppState>::new().unwrap();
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

        let connect_mgr = |display: &mut Display<AppState>, state: &mut AppState| {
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
            send(&mut stream, 1, 1, &2u32.to_ne_bytes());
            for _ in 0..3 {
                display.dispatch_clients(state).unwrap();
                display.flush_clients().unwrap();
            }
            let mut bytes = Vec::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            let mut at = 0;
            let mut mgr_name = None;
            while at + 8 <= bytes.len() {
                let obj = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
                let hdr = u32::from_ne_bytes(bytes[at + 4..at + 8].try_into().unwrap());
                let len = (hdr >> 16) as usize;
                if obj == 2 && (hdr as u16) == 0 {
                    let name = u32::from_ne_bytes(bytes[at + 8..at + 12].try_into().unwrap());
                    let slen = u32::from_ne_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
                    if &bytes[at + 16..at + 16 + slen - 1] == b"ext_workspace_manager_v1" {
                        mgr_name = Some(name);
                    }
                }
                at += len;
            }
            let iface = b"ext_workspace_manager_v1";
            let mut args = Vec::from(mgr_name.unwrap().to_ne_bytes());
            args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
            args.extend_from_slice(iface);
            args.push(0);
            while args.len() % 4 != 0 {
                args.push(0);
            }
            args.extend_from_slice(&1u32.to_ne_bytes());
            args.extend_from_slice(&3u32.to_ne_bytes());
            send(&mut stream, 2, 0, &args);
            for _ in 0..3 {
                display.dispatch_clients(state).unwrap();
                display.flush_clients().unwrap();
            }
            stream
        };

        let _c1 = connect_mgr(&mut display, &mut state);
        let _c2 = connect_mgr(&mut display, &mut state);
        assert_eq!(state.ext_workspace_state.instances.len(), 2);
        assert_eq!(state.ext_workspace_state.instances[0].groups.len(), 2);
        assert_eq!(state.ext_workspace_state.instances[1].groups.len(), 2);
        state.ext_workspace_state.instances[0].pending_activate = Some(3);
        assert_eq!(state.ext_workspace_state.instances[1].pending_activate, None);
    }
}
