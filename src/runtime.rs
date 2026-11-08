//! Runtime configuration and commands. All child processes are reaped.
use crate::state::AppState;
use std::{
    process::{Child, Command},
    time::{Duration, Instant},
};

pub fn binding_matches(
    binding: &str,
    modifiers: &smithay::input::keyboard::ModifiersState,
    keysym: u32,
    base: u32,
) -> bool {
    let parts: Vec<_> = binding.split('+').map(str::trim).collect();
    let Some((key, mods)) = parts.split_last() else {
        return false;
    };
    if key.is_empty() {
        return false;
    }
    let mut logo = false;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "super" | "logo" => logo = true,
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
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
    let expected = smithay::input::keyboard::xkb::keysym_from_name(
        key,
        smithay::input::keyboard::xkb::KEYSYM_CASE_INSENSITIVE,
    );
    let expected = u32::from(expected);
    expected != 0 && (expected == keysym || expected == base)
}

pub fn spawn_command(command: &str) -> std::io::Result<Child> {
    Command::new("sh").arg("-c").arg(command).spawn()
}

impl AppState {
    pub fn run_command(&mut self, command: &str) {
        if command.trim().is_empty() {
            return;
        }
        match spawn_command(command) {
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

    pub fn reload_config(&mut self) {
        let mut config = match crate::config::Config::reload() {
            Ok(config) => config,
            Err(err) => {
                eprintln!("[config] настройки сохранены: {err}");
                return;
            }
        };
        if let Some(kbd) = self.seat.get_keyboard() {
            if let Err(err) = kbd.set_xkb_config(self, config.input.xkb_config()) {
                eprintln!("[config] недопустимая раскладка, настройки сохранены: {err}");
                return;
            }
            kbd.change_repeat_info(config.input.repeat_rate, config.input.repeat_delay);
        }
        // These globals and workspace identities cannot be removed while clients use them.
        config.input.pointer_lock = self.config.input.pointer_lock;
        config.input.xwayland_pointer_lock = self.config.input.xwayland_pointer_lock;
        config.workspaces.count = self.config.workspaces.count;
        config.gpu = self.config.gpu.clone();
        for device in &mut self.input_devices {
            configure_device(device, &config.input);
        }
        self.config = config;
        self.config_fingerprint = crate::config::Config::fingerprint();
        self.outputs_dirty = true;
        self.layout_dirty = true;
        self.needs_render = true;
        println!("[config] настройки перезагружены");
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
                self.reload_config();
            }
        }
    }
}

pub fn configure_device(
    device: &mut smithay::reexports::input::Device,
    config: &crate::config::InputConfig,
) {
    let _ = device.config_tap_set_enabled(config.tap_to_click);
    let _ = device.config_scroll_set_natural_scroll_enabled(config.natural_scroll);
    let _ = device.config_left_handed_set(config.left_handed);
    let _ = device.config_dwt_set_enabled(config.disable_while_typing);
    let _ = device.config_accel_set_speed(config.accel_speed);
    if let Some(profile) = &config.accel_profile {
        use smithay::reexports::input::AccelProfile;
        let value = match profile.as_str() {
            "flat" => Some(AccelProfile::Flat),
            "adaptive" => Some(AccelProfile::Adaptive),
            _ => None,
        };
        if let Some(value) = value {
            let _ = device.config_accel_set_profile(value);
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
        mods.shift = true;
        assert!(!binding_matches("Super+Return", &mods, 0xff0d, 0xff0d));
        assert!(binding_matches("Super+Shift+Return", &mods, 0xff0d, 0xff0d));
        assert!(!binding_matches("Typo+Return", &mods, 0xff0d, 0xff0d));
        assert!(!binding_matches("Super+Shift+not-a-keysym", &mods, 0, 0));
    }
}
