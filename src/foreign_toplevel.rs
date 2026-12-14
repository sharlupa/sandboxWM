//! zwlr-foreign-toplevel-management-v1: taskbar/dock window list and controls (e.g. Waybar wlr/taskbar).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::SERIAL_COUNTER;
use wayland_protocols_wlr::foreign_toplevel::v1::server::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};
use wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::{ClientId, GlobalId},
};

use crate::state::AppState;

#[derive(Clone, PartialEq, Eq)]
struct CachedInfo {
    title: String,
    app_id: String,
    outputs: Vec<String>,
    states: Vec<u8>,
}

pub struct ForeignToplevelState {
    _global: GlobalId,
    managers: Vec<ZwlrForeignToplevelManagerV1>,
    handles: HashMap<Window, (Vec<ZwlrForeignToplevelHandleV1>, CachedInfo)>,
}

#[derive(Clone)]
pub struct ToplevelHandleData {
    window: Arc<Mutex<Option<Window>>>,
}

impl ForeignToplevelState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ZwlrForeignToplevelManagerV1, ()> + 'static,
    {
        let global = display.create_global::<D, ZwlrForeignToplevelManagerV1, ()>(3, ());
        Self {
            _global: global,
            managers: Vec::new(),
            handles: HashMap::new(),
        }
    }
}

fn encode_states(maximized: bool, activated: bool, fullscreen: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    if maximized {
        out.extend_from_slice(&(zwlr_foreign_toplevel_handle_v1::State::Maximized as u32).to_ne_bytes());
    }
    if activated {
        out.extend_from_slice(&(zwlr_foreign_toplevel_handle_v1::State::Activated as u32).to_ne_bytes());
    }
    if fullscreen {
        out.extend_from_slice(&(zwlr_foreign_toplevel_handle_v1::State::Fullscreen as u32).to_ne_bytes());
    }
    out
}

fn window_outputs(state: &AppState, window: &Window) -> Vec<Output> {
    let ws = state.workspace_of_window(window);
    if state.is_workspace_visible(ws) {
        let mut outs: Vec<Output> = state
            .space
            .outputs_for_element(window)
            .into_iter()
            .collect();
        if outs.is_empty()
            && let Some(o) = state.output_for_workspace(ws)
        {
            outs.push(o);
        }
        outs
    } else {
        Vec::new()
    }
}

fn send_output_enter_leave(
    dh: &DisplayHandle,
    handle: &ZwlrForeignToplevelHandleV1,
    output: &Output,
    enter: bool,
) {
    let Ok(client) = dh.get_client(handle.id()) else {
        return;
    };
    for wl_out in output.client_outputs(&client) {
        if enter {
            handle.output_enter(&wl_out);
        } else {
            handle.output_leave(&wl_out);
        }
    }
}

impl GlobalDispatch<ZwlrForeignToplevelManagerV1, (), AppState> for ForeignToplevelState {
    fn bind(
        state: &mut AppState,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AppState>,
    ) {
        let manager = data_init.init(resource, ());
        state.foreign_toplevel_state.managers.push(manager.clone());

        let snapshot: Vec<(Window, CachedInfo)> = state
            .foreign_toplevel_state
            .handles
            .iter()
            .map(|(w, (_, info))| (w.clone(), info.clone()))
            .collect();

        for (window, info) in snapshot {
            let Ok(handle) = client.create_resource::<ZwlrForeignToplevelHandleV1, _, AppState>(
                dh,
                manager.version(),
                ToplevelHandleData {
                    window: Arc::new(Mutex::new(Some(window.clone()))),
                },
            ) else {
                continue;
            };
            manager.toplevel(&handle);
            handle.title(info.title.clone());
            handle.app_id(info.app_id.clone());
            for name in &info.outputs {
                if let Some(out) = state.space.outputs().find(|o| o.name() == *name) {
                    send_output_enter_leave(dh, &handle, out, true);
                }
            }
            handle.state(info.states.clone());
            handle.done();
            if let Some((handles, _)) = state.foreign_toplevel_state.handles.get_mut(&window) {
                handles.push(handle);
            }
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, (), AppState> for ForeignToplevelState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        resource: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AppState>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            state
                .foreign_toplevel_state
                .managers
                .retain(|m| m != resource);
            resource.finished();
        }
    }

    fn destroyed(
        state: &mut AppState,
        _client: ClientId,
        resource: &ZwlrForeignToplevelManagerV1,
        _data: &(),
    ) {
        state
            .foreign_toplevel_state
            .managers
            .retain(|m| m != resource);
    }
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ToplevelHandleData, AppState> for ForeignToplevelState {
    fn request(
        state: &mut AppState,
        _client: &Client,
        _resource: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        data: &ToplevelHandleData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AppState>,
    ) {
        if state.locked {
            return;
        }
        let Some(window) = data.window.lock().ok().and_then(|g| g.clone()) else {
            return;
        };
        match request {
            zwlr_foreign_toplevel_handle_v1::Request::Activate { .. } => {
                let ws = state.workspace_of_window(&window);
                if !state.is_workspace_visible(ws) {
                    if let Some(out_name) = state
                        .output_for_workspace(ws)
                        .or_else(|| state.focused_output())
                        .map(|o| o.name())
                    {
                        state.switch_workspace_on_output(&out_name, ws);
                    }
                }
                state.focus_window(&window);
            }
            zwlr_foreign_toplevel_handle_v1::Request::SetMaximized => {
                state.set_maximized(&window, true);
            }
            zwlr_foreign_toplevel_handle_v1::Request::UnsetMaximized => {
                state.set_maximized(&window, false);
            }
            zwlr_foreign_toplevel_handle_v1::Request::SetFullscreen { output } => {
                if let Some(out_res) = output
                    && let Some(out) = Output::from_resource(&out_res)
                    && let Some(target_ws) = state.workspace_for_output(&out.name())
                {
                    state.move_window_to_workspace(&window, target_ws);
                }
                state.set_fullscreen(&window, true);
            }
            zwlr_foreign_toplevel_handle_v1::Request::UnsetFullscreen => {
                state.set_fullscreen(&window, false);
            }
            zwlr_foreign_toplevel_handle_v1::Request::Close => {
                if let Some(t) = window.toplevel() {
                    t.send_close();
                } else if let Some(x) = window.x11_surface() {
                    let _ = x.close();
                }
            }
            zwlr_foreign_toplevel_handle_v1::Request::Destroy => {
                let _ = SERIAL_COUNTER.next_serial();
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut AppState,
        _client: ClientId,
        resource: &ZwlrForeignToplevelHandleV1,
        _data: &ToplevelHandleData,
    ) {
        for (handles, _) in state.foreign_toplevel_state.handles.values_mut() {
            handles.retain(|h| h != resource);
        }
    }
}

#[macro_export]
macro_rules! delegate_foreign_toplevel {
    ($ty: ty) => {
        wayland_server::delegate_global_dispatch!($ty: [
            wayland_protocols_wlr::foreign_toplevel::v1::server::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1: ()
        ] => $crate::foreign_toplevel::ForeignToplevelState);
        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::foreign_toplevel::v1::server::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1: ()
        ] => $crate::foreign_toplevel::ForeignToplevelState);
        wayland_server::delegate_dispatch!($ty: [
            wayland_protocols_wlr::foreign_toplevel::v1::server::zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1: $crate::foreign_toplevel::ToplevelHandleData
        ] => $crate::foreign_toplevel::ForeignToplevelState);
    };
}

impl AppState {
    /// Sync both `zwlr-foreign-toplevel-management-v1` and `ext-foreign-toplevel-list-v1`.
    pub fn sync_toplevel_protocols(&mut self) {
        self.sync_foreign_toplevels();
        self.sync_foreign_toplevel_list();
    }

    pub fn sync_foreign_toplevels(&mut self) {
        self.foreign_toplevel_state
            .managers
            .retain(Resource::is_alive);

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
            .foreign_toplevel_state
            .handles
            .keys()
            .filter(|w| !all_windows.contains(w))
            .cloned()
            .collect();
        for w in removed {
            if let Some((handles, _)) = self.foreign_toplevel_state.handles.remove(&w) {
                for h in handles {
                    if let Some(data) = h.data::<ToplevelHandleData>()
                        && let Ok(mut guard) = data.window.lock()
                    {
                        *guard = None;
                    }
                    h.closed();
                }
            }
        }

        let focused = self.get_focused_window();
        let dh = self.display_handle.clone();
        let managers = self.foreign_toplevel_state.managers.clone();

        for w in all_windows {
            let outs = window_outputs(self, &w);
            let out_names: Vec<String> = outs.iter().map(Output::name).collect();
            let info = CachedInfo {
                title: crate::sandbox::window_title(&w),
                app_id: crate::sandbox::window_app_id(&w),
                outputs: out_names,
                states: encode_states(
                    self.maximized_windows.contains_key(&w),
                    focused.as_ref() == Some(&w),
                    self.is_fullscreen(&w),
                ),
            };

            if let Some((handles, prev)) = self.foreign_toplevel_state.handles.get_mut(&w) {
                handles.retain(Resource::is_alive);
                if *prev == info {
                    continue;
                }
                for h in handles.iter() {
                    if prev.title != info.title {
                        h.title(info.title.clone());
                    }
                    if prev.app_id != info.app_id {
                        h.app_id(info.app_id.clone());
                    }
                    for old_name in &prev.outputs {
                        if !info.outputs.contains(old_name)
                            && let Some(out) = self.space.outputs().find(|o| o.name() == *old_name)
                        {
                            send_output_enter_leave(&dh, h, out, false);
                        }
                    }
                    for new_out in &outs {
                        if !prev.outputs.iter().any(|n| *n == new_out.name()) {
                            send_output_enter_leave(&dh, h, new_out, true);
                        }
                    }
                    if prev.states != info.states {
                        h.state(info.states.clone());
                    }
                    h.done();
                }
                *prev = info;
            } else {
                let mut created = Vec::new();
                for mgr in &managers {
                    let Ok(client) = dh.get_client(mgr.id()) else {
                        continue;
                    };
                    let Ok(h) = client.create_resource::<ZwlrForeignToplevelHandleV1, _, AppState>(
                        &dh,
                        mgr.version(),
                        ToplevelHandleData {
                            window: Arc::new(Mutex::new(Some(w.clone()))),
                        },
                    ) else {
                        continue;
                    };
                    mgr.toplevel(&h);
                    h.title(info.title.clone());
                    h.app_id(info.app_id.clone());
                    for out in &outs {
                        send_output_enter_leave(&dh, &h, out, true);
                    }
                    h.state(info.states.clone());
                    h.done();
                    created.push(h);
                }
                self.foreign_toplevel_state
                    .handles
                    .insert(w, (created, info));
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
    fn manager_advertises_windows_and_stop_emits_finished() {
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
        state.ensure_output_workspaces();

        let connect = |display: &mut Display<AppState>| {
            let (s, server) = UnixStream::pair().unwrap();
            s.set_nonblocking(true).unwrap();
            display
                .handle()
                .insert_client(server, Arc::new(crate::state::ClientState::default()))
                .unwrap();
            s
        };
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

        // App client creates a toplevel window.
        let mut app = connect(&mut display);
        send(&mut app, 1, 1, &2u32.to_ne_bytes());
        let evs = pump(&mut display, &mut state, &mut app);
        for (iface, id, ver) in [
            (&b"wl_compositor"[..], 3u32, 4u32),
            (&b"xdg_wm_base"[..], 4u32, 1u32),
        ] {
            let name = evs
                .iter()
                .filter(|(o, op, _)| *o == 2 && *op == 0)
                .find_map(|(_, _, d)| {
                    let n = u32::from_ne_bytes(d[..4].try_into().unwrap());
                    let l = u32::from_ne_bytes(d[4..8].try_into().unwrap()) as usize;
                    (&d[8..8 + l - 1] == iface).then_some(n)
                })
                .unwrap();
            let mut args = Vec::from(name.to_ne_bytes());
            args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
            args.extend_from_slice(iface);
            args.push(0);
            while args.len() % 4 != 0 {
                args.push(0);
            }
            args.extend_from_slice(&ver.to_ne_bytes());
            args.extend_from_slice(&id.to_ne_bytes());
            send(&mut app, 2, 0, &args);
        }
        send(&mut app, 3, 0, &5u32.to_ne_bytes());
        send(&mut app, 4, 2, &[6u32.to_ne_bytes(), 5u32.to_ne_bytes()].concat());
        send(&mut app, 6, 1, &7u32.to_ne_bytes());
        send(&mut app, 5, 6, &[]);
        pump(&mut display, &mut state, &mut app);
        assert_eq!(state.foreign_toplevel_state.handles.len(), 1);

        // Panel binds zwlr_foreign_toplevel_manager_v1 -> receives toplevel, then stop -> finished.
        let mut panel = connect(&mut display);
        send(&mut panel, 1, 1, &2u32.to_ne_bytes());
        let evs = pump(&mut display, &mut state, &mut panel);
        let iface = b"zwlr_foreign_toplevel_manager_v1";
        let name = evs
            .iter()
            .filter(|(o, op, _)| *o == 2 && *op == 0)
            .find_map(|(_, _, d)| {
                let n = u32::from_ne_bytes(d[..4].try_into().unwrap());
                let l = u32::from_ne_bytes(d[4..8].try_into().unwrap()) as usize;
                (&d[8..8 + l - 1] == iface).then_some(n)
            })
            .unwrap();
        let mut args = Vec::from(name.to_ne_bytes());
        args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
        args.extend_from_slice(iface);
        args.push(0);
        while args.len() % 4 != 0 {
            args.push(0);
        }
        args.extend_from_slice(&3u32.to_ne_bytes());
        args.extend_from_slice(&3u32.to_ne_bytes());
        send(&mut panel, 2, 0, &args);
        let evs = pump(&mut display, &mut state, &mut panel);
        assert!(evs.iter().any(|(o, op, _)| *o == 3 && *op == 0)); // toplevel

        send(&mut panel, 3, 0, &[]); // stop
        let evs = pump(&mut display, &mut state, &mut panel);
        assert!(evs.iter().any(|(o, op, _)| *o == 3 && *op == 1)); // finished
    }
}
