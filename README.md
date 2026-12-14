# sandboxWM

[English version](./README_EN.md) · [Горячие клавиши и бинды (KEYBINDS)](./KEYBINDS.md)

**sandboxWM** — экспериментальный Wayland-композитор на Rust, объединяющий повседневный BSP-тайлинг и полноценную 2D-физическую песочницу. В любой момент рабочий стол превращается в физический мир: окна падают, сталкиваются и вращаются, курсором можно рисовать полки, клей, батуты и верёвки, скреплять окна сваркой, пружинами или верёвками, мять их как желе и резать ножом под любым углом. При выходе состояние песочницы сохраняется.

> 🧪 **Статус: v0.2.0-beta** — все пункты [концепта](./sandboxWM_concept.md) и повседневные desktop-функции реализованы; проект перешёл в этап стабилизации и исправления багов.

**Разработка с помощью ИИ:** проект и его концепция разрабатываются при участии нейросетей (AI coding assistants).

---

## Что реализовано

### Физическая песочница (концепт §1–§7)

| Пункт концепта | Статус | Как устроено |
|---|---|---|
| §1 Бесконечный холст, гравитация, пол | ✅ | `rapier2d`: окна — динамические тела, пол на нижнем краю экрана, камера с зумом к курсору |
| §1 Режим 1: обычная гравитация | ✅ | `Super+F1` |
| §1 Режим 2: плавный переход в тайлинг | ✅ | `Super+F2` / `Super+G`, анимированный переход в обе стороны |
| §1 Режим 3: невесомость одного окна | ✅ | `Super+F3`, тело становится кинематическим: висит на месте, но тащится и крутится |
| §1 Режим 4: невесомость для всех | ✅ | `Super+F4` |
| §2 Линии: сталь, клей, батут, верёвка | ✅ | `Super+P`; цепочки капсул-коллайдеров; клей рвётся рывком мыши; верёвка цепляет окна |
| §3 Сохранение сессии | ✅ | Линии, связи, окна, камера и режим; автосохранение и перезапуск приложений при старте |
| §4 Сварка, пружина, верёвка между окнами | ✅ | `Super+E` / `Super+S` / `Super+R`, затем клик по двум окнам |
| §5 Мягкие окна и желе | ✅ | `Super+J`: жёсткое → мягкое → желе; `Super+Shift+ЛКМ` тянет за край (PBD-сетка + mesh-шейдер) |
| §6 Обратное проецирование ввода | ✅ | Клики и выделение текста проходят через поворот, масштаб, разрез и деформацию сетки |
| §7 Слайсинг окна ножом | ✅ | `Super+X`, провести поперёк окна под любым углом; части режутся повторно и работают как одно окно |

### Повседневный десктоп и протоколы

- **Тайлинг и окна:** независимые рабочие столы на каждый монитор (по умолчанию 5, у каждого свой BSP/Dwindle-тайлинг, физика и fullscreen), обычные плавающие окна (`Super+V`) и автоопределение диалогов (`xdg-dialog-v1`), правила окон `[[window_rules]]`.
- **Мультимонитор и вывод:** нативный DRM/KMS-бэкенд (несколько мониторов на одной GPU, hotplug, дробный масштаб, VRR), `wlr-output-management` (`wlr-randr`, `kanshi`), управление питанием дисплеев (`zwlr-output-power-management-v1` / `msg dpms`), гамма (`zwlr-gamma-control-manager-v1` для `gammastep`/`wlsunset`).
- **Панели и интеграция:** `wlr-layer-shell` (`waybar`, `swaybg`, `mako`, `fuzzel`, `wofi`), `ext-workspace-v1` (модуль `ext/workspaces` в `waybar`), `zwlr-foreign-toplevel-management-v1` и `ext-foreign-toplevel-list-v1`, `wlr-screencopy` (в т.ч. DMA-BUF), `xdg-activation-v1`, `xdg-foreign`, IME (`text-input-v3` + `input-method-v2`).
- **Безопасность и буфер обмена:** `ext-session-lock` + `ext-idle-notify` + `idle-inhibit` (`swaylock`/`hyprlock`, `swayidle` в нативной DRM-сессии), двунаправленный буфер обмена и primary selection между X11 и Wayland (`wl-clipboard`, менеджеры буфера).
- **XWayland и игры:** встроенный `Xwayland` с автоматическим перезапуском при падении, `xwayland-keyboard-grab`, относительная мышь и захват курсора (`pointer_lock`), `linux-drm-syncobj-v1` (явная синхронизация), `wp_presentation` (presentation-time), встроенный watchdog главного цикла (`SANDBOXWM_WATCHDOG_SECS`, по умолчанию 8 с — защита от зависания TTY).

---

## Горячие клавиши и управление

Подробный справочник всех стандартных сочетаний, управления мышью, инструментов песочницы и полного списка `action` для `[[binds]]` вынесен отдельно:

👉 **[KEYBINDS.md — Полный список горячих клавиш и биндов](./KEYBINDS.md)**

Кратко: `Super+Enter` (терминал), `Super+W` (закрыть), `Super+G` (тайлинг ↔ физика), `Super+F` (fullscreen), `Super+V` (floating), `Super+1…0` (столы), `Super+F6` (перезагрузить конфиг), `Super+Q` (выход), `Ctrl+Alt+F1…F12` (переключить TTY).

---

## Сборка и запуск

Нужны Rust (edition 2024) и системные библиотеки: `libwayland`, `libxkbcommon`, `libinput`, `libudev`, `libseat`, `libgbm`, `libEGL`/`libGLESv2`, `libdrm`; для X11-приложений и игр — `Xwayland`.

```sh
# NixOS / Nix
nix-shell --run "cargo build --release --locked"
# или через flake:
nix build

# Debian / Ubuntu
sudo apt install libudev-dev libinput-dev libseat-dev libgbm-dev libegl-dev \
    libwayland-dev libxkbcommon-dev libdrm-dev libgles-dev xwayland
cargo build --release --locked

# Проверка конфига и запуск
./target/release/sandboxWM check
./target/release/sandboxWM
```

- **Автовыбор бэкенда:** без `WAYLAND_DISPLAY` и `DISPLAY` (запуск из TTY) используется нативный DRM/KMS через `libseat`; внутри существующей графической сессии открывается вложенное окно Winit.
- **Установка в систему (для Display Manager):** `make install` устанавливает `sandboxWM`, `sandboxwm-session`, `.desktop` и `sandboxwm-portals.conf` в `PREFIX` (по умолчанию `/usr/local`).
- **IPC (`sandboxWM msg`):** `outputs`, `windows`, `workspaces`, `focused`, `reload`, `workspace N|next|prev`, `move-workspace N`, `focus <dir>|next|prev`, `mode tiling|physics|toggle`, `dpms on|off|toggle [OUT]`, `floating`, `fullscreen`, `close`, `quit`.

---

## Конфигурация

Единый файл конфигурации — [`config/config.toml`](./config/config.toml). Конфиг перечитывается автоматически каждую секунду (и мгновенно по `Super+F6`); некорректные правки отклоняются без поломки текущей сессии.

Порядок поиска:
1. `--config <PATH>`
2. `$SANDBOXWM_CONFIG` (файл или директория с `config.toml` / legacy `*.conf`)
3. `$XDG_CONFIG_HOME/sandboxWM/config.toml` / `~/.config/sandboxWM/config.toml`
4. `./config/config.toml`
5. `/etc/xdg/sandboxWM/config.toml` / `/usr/share/sandboxWM/config.toml`

Поддерживаются директива `include = [...]`, секции `[general]`, `[env]`, `[cursor]`, `[startup]`, `[layout]`, `[appearance]`, `[workspaces]`, `[input]` / `[input.devices.*]`, `[outputs.*]`, `[[binds]]`, `[[window_rules]]`, `[physics]` и `[session]`.

Сессия сохраняется в `$XDG_STATE_HOME/sandboxWM/session.toml` (рядом — `.bak`), лог паник — в `panic.log`.

---

## Панели (waybar) и запись экрана (OBS)

- **`waybar`:** поддерживаются `wlr-layer-shell` и модуль `ext/workspaces` (`ext-workspace-v1`, начиная с waybar ≥ 0.12). Панель резервирует место для тайлинга и поднимает пол физики.
- **OBS:** захват через `xdg-desktop-portal-wlr` + PipeWire (нужен `~/.config/xdg-desktop-portal/sandboxWM-portals.conf` с `default=wlr;gtk`). На `xdg-desktop-portal-wlr` 0.8.3/0.8.4 при зависании на первом кадре используйте git-версию портала (`SANDBOXWM_PORTAL_BIN=...`) или плагин `wlrobs`. Для отладки: `SANDBOXWM_DEBUG_SCREENCOPY=1`, `SANDBOXWM_SCREENCOPY_DMABUF=0`, `SANDBOXWM_PORTAL_LOG=~/xdpw.log`.

---

## Игры, совместимость и известные проблемы

- **Team Fortress 2:** работает стабильно (включая полноэкранный режим и захват мыши).
- **People Playground:** запускается и работает; при старте могут появляться кратковременные графические артефакты, которые затем пропадают.
- **ULTRAKILL и часть игр на Unity / Wine / Proton:** в некоторых конфигурациях (особенно на драйвере `nouveau`/NVK или при переключении фокуса/режима вывода) возможны проблемы с выводом картинки или звука. Полезные переменные окружения для диагностики и обхода:
  - `SANDBOXWM_NO_EXPLICIT_SYNC=1` — отключить `linux-drm-syncobj-v1` (явную синхронизацию);
  - `SANDBOXWM_NO_SCANOUT=1` — принудительно отключить прямой primary-scanout (только GLES-композитинг);
  - `SANDBOXWM_DIRECT_SCANOUT=1` — принудительно включить прямой primary-scanout (на `nouveau` по умолчанию выключен);
  - `SANDBOXWM_WATCHDOG_SECS=8` — таймаут watchdog главного цикла в DRM-сессии (`0` отключает).

### Прочие ограничения

- Несколько мониторов поддерживаются на **одной выбранной GPU** (`gpu = "/dev/dri/card..."`); рендер между разными GPU не реализован.
- X11-окна в режиме физики не вращаются (ограничение XWayland для корректных координат ввода в Steam/CEF).
- Вложенный Winit-режим не объявляет `ext-session-lock` и физический DRM DPMS/gamma.
- Перезапуск приложений из сессии работает для обычных процессов; сложные обёртки (Steam, CEF) могут не подняться из сохранённого `argv`.

---

## Тесты

```sh
cargo test --locked                    # 117 юнит-тестов
cargo build --locked
python3 tests/integration-smoke.py     # изолированный nested smoke-тест (Weston + XWayland)
```

---

## Архитектура

- `src/main.rs` — CLI (`check`, `msg`), запуск, выбор бэкенда, Winit-цикл.
- `src/backend_drm.rs` — DRM/KMS, EGL/GBM, libinput, VT-переключение, watchdog, screencopy.
- `src/state.rs` — `AppState` и жизненный цикл окон; `src/config.rs` — TOML/legacy-конфиги и hot-reload.
- `src/handlers/` — обработчики Wayland-протоколов (`compositor.rs`, `xdg_shell.rs`, `seat.rs`, `sync.rs`, `output.rs`, `protocols.rs`).
- `src/input/` — `keyboard.rs`, `pointer.rs`, `constraints.rs` (захват указателя и относительная мышь).
- `src/tiling.rs`, `src/layout.rs`, `src/floating.rs`, `src/fullscreen.rs`, `src/workspace.rs` — BSP-тайлинг, плавающие окна, fullscreen и мультимониторные столы.
- `src/sandbox/`, `src/physics.rs`, `src/softbody.rs`, `src/mesh_render.rs`, `src/overlay.rs`, `src/render.rs` — физическая песочница (`rapier2d`), мягкие тела, слайсинг, GLES-рендер.
- `src/xwm.rs` — XWayland WM и буфер обмена X11 ↔ Wayland; `src/ipc.rs`, `src/session.rs`, `src/lock.rs`, `src/layer_shell.rs`, `src/ext_workspace.rs`, `src/foreign_toplevel.rs`, `src/output_manager.rs`, `src/output_power.rs`, `src/gamma_control.rs`, `src/screencopy.rs`.

## Стек

Rust 2024 · Smithay 0.7 · rapier2d 0.34 · GLES/EGL · GBM/DRM · libinput · XWayland · serde/TOML/JSON
