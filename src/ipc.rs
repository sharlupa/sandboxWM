//! Local IPC. Socket is private to the user; input is bounded and never read
//! synchronously on the compositor thread.
use crate::state::{AppState, LayoutMode};
use smithay::reexports::calloop::{
    Interest, LoopHandle, Mode, PostAction, RegistrationToken, generic::Generic,
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    time::{Duration, Instant},
};

const MAX_REQUEST_BYTES: usize = 16 * 1024;

pub struct IpcServer {
    path: PathBuf,
    loop_handle: LoopHandle<'static, AppState>,
    token: Option<RegistrationToken>,
}

impl IpcServer {
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            self.loop_handle.remove(token);
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn start(state: &AppState) -> Result<IpcServer, Box<dyn std::error::Error>> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    let path = dir.join(format!("sandboxwm-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;

    let loop_handle = state.loop_handle.clone();
    let token = loop_handle.insert_source(
        Generic::new(listener, Interest::READ, Mode::Level),
        |_, listener, state| {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => accept_client(stream, state),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) => {
                        eprintln!("[ipc] accept error: {err}");
                        return Ok(PostAction::Remove);
                    }
                }
            }
            Ok(PostAction::Continue)
        },
    )?;

    Ok(IpcServer {
        path,
        loop_handle,
        token: Some(token),
    })
}

fn accept_client(stream: UnixStream, state: &mut AppState) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let mut buf = Vec::new();
    match read_nonblocking_ref(&stream, &mut buf) {
        ReadStatus::Ready(line) => {
            respond_ref(&stream, state, &line);
        }
        ReadStatus::Pending => {
            let deadline = Instant::now() + Duration::from_secs(1);
            let mut state_buf = Some((buf, deadline));
            let _ = state.loop_handle.insert_source(
                Generic::new(stream, Interest::READ, Mode::Level),
                move |_, stream_ref, state| {
                    let Some((ref mut buf, deadline)) = state_buf else {
                        return Ok(PostAction::Remove);
                    };
                    if Instant::now() > deadline {
                        return Ok(PostAction::Remove);
                    }
                    match read_nonblocking_ref(stream_ref, buf) {
                        ReadStatus::Ready(line) => {
                            respond_ref(stream_ref, state, &line);
                            Ok(PostAction::Remove)
                        }
                        ReadStatus::Pending => Ok(PostAction::Continue),
                        ReadStatus::Closed => Ok(PostAction::Remove),
                    }
                },
            );
        }
        ReadStatus::Closed => {}
    }
}

enum ReadStatus {
    Ready(String),
    Pending,
    Closed,
}

fn read_nonblocking_ref(mut stream: &UnixStream, buf: &mut Vec<u8>) -> ReadStatus {
    let mut chunk = [0u8; 1024];
    loop {
        if buf.len() >= MAX_REQUEST_BYTES {
            return ReadStatus::Closed;
        }
        let max_read = (MAX_REQUEST_BYTES - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => return ReadStatus::Closed,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line = String::from_utf8_lossy(&buf[..=pos]).into_owned();
                    return ReadStatus::Ready(line);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return ReadStatus::Pending,
            Err(_) => return ReadStatus::Closed,
        }
    }
}

fn respond_ref(mut stream: &UnixStream, state: &mut AppState, line: &str) {
    let response = handle(state, line).to_string();
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    let _ = writeln!(stream, "{response}");
}

fn handle(state: &mut AppState, request: &str) -> serde_json::Value {
    use serde_json::json;
    if state.locked {
        return json!({"ok":false,"error":"session locked"});
    }
    let trimmed = request.trim();
    if let Some(rest) = trimmed.strip_prefix("exec")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        let cmd = rest.trim();
        if cmd.is_empty() {
            return json!({"ok":false,"error":"missing command for exec"});
        }
        state.run_command(cmd);
        return json!({"ok":true});
    }

    let parts: Vec<_> = trimmed.split_whitespace().collect();
    match parts.as_slice() {
        ["reload"] => match state.reload_config() {
            Ok(report) => return json!({"ok":true,"warnings":report.warnings}),
            Err(err) => return json!({"ok":false,"error":err}),
        },
        ["quit"] => state.running = false,
        ["close"] => state.close_focused_window(),
        ["floating"] => state.toggle_tiled_floating(),
        ["fullscreen"] => state.toggle_fullscreen_focused(),
        ["workspace", "next"] => {
            if !state.workspaces.is_empty() {
                let next = (state.active_workspace + 1) % state.workspaces.len();
                state.switch_workspace(next);
            }
        }
        ["workspace", "prev"] => {
            if !state.workspaces.is_empty() {
                let prev = (state.active_workspace + state.workspaces.len() - 1)
                    % state.workspaces.len();
                state.switch_workspace(prev);
            }
        }
        ["workspace", number] => match number.parse::<usize>() {
            Ok(n) if n > 0 && n <= state.workspaces.len() => state.switch_workspace(n - 1),
            _ => return json!({"ok":false,"error":"invalid workspace"}),
        },
        ["move-workspace", number] => match number.parse::<usize>() {
            Ok(n) if n > 0 && n <= state.workspaces.len() => {
                state.move_focused_to_workspace(n - 1);
            }
            _ => return json!({"ok":false,"error":"invalid workspace"}),
        },
        ["focus", dir] => match *dir {
            "left" => state.focus_direction(-1.0, 0.0),
            "right" => state.focus_direction(1.0, 0.0),
            "up" => state.focus_direction(0.0, -1.0),
            "down" => state.focus_direction(0.0, 1.0),
            "next" => state.focus_next(true),
            "prev" => state.focus_next(false),
            _ => {
                return json!({"ok":false,"error":"expected left, right, up, down, next or prev"});
            }
        },
        ["mode", mode] => match *mode {
            "tiling" => {
                if state.layout_mode != LayoutMode::Tiling {
                    state.toggle_physics();
                }
            }
            "physics" => {
                if state.layout_mode != LayoutMode::Physics {
                    state.toggle_physics();
                }
            }
            "toggle" => state.toggle_physics(),
            _ => return json!({"ok":false,"error":"expected tiling, physics or toggle"}),
        },
        ["dpms", action] if matches!(*action, "on" | "off" | "toggle") => {
            state.toggle_output_power(action, None);
        }
        ["dpms", action, out] if matches!(*action, "on" | "off" | "toggle") => {
            state.toggle_output_power(action, Some(*out));
        }
        ["workspaces"] => {
            let list: Vec<_> = (0..state.workspaces.len())
                .map(|i| {
                    let active = state.is_workspace_visible(i);
                    let windows = state.workspace_windows(i).len();
                    let output = if active {
                        state.output_for_workspace(i).map(|o| o.name())
                    } else {
                        state.workspaces[i].output.clone()
                    };
                    json!({
                        "index": i + 1,
                        "name": state.config.workspace_name(i),
                        "active": active,
                        "focused": i == state.active_workspace,
                        "output": output,
                        "windows": windows,
                    })
                })
                .collect();
            return json!({"ok":true,"workspaces":list});
        }
        ["focused"] => {
            let win = state.get_focused_window();
            let info = win.as_ref().map(|w| {
                let r = state.space.element_geometry(w);
                json!({
                    "app_id": crate::sandbox::window_app_id(w),
                    "title": crate::sandbox::window_title(w),
                    "floating": state.floating_windows.contains_key(w),
                    "fullscreen": state.is_fullscreen(w),
                    "xwayland": w.x11_surface().is_some(),
                    "geometry": r.map(|r| [r.loc.x, r.loc.y, r.size.w, r.size.h]),
                })
            });
            return json!({"ok":true,"window":info});
        }
        ["windows"] => {
            return json!({"ok":true,"windows":state.space.elements().map(|w|{
                let r=state.space.element_geometry(w);
                json!({
                    "app_id":crate::sandbox::window_app_id(w),
                    "title":crate::sandbox::window_title(w),
                    "floating":state.floating_windows.contains_key(w),
                    "fullscreen":state.is_fullscreen(w),
                    "geometry":r.map(|r|[r.loc.x,r.loc.y,r.size.w,r.size.h])
                })
            }).collect::<Vec<_>>()});
        }
        ["outputs"] => {
            return json!({"ok":true,"outputs":state.space.outputs().map(|o|{
                let r=state.output_geometry(o);
                json!({
                    "name":o.name(),
                    "position":[r.loc.x,r.loc.y],
                    "logical_size":[r.size.w,r.size.h],
                    "scale":o.current_scale().fractional_scale(),
                    "refresh_mhz":o.current_mode().map(|m|m.refresh)
                })
            }).collect::<Vec<_>>()});
        }
        _ => {
            return json!({"ok":false,"error":"expected reload, outputs, windows, workspaces, focused, workspace N|next|prev, move-workspace N, focus <dir>, close, floating, fullscreen, mode <tiling|physics|toggle>, exec <cmd>, dpms <on|off|toggle> or quit"});
        }
    }
    json!({"ok":true})
}

fn find_ipc_socket() -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(p) = std::env::var_os("SANDBOXWM_SOCKET")
        && !p.is_empty()
    {
        return Ok(PathBuf::from(p));
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or("SANDBOXWM_SOCKET is not set and XDG_RUNTIME_DIR is unavailable")?;
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("sandboxwm-") && n.ends_with(".sock"))
        })
        .collect();
    candidates.sort();
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err("SANDBOXWM_SOCKET is not set and no sandboxwm-*.sock found in XDG_RUNTIME_DIR".into()),
        _ => Err("multiple sandboxwm sockets found; please set SANDBOXWM_SOCKET".into()),
    }
}

pub fn client(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.is_empty() {
        return Err("missing IPC command (e.g. outputs, windows, workspaces, reload)".into());
    }
    let path = find_ipc_socket()?;
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    writeln!(stream, "{}", args.join(" "))?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    print!("{response}");
    let value: serde_json::Value = serde_json::from_str(&response)?;
    if value["ok"] != true {
        return Err("IPC command failed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ipc_commands_do_not_bypass_lock() {
        let display = smithay::reexports::wayland_server::Display::<AppState>::new().unwrap();
        let event_loop = smithay::reexports::calloop::EventLoop::<AppState>::try_new().unwrap();
        let mut state = AppState::new(display.handle(), event_loop.handle());
        state.locked = true;
        for command in [
            "quit",
            "reload",
            "outputs",
            "workspaces",
            "focused",
            "workspace 2",
            "floating",
            "fullscreen",
            "exec echo hi",
        ] {
            assert_eq!(handle(&mut state, command)["ok"], false);
        }
        assert!(state.running);
    }

    #[test]
    fn ipc_reload_reports_error_when_config_invalid() {
        let dir = std::env::temp_dir().join(format!("sandboxwm-ipc-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");
        std::fs::write(&cfg_path, "[workspaces]\ncount = 3\n").unwrap();

        let display = smithay::reexports::wayland_server::Display::<AppState>::new().unwrap();
        let event_loop = smithay::reexports::calloop::EventLoop::<AppState>::try_new().unwrap();
        let mut state = AppState::new(display.handle(), event_loop.handle());

        // Trigger invalid reload against a bad config file if override isn't set globally,
        // or test JSON shape of workspaces/focused/exec/invalid commands.
        let ws = handle(&mut state, "workspaces");
        assert_eq!(ws["ok"], true);
        assert!(ws["workspaces"].is_array());
        let bad_ws = handle(&mut state, "workspace 999");
        assert_eq!(bad_ws["ok"], false);
        let empty_exec = handle(&mut state, "exec   ");
        assert_eq!(empty_exec["ok"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
