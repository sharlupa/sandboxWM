# sandboxWM

[Русская версия](./README.md) · [Keybindings & Controls (KEYBINDS_EN)](./KEYBINDS_EN.md)

**sandboxWM** is an experimental Rust Wayland compositor that combines everyday BSP tiling with a full 2D physics sandbox. At any moment, your desktop turns into a physical playground: windows fall, collide, and rotate; you can draw shelves, glue, trampolines, and ropes with the cursor, link windows with welds, springs, or ropes, squish them like jelly, and slice them with a knife at any angle. Everything is saved on exit.

> 🧪 **Status: v0.2.0-beta** — all [concept](./sandboxWM_concept_EN.md) goals and daily-driver desktop features are implemented; the project is now in stabilization and bugfix mode.

**Developed with AI:** this project and its concept are developed with the help of AI coding assistants.

---

## Implemented Features

### Physics Sandbox (Concept §1–§7)

| Concept item | Status | How it works |
|---|---|---|
| §1 Infinite canvas, gravity, floor | ✅ | `rapier2d`: windows are dynamic bodies, floor at screen bottom, cursor-centered zoom |
| §1 Mode 1: normal gravity | ✅ | `Super+F1` |
| §1 Mode 2: smooth return to tiling | ✅ | `Super+F2` / `Super+G`, animated transition both ways |
| §1 Mode 3: zero gravity for one window | ✅ | `Super+F3`, body becomes kinematic: stays in place, can be dragged and spun |
| §1 Mode 4: zero gravity for all | ✅ | `Super+F4` |
| §2 Lines: steel, glue, trampoline, rope | ✅ | `Super+P`; capsule collider chains; glue detaches when yanked; rope hooks windows |
| §3 Session persistence | ✅ | Lines, joints, windows, camera, and mode; autosave and app relaunch on startup |
| §4 Weld, spring, and rope between windows | ✅ | `Super+E` / `Super+S` / `Super+R`, then click two windows |
| §5 Soft windows & jelly | ✅ | `Super+J`: rigid → soft → jelly; `Super+Shift+LMB` pulls by edge (PBD mesh + mesh shader) |
| §6 Inverse projection of input | ✅ | Clicks and text selection pass through rotation, zoom, slicing, and mesh deformation |
| §7 Slicing a window with a knife | ✅ | `Super+X`, swipe across a window at any angle; pieces can be re-cut and act as one app |

### Daily-Driver Desktop & Protocols

- **Tiling & Windows:** independent per-monitor workspaces (5 by default, each with its own BSP/Dwindle tree, physics world, and fullscreen), ordinary floating windows (`Super+V`), automatic dialog detection (`xdg-dialog-v1`), `[[window_rules]]`.
- **Multi-Monitor & Display:** native DRM/KMS backend (multiple outputs on one selected GPU, hotplug, fractional scaling, VRR), `wlr-output-management` (`wlr-randr`, `kanshi`), display power (`zwlr-output-power-management-v1` / `msg dpms`), gamma LUTs (`zwlr-gamma-control-manager-v1` for `gammastep`/`wlsunset`).
- **Bars & Integration:** `wlr-layer-shell` (`waybar`, `swaybg`, `mako`, `fuzzel`, `wofi`), `ext-workspace-v1` (`waybar` `ext/workspaces`), `zwlr-foreign-toplevel-management-v1` & `ext-foreign-toplevel-list-v1`, `wlr-screencopy` (including DMA-BUF), `xdg-activation-v1`, `xdg-foreign`, IME (`text-input-v3` + `input-method-v2`).
- **Security & Clipboard:** `ext-session-lock` + `ext-idle-notify` + `idle-inhibit` (`swaylock`/`hyprlock`, `swayidle` in native DRM sessions), bidirectional X11 ↔ Wayland clipboard and primary selection (`wl-clipboard`, clipboard managers).
- **XWayland & Games:** built-in `Xwayland` with automatic crash recovery, `xwayland-keyboard-grab`, relative pointer & pointer lock (`pointer_lock`), `linux-drm-syncobj-v1` (explicit sync), `wp_presentation` (presentation-time), main-loop hang watchdog (`SANDBOXWM_WATCHDOG_SECS`, default 8s to keep TTY switching safe).

---

## Keybindings & Controls

All default shortcuts, mouse controls, sandbox tool controls, and the full list of `[[binds]]` `action` values are documented separately:

👉 **[KEYBINDS_EN.md — Full Keybindings & Controls Reference](./KEYBINDS_EN.md)**

Quick summary: `Super+Enter` (terminal), `Super+W` (close), `Super+G` (tiling ↔ physics), `Super+F` (fullscreen), `Super+V` (floating), `Super+1…0` (workspaces), `Super+F6` (reload config), `Super+Q` (quit), `Ctrl+Alt+F1…F12` (switch TTY).

---

## Build & Run

Requires Rust (edition 2024) and system libraries: `libwayland`, `libxkbcommon`, `libinput`, `libudev`, `libseat`, `libgbm`, `libEGL`/`libGLESv2`, `libdrm`; plus `Xwayland` for X11 apps and games.

```sh
# NixOS / Nix
nix-shell --run "cargo build --release --locked"
# or with flakes:
nix build

# Debian / Ubuntu
sudo apt install libudev-dev libinput-dev libseat-dev libgbm-dev libegl-dev \
    libwayland-dev libxkbcommon-dev libdrm-dev libgles-dev xwayland
cargo build --release --locked

# Validate config and run
./target/release/sandboxWM check
./target/release/sandboxWM
```

- **Backend selection:** without `WAYLAND_DISPLAY` and `DISPLAY` (started from a TTY), sandboxWM launches native DRM/KMS via `libseat`; inside an existing graphical session it opens a nested Winit window.
- **System install (for Display Managers):** `make install` installs `sandboxWM`, `sandboxwm-session`, `.desktop`, and `sandboxwm-portals.conf` into `PREFIX` (default `/usr/local`).
- **IPC (`sandboxWM msg`):** `outputs`, `windows`, `workspaces`, `focused`, `reload`, `workspace N|next|prev`, `move-workspace N`, `focus <dir>|next|prev`, `mode tiling|physics|toggle`, `dpms on|off|toggle [OUT]`, `floating`, `fullscreen`, `close`, `quit`.

---

## Configuration

The unified configuration file is [`config/config.toml`](./config/config.toml). Configuration is hot-reloaded every second (and immediately with `Super+F6`); invalid edits are rejected while keeping the active config intact.

Lookup order:
1. `--config <PATH>`
2. `$SANDBOXWM_CONFIG` (file or directory with `config.toml` / legacy `*.conf`)
3. `$XDG_CONFIG_HOME/sandboxWM/config.toml` / `~/.config/sandboxWM/config.toml`
4. `./config/config.toml`
5. `/etc/xdg/sandboxWM/config.toml` / `/usr/share/sandboxWM/config.toml`

Supports `include = [...]`, `[general]`, `[env]`, `[cursor]`, `[startup]`, `[layout]`, `[appearance]`, `[workspaces]`, `[input]` / `[input.devices.*]`, `[outputs.*]`, `[[binds]]`, `[[window_rules]]`, `[physics]`, and `[session]`.

Sessions are stored in `$XDG_STATE_HOME/sandboxWM/session.toml` (with a `.bak` beside it), and panics are logged to `panic.log`.

---

## Bars (waybar) & Screen Recording (OBS)

- **`waybar`:** `wlr-layer-shell` and `ext/workspaces` (`ext-workspace-v1`, waybar ≥ 0.12) are supported. Panels reserve space for tiling and raise the physics floor.
- **OBS:** captures via `xdg-desktop-portal-wlr` + PipeWire (requires `~/.config/xdg-desktop-portal/sandboxWM-portals.conf` with `default=wlr;gtk`). If `xdg-desktop-portal-wlr` 0.8.3/0.8.4 freezes after 1 frame, use the git version (`SANDBOXWM_PORTAL_BIN=...`) or the `wlrobs` OBS plugin. Debug flags: `SANDBOXWM_DEBUG_SCREENCOPY=1`, `SANDBOXWM_SCREENCOPY_DMABUF=0`, `SANDBOXWM_PORTAL_LOG=~/xdpw.log`.

---

## Games, Compatibility & Known Issues

- **Team Fortress 2:** runs well (including fullscreen and relative mouse look).
- **People Playground:** launches and runs normally; brief visual artifacts may appear on startup and then clear up.
- **ULTRAKILL and some Unity / Wine / Proton games:** certain setups (especially on `nouveau`/NVK or around focus/scanout transitions) may still hit black-screen or missing-audio issues. Useful environment overrides for troubleshooting:
  - `SANDBOXWM_NO_EXPLICIT_SYNC=1` — disable `linux-drm-syncobj-v1` (explicit sync);
  - `SANDBOXWM_NO_SCANOUT=1` — force GLES compositing (disable direct primary scanout);
  - `SANDBOXWM_DIRECT_SCANOUT=1` — force direct primary scanout (disabled by default on `nouveau`);
  - `SANDBOXWM_WATCHDOG_SECS=8` — main-loop hang watchdog timeout in DRM mode (`0` disables).

### Other Limitations

- Multi-monitor native DRM works on **one selected GPU** (`gpu = "/dev/dri/card..."`); cross-GPU rendering is not implemented.
- X11 windows do not rotate in physics mode (XWayland limitation to keep Steam/CEF pointer coordinates accurate).
- Nested Winit runs without native `ext-session-lock` or physical DRM DPMS/gamma.
- Session app relaunch works for ordinary processes; complex launchers (Steam, CEF wrappers) may not relaunch from saved `argv`.

---

## Tests

```sh
cargo test --locked                    # 117 unit tests
cargo build --locked
python3 tests/integration-smoke.py     # isolated nested smoke test (Weston + XWayland)
```

---

## Architecture

- `src/main.rs` — CLI (`check`, `msg`), startup, backend selection, Winit loop.
- `src/backend_drm.rs` — DRM/KMS, EGL/GBM, libinput, VT switching, watchdog, screencopy.
- `src/state.rs` — `AppState` and window cleanup; `src/config.rs` — TOML/legacy config and hot-reload.
- `src/handlers/` — Wayland protocol handlers (`compositor.rs`, `xdg_shell.rs`, `seat.rs`, `sync.rs`, `output.rs`, `protocols.rs`).
- `src/input/` — `keyboard.rs`, `pointer.rs`, `constraints.rs` (pointer lock & relative motion).
- `src/tiling.rs`, `src/layout.rs`, `src/floating.rs`, `src/fullscreen.rs`, `src/workspace.rs` — BSP tiling, floating, fullscreen, and per-monitor workspaces.
- `src/sandbox/`, `src/physics.rs`, `src/softbody.rs`, `src/mesh_render.rs`, `src/overlay.rs`, `src/render.rs` — 2D physics sandbox (`rapier2d`), soft bodies, slicing, GLES rendering.
- `src/xwm.rs` — XWayland WM and X11 ↔ Wayland clipboard; `src/ipc.rs`, `src/session.rs`, `src/lock.rs`, `src/layer_shell.rs`, `src/ext_workspace.rs`, `src/foreign_toplevel.rs`, `src/output_manager.rs`, `src/output_power.rs`, `src/gamma_control.rs`, `src/screencopy.rs`.

## Stack

Rust 2024 · Smithay 0.7 · rapier2d 0.34 · GLES/EGL · GBM/DRM · libinput · XWayland · serde/TOML/JSON
