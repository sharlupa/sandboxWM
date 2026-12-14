//! Keyboard input: forwarding to clients and unified WM/sandbox keybindings.

use smithay::backend::input::{Event, InputBackend, KeyState, KeyboardKeyEvent};
use smithay::backend::session::Session;
use smithay::input::keyboard::{FilterResult, keysyms as xkb};
use smithay::utils::SERIAL_COUNTER;

use crate::config::BindAction;
use crate::state::{AppState, LayoutMode};

/// Shared keyboard path for winit and libinput.
pub(super) fn handle_keyboard<B: InputBackend>(state: &mut AppState, event: B::KeyboardKeyEvent) {
    let serial = SERIAL_COUNTER.next_serial();
    let time = event.time_msec();
    let keycode = event.key_code();
    let key_state = event.state();

    if state.locked {
        state.focus_lock_surface();
    }
    let Some(kbd) = state.seat.get_keyboard() else {
        return;
    };
    kbd.input(
        state,
        keycode,
        key_state,
        serial,
        time,
        |app_state, modifiers, keysym| {
            let modified = u32::from(keysym.modified_sym());
            let base = keysym
                .raw_latin_sym_or_raw_current_sym()
                .map(u32::from)
                .unwrap_or(modified);
            let evdev = keysym.raw_code().raw().saturating_sub(8);
            if key_state == KeyState::Released && app_state.intercepted_keys.remove(&evdev) {
                handle_intercepted_release(app_state, modified, base, evdev);
                return FilterResult::Intercept(());
            }
            let result = handle_key(app_state, modifiers, modified, base, evdev, key_state);
            if key_state == KeyState::Pressed && matches!(result, FilterResult::Intercept(_)) {
                app_state.intercepted_keys.insert(evdev);
            }
            result
        },
    );
}

fn handle_intercepted_release(app_state: &mut AppState, keysym: u32, base: u32, evdev: u32) {
    if app_state.layout_mode != LayoutMode::Physics || app_state.spin_dir == 0.0 {
        return;
    }
    let holding_left = app_state.spin_dir < 0.0;
    let holding_right = app_state.spin_dir > 0.0;
    let binds = app_state.config.effective_binds();
    let matched_spin = binds.iter().any(|b| {
        let dir_match = match b.action {
            Some(BindAction::SpinLeft) => holding_left,
            Some(BindAction::SpinRight) => holding_right,
            _ => false,
        };
        if !dir_match {
            return false;
        }
        let Some((_, key)) = crate::config::split_binding(&b.key) else {
            return false;
        };
        let expected = crate::config::parse_keysym_name(key);
        (expected != 0 && (expected == keysym || expected == base))
            || crate::config::ControlsConfig::matches_digit_key(key, evdev)
    });
    if matched_spin {
        app_state.physics_spin_release();
    }
}

/// Returns true if Super (Logo) is currently held.
pub(super) fn super_held(state: &AppState) -> bool {
    state
        .seat
        .get_keyboard()
        .map(|k| k.modifier_state().logo)
        .unwrap_or(false)
}

fn handle_key(
    app_state: &mut AppState,
    modifiers: &smithay::input::keyboard::ModifiersState,
    keysym: u32,
    base: u32,
    evdev: u32,
    key_state: KeyState,
) -> FilterResult<()> {
    // Ctrl+Alt+F1..F12 -> switch virtual terminal (TTY / libseat mode).
    // Match XF86Switch_VT_n, modified/base F1..F12 keysyms, or raw evdev F1..F12
    // even if another modifier (e.g. Super) got stuck.
    if key_state == KeyState::Pressed {
        let vt_from_xf86 = (0x1008_FE01..=0x1008_FE0C)
            .contains(&keysym)
            .then(|| (keysym - 0x1008_FE00) as i32);
        let vt_from_evdev = match evdev {
            59..=68 => Some((evdev - 58) as i32), // KEY_F1..KEY_F10
            87 => Some(11),                       // KEY_F11
            88 => Some(12),                       // KEY_F12
            _ => None,
        };
        let vt_from_fn = if modifiers.ctrl && modifiers.alt {
            vt_number_from_keysym(keysym)
                .or_else(|| vt_number_from_keysym(base))
                .or(vt_from_evdev)
        } else {
            None
        };
        if let Some(vt) = vt_from_xf86.or(vt_from_fn) {
            if let Some(mut session) = app_state.session.clone() {
                match session.change_vt(vt) {
                    Ok(_) => {
                        println!("[VT] switched to VT{vt}");
                        return FilterResult::Intercept(());
                    }
                    Err(e) => {
                        eprintln!("[VT] failed to switch to VT{vt}: {e:?}");
                    }
                }
            }
        }
    }

    // Locked sessions receive keys only in their lock surface; WM binds stay disabled.
    if app_state.locked {
        return FilterResult::Forward;
    }

    // Honor zwp-keyboard-shortcuts-inhibitor-v1 for the focused surface.
    {
        use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat;
        let inhibited = app_state
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|f| f.surface())
            .is_some_and(|s| {
                let root = crate::input::constraints::root_surface(&s);
                app_state
                    .seat
                    .keyboard_shortcuts_inhibitor_for_surface(&root)
                    .is_some_and(|i| i.is_active())
                    || app_state
                        .seat
                        .keyboard_shortcuts_inhibitor_for_surface(&s)
                        .is_some_and(|i| i.is_active())
            });
        if inhibited {
            return FilterResult::Forward;
        }
    }

    // Active physics tool keys (1-4, Delete, Esc, Tab) work without Super in Physics mode.
    if key_state == KeyState::Pressed
        && !modifiers.logo
        && app_state.layout_mode == LayoutMode::Physics
        && app_state.tool_active()
        && app_state.tool_key(keysym, evdev)
    {
        return FilterResult::Intercept(());
    }

    if key_state != KeyState::Pressed {
        // Release of spin keys when Super was released before the key.
        if key_state == KeyState::Released && app_state.spin_dir != 0.0 {
            handle_intercepted_release(app_state, keysym, base, evdev);
        }
        return FilterResult::Forward;
    }

    // Unified binding lookup (user [[binds]] > legacy [controls] > defaults).
    let binds = app_state.config.effective_binds();
    for b in binds {
        if !crate::runtime::binding_matches_with_evdev(&b.key, modifiers, keysym, base, Some(evdev))
        {
            continue;
        }
        if let Some(cmd) = &b.exec
            && !cmd.trim().is_empty()
        {
            app_state.run_command(cmd);
            return FilterResult::Intercept(());
        }
        if let Some(action) = &b.action {
            if execute_bind_action(app_state, action) {
                return FilterResult::Intercept(());
            }
        }
    }

    FilterResult::Forward
}

pub fn execute_bind_action(state: &mut AppState, action: &BindAction) -> bool {
    let step = state.config.physics.camera_step;
    match action {
        BindAction::Close => state.close_focused_window(),
        BindAction::Quit => state.running = false,
        BindAction::Reload => {
            let _ = state.reload_config();
        }
        BindAction::Fullscreen => state.toggle_fullscreen_focused(),
        BindAction::ToggleFloating => state.toggle_tiled_floating(),
        BindAction::TogglePhysics => state.toggle_physics(),
        BindAction::FocusLeft => {
            if state.layout_mode == LayoutMode::Physics {
                if state.fullscreen_window().is_none() {
                    state.move_camera(-step, 0.0);
                }
            } else {
                state.focus_direction(-1.0, 0.0);
            }
        }
        BindAction::FocusRight => {
            if state.layout_mode == LayoutMode::Physics {
                if state.fullscreen_window().is_none() {
                    state.move_camera(step, 0.0);
                }
            } else {
                state.focus_direction(1.0, 0.0);
            }
        }
        BindAction::FocusUp => {
            if state.layout_mode == LayoutMode::Physics {
                if state.fullscreen_window().is_none() {
                    state.move_camera(0.0, -step);
                }
            } else {
                state.focus_direction(0.0, -1.0);
            }
        }
        BindAction::FocusDown => {
            if state.layout_mode == LayoutMode::Physics {
                if state.fullscreen_window().is_none() {
                    state.move_camera(0.0, step);
                }
            } else {
                state.focus_direction(0.0, 1.0);
            }
        }
        BindAction::FocusNext => state.focus_next(true),
        BindAction::FocusPrev => state.focus_next(false),
        BindAction::MoveLeft => state.move_focused_in_direction(-1.0, 0.0),
        BindAction::MoveRight => state.move_focused_in_direction(1.0, 0.0),
        BindAction::MoveUp => state.move_focused_in_direction(0.0, -1.0),
        BindAction::MoveDown => state.move_focused_in_direction(0.0, 1.0),
        BindAction::ResizeLeft => state.resize_focused_in_direction(-1.0, 0.0),
        BindAction::ResizeRight => state.resize_focused_in_direction(1.0, 0.0),
        BindAction::ResizeUp => state.resize_focused_in_direction(0.0, -1.0),
        BindAction::ResizeDown => state.resize_focused_in_direction(0.0, 1.0),
        BindAction::ToggleSplit => state.toggle_focused_split(),
        BindAction::Equalize => state.equalize_tiles(),
        BindAction::Workspace(n) => {
            if *n > 0 && *n <= state.workspaces.len() {
                state.switch_workspace(*n - 1);
            }
        }
        BindAction::WorkspaceNext => {
            if !state.workspaces.is_empty() {
                let next = (state.active_workspace + 1) % state.workspaces.len();
                state.switch_workspace(next);
            }
        }
        BindAction::WorkspacePrev => {
            if !state.workspaces.is_empty() {
                let prev = (state.active_workspace + state.workspaces.len() - 1)
                    % state.workspaces.len();
                state.switch_workspace(prev);
            }
        }
        BindAction::MoveToWorkspace(n) => {
            if *n > 0 && *n <= state.workspaces.len() {
                state.move_focused_to_workspace(*n - 1);
            }
        }
        BindAction::MoveToWorkspaceAndFollow(n) => {
            if *n > 0 && *n <= state.workspaces.len() {
                state.move_focused_to_workspace(*n - 1);
                state.switch_workspace(*n - 1);
            }
        }
        BindAction::FocusOutputNext => state.focus_output_next(),
        BindAction::MoveToOutputNext => state.move_focused_to_output_next(),
        BindAction::GravityNormal => state.gravity_normal(),
        BindAction::GravityTiling => state.gravity_tiling(),
        BindAction::FloatWindow => state.toggle_float_focused(),
        BindAction::GravityZero => state.toggle_zero_gravity(),
        BindAction::DrawTool => state.toggle_draw_tool(),
        BindAction::KnifeTool => state.toggle_knife_tool(),
        BindAction::WeldWindows => state.start_link_tool(crate::physics::LinkKind::Weld),
        BindAction::SpringWindows => state.start_link_tool(crate::physics::LinkKind::Spring),
        BindAction::RopeWindows => state.start_link_tool(crate::physics::LinkKind::Rope),
        BindAction::UnlinkWindow => state.unlink_focused(),
        BindAction::ToggleSoft => state.toggle_soft_focused(),
        BindAction::RestoreWindow => state.restore_focused_window(),
        BindAction::GatherWindows => state.gather_windows(),
        BindAction::SaveSession => state.save_session(),
        BindAction::CameraLeft => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.move_camera(-step, 0.0);
            }
        }
        BindAction::CameraRight => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.move_camera(step, 0.0);
            }
        }
        BindAction::CameraUp => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.move_camera(0.0, -step);
            }
        }
        BindAction::CameraDown => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.move_camera(0.0, step);
            }
        }
        BindAction::CameraZoomIn => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.zoom_camera(1.1);
            } else {
                return false;
            }
        }
        BindAction::CameraZoomOut => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.zoom_camera(1.0 / 1.1);
            } else {
                return false;
            }
        }
        BindAction::CameraReset => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.reset_camera();
            } else {
                return false;
            }
        }
        BindAction::SpinLeft => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.physics_spin_hold(-1.0);
            } else {
                return false;
            }
        }
        BindAction::SpinRight => {
            if state.layout_mode == LayoutMode::Physics && state.fullscreen_window().is_none() {
                state.physics_spin_hold(1.0);
            } else {
                return false;
            }
        }
    }
    true
}

impl AppState {
    pub fn close_focused_window(&mut self) {
        if let Some(win) = self.get_focused_window() {
            if let Some(toplevel) = win.toplevel() {
                toplevel.send_close();
            } else if let Some(x11) = win.x11_surface() {
                let _ = x11.close();
            }
        }
    }
}

fn vt_number_from_keysym(keysym: u32) -> Option<i32> {
    (xkb::KEY_F1..=xkb::KEY_F12)
        .contains(&keysym)
        .then(|| (keysym - xkb::KEY_F1 + 1) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intercepted_spin_release_clears_spin_dir() {
        let display = smithay::reexports::wayland_server::Display::<AppState>::new().unwrap();
        let event_loop = smithay::reexports::calloop::EventLoop::<AppState>::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        state.layout_mode = LayoutMode::Physics;
        let kbd = state.seat.get_keyboard().unwrap();
        let run = |state: &mut AppState, evdev: u32, ks: KeyState| {
            kbd.input(
                state,
                (evdev + 8).into(),
                ks,
                SERIAL_COUNTER.next_serial(),
                0,
                |app_state, modifiers, keysym| {
                    let modified = u32::from(keysym.modified_sym());
                    let base = keysym
                        .raw_latin_sym_or_raw_current_sym()
                        .map(u32::from)
                        .unwrap_or(modified);
                    let code = keysym.raw_code().raw().saturating_sub(8);
                    if ks == KeyState::Released && app_state.intercepted_keys.remove(&code) {
                        handle_intercepted_release(app_state, modified, base, code);
                        return FilterResult::Intercept(());
                    }
                    let res = handle_key(app_state, modifiers, modified, base, code, ks);
                    if ks == KeyState::Pressed && matches!(res, FilterResult::Intercept(_)) {
                        app_state.intercepted_keys.insert(code);
                    }
                    res
                },
            )
        };
        run(&mut state, 125, KeyState::Pressed);
        state.spin_dir = -1.0;
        state.intercepted_keys.insert(30);
        run(&mut state, 30, KeyState::Released);
        assert_eq!(state.spin_dir, 0.0);
    }

    #[test]
    fn extra_modifier_does_not_trigger_super_q_quit() {
        let display = smithay::reexports::wayland_server::Display::<AppState>::new().unwrap();
        let event_loop = smithay::reexports::calloop::EventLoop::<AppState>::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        let mut mods = smithay::input::keyboard::ModifiersState::default();
        mods.logo = true;
        mods.shift = true;
        let res = handle_key(&mut state, &mods, xkb::KEY_Q, xkb::KEY_q, 16, KeyState::Pressed);
        assert!(matches!(res, FilterResult::Forward));
        assert!(state.running);
    }
}
