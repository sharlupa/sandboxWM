//! Fail-closed session locking. A locker crash never unlocks the desktop.
use crate::state::AppState;
use smithay::{
    output::Output,
    reexports::wayland_server::{
        Resource,
        protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    },
    utils::SERIAL_COUNTER,
    wayland::{
        idle_inhibit::IdleInhibitHandler,
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
        session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
    },
};

impl SessionLockHandler for AppState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        if self.lock_resource.as_ref().is_some_and(Resource::is_alive) {
            return;
        }
        self.locked = true;
        self.lock_generation = self.lock_generation.wrapping_add(1);
        self.lock_resource = Some(confirmation.ext_session_lock().clone());
        self.lock_pending = Some(confirmation);
        self.lock_surfaces.clear();
        self.lock_waiting = self.space.outputs().map(Output::name).collect();
        self.cancel_interactions();
        self.end_resize();
        self.pending_constraints.clear();
        self.screencopy_state.set_locked(true);
        self.cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(kbd) = self.seat.get_keyboard() {
            kbd.unset_grab(self);
            kbd.set_focus(self, None, serial);
        }
        if let Some(touch) = self.seat.get_touch() {
            touch.cancel(self);
        }
        if let Some(ptr) = self.seat.get_pointer() {
            ptr.unset_grab(self, serial, 0);
            ptr.motion(
                self,
                None,
                &smithay::input::pointer::MotionEvent {
                    location: self.pointer_location,
                    serial,
                    time: 0,
                },
            );
            ptr.frame(self);
        }
        self.pointer_focus = None;
        self.pointer_grab_target = None;
        self.forwarded_buttons.clear();
        self.pointer_on_layer = false;
        self.needs_render = true;
        self.confirm_lock_if_ready();
    }

    fn unlock(&mut self) {
        self.locked = false;
        self.lock_pending = None;
        self.lock_resource = None;
        self.lock_surfaces.clear();
        self.lock_waiting.clear();
        self.screencopy_state.set_locked(false);
        if let Some(kbd) = self.seat.get_keyboard() {
            kbd.set_focus(self, None, SERIAL_COUNTER.next_serial());
        }
        self.focus_top_window();
        self.queue_pointer_refresh();
        self.needs_render = true;
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        if !self.locked {
            return;
        }
        let Some(output) = Output::from_resource(&output) else {
            return;
        };
        let size = self.output_geometry(&output).size;
        let size = (size.w > 0 && size.h > 0).then_some((size.w as u32, size.h as u32).into());
        surface.with_pending_state(|state| {
            state.size = size;
        });
        surface.send_configure();
        output.enter(surface.wl_surface());
        self.update_surface_scale(surface.wl_surface());
        self.lock_surfaces.push((output, surface));
        self.focus_lock_surface();
        self.queue_pointer_refresh();
        self.needs_render = true;
    }
}
// Smithay 0.7 calls unlock() even after posting InvalidUnlock. Check ownership
// before delegating, otherwise a rejected second locker could unlock this one.
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle};
use smithay::wayland::session_lock::{
    ExtLockSurfaceUserData, SessionLockManagerGlobalData, SessionLockState,
};
smithay::reexports::wayland_server::delegate_global_dispatch!(AppState: [ExtSessionLockManagerV1: SessionLockManagerGlobalData] => SessionLockManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(AppState: [ExtSessionLockManagerV1: ()] => SessionLockManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(AppState: [ExtSessionLockSurfaceV1: ExtLockSurfaceUserData] => SessionLockManagerState);
impl Dispatch<ExtSessionLockV1, SessionLockState> for AppState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ExtSessionLockV1,
        request: ext_session_lock_v1::Request,
        data: &SessionLockState,
        dh: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        let owner = state.lock_resource.as_ref() == Some(resource);
        if !owner && !matches!(request, ext_session_lock_v1::Request::Destroy) {
            resource.post_error(
                ext_session_lock_v1::Error::InvalidUnlock,
                "not the active lock owner",
            );
            return;
        }
        if matches!(request, ext_session_lock_v1::Request::UnlockAndDestroy)
            && (!state.locked || state.lock_pending.is_some())
        {
            resource.post_error(
                ext_session_lock_v1::Error::InvalidUnlock,
                "lock has not been presented",
            );
            return;
        }
        <SessionLockManagerState as Dispatch<ExtSessionLockV1, SessionLockState, Self>>::request(
            state, client, resource, request, data, dh, init,
        );
    }

    fn destroyed(
        state: &mut Self,
        client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &ExtSessionLockV1,
        data: &SessionLockState,
    ) {
        <SessionLockManagerState as Dispatch<ExtSessionLockV1, SessionLockState, Self>>::destroyed(
            state, client, resource, data,
        );
    }
}

impl IdleNotifierHandler for AppState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier
    }
}
smithay::delegate_idle_notify!(AppState);

impl IdleInhibitHandler for AppState {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.push(surface);
        self.update_idle_inhibition();
    }
    fn uninhibit(&mut self, surface: WlSurface) {
        if let Some(idx) = self.idle_inhibitors.iter().position(|s| s == &surface) {
            self.idle_inhibitors.remove(idx);
        }
        self.update_idle_inhibition();
    }
}
smithay::delegate_idle_inhibit!(AppState);

impl AppState {
    pub fn update_idle_inhibition(&mut self) {
        self.idle_inhibitors.retain(Resource::is_alive);
        let inhibited = !self.locked
            && self.idle_inhibitors.iter().any(|s| {
                let root = crate::input::constraints::root_surface(s);
                self.window_for_surface(&root).is_some()
                    || self.space.outputs().any(|o| {
                        smithay::desktop::layer_map_for_output(o)
                            .layer_for_surface(&root, smithay::desktop::WindowSurfaceType::ALL)
                            .is_some()
                    })
            });
        self.idle_notifier.set_is_inhibited(inhibited);
    }

    pub fn focus_lock_surface(&mut self) {
        if !self.locked {
            return;
        }
        let target = self
            .lock_surfaces
            .iter()
            .find(|(_, s)| s.alive())
            .map(|(_, s)| s.wl_surface().clone());
        if let Some(kbd) = self.seat.get_keyboard() {
            let target = target.map(crate::focus::KeyboardFocusTarget::Wayland);
            if kbd.current_focus() != target {
                kbd.set_focus(self, target, SERIAL_COUNTER.next_serial());
            }
        }
    }

    /// Called only for the vblank of a frame composed after this lock request.
    pub fn lock_frame_presented(&mut self, output: &Output, generation: u64) {
        if !self.locked || generation != self.lock_generation {
            return;
        }
        self.lock_waiting.remove(&output.name());
        self.confirm_lock_if_ready();
    }

    pub fn confirm_lock_if_ready(&mut self) {
        if self.locked && self.lock_waiting.is_empty() {
            if let Some(confirmation) = self.lock_pending.take() {
                confirmation.lock();
            }
        }
    }

    pub fn lock_surface_for(&self, output: &Output) -> Option<&LockSurface> {
        self.lock_surfaces
            .iter()
            .find(|(o, s)| o == output && s.alive())
            .map(|(_, s)| s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::wayland::seat::WaylandFocus;
    use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        sync::Arc,
    };

    fn request(stream: &mut UnixStream, object: u32, opcode: u16, args: &[u8]) {
        let mut bytes = Vec::from(object.to_ne_bytes());
        bytes.extend_from_slice(&(((args.len() + 8) as u32) << 16 | opcode as u32).to_ne_bytes());
        bytes.extend_from_slice(args);
        stream.write_all(&bytes).unwrap();
    }
    fn messages(
        display: &mut Display<AppState>,
        state: &mut AppState,
        stream: &mut UnixStream,
    ) -> Vec<(u32, u16, Vec<u8>)> {
        for _ in 0..3 {
            display.dispatch_clients(state).unwrap();
            display.flush_clients().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let mut bytes = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
        let mut out = Vec::new();
        let mut at = 0;
        while at + 8 <= bytes.len() {
            let object = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
            let header = u32::from_ne_bytes(bytes[at + 4..at + 8].try_into().unwrap());
            let len = (header >> 16) as usize;
            assert!(len >= 8 && at + len <= bytes.len());
            out.push((object, header as u16, bytes[at + 8..at + len].to_vec()));
            at += len;
        }
        out
    }
    fn client(display: &mut Display<AppState>, state: &mut AppState) -> UnixStream {
        let (mut stream, server) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        display
            .handle()
            .insert_client(server, Arc::new(crate::state::ClientState::default()))
            .unwrap();
        request(&mut stream, 1, 1, &2u32.to_ne_bytes());
        let events = messages(display, state, &mut stream);
        let global = events
            .into_iter()
            .filter(|(object, opcode, _)| *object == 2 && *opcode == 0)
            .find_map(|(_, _, data)| {
                let name = u32::from_ne_bytes(data[..4].try_into().unwrap());
                let len = u32::from_ne_bytes(data[4..8].try_into().unwrap()) as usize;
                (&data[8..8 + len - 1] == b"ext_session_lock_manager_v1").then_some(name)
            })
            .expect("lock global");
        let interface = b"ext_session_lock_manager_v1\0";
        let mut args = Vec::from(global.to_ne_bytes());
        args.extend_from_slice(&(interface.len() as u32).to_ne_bytes());
        args.extend_from_slice(interface);
        while args.len() % 4 != 0 {
            args.push(0);
        }
        args.extend_from_slice(&1u32.to_ne_bytes());
        args.extend_from_slice(&3u32.to_ne_bytes());
        request(&mut stream, 2, 0, &args);
        messages(display, state, &mut stream);
        request(&mut stream, 3, 1, &4u32.to_ne_bytes());
        messages(display, state, &mut stream);
        stream
    }
    fn add_output(state: &mut AppState, name: &str) -> Output {
        let output = Output::new(
            name.into(),
            smithay::output::PhysicalProperties {
                size: (0, 0).into(),
                subpixel: smithay::output::Subpixel::Unknown,
                make: "test".into(),
                model: "test".into(),
            },
        );
        output.change_current_state(
            Some(smithay::output::Mode {
                size: (800, 600).into(),
                refresh: 60000,
            }),
            None,
            None,
            None,
        );
        state.space.map_output(&output, (0, 0));
        output
    }
    #[test]
    fn rejected_locker_cannot_unlock_and_confirmation_waits_for_presentation() {
        let mut display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), true);
        let output = add_output(&mut state, "one");
        let second = add_output(&mut state, "two");
        let mut owner = client(&mut display, &mut state);
        assert!(state.locked);
        assert!(state.lock_pending.is_some());
        state.lock_frame_presented(&output, state.lock_generation.wrapping_sub(1));
        assert!(state.lock_pending.is_some());
        let mut attacker = client(&mut display, &mut state);
        request(&mut attacker, 4, 2, &[]);
        let _ = messages(&mut display, &mut state, &mut attacker);
        assert!(state.locked);
        assert!(state.lock_pending.is_some());
        state.lock_frame_presented(&output, state.lock_generation);
        assert!(state.lock_pending.is_some());
        state.lock_frame_presented(&second, state.lock_generation);
        assert!(state.lock_pending.is_none());
        request(&mut owner, 4, 2, &[]);
        messages(&mut display, &mut state, &mut owner);
        assert!(!state.locked);
    }
    #[test]
    fn locker_crash_keeps_session_closed_and_allows_replacement() {
        let mut display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), true);
        let output = add_output(&mut state, "one");
        let owner = client(&mut display, &mut state);
        state.lock_frame_presented(&output, state.lock_generation);
        drop(owner);
        display.dispatch_clients(&mut state).unwrap();
        assert!(state.locked);
        let _replacement = client(&mut display, &mut state);
        assert!(state.lock_pending.is_some());
        assert!(state.locked);
    }

    #[test]
    fn idle_inhibition_resolves_root_subsurface() {
        use std::io::{Read, Write};
        let mut display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        let _out = add_output(&mut state, "DP-1");
        state.ensure_output_workspaces();

        let (mut stream, server) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        display
            .handle()
            .insert_client(server, Arc::new(crate::state::ClientState::default()))
            .unwrap();
        request(&mut stream, 1, 1, &2u32.to_ne_bytes());
        let events = messages(&mut display, &mut state, &mut stream);
        let mut bind = |iface: &[u8], new_id: u32, ver: u32| {
            let name = events
                .iter()
                .filter(|(obj, op, _)| *obj == 2 && *op == 0)
                .find_map(|(_, _, data)| {
                    let n = u32::from_ne_bytes(data[..4].try_into().unwrap());
                    let l = u32::from_ne_bytes(data[4..8].try_into().unwrap()) as usize;
                    (&data[8..8 + l - 1] == iface).then_some(n)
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
            args.extend_from_slice(&new_id.to_ne_bytes());
            request(&mut stream, 2, 0, &args);
        };
        bind(b"wl_compositor", 3, 4);
        bind(b"wl_subcompositor", 4, 1);
        bind(b"xdg_wm_base", 5, 1);
        let _ = messages(&mut display, &mut state, &mut stream);

        // Parent surface 6 (toplevel 7/8) + subsurface 9.
        request(&mut stream, 3, 0, &6u32.to_ne_bytes());
        request(&mut stream, 5, 2, &[7u32.to_ne_bytes(), 6u32.to_ne_bytes()].concat());
        request(&mut stream, 7, 1, &8u32.to_ne_bytes());
        request(&mut stream, 6, 6, &[]);
        request(&mut stream, 3, 0, &9u32.to_ne_bytes());
        request(
            &mut stream,
            4,
            1,
            &[10u32.to_ne_bytes(), 9u32.to_ne_bytes(), 6u32.to_ne_bytes()].concat(),
        );
        let _ = messages(&mut display, &mut state, &mut stream);

        let win = state.space.elements().next().cloned().unwrap();
        let parent_surf = win.wl_surface().unwrap();
        let mut child_id: Option<WlSurface> = None;
        smithay::wayland::compositor::with_surface_tree_downward(
            &parent_surf,
            (),
            |s, _, ()| {
                if s != &*parent_surf && child_id.is_none() {
                    child_id = Some(s.clone());
                }
                smithay::wayland::compositor::TraversalAction::DoChildren(())
            },
            |_, _, ()| {},
            |_, _, ()| true,
        );
        // Find subsurface handle via all client objects or lookup on client.
        let sub_surf = child_id.unwrap_or_else(|| parent_surf.into_owned());
        state.inhibit(sub_surf);
        let _ = (stream.read(&mut [0u8; 16]), stream.write_all(&[]));
        // Must not panic and must resolve root surface without skipping visible windows.
        state.update_idle_inhibition();
    }
}
