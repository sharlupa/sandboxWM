//! Ввод: события бэкендов (winit во вложенном режиме, libinput в TTY) →
//! клавиатура и указатель.
//!
//! - [`keyboard`] — клавиши клиентам и горячие клавиши WM;
//! - [`pointer`] — движение, кнопки, колесо и фокус указателя;
//! - [`constraints`] — захват указателя и относительная мышь для игр.

pub mod constraints;
mod keyboard;
pub mod pointer;

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, Event, GestureBeginEvent, GestureEndEvent,
    GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputBackend, InputEvent, PointerAxisEvent,
    PointerButtonEvent, PointerMotionEvent, TouchEvent,
};
use smithay::input::pointer::{
    GestureHoldBeginEvent as PointerHoldBeginEvent, GestureHoldEndEvent as PointerHoldEndEvent,
    GesturePinchBeginEvent as PointerPinchBeginEvent, GesturePinchEndEvent as PointerPinchEndEvent,
    GesturePinchUpdateEvent as PointerPinchUpdateEvent,
    GestureSwipeBeginEvent as PointerSwipeBeginEvent, GestureSwipeEndEvent as PointerSwipeEndEvent,
    GestureSwipeUpdateEvent as PointerSwipeUpdateEvent,
};

use crate::state::AppState;

pub use pointer::refresh_pointer_focus;

/// Событие ввода любого бэкенда.
pub fn process_event<B: InputBackend>(state: &mut AppState, event: InputEvent<B>) {
    if !matches!(
        &event,
        InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }
    ) {
        state.idle_notifier.notify_activity(&state.seat);
    }
    match event {
        InputEvent::TouchDown { event } => {
            if let Some(touch) = state.seat.get_touch() {
                let pos = event.position_transformed(state.output_size())
                    + state.desktop_geometry().loc.to_f64();
                let (focus, location, window) = pointer::pointer_focus(state, pos.x, pos.y);
                if let Some(window) = window {
                    state.focus_window(&window);
                }
                touch.down(
                    state,
                    focus,
                    &smithay::input::touch::DownEvent {
                        slot: event.slot(),
                        location,
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                    },
                );
            }
        }
        InputEvent::TouchMotion { event } => {
            if let Some(touch) = state.seat.get_touch() {
                let pos = event.position_transformed(state.output_size())
                    + state.desktop_geometry().loc.to_f64();
                let (focus, location, _) = pointer::pointer_focus(state, pos.x, pos.y);
                touch.motion(
                    state,
                    focus,
                    &smithay::input::touch::MotionEvent {
                        slot: event.slot(),
                        location,
                        time: event.time_msec(),
                    },
                );
            }
        }
        InputEvent::TouchUp { event } => {
            if let Some(touch) = state.seat.get_touch() {
                touch.up(
                    state,
                    &smithay::input::touch::UpEvent {
                        slot: event.slot(),
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                    },
                );
            }
        }
        InputEvent::TouchFrame { .. } => {
            if let Some(touch) = state.seat.get_touch() {
                touch.frame(state);
            }
        }
        InputEvent::TouchCancel { .. } => {
            if let Some(touch) = state.seat.get_touch() {
                touch.cancel(state);
            }
        }
        InputEvent::Keyboard { event } => keyboard::handle_keyboard::<B>(state, event),
        InputEvent::PointerMotion { event } => {
            let target = state.pointer_location + event.delta();
            pointer::pointer_moved(
                state,
                target,
                event.delta(),
                event.delta_unaccel(),
                event.time(),
                event.time_msec(),
            );
        }
        InputEvent::PointerMotionAbsolute { event } => {
            // Хост (winit), планшет или VM-указатель дают только абсолютные
            // координаты. Относительное движение для игр считается от прошлой
            // позиции курсора хоста: под захватом наш курсор стоит на месте,
            // и разница с ним накапливалась бы.
            let pos = event.position_transformed(state.output_size())
                + state.desktop_geometry().loc.to_f64();
            let delta = pos - state.host_pointer_location.unwrap_or(pos);
            state.host_pointer_location = Some(pos);
            pointer::pointer_moved(state, pos, delta, delta, event.time(), event.time_msec());
        }
        InputEvent::PointerAxis { event } => {
            pointer::handle_pointer_axis(
                state,
                event.amount(Axis::Horizontal),
                event.amount(Axis::Vertical),
                event.amount_v120(Axis::Horizontal),
                event.amount_v120(Axis::Vertical),
                event.source(),
                event.time_msec(),
            );
        }
        InputEvent::PointerButton { event } => {
            pointer::handle_pointer_button(
                state,
                event.button_code(),
                event.state(),
                event.time_msec(),
            );
        }
        InputEvent::GestureSwipeBegin { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_swipe_begin(
                    state,
                    &PointerSwipeBeginEvent {
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        fingers: event.fingers(),
                    },
                );
            }
        }
        InputEvent::GestureSwipeUpdate { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_swipe_update(
                    state,
                    &PointerSwipeUpdateEvent {
                        time: event.time_msec(),
                        delta: event.delta(),
                    },
                );
            }
        }
        InputEvent::GestureSwipeEnd { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_swipe_end(
                    state,
                    &PointerSwipeEndEvent {
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        cancelled: event.cancelled(),
                    },
                );
            }
        }
        InputEvent::GesturePinchBegin { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_pinch_begin(
                    state,
                    &PointerPinchBeginEvent {
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        fingers: event.fingers(),
                    },
                );
            }
        }
        InputEvent::GesturePinchUpdate { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_pinch_update(
                    state,
                    &PointerPinchUpdateEvent {
                        time: event.time_msec(),
                        delta: event.delta(),
                        scale: event.scale(),
                        rotation: event.rotation(),
                    },
                );
            }
        }
        InputEvent::GesturePinchEnd { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_pinch_end(
                    state,
                    &PointerPinchEndEvent {
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        cancelled: event.cancelled(),
                    },
                );
            }
        }
        InputEvent::GestureHoldBegin { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_hold_begin(
                    state,
                    &PointerHoldBeginEvent {
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        fingers: event.fingers(),
                    },
                );
            }
        }
        InputEvent::GestureHoldEnd { event } => {
            if let Some(ptr) = state.seat.get_pointer() {
                ptr.gesture_hold_end(
                    state,
                    &PointerHoldEndEvent {
                        serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        cancelled: event.cancelled(),
                    },
                );
            }
        }
        _ => {}
    }
}

/// `SANDBOXWM_DEBUG_POINTER=1`: лог захвата указателя и движений мыши
/// (диагностика обзора мышью в играх).
pub fn debug_pointer() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SANDBOXWM_DEBUG_POINTER").is_some_and(|v| v != "0"))
}
