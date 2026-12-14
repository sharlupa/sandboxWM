# sandboxWM Keybindings & Controls

[Русская версия](./KEYBINDS.md) · [Back to README](./README_EN.md)

All default shortcuts use `Super` (`Logo` / `Mod4`).
Bindings are configured in [`config/config.toml`](./config/config.toml) via `[[binds]]`.
To disable built-in defaults and define only your own bindings, set `default_binds = false` under `[general]`.

---

## Default Keybindings

### Windows & Tiling

| Shortcut | Action | Description |
|---|---|---|
| `Super+Enter` | `exec = "kitty"` | Launch terminal (configurable) |
| `Super+W` | `Close` | Close focused window |
| `Super+F` | `Fullscreen` | Toggle fullscreen (tiling & physics) |
| `Super+V` | `ToggleFloating` | Toggle ordinary floating window ↔ tiled |
| `Super+G` | `TogglePhysics` | Toggle layout mode: tiling ↔ physics (animated) |
| `Super+T` | `ToggleSplit` | Toggle BSP split orientation (horizontal/vertical) |
| `Super+Arrows` | `FocusLeft/Right/Up/Down` | Tiling: focus neighbour; physics: pan camera |
| `Super+Tab` / `Super+Shift+Tab` | `FocusNext` / `FocusPrev` | Cycle focus to next / previous window |
| `Super+Shift+Arrows` | `MoveLeft/Right/Up/Down` | Move window in the BSP tree |
| `Super+Ctrl+Arrows` | `ResizeLeft/Right/Up/Down` | Resize tiled window with keyboard |

### Workspaces & System

| Shortcut | Action | Description |
|---|---|---|
| `Super+1…9`, `Super+0` | `Workspace` (1–10) | Switch to workspace 1–10 |
| `Super+Shift+1…9`, `Super+Shift+0` | `MoveToWorkspace` (1–10) | Move focused window to workspace 1–10 |
| `Super+F5` | `SaveSession` | Save session immediately |
| `Super+F6` | `Reload` | Hot-reload `config.toml` immediately |
| `Super+Q` / `Super+Esc` | `Quit` | Quit sandboxWM (session is saved) |
| `Ctrl+Alt+F1…F12` | — *(system)* | Switch VT / TTY (native DRM mode) |

### Physics Sandbox & Camera

| Shortcut | Action | Description |
|---|---|---|
| `Super+F1` | `GravityNormal` | Mode 1: normal gravity (enters physics) |
| `Super+F2` | `GravityTiling` | Mode 2: smoothly settle back into tiling |
| `Super+F3` | `FloatWindow` | Mode 3: toggle zero gravity for focused window |
| `Super+F4` | `GravityZero` | Mode 4: toggle zero gravity for all windows |
| `Super+A` / `Super+D` | `SpinLeft` / `SpinRight` | Hold to spin grabbed/hovered piece or focused window |
| `Super+-` / `Super+=` | `CameraZoomOut` / `CameraZoomIn` | Zoom camera around cursor |
| `Super+BackSpace` | `CameraReset` | Reset camera position and zoom |
| `Super+C` | `GatherWindows` | Gather all scattered windows onto the floor (releases joints/glue/ropes) |

### Sandbox Tools

| Shortcut | Action | Description |
|---|---|---|
| `Super+P` | `DrawTool` | Line drawing tool (shelves/obstacles) |
| `Super+X` | `KnifeTool` | Knife tool — slice a window at any angle |
| `Super+E` | `WeldWindows` | Weld joint: click first window, then second |
| `Super+S` | `SpringWindows` | Spring joint: click first window, then second |
| `Super+R` | `RopeWindows` | Rope link: click first window, then second |
| `Super+U` | `UnlinkWindow` | Remove all joints, glue, and rope hooks from focused window |
| `Super+J` | `ToggleSoft` | Cycle focused window body: rigid → soft → jelly |
| `Super+Z` | `RestoreWindow` | Restore shape and re-join a sliced window |

---

## Mouse Controls

- **Tiling mode:**
  - `LMB` — focus and normal interaction.
  - `Super+LMB` + drag — resize tile split (or move a `Super+V` floating window).
  - `Super+RMB` + drag — resize a `Super+V` floating window.
- **Physics mode:**
  - `Super+LMB` + drag — grab a window at the cursor point, swing and throw it.
  - `Super+Shift+LMB` + drag — stretch or squash a soft/jelly window by its edge.
  - `Super+Wheel` — zoom camera around cursor.
  - `MMB` (Middle button) + drag — pan camera.
- **Inside Draw Tool (`Super+P`):**
  - `LMB` — draw line, `RMB` — erase line under cursor.
  - `1`–`4` or `Tab` — select material: steel (`1`), glue (`2`), trampoline (`3`), rope (`4`).
  - `Delete` — clear all lines, `Esc` — exit tool.
- **Inside Knife Tool (`Super+X`):**
  - Swipe `LMB` across a window (nearly horizontal/vertical cuts snap to axis). Already-cut pieces can be cut again. `Esc` — exit tool.

---

## Configuring `[[binds]]` in `config.toml`

Each `[[binds]]` entry runs either an internal `action` or a shell command `exec`. Binding the same `key` as a default overrides it.

```toml
# Launch commands
[[binds]]
key = "Super+space"
exec = "fuzzel"

[[binds]]
key = "XF86AudioRaiseVolume"
exec = "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+"

# Override a built-in action
[[binds]]
key = "Super+Shift+q"
action = "Quit"

# Multi-monitor & extra actions (unbound by default, available for [[binds]])
[[binds]]
key = "Super+o"
action = "FocusOutputNext"

[[binds]]
key = "Super+Shift+o"
action = "MoveToOutputNext"
```

### Modifiers & Key Syntax

- Supported modifiers: `Super` (`Logo`, `Mod4`), `Ctrl` (`Control`), `Alt` (`Mod1`), `Shift`.
- Key names use XKB keysyms (`Return`, `space`, `Escape`, `BackSpace`, `Tab`, `Left`, `F1`…`F12`, `minus`, `equal`, `XF86AudioRaiseVolume`, etc.).

### All Available `action` Values

- **Windows:** `Close`, `Fullscreen`, `ToggleFloating`, `ToggleSplit`, `Equalize`
- **Focus & Movement:** `FocusLeft`, `FocusRight`, `FocusUp`, `FocusDown`, `FocusNext`, `FocusPrev`, `MoveLeft`, `MoveRight`, `MoveUp`, `MoveDown`, `ResizeLeft`, `ResizeRight`, `ResizeUp`, `ResizeDown`
- **Workspaces & Monitors:** `Workspace(N)`, `WorkspaceNext`, `WorkspacePrev`, `MoveToWorkspace(N)`, `MoveToWorkspaceAndFollow(N)`, `FocusOutputNext`, `MoveToOutputNext`
- **Physics & Modes:** `TogglePhysics`, `GravityNormal`, `GravityTiling`, `GravityZero`, `FloatWindow`, `DrawTool`, `KnifeTool`, `WeldWindows`, `SpringWindows`, `RopeWindows`, `UnlinkWindow`, `ToggleSoft`, `RestoreWindow`, `GatherWindows`, `SpinLeft`, `SpinRight`
- **Camera:** `CameraLeft`, `CameraRight`, `CameraUp`, `CameraDown`, `CameraZoomIn`, `CameraZoomOut`, `CameraReset`
- **System:** `SaveSession`, `Reload`, `Quit`
