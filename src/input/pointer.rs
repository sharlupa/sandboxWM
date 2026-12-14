//! Указатель: движение, кнопки, колесо и фокус.
//!
//! Движение сначала достаётся взаимодействиям WM (ресайз тайла,
//! панорамирование камеры, инструменты и перетаскивание в физике), иначе —
//! клиенту под курсором ([`pointer_focus`]). Фокус и `wl_pointer.motion`
//! клиентам отдаёт одна функция, [`send_motion`].
//!
//! Лишний `enter` или `motion` без относительного движения — не мелочь:
//! XWayland переносит X-курсор в его координаты, и игра, которая держит
//! курсор в центре окна, видит рывок к курсору композитора. Поэтому
//! [`send_motion`] не повторяет то же положение и молчит, пока указатель
//! захвачен (lock), а фокус пересчитывается, как только под курсором
//! появилось окно ([`AppState::queue_pointer_refresh`]): игра получает
//! `enter` до того, как захватит мышь и вернёт курсор в центр.

use smithay::backend::input::{Axis, AxisSource, ButtonState};
use smithay::desktop::{Window, WindowSurfaceType, layer_map_for_output};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent, RelativeMotionEvent};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer;

use super::constraints::{self, Active};
use super::debug_pointer;
use super::keyboard::super_held;
use crate::state::{AppState, LayoutMode};

// BTN_LEFT = 272 (0x110)
const BTN_LEFT: u32 = 272;
const BTN_MIDDLE: u32 = 274;

/// Поверхность под указателем и её начало в координатах, в которых
/// считается положение для клиента (экран; в физике — плоскость окна).
pub type FocusSurface = (WlSurface, Point<f64, Logical>);

/// Фокус указателя (`None` — над пустым столом).
pub type PointerFocus = Option<FocusSurface>;

/// Движение мыши: относительное событие (игры: обзор мышью через
/// zwp_relative_pointer, у XWayland — XI2 raw motion) и, если указатель
/// не захвачен, обычное перемещение курсора. Захват (lock) держит курсор на
/// месте, confine не выпускает его из окна.
pub(super) fn pointer_moved(
    state: &mut AppState,
    mut target: Point<f64, Logical>,
    delta: Point<f64, Logical>,
    delta_unaccel: Point<f64, Logical>,
    utime: u64,
    time_msec: u32,
) {
    let Some(ptr) = state.seat.get_pointer() else {
        return;
    };
    if debug_pointer() {
        let fs = state
            .output_at(state.pointer_location)
            .and_then(|o| state.fullscreen_on_output(&o))
            .is_some();
        eprintln!(
            "[pointer] move delta=({:.1},{:.1}) at=({:.0},{:.0}) focus={:?} constraint={} fullscreen={}",
            delta.x,
            delta.y,
            state.pointer_location.x,
            state.pointer_location.y,
            ptr.current_focus().map(|s| s.id().protocol_id()),
            constraints::describe(&ptr),
            fs
        );
    }
    let relative = (delta != Point::default() || delta_unaccel != Point::default()).then_some(
        RelativeMotionEvent {
            delta,
            delta_unaccel,
            utime,
        },
    );
    match constraints::active(state, &ptr) {
        Some(Active::Locked) => {
            // Курсор стоит: клиенту — только относительное движение.
            if let Some(event) = relative {
                let focus = state.pointer_focus.clone();
                ptr.relative_motion(state, focus, &event);
            }
            ptr.frame(state);
            return;
        }
        Some(Active::Confined(rect)) => {
            let max_x = (rect.loc.x + rect.size.w - 1.0).max(rect.loc.x);
            let max_y = (rect.loc.y + rect.size.h - 1.0).max(rect.loc.y);
            target.x = target.x.clamp(rect.loc.x, max_x);
            target.y = target.y.clamp(rect.loc.y, max_y);
        }
        None => {}
    }
    if !move_pointer(state, target, SERIAL_COUNTER.next_serial(), time_msec) {
        return;
    }
    if let Some(event) = relative {
        let focus = state.pointer_focus.clone();
        ptr.relative_motion(state, focus, &event);
    }
    ptr.frame(state);
}

/// Курсор в точку экрана `target`: взаимодействия WM или фокус и motion
/// клиенту (frame — за вызывающим). `false` — движение съел WM (ресайз
/// тайла, панорамирование камеры) и клиентам ничего не ушло.
fn move_pointer(
    state: &mut AppState,
    target: Point<f64, Logical>,
    serial: Serial,
    time: u32,
) -> bool {
    let pos = state.constrain_pointer(target);
    state.pointer_location = pos;
    // DRM: программный курсор → нужен кадр. Winit: курсор рисует хост.
    if state.session.is_some() {
        state.needs_render = true;
    }

    if state.locked {
        let (focus, location, _) = pointer_focus(state, pos.x, pos.y);
        send_motion(state, focus, location, serial, time);
        return true;
    }
    if state.floating_motion(pos) {
        return false;
    }
    let out = state.output_at(pos);
    let ws_idx = out
        .as_ref()
        .and_then(|o| state.workspace_for_output(&o.name()))
        .unwrap_or(state.active_workspace);
    let fs_on_out = out.as_ref().and_then(|o| state.fullscreen_on_output(o));
    // Fullscreen window receives pointer as-is (even if workspace mode is Physics/Tiling).
    if fs_on_out.is_none() {
        let mode = state.with_workspace(ws_idx, |s| s.layout_mode);
        match mode {
            LayoutMode::Physics => {
                let ate = state.with_workspace(ws_idx, |state| {
                    // Удержание средней кнопки двигает камеру как схваченный холст.
                    if state.physics_camera_pan_update(pos.x, pos.y) {
                        return Some(false);
                    }
                    state.tool_motion(pos.x, pos.y);
                    state.soft_grab_update(pos.x, pos.y);
                    if state.dragging {
                        state.needs_render = true;
                    }
                    if state.dragging || state.tool_active() || state.soft_grab_active() {
                        // Пока тащим окно или работаем инструментом, ховер клиентам не нужен.
                        send_motion(state, None, pos, serial, time);
                        return Some(true);
                    }
                    None
                });
                if let Some(res) = ate {
                    return res;
                }
            }
            LayoutMode::Tiling => {
                if tile_resize_motion(state, pos) {
                    return false;
                }
            }
        }
    }
    let (focus, location, hovered_win) = pointer_focus(state, pos.x, pos.y);
    if state.config.general.focus_follows_mouse
        && !wm_pointer_interaction(state)
        && !pointer_grabbed(state)
        && !state.exclusive_layer_focus()
    {
        if let Some(ref w) = hovered_win
            && !w.x11_surface().is_some_and(|x| x.is_override_redirect())
            && state.get_focused_window().as_ref() != Some(w)
        {
            state.focus_window(w);
        } else if hovered_win.is_none()
            && let Some(ref o) = out
        {
            state.focused_output = Some(o.name());
            state.select_workspace_slot(ws_idx);
        }
    }
    send_motion(state, focus, location, serial, time);
    true
}

/// Super+ЛКМ в тайлинге: ресайз тайла за курсором. `true` — ресайз идёт.
fn tile_resize_motion(state: &mut AppState, pos: Point<f64, Logical>) -> bool {
    let (Some(resize_win), Some((start_x, start_y)), Some((drag_left, drag_top))) = (
        state.resize_window.clone(),
        state.resize_start_ptr,
        state.resize_edges,
    ) else {
        return false;
    };
    let dx = pos.x - start_x;
    let dy = pos.y - start_y;
    if dx.abs() < 1.0 && dy.abs() < 1.0 {
        return true;
    }
    let resize_ws = state.workspace_of_window(&resize_win);
    let area = state
        .output_for_workspace(resize_ws)
        .map(|o| state.tiling_area_for_output(&o))
        .unwrap_or_else(|| state.tiling_area());
    state.with_workspace(resize_ws, |state| {
        if let Some(mut tree) = state.tile_tree.take() {
            if tree.resize_target(&resize_win, dx, dy, drag_left, drag_top, area) {
                state.resize_start_ptr = Some((pos.x, pos.y));
                // Раскладка — раз в кадр через layout_dirty, а не на каждое
                // событие мыши (100–1000 Гц).
                state.layout_dirty = true;
                state.needs_render = true;
            }
            state.tile_tree = Some(tree);
        }
    });
    true
}

/// WM сам ведёт указатель: ресайз тайла, камера, инструмент, перетаскивание.
fn wm_pointer_interaction(state: &AppState) -> bool {
    state.floating_drag.is_some()
        || state.resize_window.is_some()
        || state.camera_pan_active
        || state.dragging
        || state.tool_active()
        || state.soft_grab_active()
}

/// Отдать клиентам фокус и положение указателя: `enter`/`leave` при смене
/// поверхности и `motion`. То же положение повторно не шлётся, а
/// поверхности с активным захватом (lock) `motion` не положен вовсе. Входя
/// на поверхность, где ждёт захват, указатель встаёт в точку, где курсор
/// видит клиент (cursor position hint), и захват включается.
///
/// `true` — клиенту ушли события (нужен `frame`).
fn send_motion(
    state: &mut AppState,
    focus: PointerFocus,
    location: Point<f64, Logical>,
    serial: Serial,
    time: u32,
) -> bool {
    let Some(ptr) = state.seat.get_pointer() else {
        return false;
    };
    let current = ptr.current_focus();
    let same_surface = current.as_ref() == focus.as_ref().map(|(s, _)| s);
    if same_surface
        && current
            .as_ref()
            .is_some_and(|s| constraints::is_locked(&ptr, s))
    {
        return false;
    }
    reset_cursor_over_desktop(state, focus.is_none());
    if !same_surface
        && matches!(
            state.cursor_status,
            smithay::input::pointer::CursorImageStatus::Hidden
        )
    {
        state.cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
        state.needs_render = true;
    }
    let activation = focus.as_ref().and_then(|(surface, origin)| {
        constraints::on_enter(state, &ptr, surface, *origin, location)
    });
    let location = activation
        .as_ref()
        .and_then(|a| a.place(state))
        .unwrap_or(location);
    let sent = !same_surface || ptr.current_location() != location;
    if sent {
        ptr.motion(
            state,
            focus.clone(),
            &MotionEvent {
                location,
                serial,
                time,
            },
        );
    }
    state.pointer_focus = focus;
    if let Some(activation) = activation {
        activation.activate(&ptr);
    }
    sent
}

/// Пересчитать фокус указателя на месте: под курсором появилось или
/// пропало окно, сменился рабочий стол, окно ушло на весь экран.
pub fn refresh_pointer_focus(state: &mut AppState) {
    let Some(ptr) = state.seat.get_pointer() else {
        return;
    };
    // Указатель ведёт WM — фокус обновит следующее движение мыши.
    if wm_pointer_interaction(state) {
        return;
    }
    // Захваченный указатель остаётся у игры, пока её поверхность на экране:
    // панель или уведомление под стоящим курсором мышь не отнимают.
    let keep = ptr
        .current_focus()
        .is_some_and(|s| constraints::is_locked(&ptr, &s) && surface_on_screen(state, &s));
    if keep {
        return;
    }
    let pos = state.pointer_location;
    let (focus, location, _) = pointer_focus(state, pos.x, pos.y);
    let time = std::time::Duration::from(state.clock.now()).as_millis() as u32;
    if send_motion(state, focus, location, SERIAL_COUNTER.next_serial(), time) {
        ptr.frame(state);
    }
}

impl AppState {
    /// Пересчитать фокус указателя после текущей пачки запросов клиентов
    /// (см. [`Self::flush_pointer_refresh`]).
    pub fn queue_pointer_refresh(&mut self) {
        self.pointer_refresh_pending = true;
    }

    /// Отложенный пересчёт фокуса указателя. Вызывается главным циклом
    /// после обработки клиентов: к этому моменту новые окна уже закоммитили
    /// буфер, а X11-окна связаны со своими поверхностями.
    pub fn flush_pointer_refresh(&mut self) {
        if std::mem::take(&mut self.pointer_refresh_pending) {
            refresh_pointer_focus(self);
        }
    }
}

/// Поверхность (или её корень) — окно активного стола или слой на выходе.
fn surface_on_screen(state: &AppState, surface: &WlSurface) -> bool {
    let root = constraints::root_surface(surface);
    state.window_for_surface(&root).is_some()
        || state.space.outputs().any(|o| {
            layer_map_for_output(o)
                .layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                .is_some()
        })
}

/// Над пустым столом — стандартный курсор: клиент после leave свой курсор
/// не сбрасывает, и над фоном оставался, например, I-beam терминала.
fn reset_cursor_over_desktop(state: &mut AppState, nothing_under: bool) {
    use smithay::input::pointer::CursorImageStatus;
    if nothing_under
        && !pointer_grabbed(state)
        && !matches!(&state.cursor_status, CursorImageStatus::Named(i) if *i == Default::default())
    {
        state.cursor_status = CursorImageStatus::default_named();
        state.needs_render = true;
    }
}

/// Фокус указателя в физическом режиме: поверхность и её начало в
/// «виртуальном» пространстве окна + положение указателя в нём же.
///
/// Клиент получает `location − origin` = координаты в своём плоском буфере
/// (обратное проецирование через поворот/масштаб/разрез). Пока кнопка
/// зажата, smithay держит фокус нажатия, и мы продолжаем считать координаты
/// относительно того же окна — выделение текста в повёрнутом окне не
/// перескакивает на соседние строки.
fn physics_pointer_focus(
    state: &mut AppState,
    x: f64,
    y: f64,
) -> (PointerFocus, Point<f64, Logical>) {
    // Что под курсором прямо сейчас: (поверхность, её начало, точка) в
    // виртуальном пространстве окна под курсором.
    let hover = state.physics_pointer_target(x, y).map(|(target, local)| {
        let point = local + target.window.geometry().loc.to_f64();
        let surface = state.physics_surface_under(&target.window, local);
        (surface, point)
    });
    if !state.forwarded_buttons.is_empty() {
        if let Some(target) = state.pointer_grab_target.clone() {
            if let Some(local) = state.physics_target_point(&target, x, y) {
                let location = local + target.window.geometry().loc.to_f64();
                // Неявный захват клика фокус игнорирует и считает от окна
                // нажатия; popup- и DnD-захваты берут фокус отсюда — начало
                // подбираем так, чтобы location − начало = точке в поверхности
                // под курсором.
                let focus = hover.and_then(|(surface, point)| {
                    surface.map(|(s, origin)| (s, location - (point - origin)))
                });
                return (focus, location);
            }
        }
    }
    match hover {
        Some((surface, point)) => (surface, point),
        None => (None, (x, y).into()),
    }
}

/// Что под указателем вне активных взаимодействий WM: (поверхность и её
/// начало, позиция для клиента, окно). Порядок: панели и лаунчеры
/// (layer-shell `overlay`/`top`), полноэкранное окно, окна режима, фоновые
/// слои (`bottom`/`background`).
pub(crate) fn pointer_focus(
    state: &mut AppState,
    x: f64,
    y: f64,
) -> (PointerFocus, Point<f64, Logical>, Option<Window>) {
    let pos: Point<f64, Logical> = (x, y).into();
    if state.locked {
        let focus = state
            .output_at(pos)
            .and_then(|o| state.lock_surface_for(&o))
            .map(|s| {
                (
                    s.wl_surface().clone(),
                    state
                        .output_at(pos)
                        .map(|o| state.output_geometry(&o).loc.to_f64())
                        .unwrap_or_default(),
                )
            });
        return (focus, pos, None);
    }
    // Кнопка зажата над панелью — до отпускания всё идёт панели.
    if state.pointer_on_layer && !state.forwarded_buttons.is_empty() {
        let focus = state
            .layer_surface_under(pos, state.upper_layers(pos))
            .map(|(focus, _)| focus);
        return (focus, pos, None);
    }
    if state.forwarded_buttons.is_empty() {
        if let Some((focus, _)) = state.layer_surface_under(pos, state.upper_layers(pos)) {
            return (Some(focus), pos, None);
        }
    }
    let out = state.output_at(pos);
    let ws_idx = out
        .as_ref()
        .and_then(|o| state.workspace_for_output(&o.name()))
        .unwrap_or(state.active_workspace);
    let fs_window = out
        .as_ref()
        .and_then(|o| state.fullscreen_on_output(o))
        .filter(|fs| state.fullscreen_rect_for(fs).to_f64().contains(pos));

    let (focus, location, window) = if let Some(window) = fs_window {
        // OR menus and transient/modal dialogs stay above the fullscreen window.
        let mut hit = None;
        for w in state.space.elements().rev() {
            let is_or = w.x11_surface().is_some_and(|x| x.is_override_redirect());
            let is_child = crate::focus::is_transient_child_of(w, &window);
            if !is_or && !is_child {
                continue;
            }
            let Some(loc) = state.space.element_location(w) else {
                continue;
            };
            let render_loc = (loc - w.geometry().loc).to_f64();
            if let Some((surface, sloc)) = w.surface_under(pos - render_loc, WindowSurfaceType::ALL)
            {
                hit = Some((Some((surface, render_loc + sloc.to_f64())), pos, Some(w.clone())));
                break;
            }
        }
        if let Some(found) = hit {
            found
        } else {
            let render_loc = (state.fullscreen_rect_for(&window).loc - window.geometry().loc).to_f64();
            // X11-окно растянуто на весь экран ещё до первого буфера, а игра
            // может захватить мышь сразу после map: указатель — на нём, как
            // только окно связано со своей поверхностью.
            let focus = window
                .surface_under(pos - render_loc, WindowSurfaceType::ALL)
                .map(|(surface, loc)| (surface, render_loc + loc.to_f64()))
                .or_else(|| {
                    let surface = window.x11_surface()?.wl_surface()?;
                    Some((surface, render_loc))
                });
            (focus, pos, Some(window))
        }
    } else if state.with_workspace(ws_idx, |s| s.layout_mode) == LayoutMode::Physics {
        state.with_workspace(ws_idx, |state| {
            let (focus, location) = physics_pointer_focus(state, x, y);
            let window = state.physics_pointer_target(x, y).map(|(t, _)| t.window);
            (focus, location, window)
        })
    } else {
        state.with_workspace(ws_idx, |state| match tiling_focus(state, pos, ws_idx) {
            Some((focus, window)) => (Some(focus), pos, Some(window)),
            None => (None, pos, None),
        })
    };
    if focus.is_none() && window.is_none() && state.forwarded_buttons.is_empty() {
        // Над пустым столом — фоновые слои (виджеты рабочего стола).
        if let Some((focus, _)) =
            state.layer_surface_under(pos, &[Layer::Bottom, Layer::Background])
        {
            return (Some(focus), pos, None);
        }
    }
    (focus, location, window)
}

/// Поверхность и окно под точкой в тайлинге (координаты Space = экранные).
/// Окно ловит указатель только внутри своего тайла (больший тайла клиент
/// обрезан по нему), попапы — где угодно.
fn tiling_focus(
    state: &AppState,
    pos: Point<f64, Logical>,
    ws_idx: usize,
) -> Option<(FocusSurface, Window)> {
    for window in state.space.elements().rev() {
        let is_or = window
            .x11_surface()
            .is_some_and(|x| x.is_override_redirect());
        if !is_or && state.workspace_of_window(window) != ws_idx {
            continue;
        }
        let Some(loc) = state.space.element_location(window) else {
            continue;
        };
        let render_loc = (loc - window.geometry().loc).to_f64();
        let in_tile = is_or
            || state.floating_windows.contains_key(window)
            || state
                .tile_rect(window)
                .is_none_or(|r| r.to_f64().contains(pos));
        let kind = if in_tile {
            WindowSurfaceType::ALL
        } else {
            WindowSurfaceType::POPUP | WindowSurfaceType::SUBSURFACE
        };
        if let Some((surface, surface_loc)) = window.surface_under(pos - render_loc, kind) {
            if !in_tile && window.wl_surface().as_deref() == Some(&surface) {
                continue;
            }
            return Some(((surface, render_loc + surface_loc.to_f64()), window.clone()));
        }
    }
    None
}

pub(super) fn handle_pointer_axis(
    state: &mut AppState,
    horizontal: Option<f64>,
    vertical: Option<f64>,
    horizontal_discrete: Option<f64>,
    vertical_discrete: Option<f64>,
    source: AxisSource,
    time: u32,
) {
    let factor = state.config.input.scroll_factor;
    let v_scroll = vertical
        .or_else(|| vertical_discrete.map(|v| v / 120.0 * 15.0))
        .map(|v| v * factor);
    let h_scroll = horizontal
        .or_else(|| horizontal_discrete.map(|v| v / 120.0 * 15.0))
        .map(|h| h * factor);

    let axis_out = state.output_at(state.pointer_location);
    let axis_ws = axis_out
        .as_ref()
        .and_then(|o| state.workspace_for_output(&o.name()))
        .unwrap_or(state.active_workspace);
    let axis_fs = axis_out
        .as_ref()
        .and_then(|o| state.fullscreen_on_output(o));
    // Super+колесо в физическом режиме — зум камеры к курсору, клиенту не шлём.
    if !state.locked
        && state.with_workspace(axis_ws, |s| s.layout_mode) == LayoutMode::Physics
        && axis_fs.is_none()
        && super_held(state)
        && let Some(v) = v_scroll
        && v != 0.0
    {
        state.with_workspace(axis_ws, |state| {
            state.zoom_camera(if v < 0.0 { 1.1 } else { 1.0 / 1.1 });
        });
        return;
    }

    let Some(ptr) = state.seat.get_pointer() else {
        return;
    };

    let mut frame = AxisFrame::new(time).source(source);
    let stoppable = matches!(source, AxisSource::Finger | AxisSource::Continuous);

    if let Some(h) = h_scroll
        && h != 0.0
    {
        frame = frame.value(Axis::Horizontal, h);
    } else if stoppable && horizontal == Some(0.0) {
        frame = frame.stop(Axis::Horizontal);
    }
    if let Some(discrete) = horizontal_discrete
        && discrete != 0.0
    {
        frame = frame.v120(Axis::Horizontal, discrete.round() as i32);
    }

    if let Some(v) = v_scroll
        && v != 0.0
    {
        frame = frame.value(Axis::Vertical, v);
    } else if stoppable && vertical == Some(0.0) {
        frame = frame.stop(Axis::Vertical);
    }
    if let Some(discrete) = vertical_discrete
        && discrete != 0.0
    {
        frame = frame.v120(Axis::Vertical, discrete.round() as i32);
    }

    ptr.axis(state, frame);
    ptr.frame(state);
}

/// Указатель захвачен (неявный захват клика, popup-grab, DnD).
fn pointer_grabbed(state: &AppState) -> bool {
    state
        .seat
        .get_pointer()
        .map(|p| p.is_grabbed())
        .unwrap_or(false)
}

/// Shared click-to-focus + Super+LMB tile resize (Tiling) / drag body (Physics)
///
/// Отпускание всегда идёт туда же, куда ушло нажатие: кнопка, нажатая для
/// клиента, отпускается у клиента (даже если в это время включили инструмент
/// или сменили режим), а нажатие, съеденное WM, не даёт клиенту «лишнего»
/// release без press.
pub(super) fn handle_pointer_button(
    state: &mut AppState,
    button: u32,
    btn_state: ButtonState,
    time_msec: u32,
) {
    let serial = SERIAL_COUNTER.next_serial();
    if state.locked {
        forward_button(state, button, btn_state, serial, time_msec, false);
        return;
    }
    let pos = state.pointer_location;
    let out = state.output_at(pos);
    let ws_idx = out
        .as_ref()
        .and_then(|o| state.workspace_for_output(&o.name()))
        .unwrap_or(state.active_workspace);
    let mode = state.with_workspace(ws_idx, |s| s.layout_mode);
    let fs_on_out = out.as_ref().and_then(|o| state.fullscreen_on_output(o));

    if btn_state == ButtonState::Released && state.floating_drag.is_some() {
        state.floating_drag = None;
        state.cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
        state.queue_pointer_refresh();
        state.needs_render = true;
        return;
    }
    if btn_state == ButtonState::Released && button == BTN_LEFT && state.resize_window.is_some() {
        state.end_resize();
        return;
    }
    if mode == LayoutMode::Tiling
        && fs_on_out.is_none()
        && btn_state == ButtonState::Pressed
        && super_held(state)
        && (button == BTN_LEFT || button == 273)
    {
        if let Some((_, window)) = state.with_workspace(ws_idx, |s| tiling_focus(s, pos, ws_idx))
        {
            if let Some(rect) = state.floating_windows.get(&window).copied() {
                let drag_mode = if button == 273 {
                    let rel_x = (pos.x - rect.loc.x as f64) / rect.size.w.max(1) as f64;
                    let rel_y = (pos.y - rect.loc.y as f64) / rect.size.h.max(1) as f64;
                    crate::state::FloatingDragMode::Resize {
                        left: rel_x < 0.5,
                        top: rel_y < 0.5,
                    }
                } else {
                    crate::state::FloatingDragMode::Move
                };
                let icon = match drag_mode {
                    crate::state::FloatingDragMode::Move => {
                        smithay::input::pointer::CursorIcon::Grabbing
                    }
                    crate::state::FloatingDragMode::Resize { left, top } => {
                        if left == top {
                            smithay::input::pointer::CursorIcon::NwseResize
                        } else {
                            smithay::input::pointer::CursorIcon::NeswResize
                        }
                    }
                };
                state.focus_window(&window);
                state.floating_drag = Some((window, pos, rect, drag_mode));
                state.cursor_status = smithay::input::pointer::CursorImageStatus::Named(icon);
                state.needs_render = true;
                return;
            }
        }
    }
    let super_down = super_held(state);
    let pressed = btn_state == ButtonState::Pressed;

    if !pressed && state.forwarded_buttons.remove(&button) {
        forward_button(state, button, btn_state, serial, time_msec, false);
        if state.forwarded_buttons.is_empty() {
            state.pointer_grab_target = None;
            state.pointer_on_layer = false;
        }
        return;
    }

    if pressed {
        // Панель, лаунчер, уведомление (layer-shell) — клик им, без
        // инструментов и перетаскиваний WM.
        if state.forwarded_buttons.is_empty() || state.pointer_on_layer {
            if let Some((_, layer)) = state.layer_surface_under(pos, state.upper_layers(pos)) {
                if state.forwarded_buttons.is_empty() {
                    state.pointer_on_layer = true;
                    state.pointer_grab_target = None;
                }
                if layer.can_receive_keyboard_focus() {
                    state.focus_layer(&layer);
                }
                forward_button(state, button, btn_state, serial, time_msec, false);
                state.forwarded_buttons.insert(button);
                return;
            }
        }
        // Fullscreen window receives all buttons as-is on that output.
        if fs_on_out.is_some() {
            forward_button(state, button, btn_state, serial, time_msec, true);
            state.forwarded_buttons.insert(button);
            return;
        }
    }

    if mode == LayoutMode::Physics {
        // Средняя кнопка панорамирует камеру.
        if button == BTN_MIDDLE {
            if pressed {
                state.with_workspace(ws_idx, |s| s.physics_camera_pan_begin(pos.x, pos.y));
            } else {
                state.with_workspace(ws_idx, |s| s.physics_camera_pan_end());
            }
            state.needs_render = true;
            return;
        }
        // Активный инструмент забирает клики себе.
        if state.with_workspace(ws_idx, |s| s.tool_button(button, pressed, pos.x, pos.y)) {
            return;
        }
        if !pressed {
            // Отпускание кнопки, нажатие которой съел WM (drag, захват края).
            state.with_workspace(ws_idx, |s| {
                s.physics_drag_end();
                s.soft_grab_end();
            });
            return;
        }
        if button == BTN_LEFT && super_down {
            let shift = state
                .seat
                .get_keyboard()
                .map(|k| k.modifier_state().shift)
                .unwrap_or(false);
            // Super+Shift+ЛКМ — тянуть мягкое окно за край (жёсткое не
            // мнётся и просто тащится); Super+ЛКМ — схватить и тащить окно.
            let grabbed = state.with_workspace(ws_idx, |s| {
                shift
                    .then(|| s.soft_grab_begin(pos.x, pos.y))
                    .flatten()
                    .or_else(|| s.physics_drag_begin(pos.x, pos.y))
            });
            if let Some(win) = grabbed {
                state.focus_window(&win);
                state.needs_render = true;
                return;
            }
        }
        if state.forwarded_buttons.is_empty() {
            state.pointer_grab_target = state.with_workspace(ws_idx, |s| {
                s.physics_pointer_target(pos.x, pos.y).map(|(t, _)| t)
            });
        }
        forward_button(state, button, btn_state, serial, time_msec, true);
        state.forwarded_buttons.insert(button);
        return;
    }

    if !pressed {
        // End any active physics drag/pan even if the pointer moved to a Tiling monitor.
        let mut active_ws: Vec<usize> = state.active_workspaces.values().copied().collect();
        active_ws.push(state.active_workspace);
        active_ws.sort_unstable();
        active_ws.dedup();
        for w_idx in active_ws {
            state.with_workspace(w_idx, |s| {
                s.physics_drag_end();
                s.soft_grab_end();
                if button == BTN_MIDDLE {
                    s.physics_camera_pan_end();
                }
            });
        }
        return;
    }

    // Super + Left Mouse Button → start tile resize (TILING ONLY)
    if button == BTN_LEFT && super_down {
        if let Some((_, win)) = state.with_workspace(ws_idx, |s| tiling_focus(s, pos, ws_idx)) {
            let geo = state
                .with_workspace(ws_idx, |s| s.tile_rect(&win))
                .or_else(|| state.space.element_geometry(&win))
                .unwrap_or_default();
            // Квадрант клика решает, какие края двигать.
            let rel_x = (pos.x - geo.loc.x as f64) / geo.size.w.max(1) as f64;
            let rel_y = (pos.y - geo.loc.y as f64) / geo.size.h.max(1) as f64;
            state.focus_window(&win);
            state.resize_window = Some(win);
            state.resize_start_ptr = Some((pos.x, pos.y));
            let left = rel_x < 0.5;
            let top = rel_y < 0.5;
            state.resize_edges = Some((left, top));
            state.cursor_status = smithay::input::pointer::CursorImageStatus::Named(
                if left == top {
                    smithay::input::pointer::CursorIcon::NwseResize
                } else {
                    smithay::input::pointer::CursorIcon::NeswResize
                },
            );
            state.needs_render = true;
        }
        return;
    }

    // While resizing, ignore other pointer button events
    if state.resize_window.is_some() {
        return;
    }

    forward_button(state, button, btn_state, serial, time_msec, true);
    state.forwarded_buttons.insert(button);
}

/// Отдаёт кнопку клиенту: фокус и положение (см. [`send_motion`]), фокус по
/// клику (`focus_on_press`), button и frame.
fn forward_button(
    state: &mut AppState,
    button: u32,
    btn_state: ButtonState,
    serial: Serial,
    time: u32,
    focus_on_press: bool,
) {
    let pos = state.pointer_location;
    let was_grabbed = state
        .seat
        .get_pointer()
        .is_some_and(|p| p.is_grabbed());
    let (focus, location, window) = pointer_focus(state, pos.x, pos.y);
    send_motion(state, focus.clone(), location, serial, time);
    if focus_on_press && btn_state == ButtonState::Pressed && !was_grabbed {
        if window.is_none()
            && focus.is_some()
            && let Some((_, layer)) =
                state.layer_surface_under(pos, &[Layer::Bottom, Layer::Background])
            && layer.can_receive_keyboard_focus()
        {
            state.focus_layer(&layer);
        } else {
            click_focus(state, window);
        }
    }
    send_button(state, button, btn_state, serial, time);
    if was_grabbed {
        state.popup_manager.cleanup();
        if !state.seat.get_pointer().is_some_and(|p| p.is_grabbed()) {
            state.queue_pointer_refresh();
        }
    }
}

/// Фокус по клику (без лишних переключений для X11-попапов).
fn click_focus(state: &mut AppState, window: Option<Window>) {
    match window {
        Some(window) => {
            // Не дёргаем фокус на каждом клике: меню Steam/CEF — locally-active
            // X11-окна, лишний переход фокуса перед ButtonPress отправляет
            // клик в окно под меню.
            if !window
                .x11_surface()
                .map_or(false, |x| x.is_override_redirect())
                && state.get_focused_window().as_ref() != Some(&window)
            {
                state.focus_window(&window);
            }
        }
        None => {
            if let Some(out) = state.output_at(state.pointer_location) {
                state.focused_output = Some(out.name());
                if let Some(ws_idx) = state.workspace_for_output(&out.name()) {
                    state.select_workspace_slot(ws_idx);
                }
            }
            // Клик в пустоту снимает фокус (кроме активного popup-grab).
            let grabbed = state
                .seat
                .get_keyboard()
                .map(|k| k.is_grabbed())
                .unwrap_or(false);
            if !grabbed {
                state.deactivate_all_windows();
                let serial = SERIAL_COUNTER.next_serial();
                if let Some(kbd) = state.seat.get_keyboard() {
                    kbd.set_focus(state, None, serial);
                    state.needs_render = true;
                }
            }
        }
    }
}

fn send_button(
    state: &mut AppState,
    button: u32,
    btn_state: ButtonState,
    serial: Serial,
    time: u32,
) {
    if let Some(ptr) = state.seat.get_pointer() {
        ptr.button(
            state,
            &ButtonEvent {
                button,
                state: btn_state,
                serial,
                time,
            },
        );
        // wl_pointer.frame завершает группу событий (motion + button) —
        // строгие frame-клиенты (Chromium/CEF, Steam) иначе копят события и
        // превращают клик в выделение.
        ptr.frame(state);
        state.needs_render = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v120_wheel_without_amount_zooms_physics_camera() {
        let display = smithay::reexports::wayland_server::Display::<AppState>::new().unwrap();
        let event_loop = smithay::reexports::calloop::EventLoop::<AppState>::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        state.layout_mode = LayoutMode::Physics;
        // Hold Super on seat keyboard.
        let kbd = state.seat.get_keyboard().unwrap();
        let _ = kbd.input::<(), _>(
            &mut state,
            (125u32 + 8).into(), // KEY_LEFTMETA
            smithay::backend::input::KeyState::Pressed,
            SERIAL_COUNTER.next_serial(),
            0,
            |_, _, _| smithay::input::keyboard::FilterResult::Forward,
        );
        let zoom_before = state.camera_zoom;
        handle_pointer_axis(
            &mut state,
            None,
            None,
            None,
            Some(-120.0),
            AxisSource::Wheel,
            10,
        );
        assert!(state.camera_zoom > zoom_before);
    }
}
