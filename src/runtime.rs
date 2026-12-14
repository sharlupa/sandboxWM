//! Runtime configuration, keybinding matching, device configuration and command execution.
use crate::state::AppState;
use std::{
    process::{Child, Command},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Default)]
pub struct ReloadReport {
    pub warnings: Vec<String>,
}

pub fn binding_matches(
    binding: &str,
    modifiers: &smithay::input::keyboard::ModifiersState,
    keysym: u32,
    base: u32,
) -> bool {
    binding_matches_with_evdev(binding, modifiers, keysym, base, None)
}

pub fn binding_matches_with_evdev(
    binding: &str,
    modifiers: &smithay::input::keyboard::ModifiersState,
    keysym: u32,
    base: u32,
    evdev: Option<u32>,
) -> bool {
    let Some((mods, key)) = crate::config::split_binding(binding) else {
        return false;
    };
    let (mut logo, mut ctrl, mut alt, mut shift) = (false, false, false, false);
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "super" | "logo" | "mod4" => logo = true,
            "ctrl" | "control" => ctrl = true,
            "alt" | "mod1" => alt = true,
            "shift" => shift = true,
            _ => return false,
        }
    }
    if (logo, ctrl, alt, shift)
        != (
            modifiers.logo,
            modifiers.ctrl,
            modifiers.alt,
            modifiers.shift,
        )
    {
        return false;
    }
    if let Some(code) = evdev
        && crate::config::ControlsConfig::matches_digit_key(key, code)
    {
        return true;
    }
    let expected = crate::config::parse_keysym_name(key);
    if expected == 0 {
        return false;
    }
    if expected == keysym || expected == base {
        return true;
    }
    // NumLock-independent matching for keypad keys (KP_0..KP_9 <-> KP_Insert..KP_Prior).
    if let Some(alt_kp) = keypad_numlock_pair(expected) {
        return alt_kp == keysym || alt_kp == base;
    }
    false
}

fn keypad_numlock_pair(sym: u32) -> Option<u32> {
    use smithay::input::keyboard::keysyms as xkb;
    Some(match sym {
        xkb::KEY_KP_0 => xkb::KEY_KP_Insert,
        xkb::KEY_KP_1 => xkb::KEY_KP_End,
        xkb::KEY_KP_2 => xkb::KEY_KP_Down,
        xkb::KEY_KP_3 => xkb::KEY_KP_Page_Down,
        xkb::KEY_KP_4 => xkb::KEY_KP_Left,
        xkb::KEY_KP_5 => xkb::KEY_KP_Begin,
        xkb::KEY_KP_6 => xkb::KEY_KP_Right,
        xkb::KEY_KP_7 => xkb::KEY_KP_Home,
        xkb::KEY_KP_8 => xkb::KEY_KP_Up,
        xkb::KEY_KP_9 => xkb::KEY_KP_Page_Up,
        xkb::KEY_KP_Insert => xkb::KEY_KP_0,
        xkb::KEY_KP_End => xkb::KEY_KP_1,
        xkb::KEY_KP_Down => xkb::KEY_KP_2,
        xkb::KEY_KP_Page_Down => xkb::KEY_KP_3,
        xkb::KEY_KP_Left => xkb::KEY_KP_4,
        xkb::KEY_KP_Begin => xkb::KEY_KP_5,
        xkb::KEY_KP_Right => xkb::KEY_KP_6,
        xkb::KEY_KP_Home => xkb::KEY_KP_7,
        xkb::KEY_KP_Up => xkb::KEY_KP_8,
        xkb::KEY_KP_Page_Up => xkb::KEY_KP_9,
        _ => return None,
    })
}

pub fn spawn_command(command: &str) -> std::io::Result<Child> {
    spawn_command_with_display(command, None)
}

pub fn spawn_command_with_display(command: &str, xdisplay: Option<u32>) -> std::io::Result<Child> {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command);
    if let Some(d) = xdisplay {
        cmd.env("DISPLAY", format!(":{d}"));
    }
    if let Some(tmp) = std::env::var_os("TMPDIR")
        && !std::path::Path::new(&tmp).is_dir()
    {
        cmd.env_remove("TMPDIR");
    }
    // Do not leak nix-shell's 64-bit dev LD_LIBRARY_PATH into child apps
    // (breaks Steam pressure-vessel 32-bit GL/Vulkan container imports on NixOS).
    if std::env::var_os("IN_NIX_SHELL").is_some() {
        cmd.env_remove("LD_LIBRARY_PATH");
        cmd.env_remove("IN_NIX_SHELL");
    }
    cmd.spawn()
}

impl AppState {
    pub fn run_command(&mut self, command: &str) {
        if command.trim().is_empty() {
            return;
        }
        match spawn_command_with_display(command, self.xdisplay) {
            Ok(child) => self.children.push(child),
            Err(err) => eprintln!("[exec] {command}: {err}"),
        }
    }

    pub fn start_programs(&mut self) {
        if self.startup_done
            || self.space.outputs().next().is_none()
            || (self.xdisplay.is_none() && Instant::now() < self.startup_deadline)
        {
            return;
        }
        self.startup_done = true;
        for command in self.config.startup.commands.clone() {
            self.run_command(&command);
        }
    }

    pub fn reload_config(&mut self) -> Result<ReloadReport, String> {
        let mut config = crate::config::Config::reload().map_err(|err| {
            let msg = err.to_string();
            eprintln!("[config] reload failed, keeping active config: {msg}");
            msg
        })?;

        if let Some(kbd) = self.seat.get_keyboard() {
            if let Err(err) = kbd.set_xkb_config(self, config.input.xkb_config()) {
                let msg = format!("invalid XKB layout: {err}");
                eprintln!("[config] {msg}, keeping active config");
                return Err(msg);
            }
            kbd.change_repeat_info(config.input.repeat_rate, config.input.repeat_delay);
        }

        let mut warnings = config.warnings.clone();
        if config.input.pointer_lock != self.config.input.pointer_lock {
            warnings.push("input.pointer_lock change requires a restart".into());
            config.input.pointer_lock = self.config.input.pointer_lock;
        }
        if config.input.xwayland_pointer_lock != self.config.input.xwayland_pointer_lock {
            warnings.push("input.xwayland_pointer_lock change requires a restart".into());
            config.input.xwayland_pointer_lock = self.config.input.xwayland_pointer_lock;
        }
        if config.workspaces.count != self.config.workspaces.count {
            warnings.push("workspaces.count change requires a restart".into());
            config.workspaces.count = self.config.workspaces.count;
        }
        if config.gpu != self.config.gpu {
            warnings.push("gpu change requires a restart".into());
            config.gpu = self.config.gpu.clone();
        }

        for device in &mut self.input_devices {
            configure_device(device, &config.input);
        }

        // Propagate live physics updates to active and inactive workspaces.
        if let Some(phys) = self.physics.as_mut() {
            phys.update_config(&config);
        }
        for ws in &mut self.workspaces {
            if let Some(phys) = ws.physics.as_mut() {
                phys.update_config(&config);
            }
        }

        // Refresh autosave interval/enablement on reload.
        if !config.session.enabled || !config.session.autosave || config.session.autosave_interval_secs == 0 {
            self.autosave = None;
        } else {
            self.autosave = Some(crate::session::Autosave::new(
                Duration::from_secs(config.session.autosave_interval_secs as u64),
                Instant::now(),
            ));
        }

        self.config = config;
        self.config_fingerprint = crate::config::Config::fingerprint();
        self.cursor_dirty = true;
        self.outputs_dirty = true;
        self.layout_dirty = true;
        self.needs_render = true;

        for w in &warnings {
            eprintln!("[config] warning: {w}");
        }
        println!("[config] configuration reloaded");
        Ok(ReloadReport { warnings })
    }

    pub fn maintenance(&mut self) {
        self.children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        self.update_idle_inhibition();
        if self
            .xwayland_retry
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.xwayland_retry = None;
            self.xwm = None;
            if let Some(token) = self.xwayland_source.take() {
                self.loop_handle.remove(token);
            }
            match crate::xwm::spawn_xwayland(&self.loop_handle, &self.display_handle) {
                Ok(token) => self.xwayland_source = Some(token),
                Err(err) => {
                    eprintln!("[xwayland] restart: {err}");
                    self.xwayland_retry = Some(Instant::now() + Duration::from_secs(5));
                }
            }
        }
        if self.config_checked.elapsed() >= Duration::from_secs(1) {
            self.config_checked = Instant::now();
            let fingerprint = crate::config::Config::fingerprint();
            if fingerprint != self.config_fingerprint {
                self.config_fingerprint = fingerprint;
                let _ = self.reload_config();
            }
        }
    }
}

pub fn configure_device(
    device: &mut smithay::reexports::input::Device,
    config: &crate::config::InputConfig,
) {
    use smithay::reexports::input::{AccelProfile, ClickMethod, ScrollMethod, TapButtonMap};
    let is_touchpad = device.config_tap_finger_count() > 0;
    let resolved = config.resolve_for_device(device.name(), is_touchpad);

    let _ = device.config_tap_set_enabled(resolved.tap_to_click);
    let _ = device.config_tap_set_drag_enabled(resolved.tap_drag);
    if let Some(map) = &resolved.tap_button_map {
        match map.trim().to_ascii_lowercase().as_str() {
            "lrm" => {
                let _ = device.config_tap_set_button_map(TapButtonMap::LeftRightMiddle);
            }
            "lmr" => {
                let _ = device.config_tap_set_button_map(TapButtonMap::LeftMiddleRight);
            }
            _ => {}
        }
    }
    let _ = device.config_scroll_set_natural_scroll_enabled(resolved.natural_scroll);
    let _ = device.config_left_handed_set(resolved.left_handed);
    let _ = device.config_dwt_set_enabled(resolved.disable_while_typing);
    let _ = device.config_middle_emulation_set_enabled(resolved.middle_emulation);
    let _ = device.config_accel_set_speed(resolved.accel_speed);

    match resolved
        .accel_profile
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("flat") => {
            let _ = device.config_accel_set_profile(AccelProfile::Flat);
        }
        Some("adaptive") => {
            let _ = device.config_accel_set_profile(AccelProfile::Adaptive);
        }
        None => {
            if let Some(default_prof) = device.config_accel_default_profile() {
                let _ = device.config_accel_set_profile(default_prof);
            }
        }
        Some(_) => {}
    }

    if let Some(method) = &resolved.scroll_method {
        match method.trim().to_ascii_lowercase().as_str() {
            "two_finger" | "two-finger" => {
                let _ = device.config_scroll_set_method(ScrollMethod::TwoFinger);
            }
            "edge" => {
                let _ = device.config_scroll_set_method(ScrollMethod::Edge);
            }
            "on_button_down" | "on-button-down" => {
                let _ = device.config_scroll_set_method(ScrollMethod::OnButtonDown);
            }
            "no_scroll" | "none" => {
                let _ = device.config_scroll_set_method(ScrollMethod::NoScroll);
            }
            _ => {}
        }
    }
    if let Some(method) = &resolved.click_method {
        match method.trim().to_ascii_lowercase().as_str() {
            "button_areas" | "button-areas" => {
                let _ = device.config_click_set_method(ClickMethod::ButtonAreas);
            }
            "clickfinger" => {
                let _ = device.config_click_set_method(ClickMethod::Clickfinger);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_bindings_match_exact_modifiers() {
        let mut mods = smithay::input::keyboard::ModifiersState::default();
        mods.logo = true;
        assert!(binding_matches("Super+Return", &mods, 0xff0d, 0xff0d));
        assert!(binding_matches("Mod4+Return", &mods, 0xff0d, 0xff0d));
        assert!(binding_matches("Super++", &mods, 0x002b, 0x002b));
        mods.shift = true;
        assert!(!binding_matches("Super+Return", &mods, 0xff0d, 0xff0d));
        assert!(binding_matches("Super+Shift+Return", &mods, 0xff0d, 0xff0d));
        assert!(binding_matches_with_evdev("Super+Shift+1", &mods, 0x21, 0x31, Some(2)));
        assert!(!binding_matches("Typo+Return", &mods, 0xff0d, 0xff0d));
        assert!(!binding_matches("Super+Shift+not-a-keysym", &mods, 0, 0));
    }
}
