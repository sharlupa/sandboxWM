# Горячие клавиши и бинды sandboxWM

[English version](./KEYBINDS_EN.md) · [Назад к README](./README.md)

Все сочетания по умолчанию используют клавишу `Super` (`Logo` / `Mod4`).
Бинды настраиваются в [`config/config.toml`](./config/config.toml) через массив `[[binds]]`.
Чтобы отключить стандартные бинды и задать только свои, укажите `default_binds = false` в секции `[general]`.

---

## Стандартные сочетания клавиш

### Окна и тайлинг

| Сочетание | Действие (`action`) | Описание |
|---|---|---|
| `Super+Enter` | `exec = "kitty"` | Запустить терминал (настраивается) |
| `Super+W` | `Close` | Закрыть активное окно |
| `Super+F` | `Fullscreen` | Полноэкранный режим (в тайлинге и физике) |
| `Super+V` | `ToggleFloating` | Переключить обычное плавающее окно ↔ тайл |
| `Super+G` | `TogglePhysics` | Переключить режим: тайлинг ↔ физика (с анимацией) |
| `Super+T` | `ToggleSplit` | Переключить направление сплита BSP-тайла (гориз./верт.) |
| `Super+Стрелки` | `FocusLeft/Right/Up/Down` | Тайлинг: фокус на соседнее окно; физика: двигать камеру |
| `Super+Tab` / `Super+Shift+Tab` | `FocusNext` / `FocusPrev` | Переключить фокус на следующее / предыдущее окно |
| `Super+Shift+Стрелки` | `MoveLeft/Right/Up/Down` | Переместить окно в BSP-дереве |
| `Super+Ctrl+Стрелки` | `ResizeLeft/Right/Up/Down` | Изменить размер тайла с клавиатуры |

### Рабочие столы и система

| Сочетание | Действие (`action`) | Описание |
|---|---|---|
| `Super+1…9`, `Super+0` | `Workspace` (1–10) | Переключиться на рабочий стол 1–10 |
| `Super+Shift+1…9`, `Super+Shift+0` | `MoveToWorkspace` (1–10) | Перенести активное окно на рабочий стол 1–10 |
| `Super+F5` | `SaveSession` | Принудительно сохранить сессию сейчас |
| `Super+F6` | `Reload` | Немедленно перезагрузить `config.toml` |
| `Super+Q` / `Super+Esc` | `Quit` | Выйти из sandboxWM (сессия сохраняется) |
| `Ctrl+Alt+F1…F12` | — *(системное)* | Переключить TTY / VT (нативный DRM-режим) |

### Физическая песочница и камера

| Сочетание | Действие (`action`) | Описание |
|---|---|---|
| `Super+F1` | `GravityNormal` | Режим 1: обычная гравитация (включает физику) |
| `Super+F2` | `GravityTiling` | Режим 2: плавный возврат в тайлинг |
| `Super+F3` | `FloatWindow` | Режим 3: невесомость активного окна (переключатель) |
| `Super+F4` | `GravityZero` | Режим 4: невесомость для всех окон (переключатель) |
| `Super+A` / `Super+D` | `SpinLeft` / `SpinRight` | Удерживать — крутить кусок под курсором / захваченный или активное окно |
| `Super+-` / `Super+=` | `CameraZoomOut` / `CameraZoomIn` | Отдалить / приблизить камеру к курсору |
| `Super+BackSpace` | `CameraReset` | Сбросить камеру (позицию и зум) |
| `Super+C` | `GatherWindows` | Собрать все окна сеткой на полу (снимает связи, клей и подвесы) |

### Инструменты песочницы

| Сочетание | Действие (`action`) | Описание |
|---|---|---|
| `Super+P` | `DrawTool` | Режим рисования линий (полки/препятствия) |
| `Super+X` | `KnifeTool` | Нож — разрез окна по линии штриха под любым углом |
| `Super+E` | `WeldWindows` | Сварка: клик по 1-му окну, затем по 2-му |
| `Super+S` | `SpringWindows` | Пружина: клик по 1-му окну, затем по 2-му |
| `Super+R` | `RopeWindows` | Верёвка: клик по 1-му окну, затем по 2-му |
| `Super+U` | `UnlinkWindow` | Снять с активного окна все связи, клей и подвес |
| `Super+J` | `ToggleSoft` | Цикл тела окна: жёсткое → мягкое → желе |
| `Super+Z` | `RestoreWindow` | Восстановить форму и склеить разрезанное окно |

---

## Управление мышью

- **Обычный режим (тайлинг):**
  - `ЛКМ` — фокус и взаимодействие с окном.
  - `Super+ЛКМ` + тянуть — менять размер тайлов (или двигать плавающее `Super+V` окно).
  - `Super+ПКМ` + тянуть — менять размер плавающего (`Super+V`) окна.
- **Физический режим:**
  - `Super+ЛКМ` + тянуть — схватить окно за точку захвата, раскачать и бросить.
  - `Super+Shift+ЛКМ` + тянуть — вытянуть / смять мягкое окно или желе за край.
  - `Super+Колесо` — зум камеры к курсору.
  - `СКМ` (средняя кнопка) + тянуть — панорамирование камеры.
- **Внутри инструмента рисования (`Super+P`):**
  - `ЛКМ` — рисовать линию, `ПКМ` — стереть линию под курсором.
  - `1`–`4` или `Tab` — выбор материала: сталь (`1`), клей (`2`), батут (`3`), верёвка (`4`).
  - `Delete` — стереть все линии, `Esc` — выйти из инструмента.
- **Внутри инструмента «Нож» (`Super+X`):**
  - Провести `ЛКМ` поперёк окна (почти горизонтальный/вертикальный штрих выравнивается по оси). Резать можно уже отрезанные куски. `Esc` — выход.

---

## Настройка в `config.toml` (`[[binds]]`)

Каждый блок `[[binds]]` задаёт либо внутреннее действие `action`, либо запуск команды `exec`. Если указать ту же комбинацию `key`, что и у стандартного бинда, она **переопределит** его.

```toml
# Запуск программ
[[binds]]
key = "Super+space"
exec = "fuzzel"

[[binds]]
key = "XF86AudioRaiseVolume"
exec = "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+"

# Переопределение действия
[[binds]]
key = "Super+Shift+q"
action = "Quit"

# Мультимонитор и столы (не привязаны по умолчанию, но доступны)
[[binds]]
key = "Super+o"
action = "FocusOutputNext"

[[binds]]
key = "Super+Shift+o"
action = "MoveToOutputNext"

[[binds]]
key = "Super+equal"
action = "Equalize"
```

### Модификаторы и синтаксис клавиш

- Поддерживаемые модификаторы: `Super` (`Logo`, `Mod4`), `Ctrl` (`Control`), `Alt` (`Mod1`), `Shift`.
- Клавиши указываются по имени XKB keysym (`Return`, `space`, `Escape`, `BackSpace`, `Tab`, `Left`, `F1`…`F12`, `minus`, `equal`, `XF86AudioRaiseVolume` и т.д.).

### Полный список доступных `action`

- **Окна:** `Close`, `Fullscreen`, `ToggleFloating`, `ToggleSplit`, `Equalize`
- **Фокус и перемещение:** `FocusLeft`, `FocusRight`, `FocusUp`, `FocusDown`, `FocusNext`, `FocusPrev`, `MoveLeft`, `MoveRight`, `MoveUp`, `MoveDown`, `ResizeLeft`, `ResizeRight`, `ResizeUp`, `ResizeDown`
- **Рабочие столы и мониторы:** `Workspace(N)`, `WorkspaceNext`, `WorkspacePrev`, `MoveToWorkspace(N)`, `MoveToWorkspaceAndFollow(N)`, `FocusOutputNext`, `MoveToOutputNext`
- **Физика и режимы:** `TogglePhysics`, `GravityNormal`, `GravityTiling`, `GravityZero`, `FloatWindow`, `DrawTool`, `KnifeTool`, `WeldWindows`, `SpringWindows`, `RopeWindows`, `UnlinkWindow`, `ToggleSoft`, `RestoreWindow`, `GatherWindows`, `SpinLeft`, `SpinRight`
- **Камера:** `CameraLeft`, `CameraRight`, `CameraUp`, `CameraDown`, `CameraZoomIn`, `CameraZoomOut`, `CameraReset`
- **Система:** `SaveSession`, `Reload`, `Quit`
