//! Local IPC. Socket is private to the user; input is bounded and never read
//! synchronously on the compositor thread.
use crate::state::AppState;
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub struct IpcServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn start(state: &AppState) -> Result<IpcServer, Box<dyn std::error::Error>> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    let path = dir.join(format!("sandboxwm-{}.sock", std::process::id()));
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let (tx, rx) = smithay::reexports::calloop::channel::channel::<(
        String,
        std::sync::mpsc::SyncSender<String>,
    )>();
    state.loop_handle.insert_source(rx, |event, _, state| {
        if let smithay::reexports::calloop::channel::Event::Msg((request, response)) = event {
            let _ = response.send(handle(state, &request).to_string());
        }
    })?;
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let worker = std::thread::Builder::new()
        .name("sandboxwm-ipc".into())
        .spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                        let mut line = String::new();
                        if BufReader::new(&stream)
                            .take(16 * 1024)
                            .read_line(&mut line)
                            .is_err()
                            || !line.ends_with('\n')
                        {
                            continue;
                        }
                        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
                        if tx.send((line, response_tx)).is_err() {
                            break;
                        }
                        if let Ok(response) = response_rx.recv_timeout(Duration::from_secs(2)) {
                            let _ = writeln!(stream, "{response}");
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    Err(_) => break,
                }
            }
        })?;
    // Established before autostart / restored applications inherit the environment.
    unsafe {
        std::env::set_var("SANDBOXWM_SOCKET", &path);
    }
    Ok(IpcServer {
        path,
        stop,
        worker: Some(worker),
    })
}

fn handle(state: &mut AppState, request: &str) -> serde_json::Value {
    use serde_json::json;
    let parts: Vec<_> = request.split_whitespace().collect();
    if state.locked {
        return json!({"ok":false,"error":"session locked"});
    }
    match parts.as_slice() {
        ["reload"] => state.reload_config(),
        ["quit"] => state.running = false,
        ["floating"] => state.toggle_tiled_floating(),
        ["fullscreen"] => state.toggle_fullscreen_focused(),
        ["workspace", number] => match number.parse::<usize>() {
            Ok(n) if n > 0 && n <= state.workspaces.len() => state.switch_workspace(n - 1),
            _ => return json!({"ok":false,"error":"invalid workspace"}),
        },
        ["windows"] => {
            return json!({"ok":true,"windows":state.space.elements().map(|w|{
            let r=state.space.element_geometry(w);json!({"app_id":crate::sandbox::window_app_id(w),"floating":state.floating_windows.contains_key(w),"geometry":r.map(|r|[r.loc.x,r.loc.y,r.size.w,r.size.h])})
        }).collect::<Vec<_>>()});
        }
        ["outputs"] => {
            return json!({"ok":true,"outputs":state.space.outputs().map(|o|{
            let r=state.output_geometry(o);json!({"name":o.name(),"position":[r.loc.x,r.loc.y],"logical_size":[r.size.w,r.size.h],"scale":o.current_scale().fractional_scale(),"refresh_mhz":o.current_mode().map(|m|m.refresh)})
        }).collect::<Vec<_>>()});
        }
        _ => {
            return json!({"ok":false,"error":"expected reload, outputs, windows, workspace N, floating, fullscreen or quit"});
        }
    }
    json!({"ok":true})
}

pub fn client(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::var_os("SANDBOXWM_SOCKET")
        .ok_or("SANDBOXWM_SOCKET is not set; run from a terminal inside sandboxWM")?;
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
            "workspace 2",
            "floating",
            "fullscreen",
        ] {
            assert_eq!(handle(&mut state, command)["ok"], false);
        }
        assert!(state.running);
    }
}
