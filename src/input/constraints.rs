//! Игры: захват указателя (zwp_pointer_constraints) и относительное
//! движение мыши (zwp_relative_pointer).
//!
//! Захват включается, когда указатель над поверхностью, которая его
//! попросила, и ей можно его дать ([`allowed`]): у её окна клавиатурный
//! фокус или это полноэкранное окно (игра). Ушёл клавиатурный фокус —
//! захват снимается.
//!
//! Пока захват (lock) активен, курсор композитора стоит, клиент получает
//! только относительное движение, а положение курсора следует подсказке
//! клиента (cursor position hint). Так XWayland сообщает, где X-курсор игры:
//! с ним совпадают и `enter` при возврате указателя на игру, и курсор после
//! снятия захвата.

use smithay::desktop::{WindowSurfaceType, layer_map_for_output};
use smithay::input::pointer::PointerHandle;
use smithay::reexports::wayland_protocols::wp::pointer_constraints::zv1::server::{
    zwp_confined_pointer_v1::ZwpConfinedPointerV1, zwp_locked_pointer_v1::ZwpLockedPointerV1,
    zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
};
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::pointer_constraints::{
    PointerConstraint, PointerConstraintUserData, PointerConstraintsHandler,
    PointerConstraintsState, with_pointer_constraint,
};
use smithay::wayland::seat::WaylandFocus;
use smithay::xwayland::XWaylandClientData;

use super::debug_pointer;
use crate::state::{AppState, LayoutMode};

/// Активный захват указателя.
pub enum Active {
    /// Курсор стоит на месте.
    Locked,
    /// Курсор не выходит из прямоугольника окна (экранные координаты).
    Confined(Rectangle<f64, Logical>),
}

/// Активный захват у поверхности под указателем.
pub fn active(state: &AppState, ptr: &PointerHandle<AppState>) -> Option<Active> {
    let surface = ptr.current_focus()?;
    let locked = with_pointer_constraint(&surface, ptr, |c| match c.as_deref() {
        Some(c) if c.is_active() => Some(matches!(c, PointerConstraint::Locked(_))),
        _ => None,
    })?;
    if locked {
        return Some(Active::Locked);
    }
    // В физике окна повёрнуты — прямоугольника на экране нет, курсор не держим.
    confine_rect(state, &surface).map(Active::Confined)
}

/// У поверхности активен захват lock.
pub fn is_locked(ptr: &PointerHandle<AppState>, surface: &WlSurface) -> bool {
    with_pointer_constraint(surface, ptr, |c| {
        c.is_some_and(|c| c.is_active() && matches!(&*c, PointerConstraint::Locked(_)))
    })
}

/// Захват у поверхности под указателем — для отладочного лога.
pub fn describe(ptr: &PointerHandle<AppState>) -> String {
    let Some(surface) = ptr.current_focus() else {
        return "-".into();
    };
    with_pointer_constraint(&surface, ptr, |c| match c.as_deref() {
        Some(c) => {
            let kind = match c {
                PointerConstraint::Locked(_) => "lock",
                PointerConstraint::Confined(_) => "confine",
            };
            format!("{kind}{}", if c.is_active() { "+active" } else { "" })
        }
        None => "-".into(),
    })
}

/// Корень дерева поверхностей (подповерхность → её окно).
pub fn root_surface(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    for _ in 0..64 {
        let Some(parent) = smithay::wayland::compositor::get_parent(&root) else {
            break;
        };
        if parent == root {
            break;
        }
        root = parent;
    }
    root
}

/// Можно ли дать захват поверхности `surface` при клавиатурном фокусе
/// `keyboard_focus`. Окну с фокусом — да (иначе мышь «залипала» бы при
/// наведении на чужое окно). Полноэкранному окну — и без фокуса (другого
/// окна под курсором всё равно нет; у X11-игры фокус появляется только
/// после связи окна с поверхностью), но не когда клавиатуру забрала
/// поверхность слоя: лаунчеру поверх игры нужна мышь.
fn allowed(state: &AppState, surface: &WlSurface, keyboard_focus: Option<&WlSurface>) -> bool {
    if state.locked {
        return false;
    }
    let root = root_surface(surface);
    if keyboard_focus == Some(&root) {
        return true;
    }
    let fullscreen = state
        .window_for_surface(&root)
        .is_some_and(|w| state.is_fullscreen(&w));
    let layer_focused = keyboard_focus.is_some_and(|f| {
        state.space.outputs().any(|o| {
            layer_map_for_output(o)
                .layer_for_surface(f, WindowSurfaceType::TOPLEVEL)
                .is_some()
        })
    });
    fullscreen && !layer_focused
}

fn keyboard_focus(state: &AppState) -> Option<WlSurface> {
    state
        .seat
        .get_keyboard()
        .and_then(|k| k.current_focus())
        .and_then(|f| f.surface())
}

/// Захват, который включится, как только указатель окажется на
/// поверхности (см. [`on_enter`]).
pub struct Activation {
    surface: WlSurface,
    /// Начало поверхности в координатах фокуса.
    origin: Point<f64, Logical>,
    /// Где клиент видит курсор (координаты поверхности), если сообщил.
    hint: Option<Point<f64, Logical>>,
}

/// Захват поверхности `surface` (начало `origin` в координатах фокуса),
/// который нужно включить, когда указатель встанет в `location`.
pub fn on_enter(
    state: &AppState,
    ptr: &PointerHandle<AppState>,
    surface: &WlSurface,
    origin: Point<f64, Logical>,
    location: Point<f64, Logical>,
) -> Option<Activation> {
    if !allowed(state, surface, keyboard_focus(state).as_ref()) {
        return None;
    }
    with_pointer_constraint(surface, ptr, |c| {
        let c = c?;
        if c.is_active() {
            return None;
        }
        let hint = match &*c {
            PointerConstraint::Locked(locked) => locked.cursor_position_hint(),
            PointerConstraint::Confined(_) => None,
        };
        // Захват действует только в своей области поверхности.
        let point = hint.unwrap_or(location - origin).to_i32_round();
        c.region()
            .is_none_or(|r| r.contains(point))
            .then(|| Activation {
                surface: surface.clone(),
                origin,
                hint,
            })
    })
}

impl Activation {
    /// Курсор — туда, где его видит клиент (без событий клиенту).
    /// Возвращает это место в координатах фокуса.
    pub fn place(&self, state: &mut AppState) -> Option<Point<f64, Logical>> {
        let hint = self.hint?;
        if let Some(origin) = state.surface_screen_origin(&self.surface) {
            state.pointer_location = state.constrain_pointer(origin + hint);
            state.needs_render = true;
        }
        Some(self.origin + hint)
    }

    /// Включить захват (`locked`/`confined` клиенту).
    pub fn activate(self, ptr: &PointerHandle<AppState>) {
        with_pointer_constraint(&self.surface, ptr, |c| {
            if let Some(c) = c.filter(|c| !c.is_active()) {
                if debug_pointer() {
                    eprintln!(
                        "[pointer] constraint on: surface {} hint {:?}",
                        self.surface.id().protocol_id(),
                        self.hint
                    );
                }
                c.activate();
            }
        });
    }
}

impl PointerConstraintsHandler for AppState {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if debug_pointer() {
            eprintln!(
                "[pointer] new constraint surface={} pointer_focus={:?}",
                surface.id().protocol_id(),
                pointer.current_focus().map(|s| s.id().protocol_id())
            );
        }
        // Smithay 0.7 зовёт этот обработчик посреди запроса lock_pointer /
        // confine_pointer, пока объект захвата ещё создаётся. Включаем захват
        // на ближайшем коммите поверхности (или при движении мыши), уже вне
        // этого запроса.
        if !self.pending_constraints.contains(surface) {
            self.pending_constraints.push(surface.clone());
        }
        // Trigger activation on flush_pointer_refresh even if the client does not commit again.
        self.queue_pointer_refresh();
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let active = with_pointer_constraint(surface, pointer, |constraint| {
            constraint.is_some_and(|c| c.is_active())
        });
        if debug_pointer() {
            eprintln!("[pointer] cursor hint {location:?} active={active}");
        }
        // Подсказку неактивного захвата Smithay запоминает: её применит
        // включение захвата (см. `Activation::place`).
        if !active {
            return;
        }
        if let Some(origin) = self.surface_screen_origin(surface) {
            let pos = self.constrain_pointer(origin + location);
            pointer.set_location(pos);
            self.pointer_location = pos;
            self.needs_render = true;
        }
    }
}

impl AppState {
    /// Коммит поверхности: включить захват, который она создала после
    /// прошлого коммита.
    pub(crate) fn activate_pending_constraint(&mut self, surface: &WlSurface) {
        self.pending_constraints.retain(|s| s.is_alive());
        let Some(i) = self.pending_constraints.iter().position(|s| s == surface) else {
            return;
        };
        self.pending_constraints.swap_remove(i);
        let Some(ptr) = self.seat.get_pointer() else {
            return;
        };
        let root = root_surface(surface);
        if ptr.current_focus().as_ref() != Some(surface) {
            let fullscreen = self
                .window_for_surface(&root)
                .is_some_and(|w| self.is_fullscreen(&w));
            if fullscreen {
                crate::input::refresh_pointer_focus(self);
            }
            return;
        }
        let Some((_, origin)) = self.pointer_focus.clone() else {
            return;
        };
        if let Some(activation) = on_enter(self, &ptr, surface, origin, ptr.current_location()) {
            if let Some(location) = activation.place(self) {
                ptr.set_location(location);
            }
            activation.activate(&ptr);
        }
    }

    /// Клавиатурный фокус перешёл на `focused`: захват поверхности под
    /// указателем снимается, если больше не разрешён, — иначе
    /// заблокированный курсор так и не покинул бы окно игры.
    ///
    /// Вызывается из `SeatHandler::focus_changed`, поэтому фокус берётся из
    /// аргумента: клавиатура Smithay в этот момент занята.
    pub(crate) fn release_constraint_on_focus_change(&mut self, focused: Option<&WlSurface>) {
        let Some(ptr) = self.seat.get_pointer() else {
            return;
        };
        let Some(surface) = ptr.current_focus() else {
            return;
        };
        if allowed(self, &surface, focused) {
            return;
        }
        with_pointer_constraint(&surface, &ptr, |constraint| {
            if let Some(c) = constraint.filter(|c| c.is_active()) {
                if debug_pointer() {
                    eprintln!(
                        "[pointer] constraint off: keyboard focus {:?} left pointer surface {}",
                        focused.map(|s| s.id().protocol_id()),
                        surface.id().protocol_id()
                    );
                }
                c.deactivate();
            }
        });
    }

    /// Где на экране начало поверхности окна (тайлинг или полноэкранное
    /// окно; в физике окна повёрнуты/масштабированы — `None`).
    pub fn surface_screen_origin(&self, surface: &WlSurface) -> Option<Point<f64, Logical>> {
        let root = root_surface(surface);
        let window = self.window_for_surface(&root)?;
        let geo_loc = window.geometry().loc;
        let sub_offset = surface_offset_in_window(&window, surface);
        if self.is_fullscreen(&window) {
            let fs_loc = self.fullscreen_rect_for(&window).loc;
            return Some((fs_loc - geo_loc + sub_offset).to_f64());
        }
        let ws_idx = self.workspace_of_window(&window);
        let mode = if ws_idx == self.active_workspace {
            self.layout_mode
        } else {
            self.workspaces.get(ws_idx)?.layout_mode
        };
        if mode != LayoutMode::Tiling {
            return None;
        }
        let loc = self.space.element_location(&window)?;
        Some((loc - geo_loc + sub_offset).to_f64())
    }
}

fn surface_offset_in_window(
    window: &smithay::desktop::Window,
    target: &WlSurface,
) -> Point<i32, Logical> {
    if window.wl_surface().as_deref() == Some(target) {
        return (0, 0).into();
    }
    let mut cur = target.clone();
    let mut acc: Point<i32, Logical> = (0, 0).into();
    while let Some(parent) = smithay::wayland::compositor::get_parent(&cur) {
        let loc = smithay::wayland::compositor::with_states(&cur, |states| {
            states
                .cached_state
                .get::<smithay::wayland::compositor::SubsurfaceCachedState>()
                .current()
                .location
        });
        acc += loc;
        if parent == cur {
            break;
        }
        cur = parent;
        if window.wl_surface().as_deref() == Some(&cur) {
            break;
        }
    }
    acc
}

/// Screen-space rectangle confining the pointer (`confine_pointer`).
fn confine_rect(state: &AppState, surface: &WlSurface) -> Option<Rectangle<f64, Logical>> {
    let origin = state.surface_screen_origin(surface)?;
    let root = root_surface(surface);
    let window = state.any_window_for_surface(&root)?;
    let geo = window.geometry();
    let mut rect = Rectangle::new(origin + geo.loc.to_f64(), geo.size.to_f64());
    if let Some(tile) = state.tile_rect(&window)
        && !state.is_fullscreen(&window)
    {
        rect = rect.intersection(tile.to_f64())?;
    }
    if let Some(ptr) = state.seat.get_pointer() {
        let region = with_pointer_constraint(surface, &ptr, |c| {
            c.and_then(|c| c.region().cloned())
        });
        if let Some(region) = region {
            let rects: Vec<_> = region
                .rects
                .into_iter()
                .filter(|(kind, _)| {
                    matches!(kind, smithay::wayland::compositor::RectangleKind::Add)
                })
                .map(|(_, r)| Rectangle::new(origin + r.loc.to_f64(), r.size.to_f64()))
                .collect();
            if let Some(r) = rects.into_iter().reduce(|a, b| a.merge(b)) {
                rect = rect.intersection(r)?;
            }
        }
    }
    Some(rect)
}

// ── Глобалы ────────────────────────────────────────────────────────────

/// Данные глобала zwp_pointer_constraints_v1.
pub struct ConstraintsGlobal {
    /// Виден ли глобал клиенту XWayland (`[input] xwayland_pointer_lock`).
    xwayland: bool,
}

/// Глобал захвата указателя. Свой вместо `PointerConstraintsState::new`,
/// чтобы его можно было спрятать от XWayland: с захватом XWayland
/// эмулирует «вернуть курсор в центр» у X11-игр, без него игры получают
/// только «сырые» движения мыши (диагностика).
pub fn create_global(dh: &DisplayHandle, xwayland: bool) -> GlobalId {
    dh.create_global::<AppState, ZwpPointerConstraintsV1, _>(1, ConstraintsGlobal { xwayland })
}

impl GlobalDispatch<ZwpPointerConstraintsV1, ConstraintsGlobal> for AppState {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpPointerConstraintsV1>,
        _global_data: &ConstraintsGlobal,
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, global_data: &ConstraintsGlobal) -> bool {
        global_data.xwayland || client.get_data::<XWaylandClientData>().is_none()
    }
}

smithay::reexports::wayland_server::delegate_dispatch!(AppState: [
    ZwpPointerConstraintsV1: ()
] => PointerConstraintsState);
smithay::reexports::wayland_server::delegate_dispatch!(AppState: [
    ZwpConfinedPointerV1: PointerConstraintUserData<AppState>
] => PointerConstraintsState);
smithay::reexports::wayland_server::delegate_dispatch!(AppState: [
    ZwpLockedPointerV1: PointerConstraintUserData<AppState>
] => PointerConstraintsState);

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;
    use smithay::wayland::seat::WaylandFocus;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    #[test]
    fn nonzero_screen_origin_reports_window_location() {
        let mut display = Display::<AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state = AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        let out = Output::new(
            "DP-1".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "test".into(),
                model: "test".into(),
            },
        );
        out.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            None,
            None,
            Some((1000, 0).into()),
        );
        state.space.map_output(&out, (1000, 0));
        state.ensure_output_workspaces();

        let (mut stream, server) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        display
            .handle()
            .insert_client(server, Arc::new(crate::state::ClientState::default()))
            .unwrap();
        let send = |s: &mut UnixStream, obj: u32, op: u16, args: &[u8]| {
            s.write_all(&obj.to_ne_bytes()).unwrap();
            s.write_all(&(((8 + args.len() as u32) << 16) | op as u32).to_ne_bytes())
                .unwrap();
            s.write_all(args).unwrap();
        };
        send(&mut stream, 1, 1, &2u32.to_ne_bytes());
        for _ in 0..3 {
            display.dispatch_clients(&mut state).unwrap();
            display.flush_clients().unwrap();
        }
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        let mut at = 0;
        let mut globals = Vec::new();
        while at + 8 <= bytes.len() {
            let obj = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
            let hdr = u32::from_ne_bytes(bytes[at + 4..at + 8].try_into().unwrap());
            let len = (hdr >> 16) as usize;
            if obj == 2 && (hdr as u16) == 0 {
                let name = u32::from_ne_bytes(bytes[at + 8..at + 12].try_into().unwrap());
                let slen = u32::from_ne_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
                globals.push((name, bytes[at + 16..at + 16 + slen - 1].to_vec()));
            }
            at += len;
        }
        for (iface, id, ver) in [
            (&b"wl_compositor"[..], 3u32, 4u32),
            (&b"xdg_wm_base"[..], 4u32, 1u32),
        ] {
            let name = globals.iter().find(|(_, g)| g.as_slice() == iface).unwrap().0;
            let mut args = Vec::from(name.to_ne_bytes());
            args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
            args.extend_from_slice(iface);
            args.push(0);
            while args.len() % 4 != 0 {
                args.push(0);
            }
            args.extend_from_slice(&ver.to_ne_bytes());
            args.extend_from_slice(&id.to_ne_bytes());
            send(&mut stream, 2, 0, &args);
        }
        send(&mut stream, 3, 0, &5u32.to_ne_bytes());
        send(&mut stream, 4, 2, &[6u32.to_ne_bytes(), 5u32.to_ne_bytes()].concat());
        send(&mut stream, 6, 1, &7u32.to_ne_bytes());
        send(&mut stream, 5, 6, &[]);
        for _ in 0..3 {
            display.dispatch_clients(&mut state).unwrap();
            display.flush_clients().unwrap();
        }
        let win = state.space.elements().next().cloned().unwrap();
        state.space.map_element(win.clone(), (1120, 40), false);
        let surf = win.wl_surface().unwrap();
        assert_eq!(
            state.surface_screen_origin(&surf),
            Some(Point::from((1120.0, 40.0)))
        );
    }
}
smithay::delegate_relative_pointer!(AppState);
