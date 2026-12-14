# sandboxWM

Daily-use additions: ordinary floating windows and automatic dialogs (`xdg-dialog-v1`);
bidirectional X11/Wayland clipboard and primary selection with `xwayland-keyboard-grab`;
clipboard-manager protocols; configurable XKB/libinput + per-device overrides;
`[[binds]]` and `[[window_rules]]`, autostart, live config reload, `sandboxWM check`,
and local IPC (`sandboxWM msg`). See [`config/config.toml`](./config/config.toml).
`Super+V` toggles floating, `Super+LMB` moves and `Super+RMB` resizes it.
`Super+F6` reloads immediately; invalid edits preserve the previous config.

The native DRM backend supports multiple outputs on **one selected GPU**,
hotplug and fractional scaling. Each monitor has its own active workspace,
independent BSP tiling tree and fullscreen state; tiles stay inside monitor
boundaries. Configure `[outputs."DP-1"]` with `mode`, `scale`, `position` and
`disabled`, or adjust heads dynamically via `wlr-output-management`, output power
via `zwlr-output-power-management-v1` / `msg dpms`, and gamma LUTs via
`zwlr-gamma-control-manager-v1`. Cross-GPU rendering is not implemented.

Native sessions implement ext-session-lock, ext-idle-notify and idle-inhibit.
Lock confirmation waits for a covered frame on every output; locker crashes
leave the session locked. WM bindings, IPC and screencopy are blocked while
locked. Nested Winit sessions do not advertise session-lock because they
cannot securely lock their host. Verify your locker/PAM/suspend setup on the
target machine before depending on it.

IPC: `sandboxWM msg outputs`, `msg windows`, `msg workspaces`, `msg reload`,
`msg workspace 2`, `msg move-workspace 2`, `msg focus left|next`,
`msg mode tiling|physics|toggle`, `msg dpms on|off|toggle [OUT]`,
`msg floating`, `msg fullscreen`, `msg close`, `msg quit`. Run from a terminal
inside the session so `SANDBOXWM_SOCKET` is inherited. XWayland is restarted on failure.

`make install` installs the binary, session launcher, display-manager entry
and portal preferences to `PREFIX` (default `/usr/local`). External panels,
locker, PipeWire/portals and a polkit agent still need to be installed.
Changing GPU, workspace count or pointer-lock globals requires restarting;
existing physics bodies/materials keep their settings until recreated.

Validation: `cargo test --locked`; `cargo build --locked` followed by
`python3 tests/integration-smoke.py` exercises a separate headless Weston
and nested sandboxWM, real X11/Wayland selections, XWayland crash recovery,
IPC, config reload and screencopy. Native multi-monitor DRM, hardware input
and suspend/resume still need testing on the target machine.

[Русская версия](./README.md)

**sandboxWM** is an experimental Rust Wayland compositor. A normal BSP/Dwindle tiling desktop turns into a physical sandbox on the fly: windows fall, collide and rotate. You can draw shelves, glue, trampolines and ropes with the cursor, link windows with welds, springs and ropes, squish windows like jelly and cut them into pieces with a knife. All of it is saved when you quit.

> ⚠️ **Status: 0.2.0, experimental.** Every item of the [concept](./sandboxWM_concept_EN.md) is implemented, but the project is young: expect rough edges, especially with unusual clients.

**Developed with AI:** this project and its concept are developed with the help of AI coding assistants.

## Concept → implementation

| Concept item | Status | How it works |
|---|---|---|
| §1 Infinite canvas, gravity, floor | ✅ | rapier2d, windows are dynamic bodies, the floor sits at the bottom of the screen, camera zooms around the cursor |
| §1 Mode 1: normal gravity | ✅ | `Super+F1` |
| §1 Mode 2: windows smoothly line up into tiling | ✅ | `Super+F2` / `Super+G`, animated in both directions; going back puts windows where they were |
| §1 Mode 3: zero gravity for one window | ✅ | `Super+F3`, the body becomes kinematic: it hangs in place and can't be pushed, but can still be dragged and spun |
| §1 Mode 4: zero gravity for everything | ✅ | `Super+F4` |
| §2 Drawing lines: steel, glue, trampoline, rope | ✅ | `Super+P`; chains of capsule colliders, a rope is a chain of hinged segments |
| §2 Glue lets go when yanked with the mouse | ✅ | The bond is a fixed joint that breaks above `detach_force` |
| §2 Rope falls and dangles, a window can hang from it | ✅ | The start is pinned; drag a window to the free end and it hooks on |
| §3 Session persistence | ✅ | Lines, joints, windows, camera and mode; autosave, apps are relaunched on start |
| §4 Weld, spring and rope between windows | ✅ | `Super+E/S/R`, then click two windows; a rope passes through the windows it links |
| §5 Soft windows (jelly, stretching, squashing) | ✅ | `Super+J`: rigid → soft → jelly, `Super+Shift+LMB`; PBD mesh + a mesh shader over a window snapshot |
| §6 Inverse projection of input | ✅ | Clicks and text selection go through rotation, zoom, slicing and the deformed mesh |
| §7 Slicing a window with a knife | ✅ | `Super+X`, swipe across a window; the parts are crops of one buffer and the app keeps working as a whole |

Beyond the concept: independent per-monitor workspaces (5 by default, each with its own tiling/physics and fullscreen), floating windows & dialogs (`xdg-dialog-v1`), bars over `wlr-layer-shell` (waybar, swaybg, mako, wofi), `ext-workspace-v1`, `zwlr-foreign-toplevel-management-v1` & `ext-foreign-toplevel-list-v1`, XWayland (with `xwayland-keyboard-grab`, clipboard & primary selection), DMA-BUF, `wlr-screencopy`, `wlr-output-management`, `zwlr-output-power-management-v1` (DPMS), `zwlr-gamma-control-manager-v1`, `text-input-v3` + `input-method-v2` (IME), `cursor-shape-v1`, `xdg-activation-v1`, `xdg-foreign`, `wp_viewporter`, `single-pixel-buffer`, `alpha-modifier`, `pointer-gestures`, `presentation-time`, `keyboard-shortcuts-inhibit`, server-side decorations, VT switching, render on demand.

## Controls

Every shortcut uses `Super`. Keys are configurable in `[controls]`.

### General

| Key | Action |
|---|---|
| `Super+Enter` | Terminal (default `kitty`) |
| `Super+W` | Close the focused window |
| `Super+Q` / `Super+Esc` | Quit (the session is saved) |
| `Super+G` | Tiling ↔ physics (animated) |
| `Super+F` | Toggle fullscreen for the focused window (tiling and physics; games can request it themselves) |
| `Super+1…9`, `Super+0` | Workspace 1–10 (how many there are: `[workspaces] count`, 5 by default) |
| `Super+Shift+1…9`, `Super+Shift+0` | Move the focused window to a workspace |
| `Super+Arrows` | Tiling: focus the neighbouring window in that direction; physics: move the camera |
| `Super+LMB` + drag | Tiling: resize tile ratios; physics: drag a window by the grabbed point (it swings and can be thrown) |
| `LMB` | Focus and normal interaction |
| `Ctrl+Alt+F1…F12` | Switch VT (TTY/DRM) |
| `Super+F5` | Save the session now |

### Physics and camera

| Key | Action |
|---|---|
| `Super+F1` | Mode 1: normal gravity (enters physics) |
| `Super+F2` | Mode 2: gravity off, windows line up into tiling |
| `Super+F3` | Mode 3: zero gravity for the focused window (toggle) |
| `Super+F4` | Mode 4: zero gravity for everything (toggle) |
| `Super+A` / `Super+D` | Hold to spin the window piece you hold with the mouse (`Super+LMB`) or point at; otherwise the focused window |
| `Super+wheel`, `Super+-` / `Super+=` | Zoom around the cursor |
| `Super+0` | Reset the camera (when there are fewer than 10 workspaces) |
| `Super+C` | Gather all scattered windows into view: a grid on the floor, the camera adjusts; all joints, glue and rope hooks are released |
| Middle button + drag | Pan the camera |

### Tools

| Key | Action |
|---|---|
| `Super+P` | Draw lines. `LMB` draws, `RMB` erases the line under the cursor, `1`–`4` or `Tab` pick steel/glue/trampoline/rope, `Delete` erases all lines, `Esc` exits |
| `Super+X` | Knife: swipe `LMB` across a window — the cut follows the stroke at any angle (a nearly horizontal/vertical one snaps to the axis). Pieces can be cut again, however small |
| `Super+E` / `Super+S` / `Super+R` | Weld / spring / rope: click the first window, then the second (click points are the anchors) |
| `Super+U` | Remove joints, glue and rope hooks from the focused window |
| `Super+J` | Cycle the focused window's body: rigid → soft (crumples and stays crumpled) → jelly (wobbles and springs back) |
| `Super+Shift+LMB` + drag | Pull a soft or jelly window by its edge to stretch or squash it (a rigid window does not deform and is just dragged) |
| `Super+Z` | Restore the shape and re-join a sliced window |

## Build and run

You need Rust (edition 2024) and these system libraries: `libwayland`, `libxkbcommon`, `libinput`, `libudev`, `libseat`, `libgbm`, `libEGL`/`libGLESv2`, `libdrm`; plus `Xwayland` for X11 apps.

```sh
# NixOS / Nix
nix-shell --run "cargo build --release --locked"
# or with flakes:
nix build

# Debian/Ubuntu
sudo apt install libudev-dev libinput-dev libseat-dev libgbm-dev libegl-dev \
    libwayland-dev libxkbcommon-dev libdrm-dev libgles-dev xwayland

cargo build --release --locked
./target/release/sandboxWM --help
```

The backend is picked automatically: without `WAYLAND_DISPLAY` and `DISPLAY` (started from a TTY) it runs native DRM/KMS via libseat; otherwise it opens a nested Winit window inside the current session. Use `sandboxWM -c path/to/config.toml` to load a custom file or legacy `*.conf` directory, and `sandboxWM check` to validate configuration.

Tests: `cargo test --locked`. The mesh-renderer GL tests use software EGL (Mesa llvmpipe) and are skipped when it is missing.

## Configuration

The first source found is used: `$SANDBOXWM_CONFIG` (a `config.toml` file or a directory with `config.toml`/`*.conf`), `$XDG_CONFIG_HOME/sandboxWM/config.toml`, `~/.config/sandboxWM/config.toml`, `./config/config.toml` (falling back to legacy `*.conf` directories if `config.toml` is absent).

The default configuration is [`config/config.toml`](./config/config.toml). It supports `include = [...]` and contains `[input]` / `[input.devices.*]`, `[cursor]`, `[env]`, `[startup]`, `[appearance]` / `[rendering]`, `[workspaces]`, `[tiling]`, `[outputs.*]`, `[[binds]]`, `[[window_rules]]`, `[physics]`, `[gravity_modes]`, `[drawing]`, `[materials.*]`, `[joints.*]`, `[soft_body]`, `[slicing]`, and `[session]`.

The session keeps every workspace (windows come back to their own workspace) and is stored in `$XDG_STATE_HOME/sandboxWM/session.toml` by default (with a `.bak` next to it); panics are logged to `$XDG_STATE_HOME/sandboxWM/panic.log`.

## Bars (waybar) and workspaces

sandboxWM supports `wlr-layer-shell`: waybar, swaybg, mako and wofi/fuzzel/rofi-wayland work like they do in sway/Hyprland. A bar reserves its space (`exclusive zone`): tiling lays windows out below it, and the physics floor sits above a bottom bar. The `top` layer (a normal bar) hides under a fullscreen window, `overlay` does not.

Workspaces are exposed to bars over `ext-workspace-v1`: in waybar ≥ 0.12 that is the `ext/workspaces` module (clicking switches workspace). Example `~/.config/waybar/config`:

```json
{
  "layer": "top",
  "position": "top",
  "modules-left": ["ext/workspaces"],
  "modules-center": ["clock"],
  "ext/workspaces": { "format": "{name}", "on-click": "activate" }
}
```

Start it alongside the WM, e.g. from a terminal: `waybar &`.

## Screen recording (OBS)

OBS captures the screen through `xdg-desktop-portal-wlr` and PipeWire (the "Screen Capture (PipeWire)" source). sandboxWM sets `XDG_CURRENT_DESKTOP=sandboxWM` and restarts the portals itself; you need `~/.config/xdg-desktop-portal/sandboxWM-portals.conf`:

```ini
[preferred]
default=wlr;gtk
```

If OBS shows one frame and freezes and `pacman -Q xdg-desktop-portal-wlr` says 0.8.3 or 0.8.4, it is a bug in the portal itself: its PipeWire stream drives the graph but never asks for the next frame after the first one (fixed in the git version, where the portal starts the next PipeWire cycle after each frame). Options:
- install the git version of the portal (`xdg-desktop-portal-wlr-git` in the AUR), or build it and run it with `SANDBOXWM_PORTAL_BIN=/path/to/xdg-desktop-portal-wlr`;
- capture without the portal using the [wlrobs](https://hg.sr.ht/~scoopta/wlrobs) OBS plugin, which reads the screen directly over wlr-screencopy.

If the picture freezes or the cursor is missing:
- `SANDBOXWM_DEBUG_SCREENCOPY=1` makes sandboxWM print every capture frame (`capture`, `copy…`, `ready`);
- `SANDBOXWM_SCREENCOPY_DMABUF=0` turns off DMA-BUF capture (shm only);
- `SANDBOXWM_PORTAL_LOG=~/xdpw.log` (when started from a TTY): sandboxWM starts `xdg-desktop-portal-wlr -l DEBUG` itself and writes its log to that file (by hand: `/usr/lib/xdg-desktop-portal-wlr -r -l DEBUG`, sometimes under `/usr/libexec/…`).

## How it works

- `src/main.rs` — startup, backend selection, the Winit loop.
- `src/backend_drm.rs` — DRM/KMS, EGL/GBM, libinput, cursor, screencopy.
- `src/state.rs` — the compositor state (`AppState`) and common window cleanup.
- `src/handlers/` — Wayland protocol handlers: commits and buffers, xdg-shell (popups with grabs), seat and clipboard, outputs and screencopy.
- `src/input/` — input: `keyboard.rs` (key bindings), `pointer.rs` (motion, buttons, pointer focus), `constraints.rs` (pointer lock and relative motion for games).
- `src/layout.rs` — the tiling layout from the BSP tree; `src/focus.rs` — keyboard focus for Wayland and X11 windows.
- `src/sandbox/` — the physics sandbox on top of the state (one file per topic): window pieces, tools, gravity modes, transitions, inverse projection, overlay, session.
- `src/physics.rs` — the rapier2d world: window pieces, lines and materials, ropes, joints, glue, dragging, contact hooks.
- `src/softbody.rs` — a window's soft body (PBD mesh with plasticity and inertial pseudo-forces).
- `src/render.rs` — render elements: rotated/cropped window pieces, frame assembly for both backends.
- `src/mesh_render.rs` — window snapshots and GLES drawing of the deformed mesh.
- `src/overlay.rs` — lines, ropes, joints, tool previews and the floor in one draw call; damage clipping.
- `src/session.rs` — session save/load, window matching, app relaunch.
- `src/cursor.rs` — the DRM-mode cursor (client surfaces, xcursor theme, hardware plane).
- `src/workspace.rs` — workspaces; `src/fullscreen.rs` — fullscreen windows; `src/layer_shell.rs` — bars and other layer surfaces; `src/ext_workspace.rs` — workspaces for bars.
- `src/tiling.rs` — the BSP/Dwindle tree; `src/xwm.rs` — XWayland; `src/screencopy.rs`, `src/output_manager.rs` — wlr protocols.

Differences from the concept's original technical plan:
- Rendering uses GLES (Smithay) with custom shaders for the mesh and the overlay, not a separate wgpu/glow renderer.
- Slicing cuts along any line: each part is a convex polygon of the same buffer. Straight pieces are drawn as a crop of the buffer, like `wp_viewporter`, slanted ones as a mesh over a snapshot of the window; only straight pieces can become soft. The `wp_viewporter` protocol itself is also supported for clients.
- X11 windows don't rotate in physics mode: XWayland can't express rotated geometry, so Steam/CEF clicks would drift.

## Known limitations

- Multi-monitor native DRM works on **one selected GPU** (`gpu = "/dev/dri/card..."`); cross-GPU rendering is not implemented.
- Nested Winit runs in a single host window without native `ext-session-lock` or physical DRM DPMS/gamma.
- A deformed soft window is drawn from a snapshot and redraws its bounding box every frame while it wobbles.
- Relaunching apps from the session works for ordinary processes; complex ones (Steam, CEF wrappers, Snap after an update) may not come back from their argv.

## Stack

Rust 2024 · Smithay 0.7 · rapier2d 0.34 · GLES/EGL · GBM/DRM · libinput · XWayland · serde/TOML/JSON
